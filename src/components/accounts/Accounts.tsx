/**
 * The Accounts screen: one list of every connected account (Claude and Codex first, then every
 * other AI provider connected here or read from an app's login on this computer, each with its own
 * live status), and adding an
 * account of any provider from one list (Claude and Codex through a Google sign-in in the browser;
 * the other services every way they connect: a Google or GitHub sign-in in the browser, an API key
 * or a session cookie, or signing in to the app whose login they read). Claude Code and the Codex
 * CLI signed in on this computer are listed automatically. Billing follows the provider sign-in by
 * itself: the core verifies the matching account in the browser that is already signed in, at
 * login and at startup.
 */
import { useEffect, useMemo, useState } from "react";
import { messagesFor, type Language, type Messages } from "@/i18n";
import { backend } from "@/lib/backend";
import type { AccountProvider, ConnectedAccount, ProviderRuntimeState } from "@/lib/types";
import { brandName, headerNotice } from "@/model/providerText";
import { useLanguage } from "@/state/hooks";
import { cancelAccountLogin, completeRemoteLogin, loginBrandIn, reloadAccounts, reloadServices, reopenAccountLogin, showNotice, startAccountLogin, startCliLogin, useApp } from "@/state/store";
import { Button } from "../ui/controls";
import { confirmAction } from "../ui/dialog";
import { CloseIcon, PlusIcon, Spinner } from "../ui/icons";
import { ProviderMark } from "../ui/ProviderMark";
import { tooltipProps, truncatedTooltipProps } from "../ui/tooltip";
import { addKind, connectsHere, isAddable, matchesProvider, ServiceAppNote, ServicePanel, serviceCardRows, ServiceRow } from "./Services";
import { errorText, statusOf } from "./status";

const PROVIDERS: readonly AccountProvider[] = ["claude", "codex"];
const CLI_PRODUCTS: Record<AccountProvider, string> = { claude: "Claude Code", codex: "Codex CLI" };

/** `Claude · Công ty`, or just the brand when the label is the default CLI name. */
function accountTitle(provider: AccountProvider, label: string): string {
  const trimmed = label.trim();
  return trimmed === "" || trimmed.toLowerCase() === provider ? brandName(provider) : `${brandName(provider)} · ${trimmed}`;
}

function AccountRow({ account, runtime, messages, language }: { account: ConnectedAccount; runtime: ProviderRuntimeState | undefined; messages: Messages; language: Language }) {
  const login = useApp((state) => state.accountLogin);
  const pending = account.requiresLogin === true;
  const status = statusOf(runtime);
  const notice = status === "error" ? headerNotice(runtime, language) : null;
  const title = accountTitle(account.provider, account.label);
  const cli = account.credentialMode === "cli";
  const remove = async () => {
    const confirmed = await confirmAction(
      cli
        ? {
            title: messages.accounts.dismissTitle(title),
            message: `${messages.accounts.dismissMessage("login", CLI_PRODUCTS[account.provider], brandName(account.provider))} ${messages.accounts.rosterRemovalNote}`,
            confirmLabel: messages.accounts.remove,
            cancelLabel: messages.accounts.cancel,
          }
        : {
            title: messages.accounts.removeTitle(title),
            message: pending ? messages.accounts.removeSyncedMessage : messages.accounts.removeConnectedMessage,
            confirmLabel: messages.accounts.removeConfirm,
            cancelLabel: messages.accounts.cancel,
          },
    );
    if (!confirmed) return;
    try {
      await backend().removeAccount(account.id);
      await reloadAccounts();
    } catch (error) {
      showNotice(messages.accounts.failed(errorText(error, language)), "notice");
    }
  };
  return (
    <div className="uc-list-row is-account">
      <span className="uc-list-mark">
        <ProviderMark brand={account.provider} size={18} />
      </span>
      <span className="uc-list-text">
        <span className="uc-list-title uc-truncate" {...truncatedTooltipProps(title)}>
          {title}
        </span>
        <span className="uc-list-subtitle uc-truncate" {...tooltipProps(pending ? messages.accounts.requiresLogin : null)}>{pending ? messages.accounts.requiresLogin : account.credentialMode ? messages.accounts.mode(account.credentialMode, CLI_PRODUCTS[account.provider]) : null}</span>
        {!pending ? (
          <span className={`uc-account-status is-${status}`} {...tooltipProps(notice)}>
            {status === "refreshing" ? <Spinner size={9} /> : <span className="uc-status-dot" />}
            {messages.accounts.status(status)}
          </span>
        ) : null}
      </span>
      {pending ? (
        <Button className="is-small" aria-label={messages.accounts.connectHereLabel(title)} disabled={login !== null} onClick={() => void startAccountLogin(account.provider)}>
          {messages.accounts.connectHere}
        </Button>
      ) : null}
      <button type="button" className="uc-icon-button" aria-label={`${messages.accounts.remove} ${title}`} onClick={() => void remove()} {...tooltipProps(messages.accounts.remove)}>
        <CloseIcon size={11} />
      </button>
    </div>
  );
}

