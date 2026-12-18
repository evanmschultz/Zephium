import type { HistoryEntry, SearchEngine, Tab } from "../ipc";
import { hostOf, isBlank, looksLikeAddress } from "./format";

/** One row under the address field, in the order it is drawn. */
export type Suggestion =
  | { kind: "go"; input: string }
  | { kind: "search"; input: string; engine: SearchEngine }
  | { kind: "tab"; tab: Tab }
  | { kind: "history"; entry: HistoryEntry };

const MAX_TABS = 3;
const MAX_HISTORY = 8;

const comparable = (url: string) => url.replace(/\/$/u, "").replace(/^https?:\/\/(?:www\.)?/u, "");

function matches(query: string, item: { title: string; url: string }): boolean {
  const needle = query.toLowerCase();
  return item.title.toLowerCase().includes(needle) || item.url.toLowerCase().includes(needle);
}

/**
 * What typing offers: the address or the search first, then open tabs to
 * switch to, then history. A page already open is offered as its tab, never
 * again as a history row; the tab being edited is not offered at all.
 */
export function buildSuggestions(
  input: string,
  context: {
    engine: SearchEngine;
    tabs: readonly Tab[];
    history: readonly HistoryEntry[];
    editingId: string | null;
  },
): Suggestion[] {
  const query = input.trim();
  if (!query) return [];
  const rows: Suggestion[] = [];
  if (looksLikeAddress(query)) rows.push({ kind: "go", input: query });
  rows.push({ kind: "search", input: query, engine: context.engine });
  const open = new Set<string>();
  let tabs = 0;
  for (const tab of context.tabs) {
    if (tab.id === context.editingId || tab.private || isBlank(tab.url)) continue;
    open.add(comparable(tab.url));
    if (tabs < MAX_TABS && matches(query, tab)) {
      rows.push({ kind: "tab", tab });
      tabs += 1;
    }
  }
  const seen = new Set<string>();
  for (const entry of context.history) {
    const key = comparable(entry.url);
    if (open.has(key) || seen.has(key)) continue;
    seen.add(key);
    rows.push({ kind: "history", entry });
    if (seen.size >= MAX_HISTORY) break;
  }
  return rows;
}

/** A stable key for a suggestion row. */
export function suggestionKey(row: Suggestion): string {
  switch (row.kind) {
    case "go":
      return "go";
    case "search":
      return "search";
    case "tab":
      return `tab:${row.tab.id}`;
    case "history":
      return `history:${row.entry.id}`;
  }
}

/** The host shown under a suggestion's title, if it has one. */
export function suggestionHost(row: Suggestion): string {
  if (row.kind === "tab") return hostOf(row.tab.url);
  if (row.kind === "history") return hostOf(row.entry.url);
  return "";
}
