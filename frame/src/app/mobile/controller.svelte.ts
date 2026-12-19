import { copy } from "./copy";
import type {
  AppletInfo,
  Args,
  ChromeCommand,
  Command,
  DeleteWarning,
  LibraryCommand,
  LibraryReply,
  LibraryState,
  PageLayoutMode,
  Reply,
  SearchEngine,
  Settings,
  Shelf,
  SpaceLook,
  State,
  Transport,
} from "./ipc";
import { isBlank } from "./model/format";
import { appletNameOf } from "./model/applets";
import {
  asksToConfirm,
  browsingTabs,
  openTabsInSpace,
  sameLook,
  tabsInSpace,
} from "./model/spaces";
import {
  LayoutReporter,
  shortcutOf,
  showsNavigation,
  type Insets,
  type SheetArea,
  type Viewport,
} from "./model/layout";
import { isPairingLink } from "./model/pairing";

/**
 * A full-screen sheet on the phone, a panel on the iPad. "space" edits or
 * makes a space, "move" moves a tab or a kept page to another space, and
 * "confirm" asks before a delete; each opens over the sheet it came from
 * and goes back to it.
 */
export type Sheet =
  "search" | "tabs" | "history" | "settings" | "menu" | "space" | "move" | "confirm";

/** What Move to space moves: one of this device's tabs, or a kept page. */
export type Moving = { kind: "tab"; id: string } | { kind: "item"; id: string; shelf: Shelf };

/** Where a submitted address goes: the current tab, or a tab opened for it. */
export type SearchTarget = { kind: "active" } | { kind: "new"; private: boolean };

const NOTICE_MS = 4000;

const initial = (): State => ({
  tabs: [],
  activeId: null,
  sync: { paired: false, enabled: false },
  settings: { searchEngine: "duckduckgo", contentBlocking: true, pageLayout: "whole" },
  navigation: false,
});

const emptyLibrary = (): LibraryState => ({
  spaces: [],
  currentSpaceId: null,
  tabSpaces: {},
  tabItems: {},
  devices: [],
  carefulDeletes: false,
  trash: [],
  sync: { pendingEdits: 0 },
});

/** Native's refusal in plain words, as it sent them, or the general one. */
function refusalOf(error: unknown): string {
  const text = typeof error === "string" ? error : error instanceof Error ? error.message : "";
  return text
    ? text.charAt(0).toUpperCase() + text.slice(1) + (/[.!?]$/u.test(text) ? "" : ".")
    : copy.failed;
}

/**
 * The mobile chrome's one store. It projects native's state, which arrives
 * whole after every change, and turns taps into commands. Nothing here
 * claims a command worked: the screen changes when native's state says so,
 * and a refused command leaves a notice.
 */
export class MobileController {
  state = $state<State>(initial());
  ready = $state(false);
  sheet = $state<Sheet | null>(null);
  target = $state<SearchTarget>({ kind: "active" });
  notice = $state<string | null>(null);
  syncing = $state(false);
  /** The shared spaces and the other devices, as native last sent them. */
  library = $state<LibraryState>(emptyLibrary());
  /** The delete the confirm sheet asks about. */
  warning = $state<DeleteWarning | null>(null);
  /** The space the space sheet edits; null while it makes a new one. */
  editing = $state<string | null>(null);
  moving = $state<Moving | null>(null);
  /** The phone's tab grid shows this device's tabs, or the other devices'. */
  gridView = $state<"here" | "devices">("here");
  /** Devices whose tabs are folded away, by id. */
  folded = $state<Record<string, boolean>>({});
  /** The iPad layout (the view measures it); a phone has no sidebar. */
  wide = $state(false);
  /** The iPad sidebar is open while the bars show. */
  sidebar = $state(true);
  /** The paired applets, which the switcher lists after the spaces. */
  applets = $state<AppletInfo[]>([]);

