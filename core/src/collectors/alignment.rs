//! Dish alignment: history sampler + live calibration feed.
//!
//! * AlignmentCollector samples get_status every alignment.sample_interval_seconds (0.5 s) and
//!   stores aim/desired/tilt/uncertainty (thinned with age by the retention job).
//! * CalibrationFeed (opt-in "calib" topic, only while the Live calibration view is open) fires a
//!   get_status every 8 ms without waiting (HTTP/2 multiplexing, <= 64 in flight). The dish
//!   refreshes its aim ~35x/s, so each reading comes back in several answers, in bursts and out
//!   of order: every DISTINCT reading becomes one sample stamped with the EARLIEST send time that
//!   returned it, released after a 0.4 s settle window. Batches go out every 50 ms.
use crate::dish::Dish;
use crate::metric::now;
use crate::state::Ctx;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;

pub const SRC: &str = "dish.get_status (unofficial)";

fn f(v: &Value, k: &str) -> Option<f64> { v.get(k).and_then(Value::as_f64) }

/// (ts, az, el, desired az, desired el, tilt, uncertainty) or None when the dish has no aim yet.
pub fn row_from(a: &Value, ts: f64) -> Option<[Option<f64>; 7]> {
    let (az, el) = (f(a, "boresight_azimuth_deg")?, f(a, "boresight_elevation_deg")?);
    if az == 0.0 && el == 0.0 { return None; }
    Some([Some(ts), Some(az), Some(el), f(a, "desired_boresight_azimuth_deg"), f(a, "desired_boresight_elevation_deg"),
          f(a, "tilt_angle_deg"), f(a, "attitude_uncertainty_deg")])
}

async fn connect(ctx: &Ctx, cur: &mut Option<Dish>) -> anyhow::Result<Dish> {
    let (target, t) = { let d = &ctx.settings.read().unwrap().dish; (format!("{}:{}", d.host, d.port), d.timeout_seconds) };
    if let Some(d) = cur { if d.target == target { return Ok(d.clone()); } }
    let d = Dish::connect(&target, Duration::from_secs_f64(t)).await?;
    *cur = Some(d.clone());
    Ok(d)
}

pub async fn run_sampler(ctx: Arc<Ctx>) {
    ctx.register("alignment");
    let mut dish = None;
    let mut buf: Vec<[Option<f64>; 7]> = vec![];
    let (mut last_flush, mut last_pub) = (now(), 0.0);
    let mut first_fail = true;
    let mut stop = ctx.shutdown_rx.clone();
    loop {
        if ctx.shutting_down() { break; }
        let s = ctx.settings();
        let enabled = s.alignment.enabled && s.dish.extended_status;
        let mut delay = ctx.slow(s.alignment.sample_interval_seconds, 60.0);
        if !enabled {
            ctx.set_health("alignment", |h| { h.insert("status".into(), json!("disabled")); h.insert("enabled".into(), json!(false)); });
            delay = 5.0;
        } else {
            ctx.set_health("alignment", |h| { h.insert("last_attempt".into(), json!(now())); h.insert("enabled".into(), json!(true)); });
            let ts = now();
            let r = async {
                let d = connect(&ctx, &mut dish).await?;
                d.call("get_status", Duration::from_secs(5)).await
            }.await;
            match r {
                Ok((_, st)) => {
                    first_fail = true;
                    ctx.set_health("alignment", |h| { h.insert("status".into(), json!("ok")); h.insert("last_success".into(), json!(now()));
                                                     h.insert("last_error".into(), Value::Null); h.insert("consecutive_failures".into(), json!(0)); });
                    let a = st.get("alignment_stats").cloned().unwrap_or(json!({}));
                    if let Some(row) = row_from(&a, ts) {
                        buf.push(row);
                        if ts - last_flush >= 5.0 || buf.len() >= 50 {
                            ctx.db.add_alignment(std::mem::take(&mut buf), s.alignment.sample_interval_seconds);
                            last_flush = ts;
                        }
                        if ts - last_pub >= 1.0 {
                            last_pub = ts;
                            let mut o = serde_json::Map::new();
                            for (k, v) in ["ts", "azimuth", "elevation", "desired_azimuth", "desired_elevation", "tilt", "uncertainty"].iter().zip(row) {
                                o.insert((*k).into(), json!(v));
                            }
                            o.insert("source".into(), json!(SRC));
                            o.insert("quality".into(), json!("observed"));
                            o.insert("state".into(), a.get("attitude_estimation_state").cloned().unwrap_or(Value::Null));
                            let v = Value::Object(o);
                            ctx.state.lock().unwrap().insert("alignment".into(), v.clone());
                            ctx.hub.publish("alignment", v, true);
                        }
                    }
                }
                Err(e) => {
                    dish = None;
                    let msg: String = format!("{e:#}").chars().take(300).collect();
                    ctx.set_health("alignment", |h| {
                        let n = h.get("consecutive_failures").and_then(Value::as_i64).unwrap_or(0) + 1;
                        h.insert("status".into(), json!("failing")); h.insert("last_error".into(), json!(msg.clone())); h.insert("consecutive_failures".into(), json!(n));
                    });
                    if first_fail { first_fail = false; tracing::warn!(target: "alignment", "collector failing: {msg}"); }
                    delay = 10.0;
                }
            }
        }
        tokio::select! { _ = tokio::time::sleep(Duration::from_secs_f64(delay)) => {}, _ = ctx.wake.notified() => {}, _ = stop.changed() => {} }
    }
    if !buf.is_empty() { ctx.db.add_alignment(buf, ctx.settings().alignment.sample_interval_seconds); }
}

