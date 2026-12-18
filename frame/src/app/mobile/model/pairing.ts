/** The scheme the Mac's zephium-sync pair command prints. */
const PREFIX = "zephium-sync://pair?";

/**
 * A quick shape check before the link goes to native, which validates it
 * for real. The link holds a secret, so it is never logged or echoed.
 */
export function isPairingLink(text: string): boolean {
  const link = text.trim();
  if (!link.toLowerCase().startsWith(PREFIX) || link.length > 4096) return false;
  const params = new URLSearchParams(link.slice(PREFIX.length));
  return !!params.get("secret") && !!(params.get("host") || params.get("ips"));
}
