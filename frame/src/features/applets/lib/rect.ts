import type { AppletRect } from "$shared/ipc/bindings";

/**
 * Where an applet shows when it takes the whole window: everything under
 * the band, in CSS px from the window's top left. Native clamps it into the
 * window again; this only keeps numbers it can use.
 */
export function wholeRect(band: number, width: number, height: number): AppletRect | null {
  const top = Number.isFinite(band) ? Math.max(0, Math.ceil(band)) : 0;
  if (!Number.isFinite(width) || !Number.isFinite(height)) return null;
  const rest = height - top;
  if (width < 1 || rest < 1) return null;
  return { x: 0, y: top, width, height: rest };
}
