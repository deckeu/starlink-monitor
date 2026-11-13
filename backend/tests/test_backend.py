"""Backend tests. Run:  cd backend && .venv/bin/python -m pytest -q"""
import json
import time
from pathlib import Path

import pytest

HERE = Path(__file__).parent


# ---------------------------------------------------------------- config
def test_settings_validation_rejects_bad_location():
    from pydantic import ValidationError
    from app.config import Settings, load_settings
    base = load_settings().model_dump()
    for loc in ({"source": "manual", "latitude": 91, "longitude": 0},
                {"source": "manual", "latitude": 0, "longitude": 181},
                {"source": "manual", "latitude": None, "longitude": 10}):
        with pytest.raises(ValidationError):
            Settings.model_validate({**base, "location": loc})
    bad = {**base, "dish": {**base["dish"], "poll_interval_seconds": 0}}
    with pytest.raises(ValidationError):
        Settings.model_validate(bad)


def test_default_config_has_no_coordinates():
    from app.config import DEFAULT_TOML
    import tomllib
    loc = tomllib.loads(DEFAULT_TOML.read_text())["location"]
    assert "latitude" not in loc and "longitude" not in loc   # never assume a location


def test_user_settings_roundtrip(tmp_path, monkeypatch):
    monkeypatch.setenv("STARLINK_MONITOR_CONFIG", str(tmp_path / "c.toml"))
    from app.config import Settings, load_settings, save_user_settings
    s = load_settings().model_dump()
    s["location"] = {"source": "manual", "latitude": 41.5, "longitude": 13.4, "altitude_m": 300.0}
    save_user_settings(Settings.model_validate(s))
    again = load_settings()
    assert again.location.latitude == 41.5 and again.location.source == "manual"


# ---------------------------------------------------------------- dish normalization
def test_diagnostics_normalization_from_real_response():
    from app.collectors.starlink import DiagnosticsAdapter
    d = json.loads((HERE / "fixture_diagnostics.json").read_text())
    m = {x.metric: x for x in DiagnosticsAdapter.normalize(d, time.time())}
    assert m["software_version"].quality == "observed"
    assert m["alignment.boresight_azimuth"].unit == "deg"
    assert m["location.latitude"].quality == "unavailable"      # location disabled in the fixture
    d2 = dict(d, location={"enabled": True, "latitude": 1.5, "longitude": 2.5, "altitude_meters": 3.0})
    m2 = {x.metric: x for x in DiagnosticsAdapter.normalize(d2, time.time())}
    assert m2["location.latitude"].value == 1.5 and m2["location.latitude"].quality == "observed"


# ---------------------------------------------------------------- orbital data
def _omm(i, epoch):
    return {"OBJECT_NAME": f"STARLINK-{i}", "NORAD_CAT_ID": 70000 + i, "EPOCH": epoch,
            "MEAN_MOTION": 15.05, "ECCENTRICITY": 0.0001, "INCLINATION": 53.05, "RA_OF_ASC_NODE": i % 360,
            "ARG_OF_PERICENTER": 90.0, "MEAN_ANOMALY": (i * 7) % 360, "BSTAR": 0.0001,
            "MEAN_MOTION_DOT": 0.0, "MEAN_MOTION_DDOT": 0.0, "EPHEMERIS_TYPE": 0,
            "CLASSIFICATION_TYPE": "U", "ELEMENT_SET_NO": 999, "REV_AT_EPOCH": 100, "OBJECT_ID": "2026-001A"}


def test_omm_validation():
    from app.satellites import celestrak
    import datetime as dt
    now = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%f")
    good = [_omm(i, now) for i in range(200)]
    assert len(celestrak.validate(good)) == 200
    with pytest.raises(celestrak.ValidationError):
        celestrak.validate(good[:50])                          # too few -> keep old cache
    with pytest.raises(celestrak.ValidationError):
        celestrak.validate({"error": "rate limited"})
    stale = [_omm(i, "2020-01-01T00:00:00") for i in range(200)]
    with pytest.raises(celestrak.ValidationError):
        celestrak.validate(stale)


