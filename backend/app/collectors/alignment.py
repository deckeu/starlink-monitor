"""Dish alignment: history sampler + live calibration feed (ported from StarlinkUpdateWatch).

The dish reports its current aim (boresight azimuth = horizontal, elevation = vertical), the
aim it wants (desired), the mount tilt and the attitude uncertainty, but keeps no history.

* AlignmentCollector samples get_status every alignment.sample_interval_seconds (0.5 s) and
  stores the samples (thinned with age by the retention job: full resolution for 3 h, then
  15 s averages, then 5 min averages).
* CalibrationFeed (opt-in "calib" topic, only while the Live calibration view is open) fires a
  get_status request every 8 ms without waiting for answers (pipelined over one HTTP/2
  channel - a single answer takes ~80 ms). The dish refreshes its attitude estimate only
  ~25-45x/s, so only changed values are forwarded; batches go out every 50 ms.
"""
from __future__ import annotations

import asyncio
import collections
import threading
import time
from typing import Optional

from .base import Collector

SRC = "dish.get_status (unofficial)"
FIELDS = ("boresight_azimuth_deg", "boresight_elevation_deg", "desired_boresight_azimuth_deg",
          "desired_boresight_elevation_deg", "tilt_angle_deg", "attitude_uncertainty_deg")


def _status_sync(ctx_holder: dict, target: str):
    import starlink_grpc as sg
    if ctx_holder.get("ctx") is None or ctx_holder.get("target") != target:
        ctx_holder["ctx"], ctx_holder["target"] = sg.ChannelContext(target=target), target
    try:
        return sg.get_status(ctx_holder["ctx"])
    except Exception:
        try:
            ctx_holder["ctx"].close()
        finally:
            ctx_holder["ctx"] = None
        raise


def row_from(a, ts: float) -> Optional[tuple]:
    vals = tuple(getattr(a, f, None) for f in FIELDS)
    if vals[0] is None or vals[1] is None or (vals[0] == 0 and vals[1] == 0):
        return None
    return (ts, *(float(v) if v is not None else None for v in vals))


class AlignmentCollector(Collector):
    name = "alignment"

    def __init__(self, ctx):
        super().__init__(ctx)
        self._chan: dict = {}
        self._buf: list[tuple] = []
        self._last_flush = time.time()
        self._last_pub = 0.0

    def enabled(self):
        return self.ctx.settings.alignment.enabled and self.ctx.settings.dish.extended_status

    def interval(self):
        return self.ctx.settings.alignment.sample_interval_seconds

    def retry_interval(self):
        return 10

    def timeout(self):
        return 5

    def target(self):
        d = self.ctx.settings.dish
        return f"{d.host}:{d.port}"

    async def collect(self):
        ts = time.time()
        st = await asyncio.to_thread(_status_sync, self._chan, self.target())
        row = row_from(st.alignment_stats, ts)
        if row is None:
            return
        self._buf.append(row)
        if ts - self._last_flush >= 5 or len(self._buf) >= 50:
            self.ctx.repo.add_alignment(self._buf, res=self.interval())
            self._buf, self._last_flush = [], ts
        if ts - self._last_pub >= 1:
            self._last_pub = ts
            self.ctx.state["alignment"] = dict(zip(("ts", "azimuth", "elevation", "desired_azimuth",
                                                   "desired_elevation", "tilt", "uncertainty"), row),
                                               source=SRC, quality="observed",
                                               state=st.alignment_stats.attitude_estimation_state)
            self.ctx.hub.publish("alignment", self.ctx.state["alignment"])


