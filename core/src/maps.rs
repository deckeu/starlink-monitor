//! Map backdrop for the sky plot, warped into the plot's own projection (as the Python maps.py).
//!
//! Every pixel of the polar sky plot is a direction (azimuth, elevation); the backdrop shows the
//! ground point below that direction at the Starlink shell altitude, so a satellite dot sits
//! over the place it flies above. Tiles are cached on disk for 30 days (providers' usage
//! policies), downloads are limited to 4 at a time, the full view is cached on disk and zoomed
//! views in a small in-memory LRU.
use anyhow::{anyhow, Result};
use image::{ImageBuffer, Rgba, RgbaImage};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};
use tokio::sync::Semaphore;

pub const SHELL_KM: f64 = 550.0;
const EARTH_KM: f64 = 6371.0;
const TILE: f64 = 256.0;
const UA: &str = "starlink-monitor/0.1 (personal desktop app; local tile cache)";
const TILE_MAX_AGE: Duration = Duration::from_secs(30 * 86400);

pub struct Style { pub name: &'static str, pub url: &'static str, pub attribution: &'static str, pub max_zoom: u32, pub dim: f64 }
pub const STYLES: [Style; 3] = [
    Style { name: "satellite", url: "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}",
            attribution: "Imagery © Esri, Maxar, Earthstar Geographics, and the GIS User Community", max_zoom: 17, dim: 0.30 },
    Style { name: "street", url: "https://tile.openstreetmap.org/{z}/{x}/{y}.png", attribution: "© OpenStreetMap contributors", max_zoom: 17, dim: 0.45 },
    Style { name: "dark", url: "https://server.arcgisonline.com/ArcGIS/rest/services/Canvas/World_Dark_Gray_Base/MapServer/tile/{z}/{y}/{x}",
            attribution: "© Esri, HERE, Garmin, © OpenStreetMap contributors", max_zoom: 16, dim: 0.0 },
];
pub fn style(name: &str) -> Option<&'static Style> { STYLES.iter().find(|s| s.name == name) }

// ---------------------------------------------------------------- tiles
fn sem() -> &'static Semaphore { static S: OnceLock<Semaphore> = OnceLock::new(); S.get_or_init(|| Semaphore::new(4)) }

fn tile_path(root: &Path, style: &str, z: u32, x: u32, y: u32) -> PathBuf {
    root.join("tiles").join(style).join(z.to_string()).join(x.to_string()).join(format!("{y}.img"))
}

fn fresh(p: &Path) -> bool {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok()).map_or(false, |a| a < TILE_MAX_AGE)
}

pub async fn get_tiles(root: &Path, st: &Style, keys: &HashSet<(u32, u32, u32)>) -> HashMap<(u32, u32, u32), Vec<u8>> {
    let mut out = HashMap::new();
    let mut todo = vec![];
    for &k in keys {
        let p = tile_path(root, st.name, k.0, k.1, k.2);
        match fresh(&p).then(|| std::fs::read(&p).ok()).flatten() { Some(b) => { out.insert(k, b); } None => todo.push(k) }
    }
    if todo.is_empty() { return out; }
    let Ok(c) = reqwest::Client::builder().timeout(Duration::from_secs(20)).user_agent(UA).build() else { return out };
    let futs = todo.iter().map(|&(z, x, y)| {
        let c = c.clone();
        let url = st.url.replace("{z}", &z.to_string()).replace("{x}", &x.to_string()).replace("{y}", &y.to_string());
        async move {
            let _p = sem().acquire().await.ok()?;
            let r = async { c.get(&url).send().await?.error_for_status()?.bytes().await }.await;
            match r {
                Ok(b) => Some(((z, x, y), b.to_vec())),
                Err(e) => { tracing::warn!(target: "maps", "tile {} {:?} failed: {e}", st.name, (z, x, y)); None }
            }
        }
    });
    let n = todo.len();
    for ((z, x, y), b) in futures_util::future::join_all(futs).await.into_iter().flatten() {
        let p = tile_path(root, st.name, z, x, y);
        if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
        let _ = std::fs::write(&p, &b);
        out.insert((z, x, y), b);
    }
    if n > 1 { tracing::info!(target: "maps", "map tiles {}: {} cached, {} downloaded", st.name, keys.len() - n, n); }
    out
}