/**
 * The sign-in the core is waiting on. The popup hides while the browser is in front and comes back
 * by itself once the account is saved, so the waiting state lives in the store.
 */
export function LoginProgress({ messages }: { messages: Messages }) {
  const login = useApp((state) => state.accountLogin);
  const services = useApp((state) => state.services);
  if (!login) return null;
  const cli = login.method === "cli" && (login.provider === "claude" || login.provider === "codex") ? CLI_PRODUCTS[login.provider] : null;
  const brand = cli ?? loginBrandIn(login.provider, services);
  const userCode = login.phase === "waiting" ? login.userCode : undefined;
  const remote = login.phase === "waiting" && login.browser === "remote";
  return (
    <div className="uc-card uc-add-account">
      <div className="uc-login-flow" role="status">
        <div className="uc-login-head">
          <ProviderMark brand={login.provider} size={16} />
          <span className="uc-list-title">{brand}</span>
        </div>
        <p className="uc-login-waiting">
          <Spinner size={11} />
          <span>{login.phase !== "waiting" ? messages.accounts.starting : cli ? messages.accounts.waitingCli(cli) : messages.accounts.waiting(brand, login.browser)}</span>
        </p>
        {userCode ? <UserCode code={userCode} messages={messages} /> : null}
        {remote && !userCode ? <RemoteAddress messages={messages} /> : <p className="uc-settings-note is-flush">{messages.accounts.waitingNote}</p>}
        <div className="uc-settings-actions is-split">
          <Button onClick={cancelAccountLogin} className="is-small">
            {messages.accounts.cancel}
          </Button>
          <Button onClick={() => void reopenAccountLogin()} disabled={login.phase !== "waiting"} className="is-small">
            {remote ? messages.accounts.remoteOpen : messages.accounts.openSignInPage}
          </Button>
        </div>
      </div>
    </div>
  );
}

function RemoteAddress({ messages }: { messages: Messages }) {
  const language = useLanguage();
  const [address, setAddress] = useState("");
  const [busy, setBusy] = useState(false);
  const finish = () => {
    if (!address.trim() || busy) return;
    setBusy(true);
    completeRemoteLogin(address)
      .then(() => setAddress(""))
      .catch((error: unknown) => showNotice(errorText(error, language), "notice"))
      .finally(() => setBusy(false));
  };
  return (
    <div className="uc-remote-login">
      <p className="uc-settings-note is-flush">{messages.accounts.remoteSteps}</p>
      <input
        className="uc-text-field"
        type="url"
        value={address}
        placeholder={messages.accounts.remotePlaceholder}
        aria-label={messages.accounts.remoteAddress}
        onChange={(event) => setAddress(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter") finish();
        }}
      />
      <Button onClick={finish} disabled={!address.trim() || busy} className="is-small">
        {busy ? messages.accounts.remoteFinishing : messages.accounts.remoteFinish}
      </Button>
    </div>
  );
}

/**
 * The code a device sign-in (GitHub) asks the user to type on its page. It is copied to the
 * clipboard as soon as it appears, so pasting it is enough.
 */
