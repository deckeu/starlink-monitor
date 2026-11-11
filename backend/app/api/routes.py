"""Health + settings routes, and the router assembly."""
from __future__ import annotations

import json

from fastapi import APIRouter, Depends, HTTPException, Request
from pydantic import ValidationError

from ..config import VERSION, Settings, data_dir, save_user_settings, user_config_file
from . import events, satellites, telemetry
from .auth import require_token

router = APIRouter()


@router.get("/health")
async def health(request: Request):
    ctx = request.app.state.ctx
    return {"status": "ok", "version": VERSION, "uptime_s": round(__import__("time").time() - ctx.started, 1),
            "sources": ctx.health(), "location": ctx.location_status(),
            "elements": ctx.collectors["celestrak"].status(),
            "websocket_clients": ctx.hub.client_count,
            "database": str(ctx.db.path), "data_dir": str(data_dir()),
            "config_file": str(user_config_file())}


@router.get("/api/settings")
async def get_settings(request: Request):
    ctx = request.app.state.ctx
    return {"settings": ctx.settings.model_dump(), "location": ctx.location_status(),
            "config_file": str(user_config_file()),
            "dish_location": ctx.dish_location}


@router.put("/api/settings")
async def put_settings(request: Request):
    ctx = request.app.state.ctx
    try:
        body = await request.json()
        new = Settings.model_validate(_merge(ctx.settings.model_dump(), body.get("settings", body)))
    except (ValidationError, ValueError) as e:
        errs = e.errors(include_url=False) if isinstance(e, ValidationError) else [{"msg": str(e)}]
        raise HTTPException(422, json.loads(json.dumps(errs, default=str)))
    old = ctx.settings
    ctx.settings = new
    save_user_settings(new)
    ctx.repo.save_settings_snapshot(json.dumps(new.model_dump()))
    ctx.event("settings", "diagnostic", "info", "Settings updated", {"changed": _diff(old.model_dump(), new.model_dump())})
    for c in ctx.collectors.values():          # apply now instead of after the old interval
        c.wake()
    return await get_settings(request)


def _merge(base: dict, over: dict) -> dict:
    out = dict(base)
    for k, v in over.items():
        out[k] = _merge(out[k], v) if isinstance(v, dict) and isinstance(out.get(k), dict) else v
    return out


def _diff(a: dict, b: dict, prefix="") -> list[str]:
    out = []
    for k in set(a) | set(b):
        if isinstance(a.get(k), dict) and isinstance(b.get(k), dict):
            out += _diff(a[k], b[k], f"{prefix}{k}.")
        elif a.get(k) != b.get(k):
            out.append(f"{prefix}{k}")
    return sorted(out)


def build_router() -> APIRouter:
    protected = APIRouter(dependencies=[Depends(require_token)])
    for r in (router, telemetry.router, satellites.router, events.router):
        protected.include_router(r)
    top = APIRouter()
    top.include_router(protected)
    top.include_router(events.ws_router)        # WebSocket checks the token itself
    return top