pub async fn tile(root: &Path, style_name: &str, z: u32, x: u32, y: u32) -> Option<Vec<u8>> {
    let st = style(style_name)?;
    get_tiles(root, st, &HashSet::from([(z, x, y)])).await.remove(&(z, x, y))
}

// ---------------------------------------------------------------- geometry
/// Ground lat/lon (deg) per pixel of a size x size plot, and whether it is inside the horizon.
fn plot_to_ground(size: usize, lat0: f64, lon0: f64, margin: f64, zoom: f64, ox: f64, oy: f64) -> (Vec<f64>, Vec<f64>, Vec<bool>) {
    let c = size as f64 / 2.0;
    let rr = c - margin;
    let (p1, l1) = (lat0.to_radians(), lon0.to_radians());
    let k = EARTH_KM / (EARTH_KM + SHELL_KM);
    let n = size * size;
    let (mut lat, mut lon, mut inside) = (vec![0.0; n], vec![0.0; n], vec![false; n]);
    for yy in 0..size {
        for xx in 0..size {
            let bx = (xx as f64 + 0.5 - c) / zoom + c + ox;
            let by = (yy as f64 + 0.5 - c) / zoom + c + oy;
            let (dx, dy) = (bx - c, c - by);
            let r = dx.hypot(dy);
            let el = (90.0 * (1.0 - r.min(rr) / rr)).to_radians();
            let az = dx.atan2(dy);
            let psi = (k * el.cos()).clamp(-1.0, 1.0).acos() - el;
            let la = (p1.sin() * psi.cos() + p1.cos() * psi.sin() * az.cos()).asin();
            let lo = l1 + (az.sin() * psi.sin() * p1.cos()).atan2(psi.cos() - p1.sin() * la.sin());
            let i = yy * size + xx;
            lat[i] = la.to_degrees();
            lon[i] = (lo.to_degrees() + 540.0).rem_euclid(360.0) - 180.0;
            inside[i] = r <= rr;
        }
    }
    (lat, lon, inside)
}

fn mercator_px(lat: f64, lon: f64, z: u32) -> (f64, f64) {
    let n = TILE * 2f64.powi(z as i32);
    let la = lat.clamp(-85.0511, 85.0511).to_radians();
    ((lon + 180.0) / 360.0 * n, (1.0 - (la.tan() + 1.0 / la.cos()).ln() / std::f64::consts::PI) / 2.0 * n)
}

fn needed_zoom(lat: &[f64], lon: &[f64], size: usize, max_zoom: u32) -> Vec<u32> {
    let dist = |a: usize, b: usize| {
        let (a1, o1, a2, o2) = (lat[a].to_radians(), lon[a].to_radians(), lat[b].to_radians(), lon[b].to_radians());
        let h = ((a2 - a1) / 2.0).sin().powi(2) + a1.cos() * a2.cos() * ((o2 - o1) / 2.0).sin().powi(2);
        2.0 * EARTH_KM * 1000.0 * h.clamp(0.0, 1.0).sqrt().asin()
    };
    let mut z = vec![1; size * size];
    for y in 0..size {
        for x in 0..size {
            let i = y * size + x;
            let (sx, sy) = (if x + 1 < size { x } else { x - 1 }, if y + 1 < size { y } else { y - 1 });
            let mut mpp = f64::INFINITY;
            let ix = y * size + sx;          // right neighbour distance (column mirrored at the edge)
            mpp = mpp.min(dist(ix, ix + 1));
            let iy = sy * size + x;          // neighbour below
            mpp = mpp.min(dist(iy, iy + size));
            let zz = (156543.03392 * lat[i].to_radians().cos() / mpp.max(1.0)).log2().ceil();
            z[i] = zz.clamp(1.0, max_zoom as f64) as u32;
        }
    }
    z
}

// ---------------------------------------------------------------- warp
static VIEW_CACHE: Mutex<VecDeque<(String, Vec<u8>)>> = Mutex::new(VecDeque::new());
fn render_lock() -> &'static tokio::sync::Mutex<()> { static L: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new(); L.get_or_init(|| tokio::sync::Mutex::new(())) }