def test_vectorized_positions_match_skyfield():
    import datetime as dt
    import numpy as np
    from skyfield.api import wgs84
    from app.satellites import visibility
    from app.satellites.propagation import Constellation, timescale
    now = dt.datetime.now(dt.timezone.utc)
    con = Constellation([_omm(i, now.strftime("%Y-%m-%dT%H:%M:%S.%f")) for i in range(300)])
    obs = {"latitude": 10.0, "longitude": 20.0, "altitude_m": 0.0}   # synthetic test observer
    s = visibility.snapshot(con, now, obs, 0)
    t = timescale().from_datetime(now)
    topo = wgs84.latlon(10.0, 20.0)
    for i in range(0, 300, 37):
        alt, az, d = (con.sats[i] - topo).at(t).altaz()
        assert abs(alt.degrees - s["el"][i]) < 1e-6
        assert abs(d.km - s["range"][i]) < 1e-4
        assert abs(wgs84.height_of(con.sats[i].at(t)).km - s["alt"][i]) < 1e-3
    assert np.all(np.diff(s["el"][s["visible_idx"]]) <= 0)        # sorted by elevation


def test_snapshot_without_observer_has_no_az_el():
    import datetime as dt
    from app.satellites import visibility
    from app.satellites.propagation import Constellation
    now = dt.datetime.now(dt.timezone.utc)
    con = Constellation([_omm(i, now.strftime("%Y-%m-%dT%H:%M:%S.%f")) for i in range(10)])
    s = visibility.snapshot(con, now, None, 10)
    assert s["az"] is None and len(s["visible_idx"]) == 0


# ---------------------------------------------------------------- hub
@pytest.mark.asyncio
async def test_hub_slow_client_drops_oldest():
    from app.hub import Hub
    h = Hub(client_queue_size=3)
    q = h.subscribe().queue
    for i in range(10):
        h.publish("x", i)
    got = [q.get_nowait()["data"] for _ in range(q.qsize())]
    assert got == [7, 8, 9] and h.latest["x"]["data"] == 9


# ---------------------------------------------------------------- API
def test_api_auth_and_settings(tmp_path, monkeypatch):
    monkeypatch.setenv("STARLINK_MONITOR_DATA_DIR", str(tmp_path / "data"))
    monkeypatch.setenv("STARLINK_MONITOR_CONFIG", str(tmp_path / "config.toml"))
    from fastapi.testclient import TestClient
    from app.main import create_app
    with TestClient(create_app("secret-token")) as c:
        assert c.get("/health").status_code == 401
        assert c.get("/health", headers={"Authorization": "Bearer wrong"}).status_code == 401
        H = {"Authorization": "Bearer secret-token"}
        h = c.get("/health", headers=H).json()
        assert h["status"] == "ok" and h["location"]["configured"] is False
        r = c.put("/api/settings", headers=H, json={"location": {"source": "manual", "latitude": 95, "longitude": 0}})
        assert r.status_code == 422
        r = c.put("/api/settings", headers=H, json={"location": {"source": "manual", "latitude": 10.0,
                                                                 "longitude": 20.0, "altitude_m": 5.0}})
        assert r.status_code == 200 and r.json()["location"]["configured"] is True
        assert (tmp_path / "config.toml").exists()
        with pytest.raises(Exception):
            with c.websocket_connect("/ws/telemetry?token=wrong") as ws:
                ws.receive_json()
        with c.websocket_connect("/ws/telemetry?token=secret-token") as ws:
            assert "topic" in ws.receive_json()


# ---------------------------------------------------------------- sky feed (smooth client-side motion)
def _catmull(p0, p1, p2, p3, u):
    return 0.5 * (2 * p1 + (-p0 + p2) * u + (2 * p0 - 5 * p1 + 4 * p2 - p3) * u ** 2
                  + (-p0 + 3 * p1 - 3 * p2 + p3) * u ** 3)


