# Quota Control: design rules

## Cross-platform parity

- Windows, macOS and Linux show the same UI. The popup is one shared web UI and must not branch by OS unless a system lacks the capability.
- The bar strip on all three has the colored brand logo, the window name (`5h`, `week`, `month`), two windows of one account stacked, right-aligned numbers, and white or black text following the bar.
- Only size may differ per system. A change to one system's strip is made for the other two in the same pass.
- Each strip kind is a row in `STRIP_METRICS` in `src/strip/render.ts`; `render.test.ts` pins the window name and logo color.

## Windows taskbar strip (fixed design)

- The strip sits inside the tray, in place of the app's icon, not as a separate island past the clock.
- Each account: brand mark in color, two stacked values, a small dim window name on the same baseline. The tray slot widens and shrinks with the number of accounts.
- In the WacOS menu bar the free space is limited. When the strip is too wide, narrow the gaps first, then drop the words both rows of an account share (`Gemini week` / `Gemini 5h`). Leave an account off only when that still does not fit. Text and logo sizes never change.
- Do not switch to another style (separate island, shrink to fit, white icons, no window name) unless asked.
- No build or restart may lose the user's chosen strip content, tab or layout.

## Linux top bar

- Never a plain text label. The strip is set as the indicator image, 24 px high at 1x, with an empty label. Do not render it at 2x. Target is GNOME.

## Reset tab

- The Codex and Claude screens use the same cards (`ResetParts.tsx`) built by the same builder, in the same order with the same wording. Change both together.
- They differ only where one source has no data; say which differences in the report.
- Test both screens, not only the one edited.

## macOS Dynamic Island and widgets

- Show what the popup shows: same cards, text, numbers, logo colors, theme and error lines. Where space is short, drop parts only; never change wording, numbers or colors.
- A popup UI change ships on the island and widgets in the same release.
- Before releasing, compare both against the popup using the same `glance.json` and theme.
- The running widget process must come from the installed app. Keep the step that stops stale widget processes and re-registers the extension; reloading timelines alone is not enough.
- macOS-only code (`src-tauri/macos/**`) is written and run on a Mac. Do not commit Swift that has not been run.

## Banned patterns

- No one-sided colored accent stripe on any card, row, selection or callout. Use a dot, a tag, a tinted block or an even 1 px border.

## Alignment and approval

- Alignment work uses the owner's spacing skill.
- Any new or changed UI needs screenshots of each state (default, loading, error, success) shown in the chat and the owner's approval before release.

## Performance

- Keep 60 fps; do not block the UI thread for more than 50 ms; animate only `transform` and `opacity`.
- Record installer size, JS bundle size and idle RAM in release notes; explain growth over 10 percent.

## CLI and API output

- `usagectl` returns JSON and works with the app closed. (README)
- The HTTP API stays compatible with the OpenUsage routes `/v1/limits` and `/v1/usage`. (SECURITY.md)
