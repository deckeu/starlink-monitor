//! Dish collector: get_diagnostics (official) + get_status (unofficial, independent - its failure
//! never fails the diagnostics poll), normalized to metrics, published, persisted, events.
//!
//! Poll interval >= 0.25 s: both RPCs in parallel per cycle. Below 0.25 s ("fast mode") a
//! request/answer loop cannot keep up (~0.25 s per get_status answer), so get_status is fired
//! every interval WITHOUT waiting (HTTP/2 multiplexing, at most 64 in flight; newest answer
//! wins) and get_diagnostics runs back-to-back alongside.
//!
//! Event detection is debounced: a watched field (alerts, self test, versions...) must keep its
//! new value for >= 2 polls and >= 3 s before it counts. The dish's hardware self test flips
//! PASSED/FAILED(IMU) for single polls; the Python backend logged thousands of events for that.
//! Such flapping is reported once per hour as "intermittent", and noted on the metric.
use crate::dish::Dish;
use crate::metric::{now, Metric};
use crate::state::Ctx;
use anyhow::{anyhow, Result};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};

pub const SRC_DIAG: &str = "dish.get_diagnostics";
pub const SRC_STATUS: &str = "dish.get_status (unofficial)";
const GPS_EPOCH: f64 = 315964800.0;
pub const FAST_BELOW_S: f64 = 0.25;

// ---------------------------------------------------------------- normalization (as Python)
fn f(v: &Value) -> Option<f64> {
    match v { Value::Number(n) => n.as_f64(), Value::String(s) => s.parse().ok(), Value::Bool(b) => Some(*b as i32 as f64), _ => None }
}
fn int(v: &Value) -> Option<i64> { f(v).map(|x| x as i64) }

pub fn normalize_diag(d: &Value, ts: f64) -> Vec<Metric> {
    let m = |n: &str, v: Value, u: Option<&str>| Metric::new(n, v, u, SRC_DIAG, "observed", ts);
    let g = |k: &str| d.get(k).cloned().unwrap_or(Value::Null);
    let mut out = vec![m("device_id", g("id"), None), m("hardware_version", g("hardware_version"), None),
                       m("software_version", g("software_version"), None), m("utc_offset", g("utc_offset_s"), Some("s")),
                       m("hardware_self_test", g("hardware_self_test"), None), m("disablement_code", g("disablement_code"), None),
                       m("stowed", json!(d.get("stowed").and_then(Value::as_bool).unwrap_or(false)), None),
                       m("overage_rate_limited", json!(d.get("overage_rate_limited").and_then(Value::as_bool).unwrap_or(false)), None)];
    let codes: Vec<String> = d.get("hardware_self_test_codes").and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    out.push(m("hardware_self_test_codes", json!(codes.join(",")), None));
    if let Some(Value::Object(al)) = d.get("alerts") {
        for (k, v) in al { out.push(m(&format!("alert.{k}"), json!(v.as_bool().unwrap_or(false)), None)); }
    }
    let mut a = d.get("alignment_stats").cloned().unwrap_or(json!({}));
    if let Ok(fake) = std::env::var("STARLINK_MONITOR_TEST_BORESIGHT") {
        // TEST ONLY (off-screen tests): pretend the dish points at "az,el"
        let p: Vec<f64> = fake.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        if p.len() == 2 { a["boresight_azimuth_deg"] = json!(p[0]); a["boresight_elevation_deg"] = json!(p[1]); }
    }
    for k in ["boresight_azimuth_deg", "boresight_elevation_deg", "desired_boresight_azimuth_deg", "desired_boresight_elevation_deg"] {
        let name = format!("alignment.{}", &k[..k.len() - 4]);
        out.push(match a.get(k) { Some(v) => m(&name, v.clone(), Some("deg")),
                                  None => Metric::unavailable(name, SRC_DIAG, Some("deg"), "not in response") });
    }
    let loc = d.get("location").cloned().unwrap_or(json!({}));
    if loc.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
        out.push(m("location.latitude", loc.get("latitude").cloned().unwrap_or(Value::Null), Some("deg")));
        out.push(m("location.longitude", loc.get("longitude").cloned().unwrap_or(Value::Null), Some("deg")));
        out.push(m("location.altitude", loc.get("altitude_meters").cloned().unwrap_or(Value::Null), Some("m")));
        if loc.get("uncertainty_meters_valid").and_then(Value::as_bool).unwrap_or(false) {
            out.push(m("location.uncertainty", loc.get("uncertainty_meters").cloned().unwrap_or(Value::Null), Some("m")));
        }
        if let Some(t) = loc.get("gps_time_s").and_then(f).filter(|t| *t != 0.0) {
            out.push(m("location.fix_time", json!(GPS_EPOCH + t), Some("unix")));
        }
    } else {
        let note = "local location access is disabled on the dish (enable it in the Starlink app)";
        for (n, u) in [("location.latitude", "deg"), ("location.longitude", "deg"), ("location.altitude", "m")] {
            out.push(Metric::unavailable(n, SRC_DIAG, Some(u), note));
        }
    }
    out
}

