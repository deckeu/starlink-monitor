// App theme: follows the operating system's light / dark setting, live, on every platform.
//
// * Windows (WebView2), macOS/iOS (WKWebView), Android (WebView): the webview's
//   `prefers-color-scheme` follows the system setting and changes live.
// * Linux (WebKitGTK): `prefers-color-scheme` only reflects the GTK setting read at start, so
//   the desktop shell also reads the XDG desktop portal (org.freedesktop.appearance
//   color-scheme, set by KDE/GNOME) and sends "system-theme" events when it changes.
//
// `theme.dark` is reactive; `theme.c` is the current palette for canvas/WebGL drawing (CSS
// uses the variables in app.css, switched by the data-theme attribute on <html>).
import { isTauri, invoke } from "@tauri-apps/api/core";

export type Palette = {
  bg: string; card: string; card2: string; fg: string; muted: string; line: string; ring: string; horizon: string;
  teal: string; pink: string; amber: string; gold: string; red: string; blue: string; grey: string;
  bgRgb: string;   // "r,g,b" of bg, for translucent overlays
};

const DARK: Palette = {
  bg: "#15181c", card: "#1e2328", card2: "#252b31", fg: "#f2f4f5", muted: "#8b949e", line: "#2c3238",
  ring: "#3a424a", horizon: "#11161b",
  teal: "#39c5bb", pink: "#ff69b4", amber: "#f0b429", gold: "#ffc94d", red: "#ff5c5c", blue: "#6cb6ff", grey: "#8b949e",
  bgRgb: "21,24,28",
};
const LIGHT: Palette = {
  bg: "#f4f6f8", card: "#ffffff", card2: "#e9edf1", fg: "#1b1f24", muted: "#5b6570", line: "#d5dbe1",
  ring: "#bfc7cf", horizon: "#e6ebf0",
  teal: "#0f8f86", pink: "#d0347f", amber: "#b7791f", gold: "#c99a1e", red: "#d93636", blue: "#2f78c8", grey: "#6b7480",
  bgRgb: "244,246,248",
};

// series colours are written with the dark palette's accents; map them to the current palette
const ACCENT: Record<string, keyof Palette> = {
  "#39c5bb": "teal", "#ff69b4": "pink", "#f0b429": "amber", "#ffc94d": "gold", "#ff5c5c": "red",
  "#6cb6ff": "blue", "#8b949e": "grey",
};

const media = typeof matchMedia === "function" ? matchMedia("(prefers-color-scheme: dark)") : null;
let linuxShell = false;           // the Linux desktop shell reports the portal setting itself

class Theme {
  dark = $state(media ? media.matches : true);
  get c(): Palette { return this.dark ? DARK : LIGHT; }
  /** a dark-palette accent colour (as used in series definitions) in the current palette */
  accent(hex: string): string { const k = ACCENT[hex.toLowerCase()]; return k ? (this.c[k] as string) : hex; }
}
export const theme = new Theme();

function apply() {
  document.documentElement.dataset.theme = theme.dark ? "dark" : "light";
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", theme.c.bg);
}

export async function initTheme() {
  apply();
  media?.addEventListener("change", (e) => { if (!linuxShell) { theme.dark = e.matches; apply(); } });
  if (!isTauri()) return;
  try {
    // Linux desktop only: "dark" | "light" | null (no portal setting -> keep the webview's)
    const s = await invoke<string | null>("system_theme");
    if (s === "dark" || s === "light") {
      linuxShell = true;
      theme.dark = s === "dark"; apply();
      const { listen } = await import("@tauri-apps/api/event");
      await listen<string>("system-theme", (e) => { theme.dark = e.payload !== "light"; apply(); });
    }
  } catch { /* other platforms: the command is a no-op / absent */ }
}
