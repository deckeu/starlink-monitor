<script lang="ts">
  import { onMount } from "svelte";
  import { invoke, isTauri } from "@tauri-apps/api/core";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { telemetry as t } from "./lib/stores/telemetry.svelte";
  import Dashboard from "./routes/Dashboard.svelte";
  import Satellites from "./routes/Satellites.svelte";
  import Alignment from "./routes/Alignment.svelte";
  import Network from "./routes/Network.svelte";
  import History from "./routes/History.svelte";
  import Settings from "./routes/Settings.svelte";
  import { isMobile, isAndroid } from "./lib/platform";
  import { api } from "./lib/api/client";

  const pages = { Overview: Dashboard, Satellites, Alignment, Network, History, Settings } as const;
  type Page = keyof typeof pages;
  let page = $state<Page>((localStorage.getItem("page") as Page) || "Overview");
  $effect(() => { localStorage.setItem("page", page); });
  const Current = $derived(pages[page]);

  onMount(() => {
    t.start();
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") hide(); };
    window.addEventListener("keydown", key);
    // mobile: the backend slows its collectors while the app is not on screen (battery)
    const vis = () => { if (isMobile) api("/api/app/state", { method: "POST", headers: { "Content-Type": "application/json" },
                                                            body: JSON.stringify({ background: document.hidden }) }).catch(() => {}); };
    document.addEventListener("visibilitychange", vis);
    return () => { window.removeEventListener("keydown", key); document.removeEventListener("visibilitychange", vis); };
  });

  const isWin = navigator.userAgent.includes("Windows");
  const desktop = isTauri() && !isMobile;
  const hide = () => (isTauri() ? invoke("panel_hide") : undefined);
  const exitApp = () => { if (confirm("Exit Starlink Monitor? Monitoring stops until it is started again.")) invoke("app_exit"); };
  // drag the left edge to resize horizontally (the right edge stays docked to the screen edge)
  const grip = (e: MouseEvent) => { if (e.button === 0 && isTauri()) getCurrentWindow().startResizeDragging("West"); };
</script>

<div class="shell" class:mobile={isMobile} class:android={isAndroid && isTauri()}>
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  {#if !isMobile}<div class="grip" onmousedown={grip} role="separator" aria-orientation="vertical" tabindex="-1"></div>{/if}
  <header>
    <span class="dot" style:background={t.connected ? "var(--teal)" : "var(--red)"}
          title={t.connected ? "live telemetry connected" : "backend not connected"}></span>
    <b>Starlink Monitor</b>
    <span class="spacer"></span>
    {#if !isMobile}<button class="icon" title="Hide panel (Esc) - monitoring continues" onclick={hide}>⟩</button>{/if}
    {#if desktop}<button class="icon" title="Exit (stops monitoring)" onclick={exitApp}>⏻</button>{/if}
  </header>
  <nav>
    {#each Object.keys(pages) as p}
      <button class:active={page === p} onclick={() => (page = p as Page)}>{p}</button>
    {/each}
  </nav>
  {#if !t.connected && t.connError}
    <div class="connerr">⚠ {t.connError}<br /><span>The panel keeps retrying.{#if !isMobile} Logs: <code>{isWin ? "%LOCALAPPDATA%\\starlink-monitor\\logs" : "~/.local/share/starlink-monitor/logs"}</code> (shell.log, backend.log){/if}</span></div>
  {/if}
  <main><Current /></main>
</div>

<style>
  .shell { position: relative; height: 100%; display: flex; flex-direction: column; border-left: 1px solid var(--line); }
  .shell.mobile { border-left: none; padding-top: env(safe-area-inset-top); padding-bottom: env(safe-area-inset-bottom); }
  /* Android draws the app edge-to-edge under the status and gesture bars, and its WebView
     reports no safe-area insets: reserve them explicitly */
  .shell.android { padding-top: max(env(safe-area-inset-top), 26px); padding-bottom: max(env(safe-area-inset-bottom), 18px); }
  .grip { position: absolute; left: 0; top: 0; bottom: 0; width: 6px; cursor: ew-resize; z-index: 10; }
  .grip:hover { background: var(--teal); }
  header { display: flex; align-items: center; gap: 8px; padding: 12px 14px 6px 16px; font-size: 15px; }
  .dot { width: 10px; height: 10px; border-radius: 50%; }
  .icon { background: transparent; color: var(--muted); font-size: 15px; padding: 2px 8px; }
  .icon:hover { color: var(--fg); background: var(--card); }
  nav { display: flex; gap: 2px; padding: 0 14px 8px 16px; }
  nav button { flex: 1; font-size: 12px; font-weight: 600; padding: 5px 0; }
  nav button.active { background: var(--teal); color: var(--bg); }
  .connerr { margin: 0 14px 8px 16px; padding: 8px 10px; border-radius: 4px; background: var(--warnbg); color: var(--amber); font-size: 12px; }
  .connerr span { color: var(--muted); font-size: 11px; }
  main { flex: 1; overflow-y: auto; padding: 0 14px 16px 16px; }
</style>
