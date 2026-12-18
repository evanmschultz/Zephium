import type {
  AppletInfo,
  Args,
  ChromeCommand,
  Command,
  HistoryEntry,
  MacSession,
  PageLayout,
  Reply,
  State,
  Tab,
  Transport,
} from "./ipc";
import { hostOf, looksLikeAddress } from "./model/format";

/*
 * An in-memory stand-in for the zephium-mobile crate, for the browser
 * preview (vite --mode mock) and the unit tests. Production builds never
 * include it: the entry reaches it only behind a build-time constant, and
 * vite.mobile.config.ts fails a production build that contains it.
 */

export type MockOptions = {
  paired?: boolean;
  empty?: boolean;
  /** Milliseconds a navigation stays loading; 0 settles at once. */
  loadMs?: number;
  /** Seconds since the epoch, for deterministic tests. */
  now?: () => number;
  onLayout?: (layout: PageLayout) => void;
};

export type MockTransport = Transport & {
  /** Every command received, in order, with its arguments. */
  calls: Array<{ command: Command; args: unknown }>;
  /** Makes the next call to a command fail. */
  failNext(command: Command): void;
  /** Sends the current state as native would after a change. */
  emit(): void;
  /** Sends a notice as native would, as after a pairing confirmed natively. */
  notify(message: string): void;
  /** The Mac approves the pairing that waits, as native reports it. */
  approve(): void;
  /** The pairing that waits ends unapproved, with native's words. */
  endPairing(message: string): void;
  /** Sends a request as native would, as for Command-L on a page. */
  command(command: ChromeCommand): void;
  snapshot(): State;
};

const SEED: Array<[string, string]> = [
  ["https://news.ycombinator.com/", "Hacker News"],
  ["https://en.wikipedia.org/wiki/Arc_(web_browser)", "Arc (web browser) - Wikipedia"],
  [
    "https://github.com/tauri-apps/tauri",
    "tauri-apps/tauri: Build smaller, faster, and more secure desktop and mobile applications",
  ],
  [
    "https://developer.apple.com/documentation/webkit/wkwebview",
    "WKWebView | Apple Developer Documentation",
  ],
  ["https://www.theverge.com/", "The Verge"],
  ["https://tailscale.com/kb/1017/install", "Install Tailscale · Tailscale Docs"],
  ["https://svelte.dev/docs/svelte/overview", "Overview • Svelte Docs"],
  ["https://doc.rust-lang.org/book/", "The Rust Programming Language"],
];

const APPLET: AppletInfo = {
  name: "lara",
  server: "mac.tail1234.ts.net",
  lastSyncAt: null,
  lastError: null,
  pendingEntries: 2,
  pendingBlobs: 0,
  syncing: false,
  ready: true,
};

const MAC: MacSession = {
  spaces: [
    {
      name: "Personal",
      favorites: [
        { url: "https://mail.proton.me/", title: "Proton Mail" },
        { url: "https://calendar.google.com/", title: "Calendar" },
      ],
      pinned: [{ url: "https://github.com/notifications", title: "Notifications · GitHub" }],
      today: [
        { url: "https://www.nytimes.com/", title: "The New York Times" },
        { url: "https://tailscale.com/kb/1081/magicdns", title: "MagicDNS · Tailscale Docs" },
      ],
    },
    {
      name: "Work",
      favorites: [{ url: "https://linear.app/", title: "Linear" }],
      pinned: [],
      today: [{ url: "https://docs.rs/tauri/latest/tauri/", title: "tauri - Rust" }],
    },
  ],
};

const copyOf = <T>(value: T): T =>
  value === undefined ? value : (JSON.parse(JSON.stringify(value)) as T);