function UserCode({ code, messages }: { code: string; messages: Messages }) {
  const [copied, setCopied] = useState(false);
  const copy = () =>
    backend()
      .copyText(code)
      .then(() => setCopied(true))
      .catch(() => setCopied(false));
  useEffect(() => {
    void copy();
  }, [code]);
  return (
    <div className="uc-user-code">
      <span className="uc-user-code-label">{messages.accounts.userCodeLabel}</span>
      <div className="uc-user-code-row">
        <span className="uc-user-code-value">{code}</span>
        <Button onClick={() => void copy()} className="is-small">
          {copied ? messages.settings.copied : messages.accounts.copyCode}
        </Button>
      </div>
      <p className="uc-settings-note is-flush">{messages.accounts.userCodeNote}</p>
    </div>
  );
}

/** Bring back the Claude Code or Codex CLI login removed from the Accounts screen. */
function RestoreRemovedLogin({ provider, messages, language }: { provider: AccountProvider; messages: Messages; language: Language }) {
  const count = useApp((state) => state.removedLogins.filter((login) => login.provider === provider).length);
  if (count === 0) return null;
  const restore = async () => {
    try {
      await backend().restoreRemovedLogins(provider);
      await reloadAccounts();
    } catch (error) {
      showNotice(messages.accounts.failed(errorText(error, language)), "notice");
    }
  };
  return (
    <Button onClick={() => void restore()} className="is-small is-wide">
      {messages.accounts.restoreDismissed(count)}
    </Button>
  );
}

function GoogleSignIn({ provider, messages, language, onBack }: { provider: AccountProvider; messages: Messages; language: Language; onBack: () => void }) {
  const error = useApp((state) => state.accountLoginError);
  const remote = backend().remote === true;
  return (
    <div className="uc-card uc-add-account">
      <div className="uc-login-head">
        <ProviderMark brand={provider} size={16} />
        <span className="uc-list-title uc-truncate">{brandName(provider)}</span>
        <Button variant="plain" onClick={onBack} className="is-small uc-key-change">
          {messages.accounts.changeService}
        </Button>
      </div>
      <RestoreRemovedLogin provider={provider} messages={messages} language={language} />
      <Button variant="prominent" onClick={() => void startAccountLogin(provider)} className="is-small is-wide">
        {messages.accounts.signInWithGoogle}
      </Button>
      <p className="uc-settings-note is-flush">{remote ? messages.accounts.remoteSignInNote(brandName(provider)) : messages.accounts.signInNote(brandName(provider))}</p>
      {remote ? null : (
        <>
          <Button onClick={() => void startCliLogin(provider)} className="is-small is-wide">
            {messages.accounts.signInWithCli(CLI_PRODUCTS[provider])}
          </Button>
          <p className="uc-settings-note is-flush">{messages.accounts.cliSignInNote(CLI_PRODUCTS[provider])}</p>
        </>
      )}
      {error ? <p className="uc-settings-notice is-flush">{messages.accounts.loginFailed(brandName(error.provider), error.text)}</p> : null}
    </div>
  );
}

/**
 * Add an account of any provider from one list: Claude and Codex first (a Google sign-in), then
 * every other service that takes a key or reads an app's login on this computer.
 */
/** A provider the Add Account list offers: picking it opens its panel, its plus button connects it at once. */
interface AddOption {
  id: string;
  name: string;
  kind: string;
  quickLabel: string;
  quick: () => void;
  /** Picking it starts the sign-in at once, because there is nothing else to choose. */
  direct?: boolean;
}

