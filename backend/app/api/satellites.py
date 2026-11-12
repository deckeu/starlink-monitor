"""Calculated satellite data. Everything here is quality "calculated" or "predicted" -
geometric visibility, never proof that a satellite serves the dish."""
from __future__ import annotations

import asyncio
from typing import Optional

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
async def all_sats(request: Request, limit: Optional[int] = Query(None, ge=1, le=50000)):
    el, pos = _cols(request)
    snap = pos.snap
    return {"available": snap is not None, "quality": "calculated", "ts": snap["ts"] if snap else None,
            "elements": el.status(), "satellites": pos.all_rows(limit)}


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
