import type { AppletSummary } from "$shared/ipc/bindings";
import { ago } from "./sync";

/*
 * Settings › Applets, in words, and the quick shape checks the page makes
 * before native checks for real. English only for now, like Sync and the
 * phone app's chrome: these move to the message catalogs when applets are
 * translated. The words match the phone's Settings.
 */
export const appletsCopy = {
  section: "Applets",
  sectionDescription: "Web apps you add from their own server, such as Lära.",
  group: "Applets",
  groupNote:
    "Web apps you add from their own server. Each runs from a copy on this Mac and syncs its notes over Tailscale.",
  empty: "No applets yet.",
  add: "Add an applet",
  pasteHelp:
    "Make a pairing link on the applet's server and paste it here. Zephium asks you before it adds the applet.",
  linkLabel: "Applet pairing link",
  placeholder: "zephium-applet://pair?…",
  invalid: "That is not an applet pairing link.",
  addButton: "Add",
  paste: "Paste",
  pasteLink: "Paste the pairing link",
  syncNow: "Sync now",
  syncNowLabel: (name: string) => `Sync ${name} now`,
  remove: (name: string) => `Remove ${name}`,
  removeConfirm: (name: string, unsent: number) =>
    unsent === 0
      ? `Remove ${name}? Its synced notes stay on its server. Its settings and other values kept only on this Mac are deleted.`
      : `Remove ${name}? ${unsent} ${unsent === 1 ? "note or file" : "notes and files"} on this Mac ${unsent === 1 ? "is" : "are"} not synced yet and would be lost, with its settings and other values kept only on this Mac.`,
  removed: (name: string) => `Removed ${name}`,
  cancel: "Cancel",
  syncing: "Syncing…",
  lastSynced: (when: string) => `Last synced ${when}`,
  neverSynced: "Not synced yet",
  unsent: (n: number) => (n === 1 ? "1 change waits to sync" : `${n} changes wait to sync`),
  notReady: "Not on this Mac yet: fetched when opened or synced",
  failed: "That did not work. Try again.",
  connections: "AI connections",
  connectionsSummary: (applet: string, n: number) => `AI connections (${n}) of ${applet}`,
  connectionsOf: (applet: string, n: number) =>
    `AI connections of ${applet}: ${n === 0 ? "none" : n}`,
  connectionsHelp: (applet: string) =>
    `Lets ${applet} reach an OpenAI-compatible service when its own server is off. The key stays in this Mac's Keychain; ${applet} never sees it.`,
  connectionsEmpty: "No AI connections yet.",
  edit: "Edit",
  removeShort: "Remove",
  addConnection: "Add an AI connection",
  connectionName: "Name",
  connectionNameHelp:
    "Short and lower-case, such as openai. The applet asks for the connection by this name.",
  connectionBase: "Address",
  connectionBasePlaceholder: "https://api.openai.com/v1",
  connectionBaseHelp: "The service's https address, with its path such as /v1.",
  connectionKey: "API key",
  connectionKeyHelp: "Kept in the Keychain on this Mac only.",
  connectionKeyKeep: "Leave empty to keep the present key. A new address needs the key again.",
  connectionPasteKey: "Paste the API key",
  connectionAdd: "Add connection",
  connectionSave: "Save",
  connectionEdit: (name: string) => `Edit ${name}`,
  connectionRemove: (name: string) => `Remove ${name}`,
  connectionRemoveConfirm: (name: string, applet: string) =>
    `Remove ${name}? ${applet} can no longer use it, and its key is deleted from this Mac.`,
};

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

/** What is on this Mac only: notes and files not yet on the server. */
export function unsent(applet: AppletSummary): number {
  return applet.pending_entries + applet.pending_blobs;
}

/** One line on how the applet's sync stands. `now` is Unix milliseconds. */
export function syncLine(applet: AppletSummary, now: number): string {
  if (applet.syncing) return appletsCopy.syncing;
  if (applet.last_error)
    return applet.last_error.charAt(0).toUpperCase() + applet.last_error.slice(1);
  if (applet.last_sync_at)
    return appletsCopy.lastSynced(
      ago(Math.floor(applet.last_sync_at / 1000), Math.floor(now / 1000)),
    );
  return appletsCopy.neverSynced;
}
