//! SQLite (WAL) with one serialized writer thread; reads use their own connection. Same schema
//! and file as the Python backend (SQLAlchemy models), so either backend can open the history.
use crate::metric::{now, Metric};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::{Arc, Mutex};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS dish_metrics (id INTEGER NOT NULL, ts FLOAT NOT NULL, source VARCHAR(64) NOT NULL,
  metric VARCHAR(64) NOT NULL, value_num FLOAT, value_text VARCHAR(256), unit VARCHAR(16), quality VARCHAR(12) NOT NULL, PRIMARY KEY (id));
CREATE INDEX IF NOT EXISTS ix_dish_metrics_metric_ts ON dish_metrics (metric, ts);
CREATE INDEX IF NOT EXISTS ix_dish_metrics_ts ON dish_metrics (ts);
CREATE INDEX IF NOT EXISTS ix_dish_metrics_metric ON dish_metrics (metric);
CREATE TABLE IF NOT EXISTS network_metrics (id INTEGER NOT NULL, ts FLOAT NOT NULL, source VARCHAR(64) NOT NULL,
  metric VARCHAR(64) NOT NULL, value_num FLOAT, value_text VARCHAR(256), unit VARCHAR(16), quality VARCHAR(12) NOT NULL, PRIMARY KEY (id));
CREATE INDEX IF NOT EXISTS ix_network_metrics_metric ON network_metrics (metric);
CREATE INDEX IF NOT EXISTS ix_network_metrics_ts ON network_metrics (ts);
CREATE INDEX IF NOT EXISTS ix_network_metrics_metric_ts ON network_metrics (metric, ts);
CREATE TABLE IF NOT EXISTS weather_metrics (latitude FLOAT, longitude FLOAT, id INTEGER NOT NULL, ts FLOAT NOT NULL,
  source VARCHAR(64) NOT NULL, metric VARCHAR(64) NOT NULL, value_num FLOAT, value_text VARCHAR(256), unit VARCHAR(16),
  quality VARCHAR(12) NOT NULL, PRIMARY KEY (id));
CREATE INDEX IF NOT EXISTS ix_weather_metrics_metric ON weather_metrics (metric);
CREATE INDEX IF NOT EXISTS ix_weather_metrics_ts ON weather_metrics (ts);
CREATE TABLE IF NOT EXISTS dish_events (id INTEGER NOT NULL, ts FLOAT NOT NULL, source VARCHAR(64) NOT NULL,
  kind VARCHAR(32) NOT NULL, severity VARCHAR(8) NOT NULL, message TEXT NOT NULL, data TEXT, PRIMARY KEY (id));
CREATE INDEX IF NOT EXISTS ix_dish_events_ts ON dish_events (ts);
CREATE TABLE IF NOT EXISTS satellite_elements (norad_id INTEGER NOT NULL, name VARCHAR(64) NOT NULL, epoch VARCHAR(32) NOT NULL,
  omm TEXT NOT NULL, source VARCHAR(256) NOT NULL, retrieved_ts FLOAT NOT NULL, PRIMARY KEY (norad_id));
CREATE TABLE IF NOT EXISTS satellite_positions (id INTEGER NOT NULL, ts FLOAT NOT NULL, norad_id INTEGER NOT NULL,
  azimuth_deg FLOAT NOT NULL, elevation_deg FLOAT NOT NULL, range_km FLOAT NOT NULL, latitude FLOAT NOT NULL,
  longitude FLOAT NOT NULL, altitude_km FLOAT NOT NULL, quality VARCHAR(12) NOT NULL, PRIMARY KEY (id));
CREATE INDEX IF NOT EXISTS ix_satellite_positions_ts ON satellite_positions (ts);
CREATE INDEX IF NOT EXISTS ix_satellite_positions_norad_id ON satellite_positions (norad_id);
CREATE TABLE IF NOT EXISTS settings ("key" VARCHAR(64) NOT NULL, value TEXT NOT NULL, updated_ts FLOAT NOT NULL, PRIMARY KEY ("key"));
CREATE TABLE IF NOT EXISTS alignment_samples (id INTEGER NOT NULL, ts FLOAT NOT NULL, res FLOAT NOT NULL, azimuth FLOAT NOT NULL,
  elevation FLOAT NOT NULL, desired_azimuth FLOAT, desired_elevation FLOAT, tilt FLOAT, uncertainty FLOAT, PRIMARY KEY (id));
