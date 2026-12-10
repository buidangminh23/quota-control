<p align="center"><img src="src-tauri/icons/128x128@2x.png" width="96" height="96" alt="Quota Control app icon"></p>

# Quota Control

<p align="center"><a href="https://www.npmjs.com/package/@minhspark/quota-control"><img src="https://img.shields.io/npm/v/@minhspark/quota-control?logo=npm&amp;color=CB3837" height="20" alt="npm" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/buidangminh23/quota-control" height="20" alt="license" /></a></p>

AI usage limits, reset countdowns and token history in your Windows/Linux system tray or macOS menu bar.

## Preview

https://github.com/user-attachments/assets/05afff30-24bb-41df-a1bd-a7db58bdaac7

**Usage at a glance in the system tray**

![AI account usage in the Quota Control system tray](assets/readme/tray-usage.png)

<details>
<summary>Reset dashboard</summary>

<p><img src="assets/readme/reset-dashboard.png" width="308" alt="Quota Control reset dashboard with the latest reset, forecast and history"></p>

</details>

## Installation

[Download the latest release](https://github.com/buidangminh23/quota-control/releases/latest), or use the commands below.

### Windows (x64)

Run in **PowerShell** to download and open the latest installer:

```powershell
$release = Invoke-RestMethod 'https://api.github.com/repos/buidangminh23/quota-control/releases/latest' -ErrorAction Stop
$asset = $release.assets | Where-Object name -Like '*_x64-setup.exe'
Invoke-WebRequest $asset.browser_download_url -OutFile "$env:TEMP\quota-control-setup.exe" -ErrorAction Stop
Start-Process "$env:TEMP\quota-control-setup.exe"
```

Installs for the current user. The installer is not code-signed; Windows SmartScreen may ask for confirmation.

### macOS (Apple Silicon, macOS 14+)

```sh
curl -fsSL https://raw.githubusercontent.com/buidangminh23/quota-control/main/scripts/install-macos.sh | bash
```

Downloads the latest release, verifies its SHA-256 checksum, installs the app and opens it.

Or install with [Homebrew](https://github.com/buidangminh23/homebrew-tap):

```sh
brew install --cask buidangminh23/tap/quota-control
```

The cask follows each release within a few hours and links `usagectl` into Homebrew's `bin`.
For a manual install, download the `.dmg` and drag **Quota Control** to **Applications**.
The app is not notarized by Apple; a browser download may require **System Settings → Privacy & Security → Open Anyway**.

### Linux (x64)

The commands below require [GitHub CLI](https://cli.github.com/). Run them in a download folder.

**Ubuntu/Debian — `.deb`:**

```sh
gh release download --repo buidangminh23/quota-control --pattern '*_amd64.deb' --output quota-control.deb &&
sudo apt install ./quota-control.deb
```

**Other distributions — AppImage:**

```sh
gh release download --repo buidangminh23/quota-control --pattern '*_amd64.AppImage' --output quota-control.AppImage &&
chmod +x quota-control.AppImage &&
./quota-control.AppImage
```

A desktop with system tray support is recommended. If FUSE is unavailable, run `APPIMAGE_EXTRACT_AND_RUN=1 ./quota-control.AppImage`.

## Features

- Claude, Codex, Cursor, Copilot and many other AI services in one dashboard.
- Account limits, credits and reset countdowns, depending on what each service exposes.
- Failed reads retry when their backoff ends. A window awaiting reset confirmation does not hide other valid limits or credits on the same account. Unconfirmed or expired readings show no current value until a successful refresh; passing a reset never invents a full balance.
- Live subscription names update independently of quota failures. Card headers show renewal or paid-through dates explicitly confirmed by the provider, with the original verification time. Historical signup dates, invoice attempts, inactive plans and unverified estimates never set the paid period.
- Claude and Codex/ChatGPT Billing connect automatically at startup and after sign-in, using a saved official web session or the existing signed-in Chrome Default profile with remote debugging enabled. There is no separate Billing button or sign-in. Missing dates retry automatically with a delay capped at five minutes; confirmed dates refresh every five minutes. The approved Chrome connection is shared across providers and refreshes while it remains available. Only encrypted period metadata matched to the connected account and current plan is retained. Switching browser accounts or a temporary connection failure preserves each account's confirmed date until it expires or the provider confirms a cancellation, Free plan or revised period. Chrome must be running with its debugging connection available; other integrations use their own explicit API period when available.
- Local token history and estimated API-equivalent costs, separate from subscription charges.
- Quota notifications, a global shortcut and automatic updates.
- Dynamic Island and desktop widgets on macOS.

## Get started

1. Open Quota Control from the system tray or menu bar.
2. Existing Claude Code and Codex CLI logins appear automatically. Use **Accounts → +** to connect other accounts with the methods offered for each service.
3. Choose the accounts and readings to display in **Customize** and **Settings**.

New versions install on their own while the popup is closed; **Settings → App Updates** turns that off, and **Check Now** looks for one right away. Updates are verified with the release signing key.

The backend runs locally; provider requests go to the relevant services. Local token history covers this computer only.

## Command line and API

`usagectl` is installed with the app. Open a new terminal after the first launch:

```sh
usagectl
usagectl claude
usagectl codex --force
```

The CLI returns JSON and works with the app closed. While the app runs, the local API is available at
`http://127.0.0.1:6736/v1/limits`. It allows requests from any origin, so local programs and web pages can read these limits.

## Synchronize devices

Quota Control can exchange account metadata, preferences, layouts, and confirmed billing dates between devices through an existing authenticated SSH connection. Each device needs a version of `usagectl` that supports `--sync-export` and `--sync-import`. The export command writes a versioned JSON document to stdout; import reads that document from stdin.

Keep the transport configuration outside the repository. For example, a private `sync.json` can describe the local device and an SSH host alias:

```json
{
  "version": 1,
  "timeoutMs": 45000,
  "peers": [
    {
      "name": "local-device",
      "export": { "command": "usagectl", "args": ["--sync-export"] },
      "import": { "command": "usagectl", "args": ["--sync-import"] }
    },
    {
      "name": "other-device",
      "export": { "command": "ssh", "args": ["-o", "BatchMode=yes", "other-device", "usagectl", "--sync-export"] },
      "import": { "command": "ssh", "args": ["-o", "BatchMode=yes", "other-device", "usagectl", "--sync-import"] }
    }
  ]
}
```

Use an absolute executable path when `usagectl` is absent from a scheduler's or SSH session's PATH. Add another peer with the same structure for a third device, then run:

```sh
node scripts/sync-devices.mjs --config /absolute/path/sync.json --once
```

Use the operating system's scheduler, such as Windows Task Scheduler or a macOS LaunchAgent, to run this command every 60 seconds under the signed-in user's account. Prevent overlapping runs. The transport also holds a per-configuration lock, keeps payloads in memory, bounds subprocess time and output, and reports counts and error categories. Exit codes are `0` for a complete exchange, `1` for partial availability or a failed peer operation, and `2` for a configuration or lock failure. Available peers continue synchronizing when another device is offline; absence never deletes its data.

Preferences merge by field revision, with a stable device ID resolving concurrent edits to the same field. Provider visibility is stored per provider and applied only to providers known on the receiving device. Explicit removals carry tombstones so an older offline copy cannot restore them. Imported billing retains the provider's original observation time and is applied only to the exact locally connected account with a recently confirmed matching plan. Newer confirmed billing changes and cancellation records take precedence over older dates. Running apps reload imported preferences and account metadata automatically.

OAuth sessions, API keys, browser profiles and permissions, native OS registrations, and local token history remain on their original device. An account received without local credentials appears as requiring sign-in. Each device continues collecting its own billing through its locally authorized browser connection; synchronization does not copy or grant browser access.

## Development

Requires Rust, Node.js, pnpm and the [Tauri platform prerequisites](https://v2.tauri.app/start/prerequisites/).

```sh
pnpm install
pnpm tauri dev
```

Validate with `cargo test --workspace`, `pnpm test` and `pnpm build`. Build an installer on its target OS with `pnpm tauri build`.
See [scanner accounting](crates/uc-logscan/README.md) and [pricing provenance](crates/uc-pricing/README.md) for token and cost details.

## Releases

### Signing key

The Release workflow signs updater packages with the private key that matches the public key in `src-tauri/tauri.conf.json`. A repository administrator stores that existing private key in the GitHub Actions secret `TAURI_SIGNING_PRIVATE_KEY` and its passphrase, if used, in `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.

## License and credits

[MIT](LICENSE). Based on [OpenUsage](https://github.com/robinebers/openusage) by Robin Ebers; port by Bui Dang Minh.
Quota Control is an independent, unofficial port and is not affiliated with or endorsed by OpenUsage's author.