class Poller:
    """Fires get_status every POLL_S without waiting for answers (old calibration.py)."""
    POLL_S = 0.008
    MAX_IN_FLIGHT = 64

    def __init__(self, target: str):
        self.target = target
        self.lock = threading.Lock()
        self._pending: dict[tuple, list] = {}  # reading -> [earliest send, first seen, desired az, el]
        self._released: dict[tuple, float] = {}  # readings already published (ignore late copies)
        self.lat = collections.deque(maxlen=200)
        self.sent = self.ok = self.err = 0
        self.fresh_count = 0
        self._inflight = 0
        self._stop = threading.Event()
        self._thread: Optional[threading.Thread] = None

    def start(self):
        if self._thread and self._thread.is_alive():
            return
        self._stop.clear()
        self._thread = threading.Thread(target=self._run, name="calib-poller", daemon=True)
        self._thread.start()

    def stop(self):
        self._stop.set()

    def _run(self):
        import starlink_grpc as sg
        ctx = None
        while not self._stop.is_set():
            try:
                if ctx is None:
                    ctx = sg.ChannelContext(target=self.target)
                    sg.get_status(ctx)                   # resolves the protocol (reflection)
                    stub, req = sg.DeviceStub(ctx.channel), sg.Request(get_status={})
                t0, n = time.perf_counter(), 0
                while not self._stop.is_set():
                    n += 1
                    nxt = t0 + n * self.POLL_S
                    with self.lock:
                        busy = self._inflight >= self.MAX_IN_FLIGHT
                    if not busy:
                        sent_at, p0 = time.time(), time.perf_counter()
                        fut = stub.Handle.future(req, timeout=2)
                        with self.lock:
                            self._inflight += 1
                            self.sent += 1
                        fut.add_done_callback(lambda f, s=sent_at, p=p0: self._done(f, s, p))
                    delay = nxt - time.perf_counter()
                    if delay > 0:
                        time.sleep(delay)
                    elif delay < -0.25:                  # fell far behind: resync
                        t0, n = time.perf_counter(), 0
            except Exception:  # noqa: BLE001
                try:
                    ctx and ctx.close()
                except Exception:  # noqa: BLE001
                    pass
                ctx = None
                self._stop.wait(0.5)
        try:
            ctx and ctx.close()
        except Exception:  # noqa: BLE001
            pass

    # The dish refreshes its aim estimate ~35x/s, but with a request every 8 ms each reading comes
    # back in several answers, sent at different times and arriving out of order. Plotting every
    # copy at its own time draws steps/strands. So each distinct reading becomes ONE sample,
    # stamped with the EARLIEST send time among the answers that carried it; it is released once
    # no earlier answer can still be on the way (SETTLE_S after it was first seen).
    SETTLE_S = 0.4
    PLOT_DELAY_S = SETTLE_S + 0.15        # how far behind "now" the plot should run

    def _done(self, fut, sent_at: float, p0: float):
        with self.lock:
            self._inflight -= 1
        try:
            a = fut.result().dish_get_status.alignment_stats
        except Exception:  # noqa: BLE001
            with self.lock:
                self.err += 1
            return
        lat = time.perf_counter() - p0
        val = (a.boresight_azimuth_deg, a.boresight_elevation_deg)
        now = time.time()
        with self.lock:
            self.ok += 1
            self.lat.append(lat)
            p = self._pending.get(val)
            if p is not None:
                p[0] = min(p[0], sent_at)               # an earlier request saw this reading too
            elif val not in self._released:             # (late copy of a released reading: ignore)
                self._pending[val] = [sent_at, now, a.desired_boresight_azimuth_deg,
                                      a.desired_boresight_elevation_deg]
                self.fresh_count += 1

    def drain(self) -> tuple[list, dict]:
        now = time.time()
        with self.lock:
            out = []
            for val, (ts, first, da, de) in list(self._pending.items()):
                if now - first >= self.SETTLE_S:
                    del self._pending[val]
                    self._released[val] = now
                    out.append((round(ts, 4), round(val[0], 4), round(val[1], 4), round(da, 4), round(de, 4)))
            for val, t in list(self._released.items()):
                if now - t > 3:
                    del self._released[val]
            out.sort()
            lat = sorted(self.lat)
            stats = {"sent": self.sent, "ok": self.ok, "err": self.err, "fresh": self.fresh_count,
                     "lag_ms": round(lat[len(lat) // 2] * 1000, 1) if lat else None,
                     "plot_delay_s": self.PLOT_DELAY_S}
        return out, stats


class CalibrationFeed(Collector):
    name = "calibration"
    BATCH_S = 0.05

    def __init__(self, ctx):
        super().__init__(ctx)
        self.poller: Optional[Poller] = None

    def interval(self):
        return self.BATCH_S

    async def run(self):
        hub = self.ctx.hub
        try:
            while True:
                if not hub.wanted("calib"):
                    if self.poller:
                        self.poller.stop()
                        self.poller = None
                    self.health.update(status="idle")
                    hub.optional_changed.clear()
                    await hub.optional_changed.wait()
                    continue
                d = self.ctx.settings.dish
                target = f"{d.host}:{d.port}"
                if self.poller is None or self.poller.target != target:
                    if self.poller:
                        self.poller.stop()
                    self.poller = Poller(target)
                    self.poller.start()
                    self._t0, self._f0 = time.time(), 0
                await asyncio.sleep(self.BATCH_S)
                samples, stats = self.poller.drain()
                el = time.time() - self._t0
                stats["fresh_per_s"] = round(stats["fresh"] / el, 1) if el > 1 else None
                stats["sent_per_s"] = round(stats["sent"] / el, 1) if el > 1 else None
                self.health.update(status="ok", last_success=time.time())
                hub.publish("calib", {"quality": "observed", "source": SRC, "samples": samples,
                                      "fields": ["ts", "azimuth", "elevation", "desired_azimuth",
                                                 "desired_elevation"], "stats": stats,
                                      "optimal_band_deg": self.ctx.settings.alignment.optimal_band_deg})
        finally:
            if self.poller:
                self.poller.stop()