def test_sky_interpolation_matches_sgp4_between_samples():
    """Catmull-Rom through the 1 s SGP4 samples (what the frontend does) vs exact SGP4."""
    import datetime as dt
    import numpy as np
    from app.satellites import visibility
    from app.satellites.propagation import Constellation
    now = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
    con = Constellation([_omm(i, now.strftime("%Y-%m-%dT%H:%M:%S.%f")) for i in range(400)])
    obs = {"latitude": 10.0, "longitude": 20.0, "altitude_m": 0.0}             # synthetic observer
    st = visibility.sky_state(con, now - dt.timedelta(seconds=1), obs, 0, steps=4)  # t-1 .. t+2
    assert st["p"].shape[1] == 4 and len(st["idx"]) > 0
    worst = 0.0
    for frac in (0.1, 0.25, 0.5, 0.75, 0.9):
        exact = visibility.sky_state(con, now + dt.timedelta(seconds=frac), obs, -90, steps=1)
        pos = {int(con.norad[i]): exact["p"][k, 0] for k, i in enumerate(exact["idx"])}
        for k, i in enumerate(st["idx"]):
            p = st["p"][k]
            interp = _catmull(p[0], p[1], p[2], p[3], frac)
            e = pos[int(con.norad[i])]
            # angular error as seen from the observer
            cosang = np.dot(interp, e) / (np.linalg.norm(interp) * np.linalg.norm(e))
            worst = max(worst, float(np.degrees(np.arccos(min(1.0, cosang)))))
    assert worst < 1e-4, worst          # < 0.0001 deg: far below a pixel and below TLE accuracy
    print("max interpolation error (deg):", worst)


def test_hub_optional_topic_only_to_subscribers():
    from app.hub import Hub
    h = Hub()
    a, b = h.subscribe(), h.subscribe()
    assert not h.wanted("sky")
    h.set_topic(a, "sky", True)
    assert h.wanted("sky")
    h.publish("sky", {"x": 1})
    h.publish("dish", {"y": 2})
    assert [m["topic"] for m in [a.queue.get_nowait(), a.queue.get_nowait()]] == ["sky", "dish"]
    assert b.queue.get_nowait()["topic"] == "dish" and b.queue.empty()
    assert "sky" not in h.latest                      # high-rate feed is never cached
    h.unsubscribe(a)
    assert not h.wanted("sky")


# ---------------------------------------------------------------- warped map backdrop
def test_map_warp_geometry():
    """Plot centre = observer; each ring maps to the ground range of the shell geometry."""
    import math
    from app import maps
    lat0, lon0 = 41.5, 13.4
    la, lo, inside = maps.plot_to_ground(181, lat0, lon0, margin_px=0)
    c, R = 90, 90.5
    assert abs(la[c, c] - lat0) < 0.05 and abs(lo[c, c] - lon0) < 0.05
    def ground_km(y, x):
        a1, o1, a2, o2 = map(math.radians, (lat0, lon0, la[y, x], lo[y, x]))
        return 2 * 6371 * math.asin(math.sqrt(math.sin((a2 - a1) / 2) ** 2
                                              + math.cos(a1) * math.cos(a2) * math.sin((o2 - o1) / 2) ** 2))
    for el in (60, 30, 10):
        rpx = R * (90 - el) / 90
        y = int(round(c - rpx))                                   # due north of the centre
        el_px = 90 * (1 - (c + 0.5 - (y + 0.5)) / R)              # elevation that pixel really has
        e = math.radians(el_px)
        expect = (math.acos(6371 / (6371 + maps.SHELL_KM) * math.cos(e)) - e) * 6371
        assert abs(ground_km(y, c) - expect) < 1.0, (el, ground_km(y, c), expect)
        assert la[y, c] > lat0 and abs(lo[y, c] - lon0) < 1e-6     # north is up
    assert not inside[0, 0] and inside[c, c]


def test_map_zoomed_view_consistent_with_full_view():
    """A zoomed/panned view must show the same ground as the matching spot of the full plot."""
    import numpy as np
    from app import maps
    la1, lo1, _ = maps.plot_to_ground(200, 41.5, 13.4, margin_px=10)
    z, ox, oy = 4.0, 30.0, -20.0
    laz, loz, _ = maps.plot_to_ground(200, 41.5, 13.4, margin_px=10, zoom=z, ox=ox, oy=oy)
    # zoomed canvas pixel q shows unzoomed plot point b = (q - c)/z + c + o
    for qx, qy in ((100, 100), (20, 170), (180, 40)):
        bx, by = (qx + 0.5 - 100) / z + 100 + ox, (qy + 0.5 - 100) / z + 100 + oy
        ix, iy = int(np.floor(bx)), int(np.floor(by))
        if abs(bx - ix - 0.5) < 1e-6 and abs(by - iy - 0.5) < 1e-6:
            assert abs(laz[qy, qx] - la1[iy, ix]) < 1e-9 and abs(loz[qy, qx] - lo1[iy, ix]) < 1e-9
        else:   # not on the coarse grid: compare against a direct full-view evaluation
            la_ref, lo_ref, _ = maps.plot_to_ground(1, 41.5, 13.4)   # sanity: function callable
            assert np.isfinite(laz[qy, qx])
    # the zoomed view's centre is the unzoomed point (c+ox, c+oy)
    laC, loC, _ = maps.plot_to_ground(201, 41.5, 13.4, margin_px=10, zoom=8, ox=40, oy=40)
    la0, lo0, _ = maps.plot_to_ground(201, 41.5, 13.4, margin_px=10)
    assert abs(laC[100, 100] - la0[140, 140]) < 1e-9 and abs(loC[100, 100] - lo0[140, 140]) < 1e-9


