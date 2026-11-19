// CesiumJS resolves its workers/assets relative to this (copied to dist/cesium by Vite)
(window as any).CESIUM_BASE_URL = "/cesium/";
import { mount } from "svelte";
import "./app.css";
import App from "./App.svelte";
import { hookClientErrors } from "./lib/api/client";
import { initTheme } from "./lib/theme.svelte";

hookClientErrors();
initTheme();

// The app itself never zooms: no pinch / ctrl+wheel / ctrl +- page zoom on any platform. Zoomable
// features (globe, sky plot, charts) handle their own gestures on their canvases.
const ownsGestures = (t: EventTarget | null) => t instanceof Element && !!t.closest("canvas, .zoomable");
for (const ev of ["gesturestart", "gesturechange", "gestureend"])            // iOS / macOS WebKit pinch
  document.addEventListener(ev, (e) => { if (!ownsGestures(e.target)) e.preventDefault(); }, { passive: false });
window.addEventListener("wheel", (e) => { if (e.ctrlKey && !ownsGestures(e.target)) e.preventDefault(); }, { passive: false });
window.addEventListener("keydown", (e) => {
  if ((e.ctrlKey || e.metaKey) && ["+", "=", "-", "_", "0"].includes(e.key)) e.preventDefault();
});
// (double-tap zoom: prevented by touch-action in app.css - no touchend hack, it would eat quick taps)

const app = mount(App, { target: document.getElementById("app")! });
export default app;
