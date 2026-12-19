import type { AppletInfo } from "../ipc";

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

/** What is on this device only: notes and files not yet on the server. */
export function unsent(applet: AppletInfo): number {
  return applet.pendingEntries + applet.pendingBlobs;
}
