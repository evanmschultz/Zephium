import { describe, expect, it } from "vitest";
import type { HistoryEntry, Tab } from "../ipc";
import {
  clearRange,
  groupByDay,
  hostOf,
  isBlank,
  looksLikeAddress,
  monogram,
  relativeTime,
  startOfDay,
  titleOf,
} from "../model/format";
import {
  coverOf,
  LayoutReporter,
  pageInsets,
  sameLayout,
  sheetArea,
  shortcutOf,
  showsNavigation,
} from "../model/layout";
import { arrowMove, nextInOrder, opensContextMenu } from "../model/keyboard";
import { isPairingLink } from "../model/pairing";
import { buildSuggestions, suggestionKey } from "../model/suggestions";

const tab = (id: string, url: string, title = "", extra: Partial<Tab> = {}): Tab => ({
  id,
  url,
  title,
  loading: false,
  progress: 1,
  canGoBack: false,
  canGoForward: false,
  private: false,
  ...extra,
});

const visit = (id: number, url: string, title = "", visitedAt = 1_700_000_000): HistoryEntry => ({
  id,
  url,
  title,
  visitedAt,
});

describe("format", () => {
  it("names a host the way a person reads it", () => {
    const cases: Array<[string, string]> = [
      ["https://www.example.com/path?q=1", "example.com"],
      ["http://sub.example.org:8080/", "sub.example.org"],
      ["about:blank", ""],
      ["", ""],
      ["mailto:someone@example.com", "mailto"],
      ["not a url", "not a url"],
    ];
    for (const [url, host] of cases) expect(hostOf(url), url).toBe(host);
  });

  it("treats only an empty or blank address as blank", () => {
    expect(isBlank("  ")).toBe(true);
    expect(isBlank("about:blank")).toBe(true);
    expect(isBlank("https://a.b")).toBe(false);
  });

  it("tells addresses from search words", () => {
    const cases: Array<[string, boolean]> = [
      ["example.com", true],
      ["example.com/path", true],
      ["https://example.com", true],
      ["localhost:3000", true],
      ["localhost", true],
      ["[::1]:8080/x", true],
      ["100.64.1.2", true],
      ["sub.example.co.uk:8443/a", true],
      ["what is rust", false],
      ["rust", false],
      ["javascript:alert(1)", false],
      ["", false],
      ["a.b c", false],
    ];
    for (const [input, address] of cases) expect(looksLikeAddress(input), input).toBe(address);
  });

  it("titles by title, then host, then the fallback", () => {
    expect(titleOf({ title: " Hello ", url: "https://x.y" }, "New")).toBe("Hello");
    expect(titleOf({ title: "", url: "https://www.x.y/z" }, "New")).toBe("x.y");
    expect(titleOf({ title: "", url: "" }, "New")).toBe("New");
  });

  it("marks a site by its host's first letter", () => {
    expect(monogram({ title: "Zeta", url: "https://www.github.com" })).toBe("G");
    expect(monogram({ title: "ärger", url: "" })).toBe("Ä");
    expect(monogram({ title: "", url: "" })).toBe("");
  });

  it("says how long ago a sync was", () => {
    const now = 1_700_000_000;
    const cases: Array<[number, string]> = [
      [now, "Just now"],
      [now + 30, "Just now"],
      [now - 120, "2 min ago"],
      [now - 7200, "2 h ago"],
      [now - 86_400 - 10, "Yesterday"],
      [now - 3 * 86_400, "3 days ago"],
    ];
    for (const [time, text] of cases) expect(relativeTime(time, now), String(time)).toBe(text);
  });

  it("groups history by local day, newest first, keeping order", () => {
    const noon = startOfDay(1_700_000_000) + 12 * 3600;
    const entries = [
      visit(4, "https://a", "", noon + 60),
      visit(3, "https://b", "", noon),
      visit(2, "https://c", "", noon - 86_400),
      visit(1, "https://d", "", noon - 3 * 86_400),
    ];
    const groups = groupByDay(entries);
    expect(groups.map((group) => group.entries.map((entry) => entry.id))).toEqual([
      [4, 3],
      [2],
      [1],
    ]);
    expect(groups[0]?.day).toBe(startOfDay(noon));
  });

  it("clears spans that end just after now", () => {
    const now = 1_700_000_000;
    expect(clearRange("hour", now)).toEqual({ start: now - 3600, end: now + 1 });
    expect(clearRange("today", now)).toEqual({ start: startOfDay(now), end: now + 1 });
    expect(clearRange("week", now)).toEqual({ start: now - 7 * 86_400, end: now + 1 });
    expect(clearRange("all", now)).toEqual({ start: 0, end: now + 1 });
  });
});

