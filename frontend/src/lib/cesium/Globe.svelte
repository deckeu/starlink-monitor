<script lang="ts">
  import { theme } from "../theme.svelte";
  // CesiumJS globe (spec section 8 / M4). Orbital maths stays in Python: the globe receives
  // plain coordinates (the 1 Hz ENU sky feed, interpolated by SkyInterpolator, plus REST
  // tracks/positions) and only converts them to Earth-fixed Cartesian.
  //
  // Entities are created once and updated in place (PointPrimitiveCollection); satellites
  // that enter/leave visibility add/remove only their own point. Imagery comes from the
  // backend's tile cache (same providers as the sky map); no Cesium ion, no terrain.
  import { onMount } from "svelte";
  import "cesium/Build/Cesium/Widgets/widgets.css";
  import {
    Cartesian2, Cartesian3, Color, CesiumWidget, Credit, Ellipsoid, ImageryLayer, LabelCollection,
    LabelStyle, Matrix4, PointPrimitiveCollection, PolylineCollection, Material, Resource,
    ScreenSpaceEventHandler, ScreenSpaceEventType, Transforms, UrlTemplateImageryProvider, VerticalOrigin,
    Math as CMath, defined, type PointPrimitive,
  } from "cesium";
  import { clientLog, connection } from "../api/client";
  import type { SkyInterpolator } from "../sky";
  import { coneRim, destination, footprintRadiusKm, shellPoint } from "./geometry";

  type Obs = { latitude: number; longitude: number; altitude_m?: number | null };
  let { sky, observer, minElevation = 10, shellKm = 550, selected = null, boresight = null, desired = null,
        mapStyle = "satellite", attribution = "", showAll = false, track = null, history = null,
        onpick, onstats, onerror }:
    { sky: SkyInterpolator; observer: Obs; minElevation?: number; shellKm?: number; selected?: number | null;
      boresight?: { az: number; el: number } | null; desired?: { az: number; el: number } | null; mapStyle?: string; attribution?: string; showAll?: boolean;
      track?: { samples: number[][] } | null;
      history?: { ts: number; satellites: { norad_id: number; latitude: number; longitude: number; altitude_km: number }[] } | null;
      onpick?: (norad: number) => void; onstats?: (s: { fps: number; points: number; renderer: string }) => void;
      onerror?: (msg: string) => void } = $props();

  const FOV_HALF_DEG = 55;                      // SpaceX spec sheet: Standard dish field of view 110 deg
  const GLOBE_FPS = 30;                         // satellites move < 1 px/frame at globe scale
  const C = { sat: Color.fromCssColorString("#6cb6ff"), sel: Color.fromCssColorString("#ff69b4"),
              all: Color.fromCssColorString("#8b949e").withAlpha(0.55), dish: Color.fromCssColorString("#39c5bb"),
              hist: Color.fromCssColorString("#f0b429"), mask: Color.fromCssColorString("#39c5bb").withAlpha(0.8) ,
              want: Color.fromCssColorString("#f0b429").withAlpha(0.35) };

  let el: HTMLDivElement, credits: HTMLDivElement;
  let widget: CesiumWidget | null = null;
  let ready = $state(false);
  let conn = { base: "", token: "" };
  let obsPts: PointPrimitiveCollection;
  let live: PointPrimitiveCollection, all: PointPrimitiveCollection, hist: PointPrimitiveCollection;
  let lines: PolylineCollection, labels: LabelCollection;
  const livePts = new Map<number, PointPrimitive>();
  let enu2ecef = new Matrix4();
  const scratch = new Cartesian3();

  // Every polyline is created ONCE (with its own material) and afterwards only moved/hidden.
  // Removing and re-adding polylines with fresh Materials on each telemetry update / frame leaked
  // ~30-180 MB/min in the web process (Cesium never frees them), until WebKit killed it at 4 GB.
  const L: Record<string, any> = {};
  function setLine(key: string, positions: Cartesian3[] | null, make: () => { width: number; material: Material }) {
    let l = L[key];
    if (!positions) { if (l) l.show = false; return; }
    if (!l) l = L[key] = lines.add({ positions, ...make() });
    else l.positions = positions;
    l.show = true;
  }
  let obsKey = "", boreKey = "", wantKey = "";

  function imagery(style: string) {
    const { base, token } = conn;
    const provider = new UrlTemplateImageryProvider({
      url: new Resource({ url: `${base}/api/map/tile/${style === "none" ? "dark" : style}/{z}/{x}/{y}`,
                          headers: { Authorization: `Bearer ${token}` } }),
      maximumLevel: style === "satellite" ? 17 : 16,
      credit: new Credit(attribution || ""),
    });
    let reported = false;
    provider.errorEvent.addEventListener((e: any) => {
      if (!reported) { reported = true; onerror?.(`map tiles: ${e?.message ?? e?.error ?? "load failed"}`); }
    });
    return new ImageryLayer(provider);
  }

  function obsCart() {
    return Cartesian3.fromDegrees(observer.longitude, observer.latitude, observer.altitude_m ?? 0);
  }

  function rebuildObserver() {
    if (!ready || !widget) return;
    const k = `${observer.latitude},${observer.longitude},${observer.altitude_m},${minElevation},${shellKm}`;
    if (k === obsKey) return;                      // the parent hands a new object on every update
    obsKey = k;
    enu2ecef = Transforms.eastNorthUpToFixedFrame(obsCart());
    labels.removeAll(); obsPts.removeAll();
    obsPts.add({ position: obsCart(), pixelSize: 9, color: C.dish, outlineColor: Color.BLACK, outlineWidth: 2 });
    labels.add({ position: obsCart(), text: "Dish", font: "12px Noto Sans, sans-serif", fillColor: C.dish,
                 style: LabelStyle.FILL_AND_OUTLINE, outlineWidth: 3, outlineColor: Color.BLACK,
                 verticalOrigin: VerticalOrigin.BOTTOM, pixelOffset: new Cartesian2(0, -10) });
    // visibility footprint: ground below the shell where satellites are above minElevation
    const r = footprintRadiusKm(minElevation, shellKm), ring: number[] = [];
    for (let a = 0; a <= 360; a += 3) { const [la, lo] = destination(observer.latitude, observer.longitude, a, r); ring.push(lo, la); }
    setLine("footprint", Cartesian3.fromDegreesArray(ring),
            () => ({ width: 1.5, material: Material.fromType("PolylineDash", { color: C.mask, dashLength: 12 }) }));
    boreKey = wantKey = "";                        // aim lines start at the dish: redraw them
  }

  /** observer-relative ENU (km) -> Earth-fixed Cartesian (m) */
  function enuToCart(e: number, n: number, u: number, out: Cartesian3) {
    out.x = e * 1000; out.y = n * 1000; out.z = u * 1000;
    return Matrix4.multiplyByPoint(enu2ecef, out, out);
  }

  function updateLive(now: number) {
    const pts = sky.enuAt(now);
    const seen = new Set<number>();
    let los: Cartesian3[] | null = null;
    for (const p of pts) {
      seen.add(p.norad_id);
      let pp = livePts.get(p.norad_id);
      if (!pp) {
        pp = live.add({ pixelSize: 6, color: C.sat, outlineColor: Color.BLACK, outlineWidth: 1, id: p.norad_id });
        livePts.set(p.norad_id, pp);
      }
      pp.position = enuToCart(p.e, p.n, p.u, scratch);
      const isSel = p.norad_id === selected;
      pp.color = isSel ? C.sel : C.sat;
      pp.pixelSize = isSel ? 10 : 6;
      if (isSel) los = [obsCart(), Cartesian3.clone(pp.position)];
    }
    for (const [id, pp] of livePts) if (!seen.has(id)) { live.remove(pp); livePts.delete(id); }
    setLine("los", los, () => ({ width: 1.5, material: Material.fromType("Color", { color: C.sel.withAlpha(0.8) }) }));
    return pts.length;
  }

  // ---- whole constellation (optional, refreshed every 5 s, points reused)
  const allIdx = new Map<number, PointPrimitive>();
  let allTimer: ReturnType<typeof setInterval> | null = null;
  async function refreshAll() {
    if (!widget || !showAll) return;
    try {
      const { base, token } = conn;
      const r = await (await fetch(`${base}/api/satellites/all?compact=1`, { headers: { Authorization: `Bearer ${token}` } })).json();
      if (!r.available || !showAll || !widget) return;
      const seen = new Set<number>();
      for (let i = 0; i < r.count; i++) {
        const id = r.norad_id[i]; seen.add(id);
        let pp = allIdx.get(id);
        if (!pp) { pp = all.add({ pixelSize: 2.5, color: C.all, id }); allIdx.set(id, pp); }
        pp.position = Cartesian3.fromDegrees(r.longitude[i], r.latitude[i], r.altitude_km[i] * 1000, Ellipsoid.WGS84, scratch);
      }
      for (const [id, pp] of allIdx) if (!seen.has(id)) { all.remove(pp); allIdx.delete(id); }
      widget.scene.requestRender();
    } catch (e: any) { onerror?.(`constellation: ${e.message}`); }
  }
  $effect(() => {
    showAll;
    if (!ready || !widget) return;
    if (allTimer) clearInterval(allTimer);
    if (showAll) { refreshAll(); allTimer = setInterval(refreshAll, 5000); }
    else { all.removeAll(); allIdx.clear(); widget.scene.requestRender(); }
  });

  // ---- selected track
  $effect(() => {
    track;
    if (!ready || !widget) return;
    let pos: Cartesian3[] | null = null;
    if (track?.samples?.length) {
      const flat: number[] = [];
      for (const [, la, lo, alt] of track.samples) flat.push(lo, la, alt * 1000);
      pos = Cartesian3.fromDegreesArrayHeights(flat);
    }
    setLine("track", pos, () => ({ width: 2, material: Material.fromType("Color", { color: C.sel.withAlpha(0.7) }) }));
    widget.scene.requestRender();
  });

  // ---- dish aim, only when the dish reports it (observed). Arrows run from the dish to where
  //      its line of sight crosses the satellite shell (visible at globe scale); the ring is the
  //      ground below the part of the shell inside the dish's 110 deg field of view, so it moves
  //      with the aim. Teal = actual, wide transparent gold = desired.
  function aimArrow(aim: { az: number; el: number }) {
    const [la, lo] = shellPoint(observer.latitude, observer.longitude, aim.az, aim.el, shellKm);
    return [obsCart(), Cartesian3.fromDegrees(lo, la, shellKm * 1000)];
  }
  function fovRing(aim: { az: number; el: number }) {
    const ring: number[] = [];
    for (let p = 0; p <= 360; p += 4) {
      const [az, el] = coneRim(aim.az, aim.el, FOV_HALF_DEG, p);
      const [la, lo] = shellPoint(observer.latitude, observer.longitude, az, el, shellKm);
      ring.push(lo, la);
    }
    return Cartesian3.fromDegreesArray(ring);
  }
  $effect(() => {
    boresight; observer; shellKm;
    if (!ready || !widget) return;
    const k = boresight ? `${boresight.az.toFixed(2)},${boresight.el.toFixed(2)},${obsKey}` : "-";
    if (k === boreKey) return;                     // telemetry repeats the same aim every poll
    boreKey = k;
    setLine("bore", boresight ? aimArrow(boresight) : null,
            () => ({ width: 4, material: Material.fromType("PolylineArrow", { color: C.dish }) }));
    setLine("boreFov", boresight ? fovRing(boresight) : null,
            () => ({ width: 2, material: Material.fromType("Color", { color: C.dish }) }));
    widget.scene.requestRender();
  });
  $effect(() => {
    desired; observer; shellKm;
    if (!ready || !widget) return;
    const k = desired ? `${desired.az.toFixed(2)},${desired.el.toFixed(2)},${obsKey}` : "-";
    if (k === wantKey) return;
    wantKey = k;
    setLine("want", desired ? aimArrow(desired) : null,
            () => ({ width: 12, material: Material.fromType("PolylineArrow", { color: C.want }) }));
    setLine("wantFov", desired ? fovRing(desired) : null,
            () => ({ width: 6, material: Material.fromType("Color", { color: C.want }) }));
    widget.scene.requestRender();
  });

  // ---- history scrubber: stored calculated samples replace the live points
  $effect(() => {
    history;
    if (!ready || !widget) return;
    hist.removeAll();
    if (history) {
      for (const s of history.satellites)
        hist.add({ pixelSize: 6, color: s.norad_id === selected ? C.sel : C.hist, outlineColor: Color.BLACK, outlineWidth: 1,
                   id: s.norad_id, position: Cartesian3.fromDegrees(s.longitude, s.latitude, s.altitude_km * 1000) });
    }
    live.show = !history;
    widget.scene.requestRender();
  });

  $effect(() => { observer.latitude; observer.longitude; minElevation; shellKm; if (ready) { rebuildObserver(); widget?.scene.requestRender(); } });
  $effect(() => {
    mapStyle; attribution;
    if (!ready || !widget) return;
    widget.imageryLayers.removeAll();
    widget.imageryLayers.add(imagery(mapStyle));
  });

  // background / ocean colour follow the system light/dark theme
  function applyTheme() {
    if (!widget) return;
    const scene = widget.scene;
    scene.globe.baseColor = Color.fromCssColorString(theme.c.horizon);
    scene.backgroundColor = Color.fromCssColorString(theme.c.bg);
    scene.requestRender();
  }
  $effect(() => { theme.dark; applyTheme(); });

  onMount(() => {
    let raf = 0, handler: ScreenSpaceEventHandler | null = null, dead = false;
    connection().then((c) => { if (!dead) { conn = c; init(); } }).catch((e) => onerror?.(e.message));
    const init = () => {
    try {
      widget = new CesiumWidget(el, {
        baseLayer: false, creditContainer: credits, requestRenderMode: true, maximumRenderTimeChange: Infinity,
        shouldAnimate: false, msaaSamples: 1, useBrowserRecommendedResolution: true,
      });
    } catch (e: any) {
      onerror?.(`3-D globe unavailable: ${e?.message ?? e} (WebGL not available in this webview)`);
      return;
    }
    const scene = widget.scene;
    scene.globe.enableLighting = false;
    scene.globe.showGroundAtmosphere = true;
    applyTheme();
    if (scene.skyBox) scene.skyBox.show = false;
    if (scene.sun) scene.sun.show = false;
    if (scene.moon) scene.moon.show = false;
    all = scene.primitives.add(new PointPrimitiveCollection());
    obsPts = scene.primitives.add(new PointPrimitiveCollection());
    live = scene.primitives.add(new PointPrimitiveCollection());
    hist = scene.primitives.add(new PointPrimitiveCollection());
    lines = scene.primitives.add(new PolylineCollection());
    labels = scene.primitives.add(new LabelCollection());
    widget.imageryLayers.add(imagery(mapStyle));
    rebuildObserver();
    // initial camera: straight above the dish, high enough to see the whole visibility footprint
    widget.camera.setView({ destination: Cartesian3.fromDegrees(observer.longitude, observer.latitude, 5.2e6),
                            orientation: { heading: 0, pitch: CMath.toRadians(-90), roll: 0 } });

    handler = new ScreenSpaceEventHandler(scene.canvas);
    handler.setInputAction((m: any) => {
      const p = scene.pick(m.position);
      if (defined(p) && typeof p.id === "number") onpick?.(p.id);
    }, ScreenSpaceEventType.LEFT_CLICK);

    const gl = (scene as any).context?._gl as WebGLRenderingContext | undefined;
    const dbg = gl?.getExtension("WEBGL_debug_renderer_info");
    const renderer = gl ? String(dbg ? gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL) : gl.getParameter(gl.RENDERER)) : "?";

    clientLog("info", `globe: WebGL ${(scene as any).context?.webgl2 ? "2" : "1"} renderer "${renderer}"`);
    let tilesLogged = 0;
    scene.globe.tileLoadProgressEvent.addEventListener((q: number) => {
      if (tilesLogged < 3 && q === 0) { tilesLogged++; clientLog("info", `globe: tile queue drained (tilesLoaded=${scene.globe.tilesLoaded})`); }
    });
    let last = 0, frames = 0, statT = performance.now(), n = 0;
    const loop = (now: number) => {
      raf = requestAnimationFrame(loop);
      if (document.hidden) return;                 // panel slid away: draw nothing
      if (now - last < 1000 / GLOBE_FPS - 1) return;
      last = now;
      if (!history) n = updateLive(Date.now() / 1000);
      scene.requestRender();
      frames++;
      if (now - statT >= 1000) { onstats?.({ fps: (frames * 1000) / (now - statT), points: n, renderer }); frames = 0; statT = now; }
    };
    raf = requestAnimationFrame(loop);
    ready = true;
    };
    return () => {
      dead = true;
      cancelAnimationFrame(raf);
      if (allTimer) clearInterval(allTimer);
      handler?.destroy();
      widget?.destroy(); widget = null;
      livePts.clear(); allIdx.clear();
      for (const k of Object.keys(L)) delete L[k];
      obsKey = boreKey = wantKey = "";
    };
  });
</script>

<div class="globe" bind:this={el}></div>
<div class="credits" bind:this={credits}></div>

<style>
  .globe { width: 100%; aspect-ratio: 1 / 1; max-height: 560px; border-radius: 6px; overflow: hidden; }
  .credits { font-size: 9px; color: var(--muted); min-height: 12px; }
  .credits :global(*) { font-size: 9px !important; color: var(--muted) !important; }
  .credits :global(img) { height: 12px; vertical-align: middle; }
</style>
