import type { Cover, PageLayout, PageLayoutMode } from "../ipc";

/**
 * The iPad's sidebar layout: at least 768 CSS px wide, and tall enough that
 * an iPhone turned sideways (393 to 440 px tall) keeps the phone bar.
 */
export const WIDE_QUERY = "(min-width: 768px) and (min-height: 600px)";

export type Rect = { top: number; right: number; bottom: number; left: number };

/** The page rect as insets from the window's edges. */
export type Insets = Pick<PageLayout, "top" | "right" | "bottom" | "left">;

/** The chrome's viewport, in CSS px. */
export type Viewport = Pick<PageLayout, "width" | "height">;

/** What an open sheet does to the page: hides it, or covers part of it. */
export type SheetArea = { overlay: boolean; cover: Cover | null };

/**
 * The page area's insets from the window's edges, in whole CSS px. A slot
 * that overflows the window is clamped to it, so native never gets a
 * negative inset.
 */
export function pageInsets(slot: Rect, viewport: Viewport): Insets {
  const clamp = (value: number) => Math.max(0, Math.round(value));
  return {
    top: clamp(slot.top),
    right: clamp(viewport.width - slot.right),
    bottom: clamp(viewport.height - slot.bottom),
    left: clamp(slot.left),
  };
}

/**
 * Whether the bars show. The standard layout always shows them. The
 * whole-screen layout shows them when the person asked (the floating button,
 * a shortcut) or when the page cannot stand alone: no page yet, a failed
 * load, a sheet or a notice. So an address can always be typed.
 */
export function showsNavigation(
  mode: PageLayoutMode,
  asked: boolean,
  forced: { blank: boolean; failed: boolean; sheet: boolean; notice: boolean },
): boolean {
  return (
    mode !== "whole" || asked || forced.blank || forced.failed || forced.sheet || forced.notice
  );
}

/** A sheet panel's rect, grown to whole CSS px so no sliver of page shows over it. */
export function coverOf(rect: Rect): Cover {
  const left = Math.floor(rect.left);
  const top = Math.floor(rect.top);
  return {
    x: left,
    y: top,
    width: Math.max(0, Math.ceil(rect.right) - left),
    height: Math.max(0, Math.ceil(rect.bottom) - top),
  };
}

/**
 * What an open sheet does to the page. A full sheet on a phone hides it; a
 * phone's action sheet and every iPad panel cover only their own rect, and
 * the page stays visible, dimmed, around them. Unmeasured, it hides the page.
 */
export function sheetArea(
  open: boolean,
  sheet: { full: boolean; panel: Rect | null } | null,
): SheetArea {
  if (!open) return { overlay: false, cover: null };
  if (!sheet || sheet.full || !sheet.panel) return { overlay: true, cover: null };
  return { overlay: false, cover: coverOf(sheet.panel) };
}

/** A key that toggles the navigation or opens the address field, or null. */
export function shortcutOf(key: {
  code: string;
  metaKey: boolean;
  altKey: boolean;
  ctrlKey: boolean;
  shiftKey: boolean;
}): "toggle" | "address" | null {
  if (!key.metaKey || key.ctrlKey || key.shiftKey) return null;
  // Option-Command-T: the Mac's usual Show/Hide Toolbar.
  if (key.code === "KeyT" && key.altKey) return "toggle";
  if (key.code === "KeyL" && !key.altKey) return "address";
  return null;
}

const sameCover = (a: Cover | null, b: Cover | null) =>
  a === b ||
  (!!a && !!b && a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height);

export function sameLayout(a: PageLayout | null, b: PageLayout): boolean {
  return (
    !!a &&
    a.top === b.top &&
    a.right === b.right &&
    a.bottom === b.bottom &&
    a.left === b.left &&
    a.overlay === b.overlay &&
    a.whole === b.whole &&
    a.navigation === b.navigation &&
    a.width === b.width &&
    a.height === b.height &&
    sameCover(a.cover, b.cover)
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
