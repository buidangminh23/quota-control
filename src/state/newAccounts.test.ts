import { setBackend } from "@/lib/backend";
import { MockBackend } from "@/lib/mockBackend";
import type { AccountLoginResult, ProviderEntry } from "@/lib/types";
import { glanceGroups, reconcileLayout } from "@/model/layout";
import { DEFAULT_SETTINGS, type AppSettings } from "@/model/settings";
import { startApp, useApp } from "./store";

const WORK = "claude@7c1e";
const PERSONAL = "claude@a93f";
const CODEX = "codex@52d0";
const PICKED = [`${WORK}.session`, `${WORK}.weekly`];
const initial = useApp.getState();
let stop: (() => void) | undefined;

async function boot(strip: AppSettings["strip"], seen: (id: string) => boolean, present: (id: string) => boolean = () => true) {
  const api = new MockBackend();
  const full = await api.catalog();
  let publish: (catalog: ProviderEntry[]) => void = () => {};
  let finish: (result: AccountLoginResult) => void = () => {};
  vi.spyOn(api, "catalog").mockResolvedValue(full.filter((entry) => present(entry.provider.id)));
  vi.spyOn(api, "onCatalogChanged").mockImplementation((listener) => {
    publish = listener;
    return () => {};
  });
  vi.spyOn(api, "onAccountLogin").mockImplementation((listener) => {
    finish = listener;
    return () => {};
  });
  setBackend(api);
  await api.saveDocument("settings", { ...DEFAULT_SETTINGS, showTotalSpend: false, strip });
  await api.saveDocument("layout", reconcileLayout(null, full.filter((entry) => seen(entry.provider.id))));
  stop = startApp();
  await vi.waitFor(() => expect(api.onCatalogChanged).toHaveBeenCalled());
  return { api, full, publish: (catalog: ProviderEntry[]) => publish(catalog), finish: (result: AccountLoginResult) => finish(result) };
}

function shownAccounts(): string[] {
  const { settings, layout, catalog } = useApp.getState();
  return glanceGroups(settings.strip.content, settings.strip.metrics, layout, catalog, () => true).map((group) => group.provider.id);
}

beforeEach(() => useApp.setState(initial, true));

afterEach(async () => {
  stop?.();
  stop = undefined;
  await new Promise((resolve) => setTimeout(resolve, 5));
  vi.restoreAllMocks();
  useApp.setState(initial, true);
});

const custom = (metrics: string[]): AppSettings["strip"] => ({ content: "custom", metrics, values: 2 });

it("adds an account signed in while the app runs to a hand-picked strip and saves it", async () => {
  const withoutPersonal = (id: string) => id !== PERSONAL;
  const { api, full, publish } = await boot(custom(PICKED), withoutPersonal, withoutPersonal);
  expect(shownAccounts()).toEqual([WORK]);
  publish(full);
  expect(shownAccounts()).toEqual([WORK, PERSONAL]);
  await vi.waitFor(async () => {
    const saved = await api.loadDocument<AppSettings>("settings");
    expect(saved?.strip.metrics).toEqual(expect.arrayContaining([...PICKED, `${PERSONAL}.session`, `${PERSONAL}.weekly`]));
  });
});

it("adds an account that appeared while the app was closed", async () => {
  await boot(custom(PICKED), (id) => id !== CODEX);
  expect(shownAccounts()).toEqual([WORK, CODEX]);
});

it("keeps accounts the user left out hidden, also when one leaves the catalog and returns", async () => {
  const { full, publish } = await boot(custom(PICKED), () => true);
  expect(shownAccounts()).toEqual([WORK]);
  publish(full.filter((entry) => entry.provider.id !== PERSONAL));
  publish(full);
  expect(shownAccounts()).toEqual([WORK]);
});

it("leaves an empty pick and the following modes alone", async () => {
  await boot(custom([]), (id) => id !== CODEX);
  expect(useApp.getState().settings.strip.metrics).toEqual([]);
  stop?.();
  stop = undefined;
  await new Promise((resolve) => setTimeout(resolve, 5));
  await boot({ content: "dashboard", metrics: [], values: 2 }, (id) => id !== CODEX);
  expect(useApp.getState().settings.strip).toEqual({ content: "dashboard", metrics: [], values: 2 });
});

const signedIn = (accountId: string): AccountLoginResult => ({ flowId: "flow", provider: "claude", status: "connected", accountId });

it("shows an account the layout already knows once it is signed in to again", async () => {
  const { full, publish, finish } = await boot(custom(PICKED), () => true, (id) => id !== PERSONAL);
  publish(full);
  expect(shownAccounts()).toEqual([WORK]);
  finish(signedIn(PERSONAL));
  expect(shownAccounts()).toEqual([WORK, PERSONAL]);
});

it("keeps the picked readings of an account that is signed in to again", async () => {
  const { finish } = await boot(custom([`${WORK}.weekly`]), () => true);
  finish(signedIn(WORK));
  expect(useApp.getState().settings.strip.metrics).toEqual([`${WORK}.weekly`]);
});

it("adds nothing when the sign-in did not connect", async () => {
  const { finish } = await boot(custom(PICKED), () => true);
  finish({ ...signedIn(PERSONAL), status: "failed" });
  expect(shownAccounts()).toEqual([WORK]);
});
