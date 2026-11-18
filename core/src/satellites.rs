//! Satellites: CelesTrak OMM download/cache, SGP4 propagation of the whole constellation,
//! observer geometry (az/el/range, sub-satellite points, passes) and the three collectors
//! (elements, positions, opt-in sky feed). Same results and payloads as the Python backend,
//! which used Skyfield + python-sgp4: here the sgp4 crate is set up identically (WGS72
//! constants, "improved" opsmode i.e. IAU sidereal time) and TEME -> ITRS is the same rotation
//! by GMST 1982 (polar motion neglected, as Skyfield's default).
//!
//! Visibility is purely geometric: it never means a satellite serves the dish.
use crate::config::data_dir;
use crate::metric::now;
use crate::state::Ctx;
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::f64::consts::{PI, TAU};
use std::sync::{Arc, RwLock};
use std::time::Duration;

pub const DISCLAIMER: &str = "Geometric visibility from CelesTrak orbital elements; not the serving satellite and not proof of beam availability.";
const REQUIRED: [&str; 10] = ["OBJECT_NAME", "NORAD_CAT_ID", "EPOCH", "MEAN_MOTION", "ECCENTRICITY", "INCLINATION",
                              "RA_OF_ASC_NODE", "ARG_OF_PERICENTER", "MEAN_ANOMALY", "BSTAR"];
const MAX_EPOCH_AGE_DAYS: f64 = 30.0;
const WGS84_A: f64 = 6378.137;
const WGS84_F: f64 = 1.0 / 298.257223563;
const WGS84_E2: f64 = WGS84_F * (2.0 - WGS84_F);

