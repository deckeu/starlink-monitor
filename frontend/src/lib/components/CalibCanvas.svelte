<script lang="ts">
  // Live calibration (ported from the old calibration.py): two graphs - horizontal aim
  // (azimuth) and vertical aim (elevation) - over the selected window, each with the dish's
  // target (desired aim) and a golden "optimal" band around it. Samples arrive in ~20 batches/s
  // (only values the dish actually refreshed, ~40/s); drawn every display frame as straight
  // segments between samples, shifted back by the backend's settle delay so every sample is in before it is drawn.
  import { onMount } from "svelte";
  import { axisDrag, dragTime, dragValue, panRange, type Range } from "../axisdrag";
  import { theme } from "../theme.svelte";

  let { samples, rangeS = 5, band = 1, lagS = 0.25 }:
    { samples: () => number[][]; rangeS?: number; band?: number; lagS?: number } = $props();

  // colours follow the system light/dark theme (read every frame)
  const C = $derived.by(() => { const p = theme.c; return { card: p.card, grid: p.line, muted: p.muted, fg: p.fg, teal: p.teal,
              pink: p.pink, gold: p.gold, amber: p.amber }; });
  const GRAPHS = $derived([{ key: 1, target: 3, name: "HORIZONTAL (azimuth)", color: C.teal },
                           { key: 2, target: 4, name: "VERTICAL (elevation)", color: C.pink }]);
  const MIN_SPAN = 8;                       // degrees: smallest range = +-4 deg around the target

  let wrap: HTMLDivElement, canvas: HTMLCanvasElement;
  let W = 0, H = 0, dpr = 1;
  const scale: Record<number, { lo: number; hi: number }> = {};
  // TradingView-style manual ranges from dragging the axis labels (null/absent = automatic)
  const yMan: Record<number, Range | null> = {};
  let spanS = $state<number | null>(null);
  const MAX_SPAN_S = 300;                                 // the live buffer (Alignment.svelte) keeps ~5 min               // manual time window (s)
  // panned back in time: fixed right edge (unix s); null = follow "now"
  let endT = $state<number | null>(null);
  $effect(() => { rangeS; spanS = null; endT = null; });  // a range button resets time zoom + pan
  // last drawn layout, CSS px, for hit-testing the axis zones
  let layout: { L: number; R: number; T: number; B: number }[] = [];

  function wrapAz(v: number, ref: number) { let d = v - ref; while (d > 180) d -= 360; while (d < -180) d += 360; return ref + d; }

  function draw() {
    const g = canvas.getContext("2d")!;
    g.clearRect(0, 0, W, H);
    const rows = samples();
    const win = spanS ?? rangeS;
    const live = Date.now() / 1000 - lagS;
    if (endT !== null && endT >= live) endT = null;      // caught up with live: follow again
    const now = endT ?? live, t0 = now - win;
    const gh = H / 2;
    GRAPHS.forEach((gr, i) => {
      const top = i * gh, L = 46 * dpr, R = W - 10 * dpr, T = top + 40 * dpr, B = top + gh - 22 * dpr;
      layout[i] = { L: L / dpr, R: R / dpr, T: T / dpr, B: B / dpr };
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
      const k = 0.15, man = yMan[gr.key];
      scale[gr.key] = man ? { ...man } : { lo: cur.lo + (want.lo - cur.lo) * k, hi: cur.hi + (want.hi - cur.hi) * k };
      const { lo: ylo, hi: yhi } = scale[gr.key];
      const y = (v: number) => B - ((v - ylo) / (yhi - ylo)) * (B - T);
      const x = (t: number) => L + ((t - t0) / win) * (R - L);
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
        const span = yhi - ylo, dd = span < 0.3 ? 3 : span < 3 ? 2 : 1;
        g.fillText(`${v.toFixed(dd)}°`, L - 5 * dpr, yy);
      }
      g.setLineDash([]); g.textAlign = "center"; g.textBaseline = "top";
      for (let j = 0; j <= 5; j++) {
        const s = win * (5 - j) / 5;
        const back = (endT !== null ? live - endT : 0) + s;
        g.fillText(j === 5 && endT === null ? "now" : back >= 60 ? `-${+(back / 60).toFixed(1)} min` : `-${+back.toFixed(1)} s`,
                   L + ((R - L) * j) / 5, B + 5 * dpr);
      }
      // curve
      g.save(); g.beginPath(); g.rect(L, T - 6 * dpr, R - L, B - T + 12 * dpr); g.clip();
      g.strokeStyle = gr.color; g.lineWidth = 2 * dpr; g.beginPath();
      const pts = vis.map((r, j) => [x(r[0]), y(vals[j])]);
      // straight segments between the measured samples (a spline overshoots between noisy
      // samples and wiggles; straight lines never show values the dish did not report)
      if (pts.length) {
        g.lineJoin = "round";
        g.moveTo(pts[0][0], pts[0][1]);
        for (let j = 1; j < pts.length; j++) g.lineTo(pts[j][0], pts[j][1]);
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

    // which axis zone is under the pointer: {kind:"y", key} over a graph's value labels,
    // {kind:"x"} over a graph's time labels
    const zone = (e: MouseEvent) => {
      const r = canvas.getBoundingClientRect(), px = e.clientX - r.left, py = e.clientY - r.top;
      for (let i = 0; i < layout.length; i++) {
        const l = layout[i];
        if (px < l.L && py >= l.T - 6 && py <= l.B + 6) return { kind: "y" as const, key: GRAPHS[i].key };
        if (px >= l.L && px <= l.R && py > l.B && py <= l.B + 22) return { kind: "x" as const, key: 0 };
        if (px >= l.L && px <= l.R && py >= l.T && py <= l.B) return { kind: "pan" as const, key: GRAPHS[i].key, i };
      }
      return null;
    };
    let z: ReturnType<typeof zone> = null, y0: Range | null = null, s0 = 0, e0 = 0;
    const off = axisDrag(canvas, {
      begin: (e) => {
        z = zone(e);
        if (!z) return false;
        if (z.kind === "y" || z.kind === "pan") y0 = { ...(yMan[z.key] ?? scale[z.key]) };
        s0 = spanS ?? rangeS;
        e0 = endT ?? Date.now() / 1000 - lagS;
        return true;
      },
      move: (dx, dy) => {
        if (z?.kind === "y" && y0) yMan[z.key] = dragValue(y0, dy);
        else if (z?.kind === "pan" && y0) {
          const l = layout[z.i];
          yMan[z.key] = panRange(y0, dy, l.B - l.T, 1);                   // drag down = higher values
          endT = panRange({ lo: e0 - s0, hi: e0 }, dx, l.R - l.L, -1).hi;  // drag right = back in time
        }
        else if (z?.kind === "x") {
          const r = dragTime({ lo: -s0, hi: 0 }, dx);
          spanS = Math.min(MAX_SPAN_S, Math.max(0.5, r.hi - r.lo));
        }
      },
      reset: (e) => {
        const zz = zone(e);
        if (zz?.kind === "y") yMan[zz.key] = null;
        else if (zz?.kind === "x") { spanS = null; endT = null; }
        else if (zz?.kind === "pan") { yMan[zz.key] = null; spanS = null; endT = null; }
      },
    });
    const hover = (e: PointerEvent) => {
      if (e.buttons) return;
      const zz = zone(e);
      canvas.style.cursor = zz?.kind === "y" ? "ns-resize" : zz?.kind === "x" ? "ew-resize" : zz?.kind === "pan" ? "grab" : "";
      canvas.title = zz?.kind === "y" || zz?.kind === "x" ? "Drag to scale · double-click for auto" : "";
    };
    canvas.addEventListener("pointermove", hover);
    let raf = 0;
    const loop = () => { raf = requestAnimationFrame(loop); draw(); };
    raf = requestAnimationFrame(loop);
    return () => { cancelAnimationFrame(raf); ro.disconnect(); off(); canvas.removeEventListener("pointermove", hover); };
  });
</script>

<div bind:this={wrap} class="wrap"><canvas bind:this={canvas}></canvas></div>

<style>.wrap { width: 100%; } canvas { display: block; touch-action: none; }</style>
