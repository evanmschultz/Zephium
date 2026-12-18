import { describe, expect, it } from "vitest";
import { MobileController } from "../controller.svelte";
import { HistoryModel } from "../history.svelte";
import type { State } from "../ipc";
import { createMockTransport } from "../mock";

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

async function started(options: Parameters<typeof createMockTransport>[0] = {}) {
  const transport = createMockTransport(options);
  const app = new MobileController(transport);
  await app.start();
  return { app, transport };
}

const commands = (transport: ReturnType<typeof createMockTransport>) =>
  transport.calls.map((call) => call.command);

describe("MobileController", () => {
  it("listens before it reads, and projects the bootstrap state", async () => {
    const { app, transport } = await started();
    expect(app.ready).toBe(true);
    expect(app.state.tabs).toHaveLength(4);
    expect(app.activeTab?.id).toBe(app.state.activeId);
    expect(commands(transport)).toEqual(["mobile_bootstrap"]);
  });

  it("lets a state event outrank a slower startup read", async () => {
    const transport = createMockTransport();
    const newer: State = { ...transport.snapshot(), tabs: [], activeId: null };
    const original = transport.invoke.bind(transport);
    let deliver: (state: State) => void = () => undefined;
    transport.onState = async (handler) => {
      deliver = handler;
      return () => undefined;
    };
    transport.invoke = async (command, args) => {
      const reply = await original(command, args);
      if (command === "mobile_bootstrap") deliver(newer);
      return reply;
    };
    const app = new MobileController(transport);
    await app.start();
    expect(app.state.tabs).toEqual([]);
  });

  it("navigates the current tab with what was typed", async () => {
    const { app, transport } = await started();
    app.open("search");
    expect(app.overlay).toBe(true);
    await app.submit("  rust book ");
    expect(app.sheet).toBeNull();
    expect(transport.calls.at(-1)).toEqual({
      command: "tab_navigate",
      args: { id: app.state.activeId, input: "rust book" },
    });
    expect(app.activeTab?.url).toBe("https://duckduckgo.com/?q=rust%20book");
  });

  it("opens a new tab only once its address is submitted", async () => {
    const { app, transport } = await started();
    app.startNewTab(true);
    expect(app.sheet).toBe("search");
    app.close();
    expect(commands(transport)).toEqual(["mobile_bootstrap"]);
    app.startNewTab(true);
    await app.submit("example.com");
    expect(transport.calls.at(-1)).toEqual({
      command: "tab_open",
      args: { url: "example.com", private: true },
    });
    expect(app.activeTab?.private).toBe(true);
    expect(app.state.tabs).toHaveLength(5);
  });

  it("ignores an empty submission", async () => {
    const { app, transport } = await started();
    app.open("search");
    await app.submit("   ");
    expect(app.sheet).toBe("search");
    expect(commands(transport)).toEqual(["mobile_bootstrap"]);
  });

  it("opens a known page in a new tab from a private one", async () => {
    const { app, transport } = await started();
    app.startNewTab(true);
    await app.submit("private.example");
    await app.visit("https://example.com/");
    expect(transport.calls.at(-1)).toEqual({
      command: "tab_open",
      args: { url: "https://example.com/", private: false },
    });
  });

  it("shows a notice when native refuses, and changes nothing", async () => {
    const { app, transport } = await started();
    const before = app.state.tabs.length;
    const first = app.state.tabs[0]!.id;
    transport.failNext("tab_close");
    await app.closeTab(first);
    expect(app.notice).toBe("That did not work. Try again.");
    expect(app.state.tabs).toHaveLength(before);
    app.dismissNotice();
    expect(app.notice).toBeNull();
    app.dispose();
  });

  it("goes back only when the tab can", async () => {
    const { app, transport } = await started();
    await app.back();
    expect(commands(transport).at(-1)).toBe("tab_back");
    await app.back();
    expect(commands(transport).filter((command) => command === "tab_back")).toHaveLength(1);
    await app.forward();
    expect(commands(transport).at(-1)).toBe("tab_forward");
  });

  it("opens the Pencil test page in a new tab, closing settings", async () => {
    const { app, transport } = await started();
    const before = app.state.tabs.length;
    app.open("settings");
    await app.openPencilTest();
    expect(app.sheet).toBeNull();
    expect(transport.calls.at(-1)).toEqual({ command: "pencil_test_open", args: {} });
    expect(app.state.tabs).toHaveLength(before + 1);
    expect(app.activeTab?.title).toBe("Pencil test");
    transport.failNext("pencil_test_open");
    await app.openPencilTest();
    expect(app.notice).toBe("That did not work. Try again.");
    app.dispose();
  });

  it("shares and finds in the current page, closing the menu", async () => {
    const { app, transport } = await started();
    app.open("menu");
    await app.share();
    expect(app.sheet).toBeNull();
    expect(transport.calls.at(-1)).toEqual({
      command: "tab_share",
      args: { id: app.state.activeId },
    });
    app.open("menu");
    await app.findInPage();
    expect(app.sheet).toBeNull();
    expect(commands(transport).at(-1)).toBe("tab_find");
  });

  it("stops a loading page and reloads a loaded one", async () => {
    const { app, transport } = await started({ loadMs: 10_000 });
    await app.reloadOrStop();
    expect(commands(transport).at(-1)).toBe("tab_reload");
    expect(app.activeTab?.loading).toBe(true);
    await app.reloadOrStop();
    expect(commands(transport).at(-1)).toBe("tab_stop");
  });

  it("refuses a pasted text that is not a pairing link without sending it", async () => {
    const { app, transport } = await started();
    expect(await app.pair("https://example.com")).toBe(false);
    expect(commands(transport)).toEqual(["mobile_bootstrap"]);
    expect(app.notice).toBe("That is not a Zephium pairing link.");
    app.dispose();
  });

  it("is not paired until the Mac approves, and shows the code meanwhile", async () => {
    const { app, transport } = await started();
    expect(await app.pair("zephium-sync://pair?v=1&host=mac.ts.net&secret=s3")).toBe(true);
    expect(app.state.sync.paired).toBe(false);
    expect(app.state.sync.pairing?.stage).toBe("waiting");
    expect(app.state.sync.pairing?.code).toBe("472 915");
    expect(app.sheet).toBe("settings");
    expect(commands(transport)).not.toContain("sync_now");
    transport.approve();
    await settle();
    expect(app.state.sync.paired).toBe(true);
    expect(app.state.sync.pairing ?? null).toBeNull();
  });

  it("forgets a pairing the Mac did not approve, and a cancelled one", async () => {
    const { app, transport } = await started();
    await app.pair("zephium-sync://pair?v=1&host=mac.ts.net&secret=s3");
    transport.endPairing("Your Mac did not approve this device, so it is not paired.");
    await settle();
    expect(app.state.sync.paired).toBe(false);
    expect(app.state.sync.pairing?.stage).toBe("ended");
    await app.cancelPairing();
    expect(app.state.sync.pairing ?? null).toBeNull();
    await app.scan();
    expect(commands(transport)).toContain("sync_scan");
  });

  it("pairs, syncs, reads the Mac on demand and unpairs", async () => {
    const { app, transport } = await started({ now: () => 1_700_000_000 });
    expect(await app.pair("zephium-sync://pair?v=1&host=mac.ts.net&secret=s3")).toBe(true);
    transport.approve();
    await settle();
    expect(app.state.sync.paired).toBe(true);
    expect(commands(transport)).not.toContain("mac_session");
    await app.syncNow();
    expect(app.state.sync.lastSyncAt).toBe(1_700_000_000);
    await app.loadMacSession();
    expect(app.mac.status).toBe("ready");
    await app.unpair();
    expect(app.state.sync.paired).toBe(false);
    expect(app.mac.status).toBe("idle");
  });

  it("shows a notice native sends, and hears none once disposed", async () => {
    const { app, transport } = await started();
    transport.notify("Paired with mac.tail1234.ts.net. Syncing history now.");
    expect(app.notice).toBe("Paired with mac.tail1234.ts.net. Syncing history now.");
    app.dismissNotice();
    app.dispose();
    transport.notify("late");
    expect(app.notice).toBeNull();
  });

  it("says the Mac is unreachable when a sync fails", async () => {
    const { app } = await started();
    await app.syncNow();
    expect(app.syncing).toBe(false);
    expect(app.notice).toBe("Mac not reachable. Is Tailscale on?");
    app.dispose();
  });

  it("saves one setting without touching the other", async () => {
    const { app, transport } = await started();
    await app.setSearchEngine("google");
    expect(transport.calls.at(-1)).toEqual({
      command: "settings_set",
      args: { settings: { searchEngine: "google", contentBlocking: true } },
    });
    await app.setContentBlocking(false);
    expect(app.state.settings).toEqual({ searchEngine: "google", contentBlocking: false });
  });

  it("reports the page rect with the sheet's overlay, once per change", async () => {
    const layouts: unknown[] = [];
    const { app } = await started({ onLayout: (layout) => layouts.push(layout) });
    const insets = { top: 59, right: 0, bottom: 84, left: 0 };
    app.reportLayout(insets);
    await settle();
    app.reportLayout(insets);
    await settle();
    app.open("tabs");
    app.reportLayout(insets);
    await settle();
    expect(layouts).toEqual([
      { ...insets, overlay: false },
      { ...insets, overlay: true },
    ]);
  });

  it("stops projecting after it is disposed", async () => {
    const { app, transport } = await started();
    app.dispose();
    await transport.invoke("tab_close", { id: app.state.tabs[0]!.id });
    expect(app.state.tabs).toHaveLength(4);
  });
});

