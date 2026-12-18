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

/** How a page shares the screen with the navigation. */
export type PageLayoutMode = "whole" | "standard";

export type Settings = {
  searchEngine: SearchEngine;
  contentBlocking: boolean;
  /** Whole screen: the bars go away and a floating button brings them back. */
  pageLayout: PageLayoutMode;
};

export type State = {
  tabs: Tab[];
  activeId: string | null;
  sync: SyncStatus;
  settings: Settings;
  /**
   * In the whole-screen layout, the person asked for the navigation (the
   * floating button, a shortcut). The chrome also shows it while no page
   * shows or a sheet is open.
   */
  navigation: boolean;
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

/** A rect in CSS px from the window's top left. */
export type Cover = { x: number; y: number; width: number; height: number };

/** CSS px insets of the page area inside the window, and what is over it. */
export type PageLayout = {
  top: number;
  right: number;
  bottom: number;
  left: number;
  /** A full-screen sheet covers the page: native hides its page views. */
  overlay: boolean;
  /** The whole-screen layout: the page view fills the window. */
  whole: boolean;
  /** The bars show; the insets are their room. */
  navigation: boolean;
  /** A sheet that leaves the page partly visible: native cuts it out and dims the page. */
  cover: Cover | null;
  /**
   * The chrome's viewport, in CSS px. Native ignores it, but a new size makes
   * the layout new: native then places the page in its window's new bounds
   * even when every inset stayed the same (whole screen, bars away, turned).
   */
  width: number;
  height: number;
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
  chrome_set_layout: [{ layout: PageLayout }, void];
  /** Shows or puts away the navigation in the whole-screen layout. */
  chrome_navigation: [{ shown: boolean }, void];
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
  /** Opens the built-in keyboard and trackpad test page in a new tab; returns its id. */
  keyboard_test_open: [Record<string, never>, string];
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

/**
 * What native asks of the chrome when a hardware keyboard shortcut runs:
 * native owns the keys (they work while a page has focus), the chrome
 * opens its own sheets and sidebar.
 */
export type ChromeCommand =
  | "address"
  | "newTab"
  | "newPrivateTab"
  | "toggleSidebar"
  | "tabs"
  | "history"
  | "settings"
  | "closeSheet";

/** The native event that carries a {@link ChromeCommand}. */
const COMMAND_EVENT = "mobile://command";

/** How the chrome reaches native; a test or the browser preview supplies its own. */
export type Transport = {
  invoke<C extends Command>(command: C, args: Args<C>): Promise<Reply<C>>;
  /** Resolves once the listener is installed; the result removes it. */
  onState(handler: (state: State) => void): Promise<() => void>;
  /** Native's own notices, such as a pairing confirmed in a native dialog. */
  onNotice(handler: (message: string) => void): Promise<() => void>;
  /** Native's requests, such as Command-L or Command-T pressed. */
  onCommand(handler: (command: ChromeCommand) => void): Promise<() => void>;
};

export function tauriTransport(): Transport {
  return {
    invoke: (command, args) => invoke(command, args),
    onState: (handler) => listen<State>(STATE_EVENT, (event) => handler(event.payload)),
    onNotice: (handler) => listen<string>(NOTICE_EVENT, (event) => handler(event.payload)),
    onCommand: (handler) => listen<ChromeCommand>(COMMAND_EVENT, (event) => handler(event.payload)),
  };
}
