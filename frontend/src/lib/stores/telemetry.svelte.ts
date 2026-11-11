// Shared live state, fed by the telemetry WebSocket (Svelte 5 runes).
import { openTelemetry, type Envelope, type Metric } from "../api/client";

export interface Topic<T = any> { ts: number; data: T }

class Telemetry {
  connected = $state(false);
  dish = $state<{ ts: number; metrics?: Record<string, Metric>; connected?: boolean; error?: string } | null>(null);
  network = $state<{ ts: number; metrics: Record<string, Metric> } | null>(null);
  weather = $state<{ ts: number; location: any; metrics: Record<string, Metric> } | null>(null);
  satellites = $state<any>(null);
  elements = $state<any>(null);
  health = $state<Record<string, any> | null>(null);
  events = $state<any[]>([]);
  lastMessage = $state(0);
  private stop: (() => void) | null = null;

  start() {
    if (this.stop) return;
    this.stop = openTelemetry((m: Envelope) => this.handle(m), (open) => (this.connected = open));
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
    }
  }

  dishMetric(name: string): Metric | undefined {
    return this.dish?.metrics?.[name];
  }
}

export const telemetry = new Telemetry();
