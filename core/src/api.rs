//! Local REST + WebSocket API - same paths, parameters and JSON as the Python backend.
use crate::config::{self, Settings, VERSION};
use crate::metric::now;
use crate::state::Ctx;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tower_http::cors::{AllowOrigin, CorsLayer};

pub const ALLOWED_ORIGINS: [&str; 5] = ["tauri://localhost", "http://tauri.localhost", "https://tauri.localhost",
                                        "http://localhost:1420", "http://127.0.0.1:1420"];

type S = State<Arc<Ctx>>;

fn detail(code: StatusCode, d: impl Into<Value>) -> Response {
    (code, Json(json!({"detail": d.into()}))).into_response()
}

fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn auth(State(ctx): S, req: Request, next: Next) -> Response {
    let h = req.headers();
    let tok = h.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok())
        .and_then(|v| if v.len() > 7 && v[..7].eq_ignore_ascii_case("bearer ") { Some(v[7..].to_string()) } else { None })
        .or_else(|| h.get("x-token").and_then(|v| v.to_str().ok()).map(String::from))
        .unwrap_or_default();
    if tok.is_empty() || !ct_eq(&tok, &ctx.token) {
        return detail(StatusCode::UNAUTHORIZED, "invalid or missing token");
    }
    next.run(req).await
}

pub fn router(ctx: Arc<Ctx>) -> Router {
    let protected = Router::new()
        .route("/health", get(health))
        .route("/api/shutdown", post(shutdown))
        .route("/api/diagnostics/client", post(client_log))
        .route("/api/settings", get(get_settings).put(put_settings))
        .route("/api/dish/status", get(dish_status))
        .route("/api/dish/metrics", get(|s: S| async move { snapshot(&s, "dish") }))
        .route("/api/dish/history", get(|s: S, q: Query<HistQ>| async move { history(s, "dish", q).await }))
        .route("/api/network/metrics", get(|s: S| async move { snapshot(&s, "network") }))
        .route("/api/network/history", get(|s: S, q: Query<HistQ>| async move { history(s, "network", q).await }))
        .route("/api/weather/current", get(|s: S| async move { snapshot(&s, "weather") }))
        .route("/api/events", get(events))
        .route("/api/app/state", post(app_state))
        .route("/api/alignment/latest", get(alignment_latest))
        .route("/api/alignment/history", get(alignment_history))
        .route("/api/notifications/status", get(notifications_status))
        .route("/api/update/pending", get(update_pending))
        .route("/api/notifications/test", post(notifications_test))
        .route("/api/satellites/visible", get(sat_visible))
        .route("/api/satellites/all", get(sat_all))
        .route("/api/satellites/track", get(sat_track))
        .route("/api/satellites/positions/history", get(positions_history))
        .route("/api/satellites/passes", get(sat_passes))
        .route("/api/map/styles", get(map_styles))
        .route("/api/map/sky", get(map_sky))
        .route("/api/map/tile/:style/:z/:x/:y", get(map_tile))
        .route_layer(middleware::from_fn_with_state(ctx.clone(), auth));
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(ALLOWED_ORIGINS.iter().map(|o| HeaderValue::from_static(o))))
        .allow_methods([Method::GET, Method::PUT, Method::POST])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);
    Router::new()
        .merge(protected)
        .route("/ws/telemetry", get(ws_telemetry))
        .fallback(|| async { detail(StatusCode::NOT_FOUND, "Not Found") })
        .layer(cors)
        .with_state(ctx)
}

// ---------------------------------------------------------------- health / lifecycle
async fn health(State(ctx): S) -> Json<Value> {
    let info = ctx.info();
    Json(json!({"status": "ok", "version": VERSION, "uptime_s": ((now() - ctx.started) * 10.0).round() / 10.0,
                "sources": ctx.health_json(), "location": ctx.location_status(),
                "elements": crate::satellites::status(&ctx.sats.read().unwrap()),
                "websocket_clients": ctx.hub.client_count(), "database": info["database"], "data_dir": info["data_dir"],
                "config_file": info["config_file"], "backend": "rust"}))
}

