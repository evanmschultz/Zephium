import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { cleanup, render } from "vitest-browser-svelte";
import { page, userEvent } from "vitest/browser";
import type { AppletDone, AppletRect, AppletSummary } from "$shared/ipc/bindings";
import { uiCommands } from "$domain/ui-commands";
import { emitNativeEvent } from "$shared/testing/native-events";
import AppletBand from "../components/AppletBand.svelte";
import AppletsRow from "../components/AppletsRow.svelte";
import * as stage from "../lib/stage.svelte";

const native = vi.hoisted(() => ({
  list: vi.fn(async (): Promise<AppletSummary[]> => []),
  open: vi.fn(
    async (_name: string, _rect: AppletRect, _fromPage: boolean): Promise<AppletDone> => ({
      kind: "done",
    }),
  ),
  leave: vi.fn(async () => true),
  setRect: vi.fn(async (_rect: AppletRect) => true),
}));

vi.mock("$shared/ipc/bindings", async () => {
  const { mockBindings } = await import("$shared/testing/bindings");
  return mockBindings({
    appletsList: native.list,
    appletOpen: native.open,
    appletLeave: native.leave,
    appletSetRect: native.setRect,
  });
});

const applet = (name: string, overrides: Partial<AppletSummary> = {}): AppletSummary => ({
  name,
  server: `${name}.tail.ts.net`,
  last_sync_at: null,
  last_error: null,
  pending_entries: 0,
  pending_blobs: 0,
  syncing: false,
  ready: true,
  ...overrides,
});

beforeEach(async () => {
  stage.reset();
  vi.clearAllMocks();
  native.list.mockResolvedValue([applet("lara"), applet("notes")]);
  native.open.mockResolvedValue({ kind: "done" });
  await uiCommands.init();
});

afterEach(async () => {
  await cleanup();
  uiCommands.dispose();
  stage.reset();
});

async function mount() {
  render(AppletsRow);
  render(AppletBand);
  const lara = page.getByRole("button", { name: "Open lara" });
  await expect.element(lara).toBeVisible();
  return lara;
}

test("each applet is a named button under the spaces, reached by keyboard", async () => {
  const lara = await mount();
  await expect.element(page.getByRole("navigation", { name: "Applets" })).toBeVisible();
  await expect.element(page.getByRole("button", { name: "Open notes" })).toBeVisible();
  (lara.element() as HTMLElement).focus();
  await userEvent.tab();
  expect(document.activeElement?.getAttribute("aria-label")).toBe("Open notes");
});

test("opening takes the window under a band with the name and the way back", async () => {
  const lara = await mount();
  await lara.click();
  await expect.element(page.getByRole("heading", { name: "lara" })).toBeVisible();
  const back = page.getByRole("button", { name: "Back to browser" });
  await expect.element(back).toBeVisible();
  expect(native.open).toHaveBeenCalledTimes(1);
  const [name, rect, fromPage] = native.open.mock.calls[0]!;
  expect(name).toBe("lara");
  expect(fromPage).toBe(false);
  expect(rect).toEqual({ x: 0, y: 44, width: window.innerWidth, height: window.innerHeight - 44 });
  await expect.element(lara).toHaveAttribute("aria-current", "page");
  const target = (back.element() as HTMLElement).getBoundingClientRect();
  expect(target.width).toBeGreaterThanOrEqual(44);
  expect(target.height).toBeGreaterThanOrEqual(44);
  expect(back.element().getAttribute("aria-keyshortcuts")).toBe("Meta+Alt+B");

  await back.click();
  expect(native.leave).toHaveBeenCalledTimes(1);
  await expect.element(page.getByRole("heading", { name: "lara" })).not.toBeInTheDocument();
  await vi.waitFor(() => expect(document.activeElement).toBe(lara.element()));
});

test("leaving by the menu takes the band away and gives the keyboard back", async () => {
  const lara = await mount();
  (lara.element() as HTMLElement).focus();
  await userEvent.keyboard("{Enter}");
  await expect.element(page.getByRole("heading", { name: "lara" })).toBeVisible();
  emitNativeEvent("uiCommand", stage.LEFT);
  await expect.element(page.getByRole("heading", { name: "lara" })).not.toBeInTheDocument();
  expect(native.leave).not.toHaveBeenCalled();
  await vi.waitFor(() => expect(document.activeElement).toBe(lara.element()));
});

test("a refused open says why beside the applets and keeps the pages", async () => {
  native.open.mockResolvedValueOnce({ kind: "refused", message: "the applet view was not made" });
  const lara = await mount();
  await lara.click();
  await expect
    .element(page.getByRole("status"))
    .toHaveTextContent("lara did not open: the applet view was not made");
  await expect
    .element(page.getByRole("button", { name: "Back to browser" }))
    .not.toBeInTheDocument();
  expect(lara.element().getAttribute("aria-current")).toBeNull();
});

test("an applet not yet on this Mac still opens, so native can fetch it", async () => {
  native.list.mockResolvedValue([applet("lara", { ready: false })]);
  const lara = await mount();
  await expect.element(lara).not.toHaveAttribute("aria-disabled");
  await expect
    .element(lara)
    .toHaveAttribute("title", "lara is not on this Mac yet; opening it fetches it");
  await lara.click();
  await vi.waitFor(() => expect(native.open).toHaveBeenCalledTimes(1));
  expect(native.open.mock.calls[0]?.[0]).toBe("lara");
});

test("the applet left open at the last launch opens again, once", async () => {
  native.list.mockResolvedValue([applet("lara", { resume: true }), applet("notes")]);
  await mount();
  await expect.element(page.getByRole("heading", { name: "lara" })).toBeVisible();
  expect(native.open).toHaveBeenCalledTimes(1);
  expect(native.open.mock.calls[0]![2]).toBe(false);
  await stage.refresh();
  expect(native.open).toHaveBeenCalledTimes(1);
});

test("with no applets nothing is drawn", async () => {
  native.list.mockResolvedValue([]);
  render(AppletsRow);
  render(AppletBand);
  await vi.waitFor(() => expect(native.list).toHaveBeenCalled());
  await expect.element(page.getByRole("navigation", { name: "Applets" })).not.toBeInTheDocument();
});