  activeTab = $derived(this.state.tabs.find((tab) => tab.id === this.state.activeId) ?? null);
  currentSpace = $derived(
    this.library.spaces.find((space) => space.id === this.library.currentSpaceId) ?? null,
  );
  /** Every tab of this device in the space shown, those opened from a kept page too. */
  spaceTabs = $derived(tabsInSpace(this.state.tabs, this.library, this.library.currentSpaceId));
  /** The space shown's open tabs, drawn as tabs: not those its kept pages show. */
  openTabs = $derived(openTabsInSpace(this.state.tabs, this.library, this.library.currentSpaceId));
  /** This device's tabs but the applets': what "all tabs" counts. */
  browsingTabs = $derived(browsingTabs(this.state.tabs));
  paired = $derived(this.state.sync.paired);
  /** Edits made here wait for the Mac. */
  waitingToSync = $derived(this.state.sync.paired && this.library.sync.pendingEdits > 0);
  overlay = $derived(this.sheet !== null);
  /** No page to show: no tab, or a new tab with nothing loaded. */
  blank = $derived(!this.activeTab || isBlank(this.activeTab.url));
  /** Why the current page did not load, shown in its place. */
  failure = $derived(this.blank ? null : (this.activeTab?.error ?? null));
  whole = $derived(this.state.settings.pageLayout === "whole");
  /**
   * The applet in front, which takes the whole screen: native places it over
   * the window whatever the page layout says, and its floating button is
   * the Back button. Null while a web page or the start page is in front,
   * or the applet did not load (its failure shows with the bars).
   */
  frontApplet = $derived(
    this.ready && this.activeTab && !this.failure && !this.state.split?.shown
      ? appletNameOf(this.activeTab.url)
      : null,
  );
  /** Two tabs side by side, shown or not; native keeps it. */
  split = $derived(this.state.split ?? null);
  /**
   * An iPad puts two tabs side by side; an iPhone never does. Native
   * decides as well, and refuses a split on an iPhone.
   */
  canSplit = $derived((this.state.device ?? "").startsWith("iPad"));
  /** Whether the bars show; see {@link showsNavigation}. Never over an applet. */
  navigationShown = $derived(
    this.frontApplet === null &&
      showsNavigation(this.state.settings.pageLayout, this.state.navigation, {
        blank: !this.ready || this.blank,
        failed: this.failure !== null,
        sheet: this.sheet !== null,
        notice: this.notice !== null,
      }),
  );

  readonly #transport: Transport;
  readonly #layout: LayoutReporter;
  #heard = false;
  #heardLibrary = false;
  /** The sheets a nested sheet goes back to, innermost last. */
  #under: Sheet[] = [];
  #unlisten: Array<() => void> = [];
  #noticeTimer: ReturnType<typeof setTimeout> | undefined;
  #disposed = false;

