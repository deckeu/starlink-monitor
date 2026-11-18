//! Network probes (gateway + external ICMP latency/loss, DNS round trip), optional throughput
//! test, and Open-Meteo weather - same metrics and topics as the Python collectors.
//!
//! ICMP: unprivileged ICMP datagram sockets (Linux with ping_group_range, Android, macOS/iOS) -
//! no subprocess, so it also works inside the mobile apps. Windows (and Linux without
//! ping_group_range) fall back to the system ping tool.
use crate::metric::{now, Metric};
use crate::state::Ctx;
use anyhow::{anyhow, Result};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SRC_PING: &str = "network.icmp_ping";
const SRC_DNS: &str = "network.dns_udp";
const SRC_TP: &str = "network.throughput_cloudflare";
const SRC_WX: &str = "open-meteo";

// ---------------------------------------------------------------- ICMP
fn resolve(host: &str) -> Option<IpAddr> {
    host.parse().ok().or_else(|| (host, 0).to_socket_addrs().ok()?.find(|a| a.is_ipv4()).map(|a| a.ip()))
}

#[cfg(unix)]
fn ping_dgram(ip: IpAddr, timeout: Duration) -> std::io::Result<Option<f64>> {
    use socket2::{Domain, Protocol, Socket, Type};
    let IpAddr::V4(v4) = ip else { return Err(std::io::Error::other("ipv6")) };
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::ICMPV4))?;
    s.set_read_timeout(Some(timeout))?;
    let seq: u16 = rand::random();
    let mut pkt = vec![8u8, 0, 0, 0, 0, 0, (seq >> 8) as u8, seq as u8];
    pkt.extend_from_slice(b"starlink-monitor");
    let sum = checksum(&pkt);
    pkt[2] = (sum >> 8) as u8; pkt[3] = sum as u8;
    let t0 = Instant::now();
    s.send_to(&pkt, &SocketAddr::new(IpAddr::V4(v4), 0).into())?;
    let mut buf = [std::mem::MaybeUninit::<u8>::uninit(); 1500];
    loop {
        let rest = timeout.checked_sub(t0.elapsed()).unwrap_or_default();
        if rest.is_zero() { return Ok(None); }
        s.set_read_timeout(Some(rest))?;
        match s.recv(&mut buf) {
            Ok(n) => {
                let b: Vec<u8> = buf[..n].iter().map(|x| unsafe { x.assume_init() }).collect();
                // Linux/Android strip the IP header; macOS/iOS keep it
                let icmp = if !b.is_empty() && b[0] >> 4 == 4 { &b[((b[0] & 0x0f) as usize * 4).min(b.len())..] } else { &b[..] };
                if icmp.len() >= 8 && icmp[0] == 0 && u16::from_be_bytes([icmp[6], icmp[7]]) == seq {
                    return Ok(Some(t0.elapsed().as_secs_f64() * 1000.0));
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => return Ok(None),
            Err(e) => return Err(e),
        }
    }
}

#[cfg(unix)]
fn checksum(b: &[u8]) -> u16 {
    let mut s: u32 = b.chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]) as u32).sum();
    while s >> 16 != 0 { s = (s & 0xffff) + (s >> 16); }
    !(s as u16)
}

fn ping_tool(host: &str, timeout: Duration) -> Option<f64> {
    let ms = timeout.as_millis().max(1000);
    let mut c = std::process::Command::new("ping");
    if cfg!(windows) { c.args(["-n", "1", "-w", &ms.to_string(), host]); }
    else { c.args(["-n", "-c", "1", "-W", &((ms + 500) / 1000).max(1).to_string(), host]); }
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; c.creation_flags(0x0800_0000); }
    let o = c.stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
    if !o.status.success() { return None; }
    let out = String::from_utf8_lossy(&o.stdout).to_lowercase();
    // "time=12.3 ms" / "time<1ms" / Italian Windows "durata=12ms"
    let i = out.find("time=").or_else(|| out.find("time<")).or_else(|| out.find("durata=")).or_else(|| out.find("durata<"))?;
    let rest = &out[i..];
    let num: String = rest[rest.find(['=', '<'])? + 1..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    num.parse().ok()
}