// ---------------------------------------------------------------- live calibration
const POLL_S: f64 = 0.008;
const MAX_IN_FLIGHT: usize = 64;
const SETTLE_S: f64 = 0.4;
pub const PLOT_DELAY_S: f64 = SETTLE_S + 0.15;
const BATCH_S: f64 = 0.05;

#[derive(Default)]
struct Pool {
    pending: HashMap<(u64, u64), (f64, f64, Option<f64>, Option<f64>)>, // reading -> earliest send, first seen, desired az/el
    released: HashMap<(u64, u64), f64>,
    lat: VecDeque<f64>,
    sent: u64, ok: u64, err: u64, fresh: u64,
}

pub async fn run_calibration(ctx: Arc<Ctx>) {
    ctx.register("calibration");
    let mut stop = ctx.shutdown_rx.clone();
    loop {
        if ctx.shutting_down() { break; }
        if !ctx.hub.wanted("calib") {
            ctx.set_health("calibration", |h| { h.insert("status".into(), json!("idle")); });
            tokio::select! { _ = ctx.hub.optional_changed.notified() => {}, _ = stop.changed() => {}, _ = tokio::time::sleep(Duration::from_secs(5)) => {} }
            continue;
        }
        let mut cur = None;
        let dish = match connect(&ctx, &mut cur).await {
            Ok(d) => d,
            Err(e) => { tracing::warn!(target: "calibration", "{e:#}"); tokio::time::sleep(Duration::from_millis(500)).await; continue; }
        };
        let pool = Arc::new(Mutex::new(Pool::default()));
        let sem = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
        let (p2, d2) = (pool.clone(), dish.clone());
        let fire = tokio::spawn(async move {
            let t0 = tokio::time::Instant::now();
            let mut n = 0u32;
            loop {
                n += 1;
                if let Ok(permit) = sem.clone().try_acquire_owned() {
                    let (d, p) = (d2.clone(), p2.clone());
                    let (sent, i0) = (now(), std::time::Instant::now());
                    p.lock().unwrap().sent += 1;
                    tokio::spawn(async move {
                        let r = d.call("get_status", Duration::from_secs(2)).await;
                        drop(permit);
                        let mut g = p.lock().unwrap();
                        let a = match r { Ok((_, st)) => st.get("alignment_stats").cloned(), Err(_) => None };
                        let Some(a) = a else { g.err += 1; return; };
                        g.ok += 1;
                        g.lat.push_back(i0.elapsed().as_secs_f64());
                        if g.lat.len() > 200 { g.lat.pop_front(); }
                        let (Some(az), Some(el)) = (f(&a, "boresight_azimuth_deg"), f(&a, "boresight_elevation_deg")) else { return };
                        let key = (az.to_bits(), el.to_bits());
                        if let Some(e) = g.pending.get_mut(&key) { e.0 = e.0.min(sent); }
                        else if !g.released.contains_key(&key) {
                            g.pending.insert(key, (sent, now(), f(&a, "desired_boresight_azimuth_deg"), f(&a, "desired_boresight_elevation_deg")));
                            g.fresh += 1;
                        }
                    });
                }
                let next = t0 + Duration::from_secs_f64(POLL_S * n as f64);
                let ni = tokio::time::Instant::now();
                if next > ni { tokio::time::sleep_until(next).await; }
                else if ni - next > Duration::from_millis(250) { n = ((ni - t0).as_secs_f64() / POLL_S) as u32; }
            }
        });
        let started = now();
        while ctx.hub.wanted("calib") && !ctx.shutting_down() {
            tokio::time::sleep(Duration::from_secs_f64(BATCH_S)).await;
            let t = now();
            let (samples, stats) = {
                let mut g = pool.lock().unwrap();
                let mut out = vec![];
                let ready: Vec<_> = g.pending.iter().filter(|(_, v)| t - v.1 >= SETTLE_S).map(|(k, v)| (*k, *v)).collect();
                for (k, (ts, _, da, de)) in ready {
                    g.pending.remove(&k);
                    g.released.insert(k, t);
                    let r4 = |x: f64| (x * 10000.0).round() / 10000.0;
                    out.push(json!([r4(ts), r4(f64::from_bits(k.0)), r4(f64::from_bits(k.1)), da.map(r4), de.map(r4)]));
                }
                g.released.retain(|_, v| t - *v <= 3.0);
                out.sort_by(|a, b| a[0].as_f64().partial_cmp(&b[0].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
                let mut lat: Vec<f64> = g.lat.iter().copied().collect();
                lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let el = t - started;
                (out, json!({"sent": g.sent, "ok": g.ok, "err": g.err, "fresh": g.fresh,
                             "lag_ms": lat.get(lat.len() / 2).map(|x| (x * 10000.0).round() / 10.0),
                             "plot_delay_s": PLOT_DELAY_S,
                             "fresh_per_s": if el > 1.0 { json!((g.fresh as f64 / el * 10.0).round() / 10.0) } else { Value::Null },
                             "sent_per_s": if el > 1.0 { json!((g.sent as f64 / el * 10.0).round() / 10.0) } else { Value::Null }}))
            };
            ctx.set_health("calibration", |h| { h.insert("status".into(), json!("ok")); h.insert("last_success".into(), json!(t)); });
            let band = ctx.settings.read().unwrap().alignment.optimal_band_deg;
            ctx.hub.publish("calib", json!({"quality": "observed", "source": SRC, "samples": samples,
                                            "fields": ["ts", "azimuth", "elevation", "desired_azimuth", "desired_elevation"],
                                            "stats": stats, "optimal_band_deg": band}), false);
        }
        fire.abort();
    }
}
