// Shared live state, fed by the telemetry WebSocket (Svelte 5 runes).
import { connState, openTelemetry, type Envelope, type Metric } from "../api/client";

export interface Topic<T = any> { ts: number; data: T }

class Telemetry {
  connected = $state(false);
  connError = $state("");
  dish = $state<{ ts: number; metrics?: Record<string, Metric>; connected?: boolean; error?: string } | null>(null);
  network = $state<{ ts: number; metrics: Record<string, Metric> } | null>(null);
  weather = $state<{ ts: number; location: any; metrics: Record<string, Metric> } | null>(null);
  satellites = $state<any>(null);
  elements = $state<any>(null);
  health = $state<Record<string, any> | null>(null);
  events = $state<any[]>([]);
  lastMessage = $state(0);
  /** latest 1 Hz sky feed (opt-in); NOT reactive on purpose - read every frame by the sky view */
  sky: any = null;
  skyListeners = new Set<(sky: any) => void>();
  alignment = $state<any>(null);
  /** live calibration batches (opt-in "calib", ~20 packets/s); listeners, not reactive state */
  calibListeners = new Set<(c: any) => void>();
  private conn: { stop: () => void; send: (m: object) => void } | null = null;
  private topics = new Map<string, number>();     // opt-in topic -> number of screens using it

  start() {
    if (this.conn) return;
    connState.listeners.add((e) => (this.connError = e));
    this.conn = openTelemetry((m: Envelope) => this.handle(m), (open) => (this.connected = open),
      (send) => { for (const [topic, n] of this.topics) if (n > 0) send({ op: "subscribe", topic }); });
  }

  /** Opt in to a high-rate topic while a screen is shown; returns the unsubscribe function. */
  want(topic: string): () => void {
    const n = (this.topics.get(topic) ?? 0) + 1;
    this.topics.set(topic, n);
    if (n === 1) this.conn?.send({ op: "subscribe", topic });
    return () => {
      const m = (this.topics.get(topic) ?? 1) - 1;
      this.topics.set(topic, m);
      if (m === 0) { this.conn?.send({ op: "unsubscribe", topic }); if (topic === "sky") this.sky = null; }
    };
  }

  private handle(m: Envelope) {
    this.lastMessage = Date.now();
    switch (m.topic) {
      case "dish": this.dish = m.data; break;
      case "network": this.network = m.data; break;
      case "weather": this.weather = m.data; break;
      case "satellites": this.satellites = m.data; break;
      case "elements": this.elements = m.data; break;
      case "health": this.health = m.data; break;
      case "event": this.events = [m.data, ...this.events].slice(0, 200); break;
      case "sky": this.sky = m.data; for (const f of this.skyListeners) f(m.data); break;
      case "alignment": this.alignment = m.data; break;
      case "calib": for (const f of this.calibListeners) f(m.data); break;
    }
  }

  dishMetric(name: string): Metric | undefined {
    return this.dish?.metrics?.[name];
  }
}

export const telemetry = new Telemetry();
