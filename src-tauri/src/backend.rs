//! Runs the backend.
//!
//! Default: the Rust backend (`starlink-core`) IN-PROCESS, on its own Tokio runtime thread. It
//! serves the same loopback REST/WebSocket API as before (127.0.0.1, OS-assigned port, random
//! per-launch token), so the UI is unchanged; there is no sidecar process to bundle or orphan.
//!
//! `STARLINK_BACKEND_CMD` (or `STARLINK_BACKEND=python` in debug builds: the repository's
//! Python backend) starts an external backend process instead, supervised as below:
//!
//! * Generates a random per-launch token and passes it in the environment (never argv).
//! * The backend binds 127.0.0.1 on an OS-assigned port and prints
//!   `STARLINK_BACKEND_READY {"port": N, ...}`; we parse that line to learn the port.
//! * Restarts the backend with exponential backoff if it dies unexpectedly.
//! * On explicit exit: SIGTERM (graceful: flushes pending DB writes), then kill after 8 s.

use serde::Serialize;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Serialize, Default)]
pub struct BackendInfo {
    pub port: u16,
    pub token: String,
    pub restarts: u32,
}

#[derive(Default)]
struct Inner {
    child: Option<Child>,
    inproc: Option<(tokio::sync::watch::Sender<bool>, thread::JoinHandle<()>)>,
    info: Option<BackendInfo>,
    restarts: u32,
    shutting_down: bool,
    last_error: Option<String>,
    last_port: Option<u16>,
}

#[derive(Clone)]
pub struct Backend {
    inner: Arc<(Mutex<Inner>, Condvar)>,
    token: String,
    resource_dir: Option<PathBuf>,
}

fn random_token() -> String {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).expect("OS random generator unavailable");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// How to start the backend.
/// * `STARLINK_BACKEND_CMD` overrides everything (whitespace-separated command line).
/// * Debug builds: the repository's backend virtualenv (`backend/.venv`), `python -m app.run`.
/// * Packaged builds (M6): the PyInstaller onedir sidecar bundled as a resource
///   (`<resource dir>/binaries/starlink-backend/starlink-backend[.exe]`), else next to the exe,
///   else (a release build run from the repo) the virtualenv again.
fn backend_command(resource_dir: Option<PathBuf>) -> Command {
    if let Ok(cmdline) = std::env::var("STARLINK_BACKEND_CMD") {
        let mut parts = cmdline.split_whitespace();
        let mut c = Command::new(parts.next().unwrap_or("starlink-backend"));
        c.args(parts);
        return c;
    }
    let repo_backend = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../backend");
    // conda/micromamba env: .venv/python.exe (Windows) or .venv/bin/python; a stdlib venv on
    // Windows: .venv/Scripts/python.exe
    let py = if cfg!(windows) {
        [".venv/python.exe", ".venv/Scripts/python.exe"].iter().map(|p| repo_backend.join(p))
            .find(|p| p.exists()).unwrap_or_else(|| repo_backend.join(".venv/python.exe"))
    } else {
        repo_backend.join(".venv/bin/python")
    };
    let venv = |py: PathBuf| {
        let mut c = Command::new(py);
        c.args(["-m", "app.run"]).current_dir(&repo_backend);
        c
    };
    if cfg!(debug_assertions) && py.exists() {
        return venv(py);
    }
    let name = if cfg!(windows) { "starlink-backend.exe" } else { "starlink-backend" };
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf()));
    let candidates = [
        resource_dir.map(|d| d.join("binaries").join("starlink-backend").join(name)),
        exe_dir.clone().map(|d| d.join("starlink-backend").join(name)),
        exe_dir.map(|d| d.join(name)),
    ];
    for c in candidates.into_iter().flatten() {
        if c.exists() {
            let mut cmd = Command::new(&c);
            if let Some(dir) = c.parent() {
                cmd.current_dir(dir);
            }
            return cmd;
        }
    }
    if py.exists() {
        return venv(py);
    }
    Command::new(name)
}

impl Backend {
    pub fn start(resource_dir: Option<PathBuf>) -> Backend {
        let b = Backend { inner: Arc::new((Mutex::new(Inner::default()), Condvar::new())), token: random_token(),
                          resource_dir };
        let external = std::env::var_os("STARLINK_BACKEND_CMD").is_some()
            || (cfg!(debug_assertions) && std::env::var("STARLINK_BACKEND").as_deref() == Ok("python"));
        if external {
            let sup = b.clone();
            thread::Builder::new().name("backend-supervisor".into()).spawn(move || sup.supervise()).unwrap();
        } else {
            b.start_inproc();
        }
        b
    }

