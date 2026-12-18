import type { SyncDeviceTab } from "$shared/ipc/bindings";

/** Rows a device shows before "Show all". */
export const FIRST_ROWS = 5;

/**
 * The tabs of a device to show in `space`. A device that keeps its tabs in
 * the shared spaces shows those of this space, and a tab whose space is gone
 * shows in the first space. A device that names no shared space (an older
 * build) shows all its tabs everywhere.
 */
export function tabsInSpace(
  tabs: readonly SyncDeviceTab[],
  space: string | null,
  spaces: readonly string[],
): SyncDeviceTab[] {
  const known = new Set(spaces);
  if (space === null || !tabs.some((tab) => tab.space !== null && known.has(tab.space)))
    return [...tabs];
  const first = spaces[0] ?? null;
  return tabs.filter((tab) =>
    tab.space !== null && known.has(tab.space) ? tab.space === space : space === first,
  );
}

/** The host a tab's address names, for a second line; the address itself
 *  when it does not parse. */
export function hostOf(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}

/** How long ago `then` was, in Unix seconds, as short words. */
export function seenAgo(then: number, now: number): string {
  const seconds = Math.max(0, now - then);
  if (seconds < 60) return "just now";
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
  if (seconds < 86_400) return `${Math.floor(seconds / 3600)} h ago`;
  const days = Math.floor(seconds / 86_400);
  return days === 1 ? "yesterday" : `${days} days ago`;
}
