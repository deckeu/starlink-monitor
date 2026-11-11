<script lang="ts">
  import type { Quality } from "../api/client";
  let { quality }: { quality: Quality } = $props();
  const label: Record<Quality, string> = { observed: "OBS", calculated: "CALC", predicted: "PRED", unavailable: "N/A" };
  const tip: Record<Quality, string> = {
    observed: "Observed: measured directly (dish or network probe)",
    calculated: "Calculated: derived from models / orbital elements, not measured",
    predicted: "Predicted: a forecast of a future value",
    unavailable: "Unavailable: no real source currently provides this value",
  };
</script>

<span class="q {quality}" title={tip[quality]}>{label[quality]}</span>

<style>
  .q { font-size: 9px; font-weight: 700; letter-spacing: .05em; padding: 1px 4px; border-radius: 3px; vertical-align: middle; }
  .observed { background: #39c5bb33; color: var(--teal); }
  .calculated { background: #6cb6ff2e; color: var(--blue); }
  .predicted { background: #ff69b42e; color: var(--pink); }
  .unavailable { background: #8b949e26; color: var(--muted); }
</style>
