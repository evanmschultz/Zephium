import { copy } from "../copy";

/*
 * What the chrome shows for an address, a title and a time. Pure, so the
 * phone bar, the tab grid and the sidebar can never disagree about a name.
 */

const BLANK = new Set(["", "about:blank"]);

/** A tab with no page yet shows the start page rather than a page view. */
export function isBlank(url: string): boolean {
  return BLANK.has(url.trim());
}

/** The host a person recognises: no scheme, no "www.", no port. */
export function hostOf(url: string): string {
  if (isBlank(url)) return "";
  try {
    const parsed = new URL(url);
    if (parsed.protocol === "http:" || parsed.protocol === "https:")
      return parsed.hostname.replace(/^www\./u, "");
    return parsed.protocol.replace(/:$/u, "");
  } catch {
    return url;
  }
}

/** A tab's or entry's name: its title, else its host, else the fallback. */
export function titleOf(item: { title: string; url: string }, fallback: string): string {
  return item.title.trim() || hostOf(item.url) || fallback;
}

/** The letter drawn on a site's tile when no icon is available. */
export function monogram(item: { title: string; url: string }): string {
  const source = hostOf(item.url) || item.title.trim();
  const first = [...source][0];
  return first ? first.toUpperCase() : "";
}

/** True when the words would be taken as an address rather than a search. */
export function looksLikeAddress(input: string): boolean {
  const text = input.trim();
  if (!text || /\s/u.test(text)) return false;
  if (/^[a-z][a-z0-9+.-]*:/iu.test(text) && !/^[^:]+:\d+(?:\/|$)/u.test(text))
    return /^(?:https?|about|file|data|mailto):/iu.test(text);
  if (/^localhost(?::\d+)?(?:\/|$)/iu.test(text)) return true;
  if (/^\[[0-9a-f:.]+\](?::\d+)?(?:\/|$)/iu.test(text)) return true;
  if (/^\d{1,3}(?:\.\d{1,3}){3}(?::\d+)?(?:[/?#]|$)/u.test(text)) return true;
  const host = text.split(/[/?#]/u)[0]?.replace(/:\d+$/u, "") ?? "";
  return /^(?:[a-z0-9-]+\.)+[a-z0-9-]{2,}$/iu.test(host);
}

const DAY = 86_400;

/** Local midnight at the start of the day that holds the time, in seconds. */
export function startOfDay(seconds: number): number {
  const date = new Date(seconds * 1000);
  date.setHours(0, 0, 0, 0);
  return Math.floor(date.getTime() / 1000);
}

/** "Today", "Yesterday" or a date, for a history day heading. */
export function dayLabel(seconds: number, now: number, locale?: string): string {
  const day = startOfDay(seconds);
  const today = startOfDay(now);
  if (day === today) return copy.today;
  if (day === startOfDay(today - DAY / 2)) return copy.yesterday;
  return new Date(seconds * 1000).toLocaleDateString(locale, {
    weekday: "long",
    month: "long",
    day: "numeric",
    ...(new Date(seconds * 1000).getFullYear() === new Date(now * 1000).getFullYear()
      ? {}
      : { year: "numeric" }),
  });
}

/** The clock time of a visit. */
export function clockTime(seconds: number, locale?: string): string {
  return new Date(seconds * 1000).toLocaleTimeString(locale, {
    hour: "numeric",
    minute: "2-digit",
  });
}

/** "Just now", "5 min ago" and so on, for the last sync. */
export function relativeTime(seconds: number, now: number): string {
  const ago = Math.max(0, now - seconds);
  if (ago < 45) return copy.justNow;
  if (ago < 3600) return copy.minutesAgo(Math.max(1, Math.round(ago / 60)));
  if (ago < DAY) return copy.hoursAgo(Math.round(ago / 3600));
  const days = Math.round(ago / DAY);
  return days === 1 ? copy.yesterday : copy.daysAgo(days);
}

/** Groups entries already ordered newest first into days, keeping that order. */
export function groupByDay<T extends { visitedAt: number }>(
  entries: readonly T[],
): Array<{ day: number; entries: T[] }> {
  const groups: Array<{ day: number; entries: T[] }> = [];
  for (const entry of entries) {
    const day = startOfDay(entry.visitedAt);
    const last = groups.at(-1);
    if (last && last.day === day) last.entries.push(entry);
    else groups.push({ day, entries: [entry] });
  }
  return groups;
}

export type ClearSpan = "hour" | "today" | "week" | "all";

/** The span history_clear removes for a choice, in seconds, end inclusive of now. */
export function clearRange(span: ClearSpan, now: number): { start: number; end: number } {
  const end = now + 1;
  switch (span) {
    case "hour":
      return { start: now - 3600, end };
    case "today":
      return { start: startOfDay(now), end };
    case "week":
      return { start: now - 7 * DAY, end };
    case "all":
      return { start: 0, end };
  }
}
