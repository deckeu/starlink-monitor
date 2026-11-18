//! Configuration: shipped defaults (config/default.toml, compiled in) + the per-user TOML,
//! validated with the same ranges as the Python backend. The Settings screen edits the user
//! file through PUT /api/settings. Coordinates are never assumed.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

pub const APP_ID: &str = "starlink-monitor";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_TOML: &str = include_str!("../../config/default.toml");

// ---------------------------------------------------------------- OS directories
fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}
fn home() -> PathBuf {
    env_path("HOME").or_else(|| env_path("USERPROFILE")).unwrap_or_else(|| PathBuf::from("."))
}

/// Mobile apps set this once at start (the app's private data directory).
static BASE_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
pub fn set_base_dir(p: PathBuf) {
    let _ = BASE_DIR.set(p);
}

pub fn config_dir() -> PathBuf {
    if let Some(b) = BASE_DIR.get() {
        return b.join("config");
    }
    if cfg!(windows) {
        env_path("APPDATA").unwrap_or_else(|| home().join("AppData").join("Roaming")).join(APP_ID)
    } else {
        env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config")).join(APP_ID)
    }
}

/// Runtime data (SQLite, orbital cache, logs) - never inside the install folder.
pub fn data_dir() -> PathBuf {
    if let Some(p) = env_path("STARLINK_MONITOR_DATA_DIR") {
        return p;
    }
    if let Some(b) = BASE_DIR.get() {
        return b.join("data");
    }
    if cfg!(windows) {
        env_path("LOCALAPPDATA").unwrap_or_else(|| home().join("AppData").join("Local")).join(APP_ID)
    } else {
        env_path("XDG_DATA_HOME").unwrap_or_else(|| home().join(".local").join("share")).join(APP_ID)
    }
}

pub fn user_config_file() -> PathBuf {
    env_path("STARLINK_MONITOR_CONFIG").unwrap_or_else(|| config_dir().join("config.toml"))
}

