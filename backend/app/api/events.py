"""Events history + the live telemetry WebSocket."""
from __future__ import annotations

import asyncio
import time
from typing import Optional

from fastapi import APIRouter, Query, Request, WebSocket, WebSocketDisconnect

from .auth import websocket_token_ok

router = APIRouter()   # REST (token-protected by the router dependency in routes.py)
ws_router = APIRouter()


@router.get("/api/events")
async def events(request: Request, since: Optional[float] = None, until: Optional[float] = None,
                 limit: int = Query(500, ge=1, le=5000)):
    until = until or time.time()
    since = since if since is not None else until - 7 * 86400
    return {"since": since, "until": until,
            "events": await request.app.state.ctx.repo.events(since, until, limit)}


@ws_router.websocket("/ws/telemetry")
async def telemetry(ws: WebSocket):
    """Live stream. Client -> server messages: {"op": "subscribe"|"unsubscribe", "topic": "sky"}
    to opt in to high-rate feeds (see hub.OPTIONAL_TOPICS)."""
    if not websocket_token_ok(ws):
        await ws.close(code=4401)
        return
    await ws.accept()
    hub = ws.app.state.ctx.hub
    client = hub.subscribe()

    async def receive():
        while True:
            msg = await ws.receive_json()
            if isinstance(msg, dict) and msg.get("op") in ("subscribe", "unsubscribe"):
                hub.set_topic(client, str(msg.get("topic")), msg["op"] == "subscribe")

    async def send():
        for msg in list(hub.latest.values()):      # initial snapshot of every topic
            await ws.send_json(msg)
        while True:
            msg = await client.queue.get()
            await asyncio.wait_for(ws.send_json(msg), timeout=10)

    tasks = [asyncio.create_task(receive()), asyncio.create_task(send())]
    try:
        await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
    finally:
        for t in tasks:
            t.cancel()
        await asyncio.gather(*tasks, return_exceptions=True)
        hub.unsubscribe(client)
