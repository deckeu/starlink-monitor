//! Backend runtime: logging, database, collectors, HTTP server, graceful shutdown. Used by the
//! standalone server binary (desktop sidecar / tests) and, later, in-process by the app itself.
use crate::collectors::dish::DishCollector;
use crate::config::{self, data_dir, VERSION};
use crate::db::Db;
use crate::state::Ctx;
use anyhow::Result;
use std::io::Write;
use std::sync::{Arc, Mutex};

/// Log to stderr and `<data dir>/logs/backend.log` in the Python backend's format
/// (`2026-11-13 00:48:01,190 INFO target: message`).
pub fn init_logging() {
    use tracing_subscriber::fmt::{format::Writer, time::FormatTime};
    struct PyTime;
    impl FormatTime for PyTime {
        fn format_time(&self, w: &mut Writer<'_>) -> std::fmt::Result {
            let t = chrono::Local::now();
            write!(w, "{},{:03}", t.format("%Y-%m-%d %H:%M:%S"), t.timestamp_subsec_millis())
        }
    }
    #[derive(Clone)]
    struct Tee(Arc<Mutex<Option<std::fs::File>>>);
    impl Write for Tee {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            let _ = std::io::stderr().write_all(b);
            if let Some(f) = self.0.lock().unwrap().as_mut() { let _ = f.write_all(b); }
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
    }
    let dir = data_dir().join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("backend.log");
    if std::fs::metadata(&path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&path, dir.join("backend.log.1"));
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok();
    let tee = Tee(Arc::new(Mutex::new(file)));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,h2=warn,hyper=warn,tower=warn".into()))
        .with_timer(PyTime).with_ansi(false).with_level(true).with_target(true)
        .event_format(tracing_subscriber::fmt::format().with_timer(PyTime).with_ansi(false).compact())
        .with_writer(move || tee.clone())
        .try_init();
}

pub struct Running {
    pub ctx: Arc<Ctx>,
    pub port: u16,
    server: tokio::task::JoinHandle<()>,
    collectors: Vec<tokio::task::JoinHandle<()>>,
}

/// Start everything on `127.0.0.1:port` (0 = any free port; loopback only).
pub async fn start(token: String, port: u16) -> Result<Running> {
    let settings = config::load_settings()?;
    tracing::info!(target: "backend", "settings loaded from {}", config::user_config_file().display());
    let db = Db::open(data_dir().join("starlink-monitor.db"))?;
    tracing::info!(target: "backend", "database open");
    let ctx = Arc::new(Ctx::new(settings, db, token));
    {
        let (w1, w2, w3) = (Arc::downgrade(&ctx), Arc::downgrade(&ctx), Arc::downgrade(&ctx));
        let notifier = crate::notify::Notifier {
            settings: Arc::new(move || w1.upgrade().map(|c| c.settings().notifications).unwrap_or_default()),
            on_sent: Arc::new(move |rec: serde_json::Value| {
                if let Some(c) = w2.upgrade() {
                    let sev = if rec["persistent"] == serde_json::json!(true) { "warning" } else { "info" };
                    c.event("notifications", "notification", sev,
                            &format!("{} - {}", rec["title"].as_str().unwrap_or(""), rec["body"].as_str().unwrap_or("")),
                            Some(serde_json::json!({"kind": rec["kind"], "channels": rec["channels"]})));
                }
            }),
        };
        let watcher = crate::notify::UpdateWatcher::new(data_dir().join("update_notifications.json"), notifier.clone(),
            Arc::new(move || w3.upgrade().map(|c| c.settings().notifications.reboot_reminder_hours).unwrap_or(3.0)));
        let _ = ctx.notifier.set(notifier);
        let _ = ctx.updates.set(watcher);
    }
    ctx.event("backend", "diagnostic", "info", "Backend started", Some(serde_json::json!({"version": VERSION, "backend": "rust"})));
    tracing::info!(target: "backend", "ready");
    crate::satellites::load_cached(&ctx, &ctx.sats).await;
    let c = &ctx;
    let collectors = vec![
        supervised(c, "celestrak", |x| crate::satellites::run_elements(x.clone(), x.sats.clone())),
        supervised(c, "positions", |x| crate::satellites::run_positions(x.clone(), x.sats.clone())),
        supervised(c, "sky", |x| crate::satellites::run_sky(x.clone(), x.sats.clone())),
        supervised(c, "dish", |x| DishCollector::new(x).run()),
        supervised(c, "alignment", crate::collectors::alignment::run_sampler),
        supervised(c, "calibration", crate::collectors::alignment::run_calibration),
        supervised(c, "retention", retention),
        supervised(c, "network", crate::collectors::network::run_network),
        supervised(c, "throughput", crate::collectors::network::run_throughput),
        supervised(c, "weather", crate::collectors::network::run_weather),
    ];

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let port = listener.local_addr()?.port();
    let app = crate::api::router(ctx.clone());
    let mut stop = ctx.shutdown_rx.clone();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).with_graceful_shutdown(async move { let _ = stop.changed().await; }).await;
    });
    Ok(Running { ctx, port, server, collectors })
}

