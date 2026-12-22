mod account_commands;
mod activity_refresh;
mod app_api;
mod browser;
mod chat_commands;
mod chat_store;
mod cli_install;
mod cli_login;
mod commands;
pub mod exchange_rate;
mod glance;
mod insights_commands;
mod integrations;
mod ipc_guard;
mod limit_resets;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(all(test, any(windows, target_os = "linux")))]
mod popup_resize_test;
#[cfg(windows)]
mod popup_style;
#[cfg(all(test, windows))]
mod popup_visibility_test;
pub mod public_feeds;
mod service;
mod shortcut;
mod system;
mod taskbar_strip;
mod updates;
mod usage_commands;
#[cfg(windows)]
mod webview_cache;

use tauri::menu::{ContextMenu, Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalRect, PhysicalSize, WebviewUrl,
    WebviewWindowBuilder, WindowEvent,
};

use std::time::{Duration, Instant};

use service::{BackendService, safe_error};

/// How often the app looks for a CLI that signed in, out, or into another account. Opening the
/// popup looks as well.
const CLI_LOGIN_CHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// Keeps the log writer's worker alive; see [`flush_log`].
static LOG_GUARD: parking_lot::Mutex<Option<tracing_appender::non_blocking::WorkerGuard>> =
    parking_lot::Mutex::new(None);

/// Write out every queued log line before the process ends without unwinding (the update
/// handover exits or restarts in place). Lines logged afterwards are dropped.
pub(crate) fn flush_log() {
    drop(LOG_GUARD.lock().take());
}

fn unicode_gui_arguments(arguments: &[std::ffi::OsString]) -> Option<Vec<String>> {
    arguments
        .iter()
        .any(|argument| argument.to_str().is_none())
        .then(|| {
            arguments
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect()
        })
}

