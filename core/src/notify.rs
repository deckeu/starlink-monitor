//! Firmware-update notifications (same behaviour and state file as the Python backend).
//!
//! UpdateWatcher turns successive get_status answers into at most one notification per stage of
//! an update "episode": detected (pending + reboot time), reminder (N h before the reboot,
//! persistent), after (updated old -> new / restarted / FAILED). State is persisted in
//! `<data dir>/update_notifications.json`, so app restarts never repeat a notification.
//!
//! Dispatch: desktop (Linux notify-send/gdbus + sound; Windows toast via PowerShell WinRT as the
//! app's own AppUserModelID), optional ntfy push. Mobile apps install their own desktop channel
//! with `set_desktop_sink` (local notifications through the OS).
use crate::config::NotificationsCfg;
use crate::metric::now;
use chrono::{Local, TimeZone, Timelike};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub const PENDING: [&str; 5] = ["FETCHING", "PRE_CHECK", "WRITING", "POST_CHECK", "REBOOT_REQUIRED"];
pub const APP_ID: &str = "space.lpenna.starlinkmonitor";

fn s<'a>(v: &'a Value, p: &str) -> Option<&'a Value> { v.pointer(p) }
fn num(v: Option<&Value>) -> Option<f64> {
    match v? { Value::Number(n) => n.as_f64(), Value::String(x) => x.parse().ok(), _ => None }
}

pub fn update_state(st: &Value) -> String {
    st.get("software_update_state").and_then(Value::as_str).filter(|x| !x.is_empty())
        .or_else(|| s(st, "/software_update_stats/software_update_state").and_then(Value::as_str).filter(|x| !x.is_empty()))
        .unwrap_or("UNKNOWN").to_string()
}

/// (unix time of the update reboot, "scheduled" | "predicted"), or None when nothing is pending.
pub fn reboot_time(st: &Value, t: f64) -> Option<(f64, &'static str)> {
    if !PENDING.contains(&update_state(st).as_str()) { return None; }
    if let Some(sched) = num(s(st, "/software_update_stats/reboot_scheduled_utc_time")).filter(|x| *x > 0.0) {
        if sched > t - 3600.0 { return Some((sched, "scheduled")); }
    }
    let offset = num(s(st, "/device_info/utc_offset_s")).unwrap_or(0.0) as i64;
    let hour = num(s(st, "/config/swupdate_reboot_hour")).unwrap_or(0.0) as u32;
    let secs = num(st.get("seconds_until_swupdate_reboot_possible")).unwrap_or(-1.0);
    let possible = t + secs.max(0.0);
    // dish-local wall clock as if UTC
    let local = chrono::Utc.timestamp_opt(possible as i64 + offset, 0).single()?;
    let mut cand = local.with_hour(hour)?.with_minute(0)?.with_second(0)?;
    if cand < local { cand += chrono::Duration::days(1); }
    Some(((cand.timestamp() - offset) as f64, "predicted"))
}

pub fn fmt_when(ts: f64, now_ts: f64) -> String {
    let t = Local.timestamp_opt(ts as i64, 0).single().unwrap_or_else(Local::now);
    let today = Local.timestamp_opt(now_ts as i64, 0).single().unwrap_or_else(Local::now).date_naive();
    let day = if t.date_naive() == today { "today".to_string() }
              else if t.date_naive() == today.succ_opt().unwrap_or(today) { "tomorrow".to_string() }
              else { t.format("%a %d %b").to_string() };
    format!("{day} {}", t.format("%H:%M"))
}

// ---------------------------------------------------------------- dispatch
pub type Sink = Box<dyn Fn(&str, &str, bool, bool) -> Result<(), String> + Send + Sync>;
static DESKTOP_SINK: OnceLock<Sink> = OnceLock::new();
/// Mobile: deliver "desktop" notifications through the OS notification API instead.
pub fn set_desktop_sink(f: Sink) { let _ = DESKTOP_SINK.set(f); }

#[derive(Clone)]
pub struct Notifier {
    pub settings: Arc<dyn Fn() -> NotificationsCfg + Send + Sync>,
    pub on_sent: Arc<dyn Fn(Value) + Send + Sync>,
}