describe("suggestions", () => {
  const context = {
    engine: "duckduckgo" as const,
    tabs: [
      tab("t1", "https://rust-lang.org/", "Rust"),
      tab("t2", "https://docs.rs/", "Docs.rs"),
      tab("t3", "https://secret.example/", "Rust secrets", { private: true }),
    ],
    history: [
      visit(1, "https://www.rust-lang.org", "Rust lang"),
      visit(2, "https://rustup.rs/", "rustup"),
      visit(3, "https://rustup.rs", "rustup again"),
    ],
    editingId: "t2",
  };

  it("offers nothing for empty input", () => {
    expect(buildSuggestions("   ", context)).toEqual([]);
  });

  it("puts the search first for words, then tabs, then unique history", () => {
    const rows = buildSuggestions("rust", context);
    expect(rows.map(suggestionKey)).toEqual(["search", "tab:t1", "history:2"]);
  });

  it("offers going to an address before searching for it", () => {
    const rows = buildSuggestions("example.com", { ...context, history: [] });
    expect(rows.map((row) => row.kind)).toEqual(["go", "search"]);
  });

  it("never offers a private tab or the tab being edited", () => {
    const rows = buildSuggestions("docs", context);
    expect(rows.some((row) => row.kind === "tab")).toBe(false);
    expect(buildSuggestions("secret", context).some((row) => row.kind === "tab")).toBe(false);
  });

  it("caps history rows", () => {
    const history = Array.from({ length: 30 }, (_, at) => visit(at, `https://s${at}.example/`));
    const rows = buildSuggestions("s", { ...context, tabs: [], history });
    expect(rows.filter((row) => row.kind === "history")).toHaveLength(8);
  });
});

