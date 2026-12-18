import { copy } from "./copy";
import type {
  Args,
  Command,
  MacSession,
  Reply,
  SearchEngine,
  Settings,
  State,
  Transport,
} from "./ipc";
import { LayoutReporter, type Insets } from "./model/layout";
import { isPairingLink } from "./model/pairing";

/** A full-screen sheet on the phone, a panel on the iPad. */
export type Sheet = "search" | "tabs" | "history" | "settings" | "menu" | "mac";

/** Where a submitted address goes: the current tab, or a tab opened for it. */
export type SearchTarget = { kind: "active" } | { kind: "new"; private: boolean };

type MacView =
  { status: "idle" | "loading" } | { status: "ready"; session: MacSession } | { status: "error" };

const NOTICE_MS = 4000;

const initial = (): State => ({
  tabs: [],
  activeId: null,
  sync: { paired: false, enabled: false },
  settings: { searchEngine: "duckduckgo", contentBlocking: true },
});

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
  mac = $state<MacView>({ status: "idle" });

  activeTab = $derived(this.state.tabs.find((tab) => tab.id === this.state.activeId) ?? null);
  overlay = $derived(this.sheet !== null);

  readonly #transport: Transport;
  readonly #layout: LayoutReporter;
  #heard = false;
  #unlisten: Array<() => void> = [];
  #noticeTimer: ReturnType<typeof setTimeout> | undefined;
  #disposed = false;

  constructor(transport: Transport) {
    this.#transport = transport;
    this.#layout = new LayoutReporter(
      (layout) => this.#transport.invoke("chrome_set_layout", layout),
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
      this.#transport.onNotice((message) => this.#say(message)),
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
    if (!this.#disposed) this.ready = true;
  }

  dispose(): void {
    this.#disposed = true;
    for (const stop of this.#unlisten) stop();
    this.#unlisten = [];
    clearTimeout(this.#noticeTimer);
  }

  /** The page rect the chrome leaves free, measured by the view. */
  reportLayout(insets: Insets): void {
    this.#layout.report({ ...insets, overlay: this.overlay });
  }

  open(sheet: Sheet): void {
    if (sheet === "search") this.target = { kind: "active" };
    this.sheet = sheet;
  }

  /** Opens the address sheet to start a new tab, which exists only once submitted. */
  startNewTab(isPrivate = false): void {
    this.target = { kind: "new", private: isPrivate };
    this.sheet = "search";
  }

  close(): void {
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
    this.close();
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
    this.close();
    await this.#attempt(async () => {
      if (!inNewTab && active && !active.private) {
        await this.#call("tab_navigate", { id: active.id, input: url });
        return;
      }
      await this.#call("tab_open", { url, private: false });
    });
  }

  async activate(id: string): Promise<void> {
    this.close();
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
    this.close();
    if (tab) await this.#attempt(() => this.#call("tab_share", { id: tab.id }));
  }

  /** Shows the find bar over the current page. */
  async findInPage(): Promise<void> {
    const tab = this.activeTab;
    this.close();
    if (tab) await this.#attempt(() => this.#call("tab_find", { id: tab.id }));
  }

  /** Opens the built-in Apple Pencil test page in a new tab. */
  async openPencilTest(): Promise<void> {
    this.close();
    await this.#attempt(() => this.#call("pencil_test_open", {}));
  }

  async setSearchEngine(searchEngine: SearchEngine): Promise<void> {
    await this.#saveSettings({ ...this.state.settings, searchEngine });
  }

  async setContentBlocking(contentBlocking: boolean): Promise<void> {
    await this.#saveSettings({ ...this.state.settings, contentBlocking });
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
    this.mac = { status: "idle" };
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

  /** The Mac's saved session, read only when a person asks for it. */
  async loadMacSession(): Promise<void> {
    if (this.mac.status === "loading") return;
    this.mac = { status: "loading" };
    try {
      const session = await this.#call("mac_session", {});
      this.mac = { status: "ready", session };
    } catch {
      this.mac = { status: "error" };
    }
  }

  async #saveSettings(settings: Settings): Promise<void> {
    await this.#attempt(() => this.#call("settings_set", { settings }));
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
