/*
 * What the sidebar and the space editor say about linked devices. English
 * only for now, like Settings › Sync (features/settings/lib/sync.ts): these
 * move to the message catalogs when sync is translated.
 */
export const devicesCopy = {
  heading: "Devices",
  groupLabel: "Tabs open on your other devices",
  tabsOf: (name: string) => `Tabs open on ${name}`,
  seen: (kind: string, when: string) => `${kind}, synced ${when}`,
  notSeen: (kind: string) => `${kind}, not synced yet`,
  showAll: (count: number) => `Show all ${count}`,
  showFewer: "Show fewer",
  noTabs: "No tabs open here",
  open: (title: string, name: string) => `Open ${title} from ${name}`,
  inFront: "In front",
  spaceSpreads:
    "It is also deleted on your linked devices. For 30 days you can bring it back from Settings › Sync, or from any of them.",
  undoEssentials: (title: string, count: number) =>
    count > 1
      ? `${count} pages removed from Essentials on all linked devices`
      : `${title} removed from Essentials on all linked devices`,
  undoPinned: (title: string, count: number) =>
    count > 1
      ? `${count} pages no longer kept on your linked devices`
      : `${title} no longer kept on your linked devices`,
  undoRemoved: (title: string, count: number) =>
    count > 1
      ? `${count} kept pages closed on all linked devices`
      : `${title} closed on all linked devices`,
  undo: "Undo",
  undoNamed: (line: string) => `Undo: ${line}`,
  undoFailed: "It could not be put back. Find it in Settings › Sync.",
  dismiss: "Dismiss",
  untitled: "Page",
} as const;