pub fn run() -> anyhow::Result<()> {
    #[cfg(not(windows))]
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--cli") {
        let arguments = std::env::args_os()
            .skip(2)
            .map(|argument| argument.to_string_lossy().into_owned());
        std::process::exit(uc_api::cli::main(arguments));
    }
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments.iter().any(|arg| arg == "--diagnose") {
        return diagnose();
    }
    if arguments.iter().any(|arg| arg == "--unregister-cli") {
        return cli_install::unregister().map_err(anyhow::Error::msg);
    }
    if let Some(arguments) = unicode_gui_arguments(&arguments) {
        std::process::Command::new(std::env::current_exe()?)
            .args(arguments)
            .spawn()?;
        return Ok(());
    }
    std::fs::create_dir_all(uc_core::paths::log_dir())?;
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix(uc_core::paths::LOG_FILE_PREFIX)
        .filename_suffix(uc_core::paths::LOG_FILE_SUFFIX)
        .max_log_files(uc_core::paths::LOG_FILES_KEPT)
        .build(uc_core::paths::log_dir())?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    *LOG_GUARD.lock() = Some(guard);
    tracing_subscriber::fmt()
        .with_writer(writer)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .try_init()
        .ok();
    if let Some(version) = updates::update_installing() {
        tracing::info!(target: "updates", "the update to {version} is still installing; this launch steps aside");
        flush_log();
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    gdk::set_allowed_backends("x11,wayland");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Err(error) = show_popup(app) {
                tracing::warn!("{error}");
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(shortcut::plugin())
        .plugin(tauri_plugin_autostart::Builder::new().app_name("Usage Control").build())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(ipc_guard::trusted_handler(tauri::generate_handler![
            commands::app_info,
            usage_commands::usage_summary,
            usage_commands::usage_ledger_info,
            usage_commands::exchange_rate,
            usage_commands::context_windows,
            insights_commands::model_quality,
            insights_commands::rescan_model_quality,
            insights_commands::public_feed,
            insights_commands::refresh_public_feed,
            commands::catalog,
            commands::engine_state,
            commands::refresh,
            limit_resets::redeem_limit_reset,
            commands::set_enabled_providers,
            commands::load_document,
            commands::save_document,
            commands::resize_popup,
            commands::hide_popup,
            commands::open_url,
            commands::copy_text,
            commands::system_time_zone,
            commands::set_tray_icon,
            commands::quit_app,
            account_commands::list_accounts,
            account_commands::begin_account_login,
            account_commands::reopen_account_login,
            account_commands::cancel_account_login,
            account_commands::remove_account,
            account_commands::list_services,
            account_commands::add_api_key,
            account_commands::remove_api_key,
            account_commands::dismiss_detected_card,
            account_commands::restore_dismissed_cards,
            account_commands::begin_cli_login,
            account_commands::list_removed_logins,
            account_commands::restore_removed_logins,
            chat_commands::list_chat_sessions,
            chat_commands::create_chat_session,
            chat_commands::open_chat_session,
            chat_commands::open_account_billing,
            system::system_notification_access,
            system::request_system_notification_access,
            system::send_system_notification,
            system::system_launch_at_login,
            system::set_system_launch_at_login,
            taskbar_strip::taskbar_info,
            taskbar_strip::set_taskbar_strip,
            glance::set_glance,
            shortcut::global_shortcut,
            shortcut::set_global_shortcut,
            shortcut::pause_global_shortcut,
            updates::update_status,
            updates::check_for_update,
            updates::install_update,
            updates::acknowledge_update,
        ]))
        .setup(|app| {
            #[cfg(windows)]
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                webview_cache::trim_after_update(
                    &std::path::Path::new(&local).join("com.buidangminh.usagecontrol"),
                    env!("CARGO_PKG_VERSION"),
                );
            }
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            system::keep_launch_at_login(app.handle());
            app.manage(integrations::IntegrationStore::default_store());
            app.manage(usage_commands::UsageService::new()?);
            app.manage(insights_commands::InsightsService::new());
            let accounts = account_commands::Accounts::new(
                std::sync::Arc::new(uc_accounts::AccountStore::default_store()),
                uc_accounts::KeyStore::default_store(),
            );
            let runtimes = accounts.runtimes().map_err(anyhow::Error::msg)?;
            let service = BackendService::new(runtimes, &accounts.new_card_ids())?;
            app.manage(accounts);
            app.manage(service);
            app.manage(chat_store::ChatStore::default_store());
            app.manage(chat_commands::ChatWindows::default());
            #[cfg(target_os = "linux")]
            {
                use gdk::prelude::*;
                let native = gdk::Display::default().is_some_and(|display| display.type_().name() == "GdkWaylandDisplay");
                let session = std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind == "wayland")
                    || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty());
                app.manage(WaylandDisplay(native || session));
            }
            app.manage(PopupAnchor::default());
            app.manage(PopupClicks::default());
            app.manage(commands::TrayImage::default());
            app.manage(limit_resets::Redemptions::default());
            app.manage(updates::Updates::new(app.handle()));
            app.manage(glance::Glance::default());
            let window =
                WebviewWindowBuilder::new(app, "popup", WebviewUrl::App("index.html".into()))
                    .title("Quota Control")
                    .inner_size(320.0, 400.0)
                    .resizable(false)
                    .decorations(false)
                    .skip_taskbar(true)
                    .always_on_top(true)
                    .visible(false)
                    .build()?;
            #[cfg(target_os = "macos")]
            macos::configure_popup(&window);
            #[cfg(windows)]
            if !popup_style::keep_off_docks(window.hwnd()?.0) {
                tracing::warn!("the popup may show a button on docks");
            }
            let handle = app.handle().clone();
            window.on_window_event(move |event| match event {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let _ = hide_popup(&handle);
                }
                WindowEvent::Focused(false) => {
                    if popup_visible(&handle) {
                        *handle.state::<PopupClicks>().blurred_at.lock() = Some(Instant::now());
                    }
                    let _ = hide_popup(&handle);
                }
                _ => {}
            });
            let menu = tray_menu(app.handle()).map_err(anyhow::Error::msg)?;
            TrayIconBuilder::with_id("main")
                .icon(tray_icon(app.handle())?)
                .icon_as_template(cfg!(target_os = "macos"))
                .tooltip("Quota Control")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        let _ = show_popup(app);
                    }
                    "refresh" => {
                        let engine = app.state::<BackendService>().engine();
                        tauri::async_runtime::spawn(async move {
                            engine.refresh_all(true).await;
                        });
                    }
                    "update" => {
                        let _ = show_popup(app);
                        let app = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let updates = app.state::<updates::Updates>();
                            if updates.status().available.is_none() {
                                updates.check(&app, true).await;
                            }
                        });
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state,
                        ..
                    } = event
                    else {
                        return;
                    };
                    let app = tray.app_handle();
                    let pressed_at = &app.state::<PopupClicks>().tray_pressed_at;
                    if button_state == MouseButtonState::Down {
                        *pressed_at.lock() = Some(Instant::now());
                        return;
                    }
                    let pressed = pressed_at.lock().take();
                    if let Err(error) = click_popup(app, None, pressed) {
                        tracing::warn!("{error}");
                    }
                })
                .build(app)?;
            let strip_app = app.handle().clone();
            let cover_app = app.handle().clone();
            app.manage(taskbar_strip::TaskbarStrip::install(
                app.handle(),
                move |click| {
                    let result = match click.button {
                        taskbar_strip::StripButton::Primary => {
                            click_popup(&strip_app, Some(click.bounds), click.pressed_at)
                        }
                        taskbar_strip::StripButton::Secondary => show_tray_menu(&strip_app),
                    };
                    if let Err(error) = result {
                        tracing::warn!("{error}");
                    }
                },
                move |slot| {
                    cover_app
                        .state::<commands::TrayImage>()
                        .set_slot(&cover_app, slot);
                },
            ));
            #[cfg(target_os = "macos")]
            {
                macos::start_island(app.handle());
                glance::start_widget_requests(app.handle());
                macos::adopt_current_widget();
                system::start(app.handle());
            }
            app.state::<BackendService>().start(app.handle());
            app.state::<updates::Updates>().start(app.handle());
            usage_commands::start(app.handle());
            insights_commands::start(app.handle());
            let label_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                account_commands::backfill_account_labels(&label_app).await;
            });
            let cli_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut ticks = tokio::time::interval(CLI_LOGIN_CHECK);
                ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ticks.tick().await;
                loop {
                    ticks.tick().await;
                    account_commands::sync_logins(&cli_app).await;
                }
            });
            tauri::async_runtime::spawn(activity_refresh::run(app.handle().clone()));
            tauri::async_runtime::spawn(chat_commands::run_billing_reader(app.handle().clone()));
            tauri::async_runtime::spawn(run_device_sync_updates(app.handle().clone()));
            if let Err(error) = shortcut::restore(app.handle()) {
                tracing::warn!("The saved global shortcut is unavailable: {error}");
            }
            cli_install::sync_at_launch();
            let api_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                match uc_api::server::bind().await {
                    Ok(listener) => {
                        tracing::info!(target: "local_api", "listening on 127.0.0.1:{}", uc_api::server::PORT);
                        let handler = app_api::handler(api_app.clone());
                        uc_api::server::serve_with(
                            listener,
                            move || api_app.state::<BackendService>().api_state(),
                            Some(handler),
                        )
                        .await;
                    }
                    Err(error) => tracing::info!(target: "local_api", "disabled: {error}"),
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())?
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event
                && let Err(error) = show_popup(app)
            {
                tracing::warn!("{error}");
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
    Ok(())
}

