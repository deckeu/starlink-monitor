"""Read/write helpers so collectors and API routes never build SQL themselves."""
from __future__ import annotations

import json
import time
from typing import Iterable, Optional, Type

from sqlalchemy import Integer, delete, func, select

from ..metrics import Metric
from .database import Database
from .models import (AlignmentSample, DishEvent, DishMetric, MetricRollup, NetworkMetric, SatelliteElement,
                     SatellitePosition, SettingRow, WeatherMetric)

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

    def add_alignment(self, rows: list[tuple], res: float) -> None:
        objs = [AlignmentSample(ts=r[0], res=res, azimuth=r[1], elevation=r[2], desired_azimuth=r[3],
                                desired_elevation=r[4], tilt=r[5], uncertainty=r[6]) for r in rows]
        if objs:
            async def w(s):
                s.add_all(objs)
            self.db.write(w)

    def compact_alignment(self, now: float, tiers: list[tuple[float, float]], cutoff_ts: float) -> None:
        """Average old samples into coarser buckets. tiers = [(older_than_ts, bucket_s), ...],
        coarsest first; rows already at that resolution are left alone."""
        cols = (AlignmentSample.azimuth, AlignmentSample.elevation, AlignmentSample.desired_azimuth,
                AlignmentSample.desired_elevation, AlignmentSample.tilt, AlignmentSample.uncertainty)

        async def w(s):
            await s.execute(delete(AlignmentSample).where(AlignmentSample.ts < cutoff_ts))
            for older_than, bucket in tiers:
                b = func.cast(AlignmentSample.ts / bucket, Integer)
                start = (older_than // bucket) * bucket        # whole buckets only
                cond = (AlignmentSample.ts < start, AlignmentSample.res < bucket)
                q = select(b.label("b"), *[func.avg(c) for c in cols]).where(*cond).group_by("b")
                rows = (await s.execute(q)).all()
                if not rows:
                    continue
                await s.execute(delete(AlignmentSample).where(*cond))
                s.add_all([AlignmentSample(ts=r[0] * bucket + bucket / 2, res=bucket, azimuth=r[1], elevation=r[2],
                                           desired_azimuth=r[3], desired_elevation=r[4], tilt=r[5],
                                           uncertainty=r[6]) for r in rows])
        self.db.write(w)

    async def alignment_history(self, since: float, until: float, max_points: int = 600) -> dict:
        """Averaged into at most max_points buckets (never finer than the stored data)."""
        span = max(until - since, 1.0)
        bucket = span / max_points
        b = func.cast((AlignmentSample.ts - since) / bucket, Integer)
        q = (select(b.label("b"), func.avg(AlignmentSample.ts), func.avg(AlignmentSample.azimuth),
                    func.avg(AlignmentSample.elevation), func.avg(AlignmentSample.desired_azimuth),
                    func.avg(AlignmentSample.desired_elevation), func.avg(AlignmentSample.tilt),
                    func.avg(AlignmentSample.uncertainty), func.count(), func.max(AlignmentSample.res))
             .where(AlignmentSample.ts >= since, AlignmentSample.ts <= until).group_by("b").order_by("b"))
        async with self.db.session() as s:
            rows = (await s.execute(q)).all()
            first = (await s.execute(select(func.min(AlignmentSample.ts)))).scalar_one()
        return {"since": since, "until": until, "first": first, "bucket_s": bucket,
                "fields": ["ts", "azimuth", "elevation", "desired_azimuth", "desired_elevation", "tilt",
                           "uncertainty", "n", "res"],
                "rows": [[round(r[1], 3)] + [round(v, 4) if v is not None else None for v in r[2:8]]
                         + [r[8], r[9]] for r in rows]}

    def save_settings_snapshot(self, settings_json: str) -> None:
        async def w(s):
            await s.merge(SettingRow(key="config", value=settings_json, updated_ts=time.time()))
        self.db.write(w)

    def purge_older_than(self, cutoff_ts: float, rollup_cutoff_ts: Optional[float] = None) -> None:
        """Aggregate numeric samples older than cutoff into hourly rollups, then delete them.
        Only whole hours are aggregated (the cutoff is floored to the hour) so an hour is never
        split between two rollup rows."""
        cutoff_ts = cutoff_ts - cutoff_ts % 3600

        async def w(s):
            for table, model in METRIC_TABLES.items():
                hour = func.cast(model.ts / 3600, Integer) * 3600
                q = (select(hour.label("h"), model.metric, model.source, model.unit, model.quality,
                            func.count(), func.avg(model.value_num), func.min(model.value_num),
                            func.max(model.value_num))
                     .where(model.ts < cutoff_ts, model.value_num.is_not(None))
                     .group_by("h", model.metric, model.source, model.unit, model.quality))
                for h, metric, source, unit, quality, n, avg, mn, mx in (await s.execute(q)).all():
                    s.add(MetricRollup(table=table, ts=float(h), metric=metric, source=source, unit=unit,
                                       quality=quality, n=n, avg=avg, min=mn, max=mx))
            for model in (DishMetric, NetworkMetric, WeatherMetric, SatellitePosition, DishEvent):
                await s.execute(delete(model).where(model.ts < cutoff_ts))
            if rollup_cutoff_ts is not None:
                await s.execute(delete(MetricRollup).where(MetricRollup.ts < rollup_cutoff_ts))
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
        """Detailed samples, preceded by hourly rollups for the part of the range that has
        already been aggregated (those carry "aggregated": true and min/max/n)."""
        model = METRIC_TABLES[table]
        rolled: list[dict] = []
        async with self.db.session() as s:
            first = (await s.execute(select(func.min(model.ts)))).scalar_one()
            if first is None or since < first:
                rq = select(MetricRollup).where(MetricRollup.table == table, MetricRollup.ts >= since - 3600,
                                                MetricRollup.ts <= until)
                if first is not None:
                    rq = rq.where(MetricRollup.ts + 3600 <= first)
                if metric:
                    rq = rq.where(MetricRollup.metric == metric)
                rows = (await s.execute(rq.order_by(MetricRollup.ts).limit(limit))).scalars().all()
                rolled = [{"ts": r.ts + 1800, "metric": r.metric, "value": r.avg, "min": r.min, "max": r.max,
                           "n": r.n, "unit": r.unit, "source": r.source, "quality": r.quality,
                           "aggregated": True} for r in rows]
        q = select(model).where(model.ts >= since, model.ts <= until)
        if metric:
            q = q.where(model.metric == metric)
        q = q.order_by(model.ts.desc()).limit(limit)
        async with self.db.session() as s:
            rows = (await s.execute(q)).scalars().all()
        return rolled + [{"ts": r.ts, "metric": r.metric,
                          "value": r.value_text if r.value_text is not None else r.value_num,
                          "unit": r.unit, "source": r.source, "quality": r.quality} for r in reversed(rows)]

    async def positions_range(self) -> tuple[Optional[float], Optional[float], int]:
        async with self.db.session() as s:
            lo, hi, n = (await s.execute(select(func.min(SatellitePosition.ts), func.max(SatellitePosition.ts),
                                                func.count(func.distinct(SatellitePosition.ts))))).one()
        return lo, hi, n

    async def positions_at(self, at: float, window: float) -> tuple[Optional[float], list[dict]]:
        """The stored sample set closest to `at` (within +-window seconds)."""
        async with self.db.session() as s:
            ts = (await s.execute(select(SatellitePosition.ts)
                                  .where(SatellitePosition.ts.between(at - window, at + window))
                                  .order_by(func.abs(SatellitePosition.ts - at)).limit(1))).scalar_one_or_none()
            if ts is None:
                return None, []
            rows = (await s.execute(select(SatellitePosition).where(SatellitePosition.ts == ts))).scalars().all()
        return ts, [{"norad_id": r.norad_id, "azimuth_deg": r.azimuth_deg, "elevation_deg": r.elevation_deg,
                     "range_km": r.range_km, "latitude": r.latitude, "longitude": r.longitude,
                     "altitude_km": r.altitude_km, "quality": r.quality} for r in rows]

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
                                ("satellite_positions", SatellitePosition), ("metric_rollups", MetricRollup),
                                ("alignment_samples", AlignmentSample)):
                out[name] = (await s.execute(select(func.count()).select_from(model))).scalar_one()
        return out
