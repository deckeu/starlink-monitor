"""Shared context + all collector tasks.

Every source runs as its own asyncio task (collectors/base.py) so dish polling, orbital
propagation, network probes and weather never block each other.
"""
from __future__ import annotations

import asyncio
import datetime as dt
import json
import logging
import time
from typing import Any, Optional

import numpy as np

from .collectors.alignment import AlignmentCollector, CalibrationFeed
from .collectors.base import Collector
from .collectors.network import NetworkCollector
from .collectors.starlink import StarlinkCollector
from .collectors.throughput import ThroughputCollector
from .collectors.weather import WeatherCollector
from .config import Settings, data_dir
from .database.database import Database
from .database.repository import Repository
from .hub import Hub
from .metrics import Metric
from .notify import Notifier, UpdateWatcher
from .satellites import celestrak, visibility
from .satellites.propagation import Constellation

log = logging.getLogger("scheduler")


class Context:
    def __init__(self, settings: Settings, db: Database):
        self.settings = settings
        self.db = db
        self.repo = Repository(db)
        self.hub = Hub()
        self.state: dict[str, Any] = {}
        self.dish_location: Optional[dict] = None
        self.collectors: dict[str, Collector] = {}
        self.started = time.time()
        self.notifier = Notifier(lambda: self.settings.notifications, self._notified)
        self.updates = UpdateWatcher(data_dir() / "update_notifications.json",
                                     lambda title, body, persistent, kind: self.notifier.send(title, body, persistent, kind),
                                     lambda: self.settings.notifications.reboot_reminder_hours)

    def _notified(self, rec: dict):
        """Called from the notifier thread: record the notification as an event."""
        sev = "warning" if rec["persistent"] else "info"
        loop = getattr(self, "loop", None)
        if loop is not None:
            loop.call_soon_threadsafe(self.event, "notifications", "notification", sev,
                                      f"{rec['title']} - {rec['body']}", {"kind": rec["kind"], "channels": rec["channels"]})

    # ---------------------------------------------------------- events
    def event(self, source: str, kind: str, severity: str, message: str, data: Optional[dict] = None):
        ev = self.repo.add_event(source, kind, severity, message, data)
        self.hub.publish("event", ev, keep=False)
        log.info("event %s/%s %s: %s", source, kind, severity, message)

    def publish_health(self):
        self.hub.publish("health", self.health())

    def health(self) -> dict:
        out = {name: dict(c.health) for name, c in self.collectors.items()}
        dish = self.collectors.get("dish")
        if dish is not None:
            out["dish"]["status_adapter"] = dict(dish.status_health)
        return out

    # ---------------------------------------------------------- observer location
    def on_dish_location(self, metrics: list[Metric]):
        m = {x.metric: x for x in metrics}
        lat, lon = m.get("location.latitude"), m.get("location.longitude")
        if lat and lon and lat.quality == "observed" and lat.value is not None:
            alt = m.get("location.altitude")
            new = {"latitude": float(lat.value), "longitude": float(lon.value),
                   "altitude_m": float(alt.value) if alt and alt.value is not None else 0.0,
                   "source": "dish_gps", "ts": lat.ts}
            if self.dish_location is None and self.settings.location.source == "dish":
                self.event("location", "diagnostic", "info",
                           f"Observer location from dish GPS: {new['latitude']:.4f}, {new['longitude']:.4f}")
                self._location_changed()
            self.dish_location = new
        elif self.dish_location is not None:
            self.dish_location = None
            if self.settings.location.source == "dish":
                self.event("location", "diagnostic", "warning", "Dish GPS location no longer available")
                self._location_changed()

    def observer(self) -> Optional[dict]:
        loc = self.settings.location
        if loc.source == "manual":
            if loc.latitude is None or loc.longitude is None:
                return None
            return {"latitude": loc.latitude, "longitude": loc.longitude,
                    "altitude_m": loc.altitude_m or 0.0, "source": "manual"}
        return self.dish_location

    def location_status(self) -> dict:
        obs = self.observer()
        if obs:
            return {"configured": True, **obs}
        why = ("manual coordinates incomplete" if self.settings.location.source == "manual"
               else "waiting for the dish GPS fix - enable local location access in the Starlink app")
        return {"configured": False, "source": self.settings.location.source, "reason": why}

    def _location_changed(self):
        for name in ("positions", "weather"):
            if name in self.collectors:
                self.collectors[name].wake()


