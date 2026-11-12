"""SQLAlchemy models for the tables in spec section 6."""
from __future__ import annotations

from sqlalchemy import Boolean, Float, Index, Integer, String, Text
from sqlalchemy.orm import DeclarativeBase, Mapped, mapped_column


class Base(DeclarativeBase):
    pass


class _MetricRow:
    """Shared columns: every stored value keeps timestamp, source, metric, value, unit, quality."""
    id: Mapped[int] = mapped_column(Integer, primary_key=True)
    ts: Mapped[float] = mapped_column(Float, index=True)
    source: Mapped[str] = mapped_column(String(64))
    metric: Mapped[str] = mapped_column(String(64), index=True)
    value_num: Mapped[float | None] = mapped_column(Float, nullable=True)
    value_text: Mapped[str | None] = mapped_column(String(256), nullable=True)
    unit: Mapped[str | None] = mapped_column(String(16), nullable=True)
    quality: Mapped[str] = mapped_column(String(12))


class DishMetric(_MetricRow, Base):
    __tablename__ = "dish_metrics"


class NetworkMetric(_MetricRow, Base):
    __tablename__ = "network_metrics"


class WeatherMetric(_MetricRow, Base):
    __tablename__ = "weather_metrics"
    latitude: Mapped[float | None] = mapped_column(Float, nullable=True)
    longitude: Mapped[float | None] = mapped_column(Float, nullable=True)


class DishEvent(Base):
    """Connection changes, diagnostic events, alerts and collector failures."""
    __tablename__ = "dish_events"
    id: Mapped[int] = mapped_column(Integer, primary_key=True)
    ts: Mapped[float] = mapped_column(Float, index=True)
    source: Mapped[str] = mapped_column(String(64))
    kind: Mapped[str] = mapped_column(String(32))          # connection | alert | diagnostic | collector
    severity: Mapped[str] = mapped_column(String(8))       # info | warning | error
    message: Mapped[str] = mapped_column(Text)
    data: Mapped[str | None] = mapped_column(Text, nullable=True)   # JSON


class SatelliteElement(Base):
    """Cached OMM records (one row per satellite, replaced on each successful refresh)."""
    __tablename__ = "satellite_elements"
    norad_id: Mapped[int] = mapped_column(Integer, primary_key=True)
    name: Mapped[str] = mapped_column(String(64))
    epoch: Mapped[str] = mapped_column(String(32))
    omm: Mapped[str] = mapped_column(Text)                 # JSON record as received
    source: Mapped[str] = mapped_column(String(256))
    retrieved_ts: Mapped[float] = mapped_column(Float)


class SatellitePosition(Base):
    """Selected calculated position samples (visible satellites only, every persist interval)."""
    __tablename__ = "satellite_positions"
    id: Mapped[int] = mapped_column(Integer, primary_key=True)
    ts: Mapped[float] = mapped_column(Float, index=True)
    norad_id: Mapped[int] = mapped_column(Integer, index=True)
    azimuth_deg: Mapped[float] = mapped_column(Float)
    elevation_deg: Mapped[float] = mapped_column(Float)
    range_km: Mapped[float] = mapped_column(Float)
    latitude: Mapped[float] = mapped_column(Float)
    longitude: Mapped[float] = mapped_column(Float)
    altitude_km: Mapped[float] = mapped_column(Float)
    quality: Mapped[str] = mapped_column(String(12), default="calculated")


class AlignmentSample(Base):
    """Dish aim samples (observed, get_status). `res` = seconds one row represents: the raw
    sample interval, or 15 / 300 after the retention job averaged older rows."""
    __tablename__ = "alignment_samples"
    id: Mapped[int] = mapped_column(Integer, primary_key=True)
    ts: Mapped[float] = mapped_column(Float, index=True)
    res: Mapped[float] = mapped_column(Float)
    azimuth: Mapped[float] = mapped_column(Float)
    elevation: Mapped[float] = mapped_column(Float)
    desired_azimuth: Mapped[float | None] = mapped_column(Float, nullable=True)
    desired_elevation: Mapped[float | None] = mapped_column(Float, nullable=True)
    tilt: Mapped[float | None] = mapped_column(Float, nullable=True)
    uncertainty: Mapped[float | None] = mapped_column(Float, nullable=True)


class MetricRollup(Base):
    """Hourly aggregate of detailed samples older than the retention window (spec 6:
    aggregate older data before deletion). Keeps the original source/unit/quality."""
    __tablename__ = "metric_rollups"
    id: Mapped[int] = mapped_column(Integer, primary_key=True)
    table: Mapped[str] = mapped_column(String(16))           # dish | network | weather
    ts: Mapped[float] = mapped_column(Float, index=True)     # start of the hour (unix s)
    metric: Mapped[str] = mapped_column(String(64), index=True)
    source: Mapped[str] = mapped_column(String(64))
    unit: Mapped[str | None] = mapped_column(String(16), nullable=True)
    quality: Mapped[str] = mapped_column(String(12))
    n: Mapped[int] = mapped_column(Integer)
    avg: Mapped[float] = mapped_column(Float)
    min: Mapped[float] = mapped_column(Float)
    max: Mapped[float] = mapped_column(Float)


class SettingRow(Base):
    """Mirror of the validated user configuration (history of changes)."""
    __tablename__ = "settings"
    key: Mapped[str] = mapped_column(String(64), primary_key=True)
    value: Mapped[str] = mapped_column(Text)
    updated_ts: Mapped[float] = mapped_column(Float)


Index("ix_dish_metrics_metric_ts", DishMetric.metric, DishMetric.ts)
Index("ix_rollups_table_metric_ts", MetricRollup.table, MetricRollup.metric, MetricRollup.ts)
Index("ix_network_metrics_metric_ts", NetworkMetric.metric, NetworkMetric.ts)
