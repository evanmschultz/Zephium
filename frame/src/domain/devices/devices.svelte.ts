import { commands, type SyncDevicesView } from "$shared/ipc/bindings";

/** Rust delivers this into the main window when another device's open tabs
 *  or the shared spaces changed (desktop/src/sync_library.rs). */
export const DEVICES_CHANGED = "zephium:sync-devices-changed";

let view = $state.raw<SyncDevicesView>({ devices: [], careful: false, profile: null });
let epoch = 0;
let watchers = 0;

/** Reads the linked devices again; the last answer stands on a failure. */
async function refresh() {
  const at = ++epoch;
  try {
    const next = await commands.syncDevices();
    if (at === epoch) view = next;
  } catch {
    // Unchanged.
  }
}

const reread = () => void refresh();

/** Keeps the list current while something shows it: read now, again on each
 *  change Rust reports, and when the window comes back. */
export function watch(): () => void {
  if (watchers++ === 0) {
    window.addEventListener(DEVICES_CHANGED, reread);
    window.addEventListener("focus", reread);
  }
  void refresh();
  return () => {
    if (--watchers === 0) {
      window.removeEventListener(DEVICES_CHANGED, reread);
      window.removeEventListener("focus", reread);
    }
  };
}

/** The other linked devices, each with the tabs it has open. */
export const list = () => view.devices;

/** A device is linked. */
const linked = () => view.devices.length > 0;

/** A device is linked and shares `profile`, the one linked devices sync,
 *  so they list here and a delete in it spreads to them. */
export const shares = (profile: string | undefined) =>
  linked() && profile !== undefined && profile === view.profile;

/**
 * Keeps what deleting `space` will remove, restorable from any linked device
 * for 30 days. Call after the owner confirmed and before the delete. Never
 * throws: the delete goes ahead whether or not a record was kept.
 */
export async function noteSpaceDelete(space: string, profile: string | undefined) {
  if (!shares(profile)) return false;
  return commands.syncNoteSpaceDelete(space).catch(() => false);
}
