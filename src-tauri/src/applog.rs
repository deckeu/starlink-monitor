//! Desktop-shell log: everything the shell reports (backend start/stop/crash, tray, ...) goes
//! to stderr AND to `<data dir>/logs/shell.log`, next to the backend's log. A Windows GUI app has
//! no console, so without the file these messages would be lost.
//! Data dir = the backend's: STARLINK_MONITOR_DATA_DIR, else %LOCALAPPDATA%\\starlink-monitor
//! (Windows) or $XDG_DATA_HOME|~/.local/share/starlink-monitor.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);
static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Mobile: the app sandbox data dir (there is no HOME / XDG there).
#[allow(dead_code)]
pub fn set_dir(d: PathBuf) {
    let _ = DIR.set(d);
}

pub fn data_dir() -> Option<PathBuf> {
    if let Some(d) = DIR.get() {
        return Some(d.clone());
    }
    if let Some(d) = std::env::var_os("STARLINK_MONITOR_DATA_DIR") {
        return Some(PathBuf::from(d));
    }
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("starlink-monitor"))
    } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .map(|d| d.join("starlink-monitor"))
    }
}

pub fn init() {
    let Some(dir) = data_dir().map(|d| d.join("logs")) else { return };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("shell.log");
    // keep it small: start over when it grows past 1 MB
    if std::fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&path, dir.join("shell.log.1"));
    }
    if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
        *FILE.lock().unwrap() = Some(f);
    }
}

pub fn write(msg: &str) {
    eprintln!("{msg}");
    if let Some(f) = FILE.lock().unwrap().as_mut() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        let _ = writeln!(f, "{t:.3} {msg}");
    }
}

#[macro_export]
macro_rules! applog {
    ($($arg:tt)*) => { $crate::applog::write(&format!($($arg)*)) };
}
