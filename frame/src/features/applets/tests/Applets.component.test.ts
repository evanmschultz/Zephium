import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { cleanup, render } from "vitest-browser-svelte";
import { page, userEvent } from "vitest/browser";
import type {
  AppletDone,
  AppletPlace,
  AppletRect,
  AppletSideView,
  AppletSummary,
} from "$shared/ipc/bindings";
import { uiCommands } from "$domain/ui-commands";
import { emitNativeEvent } from "$shared/testing/native-events";
import AppletBand from "../components/AppletBand.svelte";
import AppletsRow from "../components/AppletsRow.svelte";
import * as stage from "../lib/stage.svelte";

const native = vi.hoisted(() => ({
  list: vi.fn(async (): Promise<AppletSummary[]> => []),
  open: vi.fn(
    async (
      _name: string,
      _rect: AppletRect,
      _fromPage: boolean,
      _beside: boolean | null,
    ): Promise<AppletDone> => ({
      kind: "done",
    }),
  ),
  leave: vi.fn(async () => true),
  setRect: vi.fn(async (_rect: AppletRect): Promise<AppletPlace> => ({ kind: "whole" })),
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
  const [name, rect, fromPage, beside] = native.open.mock.calls[0]!;
  expect(name).toBe("lara");
  expect(fromPage).toBe(false);
  expect(beside).toBeNull();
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

/** Where native lays lara out beside the pages: at the left, 40 percent. */
const placed = (overrides: Partial<AppletSideView> = {}): AppletSideView => ({
  bar: { x: 8, y: 8, width: 400, height: 44 },
  view: { x: 8, y: 52, width: 400, height: 600 },
  divider: { x: 408, y: 8, width: 8, height: 644 },
  ratio: 0.4,
  share: 0.4,
  right: false,
  ...overrides,
});

function moveNative(view: AppletSideView | null) {
  window.dispatchEvent(new CustomEvent(stage.SIDE_EVENT, { detail: view }));
}

test("the band shows the applet beside the browser, and the chrome comes back", async () => {
  const lara = await mount();
  await lara.click();
  const beside = page.getByRole("button", { name: "Show lara beside the browser" });
  await expect.element(beside).toBeVisible();
  expect(stage.holdsWindow()).toBe(true);
  await beside.click();
  await vi.waitFor(() => expect(native.open).toHaveBeenCalledTimes(2));
  expect(native.open.mock.calls[1]![0]).toBe("lara");
  expect(native.open.mock.calls[1]![3]).toBe(false);
  await expect
    .element(page.getByRole("heading", { name: "lara", level: 1 }))
    .not.toBeInTheDocument();
  expect(stage.holdsWindow()).toBe(false);
  expect(stage.besideEdge()).toBe(false);

  moveNative(placed());
  const bar = page.getByRole("region", { name: "lara, applet beside the page" });
  await expect.element(bar).toBeVisible();
  await expect.element(page.getByRole("heading", { name: "lara", level: 2 })).toBeVisible();
  for (const control of [
    "Show lara in the whole window",
    "Move lara to the right side",
    "Close lara",
  ]) {
    const button = page.getByRole("button", { name: control });
    await expect.element(button).toBeVisible();
    const target = (button.element() as HTMLElement).getBoundingClientRect();
    expect(target.width).toBeGreaterThanOrEqual(44);
    expect(target.height).toBeGreaterThanOrEqual(44);
  }
  // The chrome's page area keeps clear of the strip and the gap.
  expect(document.documentElement.dataset["appletSide"]).toBe("left");
  expect(document.documentElement.style.getPropertyValue("--applet-side-room")).toBe("408px");
});

test("the divider is a named separator with its value, moved by keyboard", async () => {
  const lara = await mount();
  await lara.click();
  await page.getByRole("button", { name: "Show lara beside the browser" }).click();
  moveNative(placed());
  const divider = page.getByRole("separator", { name: "Resize lara and page" });
  await expect.element(divider).toBeVisible();
  await expect.element(divider).toHaveAttribute("aria-valuenow", "40");
  await expect.element(divider).toHaveAttribute("aria-orientation", "vertical");
  await expect
    .element(divider)
    .toHaveAttribute("aria-valuetext", "lara 40 percent, page 60 percent");

  native.setRect.mockResolvedValueOnce({
    kind: "beside",
    view: placed({ ratio: 0.45, share: 0.45 }),
  });
  (divider.element() as HTMLElement).focus();
  await userEvent.keyboard("{ArrowRight}");
  await vi.waitFor(() => expect(native.setRect).toHaveBeenCalledTimes(1));
  // The strip the person asks for ends half a gap before the divider's new middle.
  expect(native.setRect.mock.calls[0]![0]).toEqual({ x: 8, y: 8, width: 412, height: 44 });
  await expect.element(divider).toHaveAttribute("aria-valuenow", "45");

  await userEvent.keyboard("{Shift>}{ArrowLeft}{/Shift}");
  await vi.waitFor(() => expect(native.setRect).toHaveBeenCalledTimes(2));
  expect(native.setRect.mock.calls[1]![0]).toEqual({ x: 8, y: 8, width: 364, height: 44 });
});

test("the divider reads the share the strip shows, not the one kept", async () => {
  const lara = await mount();
  await lara.click();
  await page.getByRole("button", { name: "Show lara beside the browser" }).click();
  // A tight window holds a kept 20 percent to each part's narrowest width.
  moveNative(placed({ ratio: 0.2, share: 0.45 }));
  const divider = page.getByRole("separator", { name: "Resize lara and page" });
  await expect.element(divider).toHaveAttribute("aria-valuenow", "45");
  await expect
    .element(divider)
    .toHaveAttribute("aria-valuetext", "lara 45 percent, page 55 percent");
});

test("a window too narrow for both parts keeps the bar and its way out, with no divider", async () => {
  const lara = await mount();
  await lara.click();
  await page.getByRole("button", { name: "Show lara beside the browser" }).click();
  moveNative(
    placed({
      bar: { x: 8, y: 8, width: 416, height: 44 },
      view: { x: 8, y: 52, width: 416, height: 600 },
      divider: null,
      share: 1,
    }),
  );
  await expect
    .element(page.getByRole("region", { name: "lara, applet beside the page" }))
    .toBeVisible();
  await expect.element(page.getByRole("button", { name: "Close lara" })).toBeVisible();
  await expect
    .element(page.getByRole("separator", { name: "Resize lara and page" }))
    .not.toBeInTheDocument();
  expect(document.documentElement.style.getPropertyValue("--applet-side-room")).toBe("416px");
});

test("at the right edge the divider's value is the page's share", async () => {
  const lara = await mount();
  await lara.click();
  await page.getByRole("button", { name: "Show lara beside the browser" }).click();
  moveNative(
    placed({
      bar: { x: 600, y: 8, width: 400, height: 44 },
      divider: { x: 592, y: 8, width: 8, height: 644 },
      right: true,
    }),
  );
  const divider = page.getByRole("separator", { name: "Resize lara and page" });
  await expect.element(divider).toHaveAttribute("aria-valuenow", "60");
  await expect
    .element(page.getByRole("button", { name: "Move lara to the left side" }))
    .toBeVisible();
  (divider.element() as HTMLElement).focus();
  await userEvent.keyboard("{ArrowLeft}");
  await vi.waitFor(() => expect(native.setRect).toHaveBeenCalledTimes(1));
  // Moving the divider left widens the applet at the right.
  expect(native.setRect.mock.calls[0]![0]).toEqual({ x: 588, y: 8, width: 412, height: 44 });
});

test("the whole window comes back from beside the pages, under the band", async () => {
  const lara = await mount();
  await lara.click();
  await page.getByRole("button", { name: "Show lara beside the browser" }).click();
  moveNative(placed());
  await page.getByRole("button", { name: "Show lara in the whole window" }).click();
  await vi.waitFor(() => expect(native.open).toHaveBeenCalledTimes(3));
  const [, rect, , beside] = native.open.mock.calls[2]!;
  expect(beside).toBeNull();
  expect(rect).toEqual({ x: 0, y: 44, width: window.innerWidth, height: window.innerHeight - 44 });
  await expect.element(page.getByRole("heading", { name: "lara", level: 1 })).toBeVisible();
  await expect.element(page.getByRole("separator")).not.toBeInTheDocument();
  expect(stage.holdsWindow()).toBe(true);
  expect(document.documentElement.dataset["appletSide"]).toBeUndefined();
});

test("beside the pages, another tab keeps the applet; closing it ends the stage", async () => {
  const lara = await mount();
  await lara.click();
  await page.getByRole("button", { name: "Show lara beside the browser" }).click();
  moveNative(placed());
  stage.frontChanged(null, "tab-1");
  stage.frontChanged(null, "tab-2");
  expect(native.leave).not.toHaveBeenCalled();
  await page.getByRole("button", { name: "Close lara" }).click();
  expect(native.leave).toHaveBeenCalledTimes(1);
  await expect.element(page.getByRole("separator")).not.toBeInTheDocument();
});

test("an applet kept beside the pages opens there again at launch", async () => {
  native.list.mockResolvedValue([applet("lara", { resume: true, beside: true })]);
  render(AppletBand);
  await vi.waitFor(() => expect(native.open).toHaveBeenCalledTimes(1));
  expect(native.open.mock.calls[0]![3]).toBe(true);
  expect(stage.holdsWindow()).toBe(false);
});
