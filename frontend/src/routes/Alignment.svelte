<script lang="ts">
  // Dish alignment (from the old StarlinkUpdateWatch): history of horizontal (azimuth) and
  // vertical (elevation) aim vs the dish's desired aim + mount tilt, and a live calibration
  // view for adjusting the mount by hand. All values observed (unofficial get_status).
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import { telemetry as t } from "../lib/stores/telemetry.svelte";
  import LineChart from "../lib/components/LineChart.svelte";
  import CalibCanvas from "../lib/components/CalibCanvas.svelte";
  import QualityBadge from "../lib/components/QualityBadge.svelte";
  import { ago } from "../lib/format";

  let view = $state<"history" | "calib">((localStorage.getItem("alignView") as any) ?? "history");
  $effect(() => { localStorage.setItem("alignView", view); });

  // ---- history
  const RANGES: [string, number | null][] = [["5 min", 5 / 60], ["15 min", 0.25], ["30 min", 0.5], ["1 h", 1], ["3 h", 3],
                                             ["6 h", 6], ["24 h", 24], ["7 d", 168], ["30 d", 720], ["All", null]];
  let hours = $state<number | null>(Number(localStorage.getItem("alignHours") ?? 1) || null);
  let hist = $state<any>(null);
  let err = $state("");
  async function load() {
    try {
      hist = await api(`/api/alignment/history?max_points=600${hours ? `&hours=${hours}` : ""}`); err = "";
    } catch (e: any) { err = e.message; }
  }
  $effect(() => {
    if (view !== "history") return;
    localStorage.setItem("alignHours", String(hours ?? 0));
    load();
    const iv = setInterval(load, hours !== null && hours <= 1 ? 5000 : 60000);
    return () => clearInterval(iv);
  });
  const col = (i: number) => (hist?.rows ?? []).map((r: number[]) => [r[0] * 1000, r[i]] as [number, number | null]);
  const unwrapAz = (pts: [number, number | null][]) => {   // keep azimuth continuous across 0/360
    let prev: number | null = null;
    return pts.map(([x, v]) => {
      if (v == null) return [x, v] as [number, number | null];
      if (prev != null) { while (v - prev > 180) v -= 360; while (v - prev < -180) v += 360; }
      prev = v; return [x, v] as [number, number | null];
    });
  };
  const azS = $derived(hist ? [{ name: "actual", color: "#39c5bb", data: unwrapAz(col(1)) },
                               { name: "desired", color: "#f0b429", data: unwrapAz(col(3)), dashed: true }] : []);
  const elS = $derived(hist ? [{ name: "actual", color: "#ff69b4", data: col(2) },
                               { name: "desired", color: "#f0b429", data: col(4), dashed: true }] : []);
  const tiltS = $derived(hist ? [{ name: "tilt", color: "#6cb6ff", data: col(5) }] : []);
  const a = $derived(t.alignment);
  const off = (v?: number, d?: number) => (v == null || d == null ? null : ((v - d + 540) % 360) - 180);

  // ---- live calibration
  const CRANGES: [string, number][] = [["5 s", 5], ["15 s", 15], ["30 s", 30], ["1 min", 60], ["2 min", 120], ["5 min", 300]];
  let rangeS = $state(Number(localStorage.getItem("calibRange") ?? 5));
  $effect(() => { localStorage.setItem("calibRange", String(rangeS)); });
  let buf: number[][] = [];
  let stats = $state<any>(null);
  let band = $state(1);
  $effect(() => {
    if (view !== "calib") return;
    const on = (c: any) => {
      if (c.samples?.length) {
        // keep the buffer in time order (a line drawn through out-of-order samples doubles back
        // and leaves horizontal "strands")
        for (const r of c.samples) {
          if (!buf.length || r[0] >= buf[buf.length - 1][0]) buf.push(r);
          else { let i = buf.length - 1; while (i > 0 && buf[i - 1][0] > r[0]) i--; buf.splice(i, 0, r); }
        }
        const cut = Date.now() / 1000 - 310;
        if (buf.length && buf[0][0] < cut) buf = buf.filter((r) => r[0] >= cut);
      }
      stats = c.stats; band = c.optimal_band_deg ?? 1;
    };
    t.calibListeners.add(on);
    const release = t.want("calib");               // backend polls every 8 ms only now
    return () => { release(); t.calibListeners.delete(on); buf = []; stats = null; };
  });
