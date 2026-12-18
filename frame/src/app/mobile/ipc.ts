import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/*
 * The chrome's contract with the zephium-mobile crate. These types mirror its
 * serde (camelCase) structs by hand, because the mobile crate is not part of
 * the desktop binding export. Timestamps are Unix seconds, as the store keeps
 * them. Every command is named here once; nothing else in the chrome invokes.
 */

export type SearchEngine = "duckduckgo" | "google";

export type Tab = {
  id: string;
  url: string;
  title: string;
  loading: boolean;
  /** 0 to 1 while loading. */
  progress: number;
  canGoBack: boolean;
  canGoForward: boolean;
  private: boolean;
  faviconUrl?: string | null;
  /** Why the last load failed; native hides the page view while it is set. */
  error?: string | null;
};

/**
 * A pairing the person confirmed that the Mac has not approved yet, or one
 * that just ended unapproved. While it shows, the device is not paired.
 */
type PairingStatus = {
  /** Asking the Mac (no code yet), waiting for approval, or ended. */
  stage: "asking" | "waiting" | "ended";
  macName: string;
  /** The six digits the Mac shows too, spaced: "472 915". */
  code?: string | null;
  message: string;
  /** Why the last ask did not reach the Mac, while it goes on asking. */
  problem?: string | null;
};

type SyncStatus = {
  /** True only once the Mac approved this device. */
  paired: boolean;
  enabled: boolean;
  lastSyncAt?: number | null;
  lastError?: string | null;
  macName?: string | null;
  pairing?: PairingStatus | null;
};

export type Settings = {
  searchEngine: SearchEngine;
  contentBlocking: boolean;
};

export type State = {
  tabs: Tab[];
  activeId: string | null;
  sync: SyncStatus;
  settings: Settings;
};

export type HistoryEntry = {
  id: number;
  url: string;
  title: string;
  visitedAt: number;
};

export type Link = { url: string; title: string };

type MacSpace = {
  name: string;
  favorites: Link[];
  pinned: Link[];
  today: Link[];
};

export type MacSession = { spaces: MacSpace[] };

/** A paired applet as Settings shows it; times are epoch milliseconds. */
export type AppletInfo = {
  name: string;
  /** The applet server's name and port. */
  server: string;
  lastSyncAt?: number | null;
  lastError?: string | null;
  pendingEntries: number;
  pendingBlobs: number;
  syncing: boolean;
  /** A copy is on this device, so the applet opens offline. */
  ready: boolean;
};

/** CSS px insets of the page area inside the window. */
export type PageLayout = {
  top: number;
  right: number;
  bottom: number;
  left: number;
  /** A full-screen sheet covers the page: native hides its page views. */
  overlay: boolean;
};

/** The command payloads, by command name: the arguments Tauri receives. */
type Commands = {
  mobile_bootstrap: [Record<string, never>, State];
  tab_open: [{ url: string | null; private: boolean }, string];
  tab_close: [{ id: string }, void];
  tab_activate: [{ id: string }, void];
  tab_navigate: [{ id: string; input: string }, void];
  tab_back: [{ id: string }, void];
  tab_forward: [{ id: string }, void];
  tab_reload: [{ id: string }, void];
  tab_stop: [{ id: string }, void];
  tab_share: [{ id: string }, void];
  tab_find: [{ id: string }, void];
  chrome_set_layout: [PageLayout, void];
  history_search: [{ query: string; limit: number }, HistoryEntry[]];
  history_page: [{ before: number | null; limit: number }, HistoryEntry[]];
  history_forget: [{ urls: string[] }, void];
  history_clear: [{ start: number; end: number }, void];
  /** Starts pairing; the device is paired once the Mac approves it. */
  sync_pair: [{ link: string }, void];
  /** Forgets a pairing that waits for approval, or one that ended. */
  sync_pairing_cancel: [Record<string, never>, void];
  /** Opens the native camera scanner for the Mac's code. */
  sync_scan: [Record<string, never>, void];
  sync_unpair: [Record<string, never>, void];
  sync_now: [Record<string, never>, SyncStatus];
  sync_set_enabled: [{ enabled: boolean }, void];
  mac_session: [Record<string, never>, MacSession];
  settings_set: [{ settings: Settings }, void];
  /** Opens the built-in Apple Pencil test page in a new tab; returns its id. */
  pencil_test_open: [Record<string, never>, string];
  applets_list: [Record<string, never>, AppletInfo[]];
  /** Checks a pasted applet pairing link; native then asks the person to confirm. */
  applet_pair: [{ link: string }, void];
  applet_sync_now: [{ name: string }, AppletInfo];
  /** Opens the applet in a new tab; returns its id. */
  applet_open: [{ name: string }, string];
  /** Removes the applet and every note it kept on this device. */
  applet_remove: [{ name: string }, void];
};

export type Command = keyof Commands;
export type Args<C extends Command> = Commands[C][0];
export type Reply<C extends Command> = Commands[C][1];

/** The native event that carries the whole state after every change. */
const STATE_EVENT = "mobile://state";

/** The native event that carries a short message to show as a notice. */
const NOTICE_EVENT = "mobile://notice";

/** How the chrome reaches native; a test or the browser preview supplies its own. */
export type Transport = {
  invoke<C extends Command>(command: C, args: Args<C>): Promise<Reply<C>>;
  /** Resolves once the listener is installed; the result removes it. */
  onState(handler: (state: State) => void): Promise<() => void>;
  /** Native's own notices, such as a pairing confirmed in a native dialog. */
  onNotice(handler: (message: string) => void): Promise<() => void>;
};

export function tauriTransport(): Transport {
  return {
    invoke: (command, args) => invoke(command, args),
    onState: (handler) => listen<State>(STATE_EVENT, (event) => handler(event.payload)),
    onNotice: (handler) => listen<string>(NOTICE_EVENT, (event) => handler(event.payload)),
  };
}
