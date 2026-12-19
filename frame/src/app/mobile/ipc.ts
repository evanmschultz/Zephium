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
  /** What this device is ("iPhone", "iPad"), as the system says. */
  device?: string | null;
  /** Two tabs side by side on an iPad, while there are. */
  split?: SplitView | null;
};

/**
 * The split: which tab is on each side, and whether it shows. It shows while
 * one of its tabs is in front (the focused pane) and the window is wide
 * enough; otherwise the tab in front fills the page area alone, an applet
 * the whole screen.
 */
type SplitView = { left: string; right: string; shown: boolean };

export type HistoryEntry = {
  id: number;
  url: string;
  title: string;
  visitedAt: number;
};

/* Spaces, mirrored from the crate's library_contract.rs. */

/** A space's mark: one of the Mac's curated symbols by index, or an emoji. */
export type SpaceIcon = { symbol: number } | { emoji: string };
/** A theme of the space's own, kept as the Mac sent it. */
type SpaceTheme = { preset: string } | { custom: string };
/** A space's icon, hue (0 to 9, 0 none) and theme, in the Mac's own shape. */
export type SpaceLook = { icon?: SpaceIcon | null; color?: number; theme?: SpaceTheme | null };

/** Where a kept page sits in its space. */
export type Shelf = "essentials" | "pinned";

/** An Essential or kept tab. */
export type ItemView = {
  id: string;
  url: string;
  title: string;
  /** The Mac folder it is kept in; shown only. */
  folder?: string | null;
  /** Made here and not yet confirmed by the Mac. */
  pending: boolean;
};

export type SpaceView = {
  id: string;
  name: string;
  look: SpaceLook;
  essentials: ItemView[];
  pinned: ItemView[];
  /** This device's open tabs in the space. */
  tabCount: number;
};

/** A tab open on another device. */
export type RemoteTab = {
  url: string;
  title: string;
  /** The shared space it is in there, when that device says. */
  spaceId?: string | null;
  /** The tab in front on that device. */
  active: boolean;
};

/** Another linked device, the Mac first, with what is open on it. */
export type DeviceTabs = {
  id: string;
  name: string;
  /** "Mac", "iPhone" or "iPad". */
  kind: string;
  /** When the Mac last heard from it; the Mac's own list is as old as the last exchange. */
  lastSeen?: number | null;
  tabs: RemoteTab[];
};

/** A record of what a synced delete removed, restorable for some days. */
export type TrashView = {
  id: number;
  removedAt: number;
  /** The device the delete came from. */
  by: string;
  kind: "space" | "item";
  name: string;
  url?: string | null;
  spaceName: string;
  /** Pages the record puts back. */
  count: number;
};

type LibrarySyncView = {
  /** Edits made here that the Mac has not answered yet. */
  pendingEdits: number;
  /** False when the Mac is from before shared spaces. */
  macSupported?: boolean | null;
  lastExchangeAt?: number | null;
  saveError?: string | null;
  /** Why the last exchange did not go through, in plain words. */
  lastError?: string | null;
};

export type LibraryState = {
  spaces: SpaceView[];
  currentSpaceId: string | null;
  /** This device's tabs by id, with the space each shows in; a tab missing shows in the current space. */
  tabSpaces: Record<string, string>;
  /** Tabs opened from an Essential or kept tab: tab id to item id. */
  tabItems: Record<string, string>;
  devices: DeviceTabs[];
  /** The careful mode, a setting every device shares. */
  carefulDeletes: boolean;
  /** What synced deletes removed, newest first. */
  trash: TrashView[];
  sync: LibrarySyncView;
};

type DeleteTarget =
  | { kind: "space"; id: string; name: string }
  | {
      kind: "item";
      id: string;
      title: string;
      url: string;
      shelf: Shelf;
      spaceId: string;
      spaceName: string;
    };

/** What a delete would do, asked before it is made. */
export type DeleteWarning = {
  target: DeleteTarget;
  /** The delete would be refused: say why instead of asking. */
  refusal?: "lastSpace" | "notEmpty" | null;
  /** It removes the thing on every linked device: confirm first and say so. */
  spreads: boolean;
  carefulDeletes: boolean;
  /** The linked devices it reaches, by name, the Mac first. */
  devices: string[];
  /** Essentials and kept tabs a space holds. */
  items: number;
  /** This device's open tabs in a space; they close with it. */
  tabsHere: number;
  restoreDays: number;
};

export type LibraryCommand =
  | { kind: "state" }
  | { kind: "selectSpace"; id: string }
  | { kind: "createSpace"; name: string; look?: SpaceLook }
  | { kind: "renameSpace"; id: string; name: string }
  | { kind: "setSpaceLook"; id: string; look: SpaceLook }
  | { kind: "reorderSpace"; id: string; before?: string | null }
  | { kind: "checkDeleteSpace"; id: string }
  | { kind: "deleteSpace"; id: string }
  | {
      kind: "addItem";
      url: string;
      title: string;
      shelf: Shelf;
      spaceId?: string | null;
      before?: string | null;
      tabId?: string | null;
    }
  | { kind: "moveItem"; id: string; spaceId: string; shelf: Shelf; before?: string | null }
  | { kind: "unkeepItem"; id: string }
  | { kind: "checkRemoveItem"; id: string }
  | { kind: "removeItem"; id: string }
  | { kind: "openItem"; id: string }
  | { kind: "moveTab"; tabId: string; spaceId: string }
  | { kind: "openRemoteTab"; url: string; title: string }
  | { kind: "setCarefulDeletes"; careful: boolean }
  | { kind: "restoreTrash"; entry: number };

