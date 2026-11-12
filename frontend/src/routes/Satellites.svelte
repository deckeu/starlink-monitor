<script lang="ts">
  import { onMount } from "svelte";
  import { api } from "../lib/api/client";
  import { telemetry as t } from "../lib/stores/telemetry.svelte";
  import { SkyInterpolator, type SkyPoint } from "../lib/sky";
  import SkyCanvas from "../lib/components/SkyCanvas.svelte";
  import QualityBadge from "../lib/components/QualityBadge.svelte";
  import { ago, clock, dateTime } from "../lib/format";

  const sky = new SkyInterpolator();
  let skyState = $state<any>(null);          // latest packet header (availability, observer, ...)
  let rows = $state<SkyPoint[]>([]);         // table, refreshed ~4x/s
  let stats = $state<{ fps: number; frameMs: number; drawMs: number } | null>(null);
  let selected = $state<number | null>(null);
  let passes = $state<any>(null);
  let passErr = $state("");
  let meta = $state<Record<number, any>>({});  // object_id / epoch from /api/satellites/visible
  const MAPS = [["none", "None"], ["satellite", "Satellite"], ["street", "Street"], ["dark", "Dark"]] as const;
  let mapStyle = $state(localStorage.getItem("skyMap") ?? "satellite");
  let mapStyles = $state<Record<string, { attribution: string; dim: number }>>({});
  let shellKm = $state(550);
  let mapState = $state({ loading: false, error: "" });
  $effect(() => { localStorage.setItem("skyMap", mapStyle); });

  const sel = $derived(rows.find((x) => x.norad_id === selected));
  const d = (k: string) => t.dishMetric(k)?.value as number | undefined;
  const boresight = $derived(d("alignment.boresight_azimuth") != null
    ? { az: d("alignment.boresight_azimuth")!, el: d("alignment.boresight_elevation")! } : null);
  const desired = $derived(d("alignment.desired_boresight_azimuth") != null
    ? { az: d("alignment.desired_boresight_azimuth")!, el: d("alignment.desired_boresight_elevation")! } : null);

  const loadMeta = () => api("/api/satellites/visible").then((r) => {
    if (r.satellites) meta = Object.fromEntries(r.satellites.map((s: any) => [s.norad_id, s]));
  }).catch(() => {});

  onMount(() => {
    const onPacket = (p: any) => { sky.ingest(p); skyState = { ...p, sats: undefined }; };
    t.skyListeners.add(onPacket);
    if (t.sky) onPacket(t.sky);
    const release = t.want("sky");                         // backend computes the feed only now
    const tick = setInterval(() => {
      rows = sky.at(Date.now() / 1000).sort((a, b) => b.elevation_deg - a.elevation_deg);
    }, 250);
    loadMeta();
    api("/api/map/styles").then((r) => { mapStyles = r.styles; shellKm = r.shell_km; }).catch(() => {});
    return () => { release(); t.skyListeners.delete(onPacket); clearInterval(tick); sky.clear(); };
  });

  async function pick(id: number) {
    selected = id;
    passes = null; passErr = "";
    if (!meta[id]) loadMeta();
    try { passes = await api(`/api/satellites/passes?norad_id=${id}&hours=24`); }
    catch (e: any) { passErr = e.message; }
  }
</script>

