<script lang="ts">
  // Small ECharts time-series chart. `series` = [{ name, color, data: [[ms, value], ...] }]
  import { onMount } from "svelte";
  import * as echarts from "echarts/core";
  import { LineChart } from "echarts/charts";
  import { GridComponent, TooltipComponent, LegendComponent } from "echarts/components";
  import { CanvasRenderer } from "echarts/renderers";
  import { axisDrag, dragTime, dragValue, panRange, type Range } from "../axisdrag";
  import { theme } from "../theme.svelte";
  echarts.use([LineChart, GridComponent, TooltipComponent, LegendComponent, CanvasRenderer]);

  let { series, unit = "", height = 160, digits = 1, scale = false, minSpan = 0 }:
    { series: { name: string; color: string; data: [number, number | null][]; dashed?: boolean }[]; unit?: string;
      height?: number; digits?: number; scale?: boolean; minSpan?: number } = $props();

  // y range padded to at least minSpan, so a flat line is not stretched into noise
  function yRange() {
    if (!minSpan) return {};
    let lo = Infinity, hi = -Infinity;
    for (const s of series) for (const [, v] of s.data) if (v != null) { lo = Math.min(lo, v); hi = Math.max(hi, v); }
    if (!isFinite(lo)) return {};
    const pad = Math.max(0, (minSpan - (hi - lo)) / 2);
    lo -= pad + (hi - lo) * 0.05; hi += pad + (hi - lo) * 0.05;
    // round outward to a "nice" step so the end labels are round numbers too
    const raw = (hi - lo) / 5, mag = 10 ** Math.floor(Math.log10(raw));
    const step = [1, 2, 2.5, 5, 10].map((m) => m * mag).find((x) => x >= raw) ?? raw;
    return { min: Math.floor(lo / step) * step, max: Math.ceil(hi / step) * step, interval: step };
  }
  let el: HTMLDivElement, yAx: HTMLDivElement, xAx: HTMLDivElement, plot: HTMLDivElement;
  let chart: echarts.ECharts | null = null;
  // manual axis ranges set by dragging the axis labels (null = automatic)
  // the time zoom keeps only the window length and stays pinned to the newest sample, so new
  // data keeps scrolling in (like TradingView's right edge)
  let yMan = $state<Range | null>(null), xSpan = $state<number | null>(null);
  // panned back in time: fixed right edge (ms); null = follow the newest sample
  let xEnd = $state<number | null>(null);
  const newest = () => Math.max(...series.map((s) => (s.data.length ? s.data[s.data.length - 1][0] : -Infinity)));
  const G = { left: 40, right: 10, bottom: 22 };
  const top = () => (series.length > 1 ? 24 : 10);

  /** Range currently shown on an axis (public API: pixel -> data at the grid edges). */
  function shown(axis: "x" | "y"): Range | null {
    if (!chart) return null;
    const w = chart.getWidth(), h = chart.getHeight();
    const a = chart.convertFromPixel({ gridIndex: 0 }, [G.left, h - G.bottom]) as number[];
    const b = chart.convertFromPixel({ gridIndex: 0 }, [w - G.right, top()]) as number[];
    if (!a || !b) return null;
    return axis === "x" ? { lo: a[0], hi: b[0] } : { lo: a[1], hi: b[1] };
  }

  function render() {
    if (!chart) return;
    const P = theme.c, col = (c: string) => theme.accent(c);
    chart.setOption({
      animation: false,
      grid: { left: G.left, right: G.right, top: top(), bottom: G.bottom },
      legend: series.length > 1 ? { top: 0, textStyle: { color: P.muted, fontSize: 10 }, itemHeight: 6 } : undefined,
      tooltip: { trigger: "axis", backgroundColor: P.bg, borderColor: P.line, textStyle: { color: P.fg, fontSize: 11 },
                 valueFormatter: (v: any) => (v == null ? "–" : `${Number(v).toFixed(digits)} ${unit}`) },
      xAxis: { type: "time", ...(xSpan && isFinite(newest()) ? { min: (xEnd ?? newest()) - xSpan, max: xEnd ?? newest() } : {}),
               axisLabel: { color: P.muted, fontSize: 10, ...(xSpan ? { showMinLabel: false, showMaxLabel: false } : {}) }, axisLine: { lineStyle: { color: P.line } }, splitLine: { show: false } },
      yAxis: { type: "value", scale, ...(yMan ? { min: yMan.lo, max: yMan.hi } : yRange()),
               axisLabel: { color: P.muted, fontSize: 10,
                            ...(yMan ? { formatter: (v: number) => fmt(v), showMinLabel: false, showMaxLabel: false } : {}) }, splitLine: { lineStyle: { color: P.line } } },
      series: series.map((s) => ({ name: s.name, type: "line", showSymbol: false, data: s.data, connectNulls: false,
                                   lineStyle: { width: 1.5, color: col(s.color), type: s.dashed ? "dashed" : "solid" },
                                   itemStyle: { color: col(s.color) },
                                   areaStyle: series.length === 1 && !scale ? { color: col(s.color), opacity: 0.12 } : undefined })),
    }, true);
  }

  onMount(() => {
    chart = echarts.init(el, undefined, { renderer: "canvas" });
    const ro = new ResizeObserver(() => chart?.resize());
    ro.observe(el);
    render();
    let y0: Range | null = null, x0: Range | null = null;
    const offY = axisDrag(yAx, {
      begin: () => !!(y0 = yMan ?? shown("y")),
      move: (_dx, dy) => { if (y0) { yMan = dragValue(y0, dy); render(); } },
      reset: () => { yMan = null; render(); },
    });
    const offX = axisDrag(xAx, {
      begin: () => !!(x0 = shown("x")),
      move: (dx) => { if (x0) { const r = dragTime(x0, dx, 1000); xSpan = r.hi - r.lo; render(); } },
      reset: () => { xSpan = null; xEnd = null; render(); },
    });
    // pan: drag inside the plot (the overlay passes hover through to ECharts for the tooltip)
    let py0: Range | null = null, px0: Range | null = null;
    const offP = axisDrag(plot, {
      begin: () => { py0 = shown("y"); px0 = shown("x"); return !!(py0 && px0); },
      move: (dx, dy) => {
        if (!py0 || !px0 || !chart) return;
        const w = chart.getWidth() - G.left - G.right, h = chart.getHeight() - top() - G.bottom;
        yMan = panRange(py0, dy, h, 1);                              // drag down = see higher values
        const x = panRange(px0, dx, w, -1);                          // drag right = go back in time
        xSpan = x.hi - x.lo;
        xEnd = x.hi >= newest() ? null : x.hi;                       // past the newest: follow again
        render();
      },
      reset: () => { yMan = null; xSpan = null; xEnd = null; render(); },
    });
    // hovering the overlay must still show the ECharts tooltip: forward moves to the chart
    const fwd = (e: PointerEvent) => {
      if (e.buttons || !chart) return;
      const r = el.getBoundingClientRect();
      chart.dispatchAction({ type: "showTip", x: e.clientX - r.left, y: e.clientY - r.top });
    };
    const hide = () => chart?.dispatchAction({ type: "hideTip" });
    plot.addEventListener("pointermove", fwd); plot.addEventListener("pointerleave", hide);
    return () => { offY(); offX(); offP(); plot.removeEventListener("pointermove", fwd); plot.removeEventListener("pointerleave", hide);
                   ro.disconnect(); chart?.dispose(); chart = null; };
  });
  $effect(() => { series; theme.dark; render(); });   // also re-colour on a system theme switch

  // y labels: enough decimals for a zoomed-in range
  function fmt(v: number) {
    const r = yMan ? Math.abs(yMan.hi - yMan.lo) : 0;
    const d = r && r < 10 ? Math.min(4, Math.max(0, Math.ceil(-Math.log10(r / 5)))) : 0;
    return Number.isInteger(v) && !d ? String(v) : v.toFixed(d || (Math.abs(v) < 10 ? 1 : 0));
  }
