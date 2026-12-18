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
    "It is also deleted on your linked devices. For 30 days, any of them can bring it back.",
} as const;