async fn shutdown(State(ctx): S) -> Json<Value> {
    let _ = ctx.shutdown_tx.send(true);
    Json(json!({"ok": true}))
}

async fn client_log(Json(body): Json<Value>) -> Json<Value> {
    let msg: String = body.get("message").map(|m| m.as_str().map(String::from).unwrap_or_else(|| m.to_string()))
        .unwrap_or_default().chars().take(2000).collect();
    match body.get("level").and_then(Value::as_str) {
        Some("error") => tracing::error!(target: "frontend", "{msg}"),
        Some("warn") => tracing::warn!(target: "frontend", "{msg}"),
        _ => tracing::info!(target: "frontend", "{msg}"),
    }
    Json(json!({"ok": true}))
}

// ---------------------------------------------------------------- settings
async fn get_settings(State(ctx): S) -> Json<Value> {
    Json(json!({"settings": ctx.settings(), "location": ctx.location_status(),
                "config_file": config::user_config_file().display().to_string(),
                "dish_location": *ctx.dish_location.lock().unwrap()}))
}

async fn put_settings(State(ctx): S, body: Option<Json<Value>>) -> Response {
    let Some(Json(body)) = body else { return detail(StatusCode::UNPROCESSABLE_ENTITY, json!([{"msg": "invalid JSON body"}])) };
    let over = body.get("settings").cloned().unwrap_or(body);
    let old = serde_json::to_value(ctx.settings()).unwrap_or(Value::Null);
    let mut merged = old.clone();
    config::deep_merge(&mut merged, &over);
    let new = match Settings::from_json(merged) {
        Ok(s) => s,
        Err(errs) => return detail(StatusCode::UNPROCESSABLE_ENTITY, Value::Array(errs)),
    };
    let new_v = serde_json::to_value(&new).unwrap_or(Value::Null);
    *ctx.settings.write().unwrap() = new.clone();
    if let Err(e) = config::save_user_settings(&new) {
        tracing::error!("saving settings failed: {e:#}");
    }
    ctx.db.save_settings_snapshot(new_v.to_string());
    let mut changed = vec![];
    config::diff(&old, &new_v, "", &mut changed);
    ctx.event("settings", "diagnostic", "info", "Settings updated", Some(json!({"changed": changed})));
    ctx.wake.notify_waiters(); // apply now instead of after the old interval
    get_settings(State(ctx)).await.into_response()
}

// ---------------------------------------------------------------- telemetry
async fn dish_status(State(ctx): S) -> Json<Value> {
    let last = ctx.state.lock().unwrap().get("dish").and_then(|d| d.get("ts").cloned());
    let health = ctx.health.lock().unwrap().get("dish").cloned().unwrap_or_default();
    let i = ctx.dish.lock().unwrap();
    Json(json!({"connected": i.connected, "target": i.target, "health": health, "status_adapter": i.status_health,
                "last_poll": last, "raw": i.raw}))
}

fn snapshot(ctx: &Arc<Ctx>, name: &str) -> Json<Value> {
    Json(ctx.state.lock().unwrap().get(name).cloned().unwrap_or(json!({"ts": null, "metrics": {}})))
}

#[derive(Deserialize)]
struct HistQ { metric: Option<String>, since: Option<f64>, until: Option<f64>, limit: Option<i64> }

