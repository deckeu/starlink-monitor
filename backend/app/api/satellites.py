"""Calculated satellite data. Everything here is quality "calculated" or "predicted" -
geometric visibility, never proof that a satellite serves the dish."""
from __future__ import annotations

import asyncio
from typing import Optional

from fastapi import APIRouter, HTTPException, Query, Request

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
