<script lang="ts">
  import { onMount } from "svelte";
  import { isTauri } from "@tauri-apps/api/core";
  import { isMobile } from "../lib/platform";
  import { enable as autoOn, disable as autoOff, isEnabled as autoIs } from "@tauri-apps/plugin-autostart";
  import { api } from "../lib/api/client";
  import { ago } from "../lib/format";

  let s = $state<any>(null);
  let loc = $state<any>(null);
  let dishLoc = $state<any>(null);
  let file = $state("");
  let health = $state<any>(null);
  let errors = $state<Record<string, string>>({});
  let saved = $state("");
  let busy = $state(false);

  async function load() {
    const r = await api("/api/settings");
    s = structuredClone(r.settings); loc = r.location; dishLoc = r.dish_location; file = r.config_file;
    health = await api("/health");
  }
  let testMsg = $state("");
  async function testNotification() {
    testMsg = "";
    try { const r = await api("/api/notifications/test", { method: "POST" }); testMsg = `Sent (${r.channels}).`; }
    catch (e: any) { testMsg = `Failed: ${e.message}`; }
  }
  let autostart = $state<boolean | null>(null);
  let autoErr = $state("");
  onMount(() => { load(); if (isTauri() && !isMobile) autoIs().then((v) => (autostart = v)).catch((e) => (autoErr = String(e))); });
  async function setAutostart(on: boolean) {
    autoErr = "";
    try { on ? await autoOn() : await autoOff(); autostart = await autoIs(); }
    catch (e) { autoErr = String(e); autostart = await autoIs().catch(() => null); }
  }

  const num = (v: any) => (v === "" || v === null || v === undefined ? null : Number(v));
  function validate(): boolean {
    const e: Record<string, string> = {};
    if (s.location.source === "manual") {
      const la = num(s.location.latitude), lo = num(s.location.longitude), al = num(s.location.altitude_m);
      if (la === null || isNaN(la) || la < -90 || la > 90) e.latitude = "latitude must be between -90 and 90";
      if (lo === null || isNaN(lo) || lo < -180 || lo > 180) e.longitude = "longitude must be between -180 and 180";
      if (al !== null && (isNaN(al) || al < -500 || al > 9000)) e.altitude = "altitude must be between -500 and 9000 m";
    }
    for (const [k, v, lo, hi] of [["dish", s.dish.poll_interval_seconds, 0.01, 3600], ["network", s.network.poll_interval_seconds, 1, 3600],
                                  ["weather", s.weather.refresh_interval_minutes, 5, 1440], ["retention", s.database.retention_days, 1, 3650],
                                  ["aggregates", s.database.rollup_retention_days, 1, 36500],
                                  ["throughput interval", s.network.throughput_interval_hours, 1, 168],
                                  ["download size", s.network.throughput_download_mb, 1, 500],
                                  ["upload size", s.network.throughput_upload_mb, 0, 200],
                                  ["reminder", s.notifications.reboot_reminder_hours, 0.25, 48],
                                  ["alignment interval", s.alignment.sample_interval_seconds, 0.1, 300],
                                  ["optimal band", s.alignment.optimal_band_deg, 0.1, 10],
                                  ["elevation", s.satellite.minimum_elevation_degrees, 0, 89]] as [string, any, number, number][])
      if (isNaN(Number(v)) || Number(v) < lo || Number(v) > hi) e[k] = `must be between ${lo} and ${hi}`;
    errors = e;
    return !Object.keys(e).length;
  }

  async function save() {
    saved = "";
    if (!validate()) return;
    busy = true;
    try {
      // $state.snapshot, not structuredClone: s is a Svelte state proxy, which WebKit's
      // structuredClone rejects ("The object can not be cloned") - Save silently did nothing
      const body: any = $state.snapshot(s);
      for (const k of ["latitude", "longitude", "altitude_m"]) body.location[k] = num(body.location[k]);
      const r = await api("/api/settings", { method: "PUT", body: JSON.stringify({ settings: body }) });
      s = structuredClone(r.settings); loc = r.location; saved = "Saved and applied.";
    } catch (e: any) {
      const d = Array.isArray(e.detail) ? e.detail.map((x: any) => `${(x.loc || []).join(".")}: ${x.msg}`).join("; ") : e.message;
      errors = { server: d };
    } finally { busy = false; }
  }
  const st: Record<string, string> = { ok: "var(--teal)", failing: "var(--red)", disabled: "var(--muted)", starting: "var(--amber)" };
