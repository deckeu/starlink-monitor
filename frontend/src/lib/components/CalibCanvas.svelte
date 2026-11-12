<script lang="ts">
  // Live calibration (ported from the old calibration.py): two graphs - horizontal aim
  // (azimuth) and vertical aim (elevation) - over the selected window, each with the dish's
  // target (desired aim) and a golden "optimal" band around it. Samples arrive in ~20 batches/s
  // (only values the dish actually refreshed, ~40/s); drawn every display frame as a smooth
  // Catmull-Rom curve, shifted back by the measured answer delay so the line never jumps.
  import { onMount } from "svelte";

  let { samples, rangeS = 5, band = 1, lagS = 0.25 }:
    { samples: () => number[][]; rangeS?: number; band?: number; lagS?: number } = $props();

  const C = { card: "#1e2328", grid: "#2c3238", muted: "#8b949e", fg: "#f2f4f5", teal: "#39c5bb",
              pink: "#ff69b4", gold: "#ffc94d", amber: "#f0b429" };
  const GRAPHS = [{ key: 1, target: 3, name: "HORIZONTAL (azimuth)", color: C.teal },
                  { key: 2, target: 4, name: "VERTICAL (elevation)", color: C.pink }];
  const MIN_SPAN = 8;                       // degrees: smallest range = +-4 deg around the target

  let wrap: HTMLDivElement, canvas: HTMLCanvasElement;
  let W = 0, H = 0, dpr = 1;
  const scale: Record<number, { lo: number; hi: number }> = {};

  function wrapAz(v: number, ref: number) { let d = v - ref; while (d > 180) d -= 360; while (d < -180) d += 360; return ref + d; }

  function draw() {
    const g = canvas.getContext("2d")!;
    g.clearRect(0, 0, W, H);
    const rows = samples();
    const now = Date.now() / 1000 - lagS, t0 = now - rangeS;
    const gh = H / 2;
    GRAPHS.forEach((gr, i) => {
      const top = i * gh, L = 46 * dpr, R = W - 10 * dpr, T = top + 40 * dpr, B = top + gh - 22 * dpr;
      g.fillStyle = C.card; g.fillRect(0, top + 2 * dpr, W, gh - 4 * dpr);
      const vis = rows.filter((r) => r[0] >= t0 - 1);
      const last = rows[rows.length - 1];
      const target = last ? last[gr.target] : null;
      const vals = vis.map((r) => (gr.key === 1 && target != null ? wrapAz(r[1], target) : r[gr.key]));
      // y range: data + target, at least MIN_SPAN, smoothed so it does not jump every frame
      let lo = Infinity, hi = -Infinity;
      for (const v of vals) { lo = Math.min(lo, v); hi = Math.max(hi, v); }
      if (target != null) { lo = Math.min(lo, target - MIN_SPAN / 2); hi = Math.max(hi, target + MIN_SPAN / 2); }
      if (!isFinite(lo)) { lo = 0; hi = MIN_SPAN; }
      const pad = (hi - lo) * 0.08;
      const want = { lo: lo - pad, hi: hi + pad }, cur = scale[gr.key] ?? want;
      const k = 0.15;
      scale[gr.key] = { lo: cur.lo + (want.lo - cur.lo) * k, hi: cur.hi + (want.hi - cur.hi) * k };
      const { lo: ylo, hi: yhi } = scale[gr.key];
      const y = (v: number) => B - ((v - ylo) / (yhi - ylo)) * (B - T);
      const x = (t: number) => L + ((t - t0) / rangeS) * (R - L);
      // optimal band + target line
      if (target != null) {
        const yt = y(target + band), yb = y(target - band);
        const grad = g.createLinearGradient(0, yt - 10 * dpr, 0, yb + 10 * dpr);
        grad.addColorStop(0, "rgba(255,201,77,0)"); grad.addColorStop(0.15, "rgba(255,201,77,0.16)");
        grad.addColorStop(0.85, "rgba(255,201,77,0.16)"); grad.addColorStop(1, "rgba(255,201,77,0)");
        g.fillStyle = grad; g.fillRect(L, yt - 10 * dpr, R - L, yb - yt + 20 * dpr);
        g.strokeStyle = C.gold; g.lineWidth = dpr; g.setLineDash([4 * dpr, 4 * dpr]);
        g.beginPath(); g.moveTo(L, y(target)); g.lineTo(R, y(target)); g.stroke(); g.setLineDash([]);
        g.fillStyle = C.gold; g.font = `${9 * dpr}px Noto Sans, sans-serif`; g.textAlign = "right"; g.textBaseline = "bottom";
        g.fillText(`target ${target.toFixed(2)}°  ·  optimal ±${band}°`, R - 4 * dpr, yt - 2 * dpr);
      }
      // grid
      g.strokeStyle = C.grid; g.lineWidth = dpr; g.setLineDash([2 * dpr, 4 * dpr]);
      g.fillStyle = C.muted; g.font = `${9 * dpr}px Noto Sans, sans-serif`; g.textAlign = "right"; g.textBaseline = "middle";
      for (let j = 0; j <= 2; j++) {
        const v = ylo + ((yhi - ylo) * (j + 0.5)) / 3, yy = y(v);
        g.beginPath(); g.moveTo(L, yy); g.lineTo(R, yy); g.stroke();
        g.fillText(`${v.toFixed(1)}°`, L - 5 * dpr, yy);
      }
      g.setLineDash([]); g.textAlign = "center"; g.textBaseline = "top";
      for (let j = 0; j <= 5; j++) {
        const s = rangeS * (5 - j) / 5;
        g.fillText(j === 5 ? "now" : s >= 60 ? `-${(s / 60).toFixed(s % 60 ? 1 : 0)} min` : `-${+s.toFixed(1)} s`,
                   L + ((R - L) * j) / 5, B + 5 * dpr);
      }
      // curve
      g.save(); g.beginPath(); g.rect(L, T - 6 * dpr, R - L, B - T + 12 * dpr); g.clip();
      g.strokeStyle = gr.color; g.lineWidth = 2 * dpr; g.beginPath();
      const pts = vis.map((r, j) => [x(r[0]), y(vals[j])]);
      if (pts.length) {
        g.moveTo(pts[0][0], pts[0][1]);
        for (let j = 0; j < pts.length - 1; j++) {
          const p0 = pts[j - 1] ?? pts[j], p1 = pts[j], p2 = pts[j + 1], p3 = pts[j + 2] ?? p2;
          g.bezierCurveTo(p1[0] + (p2[0] - p0[0]) / 6, p1[1] + (p2[1] - p0[1]) / 6,
                          p2[0] - (p3[0] - p1[0]) / 6, p2[1] - (p3[1] - p1[1]) / 6, p2[0], p2[1]);
        }
      }
      g.stroke(); g.restore();
      // header: name, big current value, offset to target
      g.textAlign = "left"; g.textBaseline = "top";
      g.fillStyle = gr.color; g.font = `bold ${9 * dpr}px Noto Sans, sans-serif`; g.fillText(gr.name, 10 * dpr, top + 8 * dpr);
      if (last) {
        const v = gr.key === 1 && target != null ? wrapAz(last[1], target) : last[gr.key];
        g.fillStyle = C.fg; g.font = `bold ${17 * dpr}px Noto Sans, sans-serif`;
        g.fillText(`${(gr.key === 1 ? ((v % 360) + 360) % 360 : v).toFixed(2)}°`, 10 * dpr, top + 20 * dpr);
        if (target != null) {
          const d = v - target, ok = Math.abs(d) <= band;
          g.font = `${10 * dpr}px Noto Sans, sans-serif`; g.textAlign = "right";
          g.fillStyle = ok ? C.gold : C.amber;
          g.fillText(`${d >= 0 ? "+" : ""}${d.toFixed(2)}° from target${ok ? "  ✓ optimal" : ""}`, R, top + 24 * dpr);
        }
      } else {
        g.fillStyle = C.muted; g.font = `${11 * dpr}px Noto Sans, sans-serif`; g.fillText("waiting for the dish…", 10 * dpr, top + 22 * dpr);
      }
    });
  }

  onMount(() => {
    const resize = () => {
      dpr = window.devicePixelRatio || 1;
      W = Math.round(wrap.clientWidth * dpr); H = Math.round(380 * dpr);
      canvas.width = W; canvas.height = H;
      canvas.style.width = `${wrap.clientWidth}px`; canvas.style.height = "380px";
    };
    const ro = new ResizeObserver(resize); ro.observe(wrap); resize();
    let raf = 0;
    const loop = () => { raf = requestAnimationFrame(loop); draw(); };
    raf = requestAnimationFrame(loop);
    return () => { cancelAnimationFrame(raf); ro.disconnect(); };
  });
</script>

<div bind:this={wrap} class="wrap"><canvas bind:this={canvas}></canvas></div>

<style>.wrap { width: 100%; } canvas { display: block; }</style>