// ---------------------------------------------------------------- schema (field order = Python's)
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ApplicationCfg { pub name: String, pub environment: String }
impl Default for ApplicationCfg {
    fn default() -> Self { Self { name: "Starlink Monitor".into(), environment: "development".into() } }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DishCfg {
    pub host: String, pub port: i64, pub poll_interval_seconds: f64, pub persist_interval_seconds: f64,
    pub timeout_seconds: f64, pub extended_status: bool,
}
impl Default for DishCfg {
    fn default() -> Self {
        Self { host: "192.168.100.1".into(), port: 9200, poll_interval_seconds: 5.0, persist_interval_seconds: 30.0,
               timeout_seconds: 4.0, extended_status: true }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LocationCfg { pub source: String, pub latitude: Option<f64>, pub longitude: Option<f64>, pub altitude_m: Option<f64> }
impl Default for LocationCfg {
    fn default() -> Self { Self { source: "dish".into(), latitude: None, longitude: None, altitude_m: None } }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SatelliteCfg {
    pub provider: String, pub url: String, pub fallback_url: String, pub refresh_interval_hours: f64,
    pub minimum_elevation_degrees: f64, pub position_update_interval_seconds: f64, pub persist_interval_seconds: f64,
}
impl Default for SatelliteCfg {
    fn default() -> Self {
        Self { provider: "celestrak".into(), url: String::new(), fallback_url: String::new(), refresh_interval_hours: 3.0,
               minimum_elevation_degrees: 10.0, position_update_interval_seconds: 5.0, persist_interval_seconds: 60.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NetworkCfg {
    pub enabled: bool, pub poll_interval_seconds: f64, pub gateway: String, pub external_host: String,
    pub dns_server: String, pub dns_query: String, pub loss_window: i64, pub throughput_enabled: bool,
    pub throughput_interval_hours: f64, pub throughput_download_mb: f64, pub throughput_upload_mb: f64,
}
impl Default for NetworkCfg {
    fn default() -> Self {
        Self { enabled: true, poll_interval_seconds: 5.0, gateway: String::new(), external_host: "1.1.1.1".into(),
               dns_server: "1.1.1.1".into(), dns_query: "starlink.com".into(), loss_window: 60, throughput_enabled: false,
               throughput_interval_hours: 6.0, throughput_download_mb: 25.0, throughput_upload_mb: 10.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WeatherCfg { pub enabled: bool, pub refresh_interval_minutes: f64 }
impl Default for WeatherCfg { fn default() -> Self { Self { enabled: true, refresh_interval_minutes: 15.0 } } }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DatabaseCfg { pub retention_days: i64, pub rollup_retention_days: i64 }
impl Default for DatabaseCfg { fn default() -> Self { Self { retention_days: 30, rollup_retention_days: 365 } } }

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct NotificationsCfg {
    pub enabled: bool, pub desktop: bool, pub reboot_reminder_hours: f64, pub sound: bool, pub require_click: bool,
    pub ntfy_server: String, pub ntfy_topic: String,
}
impl Default for NotificationsCfg {
    fn default() -> Self {
        Self { enabled: true, desktop: true, reboot_reminder_hours: 3.0, sound: true, require_click: true,
               ntfy_server: "https://ntfy.sh".into(), ntfy_topic: String::new() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AlignmentCfg {
    pub enabled: bool, pub sample_interval_seconds: f64, pub full_resolution_hours: f64,
    pub medium_resolution_hours: f64, pub optimal_band_deg: f64,
}
impl Default for AlignmentCfg {
    fn default() -> Self {
        Self { enabled: true, sample_interval_seconds: 0.5, full_resolution_hours: 3.0, medium_resolution_hours: 48.0,
               optimal_band_deg: 1.0 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Settings {
    pub application: ApplicationCfg,
    pub dish: DishCfg,
    pub location: LocationCfg,
    pub satellite: SatelliteCfg,
    pub network: NetworkCfg,
    pub weather: WeatherCfg,
    pub database: DatabaseCfg,
    pub notifications: NotificationsCfg,
    pub alignment: AlignmentCfg,
}

/// One validation error, pydantic-shaped (`loc`, `msg`, `type`) - the Settings screen shows them.
fn err(section: &str, field: &str, msg: String) -> Value {
    json!({"loc": [section, field], "msg": msg, "type": "value_error"})
}

impl Settings {
    pub fn validate(&self) -> Vec<Value> {
        let mut e = vec![];
        let mut range = |sec: &str, f: &str, v: f64, lo: f64, hi: f64| {
            if !(v.is_finite() && v >= lo && v <= hi) {
                e.push(err(sec, f, format!("Input should be between {lo} and {hi}")));
            }
        };
        let d = &self.dish;
        range("dish", "port", d.port as f64, 1.0, 65535.0);
        range("dish", "poll_interval_seconds", d.poll_interval_seconds, 0.01, 3600.0);
        range("dish", "persist_interval_seconds", d.persist_interval_seconds, 1.0, 3600.0);
        range("dish", "timeout_seconds", d.timeout_seconds, 0.5, 60.0);
        let l = &self.location;
        if let Some(v) = l.latitude { range("location", "latitude", v, -90.0, 90.0) }
        if let Some(v) = l.longitude { range("location", "longitude", v, -180.0, 180.0) }
        if let Some(v) = l.altitude_m { range("location", "altitude_m", v, -500.0, 9000.0) }
        let s = &self.satellite;
        range("satellite", "refresh_interval_hours", s.refresh_interval_hours, 0.5, 48.0);
        range("satellite", "minimum_elevation_degrees", s.minimum_elevation_degrees, 0.0, 89.0);
        range("satellite", "position_update_interval_seconds", s.position_update_interval_seconds, 1.0, 300.0);
        range("satellite", "persist_interval_seconds", s.persist_interval_seconds, 5.0, 3600.0);
        let n = &self.network;
        range("network", "poll_interval_seconds", n.poll_interval_seconds, 1.0, 3600.0);
        range("network", "loss_window", n.loss_window as f64, 5.0, 3600.0);
        range("network", "throughput_interval_hours", n.throughput_interval_hours, 1.0, 168.0);
        range("network", "throughput_download_mb", n.throughput_download_mb, 1.0, 500.0);
        range("network", "throughput_upload_mb", n.throughput_upload_mb, 0.0, 200.0);
        range("weather", "refresh_interval_minutes", self.weather.refresh_interval_minutes, 5.0, 1440.0);
        range("database", "retention_days", self.database.retention_days as f64, 1.0, 3650.0);
        range("database", "rollup_retention_days", self.database.rollup_retention_days as f64, 1.0, 36500.0);
        range("notifications", "reboot_reminder_hours", self.notifications.reboot_reminder_hours, 0.25, 48.0);
        let a = &self.alignment;
        range("alignment", "sample_interval_seconds", a.sample_interval_seconds, 0.1, 300.0);
        range("alignment", "full_resolution_hours", a.full_resolution_hours, 0.5, 48.0);
        range("alignment", "medium_resolution_hours", a.medium_resolution_hours, 1.0, 720.0);
        range("alignment", "optimal_band_deg", a.optimal_band_deg, 0.1, 10.0);
        let mut one_of = |sec: &str, f: &str, v: &str, ok: &[&str]| {
            if !ok.contains(&v) {
                e.push(err(sec, f, format!("Input should be {}", ok.iter().map(|o| format!("'{o}'")).collect::<Vec<_>>().join(" or "))));
            }
        };
        one_of("application", "environment", &self.application.environment, &["development", "production"]);
        one_of("location", "source", &self.location.source, &["dish", "manual"]);
        one_of("satellite", "provider", &self.satellite.provider, &["celestrak"]);
        if l.source == "manual" && (l.latitude.is_none() || l.longitude.is_none()) {
            e.push(json!({"loc": ["location"], "msg": "Value error, manual location needs latitude and longitude",
                          "type": "value_error"}));
        }
        if s.url.is_empty() {
            e.push(err("satellite", "url", "Field required".into()));
        }
        e
    }

    /// Validate a merged JSON document (from the user file or PUT /api/settings).
    pub fn from_json(v: Value) -> std::result::Result<Settings, Vec<Value>> {
        let s: Settings = serde_json::from_value(v).map_err(|e| vec![json!({"loc": [], "msg": e.to_string(), "type": "type_error"})])?;
        let errs = s.validate();
        if errs.is_empty() { Ok(s) } else { Err(errs) }
    }
}

pub fn deep_merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(b), Value::Object(o)) => {
            for (k, v) in o {
                match b.get_mut(k) {
                    Some(bv) if bv.is_object() && v.is_object() => deep_merge(bv, v),
                    _ => { b.insert(k.clone(), v.clone()); }
                }
            }
        }
        (b, o) => *b = o.clone(),
    }
}

fn toml_to_json(t: toml::Value) -> Value {
    serde_json::to_value(t).unwrap_or(Value::Null)
}

pub fn load_settings() -> Result<Settings> {
    let mut data = toml_to_json(toml::from_str::<toml::Value>(DEFAULT_TOML).context("default.toml")?);
    let uf = user_config_file();
    if uf.exists() {
        let text = std::fs::read_to_string(&uf)?;
        let user: toml::Value = toml::from_str(&text).with_context(|| format!("{}", uf.display()))?;
        deep_merge(&mut data, &toml_to_json(user));
    }
    Settings::from_json(data).map_err(|e| anyhow::anyhow!("invalid settings: {}", Value::Array(e)))
}

fn toml_value(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            // Python repr(): floats keep a ".0"
            if n.is_f64() {
                let f = n.as_f64().unwrap();
                if f.fract() == 0.0 && f.abs() < 1e16 { format!("{f:.1}") } else { format!("{f}") }
            } else { n.to_string() }
        }
        Value::String(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        other => format!("\"{other}\""),
    }
}

/// Write the full validated settings as the user's TOML (None values omitted), atomically.
pub fn save_user_settings(s: &Settings) -> Result<PathBuf> {
    let mut lines = vec!["# Starlink Monitor user settings - written by the Settings screen".to_string(), String::new()];
    if let Value::Object(sections) = serde_json::to_value(s)? {
        for (sec, model) in sections {
            lines.push(format!("[{sec}]"));
            if let Value::Object(fields) = model {
                for (k, v) in fields {
                    if !v.is_null() {
                        lines.push(format!("{k} = {}", toml_value(&v)));
                    }
                }
            }
            lines.push(String::new());
        }
    }
    let path = user_config_file();
    if let Some(p) = path.parent() { std::fs::create_dir_all(p)?; }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, lines.join("\n"))?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Dotted names of the fields that differ between two settings documents (event detail).
pub fn diff(a: &Value, b: &Value, prefix: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            let mut keys: Vec<&String> = x.keys().chain(y.keys()).collect();
            keys.sort(); keys.dedup();
            for k in keys {
                let (av, bv) = (x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null));
                if av.is_object() && bv.is_object() { diff(av, bv, &format!("{prefix}{k}."), out) }
                else if av != bv { out.push(format!("{prefix}{k}")) }
            }
        }
        _ => if a != b { out.push(prefix.trim_end_matches('.').to_string()) },
    }
}