/// The tray's resting icon: the app icon, or on macOS a monochrome gauge that the menu bar tints.
fn tray_icon(app: &AppHandle) -> Result<tauri::image::Image<'static>, String> {
    #[cfg(target_os = "macos")]
    {
        let _ = app;
        menu_bar_icon().map_err(safe_error)
    }
    #[cfg(not(target_os = "macos"))]
    {
        app.default_window_icon()
            .map(|icon| icon.clone().to_owned())
            .ok_or_else(|| "Missing app icon".to_owned())
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn menu_bar_icon() -> tauri::Result<tauri::image::Image<'static>> {
    tauri::image::Image::from_bytes(include_bytes!("../icons/menubar-template.png"))
}

/// Whether native text (menus, notifications) should be English; the popup's language setting.
pub(crate) fn english(app: &AppHandle) -> bool {
    app.state::<BackendService>()
        .load("settings")
        .ok()
        .flatten()
        .and_then(|value| {
            value
                .get("language")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
        })
        .is_some_and(|language| language == "en")
}

fn tray_menu(app: &AppHandle) -> Result<Menu<tauri::Wry>, String> {
    let english = english(app);
    let text = |vi, en| if english { en } else { vi };
    let show = MenuItem::with_id(
        app,
        "show",
        text("Mở Quota Control", "Show Quota Control"),
        true,
        None::<&str>,
    )
    .map_err(safe_error)?;
    let refresh = MenuItem::with_id(
        app,
        "refresh",
        text("Cập nhật hạn mức", "Refresh usage"),
        true,
        None::<&str>,
    )
    .map_err(safe_error)?;
    let update = app
        .state::<updates::Updates>()
        .menu_label(english)
        .map(|label| MenuItem::with_id(app, "update", label, true, None::<&str>))
        .transpose()
        .map_err(safe_error)?;
    let quit = MenuItem::with_id(app, "quit", text("Thoát", "Quit"), true, None::<&str>)
        .map_err(safe_error)?;
    let mut items: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = vec![&show, &refresh];
    if let Some(update) = &update {
        items.push(update);
    }
    items.push(&quit);
    Menu::with_items(app, &items).map_err(safe_error)
}

pub(crate) fn update_tray_menu(app: &AppHandle) -> Result<(), String> {
    if let Some(tray) = app.tray_by_id("main") {
        tray.set_menu(Some(tray_menu(app)?)).map_err(safe_error)?;
    }
    Ok(())
}

pub(crate) fn popup_visible(app: &AppHandle) -> bool {
    app.get_webview_window("popup")
        .and_then(|window| window.is_visible().ok())
        .unwrap_or(false)
}

fn toggle_popup(app: &AppHandle, anchor: Option<PhysicalRect<i32, u32>>) -> Result<(), String> {
    if popup_visible(app) {
        hide_popup(app)
    } else {
        show_popup_at(app, anchor)
    }
}

/// How long before a click's press the popup may have hidden and still count as closed by that
/// click: its focus loss and the press reach the app on different threads, a little apart.
const CLICK_CLOSE_SLACK: Duration = Duration::from_millis(150);

/// Without a recorded press, how recent a hide must be to count as closed by the click.
const CLICK_CLOSE_WINDOW: Duration = Duration::from_millis(500);

/// When the popup last hid because it lost focus, and when the tray icon's button last went down.
#[derive(Default)]
struct PopupClicks {
    blurred_at: parking_lot::Mutex<Option<Instant>>,
    tray_pressed_at: parking_lot::Mutex<Option<Instant>>,
}

/// Whether a click that ended at `now` closed the popup rather than asking for it. Pressing the
/// tray icon or the taskbar strip takes focus from an open popup, which hides it before the
/// button comes back up, so the popup is already gone when the click arrives.
fn closed_by_click(pressed_at: Option<Instant>, blurred_at: Option<Instant>, now: Instant) -> bool {
    let Some(blurred) = blurred_at.filter(|blurred| *blurred <= now) else {
        return false;
    };
    match pressed_at {
        Some(pressed) => blurred + CLICK_CLOSE_SLACK >= pressed,
        None => now.duration_since(blurred) <= CLICK_CLOSE_WINDOW,
    }
}

/// A primary click on the tray icon or the taskbar strip: opens the popup, and closes it when it is
/// open, including when the click's own press already hid it.
fn click_popup(
    app: &AppHandle,
    anchor: Option<PhysicalRect<i32, u32>>,
    pressed_at: Option<Instant>,
) -> Result<(), String> {
    let blurred_at = app.state::<PopupClicks>().blurred_at.lock().take();
    if !popup_visible(app) && closed_by_click(pressed_at, blurred_at, Instant::now()) {
        return Ok(());
    }
    toggle_popup(app, anchor)
}

/// The tray icon's menu at the pointer, for a right click on the taskbar strip.
fn show_tray_menu(app: &AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("popup")
        .ok_or("Popup is unavailable")?;
    tray_menu(app)?
        .popup(window.as_ref().window())
        .map_err(safe_error)
}

pub(crate) fn show_popup(app: &AppHandle) -> Result<(), String> {
    show_popup_at(app, None)
}

