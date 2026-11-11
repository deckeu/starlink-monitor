<script lang="ts">
  // Canvas polar sky plot, redrawn on every display frame (requestAnimationFrame) from the
  // interpolated satellite positions. Centre = zenith, rim = horizon, north up, east right.
  // Satellites: CALCULATED. Dish boresight / desired boresight: OBSERVED (diagnostics).
  import { onMount } from "svelte";
  import type { SkyPoint } from "../sky";
  import { apiBlob } from "../api/client";

  let { points, minElevation = 10, selected = null, boresight = null, desired = null, onpick, onstats,
        mapStyle = "none", mapInfo = null, onmapstate }:
    { points: () => SkyPoint[]; minElevation?: number; selected?: number | null;
      mapStyle?: string; mapInfo?: { attribution: string; dim: number } | null;
      onmapstate?: (s: { loading: boolean; error: string }) => void;
      boresight?: { az: number; el: number } | null; desired?: { az: number; el: number } | null;
      onpick?: (norad: number) => void; onstats?: (s: { fps: number; frameMs: number; drawMs: number }) => void } = $props();

  let wrap: HTMLDivElement;
  let canvas: HTMLCanvasElement;
  let bg: HTMLCanvasElement | null = null;          // cached static layer
  let size = 0, dpr = 1;
  let hover: { x: number; y: number } | null = null;
  let mapImg: ImageBitmap | null = null;
  let mapKey = "";
  let last: SkyPoint[] = [];

  const C = { horizon: "#11161b", line: "#2c3238", ring: "#2c3238", mask: "#39c5bb66", muted: "#8b949e",
              sat: "#6cb6ff", sel: "#ff69b4", dish: "#39c5bb", desired: "#f0b429", text: "#f2f4f5", bg: "#15181c" };

  const R = () => size / 2 - 14 * dpr;
  function xy(az: number, el: number) {
    const r = (R() * (90 - el)) / 90, a = (az * Math.PI) / 180;
    return { x: size / 2 + r * Math.sin(a), y: size / 2 - r * Math.cos(a) };
  }

  function drawBackground() {
    bg = document.createElement("canvas");
    bg.width = bg.height = size;
    const g = bg.getContext("2d")!;
    const c = size / 2, r = R();
    g.fillStyle = C.horizon; g.strokeStyle = C.line; g.lineWidth = dpr;
    g.beginPath(); g.arc(c, c, r, 0, 2 * Math.PI); g.fill();
    if (mapImg && mapStyle !== "none") {
      // ground below each sky direction at the Starlink shell (backend-warped, same projection)
      g.save(); g.beginPath(); g.arc(c, c, r, 0, 2 * Math.PI); g.clip();
      g.drawImage(mapImg, 0, 0, size, size);
      if (mapInfo?.dim) { g.fillStyle = `rgba(17,22,27,${mapInfo.dim})`; g.fillRect(0, 0, size, size); }
      g.restore();
    }
    g.beginPath(); g.arc(c, c, r, 0, 2 * Math.PI); g.stroke();
    g.strokeStyle = C.ring;
    for (const e of [30, 60]) { g.beginPath(); g.arc(c, c, (r * (90 - e)) / 90, 0, 2 * Math.PI); g.stroke(); }
    g.beginPath(); g.moveTo(c - r, c); g.lineTo(c + r, c); g.moveTo(c, c - r); g.lineTo(c, c + r); g.stroke();
    g.strokeStyle = C.mask; g.setLineDash([3 * dpr, 3 * dpr]);
    g.beginPath(); g.arc(c, c, (r * (90 - minElevation)) / 90, 0, 2 * Math.PI); g.stroke(); g.setLineDash([]);
    g.fillStyle = C.muted; g.font = `${10 * dpr}px Noto Sans, sans-serif`; g.textAlign = "center"; g.textBaseline = "middle";
    g.fillText("N", c, c - r - 7 * dpr); g.fillText("S", c, c + r + 7 * dpr);
    g.fillText("E", c + r + 7 * dpr, c); g.fillText("W", c - r - 7 * dpr, c);
    g.font = `${8 * dpr}px Noto Sans, sans-serif`;
    g.fillText("30°", c + 3 * dpr, c - (r * 60) / 90 + 6 * dpr); g.fillText("60°", c + 3 * dpr, c - (r * 30) / 90 + 6 * dpr);
  }

  function draw() {
    const g = canvas.getContext("2d")!;
    g.clearRect(0, 0, size, size);
    if (bg) g.drawImage(bg, 0, 0);
    last = points();
    const r0 = 2.3 * dpr;
    g.fillStyle = C.sat;
    g.beginPath();
    for (const p of last) {
      if (p.norad_id === selected) continue;
      const { x, y } = xy(p.azimuth_deg, p.elevation_deg);
      g.moveTo(x + r0, y); g.arc(x, y, r0, 0, 2 * Math.PI);
    }
    g.fill();
    if (desired) {
      const d = xy(desired.az, desired.el);
      g.strokeStyle = C.desired; g.lineWidth = dpr; g.setLineDash([2 * dpr, 2 * dpr]);
      g.beginPath(); g.arc(d.x, d.y, 7 * dpr, 0, 2 * Math.PI); g.stroke(); g.setLineDash([]);
    }
    if (boresight) {
      const b = xy(boresight.az, boresight.el), k = 7 * dpr;
      g.strokeStyle = C.dish; g.lineWidth = 2 * dpr;
      g.beginPath(); g.moveTo(b.x - k, b.y); g.lineTo(b.x + k, b.y); g.moveTo(b.x, b.y - k); g.lineTo(b.x, b.y + k); g.stroke();
    }
    const sel = last.find((p) => p.norad_id === selected);
    if (sel) {
      const { x, y } = xy(sel.azimuth_deg, sel.elevation_deg);
      g.fillStyle = C.sel; g.strokeStyle = "#fff"; g.lineWidth = dpr;
      g.beginPath(); g.arc(x, y, 4.5 * dpr, 0, 2 * Math.PI); g.fill(); g.stroke();
    }
    if (hover) {
      const h = nearest(hover.x, hover.y);
      if (h) {
        const { x, y } = xy(h.azimuth_deg, h.elevation_deg);
        g.strokeStyle = C.text; g.lineWidth = dpr;
        g.beginPath(); g.arc(x, y, 6 * dpr, 0, 2 * Math.PI); g.stroke();
        const txt = `${h.name}  az ${h.azimuth_deg.toFixed(1)}°  el ${h.elevation_deg.toFixed(1)}°  ${h.range_km.toFixed(0)} km`;
        g.font = `bold ${11 * dpr}px Noto Sans, sans-serif`;
        const w = g.measureText(txt).width + 10 * dpr;
        const tx = Math.min(Math.max(x - w / 2, 2), size - w - 2), ty = y > 40 * dpr ? y - 26 * dpr : y + 12 * dpr;
        g.fillStyle = C.bg; g.fillRect(tx, ty, w, 18 * dpr);
        g.strokeStyle = C.sat; g.strokeRect(tx, ty, w, 18 * dpr);
        g.fillStyle = C.text; g.textAlign = "left"; g.textBaseline = "middle";
        g.fillText(txt, tx + 5 * dpr, ty + 9 * dpr);
      }
    }
  }

  function nearest(px: number, py: number): SkyPoint | null {
    let best: SkyPoint | null = null, bd = (10 * dpr) ** 2;
    for (const p of last) {
      const { x, y } = xy(p.azimuth_deg, p.elevation_deg);
      const d = (x - px) ** 2 + (y - py) ** 2;
      if (d < bd) { bd = d; best = p; }
    }
    return best;
  }

  const local = (e: MouseEvent) => {
    const b = canvas.getBoundingClientRect();
    return { x: (e.clientX - b.left) * dpr, y: (e.clientY - b.top) * dpr };
  };

  onMount(() => {
    const resize = () => {
      dpr = window.devicePixelRatio || 1;
      const css = Math.min(wrap.clientWidth, 460);
      size = Math.round(css * dpr);
      canvas.width = canvas.height = size;
      canvas.style.width = canvas.style.height = `${css}px`;
      drawBackground();
      loadMap();
    };
    const ro = new ResizeObserver(resize);
    ro.observe(wrap);
    resize();

    // render loop on display frames, capped at TARGET_FPS (120): every frame on a 120 Hz
    // screen, every second refresh on 240 Hz, every frame (=60) where the display is slower.
    const TARGET_FPS = 120;
    const MIN_FRAME_MS = 1000 / TARGET_FPS;
    let raf = 0, prev = performance.now(), lastDraw = 0, frames = 0, acc = 0, drawAcc = 0, statT = prev;
    const loop = (now: number) => {
      raf = requestAnimationFrame(loop);
      if (now - lastDraw < MIN_FRAME_MS - 1) return;     // 1 ms tolerance for vblank jitter
      lastDraw = now;
      const t0 = performance.now();
      draw();
      drawAcc += performance.now() - t0;
      frames++; acc += now - prev; prev = now;
      if (now - statT >= 1000) {
        onstats?.({ fps: (frames * 1000) / (now - statT), frameMs: acc / frames, drawMs: drawAcc / frames });
        frames = 0; acc = 0; drawAcc = 0; statT = now;
      }
    };
    raf = requestAnimationFrame(loop);
    return () => { cancelAnimationFrame(raf); ro.disconnect(); };
  });

  $effect(() => { minElevation; mapInfo; if (size) drawBackground(); });

  // (re)load the warped map when the style or the canvas size changes
  async function loadMap() {
    if (!size || mapStyle === "none") { mapImg = null; mapKey = ""; drawBackground(); return; }
    const key = `${mapStyle}|${size}|${dpr}`;
    if (key === mapKey) return;
    mapKey = key;
    onmapstate?.({ loading: true, error: "" });
    try {
      const blob = await apiBlob(`/api/map/sky?style=${mapStyle}&size=${size}&margin=${14 * dpr}`);
      if (key !== mapKey) return;                       // a newer request superseded this one
      mapImg = await createImageBitmap(blob);
      onmapstate?.({ loading: false, error: "" });
    } catch (e: any) {
      if (key === mapKey) { mapImg = null; onmapstate?.({ loading: false, error: e.message }); }
    }
    drawBackground();
  }
  $effect(() => { mapStyle; loadMap(); });
</script>

<div bind:this={wrap} class="wrap">
  <canvas bind:this={canvas}
          onmousemove={(e) => (hover = local(e))}
          onmouseleave={() => (hover = null)}
          onclick={(e) => { const p = local(e); const h = nearest(p.x, p.y); if (h) onpick?.(h.norad_id); }}></canvas>
</div>

<style>
  .wrap { width: 100%; display: flex; justify-content: center; }
  canvas { display: block; cursor: crosshair; }
</style>
