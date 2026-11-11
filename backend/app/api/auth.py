"""Token authentication shared by REST and WebSocket routes (constant-time compare)."""
from __future__ import annotations

import hmac

from fastapi import HTTPException, Request, WebSocket, status


def _expected(app) -> str:
    return app.state.token


def require_token(request: Request) -> None:
    auth = request.headers.get("authorization", "")
    token = auth[7:] if auth.lower().startswith("bearer ") else request.headers.get("x-token", "")
    if not token or not hmac.compare_digest(token, _expected(request.app)):
        raise HTTPException(status.HTTP_401_UNAUTHORIZED, "invalid or missing token")


def websocket_token_ok(ws: WebSocket) -> bool:
    token = ws.query_params.get("token", "")
    return bool(token) and hmac.compare_digest(token, _expected(ws.app))