/// Show the popup under `anchor`: the Dynamic Island's rectangle, in global points on macOS.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn show_popup_anchored(
    app: &AppHandle,
    anchor: PhysicalRect<i32, u32>,
) -> Result<(), String> {
    show_popup_at(app, Some(anchor))
}

/// Show the popup against `anchor` (a screen rectangle in physical pixels, such as the taskbar
/// strip), or against the tray icon when there is none.
fn show_popup_at(app: &AppHandle, anchor: Option<PhysicalRect<i32, u32>>) -> Result<(), String> {
    let window = app
        .get_webview_window("popup")
        .ok_or("Popup is unavailable")?;
    #[cfg(target_os = "linux")]
    let anchor = anchor.or_else(|| linux_panel_anchor(&window));
    *app.state::<PopupAnchor>().0.lock() = anchor;
    position_popup(app)?;
    #[cfg(target_os = "macos")]
    macos::set_popup_visible(true);
    if let Some(strip) = app.try_state::<taskbar_strip::TaskbarStrip>() {
        strip.set_popup_visible(true);
    }
    #[cfg(windows)]
    webview_cache::set_memory_target(&window, false);
    set_popup_window_visible(&window, true)?;
    window.set_focus().map_err(safe_error)?;
    window.emit("popup-visibility", true).map_err(safe_error)?;
    if let Some(updates) = app.try_state::<updates::Updates>() {
        updates.popup_seen();
    }
    app.state::<BackendService>().engine().wake();
    let handle = app.clone();
    tauri::async_runtime::spawn(async move { account_commands::sync_logins(&handle).await });
    Ok(())
}

fn hide_popup(app: &AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("popup")
        .ok_or("Popup is unavailable")?;
    set_popup_window_visible(&window, false)?;
    #[cfg(windows)]
    webview_cache::set_memory_target(&window, true);
    if let Some(updates) = app.try_state::<updates::Updates>() {
        updates.popup_seen();
    }
    #[cfg(target_os = "macos")]
    macos::set_popup_visible(false);
    if let Some(strip) = app.try_state::<taskbar_strip::TaskbarStrip>() {
        strip.set_popup_visible(false);
    }
    window.emit("popup-visibility", false).map_err(safe_error)
}

/// Show or hide the popup's window. The window library acts only when its own record of the
/// window's visibility changes, so once another program had shown or hidden the popup a request
/// changed nothing: a popup a UI probe showed could never be closed (10/10/2026). On Windows the
/// native window is therefore brought in line after the request, on the window's own thread.
fn set_popup_window_visible(window: &tauri::WebviewWindow, visible: bool) -> Result<(), String> {
    if visible {
        window.show()
    } else {
        window.hide()
    }
    .map_err(safe_error)?;
    #[cfg(windows)]
    {
        let native = window.clone();
        window
            .run_on_main_thread(move || {
                if let Ok(hwnd) = native.hwnd()
                    && match_native_visibility(hwnd.0, visible)
                {
                    let (found, done) = if visible {
                        ("hidden", "showed")
                    } else {
                        ("shown", "hid")
                    };
                    tracing::info!("the popup was {found} outside the app; {done} it");
                }
            })
            .map_err(safe_error)?;
    }
    Ok(())
}

/// Make a native window visible (without activating it) or hidden when it is not already;
/// whether it had to.
#[cfg(windows)]
fn match_native_visibility(hwnd: windows_sys::Win32::Foundation::HWND, visible: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsWindowVisible, SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow,
    };
    if (unsafe { IsWindowVisible(hwnd) } != 0) == visible {
        return false;
    }
    unsafe { ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
    true
}

/// Gap, in physical pixels, between the popup and the rectangle it opens against.
const POPUP_GAP: i32 = 8;

/// What the popup was last opened against (`None`: the tray icon), so resizes keep it there. On
/// macOS the rectangle is in global points, elsewhere in physical pixels.
#[derive(Default)]
struct PopupAnchor(parking_lot::Mutex<Option<PhysicalRect<i32, u32>>>);

fn rect_center(rect: PhysicalRect<i32, u32>) -> PhysicalPosition<i32> {
    PhysicalPosition::new(
        rect.position.x + rect.size.width as i32 / 2,
        rect.position.y + rect.size.height as i32 / 2,
    )
}

pub(crate) fn popup_work_area(monitor: &tauri::Monitor) -> PhysicalRect<i32, u32> {
    let area = *monitor.work_area();
    #[cfg(target_os = "linux")]
    let area = linux_popup_work_area(area, monitor.scale_factor());
    area
}

#[cfg(any(target_os = "linux", test))]
fn linux_popup_work_area(mut area: PhysicalRect<i32, u32>, scale: f64) -> PhysicalRect<i32, u32> {
    area.size.height = area.size.height.min(
        ((f64::from(area.size.height) * 0.8 + 16.0 * scale).min(816.0 * scale)).floor() as u32,
    );
    area
}

/// Whether the session is Wayland, whichever backend the app itself runs on. Under XWayland the X
/// server sees the pointer only over X11 windows, so a click on the shell's panel reads wherever the
/// pointer last left one: the popup opened at that stale spot, often the screen's left edge
/// (12/12/2026). Native Wayland reports no pointer at all.
#[cfg(target_os = "linux")]
struct WaylandDisplay(bool);

#[cfg(target_os = "linux")]
fn linux_panel_anchor(window: &tauri::WebviewWindow) -> Option<PhysicalRect<i32, u32>> {
    let wayland = window.state::<WaylandDisplay>().0;
    let pointer = window
        .cursor_position()
        .ok()
        .and_then(|p| panel_pointer(p.x, p.y, wayland));
    let monitor = pointer
        .and_then(|pointer| linux_monitor_at_point(window, pointer))
        .or_else(|| window.current_monitor().ok().flatten())
        .or_else(|| window.primary_monitor().ok().flatten())?;
    Some(panel_anchor(*monitor.work_area(), pointer))
}

