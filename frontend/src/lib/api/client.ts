// REST + WebSocket client for the local backend.
// Inside Tauri the port/token come from the Rust shell's handshake (backend_info);
// in a plain browser during development the backend runs with `--dev` (port 8765, token "dev").
import { invoke, isTauri } from "@tauri-apps/api/core";

export type Quality = "observed" | "calculated" | "predicted" | "unavailable";
export interface Metric {
  metric: string;
  value: number | boolean | string | null;
  unit: string | null;
  source: string;
  quality: Quality;
  ts: number;
  note?: string | null;
}
export interface Envelope<T = any> { topic: string; ts: number; data: T }

let conn: Promise<{ base: string; token: string }> | null = null;
/** Last reason the backend could not be reached (shown in the panel); "" when connected. */
export const connState = { error: "", listeners: new Set<(e: string) => void>() };
function setConnError(e: string) {
  if (e === connState.error) return;
  connState.error = e;
  for (const f of connState.listeners) f(e);
}

export function connection() {
  if (!conn) {
    conn = (async () => {
      if (isTauri()) {
        const info = await invoke<{ port: number; token: string }>("backend_info");
        return { base: `http://127.0.0.1:${info.port}`, token: info.token };
      }
      return { base: "http://127.0.0.1:8765", token: "dev" };
    })();
    conn.catch(() => (conn = null)); // retry the handshake next time
  }
  return conn;
}

export async function api<T = any>(path: string, init: RequestInit = {}): Promise<T> {
  const { base, token } = await connection();
  const r = await fetch(base + path, {
    ...init,
    headers: { ...(init.headers || {}), Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
  });
  const body = await r.json().catch(() => null);
  if (!r.ok) {
    const err: any = new Error(typeof body?.detail === "string" ? body.detail : `HTTP ${r.status}`);
    err.status = r.status;
    err.detail = body?.detail;
    throw err;
  }
  return body as T;
}

/** Authenticated binary GET (images). */
export async function apiBlob(path: string): Promise<Blob> {
  const { base, token } = await connection();
  const r = await fetch(base + path, { headers: { Authorization: `Bearer ${token}` } });
  if (!r.ok) {
    const body = await r.json().catch(() => null);
    throw new Error(typeof body?.detail === "string" ? body.detail : `HTTP ${r.status}`);
  }
  return r.blob();
}

/** Live telemetry stream with automatic reconnect (backend restarts, sleep/resume).
 *  `onOpen(send)` runs on every (re)connect so subscriptions can be re-sent. */
export function openTelemetry(onMessage: (m: Envelope) => void, onState: (open: boolean) => void,
                              onOpen?: (send: (msg: object) => void) => void) {
  let ws: WebSocket | null = null;
  let stopped = false;
  let delay = 1000;
  const start = async () => {
    if (stopped) return;
    try {
      const { base, token } = await connection();
      ws = new WebSocket(base.replace("http", "ws") + `/ws/telemetry?token=${encodeURIComponent(token)}`);
      ws.onopen = () => { delay = 1000; setConnError(""); onState(true); onOpen?.((m) => ws?.send(JSON.stringify(m))); };
      ws.onmessage = (e) => onMessage(JSON.parse(e.data));
      ws.onclose = () => { onState(false); conn = null; retry(); };
      ws.onerror = () => { setConnError(`cannot open the live connection to ${base}`); ws?.close(); };
    } catch (e: any) {
      const msg = typeof e === "string" ? e : e?.message ?? String(e);
      setConnError(`backend not available: ${msg}`);
      clientLog("error", `connection failed: ${msg}`);
      retry();
    }
  };
  const retry = () => {
    if (stopped) return;
    setTimeout(start, delay);
    delay = Math.min(delay * 2, 15000);
  };
  start();
  return {
    stop: () => { stopped = true; ws?.close(); },
    send: (m: object) => { if (ws?.readyState === WebSocket.OPEN) ws.send(JSON.stringify(m)); },
  };
}

/** Forward a message to the backend log (frontend diagnostics; never throws). */
export function clientLog(level: "info" | "warn" | "error", message: string) {
  api("/api/diagnostics/client", { method: "POST", body: JSON.stringify({ level, message }),
                                   headers: { "Content-Type": "application/json" } }).catch(() => {});
}

let hooked = false;
/** Mirror uncaught errors and console.error/warn into the backend log (rate-limited). */
export function hookClientErrors() {
  if (hooked) return;
  hooked = true;
  let budget = 50;
  const send = (level: "warn" | "error", args: unknown[]) => {
    if (budget-- <= 0) return;
    clientLog(level, args.map((a) => (a instanceof Error ? `${a.message}\n${a.stack ?? ""}` : typeof a === "string" ? a : JSON.stringify(a))).join(" "));
  };
  const ce = console.error.bind(console), cw = console.warn.bind(console);
  console.error = (...a: unknown[]) => { send("error", a); ce(...a); };
  console.warn = (...a: unknown[]) => { send("warn", a); cw(...a); };
  window.addEventListener("error", (e) => send("error", [`${e.message} @ ${e.filename}:${e.lineno}`]));
  window.addEventListener("unhandledrejection", (e) => send("error", ["unhandled rejection:", String((e as any).reason?.message ?? ""), String((e as any).reason?.stack ?? (e as any).reason)]));
}
