"""The single metric shape used everywhere (collectors -> DB -> API -> UI).

Every value carries its source and a quality so calculated or predicted data can never be
mistaken for a dish measurement.
"""
from __future__ import annotations

import time
from dataclasses import asdict, dataclass, field
from typing import Literal, Optional, Union

Quality = Literal["observed", "calculated", "predicted", "unavailable"]
Value = Union[float, int, bool, str, None]


@dataclass
class Metric:
    metric: str
    value: Value
    unit: Optional[str]
    source: str
    quality: Quality
    ts: float = field(default_factory=time.time)
    note: Optional[str] = None

    def to_dict(self) -> dict:
        return asdict(self)


def unavailable(metric: str, source: str, unit: Optional[str] = None, note: str | None = None) -> Metric:
    return Metric(metric, None, unit, source, "unavailable", note=note)