pub fn normalize_status(d: &Value, ts: f64) -> Vec<Metric> {
    let m = |n: &str, v: Value, u: Option<&str>| Metric::new(n, v, u, SRC_STATUS, "observed", ts);
    let mut out = vec![];
    if let Some(u) = d.pointer("/device_state/uptime_s").and_then(int) { out.push(m("uptime", json!(u), Some("s"))); }
    for (key, name, unit, scale) in [("pop_ping_latency_ms", "pop_ping_latency", "ms", 1.0), ("pop_ping_drop_rate", "pop_ping_drop_rate", "%", 100.0),
                                     ("downlink_throughput_bps", "downlink_throughput", "Mbps", 1e-6),
                                     ("uplink_throughput_bps", "uplink_throughput", "Mbps", 1e-6), ("eth_speed_mbps", "eth_speed", "Mbps", 1.0)] {
        if let Some(v) = d.get(key).and_then(f) { out.push(m(name, json!(v * scale), Some(unit))); }
    }
    if let Some(ob) = d.get("obstruction_stats") {
        if let Some(v) = ob.get("fraction_obstructed").and_then(f) { out.push(m("obstruction.fraction", json!(v * 100.0), Some("%"))); }
        if let Some(v) = ob.get("currently_obstructed") { out.push(m("obstruction.currently_obstructed", json!(v.as_bool().unwrap_or(false)), None)); }
    }
    if let Some(gps) = d.get("gps_stats") {
        if let Some(v) = gps.get("gps_sats").and_then(int) { out.push(m("gps.satellites", json!(v), None)); }
        if let Some(v) = gps.get("gps_valid") { out.push(m("gps.valid", json!(v.as_bool().unwrap_or(false)), None)); }
    }
    if let Some(su) = d.get("software_update_state").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        out.push(m("software_update_state", json!(su), None));
    }
    if let Some(v) = d.get("seconds_until_swupdate_reboot_possible").and_then(int) {
        out.push(m("software_update.seconds_until_reboot_possible", json!(v), Some("s")));
    }
    if let Some(sus) = d.get("software_update_stats") {
        if let Some(t) = sus.get("reboot_scheduled_utc_time").and_then(f).filter(|t| *t > 0.0) {
            out.push(m("software_update.reboot_scheduled", json!(t), Some("unix")));
        }
        if let Some(p) = sus.get("software_update_progress").and_then(f) {
            out.push(m("software_update.progress", json!((p * 1000.0).round() / 10.0), Some("%")));
        }
    }
    if let Some(al) = d.get("alignment_stats") {
        for (key, name, unit) in [("tilt_angle_deg", "alignment.tilt_angle", Some("deg")), ("attitude_uncertainty_deg", "alignment.attitude_uncertainty", Some("deg")),
                                  ("attitude_estimation_state", "alignment.attitude_estimation_state", None)] {
            if let Some(v) = al.get(key) {
                out.push(m(name, if unit.is_none() { v.clone() } else { json!(f(v)) }, unit));
            }
        }
    }
    if let Some(cfg) = d.get("config") {
        if let Some(h) = cfg.get("swupdate_reboot_hour").and_then(int) { out.push(m("software_update.reboot_hour_local", json!(h), Some("h"))); }
        if let Some(s) = cfg.get("snow_melt_mode") { out.push(m("snow_melt_mode", s.clone(), None)); }
    }
    out
}

