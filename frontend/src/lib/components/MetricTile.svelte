<script lang="ts">
  import type { Metric } from "../api/client";
  import { fmtValue } from "../format";
  import QualityBadge from "./QualityBadge.svelte";

  let { label, m, digits = 1, color = "", sub = "" }:
    { label: string; m: Metric | undefined | null; digits?: number; color?: string; sub?: string } = $props();
  const q = $derived(m?.quality ?? "unavailable");
  const title = $derived(m ? `source: ${m.source}${m.note ? `\n${m.note}` : ""}\n${new Date(m.ts * 1000).toLocaleString()}`
                           : "no data received from any source yet");
</script>

<div class="tile" {title}>
  <div class="lbl">{label} <QualityBadge quality={q} /></div>
  <div class="val" class:na={q === "unavailable"} style:color={q !== "unavailable" && color ? color : null}>{fmtValue(m, digits)}</div>
  {#if sub}<div class="sub">{sub}</div>{/if}
</div>

<style>
  .tile { background: var(--card); border-radius: 6px; padding: 8px 10px; min-width: 0; }
  .lbl { font-size: 10px; font-weight: 700; letter-spacing: .06em; color: var(--muted); text-transform: uppercase; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .val { font-size: 18px; font-weight: 700; margin-top: 2px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .val.na { font-size: 13px; font-weight: 400; color: var(--muted); font-style: italic; padding: 3px 0; }
  .sub { font-size: 11px; color: var(--muted); }
</style>
