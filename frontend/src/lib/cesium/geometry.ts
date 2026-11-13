// Pure geometry helpers for the globe (no Cesium import: unit-testable, cheap).

export const EARTH_KM = 6371;

/** Ground (great-circle) range, km, from the observer to the point below a satellite at
 *  `shellKm` seen at elevation `elDeg` - the radius of the visibility footprint. */
export function footprintRadiusKm(elDeg: number, shellKm: number): number {
  const e = (elDeg * Math.PI) / 180;
  const psi = Math.acos((EARTH_KM / (EARTH_KM + shellKm)) * Math.cos(e)) - e;
  return psi * EARTH_KM;
}

/** Destination point (deg) from lat/lon along azimuth for a great-circle distance (km). */
export function destination(latDeg: number, lonDeg: number, azDeg: number, km: number): [number, number] {
  const d = km / EARTH_KM, a = (azDeg * Math.PI) / 180;
  const p1 = (latDeg * Math.PI) / 180, l1 = (lonDeg * Math.PI) / 180;
  const p2 = Math.asin(Math.sin(p1) * Math.cos(d) + Math.cos(p1) * Math.sin(d) * Math.cos(a));
  const l2 = l1 + Math.atan2(Math.sin(a) * Math.sin(d) * Math.cos(p1), Math.cos(d) - Math.sin(p1) * Math.sin(p2));
  return [(p2 * 180) / Math.PI, ((((l2 * 180) / Math.PI) + 540) % 360) - 180];
}

/** Unit ENU direction for azimuth/elevation (deg). */
export function enuDir(azDeg: number, elDeg: number): [number, number, number] {
  const a = (azDeg * Math.PI) / 180, e = (elDeg * Math.PI) / 180;
  return [Math.sin(a) * Math.cos(e), Math.cos(a) * Math.cos(e), Math.sin(e)];
}

/** Direction (az, el in deg) of a ray at angle `offDeg` from the axis (az, el), rotated by
 *  `phiDeg` around it: traces the rim of a cone, e.g. the dish's field of view. */
export function coneRim(azDeg: number, elDeg: number, offDeg: number, phiDeg: number): [number, number] {
  const r = Math.PI / 180;
  const b = enuDir(azDeg, elDeg);
  // two unit vectors perpendicular to the axis: "right" (horizontal) and "up-ish"
  const u1: [number, number, number] = [Math.cos(azDeg * r), -Math.sin(azDeg * r), 0];
  const u2: [number, number, number] = [b[1] * u1[2] - b[2] * u1[1], b[2] * u1[0] - b[0] * u1[2], b[0] * u1[1] - b[1] * u1[0]];
  const c = Math.cos(offDeg * r), s = Math.sin(offDeg * r), cp = Math.cos(phiDeg * r), sp = Math.sin(phiDeg * r);
  const v = [0, 1, 2].map((i) => c * b[i] + s * (cp * u1[i] + sp * u2[i]));
  const az = ((Math.atan2(v[0], v[1]) / r) + 360) % 360;
  const el = Math.asin(Math.max(-1, Math.min(1, v[2]))) / r;
  return [az, el];
}

/** Point (lat, lon deg) on the ground below where a ray from the observer at (az, el) crosses the
 *  satellite shell. Rays below the horizon are clamped to it (the dish cannot see through Earth). */
export function shellPoint(latDeg: number, lonDeg: number, azDeg: number, elDeg: number, shellKm: number): [number, number] {
  return destination(latDeg, lonDeg, azDeg, footprintRadiusKm(Math.max(0, elDeg), shellKm));
}
