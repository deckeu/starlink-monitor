mod backend;
mod panel;

use backend::{Backend, BackendInfo};
use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, State, WindowEvent};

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
    panel::hide(&app);
}

/// Explicit Exit: stop the backend cleanly, then quit.
#[tauri::command]
fn app_exit(app: AppHandle) {
    app.exit(0);
}

fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let toggle = MenuItem::with_id(app, "toggle", "Show / hide panel", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, "exit", "Exit Starlink Monitor", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&toggle, &PredefinedMenuItem::separator(app)?, &exit])?;
    TrayIconBuilder::with_id("main")
        .icon(app.default_window_icon().cloned().expect("app icon"))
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let backend = Backend::start();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(backend.clone())
        .manage(Resize { last: Mutex::new(None) })
        .invoke_handler(tauri::generate_handler![backend_info, panel_hide, app_exit])
        .setup(|app| {
            let handle = app.handle().clone();
            panel::load_width(&handle);
            build_tray(&handle)?;
            if std::env::var("STARLINK_START_HIDDEN").is_err() {
                panel::show(&handle);
            }
            Ok(())
        })
        .on_window_event(|win, ev| match ev {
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
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(move |_app, ev| {
        if let RunEvent::Exit = ev {
            backend.shutdown(); // graceful: backend flushes pending database writes
        }
    });
}