# ---------------------------------------------------------------- satellites
class ElementsCollector(Collector):
    """Downloads/validates CelesTrak OMM; never discards the last good dataset."""
    name = "celestrak"
    RATE_LIMIT_BACKOFF = 2 * 3600

    def __init__(self, ctx: Context):
        super().__init__(ctx)
        self.constellation: Optional[Constellation] = None
        self.source: Optional[str] = None
        self.retrieved: Optional[float] = None
        self._next_ok = 0.0
        self.last_error: Optional[str] = None

    max_backoff = 3600.0

    def refresh_seconds(self):
        return self.ctx.settings.satellite.refresh_interval_hours * 3600

    def interval(self):
        return 600              # check every 10 min; download only when the data is due

    def retry_interval(self):
        return 300

    def timeout(self):
        return 180

    async def load_cached(self):
        recs, src, ts = celestrak.load_cache(data_dir())
        if not recs:
            recs, src, ts = await self.ctx.repo.load_elements()
        if recs:
            self._install(recs, src, ts, cached=True)

    def _install(self, recs, src, ts, cached=False):
        self.constellation = Constellation(recs)
        self.source, self.retrieved = src, ts
        self.ctx.hub.publish("elements", self.status())
        if "positions" in self.ctx.collectors:
            self.ctx.collectors["positions"].wake()
        log.info("constellation %s: %d satellites from %s", "cache" if cached else "download",
                 len(self.constellation), src)

    def status(self) -> dict:
        c = self.constellation
        return {"count": len(c) if c else 0, "source": self.source, "retrieved": self.retrieved,
                "newest_epoch": c.newest_epoch if c else None, "oldest_epoch": c.oldest_epoch if c else None,
                "next_refresh_after": self._next_ok or None, "last_error": self.last_error}

    async def collect(self):
        if self.retrieved and time.time() - self.retrieved < self.refresh_seconds() - 60:
            return                                    # cached data still fresh
        if time.time() < self._next_ok:
            return
        cfg = self.ctx.settings.satellite
        try:
            recs, src = await celestrak.fetch(cfg.url, cfg.fallback_url)
        except Exception as e:
            if "limit requests" in str(e).lower() or "403" in str(e):
                self._next_ok = time.time() + self.RATE_LIMIT_BACKOFF
                self.last_error = ("CelesTrak refused the download (HTTP 403). It serves each data update only "
                                   "once per internet address - another device or app on this connection has "
                                   "probably fetched it already.")
            else:
                self._next_ok = 0.0
                self.last_error = f"download failed: {e}"[:200]
            self.ctx.hub.publish("elements", self.status())
            if self.constellation is not None:        # keep serving the cached dataset
                self.ctx.event(self.name, "collector", "warning",
                               f"OMM refresh failed, keeping cached data ({len(self.constellation)} sats): {e}"[:300])
                return
            raise
        now = time.time()
        self.last_error, self._next_ok = None, 0.0
        celestrak.save_cache(data_dir(), recs, src, now)
        self.ctx.repo.replace_elements(recs, src, now)
        self._install(recs, src, now)
        self.ctx.event(self.name, "diagnostic", "info", f"Orbital elements refreshed: {len(recs)} satellites")


class PositionsCollector(Collector):
    """Propagates every satellite every few seconds (in memory); persists visible ones rarely."""
    name = "positions"

    def __init__(self, ctx: Context, elements: ElementsCollector):
        super().__init__(ctx)
        self.elements = elements
        self.snap: Optional[dict] = None
        self._last_persist = 0.0

    def interval(self):
        return self.ctx.settings.satellite.position_update_interval_seconds

    async def collect(self):
        con = self.elements.constellation
        if con is None or len(con) == 0:
            self.ctx.hub.publish("satellites", {"ts": time.time(), "available": False,
                                                "reason": "no orbital data yet"})
            return
        obs = self.ctx.observer()
        min_el = self.ctx.settings.satellite.minimum_elevation_degrees
        now = dt.datetime.now(dt.timezone.utc)
        snap = await asyncio.to_thread(visibility.snapshot, con, now, obs, min_el)
        snap["observer"] = obs
        snap["min_elevation"] = min_el
        self.snap = snap
        payload = {"ts": snap["ts"], "available": True, "quality": "calculated",
                   "observer": obs, "min_elevation": min_el, "count": snap["count"],
                   "visible": self.visible(snap) if obs else None,
                   "reason": None if obs else "observer location not configured"}
        self.ctx.hub.publish("satellites", payload)
        if obs and snap["ts"] - self._last_persist >= self.ctx.settings.satellite.persist_interval_seconds:
            self.ctx.repo.add_positions([
                {"ts": snap["ts"], "norad_id": v["norad_id"], "azimuth_deg": v["azimuth_deg"],
                 "elevation_deg": v["elevation_deg"], "range_km": v["range_km"], "latitude": v["latitude"],
                 "longitude": v["longitude"], "altitude_km": v["altitude_km"]} for v in payload["visible"]])
            self._last_persist = snap["ts"]

    def visible(self, snap: dict) -> list[dict]:
        con = self.elements.constellation
        return [self._row(con, snap, int(i)) for i in snap["visible_idx"]]

    @staticmethod
    def _row(con: Constellation, snap: dict, i: int) -> dict:
        r = {**con.meta[i], "latitude": round(float(snap["lat"][i]), 4),
             "longitude": round(float(snap["lon"][i]), 4), "altitude_km": round(float(snap["alt"][i]), 2)}
        if snap["az"] is not None:
            r.update(azimuth_deg=round(float(snap["az"][i]), 3), elevation_deg=round(float(snap["el"][i]), 3),
                     range_km=round(float(snap["range"][i]), 1))
        return r

    def all_rows(self, limit: Optional[int] = None) -> list[dict]:
        snap, con = self.snap, self.elements.constellation
        if snap is None or con is None:
            return []
        idx = np.where(~snap["bad"])[0]
        if limit:
            idx = idx[:limit]
        return [self._row(con, snap, int(i)) for i in idx]


