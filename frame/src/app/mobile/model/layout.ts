import type { PageLayout } from "../ipc";

/**
 * The iPad's sidebar layout: at least 768 CSS px wide, and tall enough that
 * an iPhone turned sideways (393 to 440 px tall) keeps the phone bar.
 */
export const WIDE_QUERY = "(min-width: 768px) and (min-height: 600px)";

export type Rect = { top: number; right: number; bottom: number; left: number };

/** The page rect as insets from the window's edges, without the overlay flag. */
export type Insets = Omit<PageLayout, "overlay">;

/**
 * The page area's insets from the window's edges, in whole CSS px. A slot
 * that overflows the window is clamped to it, so native never gets a
 * negative inset.
 */
export function pageInsets(slot: Rect, viewport: { width: number; height: number }): Insets {
  const clamp = (value: number) => Math.max(0, Math.round(value));
  return {
    top: clamp(slot.top),
    right: clamp(viewport.width - slot.right),
    bottom: clamp(viewport.height - slot.bottom),
    left: clamp(slot.left),
  };
}

export function sameLayout(a: PageLayout | null, b: PageLayout): boolean {
  return (
    !!a &&
    a.top === b.top &&
    a.right === b.right &&
    a.bottom === b.bottom &&
    a.left === b.left &&
    a.overlay === b.overlay
  );
}

/**
 * Sends the page rect to native only when it changed, one call at a time:
 * a newer layout measured while a call is in flight replaces any queued one,
 * so native always ends on the latest rect.
 */
export class LayoutReporter {
  #sent: PageLayout | null = null;
  #queued: PageLayout | null = null;
  #busy = false;
  readonly #send: (layout: PageLayout) => Promise<void>;
  readonly #failed: (error: unknown) => void;

  constructor(send: (layout: PageLayout) => Promise<void>, failed: (error: unknown) => void) {
    this.#send = send;
    this.#failed = failed;
  }

  report(layout: PageLayout): void {
    if (this.#busy) {
      this.#queued = layout;
      return;
    }
    if (sameLayout(this.#sent, layout)) return;
    this.#busy = true;
    this.#sent = layout;
    void this.#send(layout)
      .catch((error: unknown) => {
        // Native never took it, so the same rect must be sent again.
        this.#sent = null;
        this.#failed(error);
      })
      .finally(() => {
        this.#busy = false;
        const next = this.#queued;
        this.#queued = null;
        if (next) this.report(next);
      });
  }
}
