"""Async SQLite engine (WAL) with a single serialized writer.

All writes go through Database.write(), which enqueues a coroutine factory; one writer task
executes them in order. Reads use their own short sessions. On shutdown the queue is drained
so pending writes are flushed before the backend exits.
"""
from __future__ import annotations

import asyncio
import logging
from pathlib import Path
from typing import Awaitable, Callable

from sqlalchemy import event
from sqlalchemy.ext.asyncio import AsyncSession, async_sessionmaker, create_async_engine

from .models import Base

log = logging.getLogger("db")
WriteFn = Callable[[AsyncSession], Awaitable[None]]


class Database:
    def __init__(self, path: Path):
        path.parent.mkdir(parents=True, exist_ok=True)
        self.path = path
        self.engine = create_async_engine(f"sqlite+aiosqlite:///{path}")

        @event.listens_for(self.engine.sync_engine, "connect")
        def _pragmas(dbapi_conn, _rec):
            cur = dbapi_conn.cursor()
            cur.execute("PRAGMA journal_mode=WAL")
            cur.execute("PRAGMA synchronous=NORMAL")
            cur.execute("PRAGMA busy_timeout=5000")
            cur.close()

        self.session = async_sessionmaker(self.engine, expire_on_commit=False)
        self._queue: asyncio.Queue[WriteFn | None] = asyncio.Queue(10000)
        self._writer: asyncio.Task | None = None

    async def start(self) -> None:
        async with self.engine.begin() as conn:
            await conn.run_sync(Base.metadata.create_all)
        self._writer = asyncio.create_task(self._write_loop(), name="db-writer")

    def write(self, fn: WriteFn) -> None:
        try:
            self._queue.put_nowait(fn)
        except asyncio.QueueFull:
            log.error("write queue full - dropping a write")

    async def _write_loop(self) -> None:
        while True:
            fn = await self._queue.get()
            if fn is None:
                break
            try:
                async with self.session() as s:
                    await fn(s)
                    await s.commit()
            except Exception:
                log.exception("database write failed")

    async def close(self) -> None:
        if self._writer:
            await self._queue.put(None)         # flush everything queued before this
            await self._writer
        await self.engine.dispose()
