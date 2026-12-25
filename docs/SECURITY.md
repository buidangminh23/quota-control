# Quota Control: security rules for contributors and agents

The vulnerability reporting process, scope, data protection and known limitations are in the root [SECURITY.md](../SECURITY.md). This file only adds the rules for people changing the code.

## Credentials

- Stored accounts use per-user DPAPI on Windows and owner-only files on Linux. Credentials are never returned to the popup through IPC. (SECURITY.md)
- Claude Code and Codex CLI logins are read at each refresh, never copied into the app's store and never renewed by it. (SECURITY.md)
- Network requests come from the Rust core. The popup's web view cannot reach the network. Keep it that way. (SECURITY.md)
- Native commands are callable only by the bundled popup, not by chat windows or sign-in popups. (SECURITY.md)

## Local HTTP listener

- It binds to loopback only. The public `/v1/limits` and `/v1/usage` routes allow cross-origin reads; private `/v1/app/*` routes require the token header, and writes also require the write header. (SECURITY.md)

## Actions that must stay manual

- Never spend a banked reset without the button and its confirmation. Never call the consume or history endpoints while developing or testing; mock them.

## Release signing

- Update packages are signed with the release key that matches the public key in `src-tauri/tauri.conf.json`. (README)
- CI secrets by name: `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Only the repository owner sets them.
- If the secret is missing, stop and report. Do not work around it, do not handle the key and do not create a new one.
- Without the existing key, installed apps cannot update, so it must be backed up. (CLAUDE.md)
- The Android widget build takes its signing password from `QUOTA_KEY_PASSWORD`; keep the key outside the repository. (android-widget/README.md)

## Personal data

- The repository and packages must not contain credentials, account emails or IDs, machine names, personal paths or private conversation data. Use placeholders and check the diff and artifacts before publishing.
- Device sync configuration stays outside the repository. (README)

## Before a release

- Walk the launch checklist item by item: secrets not in the client bundle, inputs validated, logs free of personal data, `cargo audit` and `npm audit` with no high or critical findings, accessibility. Mark items that do not apply and why.

## Not decided yet

- Code signing for Windows and notarization for macOS. The Windows installer is unsigned and the Mac app is not notarized; notarization waits on the owner's Apple developer membership.