impl Running {
    /// Wait for a shutdown request, then stop collectors and flush the database.
    pub async fn wait(self) {
        let mut stop = self.ctx.shutdown_rx.clone();
        while !*stop.borrow() { if stop.changed().await.is_err() { break; } }
        for c in &self.collectors { c.abort(); }
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), self.server).await;
        self.ctx.event("backend", "diagnostic", "info", "Backend stopped", None);
        let db = self.ctx.db.clone();
        let _ = tokio::task::spawn_blocking(move || db.close()).await;
        tracing::info!(target: "backend", "stopped cleanly");
    }
}

/// Every 15 min: hourly rollups + deletion of old detail, and alignment-history thinning.
async fn retention(ctx: Arc<Ctx>) {
    ctx.register("retention");
    let mut stop = ctx.shutdown_rx.clone();
    loop {
        tokio::select! { _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => {}, _ = stop.changed() => { break; } }
        let s = ctx.settings();
        let t = crate::metric::now();
        let keep = t - s.database.retention_days as f64 * 86400.0;
        ctx.db.purge_older_than(keep, t - s.database.rollup_retention_days as f64 * 86400.0);
        ctx.db.compact_alignment(vec![(t - s.alignment.medium_resolution_hours * 3600.0, 300.0),
                                      (t - s.alignment.full_resolution_hours * 3600.0, 15.0)], keep);
        ctx.set_health("retention", |h| { h.insert("status".into(), serde_json::json!("ok")); h.insert("last_success".into(), serde_json::json!(t)); });
        tokio::select! { _ = tokio::time::sleep(std::time::Duration::from_secs(840)) => {}, _ = stop.changed() => { break; } }
    }
}

/// Run a collector; if it panics (a bug), log it as an event and start it again after 5 s, so one
/// failing collector never takes the backend (or, in-process, the whole app) down.
fn supervised<F, Fut>(ctx: &Arc<Ctx>, name: &'static str, make: F) -> tokio::task::JoinHandle<()>
where F: Fn(Arc<Ctx>) -> Fut + Send + Sync + 'static, Fut: std::future::Future<Output = ()> + Send + 'static {
    let ctx = ctx.clone();
    tokio::spawn(async move {
        loop {
            let r = tokio::spawn(make(ctx.clone())).await;
            match r {
                Err(e) if e.is_panic() && !ctx.shutting_down() => {
                    let p = e.into_panic();
                    let msg = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                    tracing::error!(target: "backend", "collector {name} crashed: {msg} - restarting in 5 s");
                    ctx.event(name, "collector", "error", &format!("{name} collector crashed ({msg}); restarted"), None);
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
                _ => break,
            }
        }
    })
}