#[cfg(any(target_os = "linux", test))]
fn panel_pointer(x: f64, y: f64, wayland: bool) -> Option<PhysicalPosition<i32>> {
    (!wayland).then(|| PhysicalPosition::new(x.round() as i32, y.round() as i32))
}

#[cfg(any(target_os = "linux", test))]
fn panel_anchor(
    area: PhysicalRect<i32, u32>,
    pointer: Option<PhysicalPosition<i32>>,
) -> PhysicalRect<i32, u32> {
    let right = area.position.x + area.size.width.saturating_sub(1) as i32;
    let top = area.position.y;
    let bottom = top + area.size.height.saturating_sub(1) as i32;
    let point = pointer.unwrap_or(PhysicalPosition::new(right, top));
    let y = if point.y.abs_diff(top) <= point.y.abs_diff(bottom) {
        top
    } else {
        bottom
    };
    PhysicalRect {
        position: PhysicalPosition::new(point.x.clamp(area.position.x, right), y),
        size: PhysicalSize::new(0, 0),
    }
}

#[cfg(target_os = "linux")]
fn linux_monitor_at_point(
    window: &tauri::WebviewWindow,
    point: PhysicalPosition<i32>,
) -> Option<tauri::Monitor> {
    window
        .available_monitors()
        .ok()?
        .into_iter()
        .find(|monitor| {
            contains(
                PhysicalRect {
                    position: *monitor.position(),
                    size: *monitor.size(),
                },
                point,
            )
        })
}

#[cfg(not(target_os = "macos"))]
type AnchorMonitor = (Option<PhysicalRect<i32, u32>>, Option<tauri::Monitor>);

#[cfg(not(target_os = "macos"))]
fn popup_anchor_monitor(
    app: &AppHandle,
    window: &tauri::WebviewWindow,
) -> Result<AnchorMonitor, String> {
    let scale = window.scale_factor().map_err(safe_error)?;
    let stored = *app.state::<PopupAnchor>().0.lock();
    let anchor = stored.or_else(|| {
        app.tray_by_id("main")
            .and_then(|tray| tray.rect().ok().flatten())
            .map(|rect| PhysicalRect {
                position: rect.position.to_physical::<i32>(scale),
                size: rect.size.to_physical::<u32>(scale),
            })
    });
    let monitor = if let Some(rect) = anchor {
        let center = rect_center(rect);
        #[cfg(target_os = "linux")]
        let monitor = linux_monitor_at_point(window, center);
        #[cfg(not(target_os = "linux"))]
        let monitor = window
            .monitor_from_point(f64::from(center.x), f64::from(center.y))
            .map_err(safe_error)?;
        monitor
    } else {
        window.current_monitor().map_err(safe_error)?
    }
    .or(window.primary_monitor().map_err(safe_error)?);
    Ok((anchor, monitor))
}

/// Center the popup on its anchor (falling back to the tray icon), opening away from the screen
/// edge the anchor sits on and staying inside that monitor's work area.
#[cfg(not(target_os = "macos"))]
fn position_popup(app: &AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("popup")
        .ok_or("Popup is unavailable")?;
    let (anchor, monitor) = popup_anchor_monitor(app, &window)?;
    if let Some(monitor) = monitor {
        let area = popup_work_area(&monitor);
        let outer = window.outer_size().map_err(safe_error)?;
        let inner = window.inner_size().map_err(safe_error)?;
        let fitted = popup_fitted_inner_size(inner, outer, area.size, monitor.scale_factor());
        if fitted != inner {
            window.set_size(fitted).map_err(safe_error)?;
        }
        let size = PhysicalSize::new(
            fitted
                .width
                .saturating_add(outer.width.saturating_sub(inner.width)),
            fitted
                .height
                .saturating_add(outer.height.saturating_sub(inner.height)),
        );
        let origin = popup_origin(anchor, *monitor.work_area(), size);
        if window.outer_position().map_err(safe_error)? != origin {
            window.set_position(origin).map_err(safe_error)?;
        }
    }
    Ok(())
}

#[cfg(any(not(target_os = "macos"), test))]
fn popup_requested_inner_size(
    height: f64,
    inner: PhysicalSize<u32>,
    outer: PhysicalSize<u32>,
    work_area: Option<PhysicalSize<u32>>,
    scale: f64,
) -> PhysicalSize<u32> {
    let Some(work_area) = work_area else {
        return tauri::LogicalSize::new(320.0, height.clamp(80.0, 800.0)).to_physical(scale);
    };
    let requested = tauri::LogicalSize::new(320.0, height.max(80.0)).to_physical(scale);
    let frame = PhysicalSize::new(
        outer.width.saturating_sub(inner.width),
        outer.height.saturating_sub(inner.height),
    );
    popup_size_within_work_area(requested, frame, work_area, scale)
}

#[cfg(any(not(target_os = "macos"), test))]
fn popup_fitted_inner_size(
    inner: PhysicalSize<u32>,
    outer: PhysicalSize<u32>,
    work_area: PhysicalSize<u32>,
    scale: f64,
) -> PhysicalSize<u32> {
    let frame = PhysicalSize::new(
        outer.width.saturating_sub(inner.width),
        outer.height.saturating_sub(inner.height),
    );
    popup_size_within_work_area(inner, frame, work_area, scale)
}