    /// The Rust backend inside this process.
    fn start_inproc(&self) {
        // Never block the caller (the app's setup on the main thread: a blocked main thread is a
        // black window, and iOS kills apps that do not finish launching quickly). The UI waits
        // for the backend through `backend_info` instead.
        let me = self.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let h = thread::Builder::new().name("backend".into()).spawn(move || {
            crate::applog!("[backend] starting in-process");
            let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(4).thread_name("backend-rt").enable_all().build() {
                Ok(rt) => rt,
                Err(e) => { let _ = ready_tx.send(Err(format!("tokio runtime: {e}"))); return; }
            };
            rt.block_on(async move {
                starlink_core::runtime::init_logging();
                crate::applog!("[backend] runtime up, data dir {}", starlink_core::config::data_dir().display());
                match starlink_core::runtime::start(me.token.clone(), 0).await {
                    Ok(running) => {
                        let _ = ready_tx.send(Ok((running.port, running.ctx.shutdown_tx.clone())));
                        running.wait().await; // until shutdown; flushes the database
                    }
                    Err(e) => { let _ = ready_tx.send(Err(format!("{e:#}"))); }
                }
            });
        }).expect("backend thread");
        let me = self.clone();
        thread::Builder::new().name("backend-ready".into()).spawn(move || {
            let r = ready_rx.recv_timeout(Duration::from_secs(60));
            let (m, cv) = &*me.inner;
            let mut g = m.lock().unwrap();
            match r {
                Ok(Ok((port, stop))) => {
                    g.info = Some(BackendInfo { port, token: me.token.clone(), restarts: 0 });
                    g.inproc = Some((stop, h));
                    crate::applog!("[backend] ready on 127.0.0.1:{port} (in-process, starlink-core {})", starlink_core::config::VERSION);
                }
                Ok(Err(e)) => {
                    crate::applog!("[backend] cannot start: {e}");
                    g.last_error = Some(format!("cannot start backend: {e}"));
                }
                Err(_) => {
                    crate::applog!("[backend] not ready after 60 s");
                    g.last_error = Some("backend did not start within 60 s".into());
                }
            }
            cv.notify_all();
        }).expect("backend-ready thread");
    }

    fn supervise(&self) {
        let mut backoff = Duration::from_secs(1);
        loop {
            if self.inner.0.lock().unwrap().shutting_down {
                return;
            }
            let started = Instant::now();
            match self.spawn_once() {
                Ok(mut child_wait) => {
                    let status = child_wait();
                    let mut g = self.inner.0.lock().unwrap();
                    g.info = None;
                    if g.shutting_down {
                        return;
                    }
                    g.restarts += 1;
                    g.last_error = Some(format!("backend exited: {status}"));
                    crate::applog!("[backend] exited unexpectedly ({status}); restarting");
                }
                Err(e) => {
                    let mut g = self.inner.0.lock().unwrap();
                    g.last_error = Some(format!("cannot start backend: {e}"));
                    crate::applog!("[backend] cannot start: {e}");
                }
            }
            if started.elapsed() > Duration::from_secs(60) {
                backoff = Duration::from_secs(1);
            }
            thread::sleep(backoff);
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    }

    /// Backend stderr: a log file next to backend.log. Inheriting the shell's stderr breaks on
/// Windows when the app is started from a shortcut/Explorer: a GUI process has no console, so
/// the backend would get an invalid handle (Python then has sys.stderr = None).
fn stderr_target() -> Stdio {
    if let Some(dir) = crate::applog::data_dir().map(|d| d.join("logs")) {
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(f) = std::fs::OpenOptions::new().create(true).write(true).truncate(true)
            .open(dir.join("backend-stderr.log")) {
            return Stdio::from(f);
        }
    }
    Stdio::null()
}

/// Start one backend process; returns a closure that blocks until it exits.
    fn spawn_once(&self) -> std::io::Result<Box<dyn FnMut() -> String>> {
        let mut cmd = backend_command(self.resource_dir.clone());
        crate::applog!("[backend] starting: {:?} (cwd {:?})", cmd.get_program(), cmd.get_current_dir());
        cmd.env("STARLINK_MONITOR_TOKEN", &self.token)
            .env("STARLINK_MONITOR_PARENT_PID", std::process::id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Self::stderr_target());
        // If this shell dies without a clean exit (crash, SIGKILL, dev-server restart), the kernel
        // terminates the backend too, so no orphaned collectors keep running.
        #[cfg(target_os = "linux")]
        unsafe {
            use std::os::unix::process::CommandExt;
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn()?;
        let stdout = child.stdout.take().expect("piped stdout");
        let pid = child.id();
        self.inner.0.lock().unwrap().child = Some(child);

        let me = self.clone();
        thread::Builder::new().name("backend-stdout".into()).spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(json) = line.strip_prefix("STARLINK_BACKEND_READY ") {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(json) {
                        if let Some(port) = v.get("port").and_then(|p| p.as_u64()) {
                            let (m, cv) = &*me.inner;
                            let mut g = m.lock().unwrap();
                            g.info = Some(BackendInfo { port: port as u16, token: me.token.clone(), restarts: g.restarts });
                            g.last_error = None;
                            cv.notify_all();
                            crate::applog!("[backend] ready on 127.0.0.1:{port} (pid {pid})");
                        }
                    }
                } else {
                    crate::applog!("[backend:stdout] {line}");
                }
            }
        })?;

