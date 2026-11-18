//! Dev check: positions + passes from the Rust engine at a fixed instant, for comparison with the
//! Python/Skyfield backend.   cargo run --release --example sat_probe -- omm_cache.json UNIX LAT LON ALT_M
use starlink_core::satellites::{self, Observer};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&a[1]).unwrap()).unwrap();
    let t: f64 = a[2].parse().unwrap();
    let obs = serde_json::json!({"latitude": a[3].parse::<f64>().unwrap(), "longitude": a[4].parse::<f64>().unwrap(), "altitude_m": a[5].parse::<f64>().unwrap()});
    let t0 = std::time::Instant::now();
    let con = satellites::Constellation::new(d["records"].as_array().unwrap());
    let t1 = t0.elapsed();
    let snap = satellites::snapshot(&con, t, Some(obs.clone()), 10.0);
    let t2 = t0.elapsed() - t1;
    let rows: Vec<_> = snap.valid_idx().iter().map(|i| snap.row(&con, *i)).collect();
    let o = Observer::from_json(&obs).unwrap();
    let first_vis = snap.visible_idx[0];
    let passes = satellites::passes(&con, first_vis, &o, t, 12.0, 10.0);
    println!("{}", serde_json::json!({"load_ms": t1.as_secs_f64() * 1e3, "propagate_ms": t2.as_secs_f64() * 1e3, "count": con.len(),
        "visible": snap.visible_idx.len(), "rows": rows, "pass_norad": con.sats[first_vis].norad, "passes": passes}));
}
