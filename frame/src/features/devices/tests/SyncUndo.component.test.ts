import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import { page, userEvent } from "vitest/browser";
import type { SyncDevicesView, SyncUndo as Offer } from "$shared/ipc/bindings";
import * as notices from "$session/notice.svelte";
import SyncUndo from "../components/SyncUndo.svelte";

const native = vi.hoisted(() => ({
  devices: vi.fn(),
  undo: vi.fn(async (_key: string) => true),
  profile: "p1",
}));

vi.mock("$shared/ipc/bindings", async () => {
  const { mockBindings } = await import("$shared/testing/bindings");
  return mockBindings({ syncDevices: native.devices, syncUndo: native.undo });
});

vi.mock("$domain/tabs", () => ({
  tabs: { profile: () => ({ id: native.profile, kind: "default" }) },
}));

const offer = (overrides: Partial<Offer> = {}): Offer => ({
  key: "undo-1",
  kind: "essentials",
  title: "Mail",
  count: 1,
  ...overrides,
});

function view(undo: Offer | null): SyncDevicesView {
  return {
    careful: false,
    profile: "p1",
    undo,
    devices: [{ id: "dev-iphone", name: "iPhone", kind: "iPhone", last_seen: 1, tabs: [] }],
  };
}

const undoButton = () => page.getByRole("button", { name: "Undo" });

beforeEach(() => {
  native.profile = "p1";
  native.devices.mockReset();
  native.undo.mockClear();
});

afterEach(() => {
  document.body.innerHTML = "";
});

test("an Essential removed here says it left every linked device, and Undo puts it back", async () => {
  native.devices.mockResolvedValue(view(offer()));
  render(SyncUndo);
  const line = "Mail removed from Essentials on all linked devices";
  await expect.element(page.getByRole("group", { name: line })).toBeVisible();
  await expect.element(page.getByRole("status")).toHaveTextContent(line);
  await undoButton().click();
  expect(native.undo).toHaveBeenCalledWith("undo-1");
  await expect.element(undoButton()).not.toBeInTheDocument();
});

test("the words follow what was done, and several count as one", async () => {
  native.devices.mockResolvedValue(view(offer({ kind: "removed", title: "Wiki", count: 3 })));
  render(SyncUndo);
  await expect
    .element(page.getByRole("group", { name: "3 kept pages closed on all linked devices" }))
    .toBeVisible();
});

test("the keyboard reaches Undo, and Escape dismisses without undoing", async () => {
  native.devices.mockResolvedValue(view(offer({ kind: "pinned", title: "" })));
  render(SyncUndo);
  await expect
    .element(page.getByRole("group", { name: "Page no longer kept on your linked devices" }))
    .toBeVisible();
  (undoButton().element() as HTMLElement).focus();
  await userEvent.keyboard("{Tab}");
  expect(document.activeElement?.getAttribute("aria-label")).toBe("Dismiss");
  await userEvent.keyboard("{Escape}");
  await expect.element(undoButton()).not.toBeInTheDocument();
  expect(native.undo).not.toHaveBeenCalled();
  await expect.element(page.getByRole("status")).toHaveTextContent("");
});

test("an undo that comes too late says where to find it", async () => {
  native.undo.mockResolvedValueOnce(false);
  native.devices.mockResolvedValue(view(offer({ kind: "removed" })));
  render(SyncUndo);
  await undoButton().click();
  await vi.waitFor(() =>
    expect(notices.notice()?.text).toBe("It could not be put back. Find it in Settings › Sync."),
  );
});

test("nothing shows without an offer or in a profile the devices do not share", async () => {
  native.devices.mockResolvedValue(view(null));
  render(SyncUndo);
  await vi.waitFor(() => expect(native.devices).toHaveBeenCalled());
  await expect.element(page.getByRole("group")).not.toBeInTheDocument();

  document.body.innerHTML = "";
  native.profile = "p2";
  native.devices.mockResolvedValue(view(offer()));
  render(SyncUndo);
  await new Promise((settle) => setTimeout(settle, 50));
  expect(page.getByRole("group").elements()).toHaveLength(0);
});

test("a line held by the keyboard stays past its offer, and its Undo still works", async () => {
  native.devices.mockResolvedValue(view(offer()));
  render(SyncUndo);
  await expect.element(undoButton()).toBeVisible();
  (undoButton().element() as HTMLElement).focus();
  // Rust no longer offers it to a sidebar drawn now; the held line stays.
  native.devices.mockResolvedValue(view(null));
  window.dispatchEvent(new CustomEvent("zephium:sync-devices-changed"));
  await vi.waitFor(() => expect(native.devices).toHaveBeenCalledTimes(2));
  await new Promise((settle) => setTimeout(settle, 50));
  await expect.element(undoButton()).toBeVisible();
  expect(document.activeElement).toBe(undoButton().element());
  await userEvent.keyboard("{Enter}");
  expect(native.undo).toHaveBeenCalledWith("undo-1");
});

test("the rail has room for Undo alone, named with the whole line", async () => {
  native.devices.mockResolvedValue(view(offer()));
  render(SyncUndo, { compact: true });
  const line = "Mail removed from Essentials on all linked devices";
  const button = page.getByRole("button", { name: `Undo: ${line}` });
  await expect.element(button).toBeVisible();
  await expect.element(page.getByRole("status")).toHaveTextContent(line);
  expect(page.getByRole("group").elements()).toHaveLength(0);
  await button.click();
  expect(native.undo).toHaveBeenCalledWith("undo-1");
});

test("it brings a put-away column out while it shows", async () => {
  const attention = await import("$session/attention.svelte");
  native.devices.mockResolvedValue(view(offer()));
  render(SyncUndo);
  await expect.element(undoButton()).toBeVisible();
  expect(attention.wanted()).toBe(true);
  (undoButton().element() as HTMLElement).focus();
  await userEvent.keyboard("{Escape}");
  await expect.element(undoButton()).not.toBeInTheDocument();
  expect(attention.wanted()).toBe(false);
});

test("it does not move when the system asks for less motion", async () => {
  native.devices.mockResolvedValue(view(offer()));
  render(SyncUndo);
  const group = page.getByRole("group");
  await expect.element(group).toBeVisible();
  const still = [...document.styleSheets].some((sheet) =>
    [...sheet.cssRules].some(
      (rule) =>
        rule instanceof CSSMediaRule &&
        rule.conditionText.includes("prefers-reduced-motion: reduce") &&
        [...rule.cssRules].some(
          (inner) =>
            inner instanceof CSSStyleRule &&
            inner.selectorText.includes(".sync-undo") &&
            inner.style.animationName === "none",
        ),
    ),
  );
  expect(still).toBe(true);
});