/// One echo; RTT in ms or None (lost / unreachable).
pub async fn ping(host: String, timeout: Duration) -> Option<f64> {
    tokio::task::spawn_blocking(move || {
        #[cfg(unix)]
        if let Some(ip) = resolve(&host) {
            match ping_dgram(ip, timeout) { Ok(r) => return r, Err(_) => {} } // not permitted: use the tool
        }
        ping_tool(&host, timeout)
    }).await.ok().flatten()
}

pub fn default_gateway() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let t = std::fs::read_to_string("/proc/net/route").ok()?;
        for l in t.lines().skip(1) {
            let p: Vec<&str> = l.split_whitespace().collect();
            if p.len() > 3 && p[1] == "00000000" && u32::from_str_radix(p[3], 16).ok()? & 2 != 0 {
                let g = u32::from_str_radix(p[2], 16).ok()?;
                return Some(std::net::Ipv4Addr::from(g.to_le_bytes()).to_string());
            }
        }
        None
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let o = std::process::Command::new("route").args(["print", "0.0.0.0"]).creation_flags(0x0800_0000).output().ok()?;
        let s = String::from_utf8_lossy(&o.stdout);
        s.lines().map(|l| l.split_whitespace().collect::<Vec<_>>())
            .find(|p| p.len() >= 3 && p[0] == "0.0.0.0" && p[1] == "0.0.0.0" && p[2].parse::<std::net::Ipv4Addr>().is_ok())
            .map(|p| p[2].to_string())
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    { None }
}

/// Android/iOS hide the routing table from apps: assume the usual home-router address, .1 of
/// this device's own /24 (found with a connected UDP socket - no packet is sent). Reported with
/// a note; Settings -> network.gateway overrides it.
pub fn assumed_gateway() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.168.100.1:9200").ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(v) if v.is_private() => { let o = v.octets(); Some(format!("{}.{}.{}.1", o[0], o[1], o[2])) }
        _ => None,
    }
}

