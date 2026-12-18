import { nextInOrder } from "./model/keyboard";

/** What the Tab key stops on in the chrome. */
const TABBABLE = [
  "a[href]",
  "button:not([disabled])",
  'input:not([disabled]):not([type="hidden"])',
  "select:not([disabled])",
  "textarea:not([disabled])",
  "summary",
  '[tabindex]:not([tabindex="-1"])',
].join(",");

/** The controls in `scope` the Tab key stops on, in page order. */
function tabbables(scope: ParentNode): HTMLElement[] {
  return [...scope.querySelectorAll<HTMLElement>(TABBABLE)].filter(
    (element) =>
      element.tabIndex >= 0 &&
      !element.closest("[inert], [hidden], [aria-hidden='true']") &&
      element.getClientRects().length > 0,
  );
}

/**
 * Moves the focus to the next (or previous) control of the chrome, as Tab
 * does in a desktop browser. WebKit on iPadOS lets Tab reach only text
 * fields unless Full Keyboard Access is on; this lets it reach every
 * control. An open menu or sheet keeps the focus inside it. False when
 * there is nothing to move to.
 */
export function moveFocus(root: HTMLElement, backward: boolean): boolean {
  const scope =
    root.querySelector<HTMLElement>("[role='menu']") ??
    root.querySelector<HTMLElement>(".sheet-host .sheet") ??
    root;
  const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const order = tabbables(scope);
  const next = nextInOrder(order, active && order.includes(active) ? active : null, backward);
  if (!next) return false;
  next.focus();
  return true;
}