<section>
  {#if !skyState}
    <div class="card muted">Waiting for the satellite engine…</div>
  {:else if !skyState.available}
    <div class="card warn">
      <b>{skyState.reason === "observer location not configured" ? "Observer location not configured." : skyState.reason}</b><br />
      <span class="muted">Positions need a real location: enable local location access on the dish (Starlink app)
        or enter coordinates in Settings. No example coordinates are assumed.</span>
    </div>
  {:else}
    <div class="card small row">
      <span>{rows.length} satellites above {skyState.min_elevation}° <QualityBadge quality="calculated" /></span>
      <span class="spacer"></span>
      <span class="muted">observer: {skyState.observer.source === "dish_gps" ? "dish GPS" : "manual"}
        {#if stats} · {stats.fps.toFixed(0)} fps ({stats.frameMs.toFixed(1)} ms/frame, draw {stats.drawMs.toFixed(2)} ms){/if}</span>
    </div>
    <div class="card" style:margin-top="8px">
      <div class="row maprow small">
        <span class="muted">Map</span>
        {#each MAPS as [k, label]}
          <button class:primary={mapStyle === k} onclick={() => (mapStyle = k)}>{label}</button>
        {/each}
        <span class="spacer"></span>
        {#if mapState.loading}<span class="muted">loading map…</span>{/if}
        {#if mapState.error}<span style:color="var(--red)">{mapState.error}</span>{/if}
      </div>
      <SkyCanvas points={() => sky.at(Date.now() / 1000)} minElevation={skyState.min_elevation}
                 {selected} {boresight} {desired} onpick={pick} onstats={(s) => (stats = s)}
                 {mapStyle} mapInfo={mapStyles[mapStyle] ?? null} onmapstate={(s) => (mapState = s)} />
      <div class="legend small muted">
        <span><i style:background="var(--blue)"></i>satellite (calculated)</span>
        <span><i class="cross"></i>dish boresight (observed)</span>
        <span><i class="ring"></i>desired boresight</span>
      </div>
      <div class="attr"><span>Scroll to zoom · drag to pan · double-click to reset</span>
        {#if mapStyle !== "none" && mapStyles[mapStyle]}<span>{mapStyles[mapStyle].attribution}</span>{/if}</div>
    </div>
    <p class="small muted disclaimer">{#if mapStyle !== "none"}Map: the ground below each point of the sky at the
      Starlink shell height ({shellKm} km), so a satellite sits over the place it is flying above (lower satellites
      are slightly offset). Centre = your dish, rim = ~2500 km away.{/if}
      Exact SGP4 positions every second,
      interpolated in between for smooth motion.
      Geometric visibility from CelesTrak orbital elements: a visible satellite is not necessarily serving or
      eligible to serve this dish; the serving satellite is not exposed by the local API.</p>

    {#if selected !== null}
      <div class="card">
        <b>{sel?.name ?? meta[selected]?.name ?? `NORAD ${selected}`}</b>
        <span class="muted">NORAD {selected}{meta[selected]?.object_id ? ` · ${meta[selected].object_id}` : ""}</span><br />
        {#if sel}
          az {sel.azimuth_deg.toFixed(2)}° · el {sel.elevation_deg.toFixed(2)}° · {sel.range_km.toFixed(1)} km
          <QualityBadge quality="calculated" />
        {:else}<span class="muted">now below {skyState.min_elevation}°</span>{/if}
        {#if meta[selected]?.epoch}<div class="small muted">elements epoch {meta[selected].epoch} UTC</div>{/if}
        <h2>Passes, next 24 h <QualityBadge quality="predicted" /></h2>
        {#if passErr}<span style:color="var(--red)">{passErr}</span>
        {:else if !passes}<span class="muted">calculating…</span>
        {:else}
          <table><thead><tr><th>rise</th><th>max el</th><th>set</th></tr></thead><tbody>
            {#each passes.passes as p}
              <tr><td>{p.rise ? dateTime(p.rise.ts) : "(in progress)"}</td>
                  <td>{p.culminate ? `${p.culminate.elevation_deg.toFixed(0)}° @ ${clock(p.culminate.ts)}` : "–"}</td>
                  <td>{p.set ? clock(p.set.ts) : "–"}</td></tr>
            {:else}<tr><td colspan="3" class="muted">no passes above {passes.min_elevation}°</td></tr>{/each}
          </tbody></table>
        {/if}
      </div>
    {/if}

    <h2>Visible now</h2>
    <div class="card list">
      <table>
        <thead><tr><th>satellite</th><th>az°</th><th>el°</th><th>range km</th></tr></thead>
        <tbody>
          {#each rows as x (x.norad_id)}
            <tr class:sel={x.norad_id === selected} onclick={() => pick(x.norad_id)}>
              <td>{x.name}</td><td>{x.azimuth_deg.toFixed(1)}</td><td>{x.elevation_deg.toFixed(1)}</td><td>{x.range_km.toFixed(0)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}

  {#if t.elements}
    <p class="small muted">Orbital data: {t.elements.count} satellites · retrieved {ago(t.elements.retrieved)} ·
      newest epoch {ago(t.elements.newest_epoch)}</p>
  {/if}
</section>

<style>
  .warn { outline: 1px solid var(--amber); }
  .list { max-height: 300px; overflow: auto; padding: 0; }
  .legend { display: flex; gap: 14px; justify-content: center; margin-top: 4px; }
  .legend i { display: inline-block; width: 8px; height: 8px; border-radius: 50%; margin-right: 4px; vertical-align: middle; }
  .legend i.cross { border-radius: 0; background: linear-gradient(var(--teal), var(--teal)) center/100% 2px no-repeat,
                    linear-gradient(var(--teal), var(--teal)) center/2px 100% no-repeat; }
  .legend i.ring { border: 1px dashed var(--amber); }
  .disclaimer { margin: 6px 2px 10px; }
  .maprow { margin-bottom: 6px; gap: 4px; }
  .attr { font-size: 9px; color: var(--muted); margin-top: 2px; display: flex; justify-content: space-between; gap: 8px; }
  .maprow button { padding: 2px 8px; font-size: 11px; }
</style>