describe("layout", () => {
  it("measures the page as insets from the window's edges", () => {
    const viewport = { width: 393, height: 852 };
    const cases: Array<
      [string, { top: number; right: number; bottom: number; left: number }, object]
    > = [
      [
        "phone",
        { top: 59, right: 393, bottom: 768.4, left: 0 },
        { top: 59, right: 0, bottom: 84, left: 0 },
      ],
      [
        "overflow",
        { top: -4, right: 400, bottom: 900, left: -2 },
        { top: 0, right: 0, bottom: 0, left: 0 },
      ],
      [
        "sidebar",
        { top: 24, right: 393, bottom: 852, left: 300.4 },
        { top: 24, right: 0, bottom: 0, left: 300 },
      ],
    ];
    for (const [name, rect, insets] of cases)
      expect(pageInsets(rect, viewport), name).toEqual(insets);
  });

  it("compares layouts field by field", () => {
    const a = {
      top: 1,
      right: 2,
      bottom: 3,
      left: 4,
      overlay: false,
      whole: true,
      navigation: false,
      cover: null,
      width: 402,
      height: 874,
    };
    const cover = { x: 1, y: 2, width: 3, height: 4 };
    expect(sameLayout(null, a)).toBe(false);
    expect(sameLayout(a, { ...a })).toBe(true);
    expect(sameLayout(a, { ...a, overlay: true })).toBe(false);
    expect(sameLayout(a, { ...a, whole: false })).toBe(false);
    expect(sameLayout(a, { ...a, navigation: true })).toBe(false);
    expect(sameLayout(a, { ...a, cover })).toBe(false);
    expect(sameLayout({ ...a, cover }, { ...a, cover: { ...cover } })).toBe(true);
    expect(sameLayout({ ...a, cover }, { ...a, cover: { ...cover, height: 5 } })).toBe(false);
    // Whole screen with the bars away has no insets in either orientation:
    // only the size tells a turn, and native must place the page again.
    expect(sameLayout(a, { ...a, width: 874, height: 402 }), "turned").toBe(false);
    expect(sameLayout(a, { ...a, width: 500 }), "window narrowed").toBe(false);
    expect(sameLayout(a, { ...a, height: 500 }), "window shortened").toBe(false);
  });

  it("shows the bars when they are needed", () => {
    const calm = { blank: false, failed: false, sheet: false, notice: false };
    const cases: Array<[string, "whole" | "standard", boolean, Partial<typeof calm>, boolean]> = [
      ["standard always", "standard", false, {}, true],
      ["whole, put away", "whole", false, {}, false],
      ["whole, asked", "whole", true, {}, true],
      ["new tab", "whole", false, { blank: true }, true],
      ["failed load", "whole", false, { failed: true }, true],
      ["sheet open", "whole", false, { sheet: true }, true],
      ["notice", "whole", false, { notice: true }, true],
    ];
    for (const [name, mode, asked, forced, shown] of cases)
      expect(showsNavigation(mode, asked, { ...calm, ...forced }), name).toBe(shown);
  });

  it("tells what an open sheet does to the page", () => {
    const panel = { top: 400.4, right: 393, bottom: 852, left: 0 };
    expect(sheetArea(false, null)).toEqual({ overlay: false, cover: null });
    expect(sheetArea(true, null), "unmeasured").toEqual({ overlay: true, cover: null });
    expect(sheetArea(true, { full: true, panel }), "phone full").toEqual({
      overlay: true,
      cover: null,
    });
    expect(sheetArea(true, { full: false, panel: null })).toEqual({ overlay: true, cover: null });
    expect(sheetArea(true, { full: false, panel })).toEqual({
      overlay: false,
      cover: { x: 0, y: 400, width: 393, height: 452 },
    });
  });

  it("grows a cover to whole px", () => {
    expect(coverOf({ top: 10.6, right: 20.2, bottom: 30.1, left: 0.9 })).toEqual({
      x: 0,
      y: 10,
      width: 21,
      height: 21,
    });
    expect(coverOf({ top: 5, right: 1, bottom: 2, left: 4 })).toEqual({
      x: 4,
      y: 5,
      width: 0,
      height: 0,
    });
  });

  it("reads the two shortcuts and nothing else", () => {
    const key = (
      code: string,
      mods: Partial<Record<"meta" | "alt" | "ctrl" | "shift", boolean>>,
    ) => ({
      code,
      metaKey: !!mods.meta,
      altKey: !!mods.alt,
      ctrlKey: !!mods.ctrl,
      shiftKey: !!mods.shift,
    });
    const cases: Array<[string, ReturnType<typeof key>, "toggle" | "address" | null]> = [
      ["option-command-t", key("KeyT", { meta: true, alt: true }), "toggle"],
      ["command-t is a new tab elsewhere", key("KeyT", { meta: true }), null],
      ["command-l", key("KeyL", { meta: true }), "address"],
      ["option-command-l", key("KeyL", { meta: true, alt: true }), null],
      ["shift-command-l", key("KeyL", { meta: true, shift: true }), null],
      ["control-option-command-t", key("KeyT", { meta: true, alt: true, ctrl: true }), null],
      ["plain l", key("KeyL", {}), null],
    ];
    for (const [name, pressed, expected] of cases) expect(shortcutOf(pressed), name).toBe(expected);
  });

  it("sends a changed rect once, and ends on the newest", async () => {
    const sent: number[] = [];
    let release: () => void = () => undefined;
    const reporter = new LayoutReporter(
      (layout) => {
        sent.push(layout.top);
        return new Promise<void>((resolve) => (release = resolve));
      },
      () => undefined,
    );
    const at = (top: number) => ({
      top,
      right: 0,
      bottom: 0,
      left: 0,
      overlay: false,
      whole: false,
      navigation: true,
      cover: null,
      width: 402,
      height: 874,
    });
    reporter.report(at(1));
    reporter.report(at(2));
    reporter.report(at(3));
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
    release();
    await new Promise((resolve) => setTimeout(resolve, 0));
    reporter.report(at(3));
    expect(sent).toEqual([1, 3]);
  });

  it("sends a rect again after native refused it", async () => {
    const failures: unknown[] = [];
    let calls = 0;
    const reporter = new LayoutReporter(
      async () => {
        calls += 1;
        if (calls === 1) throw new Error("refused");
      },
      (error) => failures.push(error),
    );
    const layout = {
      top: 1,
      right: 0,
      bottom: 0,
      left: 0,
      overlay: false,
      whole: false,
      navigation: true,
      cover: null,
      width: 402,
      height: 874,
    };
    reporter.report(layout);
    await new Promise((resolve) => setTimeout(resolve, 0));
    reporter.report(layout);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(calls).toBe(2);
    expect(failures).toHaveLength(1);
  });
});

