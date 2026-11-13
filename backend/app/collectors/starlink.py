"""Starlink dish collector.

Adapters (all protocol-specific logic lives in this file):
  * DiagnosticsAdapter - the OFFICIAL, published SpaceX Device API (`get_diagnostics`,
    proto/device.proto). Primary source.
  * StatusAdapter - the unofficial `get_status` RPC via server reflection (starlink-grpc-core).
    Optional (dish.extended_status); adds latency/throughput/obstruction/update fields that the
    published API does not expose. Failures here never affect the diagnostics adapter.

Only fields actually present in a response are normalized; anything else is reported as
"unavailable". The raw response is kept (latest only) for the source view.
"""
from __future__ import annotations

import asyncio
import os
import time
from typing import Any, Optional

import grpc
from google.protobuf.json_format import MessageToDict

from ..generated import device_pb2, device_pb2_grpc
from ..metrics import Metric, unavailable
from .base import Collector

SRC_DIAG = "dish.get_diagnostics"
SRC_STATUS = "dish.get_status (unofficial)"
GPS_EPOCH = 315964800.0           # 1980-01-06 in unix seconds (leap seconds ignored, ~18 s)


class DiagnosticsAdapter:
    def __init__(self):
        self._channel: Optional[grpc.aio.Channel] = None
        self._target = None

    async def call(self, target: str, timeout: float) -> dict:
        if self._channel is None or self._target != target:
            await self.close()
            self._channel = grpc.aio.insecure_channel(target)
            self._target = target
        stub = device_pb2_grpc.DeviceStub(self._channel)
        req = device_pb2.Request(get_diagnostics=device_pb2.GetDiagnosticsRequest())
        resp = await stub.Handle(req, timeout=timeout)
        kind = resp.WhichOneof("response")
        if kind != "dish_get_diagnostics":
            raise RuntimeError(f"unexpected response type: {kind}")
        return MessageToDict(resp.dish_get_diagnostics, preserving_proto_field_name=True,
                             always_print_fields_with_no_presence=True)

    async def close(self):
        if self._channel is not None:
            await self._channel.close()
            self._channel = None

    @staticmethod
    def normalize(d: dict, ts: float) -> list[Metric]:
        M = lambda name, val, unit=None: Metric(name, val, unit, SRC_DIAG, "observed", ts)  # noqa: E731
        out = [M("device_id", d.get("id")), M("hardware_version", d.get("hardware_version")),
               M("software_version", d.get("software_version")),
               M("utc_offset", d.get("utc_offset_s"), "s"),
               M("hardware_self_test", d.get("hardware_self_test")),
               M("disablement_code", d.get("disablement_code")),
               M("stowed", bool(d.get("stowed", False))),
               M("overage_rate_limited", bool(d.get("overage_rate_limited", False)))]
        codes = d.get("hardware_self_test_codes") or []
        out.append(M("hardware_self_test_codes", ",".join(codes) if codes else ""))
        for k, v in (d.get("alerts") or {}).items():
            out.append(M(f"alert.{k}", bool(v)))
        a = d.get("alignment_stats") or {}
        fake = os.environ.get("STARLINK_MONITOR_TEST_BORESIGHT")
        if fake:
            # TEST ONLY (off-screen tests): pretend the dish points at "az,el" to check how the
            # UI shows a badly aligned dish without touching the real one. Marked in the note.
            az, el = (float(x) for x in fake.split(","))
            a = {**a, "boresight_azimuth_deg": az, "boresight_elevation_deg": el}
        for k, unit in (("boresight_azimuth_deg", "deg"), ("boresight_elevation_deg", "deg"),
                        ("desired_boresight_azimuth_deg", "deg"),
                        ("desired_boresight_elevation_deg", "deg")):
            out.append(M(f"alignment.{k[:-4]}", a[k], unit) if k in a else
                       unavailable(f"alignment.{k[:-4]}", SRC_DIAG, unit, "not in response"))
        loc = d.get("location") or {}
        if loc.get("enabled"):
            out += [M("location.latitude", loc.get("latitude"), "deg"),
                    M("location.longitude", loc.get("longitude"), "deg"),
                    M("location.altitude", loc.get("altitude_meters"), "m")]
            if loc.get("uncertainty_meters_valid"):
                out.append(M("location.uncertainty", loc.get("uncertainty_meters"), "m"))
            if loc.get("gps_time_s"):
                out.append(M("location.fix_time", GPS_EPOCH + float(loc["gps_time_s"]), "unix"))
        else:
            note = "local location access is disabled on the dish (enable it in the Starlink app)"
            out += [unavailable("location.latitude", SRC_DIAG, "deg", note),
                    unavailable("location.longitude", SRC_DIAG, "deg", note),
                    unavailable("location.altitude", SRC_DIAG, "m", note)]
        return out


