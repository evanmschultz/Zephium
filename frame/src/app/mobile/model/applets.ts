import type { AppletInfo, ConnectionUsage } from "../ipc";

/** The scheme an applet's server prints its pairing link in. */
const PREFIX = "zephium-applet://pair?";

/**
 * A quick shape check before the link goes to native, which checks it for
 * real and asks the person to confirm. The link holds a secret, so it is
 * never logged or echoed.
 */
export function isAppletLink(text: string): boolean {
  const link = text.trim();
  if (!link.toLowerCase().startsWith(PREFIX) || link.length > 2048) return false;
  const params = new URLSearchParams(link.slice(PREFIX.length));
  return !!params.get("name") && !!params.get("base") && !!params.get("secret");
}

/** A connection name as native takes it: a lower-case letter, then up to
 *  31 lower-case letters, digits or hyphens. */
export function isConnectionName(text: string): boolean {
  return /^[a-z][a-z0-9-]{0,31}$/u.test(text);
}

/**
 * A quick shape check of a connection's address before native checks it for
 * real: https, a domain name (no IP address), no login, query or fragment,
 * and a path of plain characters with no "..", "//" or escapes.
 */
export function isConnectionBase(text: string): boolean {
  const base = text.trim();
  if (base.length === 0 || base.length > 512 || !base.toLowerCase().startsWith("https://"))
    return false;
  if (base.includes("..") || base.includes("%") || base.slice(8).includes("//")) return false;
  let url: URL;
  try {
    url = new URL(base);
  } catch {
    return false;
  }
  const ip = /^[\d.]+$/u.test(url.hostname) || url.hostname.startsWith("[");
  return (
    url.protocol === "https:" &&
    url.hostname !== "" &&
    !ip &&
    url.username === "" &&
    url.password === "" &&
    !base.includes("?") &&
    !base.includes("#") &&
    /^[A-Za-z0-9\-._~/]*$/u.test(url.pathname)
  );
}

/** The caps a new connection gets, a day; native's defaults. */
export const DEFAULT_TOKEN_CAP = 2_000_000;
export const DEFAULT_REQUEST_CAP = 2_000;
/** The highest caps native takes. */
export const MAX_TOKEN_CAP = 1_000_000_000_000;
export const MAX_REQUEST_CAP = 10_000_000;

/**
 * A daily cap as the person typed it: a whole number, digits with optional
 * thousands separators ("," " " or "_"), at most `max`. 0 means no cap.
 * Null when it does not read.
 */
export function parseCap(text: string, max: number): number | null {
  const plain = text.trim().replace(/[, _]/gu, "");
  if (!/^\d{1,13}$/u.test(plain)) return null;
  const value = Number(plain);
  return value <= max ? value : null;
}

/** A count as people read it: 2,000,000. */
export function formatCount(n: number): string {
  return n.toLocaleString("en-US");
}

/** Whether today's use reached either cap, so the next request is refused. */
export function capReached(usage: ConnectionUsage): boolean {
  return (
    (usage.tokenCap > 0 && usage.tokensToday >= usage.tokenCap) ||
    (usage.requestCap > 0 && usage.requestsToday >= usage.requestCap)
  );
}

/**
 * The applet a tab's address names (`applet://<name>/…`), or null: the same
 * rule as native's `applet_name_of`. An applet's tab is in no space; it
 * fills the screen while in front.
 */
export function appletNameOf(url: string): string | null {
  const match = /^applet:\/\/([a-z][a-z0-9-]{0,31})(?=[/?#]|$)/iu.exec(url);
  const name = match?.[1];
  return name && /^[a-z][a-z0-9-]*$/u.test(name) ? name : null;
}

export function isAppletUrl(url: string): boolean {
  return appletNameOf(url) !== null;
}

/** What is on this device only: notes and files not yet on the server. */
export function unsent(applet: AppletInfo): number {
  return applet.pendingEntries + applet.pendingBlobs;
}
