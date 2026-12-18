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

/** What is on this device only: notes and files not yet on the server. */
export function unsent(applet: AppletInfo): number {
  return applet.pendingEntries + applet.pendingBlobs;
}
