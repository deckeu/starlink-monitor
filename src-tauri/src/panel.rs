//! Right-edge docked panel window (same UX as the original Starlink Update Watch panel):
//! frameless, flush with the right edge of the primary monitor, full work-area height,
//! horizontally resizable from its left edge, sliding in/out.
//!
//! On Linux/Wayland the process runs through XWayland (GDK_BACKEND=x11, set in main.rs),
//! because Wayland clients cannot position their own windows.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewWindow};

pub const MIN_W: u32 = 380;
const DEFAULT_W: u32 = 520;
const SLIDE_MS: f64 = 230.0;

pub static SLIDING: AtomicBool = AtomicBool::new(false);
pub static VISIBLE: AtomicBool = AtomicBool::new(false);
static WIDTH: Mutex<Option<u32>> = Mutex::new(None);

#[derive(Serialize, Deserialize, Default)]
struct Saved {
    width: Option<u32>,
}

fn saved_path(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("window.json"))
}

pub fn load_width(app: &AppHandle) -> u32 {
    let w = saved_path(app)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Saved>(&s).ok())
        .and_then(|s| s.width)
        .unwrap_or(DEFAULT_W);
    *WIDTH.lock().unwrap() = Some(w);
    w
}

pub fn save_width(app: &AppHandle, w: u32) {
    *WIDTH.lock().unwrap() = Some(w);
    if let Some(p) = saved_path(app) {
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let _ = std::fs::write(p, serde_json::to_string(&Saved { width: Some(w) }).unwrap());
    }
}

/// (x, y, w, h) of the free area (excluding panels/taskbar) on the primary monitor.
pub fn work_rect(win: &WebviewWindow) -> (i32, i32, i32, i32) {
    let mon = win.primary_monitor().ok().flatten().or_else(|| win.current_monitor().ok().flatten());
    let Some(m) = mon else { return (0, 0, 1920, 1080) };
    let (mx, my) = (m.position().x, m.position().y);
    let (mw, mh) = (m.size().width as i32, m.size().height as i32);
    let wa = m.work_area();
    let (mut x, mut y, mut w, mut h) = (wa.position.x, wa.position.y, wa.size.width as i32, wa.size.height as i32);
    // some backends report the whole monitor; on X11 intersect with KWin's _NET_WORKAREA
    #[cfg(target_os = "linux")]
    if (w, h) == (mw, mh) {
        if let Some((ax, ay, aw, ah)) = net_workarea() {
            let (l, t) = (mx.max(ax), my.max(ay));
            let (r, b) = ((mx + mw).min(ax + aw), (my + mh).min(ay + ah));
            if r - l > 200 && b - t > 200 {
                (x, y, w, h) = (l, t, r - l, b - t);
            }
        }
    }
    let _ = (&mut x, &mut y);
    (x, y, w, h)
}

#[cfg(target_os = "linux")]
fn net_workarea() -> Option<(i32, i32, i32, i32)> {
    let out = std::process::Command::new("xprop").args(["-root", "_NET_WORKAREA"]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let nums: Vec<i32> = s.split('=').nth(1)?.split(',').filter_map(|v| v.trim().parse().ok()).collect();
    (nums.len() >= 4).then(|| (nums[0], nums[1], nums[2], nums[3]))
}

fn width(win: &WebviewWindow) -> u32 {
    let (_, _, ww, _) = work_rect(win);
    let max_w = ((ww as u32) * 2 / 3).max(MIN_W);
    WIDTH.lock().unwrap().unwrap_or(DEFAULT_W).clamp(MIN_W, max_w)
}

/// Snap to the right edge at full work-area height (after resizes / screen changes).
pub fn dock(win: &WebviewWindow) {
    if SLIDING.load(Ordering::SeqCst) || !VISIBLE.load(Ordering::SeqCst) {
        return;
    }
    let (x, y, ww, h) = work_rect(win);
    let w = width(win);
    let _ = win.set_size(PhysicalSize::new(w, h as u32));
    move_to(win, x + ww - w as i32, y);
}

/// Move the window to (x, y) even partly off-screen.
/// Linux: GtkWindow::move clamps the window fully onto the monitor (which kills the slide),
/// so move the underlying GDK window directly, on the GTK main thread.
pub fn move_to(win: &WebviewWindow, x: i32, y: i32) {
    #[cfg(target_os = "linux")]
    {
        let w = win.clone();
        let _ = win.run_on_main_thread(move || {
            use gtk::prelude::*;
            if let Ok(gw) = w.gtk_window() {
                if let Some(gdk) = gw.window() {
                    gdk.move_(x, y);
                    return;
                }
            }
            let _ = w.set_position(PhysicalPosition::new(x, y));
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = win.set_position(PhysicalPosition::new(x, y));
    }
}

fn ease_out_cubic(p: f64) -> f64 {
    1.0 - (1.0 - p).powi(3)
}
fn smoothstep(p: f64) -> f64 {
    p * p * (3.0 - 2.0 * p)
}

/// Slide in from (opening) or out to (closing) the right screen edge.
fn slide(win: WebviewWindow, opening: bool) {
    if SLIDING.swap(true, Ordering::SeqCst) {
        return;
    }
    thread::spawn(move || {
        let (x, y, ww, h) = work_rect(&win);
        let w = width(&win) as i32;
        let right = x + ww;
        let (min_h, max_h) = (PhysicalSize::new(MIN_W, h as u32), PhysicalSize::new(10_000u32, h as u32));
        let _ = win.set_min_size(Some(min_h));
        let _ = win.set_max_size(Some(max_h));
        let _ = win.set_size(PhysicalSize::new(w as u32, h as u32));
        if opening {
            move_to(&win, right, y); // off-screen first (no-op if not realized yet)
            let _ = win.show();
            move_to(&win, right, y);
        }
        let t0 = Instant::now();
        let debug = std::env::var_os("SLIDE_DEBUG").is_some();
        loop {
            let p = (t0.elapsed().as_secs_f64() * 1000.0 / SLIDE_MS).min(1.0);
            let vis = if opening { ease_out_cubic(p) } else { 1.0 - smoothstep(p) };
            let target = right - (w as f64 * vis).round() as i32;
            let c0 = Instant::now();
            move_to(&win, target, y);
            if debug {
                let actual = win.outer_position().map(|p| p.x).unwrap_or(-1);
                eprintln!("[slide] t={:6.1}ms target={target} actual={actual} call={:.1}ms",
                          t0.elapsed().as_secs_f64() * 1000.0, c0.elapsed().as_secs_f64() * 1000.0);
            }
            if p >= 1.0 {
                break;
            }
            thread::sleep(Duration::from_millis(4));
        }
        if opening {
            VISIBLE.store(true, Ordering::SeqCst);
            let _ = win.set_focus();
        } else {
            let _ = win.hide();
            VISIBLE.store(false, Ordering::SeqCst);
        }
        SLIDING.store(false, Ordering::SeqCst);
        if opening {
            dock(&win);
        }
    });
}

pub fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        if !VISIBLE.load(Ordering::SeqCst) {
            slide(w, true);
        }
    }
}

pub fn hide(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        if VISIBLE.load(Ordering::SeqCst) {
            slide(w, false);
        }
    }
}

pub fn toggle(app: &AppHandle) {
    if VISIBLE.load(Ordering::SeqCst) {
        hide(app)
    } else {
        show(app)
    }
}