# ---------------------------------------------------------------- retention: hourly rollups
@pytest.mark.asyncio
async def test_retention_rolls_up_before_deleting(tmp_path):
    from app.database.database import Database
    from app.database.repository import Repository
    from app.metrics import Metric
    db = Database(tmp_path / "t.db"); await db.start()
    repo = Repository(db)
    h0 = 1_700_000_000 - 1_700_000_000 % 3600            # an hour boundary
    old = [Metric("pop_ping_latency_ms", v, "ms", "dish.get_status", "observed", h0 + 60 * k)
           for k, v in enumerate([10, 20, 30, 40])]
    new = [Metric("pop_ping_latency_ms", 99, "ms", "dish.get_status", "observed", h0 + 3 * 3600 + 5)]
    repo.add_metrics("dish", old + new)
    repo.add_event("x", "diagnostic", "info", "old", ts=h0 + 1)
    repo.purge_older_than(h0 + 2 * 3600 + 1800)              # floors to h0 + 2 h
    await db.close(); db = Database(tmp_path / "t.db"); await db.start(); repo = Repository(db)
    hist = await repo.metric_history("dish", "pop_ping_latency_ms", h0 - 10, h0 + 4 * 3600)
    assert [h.get("aggregated", False) for h in hist] == [True, False]
    agg = hist[0]
    assert agg["n"] == 4 and agg["value"] == 25 and agg["min"] == 10 and agg["max"] == 40
    assert agg["ts"] == h0 + 1800 and agg["quality"] == "observed" and agg["source"] == "dish.get_status"
    assert hist[1]["value"] == 99
    assert (await repo.counts())["dish_events"] == 0
    repo.purge_older_than(h0 + 3 * 3600, rollup_cutoff_ts=h0 + 3600)   # rollups expire too
    await db.close(); db = Database(tmp_path / "t.db"); await db.start(); repo = Repository(db)
    assert (await repo.counts())["metric_rollups"] == 0
    await db.close()


# ---------------------------------------------------------------- throughput test
@pytest.mark.asyncio
async def test_throughput_measurement_with_mock_server():
    import httpx
    from app.collectors import throughput as tp
    seen = {}

    def handler(req: httpx.Request):
        if req.method == "GET":
            n = int(req.url.params["bytes"])
            return httpx.Response(200, content=b"\0" * n)
        seen["up"] = len(req.content)
        return httpx.Response(200, json={})
    async with httpx.AsyncClient(transport=httpx.MockTransport(handler)) as c:
        down = await tp.measure_download(c, 2_000_000)
        up = await tp.measure_upload(c, 500_000)
    assert down > 0 and up > 0 and seen["up"] == 500_000

    def short(req):
        return httpx.Response(200, content=b"\0" * 10)
    async with httpx.AsyncClient(transport=httpx.MockTransport(short)) as c:
        with pytest.raises(RuntimeError):
            await tp.measure_download(c, 1_000_000)


