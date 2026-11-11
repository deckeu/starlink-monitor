"""Read/write helpers so collectors and API routes never build SQL themselves."""
from __future__ import annotations

import json
import time
from typing import Iterable, Optional, Type

from sqlalchemy import delete, func, select

from ..metrics import Metric
from .database import Database
from .models import (DishEvent, DishMetric, NetworkMetric, SatelliteElement, SatellitePosition,
                     SettingRow, WeatherMetric)

METRIC_TABLES = {"dish": DishMetric, "network": NetworkMetric, "weather": WeatherMetric}


def _row(model: Type, m: Metric, **extra):
    num = float(m.value) if isinstance(m.value, (int, float)) and not isinstance(m.value, bool) else (
        float(m.value) if isinstance(m.value, bool) else None)
    text = m.value if isinstance(m.value, str) else None
    return model(ts=m.ts, source=m.source, metric=m.metric, value_num=num, value_text=text,
                 unit=m.unit, quality=m.quality, **extra)


class Repository:
    def __init__(self, db: Database):
        self.db = db

    # ---------------------------------------------------------- writes (serialized)
    def add_metrics(self, table: str, metrics: Iterable[Metric], **extra) -> None:
        rows = [_row(METRIC_TABLES[table], m, **extra) for m in metrics]
        if rows:
            async def w(s):
                s.add_all(rows)
            self.db.write(w)

    def add_event(self, source: str, kind: str, severity: str, message: str,
                  data: Optional[dict] = None, ts: Optional[float] = None) -> dict:
        ev = dict(ts=ts or time.time(), source=source, kind=kind, severity=severity,
                  message=message, data=json.dumps(data) if data else None)

        async def w(s):
            s.add(DishEvent(**ev))
        self.db.write(w)
        return {**ev, "data": data}

    def replace_elements(self, records: list[dict], source: str, retrieved_ts: float) -> None:
        rows = [SatelliteElement(norad_id=int(r["NORAD_CAT_ID"]), name=str(r.get("OBJECT_NAME", "")),
                                 epoch=str(r.get("EPOCH", "")), omm=json.dumps(r), source=source,
                                 retrieved_ts=retrieved_ts) for r in records]

        async def w(s):
            await s.execute(delete(SatelliteElement))
            s.add_all(rows)
        self.db.write(w)

    def add_positions(self, rows: list[dict]) -> None:
        objs = [SatellitePosition(**r) for r in rows]
        if objs:
            async def w(s):
                s.add_all(objs)
            self.db.write(w)

    def save_settings_snapshot(self, settings_json: str) -> None:
        async def w(s):
            await s.merge(SettingRow(key="config", value=settings_json, updated_ts=time.time()))
        self.db.write(w)

    def purge_older_than(self, cutoff_ts: float) -> None:
        async def w(s):
            for model in (DishMetric, NetworkMetric, WeatherMetric, SatellitePosition, DishEvent):
                await s.execute(delete(model).where(model.ts < cutoff_ts))
        self.db.write(w)

    # ---------------------------------------------------------- reads
    async def load_elements(self) -> tuple[list[dict], Optional[str], Optional[float]]:
        async with self.db.session() as s:
            rows = (await s.execute(select(SatelliteElement))).scalars().all()
        if not rows:
            return [], None, None
        return [json.loads(r.omm) for r in rows], rows[0].source, rows[0].retrieved_ts

    async def metric_history(self, table: str, metric: Optional[str], since: float, until: float,
                             limit: int = 5000) -> list[dict]:
        model = METRIC_TABLES[table]
        q = select(model).where(model.ts >= since, model.ts <= until)
        if metric:
            q = q.where(model.metric == metric)
        q = q.order_by(model.ts.desc()).limit(limit)
        async with self.db.session() as s:
            rows = (await s.execute(q)).scalars().all()
        return [{"ts": r.ts, "metric": r.metric, "value": r.value_text if r.value_text is not None else r.value_num,
                 "unit": r.unit, "source": r.source, "quality": r.quality} for r in reversed(rows)]

    async def events(self, since: float, until: float, limit: int = 500) -> list[dict]:
        q = (select(DishEvent).where(DishEvent.ts >= since, DishEvent.ts <= until)
             .order_by(DishEvent.ts.desc()).limit(limit))
        async with self.db.session() as s:
            rows = (await s.execute(q)).scalars().all()
        return [{"ts": r.ts, "source": r.source, "kind": r.kind, "severity": r.severity,
                 "message": r.message, "data": json.loads(r.data) if r.data else None} for r in rows]

    async def counts(self) -> dict:
        out = {}
        async with self.db.session() as s:
            for name, model in (("dish_metrics", DishMetric), ("network_metrics", NetworkMetric),
                                ("weather_metrics", WeatherMetric), ("dish_events", DishEvent),
                                ("satellite_elements", SatelliteElement),
                                ("satellite_positions", SatellitePosition)):
                out[name] = (await s.execute(select(func.count()).select_from(model))).scalar_one()
        return out