#[cfg(any(not(target_os = "macos"), test))]
fn popup_size_within_work_area(
    requested: PhysicalSize<u32>,
    frame: PhysicalSize<u32>,
    work_area: PhysicalSize<u32>,
    scale: f64,
) -> PhysicalSize<u32> {
    let margin = (16.0 * scale).ceil() as u32;
    let maximum = |area: u32, frame: u32| area.saturating_sub(margin).saturating_sub(frame).max(1);
    PhysicalSize::new(
        requested.width.min(maximum(work_area.width, frame.width)),
        requested
            .height
            .min(maximum(work_area.height, frame.height)),
    )
}

/// macOS works in global points throughout: displays may mix backing scales, tao reads a monitor
/// lookup point as points, and a logical position is placed exactly. Each monitor's physical
/// frame is turned back into points with its own scale, and so is the tray icon's rectangle.
/// A display in points: its bounds, its work area and its backing scale.
#[cfg(target_os = "macos")]
type DisplayPoints = (PhysicalRect<i32, u32>, PhysicalRect<i32, u32>, f64);

#[cfg(target_os = "macos")]
fn position_popup(app: &AppHandle) -> Result<(), String> {
    let window = app
        .get_webview_window("popup")
        .ok_or("Popup is unavailable")?;
    let window_scale = window.scale_factor().map_err(safe_error)?;
    let outer = window.outer_size().map_err(safe_error)?;
    let size = PhysicalSize::new(
        (f64::from(outer.width) / window_scale).round() as u32,
        (f64::from(outer.height) / window_scale).round() as u32,
    );
    let monitors: Vec<DisplayPoints> = window
        .available_monitors()
        .map_err(safe_error)?
        .iter()
        .map(|monitor| {
            let scale = monitor.scale_factor();
            let bounds = PhysicalRect {
                position: *monitor.position(),
                size: *monitor.size(),
            };
            (
                in_points(bounds, scale),
                in_points(*monitor.work_area(), scale),
                scale,
            )
        })
        .collect();
    let containing = |rect: PhysicalRect<i32, u32>| {
        let center = rect_center(rect);
        monitors
            .iter()
            .find(|(bounds, _, _)| contains(*bounds, center))
    };
    let stored = *app.state::<PopupAnchor>().0.lock();
    let anchor = stored.or_else(|| {
        let rect = app.tray_by_id("main")?.rect().ok().flatten()?;
        let physical = PhysicalRect {
            position: rect.position.to_physical::<i32>(1.0),
            size: rect.size.to_physical::<u32>(1.0),
        };
        monitors
            .iter()
            .map(|(bounds, _, scale)| (*bounds, in_points(physical, *scale)))
            .find(|(bounds, candidate)| contains(*bounds, rect_center(*candidate)))
            .map(|(_, candidate)| candidate)
    });
    let area = anchor
        .and_then(|rect| containing(rect).map(|(_, area, _)| *area))
        .or_else(|| {
            let primary = window.primary_monitor().ok().flatten()?;
            Some(in_points(*primary.work_area(), primary.scale_factor()))
        });
    if let Some(area) = area {
        let origin = popup_origin(anchor, area, size);
        window
            .set_position(tauri::LogicalPosition::new(
                f64::from(origin.x),
                f64::from(origin.y),
            ))
            .map_err(safe_error)?;
    }
    Ok(())
}

