"""CelesTrak OMM download, validation and last-known-good caching."""
from __future__ import annotations

import datetime as dt
import json
import logging
import time
from pathlib import Path

import httpx

log = logging.getLogger("celestrak")
REQUIRED = ("OBJECT_NAME", "NORAD_CAT_ID", "EPOCH", "MEAN_MOTION", "ECCENTRICITY", "INCLINATION",
            "RA_OF_ASC_NODE", "ARG_OF_PERICENTER", "MEAN_ANOMALY", "BSTAR")
MAX_EPOCH_AGE_DAYS = 30


class ValidationError(ValueError):
    pass


def validate(records, now: float | None = None) -> list[dict]:
    """Return the usable records; raise if the dataset as a whole looks wrong."""
    if not isinstance(records, list):
        raise ValidationError(f"expected a JSON array, got {type(records).__name__}")
    if len(records) < 100:
        raise ValidationError(f"only {len(records)} records - refusing to replace the cache")
    now = now or time.time()
    good, bad = [], 0
    for r in records:
        try:
            if not isinstance(r, dict) or any(k not in r for k in REQUIRED):
                raise ValueError("missing fields")
            epoch = dt.datetime.fromisoformat(str(r["EPOCH"])).replace(tzinfo=dt.timezone.utc).timestamp()
            if not (now - MAX_EPOCH_AGE_DAYS * 86400 <= epoch <= now + 3 * 86400):
                raise ValueError("epoch out of range")
            int(r["NORAD_CAT_ID"])
            if not (0 < float(r["MEAN_MOTION"]) < 20 and 0 <= float(r["ECCENTRICITY"]) < 1):
                raise ValueError("implausible elements")
            good.append(r)
        except (ValueError, TypeError):
            bad += 1
    if len(good) < 0.9 * len(records):
        raise ValidationError(f"{bad} of {len(records)} records invalid")
    # de-duplicate by catalogue number, keeping the newest epoch
    by_id: dict[int, dict] = {}
    for r in good:
        k = int(r["NORAD_CAT_ID"])
        if k not in by_id or str(r["EPOCH"]) > str(by_id[k]["EPOCH"]):
            by_id[k] = r
    return list(by_id.values())


async def fetch(url: str, fallback_url: str = "") -> tuple[list[dict], str]:
    errors = []
    for u in [x for x in (url, fallback_url) if x]:
        try:
            async with httpx.AsyncClient(timeout=60, follow_redirects=True,
                                         headers={"User-Agent": "starlink-monitor/0.1 (personal desktop app)"}) as c:
                r = await c.get(u)
                r.raise_for_status()
                try:
                    data = r.json()
                except json.JSONDecodeError:
                    raise ValidationError(f"not JSON: {r.text[:80]!r}")
            return validate(data), u
        except Exception as e:  # try the fallback
            errors.append(f"{u}: {type(e).__name__}: {e}"[:300])
            log.warning("OMM fetch failed: %s", errors[-1])
    raise RuntimeError("; ".join(errors))


def cache_path(data_dir: Path) -> Path:
    return data_dir / "omm_cache.json"


def save_cache(data_dir: Path, records: list[dict], source: str, retrieved: float) -> None:
    p = cache_path(data_dir)
    tmp = p.with_suffix(".tmp")
    tmp.write_text(json.dumps({"source": source, "retrieved": retrieved, "records": records}))
    tmp.replace(p)


def load_cache(data_dir: Path) -> tuple[list[dict], str | None, float | None]:
    try:
        d = json.loads(cache_path(data_dir).read_text())
        return d["records"], d["source"], d["retrieved"]
    except (OSError, ValueError, KeyError):
        return [], None, None