export function createMockTransport(options: MockOptions = {}): MockTransport {
  const now = options.now ?? (() => Math.floor(Date.now() / 1000));
  const loadMs = options.loadMs ?? 0;
  const listeners = new Set<(state: State) => void>();
  const noticeListeners = new Set<(message: string) => void>();
  const commandListeners = new Set<(command: ChromeCommand) => void>();
  const calls: MockTransport["calls"] = [];
  const failing = new Set<Command>();
  const applets: AppletInfo[] = options.paired ? [{ ...APPLET }] : [];
  let nextTab = 1;
  let nextVisit = 1;
  const tab = (url: string, title: string, extra: Partial<Tab> = {}): Tab => ({
    id: `tab-${nextTab++}`,
    url,
    title,
    loading: false,
    progress: 1,
    canGoBack: false,
    canGoForward: false,
    private: false,
    ...extra,
  });
  const state: State = {
    tabs: options.empty
      ? []
      : SEED.slice(0, 4).map(([url, title], at) => tab(url, title, { canGoBack: at === 0 })),
    activeId: null,
    sync: options.paired
      ? { paired: true, enabled: true, lastSyncAt: now() - 240, macName: "MacBook Pro" }
      : { paired: false, enabled: false },
    settings: { searchEngine: "duckduckgo", contentBlocking: true, pageLayout: "whole" },
    navigation: false,
  };
  state.activeId = state.tabs[0]?.id ?? null;
  const history: HistoryEntry[] = options.empty
    ? []
    : Array.from({ length: 40 }, (_, at) => {
        const [url, title] = SEED[at % SEED.length]!;
        return { id: 0, url, title, visitedAt: now() - at * 3_100 - (at > 20 ? 86_400 : 0) };
      })
        .reverse()
        .map((entry) => ({ ...entry, id: nextVisit++ }))
        .reverse();

  const emit = () => {
    const sent = copyOf(state);
    for (const listener of listeners) listener(sent);
  };
  const find = (id: string) => {
    const found = state.tabs.find((item) => item.id === id);
    if (!found) throw new Error("no such tab");
    return found;
  };
  const resolve = (input: string) => {
    if (looksLikeAddress(input))
      return /^[a-z][a-z0-9+.-]*:\/\//iu.test(input) ? input : `https://${input}`;
    const words = encodeURIComponent(input);
    return state.settings.searchEngine === "google"
      ? `https://www.google.com/search?q=${words}`
      : `https://duckduckgo.com/?q=${words}`;
  };
  const settle = (target: Tab) => {
    const finish = () => {
      target.loading = false;
      target.progress = 1;
      if (!target.private)
        history.unshift({
          id: nextVisit++,
          url: target.url,
          title: target.title,
          visitedAt: now(),
        });
      emit();
    };
    if (loadMs > 0) setTimeout(finish, loadMs);
    else finish();
  };

  const handlers: { [C in Command]: (args: Args<C>) => Reply<C> } = {
    mobile_bootstrap: () => copyOf(state),
    tab_open: ({ url, private: isPrivate }) => {
      const address = url?.trim() ? resolve(url.trim()) : "";
      const opened = tab(address, address ? hostOf(address) : "", { private: isPrivate });
      state.tabs.push(opened);
      state.activeId = opened.id;
      if (address) {
        opened.loading = true;
        opened.progress = 0.3;
        settle(opened);
      }
      emit();
      return opened.id;
    },
    tab_close: ({ id }) => {
      const at = state.tabs.findIndex((item) => item.id === id);
      if (at < 0) throw new Error("no such tab");
      state.tabs.splice(at, 1);
      if (state.activeId === id)
        state.activeId = (state.tabs[at] ?? state.tabs[at - 1])?.id ?? null;
      emit();
    },
    tab_activate: ({ id }) => {
      state.activeId = find(id).id;
      emit();
    },
    tab_navigate: ({ id, input }) => {
      const target = find(id);
      target.url = resolve(input);
      target.title = hostOf(target.url);
      target.loading = true;
      target.progress = 0.3;
      target.canGoBack = true;
      target.canGoForward = false;
      emit();
      settle(target);
    },
    tab_back: ({ id }) => {
      const target = find(id);
      target.canGoBack = false;
      target.canGoForward = true;
      emit();
    },
    tab_forward: ({ id }) => {
      const target = find(id);
      target.canGoForward = false;
      target.canGoBack = true;
      emit();
    },
    tab_reload: ({ id }) => {
      const target = find(id);
      target.loading = true;
      target.progress = 0.2;
      emit();
      settle(target);
    },
    tab_stop: ({ id }) => {
      const target = find(id);
      target.loading = false;
      target.progress = 1;
      emit();
    },
    tab_share: ({ id }) => void find(id),
    tab_find: ({ id }) => void find(id),
    chrome_set_layout: ({ layout }) => options.onLayout?.(layout),
    chrome_navigation: ({ shown }) => {
      state.navigation = shown;
      emit();
    },
    history_search: ({ query, limit }) => {
      const needle = query.toLowerCase();
      return history
        .filter(
          (entry) =>
            entry.title.toLowerCase().includes(needle) || entry.url.toLowerCase().includes(needle),
        )
        .slice(0, limit);
    },
    history_page: ({ before, limit }) =>
      history.filter((entry) => before === null || entry.id < before).slice(0, limit),
    history_forget: ({ urls }) => {
      const gone = new Set(urls);
      for (let at = history.length - 1; at >= 0; at -= 1)
        if (gone.has(history[at]!.url)) history.splice(at, 1);
    },
    history_clear: ({ start, end }) => {
      for (let at = history.length - 1; at >= 0; at -= 1) {
        const visited = history[at]!.visitedAt;
        if (visited >= start && visited < end) history.splice(at, 1);
      }
    },
    sync_pair: ({ link }) => {
      if (!link.startsWith("zephium-sync://pair?")) throw new Error("bad link");
      state.sync = {
        ...state.sync,
        pairing: {
          stage: "waiting",
          macName: "MacBook Pro",
          code: "472 915",
          message: "Check that your Mac shows 472 915, then click Approve on the Mac.",
        },
      };
      emit();
    },
    sync_pairing_cancel: () => {
      state.sync = { ...state.sync, pairing: null };
      emit();
    },
    sync_scan: () => undefined,
    sync_unpair: () => {
      state.sync = { paired: false, enabled: false };
      emit();
    },
    sync_now: () => {
      if (!state.sync.paired || !state.sync.enabled) throw new Error("not syncing");
      state.sync = { ...state.sync, lastSyncAt: now(), lastError: null };
      emit();
      return copyOf(state.sync);
    },
    sync_set_enabled: ({ enabled }) => {
      if (!state.sync.paired) throw new Error("not paired");
      state.sync = { ...state.sync, enabled };
      emit();
    },
    mac_session: () => {
      if (!state.sync.paired) throw new Error("not paired");
      return copyOf(MAC);
    },
    settings_set: ({ settings }) => {
      if (settings.pageLayout !== state.settings.pageLayout) state.navigation = false;
      state.settings = { ...settings };
      emit();
    },
    applets_list: () => applets.map((applet) => ({ ...applet })),
    applet_pair: ({ link }) => {
      const name = new URLSearchParams(link.slice(link.indexOf("?") + 1)).get("name");
      if (!name) throw new Error("not an applet pairing link");
      if (!applets.some((applet) => applet.name === name))
        applets.push({ ...APPLET, name, ready: false });
    },
    applet_sync_now: ({ name }) => {
      const applet = applets.find((item) => item.name === name);
      if (!applet) throw new Error("not added");
      Object.assign(applet, { lastSyncAt: now() * 1000, pendingEntries: 0, pendingBlobs: 0 });
      return { ...applet };
    },
    applet_open: ({ name }) => {
      const opened = tab(`applet://${name}/`, name);
      state.tabs.push(opened);
      state.activeId = opened.id;
      emit();
      return opened.id;
    },
    applet_remove: ({ name }) => {
      const at = applets.findIndex((applet) => applet.name === name);
      if (at >= 0) applets.splice(at, 1);
    },
    pencil_test_open: () => {
      const opened = tab("https://pencil-test.zephium.invalid/", "Pencil test");
      state.tabs.push(opened);
      state.activeId = opened.id;
      emit();
      return opened.id;
    },
    keyboard_test_open: () => {
      const opened = tab("https://keyboard-test.zephium.invalid/", "Keyboard and trackpad test");
      state.tabs.push(opened);
      state.activeId = opened.id;
      emit();
      return opened.id;
    },
  };

  return {
    calls,
    emit,
    snapshot: () => copyOf(state),
    failNext: (command) => void failing.add(command),
    async invoke(command, args) {
      calls.push({ command, args: copyOf(args) });
      await Promise.resolve();
      if (failing.delete(command)) throw new Error(`${command} failed`);
      return copyOf(handlers[command](args));
    },
    async onState(handler) {
      listeners.add(handler);
      return () => void listeners.delete(handler);
    },
    notify(message) {
      for (const listener of noticeListeners) listener(message);
    },
    approve() {
      state.sync = { paired: true, enabled: true, lastSyncAt: null, macName: "MacBook Pro" };
      emit();
    },
    endPairing(message) {
      state.sync = {
        ...state.sync,
        pairing: { stage: "ended", macName: "MacBook Pro", message },
      };
      emit();
    },
    async onNotice(handler) {
      noticeListeners.add(handler);
      return () => void noticeListeners.delete(handler);
    },
    command(command) {
      for (const listener of commandListeners) listener(command);
    },
    async onCommand(handler) {
      commandListeners.add(handler);
      return () => void commandListeners.delete(handler);
    },
  };
}