</script>

{#if s}
<section>
  <h2>Observer location</h2>
  <div class="card">
    <div class="row">
      <label class="radio"><input type="radio" bind:group={s.location.source} value="dish" /> Dish GPS</label>
      <label class="radio"><input type="radio" bind:group={s.location.source} value="manual" /> Manual coordinates</label>
    </div>
    {#if s.location.source === "dish"}
      <p class="small {dishLoc ? '' : 'warnText'}">
        {#if dishLoc}Dish reports {dishLoc.latitude.toFixed(5)}, {dishLoc.longitude.toFixed(5)}, {dishLoc.altitude_m.toFixed(0)} m (observed).
        {:else}The dish is not sharing its location. In the Starlink app: Settings → Advanced → Debug data →
          "Allow access on local network" for location. Until then, location-dependent data stays unavailable.{/if}
      </p>
    {:else}
      <div class="grid3" style:margin-top="8px">
        <label>Latitude °<input bind:value={s.location.latitude} placeholder="-90 … 90" /></label>
        <label>Longitude °<input bind:value={s.location.longitude} placeholder="-180 … 180" /></label>
        <label>Altitude m<input bind:value={s.location.altitude_m} placeholder="optional" /></label>
      </div>
      {#each ["latitude", "longitude", "altitude"] as k}{#if errors[k]}<div class="err">{errors[k]}</div>{/if}{/each}
    {/if}
    <div class="small muted">Status: {loc?.configured ? `configured (${loc.source})` : loc?.reason}</div>
  </div>

  <h2>Dish endpoint</h2>
  <div class="card grid3">
    <label>Host<input bind:value={s.dish.host} /></label>
    <label>Port<input type="number" bind:value={s.dish.port} /></label>
    <label>Poll every (s)<input type="number" min="0.01" step="0.01" bind:value={s.dish.poll_interval_seconds} /></label>
    <label>Store every (s)<input type="number" bind:value={s.dish.persist_interval_seconds} /></label>
    <label class="check"><input type="checkbox" bind:checked={s.dish.extended_status} /> get_status adapter</label>
  </div>
  {#if errors.dish}<div class="err">dish poll interval {errors.dish}</div>{/if}

  <h2>Satellites, network, weather, storage</h2>
  <div class="card grid3">
    <label>Min. elevation °<input type="number" bind:value={s.satellite.minimum_elevation_degrees} /></label>
    <label>Positions every (s)<input type="number" bind:value={s.satellite.position_update_interval_seconds} /></label>
    <label>OMM refresh (h)<input type="number" bind:value={s.satellite.refresh_interval_hours} /></label>
    <label>Network every (s)<input type="number" bind:value={s.network.poll_interval_seconds} /></label>
    <label>Internet host<input bind:value={s.network.external_host} /></label>
    <label>DNS server<input bind:value={s.network.dns_server} /></label>
    <label>Weather every (min)<input type="number" bind:value={s.weather.refresh_interval_minutes} /></label>
    <label>Keep detail (days)<input type="number" bind:value={s.database.retention_days} /></label>
    <label>Keep hourly (days)<input type="number" bind:value={s.database.rollup_retention_days} /></label>
    <label class="check"><input type="checkbox" bind:checked={s.network.enabled} /> network probes</label>
    <label class="check"><input type="checkbox" bind:checked={s.weather.enabled} /> weather</label>
  </div>
  <p class="small muted">Older than "keep detail", samples are aggregated per hour (avg/min/max) before deletion;
    History shows those hourly values for long ranges.</p>

  <h2>Throughput test (optional)</h2>
  <div class="card grid3">
    <label class="check"><input type="checkbox" bind:checked={s.network.throughput_enabled} /> scheduled test</label>
    <label>Every (h)<input type="number" bind:value={s.network.throughput_interval_hours} /></label>
    <span></span>
    <label>Download (MB)<input type="number" bind:value={s.network.throughput_download_mb} /></label>
    <label>Upload (MB)<input type="number" bind:value={s.network.throughput_upload_mb} /></label>
  </div>
  <p class="small muted">Downloads/uploads that amount of data via Cloudflare's speed-test endpoints and records the
    achieved rate (observed, end-to-end from this computer). Each run uses real data on your Starlink plan.</p>

  <h2>Notifications (firmware updates)</h2>
  <div class="card grid3">
    <label class="check"><input type="checkbox" bind:checked={s.notifications.enabled} /> enabled</label>
    <label class="check"><input type="checkbox" bind:checked={s.notifications.desktop} /> desktop</label>
    <label class="check"><input type="checkbox" bind:checked={s.notifications.sound} /> sound</label>
    <label class="check"><input type="checkbox" bind:checked={s.notifications.require_click} /> stay until clicked</label>
    <label>Reminder before reboot (h)<input type="number" step="0.5" bind:value={s.notifications.reboot_reminder_hours} /></label>
    <label>ntfy server<input bind:value={s.notifications.ntfy_server} /></label>
    <label>ntfy topic (phone push)<input bind:value={s.notifications.ntfy_topic} placeholder="off" /></label>
    <span></span>
  </div>
  <p class="small muted">Notifies when the dish has an update pending (with the reboot time), again before the reboot
    (stays on screen until dismissed), and afterwards: updated / restarted / failed. Phone push: install the ntfy app,
    subscribe to a hard-to-guess topic name and enter it here.</p>
  <div class="row"><button onclick={testNotification}>Send test notification</button>
    <span class="small muted">{testMsg}</span></div>

  <h2>Alignment</h2>
  <div class="card grid3">
    <label class="check"><input type="checkbox" bind:checked={s.alignment.enabled} /> record history</label>
    <label>Sample every (s)<input type="number" step="0.1" bind:value={s.alignment.sample_interval_seconds} /></label>
    <label>Optimal band ±°<input type="number" step="0.1" bind:value={s.alignment.optimal_band_deg} /></label>
  </div>

  {#if isTauri() && !isMobile}
  <h2>Startup</h2>
  <div class="card">
    <label class="check"><input type="checkbox" checked={!!autostart} disabled={autostart === null}
      onchange={(e) => setAutostart((e.target as HTMLInputElement).checked)} /> Start at login (hidden in the tray, monitoring)</label>
    {#if autoErr}<div class="err">{autoErr}</div>{/if}
  </div>
  {/if}
  {#each ["elevation", "network", "weather", "retention", "aggregates", "throughput interval", "download size", "upload size", "reminder", "alignment interval", "optimal band"] as k}{#if errors[k]}<div class="err">{k}: {errors[k]}</div>{/if}{/each}
  {#if errors.server}<div class="err">{errors.server}</div>{/if}

  <div class="row" style:margin-top="10px">
    <button class="primary" onclick={save} disabled={busy}>Save</button>
    <button onclick={load}>Revert</button>
    <span class="small" style:color="var(--teal)">{saved}</span>
  </div>
  <p class="small muted">Config file: {file}</p>

  <h2>Data sources</h2>
  <div class="card">
    <table><thead><tr><th>source</th><th>status</th><th>last success</th><th>last error</th></tr></thead><tbody>
      {#each Object.entries(health?.sources ?? {}) as [name, h]}
        {@const x = h as any}
        <tr><td>{name}</td><td style:color={st[x.status]}>{x.status}</td><td>{ago(x.last_success)}</td>
            <td class="small muted">{x.last_error ?? ""}</td></tr>
        {#if x.status_adapter}<tr><td>&nbsp;↳ get_status</td><td style:color={st[x.status_adapter.status]}>{x.status_adapter.status}</td>
            <td>{ago(x.status_adapter.last_success)}</td><td class="small muted">{x.status_adapter.last_error ?? ""}</td></tr>{/if}
      {/each}
    </tbody></table>
    <p class="small muted">Orbital data: {health?.elements?.count} satellites from {health?.elements?.source}
      · retrieved {ago(health?.elements?.retrieved)}<br />Database: {health?.database}</p>
  </div>
</section>
{/if}

<style>
  label { font-size: 11px; color: var(--muted); display: flex; flex-direction: column; gap: 3px; }
  label.radio, label.check { flex-direction: row; align-items: center; color: var(--fg); font-size: 12px; gap: 6px; }
  label.radio input, label.check input { width: auto; }
  .err { color: var(--red); font-size: 11px; margin-top: 4px; }
  .warnText { color: var(--amber); }
</style>
