<script lang="ts">
  // Polar sky plot: centre = zenith, rim = horizon, north up, east right (as seen from below).
  // Satellites are CALCULATED positions; the dish boresight marker is OBSERVED (diagnostics).
  let { sats = [], minElevation = 10, selected = null, boresight = null, desired = null, onpick }:
    { sats: any[]; minElevation?: number; selected?: number | null;
      boresight?: { az: number; el: number } | null; desired?: { az: number; el: number } | null;
      onpick?: (norad: number) => void } = $props();

  const R = 100;
  function xy(az: number, el: number) {
    const r = R * (90 - el) / 90;
    const a = (az * Math.PI) / 180;
    return { x: r * Math.sin(a), y: -r * Math.cos(a) };
  }
  // Device API: boresight elevation 90 = dish lying flat (faces the zenith), 0 = vertical
  // (faces the horizon) - so it is directly the elevation the dish faces in the sky.
  function dishPoint(b: { az: number; el: number }) { return xy(b.az, b.el); }
</script>

<svg viewBox="-112 -112 224 224" class="sky">
  <circle r={R} class="horizon" />
  <circle r={R * (90 - minElevation) / 90} class="mask" />
  {#each [30, 60] as e}<circle r={R * (90 - e) / 90} class="ring" />{/each}
  <line x1={-R} y1="0" x2={R} y2="0" class="ring" /><line x1="0" y1={-R} x2="0" y2={R} class="ring" />
  <text x="0" y={-R - 3} class="lbl">N</text><text x={R + 6} y="3" class="lbl">E</text>
  <text x="0" y={R + 9} class="lbl">S</text><text x={-R - 6} y="3" class="lbl">W</text>
  {#each sats as s (s.norad_id)}
    {@const p = xy(s.azimuth_deg, s.elevation_deg)}
    <circle cx={p.x} cy={p.y} r={s.norad_id === selected ? 3.2 : 1.8}
            class="sat" class:sel={s.norad_id === selected} role="button" tabindex="-1"
            onclick={() => onpick?.(s.norad_id)} onkeydown={() => {}}>
      <title>{s.name} · az {s.azimuth_deg.toFixed(1)}° el {s.elevation_deg.toFixed(1)}° · {s.range_km.toFixed(0)} km (calculated)</title>
    </circle>
  {/each}
  {#if desired}
    {@const d = dishPoint(desired)}
    <circle cx={d.x} cy={d.y} r="5" class="desired"><title>Desired boresight (observed, diagnostics)</title></circle>
  {/if}
  {#if boresight}
    {@const b = dishPoint(boresight)}
    <path d="M {b.x - 5} {b.y} L {b.x + 5} {b.y} M {b.x} {b.y - 5} L {b.x} {b.y + 5}" class="dish"><title>Dish boresight (observed, diagnostics): az {boresight.az.toFixed(1)}°, el {boresight.el.toFixed(1)}°</title></path>
  {/if}
</svg>

<style>
  .sky { width: 100%; max-width: 420px; display: block; margin: 0 auto; }
  .horizon { fill: #11161b; stroke: var(--line); stroke-width: .8; }
  .mask { fill: none; stroke: #39c5bb55; stroke-width: .6; stroke-dasharray: 2 2; }
  .ring { fill: none; stroke: #2c3238; stroke-width: .4; }
  .lbl { fill: var(--muted); font-size: 7px; text-anchor: middle; }
  .sat { fill: var(--blue); cursor: pointer; }
  .sat.sel { fill: var(--pink); stroke: #fff; stroke-width: .6; }
  .dish { stroke: var(--teal); stroke-width: 1.6; fill: none; }
  .desired { fill: none; stroke: var(--amber); stroke-width: .8; stroke-dasharray: 1.5 1.5; }
</style>