class StatusAdapter:
    """Unofficial get_status via reflection; runs the blocking client in a thread."""

    def __init__(self):
        self._ctx = None
        self._target = None

    def _call_sync(self, target: str) -> dict:
        import starlink_grpc as sg
        if self._ctx is None or self._target != target:
            self._ctx = sg.ChannelContext(target=target)
            self._target = target
        try:
            # proto3: a zero value is omitted on the wire, so print schema fields with their
            # defaults - "0 % drop" is a real reading, not a missing one.
            return MessageToDict(sg.get_status(self._ctx), preserving_proto_field_name=True,
                                 always_print_fields_with_no_presence=True)
        except Exception:
            try:
                self._ctx.close()
            finally:
                self._ctx = None
            raise

    async def call(self, target: str, timeout: float) -> dict:
        return await asyncio.wait_for(asyncio.to_thread(self._call_sync, target), timeout)

    @staticmethod
    def normalize(d: dict, ts: float) -> list[Metric]:
        M = lambda name, val, unit=None: Metric(name, val, unit, SRC_STATUS, "observed", ts)  # noqa: E731
        out = []
        ds = d.get("device_state") or {}
        if "uptime_s" in ds:
            out.append(M("uptime", int(ds["uptime_s"]), "s"))
        for key, name, unit, scale in (("pop_ping_latency_ms", "pop_ping_latency", "ms", 1),
                                       ("pop_ping_drop_rate", "pop_ping_drop_rate", "%", 100),
                                       ("downlink_throughput_bps", "downlink_throughput", "Mbps", 1e-6),
                                       ("uplink_throughput_bps", "uplink_throughput", "Mbps", 1e-6),
                                       ("eth_speed_mbps", "eth_speed", "Mbps", 1)):
            if key in d:
                out.append(M(name, float(d[key]) * scale, unit))
        ob = d.get("obstruction_stats") or {}
        if "fraction_obstructed" in ob:
            out.append(M("obstruction.fraction", float(ob["fraction_obstructed"]) * 100, "%"))
        if "currently_obstructed" in ob:
            out.append(M("obstruction.currently_obstructed", bool(ob["currently_obstructed"])))
        gps = d.get("gps_stats") or {}
        if "gps_sats" in gps:
            out.append(M("gps.satellites", int(gps["gps_sats"])))
        if "gps_valid" in gps:
            out.append(M("gps.valid", bool(gps["gps_valid"])))
        su = d.get("software_update_state")
        if su:
            out.append(M("software_update_state", su))
        if "seconds_until_swupdate_reboot_possible" in d:
            out.append(M("software_update.seconds_until_reboot_possible",
                         int(d["seconds_until_swupdate_reboot_possible"]), "s"))
        sus = d.get("software_update_stats") or {}
        try:
            sched = float(sus.get("reboot_scheduled_utc_time") or 0)
        except (TypeError, ValueError):
            sched = 0
        if sched > 0:
            out.append(M("software_update.reboot_scheduled", sched, "unix"))
        if "software_update_progress" in sus:
            out.append(M("software_update.progress", round(float(sus["software_update_progress"]) * 100, 1), "%"))
        al = d.get("alignment_stats") or {}
        for key, name, unit in (("tilt_angle_deg", "alignment.tilt_angle", "deg"),
                                ("attitude_uncertainty_deg", "alignment.attitude_uncertainty", "deg"),
                                ("attitude_estimation_state", "alignment.attitude_estimation_state", None)):
            if key in al:
                out.append(M(name, al[key] if unit is None else float(al[key]), unit))
        cfg = d.get("config") or {}
        if "swupdate_reboot_hour" in cfg:
            out.append(M("software_update.reboot_hour_local", int(cfg["swupdate_reboot_hour"]), "h"))
        if "snow_melt_mode" in cfg:
            out.append(M("snow_melt_mode", cfg["snow_melt_mode"]))
        return out