/// `rect` in physical pixels of a display with backing `scale`, as whole points.
#[cfg(target_os = "macos")]
fn in_points(rect: PhysicalRect<i32, u32>, scale: f64) -> PhysicalRect<i32, u32> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let points = |value: f64| (value / scale).round();
    PhysicalRect {
        position: PhysicalPosition::new(
            points(f64::from(rect.position.x)) as i32,
            points(f64::from(rect.position.y)) as i32,
        ),
        size: PhysicalSize::new(
            points(f64::from(rect.size.width)) as u32,
            points(f64::from(rect.size.height)) as u32,
        ),
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn contains(rect: PhysicalRect<i32, u32>, point: PhysicalPosition<i32>) -> bool {
    point.x >= rect.position.x
        && point.y >= rect.position.y
        && point.x < rect.position.x + rect.size.width as i32
        && point.y < rect.position.y + rect.size.height as i32
}

/// The popup's top-left: centered on `anchor` and opening away from the screen edge it sits on,
/// kept inside `area`; with no anchor, the area's bottom-right corner.
fn popup_origin(
    anchor: Option<PhysicalRect<i32, u32>>,
    area: PhysicalRect<i32, u32>,
    size: PhysicalSize<u32>,
) -> PhysicalPosition<i32> {
    let min_x = area.position.x;
    let min_y = area.position.y;
    let max_x = (min_x + area.size.width as i32 - size.width as i32).max(min_x);
    let max_y = (min_y + area.size.height as i32 - size.height as i32).max(min_y);
    let Some(rect) = anchor else {
        return PhysicalPosition::new(max_x, max_y);
    };
    let top = rect.position.y;
    let x = rect_center(rect).x - size.width as i32 / 2;
    let y = if top < min_y + area.size.height as i32 / 2 {
        top + rect.size.height as i32 + POPUP_GAP
    } else {
        top - size.height as i32 - POPUP_GAP
    };
    PhysicalPosition::new(x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

async fn run_device_sync_updates(app: AppHandle) {
    let mut revision = uc_providers::device_sync::status_revision().unwrap_or_default();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let Ok(Ok(changes)) = tauri::async_runtime::spawn_blocking(move || {
            uc_providers::device_sync::billing_changes_since(revision)
        })
        .await
        else {
            continue;
        };
        if changes.revision == revision {
            continue;
        }
        revision = changes.revision;
        let service = app.state::<BackendService>();
        if let Err(error) = service.apply_saved_provider_selection() {
            tracing::warn!(%error, "Synchronized provider selection could not be applied");
        }
        let engine = service.engine();
        let _ = app.emit_to("popup", "documents-changed", ());
        let _ = app.emit_to("popup", "catalog-changed", engine.catalog());
        chat_commands::refresh_changed_billing_accounts(&engine, &changes.accounts).await;
    }
}

fn diagnose() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let mut runtimes = uc_providers::default_runtimes();
        let services = uc_api::ServiceCards::scan(
            uc_accounts::KeyStore::default_store(),
            uc_services::Roots::system(),
        );
        runtimes.extend(services.runtimes());
        runtimes.push(std::sync::Arc::new(uc_logscan::LocalHistoryRuntime::new(
            uc_logscan::LogSource::Claude,
        )));
        runtimes.push(std::sync::Arc::new(uc_logscan::LocalHistoryRuntime::new(
            uc_logscan::LogSource::Codex,
        )));
        let mut summary = Vec::new();
        for provider in runtimes {
            let snapshot = provider.refresh(uc_core::RefreshContext::manual()).await;
            summary.push(serde_json::json!({
                "provider": provider.provider().id,
                "status": if snapshot.error_category.is_some() { "error" } else { "ok" },
                "error": snapshot.error_text(),
                "metrics": snapshot.lines.iter().map(|line| line.label()).collect::<Vec<_>>(),
                "warning": snapshot.warning,
            }));
        }
        println!("{}", serde_json::to_string_pretty(&summary)?);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn startup_flags_accept_non_unicode_arguments() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let args = [OsString::from_vec(vec![0xff]), OsString::from("--diagnose")];
        let normalized = super::unicode_gui_arguments(&args).unwrap();
        assert_eq!(normalized, ["\u{fffd}", "--diagnose"]);
        assert!(super::unicode_gui_arguments(&[OsString::from("--valid")]).is_none());
    }
    use super::*;

    #[test]
    fn a_click_whose_press_hid_the_popup_leaves_it_closed() {
        let pressed = Instant::now();
        let after = |ms| pressed + Duration::from_millis(ms);
        assert!(closed_by_click(Some(pressed), Some(after(40)), after(120)));
        assert!(closed_by_click(Some(after(20)), Some(pressed), after(120)));
    }

    #[test]
    fn a_popup_that_hid_before_the_press_opens_again() {
        let blurred = Instant::now();
        let after = |ms| blurred + Duration::from_millis(ms);
        assert!(!closed_by_click(
            Some(after(400)),
            Some(blurred),
            after(480)
        ));
        assert!(!closed_by_click(
            Some(after(5_000)),
            Some(blurred),
            after(5_080)
        ));
        assert!(!closed_by_click(Some(after(400)), None, after(480)));
        assert!(!closed_by_click(None, None, after(10)));
    }

    #[test]
    fn without_a_press_only_a_recent_hide_counts() {
        let blurred = Instant::now();
        let after = |ms| blurred + Duration::from_millis(ms);
        assert!(closed_by_click(None, Some(blurred), after(200)));
        assert!(!closed_by_click(None, Some(blurred), after(1_500)));
    }

    const POPUP: PhysicalSize<u32> = PhysicalSize {
        width: 336,
        height: 797,
    };

    fn rect(x: i32, y: i32, width: u32, height: u32) -> PhysicalRect<i32, u32> {
        PhysicalRect {
            position: PhysicalPosition::new(x, y),
            size: PhysicalSize::new(width, height),
        }
    }

    /// A 1080p monitor with a 56 px taskbar along the bottom.
    fn work_area() -> PhysicalRect<i32, u32> {
        rect(0, 0, 1920, 1024)
    }

    fn strip() -> PhysicalRect<i32, u32> {
        rect(1469, 1024, 125, 56)
    }

    #[test]
    fn a_rectangle_contains_its_near_edges_but_not_its_far_ones() {
        let area = rect(0, 0, 100, 50);
        assert!(contains(area, PhysicalPosition::new(0, 0)));
        assert!(contains(area, PhysicalPosition::new(99, 49)));
        assert!(!contains(area, PhysicalPosition::new(100, 10)));
        assert!(!contains(area, PhysicalPosition::new(10, -1)));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn each_display_turns_back_into_points_with_its_own_scale() {
        let built_in = in_points(rect(0, 0, 2940, 1912), 2.0);
        assert_eq!((built_in.size.width, built_in.size.height), (1470, 956));
        let external = in_points(rect(1470, 0, 1920, 1080), 1.0);
        assert_eq!((external.position.x, external.size.width), (1470, 1920));
        let island = rect(582, 0, 307, 32);
        assert!(contains(built_in, rect_center(island)));
        assert!(!contains(external, rect_center(island)));
        assert_eq!(in_points(rect(10, 10, 20, 20), f64::NAN).size.width, 20);
    }

    #[test]
    fn opens_centered_above_a_strip_on_a_bottom_taskbar() {
        let origin = popup_origin(Some(strip()), work_area(), POPUP);
        assert_eq!((origin.x, origin.y), (1363, 219));
    }

    #[test]
    fn panel_anchor_uses_the_pointer_edge_and_handles_wayland_without_a_pointer() {
        let area = rect(100, 20, 800, 600);
        assert_eq!(
            panel_anchor(area, panel_pointer(245.0, 618.0, false)).position,
            PhysicalPosition::new(245, 619)
        );
        assert_eq!(
            panel_anchor(area, panel_pointer(0.0, 0.0, true)).position,
            PhysicalPosition::new(899, 20)
        );
        assert!(panel_pointer(0.0, 0.0, false).is_some());
        // A stale XWayland reading from the screen's left side must not move the popup there.
        assert_eq!(
            panel_anchor(area, panel_pointer(14.0, 37.0, true)).position,
            PhysicalPosition::new(899, 20)
        );
    }

    #[test]
    fn opens_below_an_anchor_on_a_top_taskbar() {
        let top_area = rect(0, 56, 1920, 1024);
        let origin = popup_origin(Some(rect(1469, 0, 125, 56)), top_area, POPUP);
        assert_eq!((origin.x, origin.y), (1363, 64));
    }

    #[test]
    fn linux_dropdown_reserves_space_below_its_scrollable_content() {
        for scale in [1.0, 1.25, 2.0] {
            for height in [600, 961, 1400] {
                let area = linux_popup_work_area(rect(-1920, 40, 1920, height), scale);
                let requested = popup_requested_inner_size(
                    2000.0,
                    PhysicalSize::new(320, 400),
                    PhysicalSize::new(320, 400),
                    Some(area.size),
                    scale,
                );
                let anchor = rect(-400, 40, 0, 0);
                let origin = popup_origin(Some(anchor), area, requested);
                assert_eq!(origin.y, 48);
                assert!(origin.y + (requested.height as i32) < 40 + height as i32);
                assert!(f64::from(requested.height) <= 800.0 * scale);
                assert!(f64::from(requested.height) <= f64::from(height) * 0.8);
                assert!(origin.x >= -1920);
                assert!(origin.x + requested.width as i32 <= 0);
            }
        }
    }

    #[test]
    fn stays_inside_the_work_area_near_its_edges() {
        let corner = rect(1880, 1024, 40, 56);
        let origin = popup_origin(Some(corner), work_area(), POPUP);
        assert_eq!((origin.x, origin.y), (1584, 219));
        let tall = PhysicalSize::new(336, 1100);
        assert_eq!(popup_origin(Some(strip()), work_area(), tall).y, 0);
    }

    #[test]
    fn a_popup_opened_on_a_shorter_monitor_keeps_its_footer_inside_the_work_area() {
        let inner = PhysicalSize::new(320, 1400);
        let outer = PhysicalSize::new(336, 1409);
        let fitted = popup_fitted_inner_size(inner, outer, work_area().size, 1.0);
        assert_eq!(fitted, PhysicalSize::new(320, 999));
        let size = PhysicalSize::new(fitted.width + 16, fitted.height + 9);
        let origin = popup_origin(Some(strip()), work_area(), size);
        assert!(origin.y >= work_area().position.y);
        assert!(origin.y + size.height as i32 <= work_area().size.height as i32);
        assert_eq!(
            popup_fitted_inner_size(fitted, size, work_area().size, 1.0),
            fitted
        );
    }

    #[test]
    fn popup_fit_accounts_for_dpi_and_keeps_small_windows_unchanged() {
        let inner = PhysicalSize::new(480, 1600);
        let outer = PhysicalSize::new(504, 1614);
        assert_eq!(
            popup_fitted_inner_size(inner, outer, PhysicalSize::new(1920, 1024), 1.5),
            PhysicalSize::new(480, 986)
        );
        assert_eq!(
            popup_fitted_inner_size(POPUP, POPUP, work_area().size, 1.0),
            POPUP
        );
        assert_eq!(
            popup_fitted_inner_size(inner, outer, PhysicalSize::new(10, 10), 1.0),
            PhysicalSize::new(1, 1)
        );
    }

    #[test]
    fn tall_popup_resize_does_not_grow_a_window_that_already_fits() {
        let area = PhysicalSize::new(2560, 1384);
        let inner = PhysicalSize::new(320, 1359);
        let outer = PhysicalSize::new(336, 1368);
        let requested = popup_requested_inner_size(2000.0, inner, outer, Some(area), 1.0);
        assert_eq!(requested, inner);
        assert_eq!(
            popup_fitted_inner_size(requested, outer, area, 1.0),
            requested
        );
    }

    #[test]
    fn requested_popup_size_settles_at_fractional_dpi() {
        for scale in [1.0, 1.25, 1.3, 1.5, 1.75, 2.0] {
            let area = PhysicalSize::new(1920, 1024);
            let frame = PhysicalSize::new(
                (16.0_f64 * scale).round() as u32,
                (9.0_f64 * scale).round() as u32,
            );
            let mut inner = tauri::LogicalSize::new(320.0, 400.0).to_physical::<u32>(scale);
            for _ in 0..3 {
                let outer =
                    PhysicalSize::new(inner.width + frame.width, inner.height + frame.height);
                let requested = popup_requested_inner_size(2000.0, inner, outer, Some(area), scale);
                let requested_outer = PhysicalSize::new(
                    requested.width + frame.width,
                    requested.height + frame.height,
                );
                assert_eq!(
                    popup_fitted_inner_size(requested, requested_outer, area, scale),
                    requested,
                    "scale {scale} must not require a second resize"
                );
                assert_eq!(
                    popup_requested_inner_size(
                        2000.0,
                        requested,
                        requested_outer,
                        Some(area),
                        scale
                    ),
                    requested
                );
                inner = requested;
            }
        }
    }

    #[test]
    fn falls_back_to_the_bottom_right_corner_without_an_anchor() {
        let origin = popup_origin(None, work_area(), POPUP);
        assert_eq!((origin.x, origin.y), (1584, 227));
    }
}
