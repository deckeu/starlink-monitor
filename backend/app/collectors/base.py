"""Collector base: independent async loop with per-source timeout, exponential backoff and
health tracking. A failing collector only affects its own source."""
from __future__ import annotations

import asyncio
import logging
import time
from typing import TYPE_CHECKING, Optional

if TYPE_CHECKING:
    from ..scheduler import Context


class Collector:
    name = "base"
    max_backoff = 300.0

    def __init__(self, ctx: "Context"):
        self.ctx = ctx
        self.log = logging.getLogger(self.name)
        self.health = {"source": self.name, "status": "starting", "last_success": None,
                       "last_attempt": None, "last_error": None, "consecutive_failures": 0,
                       "enabled": True}
        self._wake = asyncio.Event()

    # subclasses implement
    def interval(self) -> float:
        raise NotImplementedError

    def retry_interval(self) -> float:
        """First delay after a failure; doubles on each further failure up to max_backoff."""
        return self.interval()

    def timeout(self) -> float:
        return max(5.0, self.interval())

    def enabled(self) -> bool:
        return True

    async def collect(self) -> None:
        raise NotImplementedError

    async def on_failure(self, exc: BaseException) -> None:
        pass

    # -------------------------------------------------------------- loop
    def wake(self) -> None:
        """Run the next cycle now (e.g. after a settings change)."""
        self._wake.set()

    async def run(self) -> None:
        backoff = 0.0
        while True:
            if not self.enabled():
                self.health.update(status="disabled", enabled=False)
                await self._sleep(5)
                continue
            self.health["enabled"] = True
            self.health["last_attempt"] = time.time()
            try:
                await asyncio.wait_for(self.collect(), timeout=self.timeout())
                changed = self.health["status"] != "ok"
                self.health.update(status="ok", last_success=time.time(), last_error=None,
                                   consecutive_failures=0)
                if changed:
                    self.ctx.publish_health()
                backoff = 0.0
                delay = self.interval()
            except asyncio.CancelledError:
                raise
            except BaseException as e:      # noqa: BLE001 - a collector must never die
                n = self.health["consecutive_failures"] + 1
                msg = f"{type(e).__name__}: {e}"[:300] if str(e) else type(e).__name__
                first = self.health["status"] != "failing"
                self.health.update(status="failing", last_error=msg, consecutive_failures=n)
                if first:
                    self.log.warning("collector failing: %s", msg)
                    self.ctx.event(self.name, "collector", "warning", f"{self.name} collector failing: {msg}")
                    self.ctx.publish_health()
                try:
                    await self.on_failure(e)
                except Exception:
                    self.log.exception("on_failure handler")
                backoff = min(self.max_backoff, backoff * 2 if backoff else self.retry_interval())
                delay = backoff
            await self._sleep(delay)

    async def _sleep(self, seconds: float) -> None:
        self._wake.clear()
        try:
            await asyncio.wait_for(self._wake.wait(), timeout=seconds)
        except asyncio.TimeoutError:
            pass
