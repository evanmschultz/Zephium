import type { SyncLinkRefusal, SyncRemoved, SyncTailscale } from "$shared/ipc/bindings";

/*
 * Settings › Sync, in words. English only for now, like the phone app's
 * chrome: these move to the message catalogs when sync is translated.
 */
export const syncCopy = {
  section: "Sync",
  sectionDescription: "Sync history with Zephium on your iPhone and iPad.",
  macGroup: "This Mac",
  macNote: "Sync runs over Tailscale, between your own devices. Nothing goes through a cloud.",
  tailscale: "Tailscale",
  checking: "Checking Tailscale…",
  tailscaleState: {
    connected: (name: string) => `Connected as ${name}`,
    signed_out: "Tailscale is not signed in. Open Tailscale and sign in, then check again.",
    off: "Tailscale is not connected. Open Tailscale and turn it on, then check again.",
    missing:
      "Tailscale is not installed. Get it from the Mac App Store or tailscale.com, sign in, then check again.",
  } satisfies Record<SyncTailscale, unknown>,
  checkAgain: "Check again",
  syncTitle: "Sync history",
  syncHelp: "Linked devices send and receive history while Zephium runs.",
  carefulTitle: "Keep what other devices remove",
  carefulHelp:
    "Off: removing an Essential, a kept tab or a space on any device removes it on all of them, and any device can bring it back for 30 days from Recently removed. On: what another device removes stays here as an open tab, and a space goes only when it is empty. Every device uses this setting.",
  removedGroup: "Recently removed by sync",
  removedNote:
    "Essentials, kept tabs and spaces a delete removed on all your devices, made on this Mac or a linked device. Each stays here for 30 days. Restore puts it back on every device.",
  removedEmpty: "Nothing was removed in the last 30 days.",
  removedRow: (entry: SyncRemoved, when: string) =>
    entry.kind === "space"
      ? `Space with ${entry.pages === 1 ? "1 page" : `${entry.pages} pages`}, removed on ${entry.by} ${when}`
      : entry.space_name
        ? `From ${entry.space_name}, removed on ${entry.by} ${when}`
        : `Removed on ${entry.by} ${when}`,
  restore: "Restore",
  restoreLabel: (name: string) => `Restore ${name}`,
  restored: (name: string) => `Restored ${name}`,
  restoreFailed: "It was not restored. It may be back already, or its 30 days are over.",
  devicesGroup: "Linked devices",
  devicesNote: "A linked device syncs until you remove it.",
  noDevices: "No device is linked yet.",
  lastSynced: (when: string) => `Last synced ${when}`,
  // Approved, but the device has not reached the Mac since: it may have
  // given up. It reads as linked only once the Mac heard from it.
  notHeardFrom: "Approved, waiting for the device",
  requestsGroup: "Waiting for your approval",
  requestsNote: "Approve a device only when its screen shows the same code.",
  requestRow: (code: string) => `Asks to link. Check that it shows ${code}.`,
  approve: "Approve",
  reject: "Reject",
  approveLabel: (name: string) => `Approve ${name}`,
  rejectLabel: (name: string) => `Reject ${name}`,
  approved: (name: string) => `Approved ${name}`,
  rejected: (name: string) => `Rejected ${name}. It cannot sync.`,
  requestGone: "This request is no longer waiting. Make a new code to link the device.",
  contested:
    "Two devices used this code, so someone else may have seen it. Reject it and make a new code.",
  model: (model: string) => `It says it is an ${model}.`,
  remove: "Remove",
  removeLabel: (name: string) => `Remove ${name}`,
  removeTitle: (name: string) => `Remove ${name}?`,
  removeBody:
    "It stops syncing with this Mac. History already synced stays on both. To sync it again, link it again.",
  removed: (name: string) => `Removed ${name}`,
  removeFailed: "The device was not removed. Try again.",
  linkTitle: "Link a device",
  linkDescription: "Link an iPhone or iPad with its Camera, then approve it here.",
  linkNeedsTailscale: "Connect Tailscale on this Mac to link a device.",
  linkNeedsSync: "Turn on sync to link a device.",
  linkFull: "16 devices are linked. Remove one to link another.",
  nameDescription: "Name the device. The name shows in your list of linked devices.",
  nameLabel: "Device name",
  nameTaken: "A linked device already has this name.",
  nameInvalid: "Use 1 to 64 characters.",
  showCode: "Show code",
  cancel: "Cancel",
  done: "Done",
  scan: "Open the Camera on your iPhone or iPad and point it at this code",
  scanThen: "Then tap the Zephium banner and tap Pair. You approve the device here next.",
  qrLabel: (name: string) => `QR code to link ${name}`,
  waiting: "Waiting for the device to scan…",
  asks: (name: string) => `${name} asks to link.`,
  checkCode: "Check that it shows this code:",
  codeLabel: (code: string) => `Code ${[...code.replace(/\s/gu, "")].join(" ")}`,
  asksStatus: (name: string) => `${name} asks to link – approve or reject.`,
  approvedStatus: (name: string) => `Approved: ${name}. Waiting for the device…`,
  rejectedStatus: (name: string) => `Rejected ${name}.`,
  expiresIn: (time: string) => `The code works for ${time}.`,
  expired: "This code expired. Make a new one to link the device.",
  newCode: "Make a new code",
  showLink: "Show link instead",
  linkField: "Pairing link",
  linkHelp:
    "For a device that cannot scan: open this link on it. The link works once, for this device only. Share it with nothing else.",
  copyLink: "Copy link",
  copied: "Link copied",
  copyFailed: "Copy did not work. Select the link and copy it.",
  refusal: {
    name: "Use 1 to 64 characters.",
    taken: "A linked device already has this name.",
    full: "16 devices are linked. Remove one to link another.",
    offline: "This Mac is not on Tailscale. Open Tailscale and sign in, then try again.",
    sync_off: "Turn on sync to link a device.",
    unavailable: "Sync is not available in this build of Zephium.",
    failed: "The code was not made. Try again.",
  } satisfies Record<SyncLinkRefusal, string>,
} as const;

const MAX_NAME_CHARS = 64;

/** A C0 or C1 control character, which a device name may not hold. */
function isControl(char: string) {
  const code = char.codePointAt(0) ?? 0;
  return code < 0x20 || (code >= 0x7f && code <= 0x9f);
}

/** Why a device name cannot be used, or null when it can. Rust has the last
 *  word; this only saves a round trip while typing. */
export function nameProblem(name: string, taken: readonly string[]): string | null {
  const chars = [...name.trim()];
  if (!chars.length || chars.length > MAX_NAME_CHARS || chars.some(isControl))
    return syncCopy.nameInvalid;
  const lower = name.trim().toLowerCase();
  if (taken.some((other) => other.trim().toLowerCase() === lower)) return syncCopy.nameTaken;
  return null;
}

/** Seconds as m:ss, never below zero. */
export function countdown(seconds: number): string {
  const left = Math.max(0, Math.ceil(seconds));
  return `${Math.floor(left / 60)}:${String(left % 60).padStart(2, "0")}`;
}

/** How long ago `then` was, in Unix seconds, as short words. */
export function ago(then: number, now: number): string {
  const seconds = Math.max(0, now - then);
  if (seconds < 60) return "just now";
  if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
  if (seconds < 86_400) return `${Math.floor(seconds / 3600)} h ago`;
  const days = Math.floor(seconds / 86_400);
  return days === 1 ? "yesterday" : `${days} days ago`;
}
