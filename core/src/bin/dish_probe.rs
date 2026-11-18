//! Probe: connect to the dish, read its API by reflection, call get_diagnostics and get_status,
//! print timing and the JSON answers. `dish-probe [host:port] [--json]`
use starlink_core::dish::Dish;
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let target = args.iter().skip(1).find(|a| !a.starts_with("--")).cloned().unwrap_or("192.168.100.1:9200".into());
    let t = Instant::now();
    let dish = Dish::connect(&target, Duration::from_secs(5)).await?;
    println!("connected + reflection: {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
    for req in ["get_diagnostics", "get_status"] {
        let mut times = vec![];
        let mut last = None;
        for _ in 0..10 {
            let t = Instant::now();
            last = Some(dish.call(req, Duration::from_secs(5)).await?);
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let (kind, json) = last.unwrap();
        println!("{req:16} -> {kind:22} median {:5.0} ms  ({} top-level fields)", times[5], json.as_object().map(|o| o.len()).unwrap_or(0));
        if args.iter().any(|a| a == "--json") {
            println!("{}", serde_json::to_string_pretty(&json)?);
        }
    }
    Ok(())
}