class SkyCollector(Collector):
    """1 Hz observer-relative position + velocity feed for the Satellites screen.

    Runs only while a client subscribed to the opt-in "sky" topic (i.e. while that screen is
    open); costs two vectorized SGP4 passes (~8 ms) per second then, nothing otherwise.
    """
    name = "sky"

    def __init__(self, ctx: Context, elements: ElementsCollector):
        super().__init__(ctx)
        self.elements = elements

    def interval(self):
        return 1.0

    def timeout(self):
        return 5.0

    async def run(self):
        hub = self.ctx.hub
        while True:
            if not hub.wanted("sky"):                       # idle until someone subscribes
                self.health.update(status="idle")
                hub.optional_changed.clear()
                await hub.optional_changed.wait()
                continue
            await super_run_once(self)
            # align to whole seconds so the frontend's extrapolation windows are regular
            await asyncio.sleep(1.0 - (time.time() % 1.0))

    async def collect(self):
        con, obs = self.elements.constellation, self.ctx.observer()
        if con is None or not obs:
            self.ctx.hub.publish("sky", {"available": False, "reason":
                                         "no orbital data yet" if con is None else "observer location not configured"})
            return
        min_el = self.ctx.settings.satellite.minimum_elevation_degrees
        # exact whole-second grid: consecutive packets share sample instants (t, t+1, t+2 ...)
        now = dt.datetime.fromtimestamp(float(int(time.time())), dt.timezone.utc)
        st = await asyncio.to_thread(visibility.sky_state, con, now, obs, min_el)
        sats = [[int(con.norad[i]), con.meta[i]["name"],
                 [[round(float(x), 4) for x in st["p"][k][j]] for j in range(st["p"].shape[1])]]
                for k, i in enumerate(st["idx"])]
        self.ctx.hub.publish("sky", {"available": True, "quality": "calculated", "ts": st["ts"],
                                     "step_s": st["step_s"], "min_elevation": min_el, "observer": obs,
                                     "fields": ["norad_id", "name", "enu_km_samples"],
                                     "sats": sats})


async def super_run_once(c: Collector) -> None:
    """One collect() with the base class's timeout/health bookkeeping (no sleeping)."""
    c.health["last_attempt"] = time.time()
    try:
        await asyncio.wait_for(c.collect(), timeout=c.timeout())
        c.health.update(status="ok", last_success=time.time(), last_error=None, consecutive_failures=0)
    except asyncio.CancelledError:
        raise
    except Exception as e:  # noqa: BLE001
        c.health.update(status="failing", last_error=f"{type(e).__name__}: {e}"[:300],
                        consecutive_failures=c.health["consecutive_failures"] + 1)
        await asyncio.sleep(1.0)


class RetentionCollector(Collector):
    name = "retention"

    def interval(self):
        return 900                    # also thins the alignment history

    async def collect(self):
        db = self.ctx.settings.database
        now = time.time()
        self.ctx.repo.purge_older_than(now - db.retention_days * 86400, now - db.rollup_retention_days * 86400)
        al = self.ctx.settings.alignment
        self.ctx.repo.compact_alignment(now, [(now - al.medium_resolution_hours * 3600, 300),
                                              (now - al.full_resolution_hours * 3600, 15)],
                                        now - db.retention_days * 86400)


# ---------------------------------------------------------------- lifecycle
class Scheduler:
    def __init__(self, ctx: Context):
        self.ctx = ctx
        self.tasks: list[asyncio.Task] = []
        el = ElementsCollector(ctx)
        cols = [StarlinkCollector(ctx), AlignmentCollector(ctx), CalibrationFeed(ctx), el,
                PositionsCollector(ctx, el), SkyCollector(ctx, el),
                NetworkCollector(ctx), ThroughputCollector(ctx), WeatherCollector(ctx), RetentionCollector(ctx)]
        ctx.collectors = {c.name: c for c in cols}

    async def start(self):
        self.ctx.loop = asyncio.get_running_loop()
        await self.ctx.collectors["celestrak"].load_cached()
        self.ctx.repo.save_settings_snapshot(json.dumps(self.ctx.settings.model_dump()))
        for c in self.ctx.collectors.values():
            self.tasks.append(asyncio.create_task(c.run(), name=f"collector-{c.name}"))
        self.ctx.event("backend", "diagnostic", "info", "Backend started")

    async def stop(self):
        for t in self.tasks:
            t.cancel()
        await asyncio.gather(*self.tasks, return_exceptions=True)
        dish = self.ctx.collectors.get("dish")
        if dish is not None:
            dish._stop_fast()                           # fast-mode poll thread + diagnostics loop
            await dish.diag.close()
        self.ctx.event("backend", "diagnostic", "info", "Backend stopped")
