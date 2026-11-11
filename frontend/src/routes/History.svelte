<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import LineChart from "../lib/components/LineChart.svelte";
  import { dateTime } from "../lib/format";

  const METRICS: Record<string, { label: string; color: string; unit: string }> = {
    pop_ping_latency: { label: "PoP latency", color: "#ff69b4", unit: "ms" },
    downlink_throughput: { label: "Download", color: "#39c5bb", unit: "Mbps" },
    uplink_throughput: { label: "Upload", color: "#6cb6ff", unit: "Mbps" },
    "obstruction.fraction": { label: "Obstructed", color: "#f0b429", unit: "%" },
    "alignment.boresight_azimuth": { label: "Boresight azimuth", color: "#39c5bb", unit: "°" },
    "alignment.boresight_elevation": { label: "Boresight elevation", color: "#6cb6ff", unit: "°" },
  };
  let metric = $state("pop_ping_latency");
  let hours = $state(24);
  let series = $state<any[]>([]);
  let events = $state<any[]>([]);
  let kind = $state("all");
  const sev: Record<string, string> = { info: "var(--teal)", warning: "var(--amber)", error: "var(--red)" };
  const shown = $derived(kind === "all" ? events : events.filter((e) => e.kind === kind));

  async function load() {
    const since = Date.now() / 1000 - hours * 3600;
    const [h, ev] = await Promise.all([
      api(`/api/dish/history?metric=${encodeURIComponent(metric)}&since=${since}&limit=20000`),
      api(`/api/events?since=${since}&limit=1000`)]);
    const m = METRICS[metric];
    series = [{ name: m.label, color: m.color, data: h.samples.map((s: any) => [s.ts * 1000, s.value]) }];
    events = ev.events;
  }
  onMount(() => { load(); });
</script>

<section>
  <div class="row">
    <select bind:value={metric} onchange={load} style:width="auto">
      {#each Object.entries(METRICS) as [k, m]}<option value={k}>{m.label}</option>{/each}
    </select>
    <span class="spacer"></span>
    {#each [6, 24, 168, 720] as h}
      <button class:primary={hours === h} onclick={() => { hours = h; load(); }}>{h < 24 ? `${h} h` : `${h / 24} d`}</button>
    {/each}
  </div>
  <div class="card" style:margin-top="8px">
    <LineChart {series} unit={METRICS[metric].unit} height={200} />
    <div class="small muted">Stored dish samples (observed), one every persist interval.</div>
  </div>

  <div class="row" style:margin-top="12px">
    <h2 style:margin="0">Events</h2><span class="spacer"></span>
    <select bind:value={kind} style:width="auto">
      {#each ["all", "connection", "alert", "diagnostic", "collector"] as k}<option value={k}>{k}</option>{/each}
    </select>
  </div>
  <div class="card ev-list">
    <table><thead><tr><th>time</th><th>source</th><th>event</th></tr></thead><tbody>
      {#each shown as e}
        <tr><td class="nowrap">{dateTime(e.ts)}</td><td><span class="sev" style:background={sev[e.severity]}></span>{e.source}</td><td>{e.message}</td></tr>
      {:else}<tr><td colspan="3" class="muted">No events in this range.</td></tr>{/each}
    </tbody></table>
  </div>
</section>

<style>
  .ev-list { max-height: 360px; overflow: auto; padding: 0; margin-top: 6px; font-size: 12px; }
  .nowrap { white-space: nowrap; }
  .sev { width: 6px; height: 6px; border-radius: 50%; display: inline-block; margin-right: 5px; }
</style>
