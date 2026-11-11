<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import { telemetry as t } from "../lib/stores/telemetry.svelte";
  import MetricTile from "../lib/components/MetricTile.svelte";
  import LineChart from "../lib/components/LineChart.svelte";

  let hours = $state(1);
  let lat = $state<{ name: string; color: string; data: [number, number][] }[]>([]);
  let loss = $state<{ name: string; color: string; data: [number, number][] }[]>([]);
  const n = (k: string) => t.network?.metrics?.[k];

  async function load() {
    const since = Date.now() / 1000 - hours * 3600;
    const q = (m: string, table = "network") => api(`/api/${table}/history?metric=${m}&since=${since}&limit=20000`)
      .then((r) => r.samples.map((s: any) => [s.ts * 1000, s.value] as [number, number]));
    const [gw, ext, dns, pop, gwl, extl] = await Promise.all([
      q("gateway.latency"), q("external.latency"), q("dns.latency"), q("pop_ping_latency", "dish"),
      q("gateway.packet_loss"), q("external.packet_loss")]);
    lat = [{ name: "gateway", color: "#8b949e", data: gw }, { name: "internet", color: "#39c5bb", data: ext },
           { name: "DNS", color: "#f0b429", data: dns }, { name: "dish PoP", color: "#ff69b4", data: pop }];
    loss = [{ name: "gateway", color: "#8b949e", data: gwl }, { name: "internet", color: "#ff5c5c", data: extl }];
  }
  onMount(() => { load(); const id = setInterval(load, 30000); return () => clearInterval(id); });
</script>

<section>
  <h2>Now</h2>
  <div class="grid3">
    <MetricTile label="Gateway" m={n("gateway.latency")} sub={String(n("gateway.address")?.value ?? "")} />
    <MetricTile label="Internet" m={n("external.latency")} sub={String(n("external.host")?.value ?? "")} />
    <MetricTile label="DNS" m={n("dns.latency")} digits={0} />
    <MetricTile label="Gateway loss" m={n("gateway.packet_loss")} />
    <MetricTile label="Internet loss" m={n("external.packet_loss")} />
    <MetricTile label="Throughput test" m={n("throughput.download")} />
  </div>

  <div class="row" style:margin-top="12px">
    <h2 style:margin="0">History</h2><span class="spacer"></span>
    {#each [1, 6, 24, 168] as h}
      <button class:primary={hours === h} onclick={() => { hours = h; load(); }}>{h < 24 ? `${h} h` : `${h / 24} d`}</button>
    {/each}
  </div>
  <div class="card" style:margin-top="6px"><div class="small muted">Latency (ms)</div><LineChart series={lat} unit="ms" height={190} /></div>
  <div class="card" style:margin-top="8px"><div class="small muted">Packet loss (%, rolling window)</div><LineChart series={loss} unit="%" height={130} /></div>
  <p class="small muted">Gateway/internet: ICMP echo via the system ping tool · DNS: UDP query round-trip to the configured
    resolver · dish PoP latency: dish get_status. All observed.</p>
</section>
