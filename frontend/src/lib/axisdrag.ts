// TradingView-style axis scaling by dragging on the axis labels (shared by the charts).
//   value (y) axis: drag up = zoom in (smaller range), drag down = zoom out; scales around the
//                   middle of the visible range
//   time (x) axis:  drag right = zoom in, drag left = zoom out; anchored at the right edge (newest)
//   double-click an axis: back to automatic range
//   drag inside the plot: pan (up/down moves the value range, left/right moves back/forward in
//                   time); double-click inside the plot: everything back to automatic
export type Range = { lo: number; hi: number };

const PX_PER_E = 120;          // pixels of drag that scale the range by a factor of e (~2.7x)

/** New y range after dragging `dy` px (screen coordinates: positive = down). */
export function dragValue(start: Range, dy: number): Range {
  const mid = (start.lo + start.hi) / 2, half = ((start.hi - start.lo) / 2) * Math.exp(dy / PX_PER_E);
  return { lo: mid - half, hi: mid + half };
}

/** New time range after dragging `dx` px (positive = right), right edge kept. */
export function dragTime(start: Range, dx: number, minSpan = 1e-9): Range {
  const span = Math.max(minSpan, (start.hi - start.lo) * Math.exp(-dx / PX_PER_E));
  return { lo: start.hi - span, hi: start.hi };
}

/** Attach drag + double-click handling to an element. `begin` returns the range at drag start
 *  (or null to ignore), `move` gets the pixel delta (dx, dy) since the start. */
export function axisDrag(el: HTMLElement, h: { begin: (e: PointerEvent) => boolean; move: (dx: number, dy: number) => void;
                                              end?: () => void; reset: (e: MouseEvent) => void }) {
  let x0 = 0, y0 = 0, active = false;
  const down = (e: PointerEvent) => {
    if (e.button !== 0 || !h.begin(e)) return;
    active = true; x0 = e.clientX; y0 = e.clientY;
    el.setPointerCapture(e.pointerId); e.preventDefault();
  };
  const move = (e: PointerEvent) => { if (active) h.move(e.clientX - x0, e.clientY - y0); };
  const up = (e: PointerEvent) => {
    if (!active) return;
    active = false; el.releasePointerCapture(e.pointerId); h.end?.();
  };
  const dbl = (e: MouseEvent) => h.reset(e);
  el.addEventListener("pointerdown", down); el.addEventListener("pointermove", move);
  el.addEventListener("pointerup", up); el.addEventListener("pointercancel", up); el.addEventListener("dblclick", dbl);
  return () => {
    el.removeEventListener("pointerdown", down); el.removeEventListener("pointermove", move);
    el.removeEventListener("pointerup", up); el.removeEventListener("pointercancel", up); el.removeEventListener("dblclick", dbl);
  };
}

/** Range moved by a drag of `dpx` px across a plot `sizePx` px long. `sign` = +1 when dragging
 *  in the positive pixel direction should move the range towards higher values. */
export function panRange(start: Range, dpx: number, sizePx: number, sign: 1 | -1): Range {
  const d = sign * (dpx / Math.max(1, sizePx)) * (start.hi - start.lo);
  return { lo: start.lo + d, hi: start.hi + d };
}
