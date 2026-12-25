# Quota Control: product principles

Read this before working in the repository. See also [DESIGN.md](DESIGN.md) and [SECURITY.md](SECURITY.md).

## Who it is for and what it does

- For people who use AI coding subscriptions and want to see limits, reset countdowns and token history from the Windows/Linux system tray or the macOS menu bar. (README)
- It is an independent, unofficial port of OpenUsage (MIT) and is not affiliated with or endorsed by its author. (README)

## Main flows

- Open the app from the tray or menu bar. Existing Claude Code and Codex CLI logins appear by themselves; other accounts are added with Accounts > +. (README)
- Choose which accounts and readings to show in Customize and Settings. (README)
- Read limits from `usagectl` (JSON, works with the app closed) or from the local HTTP API on loopback port 6736. (README)
- Updates install on their own while the popup is closed. Settings > App Updates turns this off and offers Check Now. (README)
- Optional exchange of account metadata, preferences and billing dates between devices over an existing SSH connection. (README)
- macOS also has Dynamic Island and desktop widgets. (README)

## Deliberately not done

- No analytics or telemetry. (SECURITY.md)
- Device sync never moves OAuth sessions, API keys, browser profiles, OS registrations or token history. (README)
- No "auto refresh" that sends a request to start a new limit window. The owner cancelled it; ask before anyone rebuilds it.
- Banked limit resets are never spent automatically: no schedule, no "when the limit hits zero" rule, no refresh side effect.
- Settings has no control to install or remove `usagectl`. Do not add one without asking.
- Gemini is retired as a service; Antigravity covers that quota.

## Invariants

- Passing a reset never invents a full balance. Unconfirmed or expired readings show no current value until a successful refresh. (README)
- One account's pending reset does not hide its other valid limits or credits. (README)
- The paid-period date on a card header and the reset countdown of a limit row are separate schedules. (README)
- A Claude plan date is the billing-confirmed date when one exists, otherwise a monthly estimate marked `~`.
- A Codex plan date is shown only when recently verified. Do not relax the freshness check to make a date appear.
- Billing reuses the existing sign-in. Do not add a second Billing sign-in step.
- Removing a discovered or CLI card only hides it; the other app's login and environment variable are untouched.
- Each release launch installs or refreshes `usagectl` on PATH. It never takes over a name held by a file the app did not create, leaves a packaged `/usr/bin/usagectl` alone, and debug builds do not touch it. Uninstalling removes it.
- Every release carries Windows, Linux and macOS at the same version.

## Finishing work

- After a fix or feature passes its checks, release it: SemVer bump, release notes that say what changed, how it was verified and what is still limited, then verify the public artifacts. UI changes wait for the owner's approval first (see DESIGN.md).
- Releases go through `node scripts/release.mjs ship`. Never publish a release missing a platform, and never add a flag that skips that check.