export type LibraryReply =
  | { kind: "done" }
  | { kind: "unchanged" }
  | { kind: "created"; id: string }
  | { kind: "warning"; warning: DeleteWarning }
  | { kind: "state"; state: LibraryState };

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

/** An applet's outside AI connection as Settings shows it: never its key. */
export type ConnectionInfo = {
  /** Short and lower-case; the applet's page asks for it by this name. */
  name: string;
  /** The https address and path prefix, such as https://api.openai.com/v1. */
  base: string;
  /** Tokens a day; 0: no cap. */
  tokenCap: number;
  /** Requests a day; 0: no cap. */
  requestCap: number;
  /** Today's use on this device. */
  usage?: ConnectionUsage;
};

/** One connection's use today on this device, against its caps. */
export type ConnectionUsage = {
  tokensToday: number;
  requestsToday: number;
  /** 0: no cap. */
  tokenCap: number;
  /** 0: no cap. */
  requestCap: number;
  /** Epoch ms of the next local midnight, when both counts go back to 0. */
  resetsAt: number;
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
  /** Opens a tab beside the tab in front, which keeps its pane (iPad); it takes the focus. */
  tab_open_beside: [{ id: string }, void];
  /** Ends the split; the focused pane stays, alone. */
  split_close: [Record<string, never>, void];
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
  settings_set: [{ settings: Settings }, void];
  /** Opens the built-in Apple Pencil test page in a new tab; returns its id. */
  pencil_test_open: [Record<string, never>, string];
  /** Opens the built-in keyboard and trackpad test page in a new tab; returns its id. */
  keyboard_test_open: [Record<string, never>, string];
  /** Spaces, Essentials and other devices' tabs: one command, many kinds. */
  library: [{ command: LibraryCommand }, LibraryReply];
  applets_list: [Record<string, never>, AppletInfo[]];
  /** Checks a pasted applet pairing link; native then asks the person to confirm. */
  applet_pair: [{ link: string }, void];
  applet_sync_now: [{ name: string }, AppletInfo];
  /** Brings the applet to the front over the whole screen: its tab, else a new one; returns its id. */
  applet_open: [{ name: string }, string];
  /** Opens the applet beside the tab in front, as a pane, not the whole screen (iPad); returns its tab's id. */
  applet_open_beside: [{ name: string }, string];
  /** Removes the applet and every note it kept on this device. */
  applet_remove: [{ name: string }, void];
  /** The applet's outside AI connections; never a key. */
  applet_connections_list: [{ name: string }, ConnectionInfo[]];
  /** Adds or changes a connection; a null key keeps the present one, and a
   *  cap left out (a day; 0: no cap) keeps the present one or the default. */
  applet_connection_save: [
    {
      applet: string;
      name: string;
      base: string;
      key: string | null;
      tokenCap?: number;
      requestCap?: number;
    },
    ConnectionInfo[],
  ];
  /** Removes a connection and its key. */
  applet_connection_remove: [{ applet: string; name: string }, ConnectionInfo[]];
};

export type Command = keyof Commands;
export type Args<C extends Command> = Commands[C][0];
export type Reply<C extends Command> = Commands[C][1];

/** The native event that carries the whole state after every change. */
const STATE_EVENT = "mobile://state";

/** The native event that carries the whole {@link LibraryState} after every change. */
const LIBRARY_EVENT = "mobile://library";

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

/** The native event that carries the whole applet list after a pairing or a removal. */
const APPLETS_EVENT = "mobile://applets";

/** How the chrome reaches native; a test or the browser preview supplies its own. */
export type Transport = {
  invoke<C extends Command>(command: C, args: Args<C>): Promise<Reply<C>>;
  /** Resolves once the listener is installed; the result removes it. */
  onState(handler: (state: State) => void): Promise<() => void>;
  /** The spaces and other devices, after every change. */
  onLibrary(handler: (library: LibraryState) => void): Promise<() => void>;
  /** Native's own notices, such as a pairing confirmed in a native dialog. */
  onNotice(handler: (message: string) => void): Promise<() => void>;
  /** Native's requests, such as Command-L or Command-T pressed. */
  onCommand(handler: (command: ChromeCommand) => void): Promise<() => void>;
  /** The paired applets, after a pairing or a removal. */
  onApplets(handler: (applets: AppletInfo[]) => void): Promise<() => void>;
};

export function tauriTransport(): Transport {
  return {
    invoke: (command, args) => invoke(command, args),
    onState: (handler) => listen<State>(STATE_EVENT, (event) => handler(event.payload)),
    onLibrary: (handler) => listen<LibraryState>(LIBRARY_EVENT, (event) => handler(event.payload)),
    onNotice: (handler) => listen<string>(NOTICE_EVENT, (event) => handler(event.payload)),
    onCommand: (handler) => listen<ChromeCommand>(COMMAND_EVENT, (event) => handler(event.payload)),
    onApplets: (handler) => listen<AppletInfo[]>(APPLETS_EVENT, (event) => handler(event.payload)),
  };
}
