//! Shared backend state (the Python `Context`): settings, hub, database, per-source health,
//! latest snapshots, events, observer location, wake/shutdown signals.
use crate::config::{Settings, data_dir, user_config_file};
use crate::db::Db;
use crate::hub::Hub;
use crate::metric::{now, Metric};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::{Mutex, RwLock};
use tokio::sync::{watch, Notify};

pub struct Ctx {
    pub settings: RwLock<Settings>,
    pub hub: Hub,
    pub db: Db,
    pub token: String,
    pub started: f64,
    /// latest snapshot per source ("dish", "network", "weather") for the REST endpoints
    pub state: Mutex<BTreeMap<String, Value>>,
    /// per-collector health: {source, status, last_success, last_attempt, last_error, consecutive_failures, enabled}
    pub health: Mutex<BTreeMap<String, Map<String, Value>>>,
    pub dish_location: Mutex<Option<Value>>,
    /// dish-collector details for /api/dish/status
    pub dish: Mutex<DishInfo>,
    /// settings changed: collectors run their next cycle now
    pub wake: Notify,
    pub shutdown_tx: watch::Sender<bool>,
    pub shutdown_rx: watch::Receiver<bool>,
    pub notifier: std::sync::OnceLock<crate::notify::Notifier>,
    pub updates: std::sync::OnceLock<crate::notify::UpdateWatcher>,
    pub sats: crate::satellites::Shared,
    /// Mobile app in the background: collectors slow down (see `slow()`), dish keeps a 60 s
    /// heartbeat so update alerts still fire while the OS lets the app run.
    pub background: std::sync::atomic::AtomicBool,
}

#[derive(Default)]
pub struct DishInfo {
    pub connected: Option<bool>,
    pub target: String,
    pub raw: Map<String, Value>,
    pub status_health: Map<String, Value>,
}

impl Ctx {
    pub fn new(settings: Settings, db: Db, token: String) -> Ctx {
        let (tx, rx) = watch::channel(false);
        let mut sh = Map::new();
        sh.insert("status".into(), "starting".into());
        sh.insert("last_error".into(), Value::Null);
        sh.insert("last_success".into(), Value::Null);
        Ctx {
            settings: RwLock::new(settings), hub: Hub::default(), db, token, started: now(),
            state: Mutex::new(BTreeMap::new()), health: Mutex::new(BTreeMap::new()), dish_location: Mutex::new(None),
            dish: Mutex::new(DishInfo { status_health: sh, ..Default::default() }), wake: Notify::new(),
            shutdown_tx: tx, shutdown_rx: rx,
            notifier: std::sync::OnceLock::new(), updates: std::sync::OnceLock::new(), sats: Default::default(), background: Default::default(),
        }
    }

    pub fn settings(&self) -> Settings {
        self.settings.read().unwrap().clone()
    }

    pub fn shutting_down(&self) -> bool {
        *self.shutdown_rx.borrow()
    }

    // ---------------------------------------------------------- events
    pub fn event(&self, source: &str, kind: &str, severity: &str, message: &str, data: Option<Value>) {
        let ev = self.db.add_event(source, kind, severity, message, data);
        self.hub.publish("event", ev, false);
        tracing::info!(target: "scheduler", "event {source}/{kind} {severity}: {message}");
    }

    // ---------------------------------------------------------- health
    pub fn register(&self, name: &str) {
        let mut h = Map::new();
        for (k, v) in [("source", json!(name)), ("status", json!("starting")), ("last_success", Value::Null),
                       ("last_attempt", Value::Null), ("last_error", Value::Null), ("consecutive_failures", json!(0)),
                       ("enabled", json!(true))] {
            h.insert(k.into(), v);
        }
        self.health.lock().unwrap().insert(name.into(), h);
    }
    pub fn set_health(&self, name: &str, f: impl FnOnce(&mut Map<String, Value>)) {
        if let Some(h) = self.health.lock().unwrap().get_mut(name) {
            f(h);
        }
    }
    pub fn health_json(&self) -> Value {
        let mut out = Map::new();
        for (k, v) in self.health.lock().unwrap().iter() {
            out.insert(k.clone(), Value::Object(v.clone()));
        }
        if let Some(Value::Object(d)) = out.get_mut("dish") {
            d.insert("status_adapter".into(), Value::Object(self.dish.lock().unwrap().status_health.clone()));
        }
        Value::Object(out)
    }
    pub fn publish_health(&self) {
        self.hub.publish("health", self.health_json(), true);
    }

    // ---------------------------------------------------------- observer location
    pub fn on_dish_location(&self, metrics: &[Metric]) {
        let get = |n: &str| metrics.iter().find(|m| m.metric == n);
        let (lat, lon) = (get("location.latitude"), get("location.longitude"));
        let source = self.settings.read().unwrap().location.source.clone();
        match (lat, lon) {
            (Some(la), Some(lo)) if la.quality == "observed" && !la.value.is_null() => {
                let alt = get("location.altitude").and_then(|a| a.value.as_f64()).unwrap_or(0.0);
                let new = json!({"latitude": la.value.as_f64(), "longitude": lo.value.as_f64(), "altitude_m": alt,
                                 "source": "dish_gps", "ts": la.ts});
                let first = self.dish_location.lock().unwrap().is_none();
                if first && source == "dish" {
                    self.event("location", "diagnostic", "info", &format!("Observer location from dish GPS: {:.4}, {:.4}",
                               la.value.as_f64().unwrap_or(0.0), lo.value.as_f64().unwrap_or(0.0)), None);
                    self.wake.notify_waiters();
                }
                *self.dish_location.lock().unwrap() = Some(new);
            }
            _ => {
                if self.dish_location.lock().unwrap().take().is_some() && source == "dish" {
                    self.event("location", "diagnostic", "warning", "Dish GPS location no longer available", None);
                    self.wake.notify_waiters();
                }
            }
        }
    }
    pub fn observer(&self) -> Option<Value> {
        let loc = self.settings.read().unwrap().location.clone();
        if loc.source == "manual" {
            let (la, lo) = (loc.latitude?, loc.longitude?);
            return Some(json!({"latitude": la, "longitude": lo, "altitude_m": loc.altitude_m.unwrap_or(0.0), "source": "manual"}));
        }
        self.dish_location.lock().unwrap().clone()
    }
    pub fn location_status(&self) -> Value {
        if let Some(Value::Object(mut o)) = self.observer() {
            o.insert("configured".into(), json!(true));
            return Value::Object(o);
        }
        let src = self.settings.read().unwrap().location.source.clone();
        let why = if src == "manual" { "manual coordinates incomplete" }
                  else { "waiting for the dish GPS fix - enable local location access in the Starlink app" };
        json!({"configured": false, "source": src, "reason": why})
    }

    /// Interval to use for a periodic job: while backgrounded at least `bg_s`.
    pub fn slow(&self, interval: f64, bg_s: f64) -> f64 {
        if self.background.load(std::sync::atomic::Ordering::Relaxed) { interval.max(bg_s) } else { interval }
    }
    pub fn is_background(&self) -> bool { self.background.load(std::sync::atomic::Ordering::Relaxed) }

    pub fn info(&self) -> Value {
        json!({"database": self.db.path.display().to_string(), "data_dir": data_dir().display().to_string(),
               "config_file": user_config_file().display().to_string()})
    }
}
