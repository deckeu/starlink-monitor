"""Network collector: gateway reachability, external latency/loss (ICMP via the system ping
tool, no privileges needed) and DNS round-trip time (raw UDP query to a configured resolver).
Optional scheduled throughput tests run in collectors/throughput.py; their latest result is
merged into the network state here."""
from __future__ import annotations

import asyncio
import collections
import os
import random
import re
import socket
import struct
import sys
import time

from ..metrics import Metric, unavailable
from .base import Collector

SRC_PING = "network.icmp_ping"
SRC_DNS = "network.dns_udp"
_RTT = re.compile(r"time[=<]\s*([\d.]+)\s*ms", re.I)


async def ping(host: str, timeout_s: float = 1.5) -> float | None:
    """One ICMP echo through the OS ping tool; returns RTT in ms or None (lost/unreachable)."""
    if sys.platform == "win32":
        args = ["ping", "-n", "1", "-w", str(int(timeout_s * 1000)), host]
    else:
        args = ["ping", "-n", "-c", "1", "-W", str(max(1, round(timeout_s))), host]
    kw = {}
    if sys.platform == "win32":
        kw["creationflags"] = 0x08000000              # CREATE_NO_WINDOW
    proc = await asyncio.create_subprocess_exec(*args, stdout=asyncio.subprocess.PIPE,
                                                stderr=asyncio.subprocess.DEVNULL, **kw)
    try:
        out, _ = await asyncio.wait_for(proc.communicate(), timeout_s + 2)
    except asyncio.TimeoutError:
        proc.kill()
        return None
    if proc.returncode != 0:
        return None
    m = _RTT.search(out.decode(errors="replace"))
    return float(m.group(1)) if m else None


def default_gateway() -> str | None:
    if sys.platform.startswith("linux"):
        try:
            with open("/proc/net/route") as f:
                for line in f.readlines()[1:]:
                    p = line.split()
                    if p[1] == "00000000" and int(p[3], 16) & 2:
                        return socket.inet_ntoa(struct.pack("<L", int(p[2], 16)))
        except OSError:
            return None
    if sys.platform == "win32":
        import subprocess
        out = subprocess.run(["route", "print", "0.0.0.0"], capture_output=True, text=True,
                             creationflags=0x08000000).stdout
        m = re.search(r"0\.0\.0\.0\s+0\.0\.0\.0\s+(\d+\.\d+\.\d+\.\d+)", out)
        return m.group(1) if m else None
    return None


def _dns_query_packet(name: str) -> tuple[int, bytes]:
    qid = random.randint(0, 0xFFFF)
    header = struct.pack(">HHHHHH", qid, 0x0100, 1, 0, 0, 0)          # RD=1, one question
    qname = b"".join(bytes([len(p)]) + p.encode() for p in name.strip(".").split(".")) + b"\0"
    return qid, header + qname + struct.pack(">HH", 1, 1)             # A, IN


async def dns_rtt(server: str, name: str, timeout_s: float = 2.0) -> float | None:
    loop = asyncio.get_running_loop()
    qid, pkt = _dns_query_packet(name)
    fut: asyncio.Future = loop.create_future()

    class P(asyncio.DatagramProtocol):
        def datagram_received(self, data, addr):
            if len(data) >= 2 and struct.unpack(">H", data[:2])[0] == qid and not fut.done():
                fut.set_result(time.perf_counter())

        def error_received(self, exc):
            if not fut.done():
                fut.set_exception(exc)

    transport, _ = await loop.create_datagram_endpoint(P, remote_addr=(server, 53))
    try:
        t0 = time.perf_counter()
        transport.sendto(pkt)
        t1 = await asyncio.wait_for(fut, timeout_s)
        return (t1 - t0) * 1000
    except (asyncio.TimeoutError, OSError):
        return None
    finally:
        transport.close()


class NetworkCollector(Collector):
    name = "network"

    def __init__(self, ctx):
        super().__init__(ctx)
        self.history: dict[str, collections.deque] = {}

    def enabled(self):
        return self.ctx.settings.network.enabled

    def interval(self):
        return self.ctx.settings.network.poll_interval_seconds

    def _loss(self, key: str, ok: bool) -> float:
        n = self.ctx.settings.network.loss_window
        h = self.history.get(key)
        if h is None or h.maxlen != n:
            h = self.history[key] = collections.deque(h or [], maxlen=n)
        h.append(ok)
        return 100.0 * (1 - sum(h) / len(h))

    async def collect(self):
        cfg = self.ctx.settings.network
        ts = time.time()
        gw = cfg.gateway or default_gateway()
        gw_rtt, ext_rtt, dns = await asyncio.gather(
            ping(gw) if gw else asyncio.sleep(0, None), ping(cfg.external_host),
            dns_rtt(cfg.dns_server, cfg.dns_query))
        M = lambda name, val, unit, src: Metric(name, val, unit, src, "observed", ts)  # noqa: E731
        out = []
        if gw:
            out += [M("gateway.reachable", gw_rtt is not None, None, SRC_PING),
                    M("gateway.latency", gw_rtt, "ms", SRC_PING) if gw_rtt is not None
                    else unavailable("gateway.latency", SRC_PING, "ms", "no reply"),
                    M("gateway.address", gw, None, SRC_PING),
                    M("gateway.packet_loss", round(self._loss("gw", gw_rtt is not None), 2), "%", SRC_PING)]
        else:
            out.append(unavailable("gateway.reachable", SRC_PING, None, "no default gateway found"))
        out += [M("external.reachable", ext_rtt is not None, None, SRC_PING),
                M("external.latency", ext_rtt, "ms", SRC_PING) if ext_rtt is not None
                else unavailable("external.latency", SRC_PING, "ms", "no reply"),
                M("external.host", cfg.external_host, None, SRC_PING),
                M("external.packet_loss", round(self._loss("ext", ext_rtt is not None), 2), "%", SRC_PING),
                M("dns.latency", round(dns, 2), "ms", SRC_DNS) if dns is not None
                else unavailable("dns.latency", SRC_DNS, "ms", "no reply")]
        tp = self.ctx.state.get("throughput")
        reason = ("throughput tests disabled in Settings" if not cfg.throughput_enabled
                  else "no throughput test completed yet")
        for k in ("throughput.download", "throughput.upload"):
            if not tp or k not in tp:
                out.append(unavailable(k, "network.throughput_cloudflare", "Mbps", reason))
        self.ctx.state["network"] = {"ts": ts, "metrics": {**{m.metric: m.to_dict() for m in out}, **(tp or {})}}
        self.ctx.hub.publish("network", self.ctx.state["network"])
        self.ctx.repo.add_metrics("network", [m for m in out if m.quality != "unavailable"
                                              and not isinstance(m.value, str)])