pub async fn dns_rtt(server: &str, name: &str, timeout: Duration) -> Option<f64> {
    let sock = tokio::net::UdpSocket::bind("0.0.0.0:0").await.ok()?;
    sock.connect((server, 53)).await.ok()?;
    let qid: u16 = rand::random();
    let mut pkt = vec![(qid >> 8) as u8, qid as u8, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for part in name.trim_matches('.').split('.') { pkt.push(part.len() as u8); pkt.extend_from_slice(part.as_bytes()); }
    pkt.extend_from_slice(&[0, 0, 1, 0, 1]);
    let t0 = Instant::now();
    sock.send(&pkt).await.ok()?;
    let mut buf = [0u8; 512];
    tokio::time::timeout(timeout, async {
        loop {
            let n = sock.recv(&mut buf).await.ok()?;
            if n >= 2 && u16::from_be_bytes([buf[0], buf[1]]) == qid { return Some(t0.elapsed().as_secs_f64() * 1000.0); }
        }
    }).await.ok().flatten()
}

// ---------------------------------------------------------------- generic loop (as Python Collector)
async fn run_loop<F, Fut>(ctx: Arc<Ctx>, name: &'static str, mut step: F)
where F: FnMut(Arc<Ctx>) -> Fut, Fut: std::future::Future<Output = (bool, f64, f64, f64, Option<Result<()>>)> {
    // step returns (enabled, interval_s, retry_s, timeout_s, result-when-run)
    ctx.register(name);
    let mut stop = ctx.shutdown_rx.clone();
    let mut backoff = 0.0f64;
    loop {
        if ctx.shutting_down() { break; }
        let (enabled, interval, retry, _timeout, r) = step(ctx.clone()).await;
        let delay = if !enabled {
            ctx.set_health(name, |h| { h.insert("status".into(), json!("disabled")); h.insert("enabled".into(), json!(false)); });
            5.0
        } else {
            match r.unwrap_or(Ok(())) {
                Ok(()) => {
                    ctx.set_health(name, |h| {
                        h.insert("status".into(), json!("ok")); h.insert("enabled".into(), json!(true));
                        h.insert("last_success".into(), json!(now())); h.insert("last_error".into(), Value::Null);
                        h.insert("consecutive_failures".into(), json!(0));
                    });
                    backoff = 0.0;
                    interval
                }
                Err(e) => {
                    let msg: String = format!("{e:#}").chars().take(300).collect();
                    let first = ctx.health.lock().unwrap().get(name).map_or(true, |h| h.get("status") != Some(&json!("failing")));
                    ctx.set_health(name, |h| {
                        let n = h.get("consecutive_failures").and_then(Value::as_i64).unwrap_or(0) + 1;
                        h.insert("status".into(), json!("failing")); h.insert("last_error".into(), json!(msg.clone()));
                        h.insert("consecutive_failures".into(), json!(n));
                    });
                    if first {
                        tracing::warn!(target: "collector", "{name} failing: {msg}");
                        ctx.event(name, "collector", "warning", &format!("{name} collector failing: {msg}"), None);
                        ctx.publish_health();
                    }
                    backoff = if backoff > 0.0 { (backoff * 2.0).min(retry.max(300.0)) } else { retry.min(interval).max(5.0) };
                    backoff
                }
            }
        };
        tokio::select! { _ = tokio::time::sleep(Duration::from_secs_f64(delay)) => {}, _ = ctx.wake.notified() => {}, _ = stop.changed() => {} }
    }
}

// ---------------------------------------------------------------- network
pub async fn run_network(ctx: Arc<Ctx>) {
    let hist = Arc::new(std::sync::Mutex::new((VecDeque::<bool>::new(), VecDeque::<bool>::new())));
    run_loop(ctx, "network", move |ctx| {
        let hist = hist.clone();
        async move {
            let cfg = ctx.settings().network;
            if !cfg.enabled { return (false, 0.0, 0.0, 0.0, None); }
            ctx.set_health("network", |h| { h.insert("last_attempt".into(), json!(now())); });
            let ts = now();
            let (gw, assumed) = if !cfg.gateway.is_empty() { (Some(cfg.gateway.clone()), false) } else {
                match default_gateway() { Some(g) => (Some(g), false), None => (assumed_gateway(), true) }
            };
            let t = Duration::from_millis(1500);
            let (gw_rtt, ext_rtt, dns) = tokio::join!(
                async { match &gw { Some(g) => ping(g.clone(), t).await, None => None } },
                ping(cfg.external_host.clone(), t),
                dns_rtt(&cfg.dns_server, &cfg.dns_query, Duration::from_secs(2)));
            let n = cfg.loss_window.max(1) as usize;
            let loss = |h: &mut VecDeque<bool>, ok: bool| {
                h.push_back(ok); while h.len() > n { h.pop_front(); }
                let r = 100.0 * (1.0 - h.iter().filter(|x| **x).count() as f64 / h.len() as f64);
                (r * 100.0).round() / 100.0
            };
            let m = |name: &str, v: Value, u: Option<&str>, src: &str| Metric::new(name, v, u, src, "observed", ts);
            let mut out = vec![];
            {
                let mut h = hist.lock().unwrap();
                if let Some(g) = &gw {
                    out.push(m("gateway.reachable", json!(gw_rtt.is_some()), None, SRC_PING));
                    out.push(match gw_rtt { Some(r) => m("gateway.latency", json!(r), Some("ms"), SRC_PING),
                                            None => Metric::unavailable("gateway.latency", SRC_PING, Some("ms"), "no reply") });
                    let mut a = m("gateway.address", json!(g), None, SRC_PING);
                    if assumed { a.note = Some("assumed: .1 of this device's subnet (set network.gateway in Settings)".into()); }
                    out.push(a);
                    out.push(m("gateway.packet_loss", json!(loss(&mut h.0, gw_rtt.is_some())), Some("%"), SRC_PING));
                } else {
                    out.push(Metric::unavailable("gateway.reachable", SRC_PING, None, "no default gateway found"));
                }
                out.push(m("external.reachable", json!(ext_rtt.is_some()), None, SRC_PING));
                out.push(match ext_rtt { Some(r) => m("external.latency", json!(r), Some("ms"), SRC_PING),
                                         None => Metric::unavailable("external.latency", SRC_PING, Some("ms"), "no reply") });
                out.push(m("external.host", json!(cfg.external_host), None, SRC_PING));
                out.push(m("external.packet_loss", json!(loss(&mut h.1, ext_rtt.is_some())), Some("%"), SRC_PING));
            }
            out.push(match dns { Some(r) => m("dns.latency", json!((r * 100.0).round() / 100.0), Some("ms"), SRC_DNS),
                                 None => Metric::unavailable("dns.latency", SRC_DNS, Some("ms"), "no reply") });
            let tp = ctx.state.lock().unwrap().get("throughput").cloned();
            let reason = if !cfg.throughput_enabled { "throughput tests disabled in Settings" } else { "no throughput test completed yet" };
            for k in ["throughput.download", "throughput.upload"] {
                if tp.as_ref().and_then(|t| t.get(k)).is_none() { out.push(Metric::unavailable(k, SRC_TP, Some("Mbps"), reason)); }
            }
            let mut map = Map::new();
            for x in &out { map.insert(x.metric.clone(), serde_json::to_value(x).unwrap_or(Value::Null)); }
            if let Some(Value::Object(t)) = tp { map.extend(t); }
            let snap = json!({"ts": ts, "metrics": map});
            ctx.state.lock().unwrap().insert("network".into(), snap.clone());
            ctx.hub.publish("network", snap, true);
            ctx.db.add_metrics("network", out.into_iter().filter(|x| x.quality != "unavailable" && !x.value.is_string()).collect());
            (true, ctx.slow(cfg.poll_interval_seconds, 120.0), cfg.poll_interval_seconds, 30.0, Some(Ok(())))
        }
    }).await
}

// ---------------------------------------------------------------- throughput (opt-in)
async fn throughput_once(down_mb: f64, up_mb: f64) -> Result<(f64, Option<f64>)> {
    let c = reqwest::Client::builder().timeout(Duration::from_secs(60)).user_agent("starlink-monitor/0.1").build()?;
    let n = (down_mb * 1e6) as u64;
    let mut r = c.get(format!("https://speed.cloudflare.com/__down?bytes={n}")).send().await?.error_for_status()?;
    let (mut got, mut t0) = (0u64, None);
    while let Some(ch) = r.chunk().await? { t0.get_or_insert_with(Instant::now); got += ch.len() as u64; }
    let dt = t0.map_or(0.0, |t| t.elapsed().as_secs_f64());
    if (got as f64) < n as f64 * 0.9 || dt <= 0.0 { return Err(anyhow!("short download ({got} of {n} bytes)")); }
    let down = got as f64 * 8.0 / dt / 1e6;
    let up = if up_mb > 0.0 {
        let body: Vec<u8> = (0..(up_mb * 1e6) as usize).map(|_| rand::random::<u8>()).collect();
        let len = body.len();
        let t = Instant::now();
        c.post("https://speed.cloudflare.com/__up").header("Content-Type", "application/octet-stream").body(body)
            .send().await?.error_for_status()?;
        Some(len as f64 * 8.0 / t.elapsed().as_secs_f64() / 1e6)
    } else { None };
    Ok((down, up))
}

pub async fn run_throughput(ctx: Arc<Ctx>) {
    // first test one interval after start (never a surprise data burst at launch)
    let mut first = true;
    run_loop(ctx, "throughput", move |ctx| {
        let skip = std::mem::replace(&mut first, false);
        async move {
            let cfg = ctx.settings().network;
            let interval = cfg.throughput_interval_hours * 3600.0;
            if !(cfg.enabled && cfg.throughput_enabled) { return (false, 0.0, 0.0, 0.0, None); }
            if skip { return (true, interval.min(600.0), 1800.0, 180.0, None); }
            let ts = now();
            let r = tokio::time::timeout(Duration::from_secs(180), throughput_once(cfg.throughput_download_mb, cfg.throughput_upload_mb)).await
                .unwrap_or_else(|_| Err(anyhow!("TimeoutError")));
            let r = r.map(|(down, up)| {
                let r1 = |x: f64| (x * 10.0).round() / 10.0;
                let mut out = vec![Metric::new("throughput.download", json!(r1(down)), Some("Mbps"), SRC_TP, "observed", ts)];
                if let Some(u) = up { out.push(Metric::new("throughput.upload", json!(r1(u)), Some("Mbps"), SRC_TP, "observed", ts)); }
                let mut map = Map::new();
                for x in &out { map.insert(x.metric.clone(), serde_json::to_value(x).unwrap_or(Value::Null)); }
                ctx.state.lock().unwrap().insert("throughput".into(), Value::Object(map));
                ctx.db.add_metrics("network", out);
                ctx.event("throughput", "diagnostic", "info", &format!("Throughput test: {down:.1} Mbps down{}",
                          up.map(|u| format!(", {u:.1} Mbps up")).unwrap_or_default()), None);
            });
            (true, interval, 1800.0, 180.0, Some(r))
        }
    }).await
}

// ---------------------------------------------------------------- weather
const WX_FIELDS: [(&str, &str, &str); 9] = [
    ("precipitation", "precipitation", "mm"), ("rain", "rain", "mm"), ("snowfall", "snowfall", "cm"),
    ("cloud_cover", "cloud_cover", "%"), ("temperature_2m", "temperature", "°C"),
    ("relative_humidity_2m", "relative_humidity", "%"), ("wind_speed_10m", "wind_speed", "km/h"),
    ("wind_gusts_10m", "wind_gusts", "km/h"), ("weather_code", "weather_code", "wmo")];

async fn weather_once(ctx: &Ctx) -> Result<()> {
    let ts = now();
    let Some(loc) = ctx.observer() else {
        let snap = json!({"ts": ts, "location": null, "metrics": {
            "weather": Metric::unavailable("weather", SRC_WX, None, "observer location not configured")}});
        ctx.state.lock().unwrap().insert("weather".into(), snap.clone());
        ctx.hub.publish("weather", snap, true);
        return Ok(());
    };
    let (lat, lon) = (loc["latitude"].as_f64().unwrap_or(0.0), loc["longitude"].as_f64().unwrap_or(0.0));
    let fields: Vec<&str> = WX_FIELDS.iter().map(|f| f.0).collect();
    let c = reqwest::Client::builder().timeout(Duration::from_secs(20)).build()?;
    let data: Value = c.get("https://api.open-meteo.com/v1/forecast")
        .query(&[("latitude", lat.to_string()), ("longitude", lon.to_string()), ("current", fields.join(",")), ("timezone", "UTC".into())])
        .send().await?.error_for_status()?.json().await?;
    let cur = data.get("current").cloned().unwrap_or(json!({}));
    let obs_ts = cur.get("time").and_then(Value::as_str)
        .and_then(|t| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M").ok())
        .map(|d| d.and_utc().timestamp() as f64).unwrap_or(ts);
    let mut out = vec![];
    for (var, name, unit) in WX_FIELDS {
        out.push(match cur.get(var).filter(|v| !v.is_null()) {
            Some(v) => { let mut m = Metric::new(name, v.clone(), Some(unit), SRC_WX, "calculated", obs_ts); m.note = Some("model nowcast".into()); m }
            None => Metric::unavailable(name, SRC_WX, Some(unit), "not returned"),
        });
    }
    let mut map = Map::new();
    for x in &out { map.insert(x.metric.clone(), serde_json::to_value(x).unwrap_or(Value::Null)); }
    let snap = json!({"ts": obs_ts, "location": loc, "metrics": map});
    ctx.state.lock().unwrap().insert("weather".into(), snap.clone());
    ctx.hub.publish("weather", snap, true);
    ctx.db.add_weather(out.into_iter().filter(|x| x.quality != "unavailable").collect(), lat, lon);
    Ok(())
}

pub async fn run_weather(ctx: Arc<Ctx>) {
    run_loop(ctx, "weather", |ctx| async move {
        let cfg = ctx.settings().weather;
        if !cfg.enabled { return (false, 0.0, 0.0, 0.0, None); }
        ctx.set_health("weather", |h| { h.insert("last_attempt".into(), json!(now())); });
        // no location yet (dish GPS pending): retry soon instead of in 15 min
        let interval = if ctx.observer().is_none() { 30.0 } else { cfg.refresh_interval_minutes * 60.0 };
        let r = tokio::time::timeout(Duration::from_secs(30), weather_once(&ctx)).await.unwrap_or_else(|_| Err(anyhow!("TimeoutError")));
        (true, interval, 120.0, 30.0, Some(r))
    }).await
}