CREATE INDEX IF NOT EXISTS ix_alignment_samples_ts ON alignment_samples (ts);
CREATE TABLE IF NOT EXISTS metric_rollups (id INTEGER NOT NULL, "table" VARCHAR(16) NOT NULL, ts FLOAT NOT NULL,
  metric VARCHAR(64) NOT NULL, source VARCHAR(64) NOT NULL, unit VARCHAR(16), quality VARCHAR(12) NOT NULL, n INTEGER NOT NULL,
  avg FLOAT NOT NULL, min FLOAT NOT NULL, max FLOAT NOT NULL, PRIMARY KEY (id));
CREATE INDEX IF NOT EXISTS ix_metric_rollups_ts ON metric_rollups (ts);
CREATE INDEX IF NOT EXISTS ix_metric_rollups_metric ON metric_rollups (metric);
CREATE INDEX IF NOT EXISTS ix_rollups_table_metric_ts ON metric_rollups ("table", metric, ts);
"#;

pub const METRIC_TABLES: [&str; 3] = ["dish", "network", "weather"];

type Job = Box<dyn FnOnce(&Connection) -> Result<()> + Send>;

#[derive(Clone)]
pub struct Db {
    pub path: PathBuf,
    tx: SyncSender<Option<Job>>,
    read: Arc<Mutex<Connection>>,
    writer: Arc<Mutex<Option<std::thread::JoinHandle<()>>>>,
}

fn open(path: &Path) -> Result<Connection> {
    let c = Connection::open(path)?;
    c.pragma_update(None, "journal_mode", "WAL")?;
    c.pragma_update(None, "synchronous", "NORMAL")?;
    c.busy_timeout(std::time::Duration::from_millis(5000))?;
    Ok(c)
}

impl Db {
    pub fn open(path: PathBuf) -> Result<Db> {
        if let Some(p) = path.parent() { std::fs::create_dir_all(p)?; }
        let mut w = open(&path)?;
        w.execute_batch(SCHEMA)?;
        let (tx, rx) = sync_channel::<Option<Job>>(10_000);
        let h = std::thread::Builder::new().name("db-writer".into()).spawn(move || {
            while let Ok(Some(job)) = rx.recv() {
                let r = w.transaction().map_err(anyhow::Error::from).and_then(|t| {
                    job(&t)?;
                    t.commit()?;
                    Ok(())
                });
                if let Err(e) = r {
                    tracing::error!("database write failed: {e:#}");
                }
            }
        })?;
        Ok(Db { read: Arc::new(Mutex::new(open(&path)?)), path, tx, writer: Arc::new(Mutex::new(Some(h))) })
    }

    pub fn write(&self, job: impl FnOnce(&Connection) -> Result<()> + Send + 'static) {
        if self.tx.try_send(Some(Box::new(job))).is_err() {
            tracing::error!("write queue full - dropping a write");
        }
    }

    /// Flush pending writes and stop the writer.
    pub fn close(&self) {
        let _ = self.tx.send(None);
        if let Some(h) = self.writer.lock().unwrap().take() {
            let _ = h.join();
        }
    }

