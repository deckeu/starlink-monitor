//! The single metric shape used everywhere (collectors -> DB -> API -> UI). Every value carries
//! its source and quality so calculated or predicted data is never mistaken for a measurement.
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, Serialize)]
pub struct Metric {
    pub metric: String,
    pub value: Value, // number | bool | string | null
    pub unit: Option<String>,
    pub source: String,
    pub quality: &'static str, // observed | calculated | predicted | unavailable
    pub ts: f64,
    pub note: Option<String>,
}

impl Metric {
    pub fn new(metric: impl Into<String>, value: impl Into<Value>, unit: Option<&str>, source: &str, quality: &'static str, ts: f64) -> Metric {
        Metric { metric: metric.into(), value: value.into(), unit: unit.map(String::from), source: source.into(), quality, ts, note: None }
    }
    pub fn unavailable(metric: impl Into<String>, source: &str, unit: Option<&str>, note: &str) -> Metric {
        Metric { metric: metric.into(), value: Value::Null, unit: unit.map(String::from), source: source.into(),
                 quality: "unavailable", ts: now(), note: Some(note.into()) }
    }
}

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}