// ---------------------------------------------------------------- time / frames
fn parse_epoch(s: &str) -> Option<f64> {
    let s = s.trim().trim_end_matches('Z');
    chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").ok()
        .or_else(|| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").ok())
        .map(|d| d.and_utc().timestamp_micros() as f64 / 1e6)
}

/// Greenwich mean sidereal angle (IAU 1982), radians - skyfield.sgp4lib.theta_GMST1982.
pub fn gmst1982(unix: f64) -> f64 {
    let jd = unix / 86400.0 + 2440587.5;
    let (whole, frac) = (jd.floor(), jd - jd.floor());
    let t = (whole - 2451545.0 + frac) / 36525.0;
    let g = 67310.54841 + (8640184.812866 + (0.093104 + (-6.2e-6) * t) * t) * t;
    ((whole % 1.0 + frac + (g / 86400.0) % 1.0) % 1.0).rem_euclid(1.0) * TAU
}

fn teme_to_itrs(r: [f64; 3], theta: f64) -> [f64; 3] {
    let (s, c) = theta.sin_cos();
    [c * r[0] + s * r[1], -s * r[0] + c * r[1], r[2]]
}

/// ECEF km -> (lat deg, lon deg, height km), Bowring's method (as the Python backend).
pub fn geodetic(r: [f64; 3]) -> (f64, f64, f64) {
    let b = WGS84_A * (1.0 - WGS84_F);
    let ep2 = (WGS84_A * WGS84_A - b * b) / (b * b);
    let p = r[0].hypot(r[1]);
    let th = (r[2] * WGS84_A).atan2(p * b);
    let lat = (r[2] + ep2 * b * th.sin().powi(3)).atan2(p - WGS84_E2 * WGS84_A * th.cos().powi(3));
    let lon = r[1].atan2(r[0]);
    let n = WGS84_A / (1.0 - WGS84_E2 * lat.sin().powi(2)).sqrt();
    (lat.to_degrees(), lon.to_degrees(), p / lat.cos() - n)
}

#[derive(Clone, Copy)]
pub struct Observer { pub lat: f64, pub lon: f64, pub alt_m: f64, ecef: [f64; 3], m: [[f64; 3]; 3] }

impl Observer {
    pub fn new(lat: f64, lon: f64, alt_m: f64) -> Observer {
        let (la, lo) = (lat.to_radians(), lon.to_radians());
        let n = WGS84_A / (1.0 - WGS84_E2 * la.sin().powi(2)).sqrt();
        let h = alt_m / 1000.0;
        let ecef = [(n + h) * la.cos() * lo.cos(), (n + h) * la.cos() * lo.sin(), (n * (1.0 - WGS84_E2) + h) * la.sin()];
        let m = [[-lo.sin(), lo.cos(), 0.0],
                 [-la.sin() * lo.cos(), -la.sin() * lo.sin(), la.cos()],
                 [la.cos() * lo.cos(), la.cos() * lo.sin(), la.sin()]];
        Observer { lat, lon, alt_m, ecef, m }
    }
    pub fn from_json(v: &Value) -> Option<Observer> {
        Some(Observer::new(v.get("latitude")?.as_f64()?, v.get("longitude")?.as_f64()?, v.get("altitude_m").and_then(Value::as_f64).unwrap_or(0.0)))
    }
    pub fn enu(&self, r: [f64; 3]) -> [f64; 3] {
        let d = [r[0] - self.ecef[0], r[1] - self.ecef[1], r[2] - self.ecef[2]];
        let row = |i: usize| self.m[i][0] * d[0] + self.m[i][1] * d[1] + self.m[i][2] * d[2];
        [row(0), row(1), row(2)]
    }
    /// (azimuth deg, elevation deg, range km)
    pub fn look(&self, r: [f64; 3]) -> (f64, f64, f64) {
        let e = self.enu(r);
        let rng = (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt();
        let el = (e[2] / rng).clamp(-1.0, 1.0).asin().to_degrees();
        (e[0].atan2(e[1]).to_degrees().rem_euclid(360.0), el, rng)
    }
}

// ---------------------------------------------------------------- constellation
pub struct Sat { pub norad: i64, pub name: String, pub object_id: Value, pub epoch: Value, consts: sgp4::Constants, epoch_unix: f64 }

pub struct Constellation {
    pub sats: Vec<Sat>,
    pub index: HashMap<i64, usize>,
    pub newest_epoch: Option<f64>,
    pub oldest_epoch: Option<f64>,
}

impl Constellation {
    pub fn new(records: &[Value]) -> Constellation {
        let mut sats = vec![];
        for r in records {
            let Ok(el) = serde_json::from_value::<sgp4::Elements>(r.clone()) else { continue };
            let Some(ep) = r.get("EPOCH").and_then(Value::as_str).and_then(parse_epoch) else { continue };
            let k = PI / 180.0;
            let orbit = sgp4::Orbit::from_kozai_elements(&sgp4::WGS72, el.inclination * k, el.right_ascension * k, el.eccentricity,
                                                          el.argument_of_perigee * k, el.mean_anomaly * k, el.mean_motion * (PI / 720.0));
            let Ok(orbit) = orbit else { continue };
            let Ok(consts) = sgp4::Constants::new(sgp4::WGS72, sgp4::iau_epoch_to_sidereal_time, el.epoch(), el.drag_term, orbit) else { continue };
            sats.push(Sat { norad: el.norad_id as i64, name: r.get("OBJECT_NAME").and_then(Value::as_str).unwrap_or("").to_string(),
                            object_id: r.get("OBJECT_ID").cloned().unwrap_or(Value::Null), epoch: r.get("EPOCH").cloned().unwrap_or(Value::Null),
                            consts, epoch_unix: ep });
        }
        let index = sats.iter().enumerate().map(|(i, s)| (s.norad, i)).collect();
        let newest_epoch = sats.iter().map(|s| s.epoch_unix).reduce(f64::max);
        let oldest_epoch = sats.iter().map(|s| s.epoch_unix).reduce(f64::min);
        Constellation { sats, index, newest_epoch, oldest_epoch }
    }
    pub fn len(&self) -> usize { self.sats.len() }

    /// Earth-fixed position (km) of one satellite, None if SGP4 fails (decayed etc.)
    pub fn itrs(&self, i: usize, t: f64, theta: f64) -> Option<[f64; 3]> {
        let s = &self.sats[i];
        let p = s.consts.propagate(sgp4::MinutesSinceEpoch((t - s.epoch_unix) / 60.0)).ok()?;
        p.position.iter().all(|x| x.is_finite()).then(|| teme_to_itrs(p.position, theta))
    }
    pub fn all_itrs(&self, t: f64) -> Vec<Option<[f64; 3]>> {
        let theta = gmst1982(t);
        (0..self.sats.len()).map(|i| self.itrs(i, t, theta)).collect()
    }
    pub fn meta(&self, i: usize) -> serde_json::Map<String, Value> {
        let s = &self.sats[i];
        let mut m = serde_json::Map::new();
        m.insert("norad_id".into(), json!(s.norad)); m.insert("name".into(), json!(s.name));
        m.insert("object_id".into(), s.object_id.clone()); m.insert("epoch".into(), s.epoch.clone());
        m
    }
}

pub struct Snapshot {
    pub ts: f64,
    pub lla: Vec<Option<(f64, f64, f64)>>,
    pub look: Option<Vec<Option<(f64, f64, f64)>>>,
    pub visible_idx: Vec<usize>,
    pub observer: Option<Value>,
    pub min_elevation: f64,
}

pub fn snapshot(con: &Constellation, t: f64, observer: Option<Value>, min_el: f64) -> Snapshot {
    let r = con.all_itrs(t);
    let lla = r.iter().map(|p| p.map(geodetic)).collect();
    let obs = observer.as_ref().and_then(Observer::from_json);
    let look: Option<Vec<_>> = obs.map(|o| r.iter().map(|p| p.map(|p| o.look(p))).collect());
    let mut visible_idx: Vec<usize> = match &look {
        Some(l) => l.iter().enumerate().filter_map(|(i, x)| x.filter(|x| x.1 >= min_el).map(|_| i)).collect(),
        None => vec![],
    };
    if let Some(l) = &look { visible_idx.sort_by(|a, b| l[*b].unwrap().1.partial_cmp(&l[*a].unwrap().1).unwrap()); }
    Snapshot { ts: t, lla, look, visible_idx, observer, min_elevation: min_el }
}

fn r(x: f64, d: i32) -> f64 { let k = 10f64.powi(d); (x * k).round() / k }

impl Snapshot {
    pub fn row(&self, con: &Constellation, i: usize) -> Value {
        let mut m = con.meta(i);
        let (la, lo, h) = self.lla[i].unwrap_or((f64::NAN, f64::NAN, f64::NAN));
        m.insert("latitude".into(), json!(r(la, 4))); m.insert("longitude".into(), json!(r(lo, 4))); m.insert("altitude_km".into(), json!(r(h, 2)));
        if let Some(Some((az, el, rg))) = self.look.as_ref().map(|l| l[i]) {
            m.insert("azimuth_deg".into(), json!(r(az, 3))); m.insert("elevation_deg".into(), json!(r(el, 3))); m.insert("range_km".into(), json!(r(rg, 1)));
        }
        Value::Object(m)
    }
    pub fn visible(&self, con: &Constellation) -> Vec<Value> { self.visible_idx.iter().map(|i| self.row(con, *i)).collect() }
    pub fn valid_idx(&self) -> Vec<usize> { (0..self.lla.len()).filter(|i| self.lla[*i].is_some()).collect() }
}

/// Observer-relative ENU (km) at t + k*step for k < steps, for every satellite within
/// (min_el - margin) at any of those instants. The UI interpolates between the samples.
pub fn sky_state(con: &Constellation, t: f64, obs: &Observer, min_el: f64, steps: usize, step_s: f64, margin: f64) -> Vec<(usize, Vec<[f64; 3]>)> {
    let per: Vec<Vec<Option<[f64; 3]>>> = (0..steps).map(|k| con.all_itrs(t + k as f64 * step_s)).collect();
    let mut out = vec![];
    for i in 0..con.len() {
        let ps: Option<Vec<[f64; 3]>> = per.iter().map(|v| v[i].map(|p| obs.enu(p))).collect();
        let Some(ps) = ps else { continue };
        let vis = ps.iter().any(|e| {
            let n = (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt();
            (e[2] / n).clamp(-1.0, 1.0).asin().to_degrees() >= min_el - margin
        });
        if vis { out.push((i, ps)); }
    }
    out
}

/// Rise / culminate / set windows of one satellite (as Skyfield find_events).
pub fn passes(con: &Constellation, i: usize, obs: &Observer, t0: f64, hours: f64, min_el: f64) -> Vec<Value> {
    let el_at = |t: f64| con.itrs(i, t, gmst1982(t)).map(|p| obs.look(p)).map_or(-90.0, |l| l.1);
    let point = |t: f64| {
        let (az, el, rg) = con.itrs(i, t, gmst1982(t)).map(|p| obs.look(p)).unwrap_or((0.0, -90.0, 0.0));
        json!({"ts": t, "azimuth_deg": r(az, 2), "elevation_deg": r(el, 2), "range_km": r(rg, 1)})
    };
    let cross = |mut a: f64, mut b: f64, rising: bool| {
        for _ in 0..40 { let m = (a + b) / 2.0; if (el_at(m) >= min_el) == rising { b = m } else { a = m } if b - a < 0.01 { break } }
        (a + b) / 2.0
    };
    let peak = |mut a: f64, mut b: f64| {
        let g = (5f64.sqrt() - 1.0) / 2.0;
        while b - a > 0.05 { let (c, d) = (b - g * (b - a), a + g * (b - a)); if el_at(c) > el_at(d) { b = d } else { a = c } }
        (a + b) / 2.0
    };
    let (t1, step) = (t0 + hours * 3600.0, 20.0); // LEO passes over 10 deg last minutes
    let mut out = vec![];
    let mut cur = serde_json::Map::new();
    let mut prev_t = t0;
    let mut prev_up = el_at(t0) >= min_el;
    let mut rise_t = if prev_up { Some(t0) } else { None };
    let mut t = t0;
    while t < t1 {
        t = (t + step).min(t1);
        let up = el_at(t) >= min_el;
        if up && !prev_up {
            let tr = cross(prev_t, t, true);
            cur = serde_json::Map::new();
            cur.insert("rise".into(), point(tr));
            rise_t = Some(tr);
        } else if !up && prev_up {
            let ts = cross(prev_t, t, false);
            if let Some(tr) = rise_t { cur.insert("culminate".into(), point(peak(tr, ts))); }
            cur.insert("set".into(), point(ts));
            out.push(std::mem::take(&mut cur));
            rise_t = None;
        }
        prev_t = t; prev_up = up;
    }
    if prev_up {
        if let Some(tr) = rise_t { let p = peak(tr, t1); if p < t1 - 1.0 { cur.insert("culminate".into(), point(p)); } }
    }
    if !cur.is_empty() { out.push(cur); }
    out.into_iter().map(|mut w| {
        let mut m = serde_json::Map::new();
        m.insert("norad_id".into(), json!(con.sats[i].norad)); m.insert("quality".into(), json!("predicted"));
        m.append(&mut w);
        Value::Object(m)
    }).collect()
}

pub fn track(con: &Constellation, i: usize, t: f64, back_min: f64, ahead_min: f64, step_s: f64) -> Value {
    let mut samples = vec![];
    let mut x = -back_min * 60.0;
    while x <= ahead_min * 60.0 + 1e-6 {
        let tt = t + x;
        if let Some(p) = con.itrs(i, tt, gmst1982(tt)) {
            let (la, lo, h) = geodetic(p);
            samples.push(json!([r(tt, 3), r(la, 4), r(lo, 4), r(h, 2)]));
        }
        x += step_s;
    }
    json!({"norad_id": con.sats[i].norad, "name": con.sats[i].name, "now": t, "quality": "predicted", "step_s": step_s,
           "samples": samples, "fields": ["ts", "latitude", "longitude", "altitude_km"]})
}

// ---------------------------------------------------------------- CelesTrak
pub fn validate(records: &Value, t: f64) -> Result<Vec<Value>> {
    let arr = records.as_array().ok_or_else(|| anyhow!("expected a JSON array"))?;
    if arr.len() < 100 { return Err(anyhow!("only {} records - refusing to replace the cache", arr.len())); }
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok()));
    let mut good = vec![];
    for r in arr {
        let ok = r.is_object() && REQUIRED.iter().all(|k| r.get(*k).is_some())
            && r["EPOCH"].as_str().and_then(parse_epoch).map_or(false, |e| t - MAX_EPOCH_AGE_DAYS * 86400.0 <= e && e <= t + 3.0 * 86400.0)
            && num(&r["NORAD_CAT_ID"]).is_some()
            && num(&r["MEAN_MOTION"]).map_or(false, |m| m > 0.0 && m < 20.0)
            && num(&r["ECCENTRICITY"]).map_or(false, |e| (0.0..1.0).contains(&e));
        if ok { good.push(r.clone()); }
    }
    if (good.len() as f64) < 0.9 * arr.len() as f64 {
        return Err(anyhow!("{} of {} records invalid", arr.len() - good.len(), arr.len()));
    }
    let mut by: HashMap<i64, Value> = HashMap::new();
    for r in good {
        let k = num(&r["NORAD_CAT_ID"]).unwrap() as i64;
        let newer = by.get(&k).map_or(true, |o| r["EPOCH"].as_str() > o["EPOCH"].as_str());
        if newer { by.insert(k, r); }
    }
    Ok(by.into_values().collect())
}

async fn fetch(url: &str, fallback: &str) -> Result<(Vec<Value>, String)> {
    let mut errors = vec![];
    for u in [url, fallback].into_iter().filter(|u| !u.is_empty()) {
        let r: Result<Vec<Value>> = async {
            let c = reqwest::Client::builder().timeout(Duration::from_secs(60))
                .user_agent("starlink-monitor/0.1 (personal desktop app)").build()?;
            let txt = c.get(u).send().await?.error_for_status()?.text().await?;
            let v: Value = serde_json::from_str(&txt).map_err(|_| anyhow!("not JSON: {:?}", txt.chars().take(80).collect::<String>()))?;
            validate(&v, now())
        }.await;
        match r {
            Ok(v) => return Ok((v, u.to_string())),
            Err(e) => { let m: String = format!("{u}: {e:#}").chars().take(300).collect(); tracing::warn!(target: "celestrak", "OMM fetch failed: {m}"); errors.push(m); }
        }
    }
    Err(anyhow!(errors.join("; ")))
}

// ---------------------------------------------------------------- shared state + collectors
#[derive(Default)]
pub struct SatState {
    pub con: Option<Arc<Constellation>>,
    pub source: Option<String>,
    pub retrieved: Option<f64>,
    pub next_ok: f64,
    pub last_error: Option<String>,
    pub snap: Option<Arc<Snapshot>>,
}

pub type Shared = Arc<RwLock<SatState>>;

pub fn status(s: &SatState) -> Value {
    json!({"count": s.con.as_ref().map_or(0, |c| c.len()), "source": s.source, "retrieved": s.retrieved,
           "newest_epoch": s.con.as_ref().and_then(|c| c.newest_epoch), "oldest_epoch": s.con.as_ref().and_then(|c| c.oldest_epoch),
           "next_refresh_after": if s.next_ok > 0.0 { json!(s.next_ok) } else { Value::Null }, "last_error": s.last_error})
}

fn install(ctx: &Ctx, sh: &Shared, recs: Vec<Value>, src: Option<String>, ts: Option<f64>, cached: bool) {
    let con = Arc::new(Constellation::new(&recs));
    tracing::info!(target: "scheduler", "constellation {}: {} satellites from {}", if cached { "cache" } else { "download" },
                   con.len(), src.as_deref().unwrap_or("?"));
    let st = { let mut s = sh.write().unwrap(); s.con = Some(con); s.source = src; s.retrieved = ts; status(&s) };
    ctx.hub.publish("elements", st, true);
    ctx.wake.notify_waiters();
}

pub async fn load_cached(ctx: &Ctx, sh: &Shared) {
    let p = data_dir().join("omm_cache.json");
    let cached = tokio::fs::read_to_string(&p).await.ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    if let Some(d) = cached {
        if let Some(recs) = d.get("records").and_then(Value::as_array).filter(|r| !r.is_empty()) {
            let (src, ts) = (d.get("source").and_then(Value::as_str).map(String::from), d.get("retrieved").and_then(Value::as_f64));
            install(ctx, sh, recs.clone(), src, ts, true);
            return;
        }
    }
    if let Ok(Some((recs, src, ts))) = ctx.db.load_elements().await { install(ctx, sh, recs, Some(src), Some(ts), true); }
}

pub async fn run_elements(ctx: Arc<Ctx>, sh: Shared) {
    ctx.register("celestrak");
    let mut stop = ctx.shutdown_rx.clone();
    loop {
        let cfg = ctx.settings().satellite;
        let t = now();
        let (fresh, wait) = { let s = sh.read().unwrap(); (s.retrieved.map_or(false, |r| t - r < cfg.refresh_interval_hours * 3600.0 - 60.0), t < s.next_ok) };
        let mut delay = 600.0;
        if !fresh && !wait {
            ctx.set_health("celestrak", |h| { h.insert("last_attempt".into(), json!(t)); });
            match tokio::time::timeout(Duration::from_secs(180), fetch(&cfg.url, &cfg.fallback_url)).await.unwrap_or_else(|_| Err(anyhow!("TimeoutError"))) {
                Ok((recs, src)) => {
                    let t = now();
                    { let mut s = sh.write().unwrap(); s.last_error = None; s.next_ok = 0.0; }
                    let cache = json!({"source": src, "retrieved": t, "records": recs});
                    let p = data_dir().join("omm_cache.json");
                    let tmp = p.with_extension("tmp");
                    if std::fs::write(&tmp, cache.to_string()).and_then(|_| std::fs::rename(&tmp, &p)).is_err() {
                        tracing::warn!(target: "celestrak", "cannot write {}", p.display());
                    }
                    ctx.db.replace_elements(recs.clone(), src.clone(), t);
                    let n = recs.len();
                    let (c2, s2) = (ctx.clone(), sh.clone());
                    let _ = tokio::task::spawn_blocking(move || install(&c2, &s2, recs, Some(src), Some(t), false)).await;
                    ctx.event("celestrak", "diagnostic", "info", &format!("Orbital elements refreshed: {n} satellites"), None);
                    ctx.set_health("celestrak", |h| { h.insert("status".into(), json!("ok")); h.insert("last_success".into(), json!(now()));
                                                     h.insert("last_error".into(), Value::Null); h.insert("consecutive_failures".into(), json!(0)); });
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    let have = {
                        let mut s = sh.write().unwrap();
                        if msg.to_lowercase().contains("limit requests") || msg.contains("403") {
                            s.next_ok = now() + 2.0 * 3600.0;
                            s.last_error = Some("CelesTrak refused the download (HTTP 403). It serves each data update only once per internet address - another device or app on this connection has probably fetched it already.".into());
                        } else {
                            s.next_ok = 0.0;
                            s.last_error = Some(format!("download failed: {msg}").chars().take(200).collect());
                        }
                        ctx.hub.publish("elements", status(&s), true);
                        s.con.as_ref().map(|c| c.len())
                    };
                    match have {
                        Some(n) => {
                            ctx.event("celestrak", "collector", "warning", &format!("OMM refresh failed, keeping cached data ({n} sats): {msg}").chars().take(300).collect::<String>(), None);
                            ctx.set_health("celestrak", |h| { h.insert("status".into(), json!("ok")); });
                        }
                        None => {
                            ctx.set_health("celestrak", |h| {
                                let n = h.get("consecutive_failures").and_then(Value::as_i64).unwrap_or(0) + 1;
                                h.insert("status".into(), json!("failing")); h.insert("last_error".into(), json!(msg.chars().take(300).collect::<String>()));
                                h.insert("consecutive_failures".into(), json!(n));
                            });
                            delay = 300.0;
                        }
                    }
                }
            }
        } else {
            ctx.set_health("celestrak", |h| { h.insert("status".into(), json!("ok")); });
        }
        tokio::select! { _ = tokio::time::sleep(Duration::from_secs_f64(delay)) => {}, _ = stop.changed() => { break; } }
    }
}

pub async fn run_positions(ctx: Arc<Ctx>, sh: Shared) {
    ctx.register("positions");
    let mut stop = ctx.shutdown_rx.clone();
    let mut last_persist = 0.0;
    loop {
        let cfg = ctx.settings().satellite;
        let con = sh.read().unwrap().con.clone();
        match con.filter(|c| c.len() > 0) {
            None => ctx.hub.publish("satellites", json!({"ts": now(), "available": false, "reason": "no orbital data yet"}), true),
            Some(con) => {
                let obs = ctx.observer();
                let (o2, min_el) = (obs.clone(), cfg.minimum_elevation_degrees);
                let c2 = con.clone();
                let snap = Arc::new(tokio::task::spawn_blocking(move || snapshot(&c2, now(), o2, min_el)).await.expect("propagation"));
                sh.write().unwrap().snap = Some(snap.clone());
                let visible = obs.as_ref().map(|_| snap.visible(&con));
                ctx.hub.publish("satellites", json!({"ts": snap.ts, "available": true, "quality": "calculated", "observer": obs,
                    "min_elevation": min_el, "count": con.len(), "visible": visible,
                    "reason": if obs.is_some() { Value::Null } else { json!("observer location not configured") }}), true);
                if let Some(v) = visible.filter(|_| snap.ts - last_persist >= cfg.persist_interval_seconds) {
                    ctx.db.add_positions(snap.ts, v);
                    last_persist = snap.ts;
                }
                ctx.set_health("positions", |h| { h.insert("status".into(), json!("ok")); h.insert("last_success".into(), json!(now())); });
            }
        }
        tokio::select! { _ = tokio::time::sleep(Duration::from_secs_f64(ctx.slow(cfg.position_update_interval_seconds, 300.0))) => {},
                         _ = ctx.wake.notified() => {}, _ = stop.changed() => { break; } }
    }
}

/// 1 Hz observer-relative feed while a client subscribes to the opt-in "sky" topic.
pub async fn run_sky(ctx: Arc<Ctx>, sh: Shared) {
    ctx.register("sky");
    let mut stop = ctx.shutdown_rx.clone();
    loop {
        if ctx.shutting_down() { break; }
        if !ctx.hub.wanted("sky") {
            ctx.set_health("sky", |h| { h.insert("status".into(), json!("idle")); });
            tokio::select! { _ = ctx.hub.optional_changed.notified() => {}, _ = stop.changed() => {}, _ = tokio::time::sleep(Duration::from_secs(5)) => {} }
            continue;
        }
        let con = sh.read().unwrap().con.clone();
        let obs = ctx.observer();
        match (con, obs.as_ref().and_then(Observer::from_json)) {
            (Some(con), Some(o)) => {
                let min_el = ctx.settings().satellite.minimum_elevation_degrees;
                let t = now().floor(); // whole-second grid: consecutive packets share instants
                let c2 = con.clone();
                let st = tokio::task::spawn_blocking(move || sky_state(&c2, t, &o, min_el, 3, 1.0, 3.0)).await.expect("sky");
                let sats: Vec<Value> = st.iter().map(|(i, ps)| json!([con.sats[*i].norad, con.sats[*i].name,
                    ps.iter().map(|p| [r(p[0], 4), r(p[1], 4), r(p[2], 4)]).collect::<Vec<_>>()])).collect();
                ctx.hub.publish("sky", json!({"available": true, "quality": "calculated", "ts": t, "step_s": 1.0, "min_elevation": min_el,
                    "observer": obs, "fields": ["norad_id", "name", "enu_km_samples"], "sats": sats}), false);
                ctx.set_health("sky", |h| { h.insert("status".into(), json!("ok")); h.insert("last_success".into(), json!(now())); });
            }
            (con, _) => ctx.hub.publish("sky", json!({"available": false,
                "reason": if con.is_none() { "no orbital data yet" } else { "observer location not configured" }}), false),
        }
        let wait = 1.0 - now().rem_euclid(1.0);
        tokio::select! { _ = tokio::time::sleep(Duration::from_secs_f64(wait.max(0.05))) => {}, _ = stop.changed() => {} }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gmst_matches_reference() {
        // Vallado example 3-5: 1992-08-20 12:14 UT1 -> GMST 152.578787886 deg
        let t = chrono::NaiveDate::from_ymd_opt(1992, 8, 20).unwrap().and_hms_opt(12, 14, 0).unwrap().and_utc().timestamp() as f64;
        assert!((gmst1982(t).to_degrees() - 152.578787886).abs() < 1e-6, "{}", gmst1982(t).to_degrees());
    }
    #[test]
    fn geodetic_roundtrip() {
        let o = Observer::new(41.514833, 13.399, 156.0);
        let (la, lo, h) = geodetic(o.ecef);
        assert!((la - 41.514833).abs() < 1e-7 && (lo - 13.399).abs() < 1e-9 && (h * 1000.0 - 156.0).abs() < 1e-3);
    }
}
