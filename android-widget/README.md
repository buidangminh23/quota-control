# Android home screen widget

This 6 × 2 widget displays four enabled Claude and Codex accounts from Quota Control on Windows. The PC sends a filtered snapshot to a paired Android 12+ tablet over ADB. The widget has no internet permission. It shows the oldest account timestamp, flags readings older than 20 minutes and hides expired percentages until a new reading arrives.

## Build and install

Use PowerShell 7.4+, JDK 21, Android SDK platform 36 with build tools 36.0.0, Node 24+ and the repository's installed pnpm dependencies. Set ANDROID_HOME and supply an existing private PKCS12 signing key with its password in QUOTA_KEY_PASSWORD. Keep the key outside the repository.

```powershell
./android-widget/build.ps1 -Key $KeyPath
adb -s $TabletAddress install --user 0 -r target/tablet/quota.apk
```

Add **Quota Control → Hạn mức AI** from the home screen widget picker.

## Sync

Create `%LOCALAPPDATA%\UsageControl\tablet.json` locally. Set `names` to the exact lowercase parts before @ across both services. The selected aliases must match four active accounts in total. Use the device serial from `adb -s $TabletAddress shell getprop ro.serialno`.

```json
{
  "names": ["first", "second", "third"],
  "count": 4,
  "serial": "TABLET_SERIAL",
  "address": "TABLET_ADDRESS:5555",
  "adb": "C:/Android/sdk/platform-tools/adb.exe"
}
```

Run `node target/tablet/publish.mjs --preview` locally to check the selection. The output contains private quota data. Run without the flag to publish once. For recurring sync copy the bundled publish.mjs to a stable location and schedule Node to run it every minute as the signed-in user. Keep Quota Control running with reset tracking enabled.

## Away from home

For a tablet already paired over ADB TCP and connected to Tailscale, add an optional `tailscale` object in tablet.json. Set `ip` to its private Tailscale IPv4 address, `nodeId` to the verified tablet's `Node.StableID` from `tailscale whois --json <ip>`, and `cli` to the absolute path of tailscale.exe. Keep both devices online. No router port forwarding is required. The tablet must still accept the paired PC on port 5555. A tablet reboot may stop this transport.

The publisher checks the Tailscale node and Android serial before delivering. It retries on each run, closes the connection it opened and falls back to existing paired local transports if necessary. Use `node target/tablet/publish.mjs --tailscale-only` to test without fallback. The latest successful receipt in `%LOCALAPPDATA%\UsageControl\tablet-delivery.json` records the route, delivery time, oldest reading timestamp and widget count.

Only announced Codex resets start the free-reset clock. Approximate dates use ~. A separate Claude countdown indicates a banked reset deadline. The widget cannot redeem resets.

Run `pnpm exec vitest run scripts/tablet-widget.test.mjs` to verify projection and announcements.
