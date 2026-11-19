mod applog;
mod backend;
#[cfg(desktop)]
mod panel;

use backend::{Backend, BackendInfo};
#[cfg(desktop)]
use std::sync::Mutex;
#[cfg(desktop)]
use std::sync::atomic::Ordering;
use std::time::Duration;
#[cfg(desktop)]
use std::time::Instant;
#[cfg(desktop)]
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
#[cfg(desktop)]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
#[cfg(desktop)]
use tauri::WindowEvent;
use tauri::{AppHandle, Manager, RunEvent, State};

#[cfg(desktop)]
struct Resize {
    last: Mutex<Option<(Instant, u32)>>,
}

/// Port + token of the running backend (waits up to 30 s for its READY handshake).
#[tauri::command]
async fn backend_info(backend: State<'_, Backend>) -> Result<BackendInfo, String> {
    let b = backend.inner().clone();
    tauri::async_runtime::spawn_blocking(move || b.wait_ready(Duration::from_secs(30)))
        .await
        .map_err(|e| e.to_string())?
}

/// Hide the panel (slides out). Collectors keep running in the backend.
#[tauri::command]
fn panel_hide(app: AppHandle) {
    #[cfg(desktop)]
    panel::hide(&app);
    #[cfg(mobile)]
    let _ = app; // full-screen app: nothing to hide
}

/// Linux desktop: the system colour scheme from the XDG desktop portal ("dark" / "light"), or
/// None when there is no preference (other platforms: the webview's prefers-color-scheme already
/// follows the system, live). WebKitGTK only reads the GTK setting at start, so the shell also
/// watches the portal and emits "system-theme" when it changes (see watch_system_theme).
#[tauri::command]
fn system_theme() -> Option<String> {
    // tests / manual override: STARLINK_MONITOR_THEME=light|dark
    if let Ok(t) = std::env::var("STARLINK_MONITOR_THEME") { if t == "light" || t == "dark" { return Some(t); } }
    #[cfg(target_os = "linux")]
    { theme_linux::read() }
    #[cfg(not(target_os = "linux"))]
    { None }
}

#[cfg(target_os = "linux")]
mod theme_linux {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use tauri::{AppHandle, Emitter, Manager};

    fn parse(s: &str) -> Option<String> {
        // "... <uint32 1>" (1 = dark, 2 = light, 0 = no preference)
        let i = s.rfind("uint32 ")?;
        match s[i + 7..].trim_start().chars().next()? {
            '1' => Some("dark".into()),
            '2' => Some("light".into()),
            _ => None,
        }
    }
    pub fn read() -> Option<String> {
        let o = Command::new("gdbus").args(["call", "--session", "--dest", "org.freedesktop.portal.Desktop",
            "--object-path", "/org/freedesktop/portal/desktop", "--method", "org.freedesktop.portal.Settings.ReadOne",
            "org.freedesktop.appearance", "color-scheme"]).stderr(Stdio::null()).output().ok()?;
        parse(&String::from_utf8_lossy(&o.stdout))
    }
    fn apply(app: &AppHandle, mode: &str) {
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.set_theme(Some(if mode == "dark" { tauri::Theme::Dark } else { tauri::Theme::Light }));
        }
        let _ = app.emit("system-theme", mode);
    }
    pub fn watch(app: AppHandle) {
        if let Ok(t) = std::env::var("STARLINK_MONITOR_THEME") { apply(&app, &t); return; }
        if let Some(m) = read() { apply(&app, &m); }
        std::thread::Builder::new().name("system-theme".into()).spawn(move || loop {
            let child = Command::new("gdbus").args(["monitor", "--session", "--dest", "org.freedesktop.portal.Desktop",
                "--object-path", "/org/freedesktop/portal/desktop"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
            let Ok(mut child) = child else { return };     // no gdbus: keep the webview's own detection
            if let Some(out) = child.stdout.take() {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if line.contains("SettingChanged") && line.contains("org.freedesktop.appearance") && line.contains("color-scheme") {
                        if let Some(m) = parse(&line) { crate::applog!("[shell] system theme: {m}"); apply(&app, &m); }
                    }
                }
            }
            let _ = child.wait();
            std::thread::sleep(std::time::Duration::from_secs(10)); // portal restarted: watch again
        }).ok();
    }
}

