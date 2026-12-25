# Patched dependencies

## glib 0.18.5

`glib/` is glib 0.18.5 exactly as published on crates.io (SHA-256
`233daaf6e83ae6a12a52055f568f9d7cf4671dabb78ff9560ab6da230ce00ee5`) with one change: the fix for
[GHSA-wrw7-89jp-8q8g](https://github.com/advisories/GHSA-wrw7-89jp-8q8g) (RUSTSEC-2024-0429),
backported from gtk-rs-core commit
[`b5a4071`](https://github.com/gtk-rs/gtk-rs-core/commit/b5a4071e439bef2b5eea76c3aa25e5ae84839e34)
([gtk-rs-core#1343](https://github.com/gtk-rs/gtk-rs-core/pull/1343)). Its `Cargo.toml` also
allows compiler warnings, which Cargo hid for the crates.io copy and would otherwise print 34 times
per Linux build.

`VariantStrIter::impl_get` passed `&p` to `g_variant_get_child`, which writes a string pointer
through it. With optimizations the compiler keeps `p` null, so iterating the strings of an `as`
`Variant` dereferences a null pointer. The fix passes `&mut p`. glib 0.20 ships it; the 0.18 branch
never had a release with it.

Only the Linux build compiles glib. Tauri 2's Linux crates (tao, wry, muda, tray-icon, webkit2gtk,
libappindicator) require gtk 0.18, and gtk 0.18 requires glib 0.18. The root `Cargo.toml` points
`[patch.crates-io]` at this folder, so Cargo builds this copy instead of the crates.io one.

`scripts/dependency-patches.test.mjs` fails when a crates.io glib older than 0.20 returns, when this
copy loses the fix, or when nothing needs this copy any more.

**Removing it:** once those crates depend on gtk 0.19 or later (glib 0.22), delete this folder and
the `[patch.crates-io]` entry, then run `cargo update -p glib`.

## tao 0.35.3

`tao/` is tao 0.35.3 as published on crates.io (SHA-256
`d1c93047acf68669466a34690ac58cca7010bd1b201e1ec86f1fd0a75d3dd4a9`), without its `Cargo.lock`, with one
change: `create_window` in `src/platform_impl/macos/window.rs` takes over the window it allocates
(`Retained::from_raw`) instead of adding a second reference to it (`Retained::retain`). Its
`Cargo.toml` also allows compiler warnings, which Cargo hid for the crates.io copy.

The second reference had no owner to release it, so macOS kept every window the app had ever closed.
The billing reader opens a hidden page every five minutes, and an app left running for six days
held 1.4 GB. Creating and closing 200 windows of 1120 × 800 took the unpatched copy from 6 MB to
152 MB with all 200 still alive; this copy stays at 15 MB with none.

Windows and Linux build the same copy, whose code for them is unchanged.

`scripts/dependency-patches.test.mjs` fails when a crates.io tao older than 0.37 returns, when this
copy loses the fix, or when nothing needs this copy any more.

**Removing it:** tao 0.37 rewrote the window class and owns it once. When Tauri depends on tao 0.37
or later, delete this folder and the `[patch.crates-io]` entry, then run `cargo update -p tao`.

## webview2-com 0.38.2

`webview2-com/` is webview2-com 0.38.2 as published on crates.io (SHA-256
`7130243a7a5b33c54a444e54842e6a9e133de08b5ad7b5861cd8ed9a6a5bc96a`), without its `Cargo.lock`, with one
change: `wait_with_pump` in `src/lib.rs` gives up after 60 seconds instead of waiting forever, or
after what `set_pump_timeout` says: hidden pages allow 5, since the popup cannot answer meanwhile. Its
`Cargo.toml` also allows compiler warnings, which Cargo hid for the crates.io copy.

wry waits there, on the UI thread, for WebView2 to create a page. On 24/12/2026 WebView2 never called
back for the hidden billing page, minutes after its runtime had been updated, and the app stood still
until it was restarted: no limits read, no local API, dashes on the strip. With the limit, creating
that page fails and the app carries on. A callback that comes later still finds its receiver, because
the crate's own helpers panic without one.

Only the Windows build compiles it.

`scripts/dependency-patches.test.mjs` fails when a crates.io webview2-com returns, or when this copy
loses the limit.

**Removing it:** once webview2-com or wry limits this wait itself, delete this folder and the
`[patch.crates-io]` entry, then run `cargo update -p webview2-com`.
