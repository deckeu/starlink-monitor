// Formatting helpers. Unavailable values are shown as such - never as fabricated numbers.
import type { Metric } from "./api/client";

export function fmtValue(m: Metric | undefined | null, digits = 1): string {
  if (!m || m.quality === "unavailable" || m.value === null || m.value === undefined) return "unavailable";
  if (typeof m.value === "boolean") return m.value ? "yes" : "no";
  if (typeof m.value === "number") return m.value.toFixed(digits) + (m.unit ? ` ${m.unit}` : "");
  return String(m.value) + (m.unit ? ` ${m.unit}` : "");
}

export function ago(ts: number | null | undefined): string {
  if (!ts) return "never";
  const s = Math.max(0, Date.now() / 1000 - ts);
  if (s < 5) return "just now";
  if (s < 90) return `${Math.round(s)} s ago`;
  if (s < 5400) return `${Math.round(s / 60)} min ago`;
  if (s < 172800) return `${(s / 3600).toFixed(1)} h ago`;
  return `${Math.round(s / 86400)} d ago`;
}

export function clock(ts: number): string {
  return new Date(ts * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

export function dateTime(ts: number): string {
  return new Date(ts * 1000).toLocaleString([], { day: "2-digit", month: "short", hour: "2-digit", minute: "2-digit" });
}

export function duration(s: number): string {
  const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  return d ? `${d}d ${h}h` : h ? `${h}h ${m}m` : `${m}m`;
}