#[allow(clippy::too_many_arguments)]
pub async fn render(cache_dir: &Path, style_name: &str, size: u32, lat0: f64, lon0: f64, margin: f64, mut zoom: f64, mut ox: f64, mut oy: f64) -> Result<Vec<u8>> {
    let st = style(style_name).ok_or_else(|| anyhow!("unknown map style"))?;
    let full = zoom <= 1.0001;
    if full { zoom = 1.0; ox = 0.0; oy = 0.0; }
    let key_src = format!("{}|{size}|{lat0:.6}|{lon0:.6}|{margin:.2}|{SHELL_KM}|{zoom:.4}|{ox:.2}|{oy:.2}|v2", st.name);
    let key: String = sha1_smol::Sha1::from(key_src.as_bytes()).digest().to_string().chars().take(16).collect();
    let out_path = cache_dir.join("warped").join(format!("{}-{size}-{key}.png", st.name));
    if full && fresh(&out_path) { if let Ok(b) = std::fs::read(&out_path) { return Ok(b); } }
    if !full {
        let mut c = VIEW_CACHE.lock().unwrap();
        if let Some(pos) = c.iter().position(|(k, _)| *k == key) { let e = c.remove(pos).unwrap(); let b = e.1.clone(); c.push_back(e); return Ok(b); }
    }
    let _g = render_lock().lock().await;
    let ss = 2usize;
    let s = size as usize * ss;
    let (lat, lon, inside) = tokio::task::spawn_blocking(move || plot_to_ground(s, lat0, lon0, margin * ss as f64, zoom, ox * ss as f64, oy * ss as f64)).await?;
    let (lat, lon, inside, zl) = {
        let mz = st.max_zoom;
        tokio::task::spawn_blocking(move || { let z = needed_zoom(&lat, &lon, s, mz); (lat, lon, inside, z) }).await?
    };
    // tile + pixel inside it, per plot pixel
    let mut keys = HashSet::new();
    let mut src: Vec<Option<((u32, u32, u32), u32, u32)>> = vec![None; s * s];
    for i in 0..s * s {
        if !inside[i] { continue; }
        let z = zl[i];
        let (x, y) = mercator_px(lat[i], lon[i], z);
        let n = 1u32 << z;
        let tx = ((x / TILE).floor() as i64).rem_euclid(n as i64) as u32;
        let ty = ((y / TILE).floor() as i64).clamp(0, n as i64 - 1) as u32;
        let px = (x.floor() as i64).rem_euclid(TILE as i64) as u32;
        let py = (y.floor() as i64 - ty as i64 * TILE as i64).clamp(0, TILE as i64 - 1) as u32;
        keys.insert((z, tx, ty));
        src[i] = Some(((z, tx, ty), px, py));
    }
    let tiles = get_tiles(cache_dir, st, &keys).await;
    let png = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
        let mut dec: HashMap<(u32, u32, u32), Option<image::RgbImage>> = HashMap::new();
        let mut img: RgbaImage = ImageBuffer::new(s as u32, s as u32);
        for (i, sp) in src.iter().enumerate() {
            let Some((k, px, py)) = sp else { continue };
            let t = dec.entry(*k).or_insert_with(|| tiles.get(k).and_then(|b| image::load_from_memory(b).ok()).map(|i| i.to_rgb8()));
            if let Some(t) = t {
                let p = t.get_pixel((*px).min(t.width() - 1), (*py).min(t.height() - 1));
                img.put_pixel((i % s) as u32, (i / s) as u32, Rgba([p[0], p[1], p[2], 255]));
            }
        }
        let small = image::imageops::resize(&img, size, size, image::imageops::FilterType::Lanczos3);
        let mut buf = std::io::Cursor::new(Vec::new());
        small.write_to(&mut buf, image::ImageFormat::Png)?;
        Ok(buf.into_inner())
    }).await??;
    if full {
        if let Some(d) = out_path.parent() { let _ = std::fs::create_dir_all(d); }
        let _ = std::fs::write(&out_path, &png);
    } else {
        let mut c = VIEW_CACHE.lock().unwrap();
        c.push_back((key, png.clone()));
        while c.len() > 24 { c.pop_front(); }
    }
    Ok(png)
}