impl Notifier {
    /// Send to every enabled channel in a background thread (never blocks a collector).
    pub fn send(&self, title: &str, body: &str, persistent: bool, kind: &str) -> Value {
        let cfg = (self.settings)();
        let ts = now();
        if !cfg.enabled && kind != "test" {
            return json!({"ts": ts, "title": title, "body": body, "persistent": persistent, "kind": kind, "channels": {"all": "disabled"}});
        }
        let (t, b, k, on_sent) = (title.to_string(), body.to_string(), kind.to_string(), self.on_sent.clone());
        std::thread::Builder::new().name("notify".into()).spawn(move || {
            let mut ch = serde_json::Map::new();
            if cfg.desktop {
                let sticky = persistent || cfg.require_click;
                ch.insert("desktop".into(), json!(result(desktop(&t, &b, sticky, cfg.sound))));
            }
            if !cfg.ntfy_topic.is_empty() {
                ch.insert("ntfy".into(), json!(result(ntfy(&cfg.ntfy_server, &cfg.ntfy_topic, &t, &b, persistent))));
            }
            let chans = serde_json::Value::Object(ch.clone()).to_string();
            tracing::info!(target: "notify", "NOTIFY {t} | {b} | {chans}");
            on_sent(json!({"ts": ts, "title": t, "body": b, "persistent": persistent, "kind": k, "channels": ch}));
        }).ok();
        json!({"ts": ts, "title": title, "body": body, "persistent": persistent, "kind": kind, "channels": {}})
    }
}

fn result(r: Result<(), String>) -> String {
    match r { Ok(()) => "ok".into(), Err(e) => format!("failed: {e}").chars().take(200).collect() }
}

fn run(cmd: &str, args: &[&str]) -> Result<(), String> {
    let mut c = std::process::Command::new(cmd);
    c.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; c.creation_flags(0x0800_0000); }
    let o = c.output().map_err(|e| format!("{cmd}: {e}"))?;
    if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().chars().take(150).collect()) }
}