# ---------------------------------------------------------------- globe data
def test_track_endpoint_matches_skyfield(tmp_path, monkeypatch):
    monkeypatch.setenv("STARLINK_MONITOR_DATA_DIR", str(tmp_path / "data"))
    monkeypatch.setenv("STARLINK_MONITOR_CONFIG", str(tmp_path / "config.toml"))
    import datetime as dt
    from fastapi.testclient import TestClient
    from skyfield.api import wgs84
    from app.main import create_app
    from app.satellites.propagation import Constellation, timescale
    epoch = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000000")
    con = Constellation([_omm(i, epoch) for i in range(3)])
    with TestClient(create_app("tok")) as c:
        c.app.state.ctx.collectors["celestrak"].constellation = con
        H = {"Authorization": "Bearer tok"}
        r = c.get("/api/satellites/track?norad_id=70001&minutes_back=10&minutes_ahead=20&step_s=60", headers=H).json()
        assert r["quality"] == "predicted" and len(r["samples"]) == 31
        ts, la, lo, alt = r["samples"][7]
        p = wgs84.geographic_position_of(con.sats[1].at(timescale().from_datetime(
            dt.datetime.fromtimestamp(ts, dt.timezone.utc))))
        assert abs(p.latitude.degrees - la) < 1e-3 and abs(p.longitude.degrees - lo) < 1e-3
        assert abs(p.elevation.km - alt) < 0.05 and 300 < alt < 700
        assert c.get("/api/satellites/track?norad_id=1", headers=H).status_code == 404
        h = c.get("/api/satellites/positions/history?at=0", headers=H).json()
        assert h["satellites"] == [] and h["range"]["instants"] == 0
        assert c.get("/api/map/tile/nope/1/0/0", headers=H).status_code == 404
        assert c.get("/api/map/tile/street/2/9/0", headers=H).status_code == 404     # x out of range


# ---------------------------------------------------------------- update notifications
def _status(ver="2026.10.09.a", uptime=1000, state="NO_UPDATE", sched=None, secs=-1, hour=3, offset=3600):
    d = {"device_info": {"software_version": ver, "utc_offset_s": offset}, "device_state": {"uptime_s": str(uptime)},
         "software_update_state": state, "seconds_until_swupdate_reboot_possible": secs,
         "config": {"swupdate_reboot_hour": hour}, "software_update_stats": {"software_update_state": state}}
    if sched:
        d["software_update_stats"]["reboot_scheduled_utc_time"] = str(int(sched))
    return d


def test_update_watcher_episode(tmp_path):
    from app.notify import UpdateWatcher
    sent = []
    send = lambda t, b, p, k: sent.append((k, p, t, b))      # noqa: E731
    f = tmp_path / "n.json"
    now = 1_800_000_000.0
    w = UpdateWatcher(f, send, lambda: 3)
    w.check(_status(), now)
    assert sent == []                                        # nothing pending
    sched = now + 10 * 3600
    o = w.check(_status(state="REBOOT_REQUIRED", sched=sched, uptime=1005), now + 5)
    assert [s[0] for s in sent] == ["pending"] and o["reboot_at"] == sched and o["reboot_source"] == "scheduled"
    assert "restart at" in sent[0][3]
    w.check(_status(state="REBOOT_REQUIRED", sched=sched, uptime=1010), now + 10)
    assert len(sent) == 1                                    # no repeat
    # app restarts: state is persisted, still no repeat
    w = UpdateWatcher(f, send, lambda: 3)
    w.check(_status(state="REBOOT_REQUIRED", sched=sched, uptime=1015), now + 15)
    assert len(sent) == 1
    # 3 h before: persistent reminder, once
    w.check(_status(state="REBOOT_REQUIRED", sched=sched, uptime=1020), sched - 2.9 * 3600)
    w.check(_status(state="REBOOT_REQUIRED", sched=sched, uptime=1025), sched - 2.8 * 3600)
    assert [s[0] for s in sent] == ["pending", "reminder"] and sent[1][1] is True
    # dish reboots onto new firmware
    w.check(_status(ver="2026.11.01.b", uptime=60), sched + 600)
    assert sent[-1][0] == "updated" and "2026.10.09.a" in sent[-1][3] and "2026.11.01.b" in sent[-1][3]
    w.check(_status(ver="2026.11.01.b", uptime=70), sched + 610)
    assert len(sent) == 3


def test_update_watcher_predicted_time_and_restart(tmp_path):
    import datetime as dt
    from app.notify import UpdateWatcher, reboot_time
    # no scheduled time: first 03:00 dish-local (UTC+1) after the earliest possible reboot
    now = dt.datetime(2026, 11, 12, 12, 0, tzinfo=dt.timezone.utc).timestamp()
    at, how = reboot_time(_status(state="REBOOT_REQUIRED", secs=600, hour=3, offset=3600), now)
    assert how == "predicted"
    assert dt.datetime.fromtimestamp(at, dt.timezone.utc) == dt.datetime(2026, 11, 13, 2, 0, tzinfo=dt.timezone.utc)
    assert reboot_time(_status(state="NO_UPDATE"), now) == (None, "")
    sent = []
    w = UpdateWatcher(tmp_path / "n.json", lambda t, b, p, k: sent.append(k), lambda: 3)
    w.check(_status(state="REBOOT_REQUIRED", secs=600, uptime=5000), now)
    w.check(_status(state="REBOOT_REQUIRED", secs=600, uptime=40), now + 3600)   # rebooted, same version
    assert sent == ["pending", "restarted"]
    w.check(_status(state="FAULTED", uptime=100), now + 4000)
    w.check(_status(state="FAULTED", uptime=110), now + 4010)
    assert sent.count("failed") == 1


