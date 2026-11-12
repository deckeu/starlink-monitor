<script lang="ts">
  // Small ECharts time-series chart. `series` = [{ name, color, data: [[ms, value], ...] }]
  import { onMount } from "svelte";
  import * as echarts from "echarts/core";
  import { LineChart } from "echarts/charts";
  import { GridComponent, TooltipComponent, LegendComponent } from "echarts/components";
  import { CanvasRenderer } from "echarts/renderers";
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
  let el: HTMLDivElement;
  let chart: echarts.ECharts | null = null;

  function render() {
    if (!chart) return;
    chart.setOption({
      animation: false,
      grid: { left: 40, right: 10, top: series.length > 1 ? 24 : 10, bottom: 22 },
      legend: series.length > 1 ? { top: 0, textStyle: { color: "#8b949e", fontSize: 10 }, itemHeight: 6 } : undefined,
      tooltip: { trigger: "axis", backgroundColor: "#15181c", borderColor: "#2c3238", textStyle: { color: "#f2f4f5", fontSize: 11 },
                 valueFormatter: (v: any) => (v == null ? "–" : `${Number(v).toFixed(digits)} ${unit}`) },
      xAxis: { type: "time", axisLabel: { color: "#8b949e", fontSize: 10 }, axisLine: { lineStyle: { color: "#2c3238" } }, splitLine: { show: false } },
      yAxis: { type: "value", scale, ...yRange(), axisLabel: { color: "#8b949e", fontSize: 10 }, splitLine: { lineStyle: { color: "#2c3238" } } },
      series: series.map((s) => ({ name: s.name, type: "line", showSymbol: false, data: s.data, connectNulls: false,
                                   lineStyle: { width: 1.5, color: s.color, type: s.dashed ? "dashed" : "solid" },
                                   itemStyle: { color: s.color },
                                   areaStyle: series.length === 1 && !scale ? { color: s.color, opacity: 0.12 } : undefined })),
    }, true);
  }

  onMount(() => {
    chart = echarts.init(el, undefined, { renderer: "canvas" });
    const ro = new ResizeObserver(() => chart?.resize());
    ro.observe(el);
    render();
    return () => { ro.disconnect(); chart?.dispose(); chart = null; };
  });
  $effect(() => { series; render(); });
</script>

<div bind:this={el} style:height="{height}px" class="chart"></div>

<style>.chart { width: 100%; }</style>