// ---------------------------------------------------------------- debounced event detection
struct Watch {
    stable: Option<Value>,
    candidate: Option<(Value, f64, u32)>, // value, first seen, polls seen
    flips: VecDeque<f64>,                  // times the raw value differed from the stable one
    last_flap_report: f64,
}

#[derive(Default)]
pub struct EventDetector {
    w: HashMap<String, Watch>,
}

const STABLE_S: f64 = 3.0;
const STABLE_POLLS: u32 = 2;
const FLAP_WINDOW_S: f64 = 600.0;

impl EventDetector {
    /// Returns events to emit; rewrites flapping metric values to their stable value with a note.
    pub fn check(&mut self, ctx: &Ctx, metrics: &mut [Metric]) {
        let t = now();
        for m in metrics.iter_mut() {
            let k = m.metric.as_str();
            let watched = k.starts_with("alert.") || matches!(k, "software_version" | "disablement_code" | "hardware_self_test"
                | "software_update_state" | "stowed");
            if !watched || m.quality == "unavailable" { continue; }
            let w = self.w.entry(k.to_string()).or_insert(Watch { stable: None, candidate: None, flips: VecDeque::new(), last_flap_report: 0.0 });
            let raw = m.value.clone();
            match &w.stable {
                None => {
                    // starting value: needs the same confirmation as a change (the first answer
                    // can be one of the brief flips); until then the raw value is shown
                    let c = match w.candidate.take() {
                        Some((v, since, n)) if v == raw => (v, since, n + 1),
                        _ => (raw.clone(), t, 1),
                    };
                    if c.2 >= STABLE_POLLS && t - c.1 >= STABLE_S {
                        w.stable = Some(raw.clone());
                        if k.starts_with("alert.") && raw == json!(true) {
                            ctx.event("dish", "alert", "warning", &format!("Alert {} active", &k[6..]), None);
                        }
                    } else {
                        w.candidate = Some(c);
                    }
                    continue;
                }
                Some(s) if *s == raw => { w.candidate = None; }
                Some(s) => {
                    let old = s.clone();
                    w.flips.push_back(t);
                    let c = match w.candidate.take() {
                        Some((v, since, n)) if v == raw => (v, since, n + 1),
                        _ => (raw.clone(), t, 1),
                    };
                    if c.2 >= STABLE_POLLS && t - c.1 >= STABLE_S {
                        w.stable = Some(raw.clone());
                        w.flips.clear();
                        if k.starts_with("alert.") {
                            let on = raw == json!(true);
                            ctx.event("dish", "alert", if on { "warning" } else { "info" },
                                      &format!("Alert {} {}", &k[6..], if on { "raised" } else { "cleared" }), Some(json!({"metric": k, "old": old, "new": raw})));
                        } else {
                            let sev = if matches!(k, "disablement_code" | "hardware_self_test") { "warning" } else { "info" };
                            ctx.event("dish", "diagnostic", sev, &format!("{k} changed: {} -> {}", plain(&old), plain(&raw)),
                                      Some(json!({"metric": k, "old": old, "new": raw})));
                        }
                    } else {
                        w.candidate = Some(c);
                    }
                }
            }
            while w.flips.front().map_or(false, |x| t - x > FLAP_WINDOW_S) { w.flips.pop_front(); }
            let stable = w.stable.clone().unwrap_or(Value::Null);
            if !w.flips.is_empty() {
                // short-lived deviations: show the stable value, say how often it deviated
                let n = w.flips.len();
                m.note = Some(format!("intermittent: {n} brief readings other than {} in the last 10 min", plain(&stable)));
                m.value = stable.clone();
                if n >= 3 && t - w.last_flap_report > 3600.0 {
                    w.last_flap_report = t;
                    ctx.event("dish", "diagnostic", "warning",
                              &format!("{k} intermittent: {n} brief readings of {} in the last 10 min (stays {})", plain(&raw), plain(&stable)),
                              Some(json!({"metric": k, "count": n, "stable": stable, "seen": raw})));
                }
            }
        }
        // self-test codes follow the self test: hide codes of brief failures
        let st_flapping = self.w.get("hardware_self_test").map_or(false, |w| w.stable == Some(json!("PASSED")));
        if st_flapping {
            if let Some(c) = metrics.iter_mut().find(|m| m.metric == "hardware_self_test_codes") {
                if c.value.as_str().map_or(false, |s| !s.is_empty()) {
                    c.note = Some(format!("brief self-test failure codes: {}", c.value.as_str().unwrap_or("")));
                    c.value = json!("");
                }
            }
        }
    }
}