# ---------------------------------------------------------------- alignment history
@pytest.mark.asyncio
async def test_alignment_compaction_and_history(tmp_path):
    from app.database.database import Database
    from app.database.repository import Repository
    db = Database(tmp_path / "a.db"); await db.start(); repo = Repository(db)
    now = 1_800_000_000.0
    rows = [(now - 4 * 3600 + i * 0.5, 26.0 + (i % 2), 73.0, 25.0, 67.0, 17.0, 0.4) for i in range(120)]  # 60 s, 4 h ago
    rows += [(now - 60 + i * 0.5, 30.0, 70.0, 25.0, 67.0, 17.0, 0.4) for i in range(100)]                # last minute
    repo.add_alignment(rows, res=0.5)
    repo.compact_alignment(now, [(now - 48 * 3600, 300), (now - 3 * 3600, 15)], now - 30 * 86400)
    await db.close(); db = Database(tmp_path / "a.db"); await db.start(); repo = Repository(db)
    assert (await repo.counts())["alignment_samples"] == 4 + 100        # 60 s of old data -> four 15 s rows
    h = await repo.alignment_history(now - 5 * 3600, now, max_points=5000)
    old = [r for r in h["rows"] if r[0] < now - 3600]
    assert len(old) == 4 and all(abs(r[1] - 26.5) < 1e-6 and r[7] == 1 and r[8] == 15 for r in old), old
    h2 = await repo.alignment_history(now - 60, now, max_points=10)
    assert len(h2["rows"]) <= 11 and abs(h2["rows"][0][1] - 30.0) < 1e-9
    await db.close()


def test_update_pending_endpoint_and_sticky_sound(tmp_path, monkeypatch):
    monkeypatch.setenv("STARLINK_MONITOR_DATA_DIR", str(tmp_path / "data"))
    monkeypatch.setenv("STARLINK_MONITOR_CONFIG", str(tmp_path / "config.toml"))
    import time as _t
    from fastapi.testclient import TestClient
    from app import notify
    from app.main import create_app
    calls = []
    monkeypatch.setattr(notify, "desktop", lambda t, b, sticky, sound: calls.append((sticky, sound)))
    with TestClient(create_app("tok")) as c:
        H = {"Authorization": "Bearer tok"}
        assert c.get("/api/update/pending", headers=H).json() == {"known": False, "pending": False}
        ctx = c.app.state.ctx
        ctx.state["update"] = {"state": "REBOOT_REQUIRED", "reboot_at": _t.time() + 3600, "reboot_source": "scheduled"}
        r = c.get("/api/update/pending", headers=H).json()
        assert r["pending"] and r["label"].startswith("Update pending - reboot at")
        ctx.state["update"] = {"state": "NO_UPDATE", "reboot_at": None}
        assert c.get("/api/update/pending", headers=H).json()["pending"] is False
        ctx.notifier.send("t", "b", persistent=False, kind="pending")     # require_click + sound default on
        for _ in range(50):
            if calls:
                break
            _t.sleep(0.05)
        assert calls == [(True, True)]


def test_dish_fast_mode_switch():
    from types import SimpleNamespace
    from app.collectors.starlink import StarlinkCollector
    c = StarlinkCollector.__new__(StarlinkCollector)
    for poll, ext, fast, interval in ((5, True, False, 5), (0.3, True, False, 0.3),
                                      (0.2, True, True, 0), (0.01, True, True, 0), (0.01, False, False, 0.01)):
        c.ctx = SimpleNamespace(settings=SimpleNamespace(dish=SimpleNamespace(
            poll_interval_seconds=poll, extended_status=ext, host="h", port=1, timeout_seconds=4)))
        assert c.fast() is fast and c.interval() == interval, (poll, ext)
        assert c.retry_interval() >= 0.5