describe("HistoryModel", () => {
  it("pages newest first without repeating a visit", async () => {
    const transport = createMockTransport({ now: () => 1_700_000_000 });
    const model = new HistoryModel(transport);
    await model.reload("");
    expect(model.entries).toHaveLength(40);
    expect(model.done).toBe(true);
    const ids = model.entries.map((entry) => entry.id);
    expect([...ids].sort((a, b) => b - a)).toEqual(ids);
  });

  it("drops a slower search that a newer one replaced", async () => {
    const transport = createMockTransport();
    const original = transport.invoke.bind(transport);
    transport.invoke = async (command, args) => {
      if (command === "history_search" && (args as { query: string }).query === "slow")
        await new Promise((resolve) => setTimeout(resolve, 20));
      return original(command, args);
    };
    const model = new HistoryModel(transport);
    const slow = model.reload("slow");
    await model.reload("rust");
    await slow;
    expect(model.query).toBe("rust");
    expect(model.entries.every((entry) => /rust/iu.test(entry.title + entry.url))).toBe(true);
    expect(model.entries.length).toBeGreaterThan(0);
  });

  it("forgets a page and clears a span", async () => {
    const transport = createMockTransport({ now: () => 1_700_000_000 });
    const model = new HistoryModel(transport);
    await model.reload("");
    const url = model.entries[0]!.url;
    expect(await model.forget(url)).toBe(true);
    expect(model.entries.some((entry) => entry.url === url)).toBe(false);
    expect(await model.clear("all", 1_700_000_000)).toBe(true);
    expect(model.entries).toEqual([]);
    expect(transport.calls.find((call) => call.command === "history_clear")?.args).toEqual({
      start: 0,
      end: 1_700_000_001,
    });
  });

  it("keeps the list when native refuses to forget", async () => {
    const transport = createMockTransport();
    const model = new HistoryModel(transport);
    await model.reload("");
    const before = model.entries.length;
    transport.failNext("history_forget");
    expect(await model.forget(model.entries[0]!.url)).toBe(false);
    expect(model.entries).toHaveLength(before);
  });
});