    pub async fn read<T: Send + 'static>(&self, f: impl FnOnce(&Connection) -> Result<T> + Send + 'static) -> Result<T> {
        let c = self.read.clone();
        tokio::task::spawn_blocking(move || f(&c.lock().unwrap())).await?
    }

    // ------------------------------------------------------------ writes
    pub fn add_metrics(&self, table: &'static str, metrics: Vec<Metric>) {
        if metrics.is_empty() { return; }
        self.write(move |c| {
            let mut st = c.prepare_cached(&format!(
                "INSERT INTO {table}_metrics (ts, source, metric, value_num, value_text, unit, quality) VALUES (?,?,?,?,?,?,?)"))?;
            for m in metrics {
                let (num, text): (Option<f64>, Option<String>) = match &m.value {
                    Value::Bool(b) => (Some(if *b { 1.0 } else { 0.0 }), None),
                    Value::Number(n) => (n.as_f64(), None),
                    Value::String(s) => (None, Some(s.clone())),
                    _ => (None, None),
                };
                st.execute(params![m.ts, m.source, m.metric, num, text, m.unit, m.quality])?;
            }
            Ok(())
        });
    }

    pub fn add_event(&self, source: &str, kind: &str, severity: &str, message: &str, data: Option<Value>) -> Value {
        let ts = now();
        let ev = json!({"ts": ts, "source": source, "kind": kind, "severity": severity, "message": message, "data": data});
        let (s, k, sv, m) = (source.to_string(), kind.to_string(), severity.to_string(), message.to_string());
        let d = data.map(|d| d.to_string());
        self.write(move |c| {
            c.execute("INSERT INTO dish_events (ts, source, kind, severity, message, data) VALUES (?,?,?,?,?,?)",
                      params![ts, s, k, sv, m, d])?;
            Ok(())
        });
        ev
    }

    pub fn save_settings_snapshot(&self, json_text: String) {
        self.write(move |c| {
            c.execute("INSERT INTO settings (\"key\", value, updated_ts) VALUES ('config', ?, ?)
                       ON CONFLICT(\"key\") DO UPDATE SET value = excluded.value, updated_ts = excluded.updated_ts",
                      params![json_text, now()])?;
            Ok(())
        });
    }

    // ------------------------------------------------------------ reads
    /// Detailed samples, preceded by hourly rollups for the part of the range already aggregated
    /// (those carry "aggregated": true and min/max/n) - same as the Python repository.
    pub async fn metric_history(&self, table: &'static str, metric: Option<String>, since: f64, until: f64, limit: i64) -> Result<Vec<Value>> {
        self.read(move |c| {
            let first: Option<f64> = c.query_row(&format!("SELECT min(ts) FROM {table}_metrics"), [], |r| r.get(0))?;
            let mut out = vec![];
            if first.map_or(true, |f| since < f) {
                let mut q = String::from("SELECT ts, metric, avg, min, max, n, unit, source, quality FROM metric_rollups WHERE \"table\" = ?1 AND ts >= ?2 AND ts <= ?3");
                if first.is_some() { q += " AND ts + 3600 <= ?4"; }
                if metric.is_some() { q += " AND metric = ?5"; }
                q += " ORDER BY ts LIMIT ?6";
                let mut st = c.prepare(&q)?;
                let rows = st.query_map(params![table, since - 3600.0, until, first.unwrap_or(0.0), metric.clone().unwrap_or_default(), limit], |r| {
                    Ok(json!({"ts": r.get::<_, f64>(0)? + 1800.0, "metric": r.get::<_, String>(1)?, "value": r.get::<_, f64>(2)?,
                              "min": r.get::<_, f64>(3)?, "max": r.get::<_, f64>(4)?, "n": r.get::<_, i64>(5)?,
                              "unit": r.get::<_, Option<String>>(6)?, "source": r.get::<_, String>(7)?,
                              "quality": r.get::<_, String>(8)?, "aggregated": true}))
                })?;
                for r in rows { out.push(r?); }
            }
            let mut q = format!("SELECT ts, metric, value_num, value_text, unit, source, quality FROM {table}_metrics WHERE ts >= ?1 AND ts <= ?2");
            if metric.is_some() { q += " AND metric = ?3"; }
            q += " ORDER BY ts DESC LIMIT ?4";
            let mut st = c.prepare(&q)?;
            let rows = st.query_map(params![since, until, metric.unwrap_or_default(), limit], |r| {
                let num: Option<f64> = r.get(2)?;
                let text: Option<String> = r.get(3)?;
                Ok(json!({"ts": r.get::<_, f64>(0)?, "metric": r.get::<_, String>(1)?,
                          "value": text.map(Value::from).unwrap_or_else(|| num.map(Value::from).unwrap_or(Value::Null)),
                          "unit": r.get::<_, Option<String>>(4)?, "source": r.get::<_, String>(5)?, "quality": r.get::<_, String>(6)?}))
            })?;
            let mut detail: Vec<Value> = rows.collect::<std::result::Result<_, _>>()?;
            detail.reverse();
            out.extend(detail);
            Ok(out)
        }).await
    }

    pub async fn events(&self, since: f64, until: f64, limit: i64) -> Result<Vec<Value>> {
        self.read(move |c| {
            let mut st = c.prepare("SELECT ts, source, kind, severity, message, data FROM dish_events WHERE ts >= ? AND ts <= ? ORDER BY ts DESC LIMIT ?")?;
            let rows = st.query_map(params![since, until, limit], |r| {
                let data: Option<String> = r.get(5)?;
                Ok(json!({"ts": r.get::<_, f64>(0)?, "source": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?,
                          "severity": r.get::<_, String>(3)?, "message": r.get::<_, String>(4)?,
                          "data": data.and_then(|d| serde_json::from_str::<Value>(&d).ok())}))
            })?;
            Ok(rows.collect::<std::result::Result<_, _>>()?)
        }).await
    }

    pub async fn setting(&self, key: &'static str) -> Result<Option<String>> {
        self.read(move |c| Ok(c.query_row("SELECT value FROM settings WHERE \"key\" = ?", [key], |r| r.get(0)).optional()?)).await
    }
}
