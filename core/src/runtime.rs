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
    let db = Db::open(data_dir().join("starlink-monitor.db"))?;
    let ctx = Arc::new(Ctx::new(settings, db, token));
    ctx.event("backend", "diagnostic", "info", "Backend started", Some(serde_json::json!({"version": VERSION, "backend": "rust"})));
    tracing::info!(target: "backend", "ready");
    let collectors = vec![tokio::spawn(DishCollector::new(ctx.clone()).run())];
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