fn which(cmd: &str) -> bool {
    std::env::var_os("PATH").map_or(false, |p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

pub fn desktop(title: &str, body: &str, persistent: bool, sound: bool) -> Result<(), String> {
    if let Some(sink) = DESKTOP_SINK.get() { return sink(title, body, persistent, sound); }
    #[cfg(windows)]
    { return toast(title, body, persistent, sound); }
    #[cfg(not(windows))]
    {
        if sound { std::thread::spawn(play_sound); }
        let icon = icon_path().unwrap_or_else(|| "starlink-monitor".into()); // packaged: hicolor theme icon
        if which("notify-send") {
            let mut a = vec!["--app-name=Starlink Monitor".to_string(), format!("--icon={icon}"),
                             format!("--urgency={}", if persistent { "critical" } else { "normal" })];
            if persistent { a.push("--expire-time=0".into()); }
            a.push(title.into()); a.push(body.into());
            let refs: Vec<&str> = a.iter().map(String::as_str).collect();
            if run("notify-send", &refs).is_ok() { return Ok(()); }
        }
        let hints = format!("{{'urgency': <byte {}>}}", if persistent { 2 } else { 1 });
        run("gdbus", &["call", "--session", "--dest", "org.freedesktop.Notifications", "--object-path",
                       "/org/freedesktop/Notifications", "--method", "org.freedesktop.Notifications.Notify",
                       "Starlink Monitor", "0", &icon, title, body, "[]", &hints, if persistent { "0" } else { "-1" }])
    }
}

#[cfg(not(windows))]
fn icon_path() -> Option<String> {
    // the packaged/dev icon, if present next to the data dir or in the repo
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../src-tauri/icons/128x128.png");
    p.exists().then(|| p.display().to_string())
}

#[cfg(not(windows))]
fn play_sound() {
    if which("canberra-gtk-play") && run("canberra-gtk-play", &["-i", "dialog-warning", "-d", "Starlink Monitor"]).is_ok() { return; }
    let f = ["/usr/share/sounds/freedesktop/stereo/dialog-warning.oga", "/usr/share/sounds/freedesktop/stereo/message-new-instant.oga"]
        .into_iter().find(|f| std::path::Path::new(f).exists());
    if let Some(f) = f {
        for p in ["pw-play", "paplay"] { if which(p) && run(p, &[f]).is_ok() { return; } }
    }
}

#[cfg(windows)]
fn toast(title: &str, body: &str, persistent: bool, sound: bool) -> Result<(), String> {
    fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;") }
    let scenario = if persistent { r#" scenario="reminder""# } else { "" };
    let actions = if persistent { r#"<actions><action content="OK" arguments="dismiss" activationType="system"/></actions>"# } else { "" };
    let audio = if sound { r#"<audio src="ms-winsoundevent:Notification.Reminder" loop="false"/>"# } else { r#"<audio silent="true"/>"# };
    let xml = format!(r#"<toast{scenario} duration="long"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual>{actions}{audio}</toast>"#, esc(title), esc(body));
    let ps = format!("[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType=WindowsRuntime] | Out-Null;\
        [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom, ContentType=WindowsRuntime] | Out-Null;\
        $x = New-Object Windows.Data.Xml.Dom.XmlDocument; $x.LoadXml($env:SM_TOAST);\
        $app = '{APP_ID}'; if (-not (Get-StartApps | Where-Object AppID -eq $app)) {{ $app = '{{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}}\\WindowsPowerShell\\v1.0\\powershell.exe' }};\
        [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($app).Show([Windows.UI.Notifications.ToastNotification]::new($x))");
    static LOCK: Mutex<()> = Mutex::new(());
    let _g = LOCK.lock().unwrap(); // two toasts at once fail with 0x87AF0813: one at a time
    let go = || {
        use std::os::windows::process::CommandExt;
        let o = std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &ps])
            .env("SM_TOAST", &xml).creation_flags(0x0800_0000).output().map_err(|e| e.to_string())?;
        if o.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&o.stderr).trim().chars().take(150).collect::<String>()) }
    };
    let r = go().or_else(|_| { std::thread::sleep(std::time::Duration::from_secs(2)); go() });
    std::thread::sleep(std::time::Duration::from_secs(1));
    r
}

pub fn ntfy(server: &str, topic: &str, title: &str, body: &str, urgent: bool) -> Result<(), String> {
    let url = format!("{}/{}", server.trim_end_matches('/'), topic);
    let c = reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(15)).build().map_err(|e| e.to_string())?;
    c.post(url).header("Title", title).header("Priority", if urgent { "urgent" } else { "default" })
        .header("Tags", "satellite_antenna").body(body.to_string()).send().and_then(|r| r.error_for_status())
        .map(|_| ()).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- episode logic
pub struct UpdateWatcher {
    file: PathBuf,
    pub st: Mutex<Value>,
    notifier: Notifier,
    lead_hours: Arc<dyn Fn() -> f64 + Send + Sync>,
}

impl UpdateWatcher {
    pub fn new(file: PathBuf, notifier: Notifier, lead_hours: Arc<dyn Fn() -> f64 + Send + Sync>) -> UpdateWatcher {
        let st = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({}));
        UpdateWatcher { file, st: Mutex::new(st), notifier, lead_hours }
    }

    fn save(&self, st: &Value) {
        if let Some(p) = self.file.parent() { let _ = std::fs::create_dir_all(p); }
        if let Err(e) = std::fs::write(&self.file, serde_json::to_string_pretty(st).unwrap_or_default()) {
            tracing::warn!(target: "notify", "cannot save notification state: {e}");
        }
    }

    /// Process one get_status answer; returns the current update outlook (for the UI/tray).
    pub fn check(&self, status: &Value, t: f64) -> Value {
        let send = |a: &str, b: &str, p: bool, k: &str| { self.notifier.send(a, b, p, k); };
        let mut guard = self.st.lock().unwrap();
        let st = guard.as_object_mut().expect("state object");
        let ver = s(status, "/device_info/software_version").and_then(Value::as_str).unwrap_or("?").to_string();
        let uptime = num(s(status, "/device_state/uptime_s")).unwrap_or(0.0) as i64;
        let state = update_state(status);
        let mut changed = false;
        let prev_ver = st.get("version").and_then(Value::as_str).map(String::from);
        let prev_up = st.get("uptime").and_then(Value::as_i64);
        if let Some(pv) = prev_ver.as_ref().filter(|v| **v != ver) {
            send("Starlink updated \u{2705}", &format!("Firmware {pv} \u{2192} {ver}. Dish is back online."), false, "updated");
            st.remove("episode");
        } else if prev_up.map_or(false, |u| u != 0 && uptime < u) && st.get("episode").map_or(false, |e| !e.is_null()) {
            send("Starlink restarted", &format!("Dish rebooted (firmware still {ver})."), false, "restarted");
            if !PENDING.contains(&state.as_str()) { st.remove("episode"); }
        }
        if prev_ver.as_deref() != Some(&ver) || prev_up != Some(uptime) { changed = true; }
        st.insert("version".into(), json!(ver));
        st.insert("uptime".into(), json!(uptime));
        if state == "FAULTED" && st.get("faulted").and_then(Value::as_str) != Some(&ver) {
            send("Starlink update FAILED \u{26a0}", &format!("Software update faulted on {ver}. The dish may retry or restart."), true, "failed");
            st.insert("faulted".into(), json!(ver));
            changed = true;
        }
        let mut outlook = json!({"state": state, "version": ver, "reboot_at": null, "reboot_source": null});
        let Some((at, how)) = reboot_time(status, t) else {
            if changed { let v = Value::Object(st.clone()); drop(guard); self.save(&v); }
            return outlook;
        };
        outlook["reboot_at"] = json!(at);
        outlook["reboot_source"] = json!(how);
        let key = format!("{ver}@{}", chrono::Utc.timestamp_opt(at as i64, 0).single().map(|d| d.format("%Y%m%d").to_string()).unwrap_or_default());
        let mut ep = st.get("episode").cloned().filter(|e| e.get("key").and_then(Value::as_str) == Some(&key))
            .unwrap_or(json!({"key": key, "detected": false, "reminded": false}));
        let hours = (at - t) / 3600.0;
        let when = fmt_when(at, t);
        let approx = if how == "scheduled" { "at" } else { "around" };
        if ep["detected"] != json!(true) {
            let stage = if state == "REBOOT_REQUIRED" { "downloaded and ready".to_string() }
                        else { format!("in progress ({})", state.replace('_', " ").to_lowercase()) };
            send("Starlink firmware update pending",
                 &format!("Update {stage}. The dish will restart {approx} {when} (~{:.1} h). Expect a few minutes offline.", hours.max(0.0)),
                 false, "pending");
            ep["detected"] = json!(true);
        }
        if ep["reminded"] != json!(true) && hours <= (self.lead_hours)() {
            send(&format!("\u{26a0} Starlink restarts in ~{:.1} h", hours.max(0.0)),
                 &format!("Firmware update reboot {approx} {when}. Save your work, pause downloads and calls: the internet will drop for a few minutes."),
                 true, "reminder");
            ep["reminded"] = json!(true);
        }
        outlook["detected"] = ep["detected"].clone();
        outlook["reminded"] = ep["reminded"].clone();
        st.insert("episode".into(), ep);
        let v = Value::Object(st.clone());
        drop(guard);
        self.save(&v);
        outlook
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn predicted_reboot_is_next_reboot_hour_after_possible() {
        // dish UTC+1, reboot hour 3, possible in 1 h, now = 2026-11-13 00:00 UTC
        let t = chrono::Utc.with_ymd_and_hms(2026, 11, 13, 0, 0, 0).unwrap().timestamp() as f64;
        let st = json!({"software_update_state": "REBOOT_REQUIRED", "device_info": {"utc_offset_s": 3600},
                        "config": {"swupdate_reboot_hour": 3}, "seconds_until_swupdate_reboot_possible": 3600});
        let (at, how) = reboot_time(&st, t).unwrap();
        assert_eq!(how, "predicted");
        assert_eq!(at - t, 2.0 * 3600.0); // 03:00 local = 02:00 UTC
        let sched = json!({"software_update_state": "REBOOT_REQUIRED", "software_update_stats": {"reboot_scheduled_utc_time": t + 500.0}});
        assert_eq!(reboot_time(&sched, t), Some((t + 500.0, "scheduled")));
        assert_eq!(reboot_time(&json!({"software_update_state": "IDLE"}), t), None);
    }
}