/// Explicit Exit: stop the backend cleanly, then quit.
#[tauri::command]
fn app_exit(app: AppHandle) {
    app.exit(0);
}

#[cfg(desktop)]
const TRAY_NORMAL: &[u8] = include_bytes!("../icons/tray-normal.png");
#[cfg(desktop)]
const TRAY_PENDING: &[u8] = include_bytes!("../icons/tray-pending.png");

#[cfg(desktop)]
/// Tray status line (first menu entry, informational).
struct TrayStatus(MenuItem<tauri::Wry>);

#[cfg(desktop)]
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "status", "Checking for dish updates…", false, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Show / hide panel", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, "exit", "Exit Starlink Monitor", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&status, &PredefinedMenuItem::separator(app)?, &toggle,
                                       &PredefinedMenuItem::separator(app)?, &exit])?;
    app.manage(TrayStatus(status));
    TrayIconBuilder::with_id("main")
        .icon(tauri::image::Image::from_bytes(TRAY_NORMAL)?)
        .tooltip("Starlink Monitor")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "toggle" => panel::toggle(app),
            "exit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                panel::toggle(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

#[cfg(desktop)]
/// Firmware-update badge: every 15 s ask the backend whether an update is pending and show
/// the tray icon with a yellow "!" (plus the reboot time as the first menu line) while it is.
/// Runs in Rust, so it works while the panel (webview) is hidden.
fn watch_updates(app: AppHandle) {
    std::thread::Builder::new().name("tray-update-badge".into()).spawn(move || {
        let mut shown: Option<(bool, String)> = None;
        loop {
            let (pending, label) = match app.try_state::<Backend>().and_then(|b| b.get_json("/api/update/pending")) {
                Some(v) if v["known"].as_bool() == Some(true) => (
                    v["pending"].as_bool().unwrap_or(false),
                    v["label"].as_str().unwrap_or("").to_string(),
                ),
                _ => (false, "Update status unknown (dish not answering yet)".to_string()),
            };
            if shown.as_ref() != Some(&(pending, label.clone())) {
                if let Some(tray) = app.tray_by_id("main") {
                    let png = if pending { TRAY_PENDING } else { TRAY_NORMAL };
                    if let Ok(img) = tauri::image::Image::from_bytes(png) {
                        let _ = tray.set_icon(Some(img));
                    }
                    let tip = if pending { format!("Starlink Monitor – {label}") } else { "Starlink Monitor".into() };
                    let _ = tray.set_tooltip(Some(&tip));
                }
                if let Some(st) = app.try_state::<TrayStatus>() {
                    let _ = st.0.set_text(if pending { format!("⚠ {label}") } else { label.clone() });
                }
                applog!("[tray] update badge: {} ({label})", if pending { "PENDING" } else { "normal" });
                shown = Some((pending, label));
            }
            std::thread::sleep(Duration::from_secs(15));
        }
    }).expect("spawn tray-update-badge");
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(mobile)]
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init());
    #[cfg(desktop)]
    let builder = desktop_plugins(tauri::Builder::default()).manage(Resize { last: Mutex::new(None) });
    let app = builder
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![backend_info, panel_hide, app_exit, system_theme])
        .setup(move |app| {
            let handle = app.handle().clone();
            #[cfg(mobile)]
            {
                // app sandbox: <app data>/config + <app data>/data (backend), logs inside data
                let base = app.path().app_data_dir()?;
                starlink_core::config::set_base_dir(base.clone());
                applog::set_dir(base.join("data"));
            }
            applog::init();
            applog!("[shell] Starlink Monitor {} starting ({} {})", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH);
            #[cfg(mobile)]
            {
                mobile_notifications(&handle);
                if let Some(w) = handle.get_webview_window("main") { let _ = w.show(); } // full screen, always shown
            }
            #[cfg(desktop)]
            if std::env::args().any(|a| a == "--quit") {
                handle.exit(0); // --quit with no running instance: nothing to stop
                return Ok(());
            }
            app.manage(Backend::start(app.path().resource_dir().ok()));
            #[cfg(desktop)]
            desktop_setup(&handle)?;
            #[cfg(target_os = "linux")]
            theme_linux::watch(handle.clone());
            Ok(())
        });
    #[cfg(desktop)]
    let app = app.on_window_event(|win, ev| match ev {
            // closing the window = hide to tray; collectors keep running
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                panel::hide(win.app_handle());
            }
            // user dragged the left edge: remember the width, keep the right edge docked
            WindowEvent::Resized(size) => {
                if panel::SLIDING.load(Ordering::SeqCst) || !panel::VISIBLE.load(Ordering::SeqCst) {
                    return;
                }
                let app = win.app_handle().clone();
                let w = size.width.max(panel::MIN_W);
                *app.state::<Resize>().last.lock().unwrap() = Some((Instant::now(), w));
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(300));
                    let st = app.state::<Resize>();
                    let mut g = st.last.lock().unwrap();
                    if let Some((t, w)) = *g {
                        if t.elapsed() >= Duration::from_millis(280) {
                            *g = None;
                            drop(g);
                            panel::save_width(&app, w);
                            if let Some(win) = app.get_webview_window("main") {
                                panel::dock(&win);
                            }
                        }
                    }
                });
            }
            _ => {}
        });
    let app = app.build(tauri::generate_context!()).expect("error while building tauri application");

    app.run(|app, ev| {
        if let RunEvent::Exit = ev {
            if let Some(b) = app.try_state::<Backend>() {
                b.shutdown(); // graceful: backend flushes pending database writes
            }
        }
    });
}

