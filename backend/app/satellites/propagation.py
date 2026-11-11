"""Orbit propagation for the whole constellation.

Each OMM record is loaded with Skyfield (EarthSatellite.from_omm, SGP4 underneath). Positions
for all satellites at one instant are computed in one vectorized SGP4 call (sgp4 SatrecArray)
and rotated TEME -> ITRS with Skyfield's TEME_to_ITRF, so a ~10k constellation propagates in
milliseconds every cycle.
"""
from __future__ import annotations

import datetime as dt

import numpy as np
from sgp4.api import SatrecArray
from skyfield.api import EarthSatellite, load
from skyfield.sgp4lib import theta_GMST1982

_ts = load.timescale()


def timescale():
    return _ts


class Constellation:
    def __init__(self, records: list[dict]):
        self.sats: list[EarthSatellite] = []
        self.meta: list[dict] = []
        for r in records:
            try:
                s = EarthSatellite.from_omm(_ts, r)
            except Exception:
                continue
            self.sats.append(s)
            self.meta.append({"norad_id": int(r["NORAD_CAT_ID"]), "name": r.get("OBJECT_NAME", ""),
                              "object_id": r.get("OBJECT_ID"), "epoch": r.get("EPOCH")})
        self.norad = np.array([m["norad_id"] for m in self.meta], dtype=np.int64)
        self.index = {int(n): i for i, n in enumerate(self.norad)}
        self._array = SatrecArray([s.model for s in self.sats]) if self.sats else None
        epochs = [dt.datetime.fromisoformat(m["epoch"]).replace(tzinfo=dt.timezone.utc).timestamp()
                  for m in self.meta if m["epoch"]]
        self.newest_epoch = max(epochs) if epochs else None
        self.oldest_epoch = min(epochs) if epochs else None

    def __len__(self):
        return len(self.sats)

    def itrs_km(self, when: dt.datetime) -> tuple[np.ndarray, np.ndarray]:
        """Earth-fixed (ITRS) positions [N,3] in km at `when`, plus an error mask [N]."""
        t = _ts.from_datetime(when)
        # same time arguments Skyfield's EarthSatellite.at() uses (UTC-based jd for SGP4,
        # UT1 for the TEME -> ITRS rotation)
        fraction = t.tai_fraction - t._leap_seconds() / 86400.0
        e, r, v = self._array.sgp4(np.array([t.whole]), np.array([fraction]))
        r = r[:, 0, :]                                   # [N,3] TEME km
        bad = (e[:, 0] != 0) | ~np.isfinite(r).all(axis=1)
        # TEME -> ITRS exactly as skyfield.sgp4lib.TEME_to_ITRF with xp = yp = 0 (its default):
        # a rotation about z by -GMST(1982). Applied directly because TEME_to_ITRF's velocity
        # term does not broadcast over many satellites, and only positions are needed here.
        theta, _ = theta_GMST1982(t.whole, t.ut1_fraction)
        c, s = np.cos(theta), np.sin(theta)
        rot = np.array([[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]])
        return r @ rot.T, bad