function AddAccount({ messages, language }: { messages: Messages; language: Language }) {
  const services = useApp((state) => state.services);
  const login = useApp((state) => state.accountLogin);
  const [query, setQuery] = useState("");
  const [choice, setChoice] = useState<string | null>(null);
  const addable = useMemo(() => services.filter(isAddable).sort((a, b) => a.name.localeCompare(b.name)), [services]);
  const remote = backend().remote === true;
  if (login) return <LoginProgress messages={messages} />;
  const back = () => setChoice(null);
  const google = PROVIDERS.find((provider) => provider === choice);
  if (google) return <GoogleSignIn provider={google} messages={messages} language={language} onBack={back} />;
  const service = addable.find((candidate) => candidate.id === choice);
  if (service) {
    const saved = () => {
      back();
      setQuery("");
    };
    return connectsHere(service) ? (
      <ServicePanel key={service.id} service={service} messages={messages} language={language} onBack={back} onSaved={saved} />
    ) : (
      <ServiceAppNote service={service} messages={messages} language={language} onBack={back} />
    );
  }
  const options: AddOption[] = [
    ...PROVIDERS.filter((provider) => matchesProvider(brandName(provider), provider, query)).map((provider) => ({
      id: provider,
      name: brandName(provider),
      kind: messages.accounts.kindGoogle,
      quickLabel: messages.accounts.quickSignIn(brandName(provider), messages.accounts.kindGoogle),
      quick: () => {
        setChoice(provider);
        void startAccountLogin(provider);
      },
      direct: remote,
    })),
    ...addable
      .filter((candidate) => matchesProvider(candidate.name, candidate.id, query))
      .map((candidate) => {
        const method = candidate.signIn[0];
        const methodName = method === "github" ? messages.accounts.kindGitHub : messages.accounts.kindGoogle;
        return {
          id: candidate.id,
          name: candidate.name,
          kind: addKind(candidate, messages),
          quickLabel: method ? messages.accounts.quickSignIn(candidate.name, methodName) : messages.accounts.quickAdd(candidate.name),
          quick: () => {
            setChoice(candidate.id);
            if (method) void startAccountLogin(candidate.id, method);
          },
        };
      }),
  ];
  return (
    <div className="uc-card uc-add-account">
      <input
        className="uc-text-field"
        type="search"
        value={query}
        placeholder={messages.accounts.searchService}
        aria-label={messages.accounts.searchService}
        onChange={(event) => setQuery(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && options[0]) setChoice(options[0].id);
        }}
      />
      {options.length === 0 ? (
        <p className="uc-insight-note">{messages.accounts.noServiceMatch}</p>
      ) : (
        <ul className="uc-service-results" aria-label={messages.accounts.add}>
          {options.map((option) => (
            <li key={option.id} className="uc-service-result">
              <button type="button" aria-label={option.name} className="uc-service-pick" onClick={() => (option.direct ? option.quick() : setChoice(option.id))}>
                <ProviderMark brand={option.id} size={14} />
                <span className="uc-service-text">
                  <span className="uc-service-name uc-truncate" {...truncatedTooltipProps(option.name)}>
                    {option.name}
                  </span>
                  <span className="uc-service-kind uc-truncate" {...truncatedTooltipProps(option.kind)}>
                    {option.kind}
                  </span>
                </span>
              </button>
              <button type="button" className="uc-icon-button" aria-label={option.quickLabel} onClick={option.quick} {...tooltipProps(option.quickLabel)}>
                <PlusIcon size={14} />
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

export function Accounts() {
  const language = useLanguage();
  const messages = messagesFor(language);
  const accounts = useApp((state) => state.accounts);
  const connectedAccounts = accounts.filter((account) => !account.requiresLogin);
  const pendingAccounts = accounts.filter((account) => account.requiresLogin);
  const engine = useApp((state) => state.engine);
  const services = useApp((state) => state.services);
  const serviceRows = useMemo(() => serviceCardRows(services), [services]);

  useEffect(() => {
    void reloadAccounts();
    void reloadServices();
  }, []);

  return (
    <div className="uc-stack">
      <section className="uc-group">
        <h2 className="uc-group-title">{messages.accounts.connected}</h2>
        <div className="uc-card uc-list-card">
          {connectedAccounts.length === 0 && serviceRows.length === 0 ? <p className="uc-card-empty">{messages.accounts.none}</p> : null}
          {connectedAccounts.map((account) => (
            <AccountRow key={account.id} account={account} runtime={engine?.providers[account.id]} messages={messages} language={language} />
          ))}
          {serviceRows.map((row) => (
            <ServiceRow key={row.id} row={row} runtime={engine?.providers[row.id]} messages={messages} language={language} />
          ))}
        </div>
      </section>

      {pendingAccounts.length > 0 ? (
        <section className="uc-group">
          <h2 className="uc-group-title">{messages.accounts.synced}</h2>
          <div className="uc-card uc-list-card">
            {pendingAccounts.map((account) => (
              <AccountRow key={account.id} account={account} runtime={undefined} messages={messages} language={language} />
            ))}
          </div>
        </section>
      ) : null}

      <section className="uc-group">
        <h2 className="uc-group-title">{messages.accounts.add}</h2>
        <AddAccount messages={messages} language={language} />
        <p className="uc-group-note">{messages.accounts.cliNote}</p>
      </section>
    </div>
  );
}
