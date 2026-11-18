//! Standalone backend process (desktop sidecar protocol, same as `python -m app.run`):
//!   starlink-core [--dev] [--port N]
//! Token from STARLINK_MONITOR_TOKEN (else random, printed in the READY line). Prints
//! `STARLINK_BACKEND_READY {"port":..,"pid":..,"version":..}` once serving, stops on
//! POST /api/shutdown, SIGTERM/Ctrl-C, or when STARLINK_MONITOR_PARENT_PID exits.
use starlink_core::{config::VERSION, runtime};
use std::io::Write;

fn parent_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::getppid() as u32 == pid }
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        GetExitCodeProcess(h, &mut code);
        CloseHandle(h);
        code == STILL_ACTIVE as u32
    }
}

fn random_token() -> String {
    use rand::Rng;
    let b: [u8; 32] = rand::thread_rng().gen();
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let dev = args.iter().any(|a| a == "--dev");
    let port_arg = args.iter().position(|a| a == "--port").and_then(|i| args.get(i + 1)).and_then(|p| p.parse::<u16>().ok());
    runtime::init_logging();
    let env_token = std::env::var("STARLINK_MONITOR_TOKEN").ok().filter(|t| !t.is_empty());
    let (token, port) = if dev {
        (env_token.clone().unwrap_or("dev".into()), port_arg.unwrap_or(8765))
    } else {
        (env_token.clone().unwrap_or_else(random_token), port_arg.unwrap_or(0))
    };
    let running = runtime::start(token.clone(), port).await?;
    let mut info = serde_json::json!({"port": running.port, "pid": std::process::id(), "version": VERSION});
    if env_token.is_none() {
        info["token"] = token.into(); // only when we generated it ourselves
    }
    println!("STARLINK_BACKEND_READY {info}");
    let _ = std::io::stdout().flush();

    let ctx = running.ctx.clone();
    if let Some(pid) = std::env::var("STARLINK_MONITOR_PARENT_PID").ok().and_then(|p| p.parse::<u32>().ok()) {
        let c = ctx.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                if !parent_alive(pid) {
                    tracing::warn!(target: "backend", "parent process {pid} gone - shutting down");
                    let _ = c.shutdown_tx.send(true);
                    break;
                }
            }
        });
    }
    let c = ctx.clone();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
            tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        let _ = c.shutdown_tx.send(true);
    });
    running.wait().await;
    Ok(())
}
