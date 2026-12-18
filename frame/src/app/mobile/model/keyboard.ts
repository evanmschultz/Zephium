/**
 * Keyboard movement in the chrome, as plain data: where Tab, the arrow keys,
 * Home and End go. The DOM side is `../focus.ts`.
 */

/**
 * The item Tab (or Shift-Tab, `backward`) moves to in `order`, wrapping
 * around; the first (or last) when the focus is on none of them.
 */
export function nextInOrder<T>(
  order: readonly T[],
  current: T | null,
  backward: boolean,
): T | null {
  if (order.length === 0) return null;
  const at = current === null ? -1 : order.indexOf(current);
  if (at < 0) return (backward ? order.at(-1) : order[0]) ?? null;
  const step = backward ? order.length - 1 : 1;
  return order[(at + step) % order.length] ?? null;
}

/**
 * Where an arrow key, Home or End moves in a list or a grid of `length`
 * items, `columns` wide, from `index`: Up and Down move a row, Left and
 * Right one item; null for any other key or when it would leave the list.
 */
export function arrowMove(key: string, index: number, length: number, columns = 1): number | null {
  if (length === 0) return null;
  const last = length - 1;
  const to = (() => {
    switch (key) {
      case "ArrowDown":
        return index + Math.max(1, columns);
      case "ArrowUp":
        return index - Math.max(1, columns);
      case "ArrowRight":
        return columns > 1 ? index + 1 : null;
      case "ArrowLeft":
        return columns > 1 ? index - 1 : null;
      case "Home":
        return 0;
      case "End":
        return last;
      default:
        return null;
    }
  })();
  if (to === null || to < 0 || to > last || to === index) return null;
  return to;
}

/** Whether a key asks for a context menu: the menu key, or Shift-F10. */
export function opensContextMenu(key: { key: string; shiftKey: boolean }): boolean {
  return key.key === "ContextMenu" || (key.key === "F10" && key.shiftKey);
}