  constructor(transport: Transport) {
    this.#transport = transport;
    this.#layout = new LayoutReporter(
      (layout) => this.#transport.invoke("chrome_set_layout", { layout }),
      () => undefined,
    );
  }

  /** Listens before it reads, so a change made during startup is never lost. */
  async start(): Promise<void> {
    const unlisten = await Promise.all([
      this.#transport.onState((state) => {
        this.#heard = true;
        this.#project(state);
        this.ready = true;
      }),
      this.#transport.onLibrary((library) => {
        this.#heardLibrary = true;
        this.library = library;
      }),
      this.#transport.onNotice((message) => this.#say(message)),
      this.#transport.onCommand((command) => this.#command(command)),
      this.#transport.onApplets((applets) => (this.applets = applets)),
    ]);
    if (this.#disposed) {
      for (const stop of unlisten) stop();
      return;
    }
    this.#unlisten = unlisten;
    try {
      const state = await this.#transport.invoke("mobile_bootstrap", {});
      // An event is newer than the startup read; it wins.
      if (!this.#heard && !this.#disposed) this.#project(state);
    } catch {
      this.#say(copy.failed);
    }
    try {
      const reply = await this.#transport.invoke("library", { command: { kind: "state" } });
      if (reply.kind === "state" && !this.#heardLibrary && !this.#disposed)
        this.library = reply.state;
    } catch {
      // Spaces open with the app; the event brings them.
    }
    await this.refreshApplets();
    if (!this.#disposed) this.ready = true;
  }

  /** Reads the paired applets again; on a failure the list stays as it was. */
  async refreshApplets(): Promise<void> {
    try {
      const applets = await this.#transport.invoke("applets_list", {});
      if (!this.#disposed) this.applets = applets;
    } catch {
      // The applets event brings the list after the next pairing.
    }
  }

  /**
   * Brings applet `name` over the whole screen, as it was left: native
   * reuses its one tab and remembers what was in front, which its Back
   * button goes back to.
   */
  async openApplet(name: string): Promise<void> {
    this.#closeAll();
    if (this.frontApplet === name) return;
    await this.#attempt(() => this.#call("applet_open", { name }));
  }

  /** Whether "Open beside" can put tab `id` beside the tab in front. */
  canOpenBeside(id: string): boolean {
    return this.canSplit && !!this.activeTab && this.activeTab.id !== id;
  }

  /** Whether "Open beside" can put applet `name` beside the tab in front. */
  canOpenAppletBeside(name: string): boolean {
    return this.canSplit && !!this.activeTab && appletNameOf(this.activeTab.url) !== name;
  }

  /** Whether tab `id` is one of the two side by side. */
  inSplit(id: string): boolean {
    return this.split?.left === id || this.split?.right === id;
  }

  /**
   * Opens tab `id` beside the tab in front, as "Open beside" does: the two
   * share the page area, and `id` takes the focus. In a split already, it
   * takes the place of the pane that is not focused.
   */
  async openBeside(id: string): Promise<void> {
    this.#closeAll();
    await this.#refusable(() => this.#call("tab_open_beside", { id }));
  }

  /** Opens applet `name` beside the tab in front, as a pane, not the whole screen. */
  async openAppletBeside(name: string): Promise<void> {
    this.#closeAll();
    await this.#refusable(() => this.#call("applet_open_beside", { name }));
  }

  /** Ends the split: the focused pane fills the page area alone. */
  async closeSplit(): Promise<void> {
    await this.#refusable(() => this.#call("split_close", {}));
  }

  dispose(): void {
    this.#disposed = true;
    for (const stop of this.#unlisten) stop();
    this.#unlisten = [];
    clearTimeout(this.#noticeTimer);
  }

  /**
   * The page rect the chrome leaves free, the viewport it is in, and what an
   * open sheet does to it, measured by the view.
   */
  reportLayout(insets: Insets, viewport: Viewport, sheet: SheetArea): void {
    this.#layout.report({
      ...insets,
      ...sheet,
      width: viewport.width,
      height: viewport.height,
      whole: this.whole,
      navigation: this.navigationShown,
    });
  }

  /** Shows or puts away the navigation in the whole-screen layout. */
  async setNavigation(shown: boolean): Promise<void> {
    await this.#attempt(() => this.#call("chrome_navigation", { shown }));
  }

  /** Option-Command-T: the bars, or over an applet (which never shows them) the switcher. */
  async toggleNavigation(): Promise<void> {
    if (this.frontApplet !== null) this.open("tabs");
    else if (this.whole) await this.setNavigation(!this.navigationShown);
  }

  /** Shows the navigation with the address field open, as Command-L does. */
  showAddress(): void {
    if (this.activeTab) this.open("search");
    else this.startNewTab();
  }

  /**
   * Shows or hides the iPad sidebar, as Shift-Command-L does. In the
   * whole-screen layout the bars come with it. A phone shows its tabs.
   */
  async toggleSidebar(): Promise<void> {
    if (!this.wide) {
      this.open("tabs");
      return;
    }
    if (!this.navigationShown) {
      this.sidebar = true;
      await this.setNavigation(true);
      return;
    }
    this.sidebar = !this.sidebar;
  }

  /** Acts on a shortcut pressed while the chrome has focus; true when it was one. */
  shortcut(key: Parameters<typeof shortcutOf>[0]): boolean {
    const found = shortcutOf(key);
    if (found === "toggle") void this.toggleNavigation();
    if (found === "address") this.showAddress();
    return found !== null;
  }

  open(sheet: Sheet): void {
    if (sheet === "search") this.target = { kind: "active" };
    this.#under = [];
    this.sheet = sheet;
  }

  /** Opens a sheet over the one open now, which it goes back to. */
  #over(sheet: Sheet): void {
    if (this.sheet && this.sheet !== sheet) this.#under.push(this.sheet);
    this.sheet = sheet;
  }

  /** Opens the address sheet to start a new tab, which exists only once submitted. */
  startNewTab(isPrivate = false): void {
    this.target = { kind: "new", private: isPrivate };
    this.sheet = "search";
  }

  /** Closes the sheet on top: a nested one goes back to the one under it. */
  close(): void {
    if (this.sheet === "confirm") this.warning = null;
    if (this.sheet === "move") this.moving = null;
    this.sheet = this.#under.pop() ?? null;
  }

  /** Closes every sheet, as opening a page does. */
  #closeAll(): void {
    this.#under = [];
    this.warning = null;
    this.moving = null;
    this.sheet = null;
  }

  /** Shows a short message, as when a command a view sent was refused. */
  say(message: string): void {
    this.#say(message);
  }

  dismissNotice(): void {
    clearTimeout(this.#noticeTimer);
    this.notice = null;
  }

  /** Goes to what was typed: an address or search words, which native resolves. */
  async submit(input: string): Promise<void> {
    const text = input.trim();
    if (!text) return;
    const target = this.target;
    const active = this.activeTab;
    this.#closeAll();
    await this.#attempt(async () => {
      if (target.kind === "active" && active) {
        await this.#call("tab_navigate", { id: active.id, input: text });
        return;
      }
      // tab_open resolves an address or search words as tab_navigate does.
      await this.#call("tab_open", {
        url: text,
        private: target.kind === "new" && target.private,
      });
    });
  }

  /** Opens a known address, in the current tab or a new one. */
  async visit(url: string, inNewTab = false): Promise<void> {
    const active = this.activeTab;
    this.#closeAll();
    await this.#attempt(async () => {
      if (!inNewTab && active && !active.private) {
        await this.#call("tab_navigate", { id: active.id, input: url });
        return;
      }
      await this.#call("tab_open", { url, private: false });
    });
  }

  async activate(id: string): Promise<void> {
    this.#closeAll();
    if (id === this.state.activeId) return;
    await this.#attempt(() => this.#call("tab_activate", { id }));
  }

  async closeTab(id: string): Promise<void> {
    await this.#attempt(() => this.#call("tab_close", { id }));
  }

  async back(): Promise<void> {
    const tab = this.activeTab;
    if (tab?.canGoBack) await this.#attempt(() => this.#call("tab_back", { id: tab.id }));
  }

  async forward(): Promise<void> {
    const tab = this.activeTab;
    if (tab?.canGoForward) await this.#attempt(() => this.#call("tab_forward", { id: tab.id }));
  }

  async reloadOrStop(): Promise<void> {
    const tab = this.activeTab;
    if (!tab) return;
    await this.#attempt(() => this.#call(tab.loading ? "tab_stop" : "tab_reload", { id: tab.id }));
  }

  /** Opens the system share sheet for the current page. */
  async share(): Promise<void> {
    const tab = this.activeTab;
    this.#closeAll();
    if (tab) await this.#attempt(() => this.#call("tab_share", { id: tab.id }));
  }

  /** Shows the find bar over the current page. */
  async findInPage(): Promise<void> {
    const tab = this.activeTab;
    this.#closeAll();
    if (tab) await this.#attempt(() => this.#call("tab_find", { id: tab.id }));
  }

  /** Opens a copy of a tab's page in a new tab next to it, private if it is. */
  async duplicate(id: string): Promise<void> {
    const tab = this.state.tabs.find((item) => item.id === id);
    if (!tab || isBlank(tab.url)) return;
    this.#closeAll();
    await this.#attempt(() => this.#call("tab_open", { url: tab.url, private: tab.private }));
  }

  /** Opens the built-in keyboard and trackpad test page in a new tab. */
  async openKeyboardTest(): Promise<void> {
    this.#closeAll();
    await this.#attempt(() => this.#call("keyboard_test_open", {}));
  }

  /** Opens the built-in Apple Pencil test page in a new tab. */
  async openPencilTest(): Promise<void> {
    this.#closeAll();
    await this.#attempt(() => this.#call("pencil_test_open", {}));
  }

  async setSearchEngine(searchEngine: SearchEngine): Promise<void> {
    await this.#saveSettings({ ...this.state.settings, searchEngine });
  }

  async setContentBlocking(contentBlocking: boolean): Promise<void> {
    await this.#saveSettings({ ...this.state.settings, contentBlocking });
  }

  async setPageLayout(pageLayout: PageLayoutMode): Promise<void> {
    await this.#saveSettings({ ...this.state.settings, pageLayout });
  }

  /** False, with nothing sent, when the text is not a pairing link. */
  async pair(link: string): Promise<boolean> {
    if (!isPairingLink(link)) {
      this.#say(copy.pairInvalid);
      return false;
    }
    return this.#attempt(() => this.#call("sync_pair", { link: link.trim() }));
  }

  /** Opens the native camera scanner; a code it reads asks to pair as a scanned link does. */
  async scan(): Promise<void> {
    await this.#attempt(() => this.#call("sync_scan", {}));
  }

  /** Forgets a pairing that waits for the Mac's approval, or one that ended. */
  async cancelPairing(): Promise<void> {
    await this.#attempt(() => this.#call("sync_pairing_cancel", {}));
  }

  async unpair(): Promise<void> {
    await this.#attempt(() => this.#call("sync_unpair", {}));
  }

  async setSyncEnabled(enabled: boolean): Promise<void> {
    await this.#attempt(() => this.#call("sync_set_enabled", { enabled }));
  }

  async syncNow(): Promise<void> {
    if (this.syncing) return;
    this.syncing = true;
    try {
      const sync = await this.#call("sync_now", {});
      if (!this.#disposed) this.state = { ...this.state, sync };
    } catch {
      this.#say(copy.macUnreachable);
    } finally {
      this.syncing = false;
    }
  }

  /* Spaces. Native decides; the screen changes when its library event says so. */

  /** Runs a library command; a refusal shows native's words and gives null. */
  async #library(command: LibraryCommand): Promise<LibraryReply | null> {
    try {
      return await this.#call("library", { command });
    } catch (error) {
      this.#say(refusalOf(error));
      return null;
    }
  }

  async selectSpace(id: string): Promise<void> {
    if (id === this.library.currentSpaceId) return;
    await this.#library({ kind: "selectSpace", id });
  }

  /** Shows the next or the previous space, as a swipe does; false at either end. */
  async stepSpace(forward: boolean): Promise<boolean> {
    const spaces = this.library.spaces;
    const at = spaces.findIndex((space) => space.id === this.library.currentSpaceId);
    const next = spaces[at + (forward ? 1 : -1)];
    if (at < 0 || !next) return false;
    await this.selectSpace(next.id);
    return true;
  }

  /** Opens the space sheet to make a space, or to edit space `id`. */
  editSpace(id: string | null): void {
    this.editing = id;
    this.#over("space");
  }

  /** Makes the space the sheet edits, or saves its name and look. */
  async saveSpace(name: string, look: SpaceLook): Promise<boolean> {
    const id = this.editing;
    if (id === null) {
      const reply = await this.#library({ kind: "createSpace", name, look });
      if (reply?.kind !== "created") return false;
      this.close();
      // A new space is shown at once, as on the Mac.
      await this.selectSpace(reply.id);
      return true;
    }
    const space = this.library.spaces.find((each) => each.id === id);
    if (!space) {
      this.close();
      return false;
    }
    if (name.trim() !== space.name && !(await this.#library({ kind: "renameSpace", id, name })))
      return false;
    if (!sameLook(look, space.look) && !(await this.#library({ kind: "setSpaceLook", id, look })))
      return false;
    this.close();
    return true;
  }

  /** Moves a space one place earlier or later. */
  async moveSpace(id: string, later: boolean): Promise<void> {
    const spaces = this.library.spaces;
    const at = spaces.findIndex((space) => space.id === id);
    if (at < 0 || (later ? at >= spaces.length - 1 : at === 0)) return;
    const before = later ? (spaces[at + 2]?.id ?? null) : spaces[at - 1]!.id;
    await this.#library({ kind: "reorderSpace", id, before });
  }

  /** Deletes a space, asking first when the delete spreads or takes pages and tabs with it. */
  async deleteSpace(id: string): Promise<void> {
    const reply = await this.#library({ kind: "checkDeleteSpace", id });
    if (reply?.kind !== "warning") return;
    if (asksToConfirm(reply.warning)) {
      this.warning = reply.warning;
      this.#over("confirm");
      return;
    }
    await this.#library({ kind: "deleteSpace", id });
  }

  /** Removes an Essential or kept page, asking first when the removal spreads. */
  async removeItem(id: string): Promise<void> {
    const reply = await this.#library({ kind: "checkRemoveItem", id });
    if (reply?.kind !== "warning") return;
    if (asksToConfirm(reply.warning)) {
      this.warning = reply.warning;
      this.#over("confirm");
      return;
    }
    await this.#library({ kind: "removeItem", id });
  }

  /** Makes the delete the confirm sheet asked about. */
  async confirmDelete(): Promise<void> {
    const warning = this.warning;
    if (!warning || warning.refusal) {
      this.close();
      return;
    }
    const target = warning.target;
    this.close();
    // The editor of a space that is gone has nothing left to edit.
    if (target.kind === "space" && this.sheet === "space") this.close();
    await this.#library(
      target.kind === "space"
        ? { kind: "deleteSpace", id: target.id }
        : { kind: "removeItem", id: target.id },
    );
  }

  /** Keeps tab `id`'s page as an Essential of the space shown; the tab becomes its tab. */
  async keepTab(id: string, shelf: Shelf = "essentials"): Promise<void> {
    const tab = this.state.tabs.find((each) => each.id === id);
    if (!tab || isBlank(tab.url) || tab.private) return;
    const reply = await this.#library({
      kind: "addItem",
      url: tab.url,
      title: tab.title,
      shelf,
      spaceId: this.library.tabSpaces[id] ?? this.library.currentSpaceId,
      tabId: id,
    });
    if (reply?.kind === "created") this.#say(copy.keptIn(shelf, this.#spaceName(id)));
  }

  /** Opens an Essential or kept page: its tab when one is open. */
  async openItem(id: string): Promise<void> {
    this.#closeAll();
    await this.#library({ kind: "openItem", id });
  }

  /** Opens the sheet that moves a tab or a kept page to another space. */
  startMove(moving: Moving): void {
    this.moving = moving;
    this.#over("move");
  }

  async moveTo(spaceId: string): Promise<void> {
    const moving = this.moving;
    this.close();
    if (!moving) return;
    await this.#library(
      moving.kind === "tab"
        ? { kind: "moveTab", tabId: moving.id, spaceId }
        : { kind: "moveItem", id: moving.id, spaceId, shelf: moving.shelf },
    );
  }

  /** Opens another device's tab here, in the space shown. */
  async openRemote(url: string, title: string): Promise<void> {
    this.#closeAll();
    await this.#library({ kind: "openRemoteTab", url, title });
  }

  toggleDevice(id: string): void {
    this.folded = { ...this.folded, [id]: !this.folded[id] };
  }

  async setCarefulDeletes(careful: boolean): Promise<void> {
    await this.#library({ kind: "setCarefulDeletes", careful });
  }

  async restoreRemoved(entry: number): Promise<boolean> {
    return (await this.#library({ kind: "restoreTrash", entry })) !== null;
  }

  #spaceName(tabId: string): string {
    const id = this.library.tabSpaces[tabId] ?? this.library.currentSpaceId;
    return this.library.spaces.find((space) => space.id === id)?.name ?? "";
  }

  async #saveSettings(settings: Settings): Promise<void> {
    await this.#attempt(() => this.#call("settings_set", { settings }));
  }

  /** What native asks when a keyboard shortcut runs; see {@link ChromeCommand}. */
  #command(command: ChromeCommand): void {
    switch (command) {
      case "address":
        this.showAddress();
        break;
      case "newTab":
        this.startNewTab();
        break;
      case "newPrivateTab":
        this.startNewTab(true);
        break;
      case "toggleSidebar":
        void this.toggleSidebar();
        break;
      case "tabs":
      case "history":
      case "settings":
        this.open(command);
        break;
      case "closeSheet":
        this.close();
        break;
    }
  }

  /** Takes native's state. A pairing that starts brings Settings forward, where its code shows. */
  #project(state: State): void {
    const started = !this.state.sync.pairing && !!state.sync.pairing;
    this.state = state;
    if (started) this.sheet = "settings";
  }

  #call<C extends Command>(command: C, args: Args<C>): Promise<Reply<C>> {
    return this.#transport.invoke(command, args);
  }

  /** Runs `work`; a refusal shows native's own words. */
  async #refusable(work: () => Promise<unknown>): Promise<void> {
    try {
      await work();
    } catch (error) {
      this.#say(refusalOf(error));
    }
  }

  async #attempt(work: () => Promise<unknown>): Promise<boolean> {
    try {
      await work();
      return true;
    } catch {
      this.#say(copy.failed);
      return false;
    }
  }

  #say(message: string): void {
    if (this.#disposed) return;
    clearTimeout(this.#noticeTimer);
    this.notice = message;
    this.#noticeTimer = setTimeout(() => (this.notice = null), NOTICE_MS);
  }
}