async fn history(State(ctx): S, table: &'static str, Query(q): Query<HistQ>) -> Response {
    let limit = q.limit.unwrap_or(5000);
    if !(1..=50000).contains(&limit) {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, json!([{"loc": ["query", "limit"], "msg": "Input should be between 1 and 50000"}]));
    }
    let until = q.until.filter(|u| *u != 0.0).unwrap_or_else(now);
    let since = q.since.unwrap_or(until - 3600.0);
    match ctx.db.metric_history(table, q.metric, since, until, limit).await {
        Ok(rows) => Json(json!({"since": since, "until": until, "samples": rows})).into_response(),
        Err(e) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
struct EventsQ { since: Option<f64>, until: Option<f64>, limit: Option<i64> }

async fn events(State(ctx): S, Query(q): Query<EventsQ>) -> Response {
    let limit = q.limit.unwrap_or(500);
    if !(1..=5000).contains(&limit) {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, json!([{"loc": ["query", "limit"], "msg": "Input should be between 1 and 5000"}]));
    }
    let until = q.until.filter(|u| *u != 0.0).unwrap_or_else(now);
    let since = q.since.unwrap_or(until - 7.0 * 86400.0);
    match ctx.db.events(since, until, limit).await {
        Ok(rows) => Json(json!({"since": since, "until": until, "events": rows})).into_response(),
        Err(e) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

// ---------------------------------------------------------------- live stream
#[derive(Deserialize)]
struct WsQ { token: Option<String> }

async fn ws_telemetry(State(ctx): S, Query(q): Query<WsQ>, ws: WebSocketUpgrade) -> Response {
    let ok = q.token.as_deref().map_or(false, |t| !t.is_empty() && ct_eq(t, &ctx.token));
    ws.on_upgrade(move |socket| async move {
        if ok { serve_ws(ctx, socket).await } else {
            let mut s = socket;
            let _ = s.send(Message::Close(Some(axum::extract::ws::CloseFrame { code: 4401, reason: "".into() }))).await;
        }
    })
}

async fn serve_ws(ctx: Arc<Ctx>, socket: WebSocket) {
    use futures_util::{SinkExt, StreamExt};
    let (mut tx, mut rx) = socket.split();
    let client = ctx.hub.subscribe();
    let (c2, h2) = (client.clone(), ctx.clone());
    let recv = async move {
        while let Some(Ok(msg)) = rx.next().await {
            if let Message::Text(t) = msg {
                if let Ok(v) = serde_json::from_str::<Value>(&t) {
                    let op = v.get("op").and_then(Value::as_str).unwrap_or("");
                    if op == "subscribe" || op == "unsubscribe" {
                        let topic = v.get("topic").map(|t| t.as_str().map(String::from).unwrap_or_else(|| t.to_string())).unwrap_or_default();
                        h2.hub.set_topic(&c2, &topic, op == "subscribe");
                    }
                }
            } else if let Message::Close(_) = msg { break; }
        }
    };
    let c3 = client.clone();
    let snapshot = ctx.hub.snapshot();
    let send = async move {
        for m in snapshot {
            if tx.send(Message::Text((*m).clone().into())).await.is_err() { return; }
        }
        loop {
            let m = c3.next().await;
            match tokio::time::timeout(std::time::Duration::from_secs(10), tx.send(Message::Text((*m).clone().into()))).await {
                Ok(Ok(())) => {}
                _ => return,
            }
        }
    };
    let mut stop = ctx.shutdown_rx.clone();
    tokio::select! { _ = recv => {}, _ = send => {}, _ = stop.changed() => {} }
    ctx.hub.unsubscribe(&client);
}

// ---------------------------------------------------------------- alignment + notifications
async fn alignment_latest(State(ctx): S) -> Json<Value> {
    Json(ctx.state.lock().unwrap().get("alignment").cloned()
        .unwrap_or(json!({"ts": null, "quality": "unavailable", "reason": "no alignment sample yet"})))
}

#[derive(Deserialize)]
struct AlignQ { since: Option<f64>, until: Option<f64>, hours: Option<f64>, max_points: Option<i64> }

async fn alignment_history(State(ctx): S, Query(q): Query<AlignQ>) -> Response {
    let mp = q.max_points.unwrap_or(600);
    if !(10..=5000).contains(&mp) {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, json!([{"loc": ["query", "max_points"], "msg": "Input should be between 10 and 5000"}]));
    }
    if let Some(h) = q.hours { if !(h > 0.0 && h <= 24.0 * 3650.0) {
        return detail(StatusCode::UNPROCESSABLE_ENTITY, json!([{"loc": ["query", "hours"], "msg": "Input should be greater than 0"}]));
    } }
    let until = q.until.filter(|u| *u != 0.0).unwrap_or_else(now);
    let since = match (q.since, q.hours) {
        (Some(s), _) => s,
        (None, Some(h)) => until - h * 3600.0,
        (None, None) => ctx.db.alignment_first().await.ok().flatten().unwrap_or(until - 3600.0),
    };
    match ctx.db.alignment_history(since, until, mp).await {
        Ok(mut v) => {
            v["quality"] = json!("observed");
            v["source"] = json!("dish.get_status (unofficial)");
            Json(v).into_response()
        }
        Err(e) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

async fn notifications_status(State(ctx): S) -> Json<Value> {
    let st = ctx.updates.get().map(|w| w.st.lock().unwrap().clone()).unwrap_or(json!({}));
    Json(json!({"settings": ctx.settings().notifications, "state": st}))
}

async fn update_pending(State(ctx): S) -> Json<Value> {
    let o = ctx.state.lock().unwrap().get("update").cloned();
    let Some(o) = o else { return Json(json!({"known": false, "pending": false})) };
    let state = o.get("state").and_then(Value::as_str).unwrap_or("").to_string();
    let pending = crate::notify::PENDING.contains(&state.as_str());
    let at = o.get("reboot_at").and_then(Value::as_f64);
    let scheduled = o.get("reboot_source").and_then(Value::as_str) == Some("scheduled");
    let label = match (pending, at) {
        (true, Some(a)) => format!("Update pending - reboot {} {}", if scheduled { "at" } else { "around" }, crate::notify::fmt_when(a, now())),
        (true, None) => "Update pending".into(),
        _ => "No update pending".into(),
    };
    Json(json!({"known": true, "pending": pending, "state": state, "reboot_at": at, "reboot_source": o.get("reboot_source"), "label": label}))
}

async fn notifications_test(State(ctx): S) -> Json<Value> {
    let rec = ctx.notifier.get().map(|n| n.send("Starlink Monitor test notification",
        "This is how firmware-update alerts will look. Real alerts are sent when the dish downloads an update and again before it restarts.",
        true, "test")).unwrap_or(json!({"ts": now()}));
    let ntfy = !ctx.settings().notifications.ntfy_topic.is_empty();
    Json(json!({"queued": true, "channels": format!("desktop{}", if ntfy { " + ntfy" } else { "" }), "ts": rec["ts"]}))
}

// ---------------------------------------------------------------- satellites + maps
use crate::satellites as sat;

fn q422(field: &str, msg: &str) -> Response {
    detail(StatusCode::UNPROCESSABLE_ENTITY, json!([{"loc": ["query", field], "msg": msg}]))
}
fn in_range(v: f64, lo: f64, hi: f64, field: &str) -> Result<f64, Response> {
    if v >= lo && v <= hi { Ok(v) } else { Err(q422(field, &format!("Input should be between {lo} and {hi}"))) }
}

async fn sat_visible(State(ctx): S) -> Json<Value> {
    let s = ctx.sats.read().unwrap();
    let st = sat::status(&s);
    let Some(snap) = s.snap.clone() else { return Json(json!({"available": false, "reason": "no orbital data yet", "elements": st})) };
    if snap.observer.is_none() {
        return Json(json!({"available": false, "reason": "observer location not configured", "location": ctx.location_status(), "elements": st}));
    }
    let con = s.con.clone().unwrap();
    Json(json!({"available": true, "quality": "calculated", "ts": snap.ts, "observer": snap.observer, "min_elevation": snap.min_elevation,
                "satellites": snap.visible(&con), "elements": st, "disclaimer": sat::DISCLAIMER}))
}

#[derive(Deserialize)]
struct AllQ { limit: Option<i64>, compact: Option<String> }

async fn sat_all(State(ctx): S, Query(q): Query<AllQ>) -> Response {
    if let Some(l) = q.limit { if !(1..=50000).contains(&l) { return q422("limit", "Input should be between 1 and 50000"); } }
    let compact = q.compact.as_deref().map_or(false, |c| matches!(c.to_lowercase().as_str(), "1" | "true" | "yes" | "on"));
    let (snap, con, st) = { let s = ctx.sats.read().unwrap(); (s.snap.clone(), s.con.clone(), sat::status(&s)) };
    let limit = q.limit.map_or(usize::MAX, |l| l as usize);
    let (Some(snap), Some(con)) = (snap, con) else {
        return Json(if compact { json!({"available": false, "quality": "calculated", "ts": null}) }
                    else { json!({"available": false, "quality": "calculated", "ts": null, "elements": st, "satellites": []}) }).into_response();
    };
    let idx: Vec<usize> = snap.valid_idx().into_iter().take(limit).collect();
    let r = |x: f64, d: i32| { let k = 10f64.powi(d); (x * k).round() / k };
    if compact {
        let g = |f: &dyn Fn(&(f64, f64, f64)) -> f64, d| idx.iter().map(|i| r(f(&snap.lla[*i].unwrap()), d)).collect::<Vec<_>>();
        return Json(json!({"available": true, "quality": "calculated", "ts": snap.ts, "count": idx.len(),
            "norad_id": idx.iter().map(|i| con.sats[*i].norad).collect::<Vec<_>>(),
            "latitude": g(&|p| p.0, 3), "longitude": g(&|p| p.1, 3), "altitude_km": g(&|p| p.2, 1)})).into_response();
    }
    Json(json!({"available": true, "quality": "calculated", "ts": snap.ts, "elements": st,
                "satellites": idx.iter().map(|i| snap.row(&con, *i)).collect::<Vec<_>>()})).into_response()
}

#[derive(Deserialize)]
struct TrackQ { norad_id: Option<i64>, minutes_back: Option<f64>, minutes_ahead: Option<f64>, step_s: Option<f64> }

async fn sat_track(State(ctx): S, Query(q): Query<TrackQ>) -> Response {
    let Some(id) = q.norad_id else { return q422("norad_id", "Field required") };
    let (back, ahead, step) = match (in_range(q.minutes_back.unwrap_or(30.0), 0.0, 720.0, "minutes_back"),
                                     in_range(q.minutes_ahead.unwrap_or(95.0), 0.0, 720.0, "minutes_ahead"),
                                     in_range(q.step_s.unwrap_or(30.0), 5.0, 600.0, "step_s")) {
        (Ok(a), Ok(b), Ok(c)) => (a, b, c), (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => return e,
    };
    let Some(con) = ctx.sats.read().unwrap().con.clone() else { return detail(StatusCode::SERVICE_UNAVAILABLE, "no orbital data yet") };
    let Some(&i) = con.index.get(&id) else { return detail(StatusCode::NOT_FOUND, format!("NORAD {id} not in the loaded dataset")) };
    let v = tokio::task::spawn_blocking(move || sat::track(&con, i, now(), back, ahead, step)).await.unwrap_or(Value::Null);
    Json(v).into_response()
}

#[derive(Deserialize)]
struct PosQ { at: Option<f64> }

async fn positions_history(State(ctx): S, Query(q): Query<PosQ>) -> Response {
    let (lo, hi, n) = match ctx.db.positions_range().await { Ok(x) => x, Err(e) => return detail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")) };
    let mut out = json!({"quality": "calculated", "range": {"first": lo, "last": hi, "instants": n}});
    if let Some(at) = q.at {
        let w = ctx.settings().satellite.persist_interval_seconds * 1.5;
        if let Ok((ts, rows)) = ctx.db.positions_at(at, w).await { out["ts"] = json!(ts); out["satellites"] = json!(rows); }
    }
    Json(out).into_response()
}

#[derive(Deserialize)]
struct PassQ { norad_id: Option<i64>, hours: Option<f64>, min_elevation: Option<f64> }

async fn sat_passes(State(ctx): S, Query(q): Query<PassQ>) -> Response {
    let Some(id) = q.norad_id else { return q422("norad_id", "Field required") };
    let hours = q.hours.unwrap_or(12.0);
    if !(hours > 0.0 && hours <= 72.0) { return q422("hours", "Input should be greater than 0 and at most 72"); }
    if let Some(m) = q.min_elevation { if let Err(e) = in_range(m, 0.0, 89.0, "min_elevation") { return e; } }
    let Some(obs) = ctx.observer() else { return detail(StatusCode::CONFLICT, "observer location not configured") };
    let Some(con) = ctx.sats.read().unwrap().con.clone() else { return detail(StatusCode::SERVICE_UNAVAILABLE, "no orbital data yet") };
    let Some(&i) = con.index.get(&id) else { return detail(StatusCode::NOT_FOUND, format!("NORAD {id} not in the loaded dataset")) };
    let min_el = q.min_elevation.unwrap_or_else(|| ctx.settings().satellite.minimum_elevation_degrees);
    let o = sat::Observer::from_json(&obs).unwrap();
    let w = tokio::task::spawn_blocking(move || sat::passes(&con, i, &o, now(), hours, min_el)).await.unwrap_or_default();
    Json(json!({"norad_id": id, "observer": obs, "min_elevation": min_el, "hours": hours, "quality": "predicted", "passes": w})).into_response()
}

async fn map_styles() -> Json<Value> {
    let mut m = serde_json::Map::new();
    for s in &crate::maps::STYLES { m.insert(s.name.into(), json!({"attribution": s.attribution, "dim": s.dim})); }
    Json(json!({"styles": m, "shell_km": crate::maps::SHELL_KM}))
}

#[derive(Deserialize)]
struct SkyQ { style: Option<String>, size: Option<f64>, margin: Option<f64>, zoom: Option<f64>, ox: Option<f64>, oy: Option<f64> }

async fn map_sky(State(ctx): S, Query(q): Query<SkyQ>) -> Response {
    let Some(size) = q.size else { return q422("size", "Field required") };
    let chk = [in_range(size, 64.0, 4096.0, "size"), in_range(q.margin.unwrap_or(0.0), 0.0, 200.0, "margin"),
               in_range(q.zoom.unwrap_or(1.0), 1.0, 64.0, "zoom"), in_range(q.ox.unwrap_or(0.0), -4096.0, 4096.0, "ox"),
               in_range(q.oy.unwrap_or(0.0), -4096.0, 4096.0, "oy")];
    for c in chk { if let Err(e) = c { return e; } }
    let Some(obs) = ctx.observer() else { return detail(StatusCode::CONFLICT, "observer location not configured") };
    let style = q.style.unwrap_or_else(|| "satellite".into());
    let Some(st) = crate::maps::style(&style) else { return detail(StatusCode::NOT_FOUND, format!("unknown map style '{style}'")) };
    let dir = crate::config::data_dir().join("map_cache");
    match crate::maps::render(&dir, &style, size as u32, obs["latitude"].as_f64().unwrap_or(0.0), obs["longitude"].as_f64().unwrap_or(0.0),
                              q.margin.unwrap_or(0.0), q.zoom.unwrap_or(1.0), q.ox.unwrap_or(0.0), q.oy.unwrap_or(0.0)).await {
        Ok(png) => ([(header::CONTENT_TYPE, "image/png".to_string()), (header::HeaderName::from_static("x-attribution"), st.attribution.to_string()),
                     (header::CACHE_CONTROL, "no-store".to_string())], png).into_response(),
        Err(e) => detail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

async fn map_tile(axum::extract::Path((style, z, x, y)): axum::extract::Path<(String, u32, u32, u32)>) -> Response {
    let ok = crate::maps::style(&style).map_or(false, |s| z <= s.max_zoom && x < (1 << z) && y < (1 << z));
    if !ok { return detail(StatusCode::NOT_FOUND, "no such tile"); }
    match crate::maps::tile(&crate::config::data_dir().join("map_cache"), &style, z, x, y).await {
        Some(b) => {
            let mt = if b.starts_with(b"\x89PNG") { "image/png" } else { "image/jpeg" };
            ([(header::CONTENT_TYPE, mt), (header::CACHE_CONTROL, "private, max-age=86400")], b).into_response()
        }
        None => detail(StatusCode::BAD_GATEWAY, "tile unavailable"),
    }
}

/// Mobile shell/UI: {"background": true|false} when the app leaves / returns to the foreground.
async fn app_state(State(ctx): S, Json(body): Json<Value>) -> Json<Value> {
    let bg = body.get("background").and_then(Value::as_bool).unwrap_or(false);
    let was = ctx.background.swap(bg, std::sync::atomic::Ordering::Relaxed);
    if was != bg {
        tracing::info!(target: "backend", "app {}", if bg { "in background: collectors slowed down" } else { "in foreground" });
        if !bg { ctx.wake.notify_waiters(); } // fresh data right away
    }
    Json(json!({"background": bg}))
}