fn plain(v: &Value) -> String {
    match v { Value::String(s) => s.clone(), other => other.to_string() }
}

// ---------------------------------------------------------------- fast mode
struct Fast {
    target: String,
    latest: Arc<Mutex<(f64, Option<Value>)>>,
    fresh: Arc<Notify>,
    period: Arc<Mutex<f64>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    diag: Arc<Mutex<Option<Result<(f64, Value), String>>>>,
}

impl Drop for Fast {
    fn drop(&mut self) {
        for t in &self.tasks { t.abort(); }
    }
}

impl Fast {
    fn start(dish: Dish, ctx: Arc<Ctx>, period: f64, timeout: Duration) -> Fast {
        let latest = Arc::new(Mutex::new((0.0, None)));
        let fresh = Arc::new(Notify::new());
        let period = Arc::new(Mutex::new(period));
        let diag = Arc::new(Mutex::new(None));
        let sem = Arc::new(Semaphore::new(64));
        let (l, fr, p, d2) = (latest.clone(), fresh.clone(), period.clone(), dish.clone());
        let fire = tokio::spawn(async move {
            let t0 = tokio::time::Instant::now();
            let mut n: u32 = 0;
            loop {
                n += 1;
                let per = *p.lock().unwrap();
                if let Ok(permit) = sem.clone().try_acquire_owned() {
                    let (d, l, fr) = (d2.clone(), l.clone(), fr.clone());
                    let sent = now();
                    tokio::spawn(async move {
                        let r = d.call("get_status", timeout).await;
                        drop(permit);
                        if let Ok((_, v)) = r {
                            let mut g = l.lock().unwrap();
                            if sent > g.0 { *g = (sent, Some(v)); drop(g); fr.notify_one(); }
                        }
                    });
                }
                let next = t0 + Duration::from_secs_f64(per * n as f64);
                let nowi = tokio::time::Instant::now();
                if next > nowi { tokio::time::sleep_until(next).await; }
                else if nowi - next > Duration::from_millis(250) { n = ((nowi - t0).as_secs_f64() / per) as u32; } // resync
            }
        });
        let (dd, dg, c2) = (dish.clone(), diag.clone(), ctx.clone());
        let diag_loop = tokio::spawn(async move {
            loop {
                let r = dd.call("get_diagnostics", timeout).await;
                let ok = r.is_ok();
                *dg.lock().unwrap() = Some(r.map(|(_, v)| (now(), v)).map_err(|e| e.to_string()));
                if !ok { tokio::time::sleep(Duration::from_secs(1)).await; }
                if c2.shutting_down() { break; }
            }
        });
        Fast { target: dish.target.clone(), latest, fresh, period, tasks: vec![fire, diag_loop], diag }
    }
}

// ---------------------------------------------------------------- the collector
pub struct DishCollector {
    ctx: Arc<Ctx>,
    dish: Option<Dish>,
    events: EventDetector,
    last_persist: f64,
    fast: Option<Fast>,
}

impl DishCollector {
    pub fn new(ctx: Arc<Ctx>) -> DishCollector {
        ctx.register("dish");
        DishCollector { ctx, dish: None, events: EventDetector::default(), last_persist: 0.0, fast: None }
    }

    fn target(&self) -> String {
        let d = &self.ctx.settings.read().unwrap().dish;
        format!("{}:{}", d.host, d.port)
    }

    async fn client(&mut self) -> Result<Dish> {
        let target = self.target();
        if let Some(d) = &self.dish { if d.target == target { return Ok(d.clone()); } }
        let timeout = Duration::from_secs_f64(self.ctx.settings.read().unwrap().dish.timeout_seconds);
        let d = Dish::connect(&target, timeout).await?;
        self.dish = Some(d.clone());
        Ok(d)
    }

    fn set_connected(&self, ok: bool, err: Option<&str>) {
        let mut info = self.ctx.dish.lock().unwrap();
        if info.connected == Some(ok) { return; }
        let prev = info.connected;
        info.connected = Some(ok);
        drop(info);
        if ok {
            self.ctx.event("dish", "connection", "info", &format!("Dish reachable at {}", self.target()), None);
        } else if prev.is_some() || err.is_some() {
            self.ctx.event("dish", "connection", "error", &format!("Dish unreachable at {} ({})", self.target(),
                           err.unwrap_or("").split(':').next().unwrap_or("")), None);
        }
    }

