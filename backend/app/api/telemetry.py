"""Dish, network and weather telemetry routes."""
from __future__ import annotations

import time
from typing import Optional

from fastapi import APIRouter, Query, Request

router = APIRouter()


def _ctx(request: Request):
    return request.app.state.ctx


@router.get("/api/dish/status")
async def dish_status(request: Request):
    ctx = _ctx(request)
    dish = ctx.collectors["dish"]
    latest = ctx.state.get("dish")
    return {"connected": dish.connected, "target": dish.target(), "health": dict(dish.health),
            "status_adapter": dict(dish.status_health),
            "last_poll": latest["ts"] if latest else None,
            "raw": dish.raw}           # latest raw responses, per adapter, for source transparency


@router.get("/api/dish/metrics")
async def dish_metrics(request: Request):
    latest = _ctx(request).state.get("dish")
    return latest or {"ts": None, "metrics": {}}


@router.get("/api/dish/history")
async def dish_history(request: Request, metric: Optional[str] = None,
                       since: Optional[float] = None, until: Optional[float] = None,
                       limit: int = Query(5000, ge=1, le=50000)):
    until = until or time.time()
    since = since if since is not None else until - 3600
    return {"since": since, "until": until,
            "samples": await _ctx(request).repo.metric_history("dish", metric, since, until, limit)}


@router.get("/api/network/metrics")
async def network_metrics(request: Request):
    return _ctx(request).state.get("network") or {"ts": None, "metrics": {}}


@router.get("/api/network/history")
async def network_history(request: Request, metric: Optional[str] = None,
                          since: Optional[float] = None, until: Optional[float] = None,
                          limit: int = Query(5000, ge=1, le=50000)):
    until = until or time.time()
    since = since if since is not None else until - 3600
    return {"since": since, "until": until,
            "samples": await _ctx(request).repo.metric_history("network", metric, since, until, limit)}


@router.get("/api/weather/current")
async def weather_current(request: Request):
    return _ctx(request).state.get("weather") or {"ts": None, "metrics": {}}
