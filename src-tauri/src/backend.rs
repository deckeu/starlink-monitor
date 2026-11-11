//! Supervises the Python backend (spec §2 "Tauri sidecar").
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
    info: Option<BackendInfo>,
    restarts: u32,
    shutting_down: bool,
    last_error: Option<String>,
}

#[derive(Clone)]
pub struct Backend {
    inner: Arc<(Mutex<Inner>, Condvar)>,
    token: String,
}

fn random_token() -> String {
    let mut buf = [0u8; 32];
    getrandom::fill(&mut buf).expect("OS random generator unavailable");
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

/// How to start the backend.
/// Development: the repository's backend virtualenv (`backend/.venv`), `python -m app.run`.
/// Packaged builds (M6): the PyInstaller sidecar next to the executable.
/// `STARLINK_BACKEND_CMD` overrides both (whitespace-separated command line).
fn backend_command() -> Command {
    if let Ok(cmdline) = std::env::var("STARLINK_BACKEND_CMD") {
        let mut parts = cmdline.split_whitespace();
        let mut c = Command::new(parts.next().unwrap_or("starlink-backend"));
        c.args(parts);
        return c;
    }
    let repo_backend = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../backend");
    let py = if cfg!(windows) {
        repo_backend.join(".venv/python.exe")
    } else {
        repo_backend.join(".venv/bin/python")
    };
    if cfg!(debug_assertions) || py.exists() {
        let mut c = Command::new(py);
        c.args(["-m", "app.run"]).current_dir(&repo_backend);
        return c;
    }
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf()));
    let name = if cfg!(windows) { "starlink-backend.exe" } else { "starlink-backend" };
    Command::new(exe_dir.map(|d| d.join(name)).unwrap_or_else(|| PathBuf::from(name)))
}

impl Backend {
    pub fn start() -> Backend {
        let b = Backend { inner: Arc::new((Mutex::new(Inner::default()), Condvar::new())), token: random_token() };
        let sup = b.clone();
        thread::Builder::new().name("backend-supervisor".into()).spawn(move || sup.supervise()).unwrap();
        b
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
                    eprintln!("[backend] exited unexpectedly ({status}); restarting");
                }
                Err(e) => {
                    let mut g = self.inner.0.lock().unwrap();
                    g.last_error = Some(format!("cannot start backend: {e}"));
                    eprintln!("[backend] cannot start: {e}");
                }
            }
            if started.elapsed() > Duration::from_secs(60) {
                backoff = Duration::from_secs(1);
            }
            thread::sleep(backoff);
            backoff = (backoff * 2).min(Duration::from_secs(30));
        }
    }

    /// Start one backend process; returns a closure that blocks until it exits.
    fn spawn_once(&self) -> std::io::Result<Box<dyn FnMut() -> String>> {
        let mut cmd = backend_command();
        cmd.env("STARLINK_MONITOR_TOKEN", &self.token)
            .env("STARLINK_MONITOR_PARENT_PID", std::process::id().to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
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
                            eprintln!("[backend] ready on 127.0.0.1:{port} (pid {pid})");
                        }
                    }
                } else {
                    println!("[backend] {line}");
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

    /// Graceful shutdown: SIGTERM, wait up to 8 s, then kill.
    pub fn shutdown(&self) {
        let child = {
            let mut g = self.inner.0.lock().unwrap();
            g.shutting_down = true;
            g.info = None;
            g.child.take()
        };
        let Some(mut child) = child else { return };
        #[cfg(unix)]
        unsafe {
            libc::kill(child.id() as i32, libc::SIGTERM);
        }
        #[cfg(windows)]
        {
            let _ = child.kill(); // no SIGTERM on Windows; a CTRL_BREAK handler is an M6 item
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                eprintln!("[backend] stopped cleanly");
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        eprintln!("[backend] did not stop in time; killing");
        let _ = child.kill();
        let _ = child.wait();
    }
}