/// Desktop: one instance per user, "Start at login".
#[cfg(desktop)]
fn desktop_plugins(b: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    // launching again shows the running panel (or, with --quit, exits it cleanly) instead of
    // starting a second backend on the same database
    b.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
        if argv.iter().any(|a| a == "--quit") {
            app.exit(0);
        } else if !argv.iter().any(|a| a == "--hidden") {
            panel::show(app);
        }
    }))
    // XDG autostart entry on Linux, Run key on Windows; the login launch starts hidden in the tray
    .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, Some(vec!["--hidden"])))
}

/// Desktop: signals, panel, tray, update badge.
#[cfg(desktop)]
fn desktop_setup(handle: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    // SIGTERM/SIGINT/SIGHUP (logout, systemctl stop, Ctrl-C): the normal Exit path, so the
    // in-process backend flushes its pending database writes before the process ends
    #[cfg(unix)]
    {
        let h = handle.clone();
        let mut sigs = signal_hook::iterator::Signals::new([signal_hook::consts::SIGTERM, signal_hook::consts::SIGINT,
                                                            signal_hook::consts::SIGHUP])?;
        std::thread::Builder::new().name("signals".into()).spawn(move || {
            if let Some(sig) = sigs.forever().next() {
                applog!("[shell] signal {sig}: exiting");
                h.exit(0);
            }
        })?;
    }
    let start_hidden = std::env::var("STARLINK_START_HIDDEN").is_ok() || std::env::args().any(|a| a == "--hidden");
    panel::load_width(handle);
    build_tray(handle)?;
    watch_updates(handle.clone());
    if !start_hidden {
        panel::show(handle);
    }
    Ok(())
}

/// Mobile: firmware-update alerts as OS notifications (no tray, no notify-send/toasts).
#[cfg(mobile)]
fn mobile_notifications(handle: &AppHandle) {
    use tauri_plugin_notification::{NotificationExt, PermissionState};
    // Off the main thread: these plugin calls are synchronous and are answered ON the main
    // thread on iOS, so calling them from setup (main thread) deadlocks the app (black screen).
    let h = handle.clone();
    std::thread::Builder::new().name("notify-permission".into()).spawn(move || {
        let n = h.notification();
        if !matches!(n.permission_state(), Ok(PermissionState::Granted)) {
            let r = n.request_permission();
            applog!("[shell] notification permission: {r:?}");
        }
    }).ok();
    let h = handle.clone();
    starlink_core::notify::set_desktop_sink(Box::new(move |title, body, _persistent, _sound| {
        h.notification().builder().title(title).body(body).show().map_err(|e| e.to_string())
    }));
}