class StarlinkCollector(Collector):
    name = "dish"

    def __init__(self, ctx):
        super().__init__(ctx)
        self.diag = DiagnosticsAdapter()
        self.status = StatusAdapter()
        self.status_health = {"status": "starting", "last_error": None, "last_success": None}
        self.raw: dict[str, Any] = {}
        self.connected: Optional[bool] = None
        self._last_persist = 0.0
        self._prev: dict[str, Any] = {}

    def interval(self):
        return self.ctx.settings.dish.poll_interval_seconds

    def timeout(self):
        return self.ctx.settings.dish.timeout_seconds * 2 + 1

    def target(self):
        d = self.ctx.settings.dish
        return f"{d.host}:{d.port}"

    async def collect(self):
        cfg = self.ctx.settings.dish
        ts = time.time()
        # both RPCs in parallel: the dish answers each in ~0.15-0.25 s, so one after the other
        # capped the poll rate at ~2.5/s whatever poll_interval_seconds says
        st_task = (asyncio.create_task(self.status.call(self.target(), cfg.timeout_seconds))
                   if cfg.extended_status else None)
        try:
            diag = await self.diag.call(self.target(), cfg.timeout_seconds)
        except Exception as e:
            if st_task:
                st_task.cancel()
            await self.diag.close()
            self._set_connected(False, e)
            raise
        self._set_connected(True)
        self.raw["diagnostics"] = {"ts": ts, "response": diag}
        metrics = self.diag.normalize(diag, ts)

        if st_task:
            try:
                st = await st_task
                self.raw["status"] = {"ts": ts, "response": st}
                metrics += self.status.normalize(st, ts)
                try:
                    outlook = self.ctx.updates.check(st, ts)
                    self.ctx.state["update"] = outlook
                    if outlook and outlook.get("reboot_at"):
                        q = "observed" if outlook["reboot_source"] == "scheduled" else "predicted"
                        metrics.append(Metric("software_update.reboot_at", outlook["reboot_at"], "unix",
                                              SRC_STATUS if q == "observed" else "calculated from dish reboot hour",
                                              q, ts))
                except Exception as e:  # noqa: BLE001 - notifications never break polling
                    import logging
                    logging.getLogger("notify").warning("update watcher failed: %s", e)
                self.status_health.update(status="ok", last_error=None, last_success=ts)
            except Exception as e:  # independent adapter: never fails the diagnostics poll
                if self.status_health["status"] != "failing":
                    self.ctx.event(self.name, "collector", "warning",
                                   f"get_status adapter failing: {type(e).__name__}: {e}"[:300])
                self.status_health.update(status="failing", last_error=f"{type(e).__name__}: {e}"[:300])
        else:
            self.status_health.update(status="disabled")

        self._detect_events(metrics)
        self.ctx.state["dish"] = {"ts": ts, "metrics": {m.metric: m.to_dict() for m in metrics}}
        self.ctx.hub.publish("dish", self.ctx.state["dish"])
        self.ctx.on_dish_location(metrics)
        if ts - self._last_persist >= cfg.persist_interval_seconds:
            self.ctx.repo.add_metrics("dish", [m for m in metrics if m.quality != "unavailable"])
            self._last_persist = ts

    async def on_failure(self, exc):
        self.ctx.hub.publish("dish", {"ts": time.time(), "connected": False,
                                      "error": self.health["last_error"]})

    def _set_connected(self, ok: bool, exc: Optional[BaseException] = None):
        if ok == self.connected:
            return
        if ok:
            self.ctx.event(self.name, "connection", "info", f"Dish reachable at {self.target()}")
        elif self.connected is not None or exc is not None:
            detail = exc.code().name if isinstance(exc, grpc.aio.AioRpcError) else type(exc).__name__ if exc else ""
            self.ctx.event(self.name, "connection", "error", f"Dish unreachable at {self.target()} ({detail})")
        self.connected = ok

    def _detect_events(self, metrics: list[Metric]):
        now = {m.metric: m.value for m in metrics}
        watch = [k for k in now if k.startswith("alert.")] + [
            "software_version", "disablement_code", "hardware_self_test", "software_update_state", "stowed"]
        for k in watch:
            if k not in now:
                continue
            old, new = self._prev.get(k), now[k]
            if k in self._prev and old != new:
                if k.startswith("alert."):
                    sev = "warning" if new else "info"
                    msg = f"Alert {k[6:]} {'raised' if new else 'cleared'}"
                else:
                    sev = "warning" if k in ("disablement_code", "hardware_self_test") else "info"
                    msg = f"{k} changed: {old} -> {new}"
                self.ctx.event(self.name, "alert" if k.startswith("alert.") else "diagnostic", sev, msg,
                               {"metric": k, "old": old, "new": new})
            elif k not in self._prev and k.startswith("alert.") and new:
                self.ctx.event(self.name, "alert", "warning", f"Alert {k[6:]} active")
        self._prev.update({k: now[k] for k in watch if k in now})