        let me = self.clone();
        Ok(Box::new(move || loop {
            {
                let mut g = me.inner.0.lock().unwrap();
                match g.child.as_mut().map(|c| c.try_wait()) {
                    Some(Ok(Some(status))) => {
                        g.child = None;
                        return status.to_string();
                    }
                    Some(Ok(None)) => {}
                    Some(Err(e)) => return e.to_string(),
                    None => return "stopped".into(),
                }
            }
            thread::sleep(Duration::from_millis(250));
        }))
    }

    /// Block until the backend is ready (or the timeout passes).
    pub fn wait_ready(&self, timeout: Duration) -> Result<BackendInfo, String> {
        let (m, cv) = &*self.inner;
        let deadline = Instant::now() + timeout;
        let mut g = m.lock().unwrap();
        loop {
            if let Some(info) = &g.info {
                return Ok(info.clone());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(g.last_error.clone().unwrap_or_else(|| "backend not ready yet".into()));
            }
            g = cv.wait_timeout(g, deadline - now).unwrap().0;
        }
    }

    fn last_port(&self) -> Option<u16> {
        self.inner.0.lock().unwrap().last_port
    }

    /// GET a JSON endpoint of the running backend (plain HTTP/1.1 over loopback, token auth).
    /// None while the backend is not ready or on any error.
    pub fn get_json(&self, path: &str) -> Option<serde_json::Value> {
        use std::io::{Read, Write};
        let port = self.inner.0.lock().unwrap().info.as_ref()?.port;
        let mut s = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)).ok()?;
        s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n", self.token).ok()?;
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        let (head, body) = text.split_once("\r\n\r\n")?;
        if !head.starts_with("HTTP/1.1 200") {
            return None;
        }
        serde_json::from_str(body).ok()
    }

    /// POST /api/shutdown with the per-launch token (plain HTTP/1.1 over loopback).
    fn request_shutdown(&self, port: u16) -> std::io::Result<()> {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2))?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        write!(s, "POST /api/shutdown HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", self.token)?;
        let mut buf = [0u8; 64];
        let _ = s.read(&mut buf);
        Ok(())
    }

    /// Graceful shutdown: API request (+ SIGTERM on Unix), wait up to 8 s, then kill.
    pub fn shutdown(&self) {
        let inproc = self.inner.0.lock().unwrap().inproc.take();
        if let Some((stop, h)) = inproc {
            {
                let mut g = self.inner.0.lock().unwrap();
                g.shutting_down = true;
                g.info = None;
            }
            let _ = stop.send(true);
            let deadline = Instant::now() + Duration::from_secs(8);
            while !h.is_finished() && Instant::now() < deadline { thread::sleep(Duration::from_millis(50)); }
            crate::applog!("[backend] {}", if h.is_finished() { "stopped cleanly" } else { "did not stop within 8 s; exiting anyway" });
            return;
        }
        let child = {
            let mut g = self.inner.0.lock().unwrap();
            g.shutting_down = true;
            g.last_port = g.info.as_ref().map(|i| i.port).or(g.last_port);
            g.info = None;
            g.child.take()
        };
        let port = self.inner.0.lock().unwrap().info.as_ref().map(|i| i.port);
        let Some(mut child) = child else { return };
        // Ask for a graceful stop over the loopback API first (works on every OS; Windows has
        // no SIGTERM), then SIGTERM on Unix as a fallback; kill only after the deadline.
        if let Some(port) = port.or(self.last_port()) {
            let _ = self.request_shutdown(port);
        }
        #[cfg(unix)]
        unsafe {
            libc::kill(child.id() as i32, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                crate::applog!("[backend] stopped cleanly");
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        crate::applog!("[backend] did not stop in time; killing");
        let _ = child.kill();
        let _ = child.wait();
    }
}