    pub async fn run(mut self) {
        let mut backoff = 0.0f64;
        let mut stop = self.ctx.shutdown_rx.clone();
        loop {
            if self.ctx.shutting_down() { break; }
            let cfg = self.ctx.settings.read().unwrap().dish.clone();
            self.ctx.dish.lock().unwrap().target = self.target();
            self.ctx.set_health("dish", |h| { h.insert("last_attempt".into(), json!(now())); h.insert("enabled".into(), json!(true)); });
            let fast = cfg.extended_status && cfg.poll_interval_seconds < FAST_BELOW_S && !self.ctx.is_background();
            let timeout = Duration::from_secs_f64(cfg.timeout_seconds * 2.0 + 1.0);
            let r = tokio::time::timeout(timeout, async { if fast { self.collect_fast().await } else { self.collect().await } }).await
                .unwrap_or_else(|_| Err(anyhow!("TimeoutError")));
            let delay = match r {
                Ok(()) => {
                    let changed = { let h = self.ctx.health.lock().unwrap(); h.get("dish").map_or(true, |h| h.get("status") != Some(&json!("ok"))) };
                    self.ctx.set_health("dish", |h| {
                        h.insert("status".into(), json!("ok")); h.insert("last_success".into(), json!(now()));
                        h.insert("last_error".into(), Value::Null); h.insert("consecutive_failures".into(), json!(0));
                    });
                    if changed { self.ctx.publish_health(); }
                    backoff = 0.0;
                    if fast { 0.0 } else { self.ctx.slow(cfg.poll_interval_seconds, 60.0) }
                }
                Err(e) => {
                    let msg: String = format!("{e:#}").chars().take(300).collect();
                    let first = { let h = self.ctx.health.lock().unwrap(); h.get("dish").map_or(true, |h| h.get("status") != Some(&json!("failing"))) };
                    self.ctx.set_health("dish", |h| {
                        let n = h.get("consecutive_failures").and_then(Value::as_i64).unwrap_or(0) + 1;
                        h.insert("status".into(), json!("failing")); h.insert("last_error".into(), json!(msg.clone()));
                        h.insert("consecutive_failures".into(), json!(n));
                    });
                    if first {
                        tracing::warn!(target: "dish", "collector failing: {msg}");
                        self.ctx.event("dish", "collector", "warning", &format!("dish collector failing: {msg}"), None);
                        self.ctx.publish_health();
                    }
                    self.dish = None; // reconnect next time
                    self.fast = None;
                    self.ctx.hub.publish("dish", json!({"ts": now(), "connected": false, "error": msg}), true);
                    backoff = if backoff > 0.0 { (backoff * 2.0).min(300.0) } else { cfg.poll_interval_seconds.max(0.5) };
                    backoff
                }
            };
            if delay > 0.0 {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs_f64(delay)) => {}
                    _ = self.ctx.wake.notified() => {}
                    _ = stop.changed() => {}
                }
            }
        }
        self.fast = None;
    }

    async fn collect(&mut self) -> Result<()> {
        self.fast = None;
        let cfg = self.ctx.settings.read().unwrap().dish.clone();
        let dish = match self.client().await {
            Ok(d) => d,
            Err(e) => { self.set_connected(false, Some(&format!("{e:#}"))); return Err(e); }
        };
        let t = Duration::from_secs_f64(cfg.timeout_seconds);
        let ts = now();
        let (diag, st) = tokio::join!(dish.call("get_diagnostics", t),
                                      async { if cfg.extended_status { Some(dish.call("get_status", t).await) } else { None } });
        let diag = match diag {
            Ok((_, v)) => v,
            Err(e) => { self.set_connected(false, Some(&format!("{e:#}"))); return Err(e); }
        };
        self.set_connected(true, None);
        let st = st.map(|r| r.map(|(_, v)| v).map_err(|e| format!("{e:#}")));
        self.publish(ts, &diag, ts, st, cfg.extended_status);
        Ok(())
    }

    async fn collect_fast(&mut self) -> Result<()> {
        let cfg = self.ctx.settings.read().unwrap().dish.clone();
        let target = self.target();
        if self.fast.as_ref().map_or(true, |f| f.target != target) {
            let dish = match self.client().await {
                Ok(d) => d,
                Err(e) => { self.set_connected(false, Some(&format!("{e:#}"))); return Err(e); }
            };
            self.fast = Some(Fast::start(dish, self.ctx.clone(), cfg.poll_interval_seconds, Duration::from_secs(5)));
        }
        let fast = self.fast.as_ref().unwrap();
        *fast.period.lock().unwrap() = cfg.poll_interval_seconds;
        let fresh = fast.fresh.clone();
        if tokio::time::timeout(Duration::from_secs_f64(cfg.timeout_seconds), fresh.notified()).await.is_err() {
            return Err(anyhow!("no get_status answer within {} s (fast mode)", cfg.timeout_seconds));
        }
        let fast = self.fast.as_ref().unwrap();
        let (st_ts, st) = fast.latest.lock().unwrap().clone();
        let diag = fast.diag.lock().unwrap().clone();
        match diag {
            None => Ok(()), // first diagnostics answer not in yet
            Some(Err(e)) => { self.set_connected(false, Some(&e)); Err(anyhow!(e)) }
            Some(Ok((dts, d))) => {
                self.set_connected(true, None);
                self.publish(st_ts, &d, dts, st.map(Ok), true);
                Ok(())
            }
        }
    }

    fn publish(&mut self, ts: f64, diag: &Value, diag_ts: f64, st: Option<std::result::Result<Value, String>>, status_enabled: bool) {
        let ctx = self.ctx.clone();
        let mut metrics = normalize_diag(diag, diag_ts);
        {
            let mut info = ctx.dish.lock().unwrap();
            info.raw.insert("diagnostics".into(), json!({"ts": diag_ts, "response": diag}));
            if !status_enabled {
                info.status_health.insert("status".into(), json!("disabled"));
            }
        }
        match st {
            Some(Ok(s)) => {
                metrics.extend(normalize_status(&s, ts));
                if let Some(w) = ctx.updates.get() {
                    let outlook = w.check(&s, ts);
                    if let Some(at) = outlook.get("reboot_at").and_then(Value::as_f64) {
                        let scheduled = outlook.get("reboot_source").and_then(Value::as_str) == Some("scheduled");
                        metrics.push(Metric::new("software_update.reboot_at", json!(at), Some("unix"),
                                                 if scheduled { SRC_STATUS } else { "calculated from dish reboot hour" },
                                                 if scheduled { "observed" } else { "predicted" }, ts));
                    }
                    ctx.state.lock().unwrap().insert("update".into(), outlook);
                }
                let mut info = ctx.dish.lock().unwrap();
                info.raw.insert("status".into(), json!({"ts": ts, "response": s}));
                info.status_health.insert("status".into(), json!("ok"));
                info.status_health.insert("last_error".into(), Value::Null);
                info.status_health.insert("last_success".into(), json!(ts));
            }
            Some(Err(e)) => {
                let mut info = ctx.dish.lock().unwrap();
                let first = info.status_health.get("status") != Some(&json!("failing"));
                let msg: String = e.chars().take(300).collect();
                info.status_health.insert("status".into(), json!("failing"));
                info.status_health.insert("last_error".into(), json!(msg.clone()));
                drop(info);
                if first { ctx.event("dish", "collector", "warning", &format!("get_status adapter failing: {msg}"), None); }
            }
            None => {}
        }
        self.events.check(&ctx, &mut metrics);
        let mut map = Map::new();
        for m in &metrics { map.insert(m.metric.clone(), serde_json::to_value(m).unwrap_or(Value::Null)); }
        let snap = json!({"ts": ts, "metrics": map});
        ctx.state.lock().unwrap().insert("dish".into(), snap.clone());
        ctx.hub.publish("dish", snap, true);
        ctx.on_dish_location(&metrics);
        let persist = ctx.settings.read().unwrap().dish.persist_interval_seconds;
        if ts - self.last_persist >= persist {
            ctx.db.add_metrics("dish", metrics.into_iter().filter(|m| m.quality != "unavailable").collect());
            self.last_persist = ts;
        }
    }
}
