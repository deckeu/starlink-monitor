<script lang="ts">
  // Canvas polar sky plot, redrawn every display frame from the interpolated satellite
  // positions. Centre = zenith, rim = horizon, north up, east right.
  // Satellites: CALCULATED. Dish boresight / desired boresight: OBSERVED (diagnostics).
  //
  // View: mouse wheel zooms around the cursor (1x = the full sky = maximum zoom-out, up to
  // MAX_ZOOM), drag pans while zoomed, double-click resets. Grid and markers are drawn
  // per frame in screen space (always crisp). The map backdrop is layered: the full-view
  // image (scaled while zooming), then a sharp image rendered by the backend for the exact
  // current view, requested shortly after the view stops changing.
  import { onMount } from "svelte";
  import type { SkyPoint } from "../sky";
  import { apiBlob } from "../api/client";
  import { theme } from "../theme.svelte";

  let { points, minElevation = 10, selected = null, boresight = null, desired = null, onpick, onstats,
        mapStyle = "none", mapInfo = null, onmapstate, onview }:
    { points: () => SkyPoint[]; minElevation?: number; selected?: number | null;
      mapStyle?: string; mapInfo?: { attribution: string; dim: number } | null;
      onmapstate?: (s: { loading: boolean; error: string }) => void;
      onview?: (v: { zoom: number }) => void;
      boresight?: { az: number; el: number } | null; desired?: { az: number; el: number } | null;
      onpick?: (norad: number) => void; onstats?: (s: { fps: number; frameMs: number; drawMs: number }) => void } = $props();

  const MAX_ZOOM = 32;
  const VIEW_SETTLE_MS = 300;

  let wrap: HTMLDivElement;
  let canvas: HTMLCanvasElement;
  let size = 0, dpr = 1;
  let hover: { x: number; y: number } | null = null;
  let last: SkyPoint[] = [];

  // view: unzoomed plot point (c + ox, c + oy) is shown at the canvas centre, magnified `zoom`x
  let zoom = 1, ox = 0, oy = 0;          // plain vars: read every frame, not reactive on purpose
  let zoomed = $state(false);            // for the template (grab cursor)
  type MapLayer = { img: ImageBitmap; zoom: number; ox: number; oy: number; key: string };
  let baseMap: MapLayer | null = null;      // full view (zoom 1)
  let viewMap: MapLayer | null = null;      // sharp render of a zoomed view
  let viewTimer: ReturnType<typeof setTimeout> | null = null;
  let viewReq = "";

  // colours follow the system light/dark theme (read every frame)
  const C = $derived.by(() => { const p = theme.c; return { horizon: p.horizon, line: p.line, ring: p.ring, mask: p.teal + "88",
              muted: p.muted, sat: p.blue, sel: p.pink, dish: p.teal, desired: p.amber, text: p.fg, bg: p.bg, bgRgb: p.bgRgb }; });

  const c = () => size / 2;
  const R = () => size / 2 - 14 * dpr;
  /** unzoomed plot point -> screen */
  const toScreen = (bx: number, by: number) => ({ x: (bx - c() - ox) * zoom + c(), y: (by - c() - oy) * zoom + c() });
  /** screen -> unzoomed plot point */
  const toBase = (sx: number, sy: number) => ({ x: (sx - c()) / zoom + c() + ox, y: (sy - c()) / zoom + c() + oy });
  function baseXY(az: number, el: number) {
    const r = (R() * (90 - el)) / 90, a = (az * Math.PI) / 180;
    return { x: c() + r * Math.sin(a), y: c() - r * Math.cos(a) };
  }
  function xy(az: number, el: number) {
    const b = baseXY(az, el);
    return toScreen(b.x, b.y);
  }

  function clampView() {
    zoom = Math.min(MAX_ZOOM, Math.max(1, zoom));
    if (zoom <= 1.0001) { zoom = 1; ox = 0; oy = 0; return; }
    // keep the view inside the plot: the visible half-width is c/zoom
    const lim = Math.max(0, R() + 14 * dpr - c() / zoom);
    ox = Math.max(-lim, Math.min(lim, ox));
    oy = Math.max(-lim, Math.min(lim, oy));
  }

  function viewChanged() {
    clampView();
    zoomed = zoom > 1;
    onview?.({ zoom });
    if (viewTimer) clearTimeout(viewTimer);
    if (zoom > 1 && mapStyle !== "none") viewTimer = setTimeout(loadViewMap, VIEW_SETTLE_MS);
  }

  function drawLayer(g: CanvasRenderingContext2D, L: MapLayer) {
    // a layer rendered for view (Lz, Lo) shown in the current view (zoom, o)
    const s = zoom / L.zoom;
    const tx = c() + (L.ox - ox) * zoom - c() * s, ty = c() + (L.oy - oy) * zoom - c() * s;
    g.drawImage(L.img, tx, ty, size * s, size * s);
  }

  function draw() {
    const g = canvas.getContext("2d")!;
    const cc = c(), r = R() * zoom, cen = toScreen(cc, cc);
    g.clearRect(0, 0, size, size);
    // sky disc + map
    g.save();
    g.beginPath(); g.arc(cen.x, cen.y, r, 0, 2 * Math.PI); g.clip();
    g.fillStyle = C.horizon; g.fillRect(0, 0, size, size);
    if (mapStyle !== "none") {
      if (baseMap) drawLayer(g, baseMap);
      if (viewMap && zoom > 1) drawLayer(g, viewMap);
      if ((baseMap || viewMap) && mapInfo?.dim) { g.fillStyle = `rgba(${C.bgRgb},${mapInfo.dim})`; g.fillRect(0, 0, size, size); }
    }
    g.restore();
    // grid (screen space, crisp at any zoom)
    g.lineWidth = dpr;
    g.strokeStyle = C.line; g.beginPath(); g.arc(cen.x, cen.y, r, 0, 2 * Math.PI); g.stroke();
    g.strokeStyle = C.ring;
    for (const e of [30, 60]) { g.beginPath(); g.arc(cen.x, cen.y, (r * (90 - e)) / 90, 0, 2 * Math.PI); g.stroke(); }
    g.beginPath(); g.moveTo(cen.x - r, cen.y); g.lineTo(cen.x + r, cen.y); g.moveTo(cen.x, cen.y - r); g.lineTo(cen.x, cen.y + r); g.stroke();
    g.strokeStyle = C.mask; g.setLineDash([3 * dpr, 3 * dpr]);
    g.beginPath(); g.arc(cen.x, cen.y, (r * (90 - minElevation)) / 90, 0, 2 * Math.PI); g.stroke(); g.setLineDash([]);
    g.fillStyle = C.muted; g.font = `${10 * dpr}px Noto Sans, sans-serif`; g.textAlign = "center"; g.textBaseline = "middle";
    g.fillText("N", cen.x, cen.y - r - 7 * dpr); g.fillText("S", cen.x, cen.y + r + 7 * dpr);
    g.fillText("E", cen.x + r + 7 * dpr, cen.y); g.fillText("W", cen.x - r - 7 * dpr, cen.y);
    g.font = `${8 * dpr}px Noto Sans, sans-serif`;
    g.fillText("30°", cen.x + 3 * dpr, cen.y - (r * 60) / 90 + 6 * dpr); g.fillText("60°", cen.x + 3 * dpr, cen.y - (r * 30) / 90 + 6 * dpr);

    // satellites + dish
    last = points();
    const r0 = 2.3 * dpr;
    g.fillStyle = C.sat;
    g.beginPath();
    for (const p of last) {
      if (p.norad_id === selected) continue;
      const { x, y } = xy(p.azimuth_deg, p.elevation_deg);
      if (x < -5 || y < -5 || x > size + 5 || y > size + 5) continue;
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
      g.fillStyle = C.sel; g.strokeStyle = C.bg; g.lineWidth = dpr;
      g.beginPath(); g.arc(x, y, 4.5 * dpr, 0, 2 * Math.PI); g.fill(); g.stroke();
    }
    if (hover && !drag?.moved) {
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
    if (zoom > 1) {   // zoom badge
      g.font = `bold ${10 * dpr}px Noto Sans, sans-serif`; g.textAlign = "left"; g.textBaseline = "top";
      const t = `${zoom.toFixed(zoom < 10 ? 1 : 0)}×`;
      g.fillStyle = `rgba(${C.bgRgb},.75)`; g.fillRect(4 * dpr, 4 * dpr, g.measureText(t).width + 8 * dpr, 16 * dpr);
      g.fillStyle = C.text; g.fillText(t, 8 * dpr, 7 * dpr);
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

  // ---- interaction
  function onWheel(e: WheelEvent) {
    e.preventDefault();
    const p = local(e);
    const anchor = toBase(p.x, p.y);                       // keep this plot point under the cursor
    const steps = e.deltaMode === 1 ? e.deltaY / 3 : e.deltaY / 100;
    zoom = Math.min(MAX_ZOOM, Math.max(1, zoom * Math.pow(1.25, -steps)));
    ox = anchor.x - c() - (p.x - c()) / zoom;
    oy = anchor.y - c() - (p.y - c()) / zoom;
    viewChanged();
  }
  let drag: { x: number; y: number; ox: number; oy: number; moved: boolean } | null = null;
  // touch: two fingers pinch-zoom around their midpoint (the page itself never zooms)
  const touches = new Map<number, { x: number; y: number }>();
  let pinch: { d: number; zoom: number; anchor: { x: number; y: number } } | null = null;
  function zoomAt(p: { x: number; y: number }, anchor: { x: number; y: number }, z: number) {
    zoom = Math.min(MAX_ZOOM, Math.max(1, z));
    ox = anchor.x - c() - (p.x - c()) / zoom;
    oy = anchor.y - c() - (p.y - c()) / zoom;
    if (zoom <= 1) { ox = 0; oy = 0; }
    viewChanged();
  }
  const mid = () => { const [a, b] = [...touches.values()]; return { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2, d: Math.hypot(a.x - b.x, a.y - b.y) }; };
  function onDown(e: PointerEvent) {
    if (e.pointerType === "mouse" && e.button !== 0) return;
    const p = local(e);
    if (e.pointerType !== "mouse") {
      canvas.setPointerCapture(e.pointerId);
      touches.set(e.pointerId, p);
      if (touches.size === 2) { const m = mid(); pinch = { d: m.d, zoom, anchor: toBase(m.x, m.y) }; drag = null; return; }
    }
    drag = { x: p.x, y: p.y, ox, oy, moved: false };
  }
  function onMove(e: PointerEvent) {
    const p = local(e);
    if (e.pointerType === "mouse") hover = p;
    if (touches.has(e.pointerId)) touches.set(e.pointerId, p);
    if (pinch && touches.size >= 2) { const m = mid(); zoomAt(m, pinch.anchor, pinch.zoom * (m.d / Math.max(1, pinch.d))); return; }
    if (!drag) return;
    const dx = p.x - drag.x, dy = p.y - drag.y;
    if (!drag.moved && Math.hypot(dx, dy) < 4 * dpr) return;
    if (zoom <= 1) return;                                 // nothing to pan at full view
    drag.moved = true;
    ox = drag.ox - dx / zoom; oy = drag.oy - dy / zoom;
    viewChanged();
  }
  function onUp(e: PointerEvent) {
    const wasPinch = !!pinch;
    touches.delete(e.pointerId);
    if (touches.size < 2) pinch = null;
    if (wasPinch) { drag = null; return; }
    if (!drag) return;
    const wasDrag = drag.moved;
    drag = null;
    if (!wasDrag) { const p = local(e); const h = nearest(p.x, p.y); if (h) onpick?.(h.norad_id); }
  }
  function reset() { zoom = 1; ox = 0; oy = 0; viewMap = null; viewChanged(); }

  // ---- map layers
  async function loadBaseMap() {
    if (!size || mapStyle === "none") { baseMap = viewMap = null; return; }
    const key = `${mapStyle}|${size}|${dpr}`;
    if (baseMap?.key === key) return;
    onmapstate?.({ loading: true, error: "" });
    try {
      const blob = await apiBlob(`/api/map/sky?style=${mapStyle}&size=${size}&margin=${14 * dpr}`);
      if (`${mapStyle}|${size}|${dpr}` !== key) return;
      baseMap = { img: await createImageBitmap(blob), zoom: 1, ox: 0, oy: 0, key };
      onmapstate?.({ loading: false, error: "" });
    } catch (e: any) {
      baseMap = null; onmapstate?.({ loading: false, error: e.message });
    }
    if (zoom > 1) loadViewMap();
  }
  async function loadViewMap() {
    if (!size || mapStyle === "none" || zoom <= 1) return;
    const v = { zoom: +zoom.toFixed(4), ox: +ox.toFixed(2), oy: +oy.toFixed(2) };
    const key = `${mapStyle}|${size}|${dpr}|${v.zoom}|${v.ox}|${v.oy}`;
    if (viewMap?.key === key) return;
    viewReq = key;
    onmapstate?.({ loading: true, error: "" });
    try {
      const blob = await apiBlob(`/api/map/sky?style=${mapStyle}&size=${size}&margin=${14 * dpr}&zoom=${v.zoom}&ox=${v.ox}&oy=${v.oy}`);
      if (viewReq !== key) return;                         // superseded by a newer view
      viewMap = { img: await createImageBitmap(blob), ...v, key };
      onmapstate?.({ loading: false, error: "" });
    } catch (e: any) {
      if (viewReq === key) onmapstate?.({ loading: false, error: e.message });
    }
  }

  onMount(() => {
    const resize = () => {
      dpr = window.devicePixelRatio || 1;
      const css = Math.min(wrap.clientWidth, 460);
      const newSize = Math.round(css * dpr);
      if (newSize !== size && size) { const f = newSize / size; ox *= f; oy *= f; viewMap = null; }
      size = newSize;
      canvas.width = canvas.height = size;
      canvas.style.width = canvas.style.height = `${css}px`;
      loadBaseMap();
      viewChanged();
    };
    const ro = new ResizeObserver(resize);
    ro.observe(wrap);
    resize();
    canvas.addEventListener("wheel", onWheel, { passive: false });
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);

    // render loop on display frames, capped at TARGET_FPS (120)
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
    return () => {
      cancelAnimationFrame(raf); ro.disconnect();
      canvas.removeEventListener("wheel", onWheel); window.removeEventListener("pointerup", onUp); window.removeEventListener("pointercancel", onUp);
      if (viewTimer) clearTimeout(viewTimer);
    };
  });

  $effect(() => { mapStyle; viewMap = null; loadBaseMap(); });
</script>

<div bind:this={wrap} class="wrap">
  <canvas bind:this={canvas} class:zoomed
          onpointerdown={onDown}
          onpointermove={onMove}
          onpointerleave={(e) => { if (e.pointerType === "mouse") hover = null; }}
          ondblclick={reset}></canvas>
</div>

<style>
  .wrap { width: 100%; display: flex; justify-content: center; }
  canvas { display: block; cursor: crosshair; touch-action: none; }
  canvas.zoomed { cursor: grab; }
  canvas.zoomed:active { cursor: grabbing; }
</style>