/**
 * The browser preview's stand-in for native page views: a plain box placed
 * where the chrome reports the page area, hidden while a sheet covers it.
 * It shows what native would honour, so a wrong inset is visible at once.
 */
export function previewTransport(): Transport {
  const params = new URLSearchParams(location.search);
  const page = document.createElement("div");
  page.setAttribute("aria-hidden", "true");
  page.dataset.previewPage = "";
  Object.assign(page.style, {
    position: "fixed",
    zIndex: "50",
    display: "none",
    boxSizing: "border-box",
    padding: "24px 20px",
    overflow: "hidden",
    background: "var(--color-surface)",
    color: "var(--color-text)",
    font: "16px/1.5 -apple-system, system-ui, sans-serif",
  });
  document.body.append(page);
  // Native's floating button, which brings the bars back in the
  // whole-screen layout.
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = "≡";
  Object.assign(button.style, {
    position: "fixed",
    zIndex: "51",
    top: "12px",
    right: "12px",
    width: "36px",
    height: "36px",
    borderRadius: "18px",
    display: "none",
  });
  document.body.append(button);
  let active: Tab | null = null;
  let layout: PageLayout | null = null;
  const paint = () => {
    const shown = !!layout && !layout.overlay && !!active?.url;
    page.style.display = shown ? "block" : "none";
    button.style.display = shown && layout?.whole && !layout.cover ? "block" : "none";
    if (!layout || !active) return;
    button.setAttribute("aria-label", layout.navigation ? "Hide navigation" : "Show navigation");
    Object.assign(page.style, {
      top: `${layout.top}px`,
      right: `${layout.right}px`,
      bottom: `${layout.bottom}px`,
      left: `${layout.left}px`,
      opacity: layout.cover ? "0.5" : "1",
    });
    const lines = Array.from(
      { length: 14 },
      (_, at) =>
        `<div style="height:12px;margin:14px 0;border-radius:6px;background:var(--color-fill-strong);width:${92 - ((at * 37) % 45)}%"></div>`,
    ).join("");
    page.innerHTML = `<div style="font-weight:700;font-size:26px;line-height:1.2;margin-bottom:6px"></div><div style="opacity:.6;font-size:14px"></div>${lines}`;
    page.children[0]!.textContent = active.title;
    page.children[1]!.textContent = active.url;
  };
  const transport = createMockTransport({
    paired: params.has("paired"),
    empty: params.has("empty"),
    loadMs: 700,
    onLayout: (next) => {
      layout = next;
      paint();
    },
  });
  void transport.onState((state) => {
    active = state.tabs.find((item) => item.id === state.activeId) ?? null;
    paint();
  });
  button.addEventListener("click", () => {
    void transport.invoke("chrome_navigation", { shown: !layout?.navigation });
  });
  const snapshot = transport.snapshot();
  active = snapshot.tabs.find((item) => item.id === snapshot.activeId) ?? null;
  return transport;
}
