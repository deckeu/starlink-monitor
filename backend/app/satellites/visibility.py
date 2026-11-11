"""Observer-relative geometry: azimuth/elevation/range, sub-satellite points and passes.

Visibility here is purely geometric (above the elevation threshold). It does NOT mean the
satellite serves, or is eligible to serve, the dish.
"""
from __future__ import annotations

import datetime as dt

import numpy as np
from skyfield.api import wgs84

from .propagation import Constellation, timescale

WGS84_A = 6378.137
WGS84_F = 1 / 298.257223563
WGS84_E2 = WGS84_F * (2 - WGS84_F)


def observer_ecef_km(lat: float, lon: float, alt_m: float) -> np.ndarray:
    return np.asarray(wgs84.latlon(lat, lon, elevation_m=alt_m).itrs_xyz.km, dtype=float)


def enu_matrix(lat: float, lon: float) -> np.ndarray:
    la, lo = np.radians(lat), np.radians(lon)
    return np.array([[-np.sin(lo), np.cos(lo), 0.0],
                     [-np.sin(la) * np.cos(lo), -np.sin(la) * np.sin(lo), np.cos(la)],
                     [np.cos(la) * np.cos(lo), np.cos(la) * np.sin(lo), np.sin(la)]])


def ecef_to_geodetic(r: np.ndarray) -> tuple[np.ndarray, np.ndarray, np.ndarray]:
    """Vectorized ECEF [N,3] km -> (lat deg, lon deg, height km), Bowring's method."""
    x, y, z = r[:, 0], r[:, 1], r[:, 2]
    b = WGS84_A * (1 - WGS84_F)
    ep2 = (WGS84_A ** 2 - b ** 2) / b ** 2
    p = np.hypot(x, y)
    th = np.arctan2(z * WGS84_A, p * b)
    lat = np.arctan2(z + ep2 * b * np.sin(th) ** 3, p - WGS84_E2 * WGS84_A * np.cos(th) ** 3)
    lon = np.arctan2(y, x)
    n = WGS84_A / np.sqrt(1 - WGS84_E2 * np.sin(lat) ** 2)
    h = p / np.cos(lat) - n
    return np.degrees(lat), np.degrees(lon), h


def snapshot(con: Constellation, when: dt.datetime, observer: dict | None,
             min_elevation: float) -> dict:
    """Positions of every satellite at `when`; az/el/range only if the observer is known."""
    r, bad = con.itrs_km(when)
    lat, lon, h = ecef_to_geodetic(r)
    out = {"ts": when.timestamp(), "count": len(con), "invalid": int(bad.sum()),
           "lat": lat, "lon": lon, "alt": h, "bad": bad, "az": None, "el": None, "range": None,
           "visible_idx": np.array([], dtype=int)}
    if observer:
        o = observer_ecef_km(observer["latitude"], observer["longitude"], observer.get("altitude_m") or 0.0)
        enu = (r - o) @ enu_matrix(observer["latitude"], observer["longitude"]).T
        rng = np.linalg.norm(enu, axis=1)
        el = np.degrees(np.arcsin(np.clip(enu[:, 2] / rng, -1, 1)))
        az = np.degrees(np.arctan2(enu[:, 0], enu[:, 1])) % 360
        out.update(az=az, el=el, range=rng)
        vis = np.where((el >= min_elevation) & ~bad)[0]
        out["visible_idx"] = vis[np.argsort(-el[vis])]
    return out


def sky_state(con: Constellation, when: dt.datetime, observer: dict, min_elevation: float,
              steps: int = 3, step_s: float = 1.0, margin_deg: float = 3.0) -> dict:
    """Observer-relative ENU positions (km) at when + k*step_s for k = 0..steps-1, for every
    satellite above (min_elevation - margin) at any of those instants.

    Exact SGP4 samples; the frontend interpolates between them (Catmull-Rom in ENU) for smooth
    sub-second motion. Each 1 Hz packet covers the next ~2 s, so a late packet never leaves
    the renderer without data.
    """
    o = observer_ecef_km(observer["latitude"], observer["longitude"], observer.get("altitude_m") or 0.0)
    m = enu_matrix(observer["latitude"], observer["longitude"]).T
    ps, bad, vis = [], None, None
    for k in range(steps):
        r, b = con.itrs_km(when + dt.timedelta(seconds=k * step_s))
        p = (r - o) @ m
        el = np.degrees(np.arcsin(np.clip(p[:, 2] / np.linalg.norm(p, axis=1), -1, 1)))
        ps.append(p)
        bad = b if bad is None else (bad | b)
        v = el >= min_elevation - margin_deg
        vis = v if vis is None else (vis | v)
    idx = np.where(vis & ~bad)[0]
    return {"ts": when.timestamp(), "step_s": step_s, "idx": idx,
            "p": np.stack([p[idx] for p in ps], axis=1)}          # [n, steps, 3]


def passes(con: Constellation, norad_id: int, observer: dict, hours_forward: float,
           min_elevation: float) -> list[dict]:
    """Rise/culminate/set windows for one satellite (Skyfield find_events)."""
    i = con.index.get(int(norad_id))
    if i is None:
        raise KeyError(norad_id)
    sat = con.sats[i]
    ts = timescale()
    t0 = ts.now()
    t1 = ts.tt_jd(t0.tt + hours_forward / 24)
    topos = wgs84.latlon(observer["latitude"], observer["longitude"],
                         elevation_m=observer.get("altitude_m") or 0.0)
    times, events = sat.find_events(topos, t0, t1, altitude_degrees=min_elevation)
    out, cur = [], {}
    for t, ev in zip(times, events):
        alt, az, dist = (sat - topos).at(t).altaz()
        p = {"ts": float(t.utc_datetime().timestamp()), "azimuth_deg": round(float(az.degrees), 2),
             "elevation_deg": round(float(alt.degrees), 2), "range_km": round(float(dist.km), 1)}
        if ev == 0:
            cur = {"rise": p}
        elif ev == 1:
            cur["culminate"] = p
        else:
            cur["set"] = p
            out.append(cur)
            cur = {}
    if cur:
        out.append(cur)
    return [{"norad_id": int(norad_id), "quality": "predicted", **w} for w in out]
