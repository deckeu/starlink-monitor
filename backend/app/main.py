"""FastAPI application factory with lifespan-managed database + collectors."""
from __future__ import annotations

import logging
from contextlib import asynccontextmanager

from fastapi import FastAPI
from fastapi.middleware.cors import CORSMiddleware

from .api.routes import build_router
from .config import VERSION, data_dir, load_settings
from .database.database import Database
from .scheduler import Context, Scheduler

# Origins the Tauri webview / Vite dev server use. The token is still required on every request.
ALLOWED_ORIGINS = ["tauri://localhost", "http://tauri.localhost", "https://tauri.localhost",
                   "http://localhost:1420", "http://127.0.0.1:1420"]


def create_app(token: str) -> FastAPI:
    @asynccontextmanager
    async def lifespan(app: FastAPI):
        settings = load_settings()
        db = Database(data_dir() / "starlink-monitor.db")
        await db.start()
        ctx = Context(settings, db)
        sched = Scheduler(ctx)
        app.state.ctx = ctx
        await sched.start()
        logging.getLogger("backend").info("ready")
        try:
            yield
        finally:
            await sched.stop()
            await db.close()                       # flushes pending writes
            logging.getLogger("backend").info("stopped cleanly")

    app = FastAPI(title="Starlink Monitor backend", version=VERSION, lifespan=lifespan,
                  docs_url=None, redoc_url=None, openapi_url=None)
    app.state.token = token
    app.add_middleware(CORSMiddleware, allow_origins=ALLOWED_ORIGINS, allow_methods=["GET", "PUT", "POST"],
                       allow_headers=["authorization", "content-type"])
    app.include_router(build_router())
    return app