describe("pairing link", () => {
  it("accepts only the Mac's pair link shape", () => {
    const cases: Array<[string, boolean]> = [
      ["zephium-sync://pair?v=1&mac=m&host=mac.tail.ts.net&port=47821&secret=abc", true],
      ["  zephium-sync://pair?v=1&ips=100.64.0.2&secret=abc  ", true],
      ["zephium-sync://pair?v=1&host=mac.tail.ts.net", false],
      ["zephium-sync://pair?secret=abc", false],
      ["https://example.com/?secret=abc&host=x", false],
      ["", false],
      [`zephium-sync://pair?host=x&secret=${"a".repeat(5000)}`, false],
    ];
    for (const [link, ok] of cases) expect(isPairingLink(link), link.slice(0, 40)).toBe(ok);
  });
});

describe("keyboard movement", () => {
  it("Tab goes round the controls in order", () => {
    const order = ["a", "b", "c"];
    // (name, current, backward, expected)
    const cases: [string, string | null, boolean, string | null][] = [
      ["next", "a", false, "b"],
      ["wraps forward", "c", false, "a"],
      ["previous", "b", true, "a"],
      ["wraps back", "a", true, "c"],
      ["from outside, forward", null, false, "a"],
      ["from outside, back", null, true, "c"],
      ["from a stranger", "z", false, "a"],
    ];
    for (const [name, current, backward, expected] of cases) {
      expect(nextInOrder(order, current, backward), name).toBe(expected);
    }
    expect(nextInOrder([], "a", false)).toBeNull();
    expect(nextInOrder(["only"], "only", false)).toBe("only");
  });

  it("arrow keys, Home and End move in a list and a grid", () => {
    // (name, key, index, length, columns, expected)
    const cases: [string, string, number, number, number, number | null][] = [
      ["down a list", "ArrowDown", 0, 3, 1, 1],
      ["up a list", "ArrowUp", 2, 3, 1, 1],
      ["down past the end", "ArrowDown", 2, 3, 1, null],
      ["up past the start", "ArrowUp", 0, 3, 1, null],
      ["right in a list is not a move", "ArrowRight", 0, 3, 1, null],
      ["home", "Home", 2, 3, 1, 0],
      ["end", "End", 0, 3, 1, 2],
      ["home at home", "Home", 0, 3, 1, null],
      ["right in a grid", "ArrowRight", 0, 6, 2, 1],
      ["left in a grid", "ArrowLeft", 1, 6, 2, 0],
      ["down a grid row", "ArrowDown", 1, 6, 2, 3],
      ["up a grid row", "ArrowUp", 4, 6, 2, 2],
      ["down off a short last row", "ArrowDown", 3, 5, 3, null],
      ["another key", "a", 0, 3, 1, null],
      ["empty", "ArrowDown", 0, 0, 1, null],
    ];
    for (const [name, key, index, length, columns, expected] of cases) {
      expect(arrowMove(key, index, length, columns), name).toBe(expected);
    }
  });

  it("the menu key and Shift-F10 open a context menu", () => {
    expect(opensContextMenu({ key: "ContextMenu", shiftKey: false })).toBe(true);
    expect(opensContextMenu({ key: "F10", shiftKey: true })).toBe(true);
    expect(opensContextMenu({ key: "F10", shiftKey: false })).toBe(false);
    expect(opensContextMenu({ key: "Enter", shiftKey: true })).toBe(false);
  });
});
