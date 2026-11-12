"""Dish alignment history and update-notification routes."""
from __future__ import annotations

import time
from typing import Optional

from fastapi import APIRouter, Query, Request

router = APIRouter()


@router.get("/api/alignment/latest")
async def alignment_latest(request: Request):
    return request.app.state.ctx.state.get("alignment") or {"ts": None, "quality": "unavailable",
                                                             "reason": "no alignment sample yet"}


@router.get("/api/alignment/history")
async def alignment_history(request: Request, since: Optional[float] = None, until: Optional[float] = None,
                            hours: Optional[float] = Query(None, gt=0, le=24 * 3650),
                            max_points: int = Query(600, ge=10, le=5000)):
    """Observed dish aim, averaged into at most max_points buckets. hours=None + since=None
    means the whole stored history."""
    repo = request.app.state.ctx.repo
    until = until or time.time()
    if since is None:
        if hours is not None:
            since = until - hours * 3600
        else:
            first = (await repo.alignment_history(0, until, 10))["first"]
            since = first if first is not None else until - 3600
    out = await repo.alignment_history(since, until, max_points)
    out.update(quality="observed", source="dish.get_status (unofficial)")
    return out


@router.get("/api/notifications/status")
async def notifications_status(request: Request):
    """Current firmware-update outlook as seen by the notifier (for the UI)."""
    ctx = request.app.state.ctx
    st = dict(ctx.updates.st)
    return {"settings": ctx.settings.notifications.model_dump(), "state": st}


@router.get("/api/update/pending")
async def update_pending(request: Request):
    """Compact firmware-update outlook (polled by the tray icon)."""
    from ..notify import PENDING, fmt_when
    o = request.app.state.ctx.state.get("update")
    if not o:
        return {"known": False, "pending": False}
    pending = o.get("state") in PENDING
    at = o.get("reboot_at")
    return {"known": True, "pending": pending, "state": o.get("state"), "reboot_at": at,
            "reboot_source": o.get("reboot_source"),
            "label": (f"Update pending - reboot {'at' if o.get('reboot_source') == 'scheduled' else 'around'} "
                      f"{fmt_when(at)}" if pending and at else "Update pending" if pending else "No update pending")}


@router.post("/api/notifications/test")
async def notifications_test(request: Request):
    ctx = request.app.state.ctx
    rec = ctx.notifier.send("Starlink Monitor test notification",
                            "This is how firmware-update alerts will look. Real alerts are sent when the dish "
                            "downloads an update and again before it restarts.", True, "test")
    return {"queued": True, "channels": "desktop" + (" + ntfy" if ctx.settings.notifications.ntfy_topic else ""),
            "ts": rec["ts"]}
