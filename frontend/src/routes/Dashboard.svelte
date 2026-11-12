<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import { telemetry as t } from "../lib/stores/telemetry.svelte";
  import MetricTile from "../lib/components/MetricTile.svelte";
  import QualityBadge from "../lib/components/QualityBadge.svelte";
  import { ago, clock, duration } from "../lib/format";

  let health = $state<any>(null);
  let history = $state<any[]>([]);
  const d = (k: string) => t.dishMetric(k);
  const n = (k: string) => t.network?.metrics?.[k];
  const alerts = $derived(Object.entries(t.dish?.metrics ?? {})
    .filter(([k, m]) => k.startsWith("alert.") && m.value === true).map(([k]) => k.slice(6).replaceAll("_", " ")));
  const events = $derived([...t.events, ...history].filter((e, i, a) =>
    a.findIndex((x) => x.ts === e.ts && x.message === e.message) === i).slice(0, 12));
  const sev: Record<string, string> = { info: "var(--teal)", warning: "var(--amber)", error: "var(--red)" };

  async function refresh() {
    try { health = await api("/health"); } catch {}
  }
  onMount(() => {
    refresh();
    api("/api/events?limit=12").then((r) => (history = r.events)).catch(() => {});
    const id = setInterval(refresh, 5000);
    return () => clearInterval(id);
  });
  // live state first (WebSocket), /health as fallback; "starting" is not "unreachable"
  let now = $state(Date.now() / 1000);
  onMount(() => { const id = setInterval(() => (now = Date.now() / 1000), 1000); return () => clearInterval(id); });
  const dishStatus = $derived(health?.sources?.dish?.status ?? "starting");
  const lastPoll = $derived(t.dish?.metrics ? t.dish.ts : health?.sources?.dish?.last_success ?? null);
  const pollEvery = 5;
  const dishOk = $derived(t.dish?.metrics != null && lastPoll != null && now - lastPoll < Math.max(30, pollEvery * 4)
                          && t.dish?.connected !== false);
  const dishState = $derived(dishOk ? "ok" : t.dish?.connected === false || dishStatus === "failing" ? "down" : "starting");
  const lat = $derived(d("pop_ping_latency"));
</script>

<section>
  <div class="card status" class:bad={dishState === "down"}>
    <div class="row">
      <span class="dot" style:background={dishState === "ok" ? "var(--teal)" : dishState === "down" ? "var(--red)" : "var(--muted)"}></span>
      <b>{dishState === "ok" ? "Dish connected" : dishState === "down" ? "Dish unreachable" : t.connected ? "Connecting to dish…" : "Connecting to backend…"}</b>
      <span class="spacer"></span>
      <span class="muted small">last poll {ago(lastPoll)}</span>
    </div>
    <div class="muted small">
      {d("hardware_version")?.value ?? "–"} · firmware {d("software_version")?.value ?? "–"}
      {#if d("uptime")?.value != null} · up {duration(Number(d("uptime")?.value))}{/if}
      {#if health?.sources?.dish?.last_error && dishState === "down"}<br /><span style:color="var(--red)">{health.sources.dish.last_error}</span>{/if}
    </div>
  </div>

  <h2>Dish health</h2>
  <div class="grid2">
    <MetricTile label="PoP latency" m={lat} digits={0}
      color={lat?.value == null ? "" : Number(lat.value) < 45 ? "var(--teal)" : Number(lat.value) < 90 ? "var(--amber)" : "var(--red)"} />
    <MetricTile label="PoP ping drop" m={d("pop_ping_drop_rate")} digits={2} />
    <MetricTile label="Download now" m={d("downlink_throughput")} digits={1} />
    <MetricTile label="Upload now" m={d("uplink_throughput")} digits={2} />
    <MetricTile label="Obstructed" m={d("obstruction.fraction")} digits={2} />
    <MetricTile label="Self test" m={d("hardware_self_test")} />
    <MetricTile label="Service" m={d("disablement_code")} />
    <MetricTile label="Update state" m={d("software_update_state")} />
    {#if d("software_update.reboot_at")?.value}
      {@const r = d("software_update.reboot_at")!}
      <MetricTile label={r.quality === "observed" ? "Update reboot (scheduled)" : "Update reboot (predicted)"}
                  m={{ ...r, value: new Date(Number(r.value) * 1000).toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" }), unit: null }} />
    {/if}
  </div>
  <div class="card small" style:margin-top="8px">
    <b>Alerts:</b> {#if alerts.length}<span style:color="var(--amber)">{alerts.join(", ")}</span>{:else}<span class="muted">none</span>{/if}
    {#if d("alert.obstructed")}<QualityBadge quality={d("alert.obstructed")!.quality} />{/if}
  </div>

  <h2>Network</h2>
  <div class="grid3">
    <MetricTile label="Gateway" m={n("gateway.latency")} digits={1} sub={n("gateway.address")?.value ? String(n("gateway.address")?.value) : ""} />
    <MetricTile label={`Internet (${n("external.host")?.value ?? "…"})`} m={n("external.latency")} digits={1} />
    <MetricTile label="DNS" m={n("dns.latency")} digits={0} />
    <MetricTile label="Gateway loss" m={n("gateway.packet_loss")} digits={1} />
    <MetricTile label="Internet loss" m={n("external.packet_loss")} digits={1} />
    <MetricTile label="Weather clouds" m={t.weather?.metrics?.cloud_cover} digits={0} />
  </div>

  <h2>Recent events</h2>
  <div class="card events">
    {#each events as e}
      <div class="ev"><span class="muted">{clock(e.ts)}</span>
        <span class="sev" style:background={sev[e.severity] ?? "var(--muted)"}></span>
        <span>{e.message}</span></div>
    {:else}<div class="muted">No events yet.</div>{/each}
  </div>
</section>

<style>
  .status { margin-top: 4px; }
  .status.bad { outline: 1px solid var(--red); }
  .dot { width: 10px; height: 10px; border-radius: 50%; display: inline-block; }
  .events { max-height: 230px; overflow: auto; font-size: 12px; }
  .ev { display: flex; gap: 8px; align-items: baseline; padding: 2px 0; }
  .sev { width: 6px; height: 6px; border-radius: 50%; flex: none; transform: translateY(-1px); }
</style>
