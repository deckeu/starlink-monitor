"""Optional scheduled throughput test (spec 4.3), disabled by default.

Downloads / uploads a fixed number of bytes to Cloudflare's public speed-test endpoints and
reports the achieved rate. Each run transfers real data over the Starlink link (default
25 MB down + 10 MB up), so it is opt-in and runs at most every few hours. Results are
OBSERVED end-to-end throughput from this computer, not dish-reported throughput.
"""
from __future__ import annotations

import os
import time

import httpx

from ..metrics import Metric
from .base import Collector

SRC = "network.throughput_cloudflare"
DOWN_URL = "https://speed.cloudflare.com/__down?bytes={n}"
UP_URL = "https://speed.cloudflare.com/__up"


async def measure_download(client: httpx.AsyncClient, nbytes: int) -> float:
    """Mbit/s, timed from the first to the last body byte (excludes connection setup)."""
    got, t0 = 0, None
    async with client.stream("GET", DOWN_URL.format(n=nbytes)) as r:
        r.raise_for_status()
        async for chunk in r.aiter_bytes(65536):
            if t0 is None:
                t0 = time.perf_counter()
            got += len(chunk)
    dt = time.perf_counter() - (t0 or time.perf_counter())
    if got < nbytes * 0.9 or dt <= 0:
        raise RuntimeError(f"short download ({got} of {nbytes} bytes)")
    return got * 8 / dt / 1e6


async def measure_upload(client: httpx.AsyncClient, nbytes: int) -> float:
    body = os.urandom(nbytes)
    t0 = time.perf_counter()
    r = await client.post(UP_URL, content=body, headers={"Content-Type": "application/octet-stream"})
    r.raise_for_status()
    dt = time.perf_counter() - t0
    return nbytes * 8 / dt / 1e6


class ThroughputCollector(Collector):
    name = "throughput"

    def enabled(self):
        return self.ctx.settings.network.enabled and self.ctx.settings.network.throughput_enabled

    def interval(self):
        return self.ctx.settings.network.throughput_interval_hours * 3600

    def retry_interval(self):
        return 1800

    def timeout(self):
        return 180

    async def collect(self):
        cfg = self.ctx.settings.network
        ts = time.time()
        async with httpx.AsyncClient(timeout=60, headers={"User-Agent": "starlink-monitor/0.1"}) as c:
            down = await measure_download(c, int(cfg.throughput_download_mb * 1e6))
            up = await measure_upload(c, int(cfg.throughput_upload_mb * 1e6)) if cfg.throughput_upload_mb > 0 else None
        out = [Metric("throughput.download", round(down, 1), "Mbps", SRC, "observed", ts)]
        if up is not None:
            out.append(Metric("throughput.upload", round(up, 1), "Mbps", SRC, "observed", ts))
        self.ctx.state["throughput"] = {m.metric: m.to_dict() for m in out}
        self.ctx.repo.add_metrics("network", out)
        self.ctx.event(self.name, "diagnostic", "info",
                       f"Throughput test: {down:.1f} Mbps down" + (f", {up:.1f} Mbps up" if up is not None else ""))
