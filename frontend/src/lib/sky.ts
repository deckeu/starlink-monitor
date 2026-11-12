// Smooth client-side satellite motion from the 1 Hz "sky" feed.
//
// Each packet carries exact SGP4 positions (observer-relative East/North/Up, km) on a
// whole-second grid: t, t+1, t+2. We keep a short per-satellite sample buffer and evaluate a
// centripetal-free uniform Catmull-Rom spline at the current time: it passes exactly through
// every SGP4 sample and has a continuous tangent across the 1 s boundaries, so the motion has
// no jumps or kinks. Interpolating in Cartesian ENU (not az/el) avoids azimuth wrap-around and
// zenith singularities; az/el/range are derived per frame.

export interface SkyPoint {
  norad_id: number;
  name: string;
  azimuth_deg: number;
  elevation_deg: number;
  range_km: number;
}

type Sample = [number, number, number, number]; // t (unix s), e, n, u (km)

const KEEP_S = 4; // seconds of history kept per satellite (spline needs one point before t)

export class SkyInterpolator {
  private sats = new Map<number, { name: string; s: Sample[] }>();
  minElevation = 10;
  lastPacketTs = 0;

  ingest(pkt: any) {
    if (!pkt?.available) return;
    this.minElevation = pkt.min_elevation;
    this.lastPacketTs = pkt.ts;
    const step = pkt.step_s ?? 1;
    const seen = new Set<number>();
    for (const [id, name, samples] of pkt.sats as [number, string, number[][]][]) {
      seen.add(id);
      let rec = this.sats.get(id);
      if (!rec) this.sats.set(id, (rec = { name, s: [] }));
      const fresh: Sample[] = samples.map((p, k) => [pkt.ts + k * step, p[0], p[1], p[2]]);
      // newer packet wins for overlapping instants; keep older history before it
      const first = fresh[0][0] - 1e-3;
      rec.s = rec.s.filter((x) => x[0] < first && x[0] > pkt.ts - KEEP_S).concat(fresh);
    }
    // satellites that left the feed: drop once their samples are exhausted
    for (const [id, rec] of this.sats)
      if (!seen.has(id) && rec.s[rec.s.length - 1][0] < pkt.ts) this.sats.delete(id);
  }

  clear() {
    this.sats.clear();
  }

  /** Positions at unix time t (seconds), above the elevation threshold. */
  at(t: number, includeBelow = false): SkyPoint[] {
    const out: SkyPoint[] = [];
    for (const [id, rec] of this.sats) {
      const p = evalSpline(rec.s, t);
      if (!p) continue;
      const [e, n, u] = p;
      const r = Math.hypot(e, n, u);
      const el = (Math.asin(u / r) * 180) / Math.PI;
      if (!includeBelow && el < this.minElevation) continue;
      let az = (Math.atan2(e, n) * 180) / Math.PI;
      if (az < 0) az += 360;
      out.push({ norad_id: id, name: rec.name, azimuth_deg: az, elevation_deg: el, range_km: r });
    }
    return out;
  }

  /** Raw interpolated ENU positions (km) at unix time t, above the threshold unless includeBelow. */
  enuAt(t: number, includeBelow = false): { norad_id: number; name: string; e: number; n: number; u: number }[] {
    const out = [];
    for (const [id, rec] of this.sats) {
      const p = evalSpline(rec.s, t);
      if (!p) continue;
      const [e, n, u] = p;
      if (!includeBelow && (Math.asin(u / Math.hypot(e, n, u)) * 180) / Math.PI < this.minElevation) continue;
      out.push({ norad_id: id, name: rec.name, e, n, u });
    }
    return out;
  }

  get size() {
    return this.sats.size;
  }
}

/** Uniform Catmull-Rom through the samples (1 s spacing), with a linear fallback at the ends. */
function evalSpline(s: Sample[], t: number): [number, number, number] | null {
  const n = s.length;
  if (n === 0) return null;
  if (t <= s[0][0]) return n > 1 && s[0][0] - t < 1.5 ? lerp(s[0], s[1], t) : [s[0][1], s[0][2], s[0][3]];
  if (t >= s[n - 1][0]) {
    // past the newest sample (packet late): continue along the last segment for up to 1.5 s
    if (n > 1 && t - s[n - 1][0] < 1.5) return lerp(s[n - 2], s[n - 1], t);
    return null;
  }
  let i = 0;
  while (i < n - 2 && s[i + 1][0] <= t) i++;
  const p1 = s[i], p2 = s[i + 1];
  const p0 = i > 0 ? s[i - 1] : mirror(p2, p1);
  const p3 = i + 2 < n ? s[i + 2] : mirror(p1, p2);
  const u = (t - p1[0]) / (p2[0] - p1[0]);
  const u2 = u * u, u3 = u2 * u;
  const out: [number, number, number] = [0, 0, 0];
  for (let k = 1; k <= 3; k++) {
    out[k - 1] = 0.5 * (2 * p1[k] + (-p0[k] + p2[k]) * u + (2 * p0[k] - 5 * p1[k] + 4 * p2[k] - p3[k]) * u2
                        + (-p0[k] + 3 * p1[k] - 3 * p2[k] + p3[k]) * u3);
  }
  return out;
}

function lerp(a: Sample, b: Sample, t: number): [number, number, number] {
  const u = (t - a[0]) / (b[0] - a[0]);
  return [a[1] + (b[1] - a[1]) * u, a[2] + (b[2] - a[2]) * u, a[3] + (b[3] - a[3]) * u];
}

function mirror(a: Sample, b: Sample): Sample {
  // phantom point beyond b, continuing the a -> b direction (keeps the end tangent sensible)
  return [2 * b[0] - a[0], 2 * b[1] - a[1], 2 * b[2] - a[2], 2 * b[3] - a[3]];
}