</script>

<div class="wrap" style:height="{height}px">
  <div bind:this={el} style:height="{height}px" class="chart"></div>
  <!-- drag zones over the axis labels (TradingView-style scaling); double-click = automatic -->
  <div bind:this={plot} class="plot" style:top="{top()}px" style:bottom="{G.bottom}px" style:left="{G.left}px"
       style:right="{G.right}px"></div>
  <div bind:this={yAx} class="yax" style:top="{top()}px" style:bottom="{G.bottom}px" style:width="{G.left}px"
       title="Drag up/down to scale · double-click for auto"></div>
  <div bind:this={xAx} class="xax" style:left="{G.left}px" style:right="{G.right}px" style:height="{G.bottom}px"
       title="Drag left/right to scale · double-click for auto"></div>
  {#if yMan || xSpan}<button class="auto" onclick={() => { yMan = null; xSpan = null; xEnd = null; render(); }}
    title="Back to automatic axis ranges">auto</button>{/if}
</div>

<style>
  .wrap { position: relative; width: 100%; }
  .chart { width: 100%; }
  .plot { position: absolute; cursor: grab; touch-action: none; }
  .plot:active { cursor: grabbing; }
  .yax { position: absolute; left: 0; cursor: ns-resize; touch-action: none; }
  .xax { position: absolute; bottom: 0; cursor: ew-resize; touch-action: none; }
  .auto { position: absolute; right: 12px; top: 0; font-size: 10px; padding: 0 6px; line-height: 16px;
          background: var(--line); color: var(--fg); border: 0; border-radius: 3px; cursor: pointer; opacity: 0.85; }
</style>
