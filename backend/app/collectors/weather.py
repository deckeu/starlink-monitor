"""Weather context from Open-Meteo for the configured observer location."""
from __future__ import annotations

import time

import httpx

from ..metrics import Metric, unavailable
from .base import Collector

SRC = "open-meteo"
URL = "https://api.open-meteo.com/v1/forecast"
FIELDS = {  # open-meteo variable -> (metric, unit)
    "precipitation": ("precipitation", "mm"),
    "rain": ("rain", "mm"),
    "snowfall": ("snowfall", "cm"),
    "cloud_cover": ("cloud_cover", "%"),
    "temperature_2m": ("temperature", "°C"),
    "relative_humidity_2m": ("relative_humidity", "%"),
    "wind_speed_10m": ("wind_speed", "km/h"),
    "wind_gusts_10m": ("wind_gusts", "km/h"),
    "weather_code": ("weather_code", "wmo"),
}


class WeatherCollector(Collector):
    name = "weather"

    def enabled(self):
        return self.ctx.settings.weather.enabled

    def interval(self):
        return self.ctx.settings.weather.refresh_interval_minutes * 60

    def timeout(self):
        return 30

    async def collect(self):
        loc = self.ctx.observer()
        ts = time.time()
        if loc is None:
            self.ctx.state["weather"] = {"ts": ts, "location": None, "metrics": {
                "weather": unavailable("weather", SRC, None, "observer location not configured").to_dict()}}
            self.ctx.hub.publish("weather", self.ctx.state["weather"])
            return
        params = {"latitude": loc["latitude"], "longitude": loc["longitude"],
                  "current": ",".join(FIELDS), "timezone": "UTC"}
        async with httpx.AsyncClient(timeout=20) as c:
            r = await c.get(URL, params=params)
            r.raise_for_status()
            data = r.json()
        cur = data.get("current") or {}
        obs_ts = ts
        if cur.get("time"):
            import datetime as dt
            obs_ts = dt.datetime.fromisoformat(cur["time"]).replace(tzinfo=dt.timezone.utc).timestamp()
        out = []
        for var, (name, unit) in FIELDS.items():
            # Open-Meteo "current" is a model analysis/nowcast, not an on-site observation.
            out.append(Metric(name, cur[var], unit, SRC, "calculated", obs_ts, note="model nowcast")
                       if cur.get(var) is not None else unavailable(name, SRC, unit, "not returned"))
        self.ctx.state["weather"] = {"ts": obs_ts, "location": loc,
                                     "metrics": {m.metric: m.to_dict() for m in out}}
        self.ctx.hub.publish("weather", self.ctx.state["weather"])
        self.ctx.repo.add_metrics("weather", [m for m in out if m.quality != "unavailable"],
                                  latitude=loc["latitude"], longitude=loc["longitude"])
