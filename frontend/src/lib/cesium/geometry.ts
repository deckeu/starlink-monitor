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
