"""Calculated satellite data. Everything here is quality "calculated" or "predicted" -
geometric visibility, never proof that a satellite serves the dish."""
from __future__ import annotations

import asyncio
import datetime as dt
import time
from typing import Optional

import numpy as np

from fastapi import APIRouter, HTTPException, Query, Request, Response

from .. import maps
from ..config import data_dir
from ..satellites import visibility

router = APIRouter()
DISCLAIMER = ("Geometric visibility from CelesTrak orbital elements; not the serving satellite "
              "and not proof of beam availability.")


def _cols(request: Request):
    c = request.app.state.ctx.collectors
    return c["celestrak"], c["positions"]


@router.get("/api/satellites/visible")
async def visible(request: Request):
    el, pos = _cols(request)
    ctx = request.app.state.ctx
    snap = pos.snap
    if snap is None:
        return {"available": False, "reason": "no orbital data yet", "elements": el.status()}
    if not snap["observer"]:
        return {"available": False, "reason": "observer location not configured",
                "location": ctx.location_status(), "elements": el.status()}
    return {"available": True, "quality": "calculated", "ts": snap["ts"], "observer": snap["observer"],
            "min_elevation": snap["min_elevation"], "satellites": pos.visible(snap),
            "elements": el.status(), "disclaimer": DISCLAIMER}


@router.get("/api/satellites/all")
async def all_sats(request: Request, limit: Optional[int] = Query(None, ge=1, le=50000), compact: bool = False):
    """Whole tracked constellation at the latest propagation instant. compact=1 returns
    parallel arrays (norad_id, latitude, longitude, altitude_km) for the globe."""
    el, pos = _cols(request)
    snap, con = pos.snap, el.constellation
    if compact:
        if snap is None or con is None:
            return {"available": False, "quality": "calculated", "ts": None}
        idx = np.where(~snap["bad"])[0][:limit]
        return {"available": True, "quality": "calculated", "ts": snap["ts"], "count": int(len(idx)),
                "norad_id": con.norad[idx].tolist(), "latitude": np.round(snap["lat"][idx], 3).tolist(),
                "longitude": np.round(snap["lon"][idx], 3).tolist(), "altitude_km": np.round(snap["alt"][idx], 1).tolist()}
    return {"available": snap is not None, "quality": "calculated", "ts": snap["ts"] if snap else None,
            "elements": el.status(), "satellites": pos.all_rows(limit)}


@router.get("/api/satellites/track")
async def sat_track(request: Request, norad_id: int, minutes_back: float = Query(30, ge=0, le=720),
                    minutes_ahead: float = Query(95, ge=0, le=720), step_s: float = Query(30, ge=5, le=600)):
    """Calculated Earth-fixed track (geodetic lat/lon/alt) of one satellite around now."""
    el, _ = _cols(request)
    con = el.constellation
    if con is None:
        raise HTTPException(503, "no orbital data yet")
    i = con.index.get(norad_id)
    if i is None:
        raise HTTPException(404, f"NORAD {norad_id} not in the loaded dataset")

    def compute():
        from skyfield.api import wgs84
        from ..satellites.propagation import timescale
        now = time.time()
        secs = np.arange(-minutes_back * 60, minutes_ahead * 60 + 1e-6, step_s)
        t = timescale().from_datetimes([dt.datetime.fromtimestamp(now + x, dt.timezone.utc) for x in secs])
        p = wgs84.geographic_position_of(con.sats[i].at(t))
        return {"norad_id": norad_id, "name": con.meta[i]["name"], "now": now,
                "quality": "predicted", "step_s": step_s,
                "samples": [[round(now + float(x), 3), round(float(a), 4), round(float(o), 4), round(float(h), 2)]
                            for x, a, o, h in zip(secs, p.latitude.degrees, p.longitude.degrees, p.elevation.km)],
                "fields": ["ts", "latitude", "longitude", "altitude_km"]}
    return await asyncio.to_thread(compute)


@router.get("/api/satellites/positions/history")
async def positions_history(request: Request, at: Optional[float] = None):
    """Stored calculated position samples (visible satellites, every persist interval) for the
    globe's time scrubber: the sample set closest to `at`, plus the available time range."""
    ctx = request.app.state.ctx
    lo, hi, n = await ctx.repo.positions_range()
    out = {"quality": "calculated", "range": {"first": lo, "last": hi, "instants": n}}
    if at is not None:
        ts, rows = await ctx.repo.positions_at(at, ctx.settings.satellite.persist_interval_seconds * 1.5)
        out.update(ts=ts, satellites=rows)
    return out


@router.get("/api/satellites/passes")
async def sat_passes(request: Request, norad_id: int, hours: float = Query(12, gt=0, le=72),
                     min_elevation: Optional[float] = Query(None, ge=0, le=89)):
    el, _ = _cols(request)
    ctx = request.app.state.ctx
    obs = ctx.observer()
    if obs is None:
        raise HTTPException(409, "observer location not configured")
    if el.constellation is None:
        raise HTTPException(503, "no orbital data yet")
    min_el = ctx.settings.satellite.minimum_elevation_degrees if min_elevation is None else min_elevation
    try:
        w = await asyncio.to_thread(visibility.passes, el.constellation, norad_id, obs, hours, min_el)
    except KeyError:
        raise HTTPException(404, f"NORAD {norad_id} not in the loaded dataset")
    return {"norad_id": norad_id, "observer": obs, "min_elevation": min_el, "hours": hours,
            "quality": "predicted", "passes": w}


@router.get("/api/map/styles")
async def map_styles():
    return {"styles": {k: {"attribution": v["attribution"], "dim": v["dim"]} for k, v in maps.STYLES.items()},
            "shell_km": maps.SHELL_KM}


@router.get("/api/map/sky")
async def map_sky(request: Request, style: str = "satellite", size: int = Query(..., ge=64, le=4096),
                  margin: float = Query(0, ge=0, le=200), zoom: float = Query(1.0, ge=1.0, le=64.0),
                  ox: float = Query(0.0, ge=-4096, le=4096), oy: float = Query(0.0, ge=-4096, le=4096)):
    """Map backdrop warped into the sky plot's projection (PNG, transparent outside the horizon).
    zoom/ox/oy = the canvas view (see maps.plot_to_ground)."""
    obs = request.app.state.ctx.observer()
    if obs is None:
        raise HTTPException(409, "observer location not configured")
    if style not in maps.STYLES:
        raise HTTPException(404, f"unknown map style {style!r}")
    png = await maps.render(data_dir() / "map_cache", style, size, obs["latitude"], obs["longitude"], margin,
                            zoom=zoom, ox=ox, oy=oy)
    return Response(png, media_type="image/png", headers={
        "X-Attribution": maps.STYLES[style]["attribution"], "Cache-Control": "no-store"})


@router.get("/api/map/tile/{style}/{z}/{x}/{y}")
async def map_tile(style: str, z: int, x: int, y: int):
    """Plain web-mercator tile through the local cache (used by the globe imagery layer)."""
    if style not in maps.STYLES or not (0 <= z <= maps.STYLES[style]["max_zoom"]) or not (
            0 <= x < 2 ** z and 0 <= y < 2 ** z):
        raise HTTPException(404, "no such tile")
    got = await maps.TileCache(data_dir() / "map_cache").get_many(style, {(z, x, y)})
    data = got.get((z, x, y))
    if data is None:
        raise HTTPException(502, "tile unavailable")
    mt = "image/png" if data[:4] == b"\x89PNG" else "image/jpeg"
    return Response(data, media_type=mt, headers={"Cache-Control": "private, max-age=86400"})
