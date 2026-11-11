<script lang="ts">
  // Small ECharts time-series chart. `series` = [{ name, color, data: [[ms, value], ...] }]
  import { onMount } from "svelte";
  import * as echarts from "echarts/core";
  import { LineChart } from "echarts/charts";
  import { GridComponent, TooltipComponent, LegendComponent } from "echarts/components";
  import { CanvasRenderer } from "echarts/renderers";
  echarts.use([LineChart, GridComponent, TooltipComponent, LegendComponent, CanvasRenderer]);

  let { series, unit = "", height = 160 }:
    { series: { name: string; color: string; data: [number, number][] }[]; unit?: string; height?: number } = $props();
  let el: HTMLDivElement;
  let chart: echarts.ECharts | null = null;

  function render() {
    if (!chart) return;
    chart.setOption({
      animation: false,
      grid: { left: 40, right: 10, top: series.length > 1 ? 24 : 10, bottom: 22 },
      legend: series.length > 1 ? { top: 0, textStyle: { color: "#8b949e", fontSize: 10 }, itemHeight: 6 } : undefined,
      tooltip: { trigger: "axis", backgroundColor: "#15181c", borderColor: "#2c3238", textStyle: { color: "#f2f4f5", fontSize: 11 },
                 valueFormatter: (v: any) => (v == null ? "–" : `${Number(v).toFixed(1)} ${unit}`) },
      xAxis: { type: "time", axisLabel: { color: "#8b949e", fontSize: 10 }, axisLine: { lineStyle: { color: "#2c3238" } }, splitLine: { show: false } },
      yAxis: { type: "value", axisLabel: { color: "#8b949e", fontSize: 10 }, splitLine: { lineStyle: { color: "#2c3238" } } },
      series: series.map((s) => ({ name: s.name, type: "line", showSymbol: false, data: s.data, connectNulls: false,
                                   lineStyle: { width: 1.5, color: s.color }, itemStyle: { color: s.color },
                                   areaStyle: series.length === 1 ? { color: s.color, opacity: 0.12 } : undefined })),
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
