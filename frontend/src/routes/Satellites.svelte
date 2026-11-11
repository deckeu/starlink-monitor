<script lang="ts">
  import { api } from "../lib/api/client";
  import { telemetry as t } from "../lib/stores/telemetry.svelte";
  import SkyPlot from "../lib/components/SkyPlot.svelte";
  import QualityBadge from "../lib/components/QualityBadge.svelte";
  import { ago, clock, dateTime } from "../lib/format";

  let selected = $state<number | null>(null);
  let passes = $state<any>(null);
  let passErr = $state("");
  const s = $derived(t.satellites);
  const sats = $derived<any[]>(s?.visible ?? []);
  const sel = $derived(sats.find((x) => x.norad_id === selected));
  const az = (k: string) => t.dishMetric(k)?.value as number | undefined;
  const boresight = $derived(az("alignment.boresight_azimuth") != null
    ? { az: az("alignment.boresight_azimuth")!, el: az("alignment.boresight_elevation")! } : null);
  const desired = $derived(az("alignment.desired_boresight_azimuth") != null
    ? { az: az("alignment.desired_boresight_azimuth")!, el: az("alignment.desired_boresight_elevation")! } : null);

  async function pick(id: number) {
    selected = id;
    passes = null; passErr = "";
    try { passes = await api(`/api/satellites/passes?norad_id=${id}&hours=24`); }
    catch (e: any) { passErr = e.message; }
  }
</script>

<section>
  {#if !s}
    <div class="card muted">Waiting for the satellite engine…</div>
  {:else if !s.available || !s.observer}
    <div class="card warn">
      <b>Observer location not configured.</b><br />
      <span class="muted">{s.reason}. Positions need a real location: enable local location access on the dish
        (Starlink app) or enter coordinates in Settings. No example coordinates are assumed.</span>
    </div>
  {:else}
    <div class="card small row">
      <span>{sats.length} of {s.count} satellites above {s.min_elevation}° <QualityBadge quality="calculated" /></span>
      <span class="spacer"></span>
      <span class="muted">observer: {s.observer.source === "dish_gps" ? "dish GPS" : "manual"} · {clock(s.ts)}</span>
    </div>
    <div class="card" style:margin-top="8px">
      <SkyPlot {sats} minElevation={s.min_elevation} {selected} {boresight} {desired} onpick={pick} />
      <div class="legend small muted">
        <span><i style:background="var(--blue)"></i>satellite (calculated)</span>
        <span><i class="cross"></i>dish boresight (observed)</span>
        <span><i class="ring"></i>desired boresight</span>
      </div>
    </div>
    <p class="small muted disclaimer">Geometric visibility from CelesTrak orbital elements. A visible satellite is not
      necessarily serving or eligible to serve this dish; the serving satellite is not exposed by the local API.</p>

    {#if sel}
      <div class="card">
        <b>{sel.name}</b> <span class="muted">NORAD {sel.norad_id} · {sel.object_id}</span><br />
        az {sel.azimuth_deg.toFixed(1)}° · el {sel.elevation_deg.toFixed(1)}° · {sel.range_km.toFixed(0)} km ·
        alt {sel.altitude_km.toFixed(0)} km <QualityBadge quality="calculated" />
        <div class="small muted">elements epoch {sel.epoch} UTC</div>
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
          {#each sats as x (x.norad_id)}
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
</style>