</script>

<section>
  <div class="row tabs">
    <button class:primary={view === "history"} onclick={() => (view = "history")}>Alignment history</button>
    <button class:primary={view === "calib"} onclick={() => (view = "calib")}>Live calibration</button>
    <span class="spacer"></span>
    <QualityBadge quality="observed" />
  </div>

  <div class="card now small">
    {#if a?.ts}
      <span><b style:color="var(--teal)">H</b> {(((a.azimuth % 360) + 360) % 360).toFixed(2)}°
        <span class="muted">({off(a.azimuth, a.desired_azimuth)?.toFixed(2)}° vs desired {a.desired_azimuth?.toFixed(2)}°)</span></span>
      <span><b style:color="var(--pink)">V</b> {a.elevation.toFixed(2)}°
        <span class="muted">({(a.elevation - a.desired_elevation).toFixed(2)}° vs desired {a.desired_elevation?.toFixed(2)}°)</span></span>
      <span>tilt {a.tilt?.toFixed(2)}°</span>
      <span class="muted">± {a.uncertainty?.toFixed(2)}° · {ago(a.ts)}</span>
    {:else}<span class="muted">Waiting for an alignment sample (needs the get_status adapter, Settings → Dish endpoint).</span>{/if}
  </div>

  {#if view === "history"}
    <div class="row ranges">
      {#each RANGES as [label, h]}<button class:primary={hours === h} onclick={() => (hours = h)}>{label}</button>{/each}
    </div>
    {#if err}<div class="card" style:color="var(--red)">{err}</div>
    {:else if hist && !hist.rows.length}<div class="card muted">No samples in this range yet: the history starts when the app starts sampling (every 0.5 s).</div>
    {:else if hist}
      <div class="card"><div class="ct">HORIZONTAL AIM (azimuth)</div><LineChart series={azS} unit="°" digits={2} scale minSpan={2} height={150} /></div>
      <div class="card"><div class="ct">VERTICAL AIM (elevation)</div><LineChart series={elS} unit="°" digits={2} scale minSpan={2} height={150} /></div>
      <div class="card"><div class="ct">MOUNT TILT</div><LineChart series={tiltS} unit="°" digits={2} scale minSpan={1} height={90} /></div>
      <p class="small muted">Averaged into {hist.rows.length} points ({hist.bucket_s < 60 ? `${hist.bucket_s.toFixed(1)} s` : `${(hist.bucket_s / 60).toFixed(1)} min`} each).
        Kept at 0.5 s for 3 h, then 15 s averages, then 5 min averages. Useful for spotting the dish shifting on its mount,
        being knocked, or sagging under snow.</p>
    {/if}
  {:else}
    <div class="row ranges">
      {#each CRANGES as [label, s]}<button class:primary={rangeS === s} onclick={() => (rangeS = s)}>{label}</button>{/each}
    </div>
    <div class="card" style:padding="4px"><CalibCanvas samples={() => buf} {rangeS} {band} lagS={(stats?.lag_ms ?? 250) / 1000 + 0.05} /></div>
    <p class="small muted">
      {#if stats}Polling every 8 ms ({stats.sent_per_s ?? "…"} req/s); the dish refreshed its aim {stats.fresh_per_s ?? "…"}×/s;
        answer delay {stats.lag_ms ?? "…"} ms{#if stats.err} · {stats.err} errors{/if}.{:else}Connecting to the dish…{/if}
      Adjust the mount until both lines sit inside the golden band. The "optimal ±{band}°" width is an assumption
      (Settings → Alignment), not a SpaceX figure. Polling runs only while this view is open.</p>
  {/if}
</section>

<style>
  .tabs { gap: 4px; margin-bottom: 8px; }
  .tabs button { font-size: 12px; }
  .now { display: flex; flex-wrap: wrap; gap: 4px 14px; margin-bottom: 8px; }
  .ranges { gap: 3px; flex-wrap: wrap; margin-bottom: 6px; }
  .ranges button { padding: 2px 7px; font-size: 11px; }
  .card + .card { margin-top: 6px; }
  .ct { font-size: 9px; font-weight: 700; letter-spacing: .06em; color: var(--muted); margin-bottom: 2px; }
</style>
