import { expect, test } from "vitest";
import type { SyncDeviceTab } from "$shared/ipc/bindings";
import { hostOf, seenAgo, tabsInSpace } from "../device-model";

const tab = (url: string, space: string | null): SyncDeviceTab => ({
  url,
  title: url,
  space,
  active: false,
});

test("tabs show in their own space, and a gone or missing space means the first", () => {
  const tabs = [tab("a", "work"), tab("b", "play"), tab("c", "gone"), tab("d", null)];
  const spaces = ["work", "play"];
  expect(tabsInSpace(tabs, "work", spaces).map((t) => t.url)).toEqual(["a", "c", "d"]);
  expect(tabsInSpace(tabs, "play", spaces).map((t) => t.url)).toEqual(["b"]);
});

test("a device that names no shared space shows every tab everywhere", () => {
  const tabs = [tab("a", null), tab("b", "elsewhere")];
  expect(tabsInSpace(tabs, "play", ["work", "play"])).toHaveLength(2);
  expect(tabsInSpace([tab("a", "work")], null, ["work"])).toHaveLength(1);
});

test("hosts and times read short", () => {
  expect(hostOf("https://news.example/a?b")).toBe("news.example");
  expect(hostOf("not a url")).toBe("not a url");
  expect(seenAgo(100, 130)).toBe("just now");
  expect(seenAgo(0, 300)).toBe("5 min ago");
  expect(seenAgo(0, 7200)).toBe("2 h ago");
  expect(seenAgo(0, 86_400)).toBe("yesterday");
  expect(seenAgo(0, 3 * 86_400)).toBe("3 days ago");
});
