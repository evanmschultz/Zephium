import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import { page, userEvent } from "vitest/browser";
import type { SyncDevicesView, SyncDeviceTab } from "$shared/ipc/bindings";
import { devices } from "$domain/devices";
import DeviceTabs from "../components/DeviceTabs.svelte";

const native = vi.hoisted(() => ({
  devices: vi.fn(),
  open: vi.fn(async (_url: string, _newTab: boolean) => ({ outcome: "accepted" })),
  space: { active: "work" as string | null, all: ["work", "play"] },
  profile: "p1",
}));

vi.mock("$shared/ipc/bindings", async () => {
  const { mockBindings } = await import("$shared/testing/bindings");
  return mockBindings({ syncDevices: native.devices, browserOpenUrl: native.open as never });
});

vi.mock("$domain/tabs", () => ({
  tabs: {
    profile: () => ({ id: native.profile, kind: "default" }),
    spaces: () => native.space.all.map((id) => ({ id })),
    activeSpaceId: () => native.space.active,
  },
}));

const tab = (n: number, space: string | null = "work", active = false): SyncDeviceTab => ({
  url: `https://site${n}.example/page`,
  title: `Page ${n}`,
  space,
  active,
});

function view(tabs: SyncDeviceTab[], name = "iPhone"): SyncDevicesView {
  return {
    careful: false,
    profile: "p1",
    undo: null,
    devices: [
      {
        id: `dev-${name}`,
        name,
        kind: "iPhone",
        last_seen: Math.floor(Date.now() / 1000) - 120,
        tabs,
      },
    ],
  };
}

beforeEach(() => {
  native.profile = "p1";
  native.space.active = "work";
  native.devices.mockReset();
  native.open.mockClear();
});

afterEach(() => {
  document.body.innerHTML = "";
});

test("nothing is drawn while no device is linked", async () => {
  native.devices.mockResolvedValue({ devices: [], careful: false, profile: null, undo: null });
  render(DeviceTabs);
  await vi.waitFor(() => expect(native.devices).toHaveBeenCalled());
  expect(page.getByRole("region").elements()).toHaveLength(0);
  expect(page.getByText("Devices").elements()).toHaveLength(0);
});

test("a window of a profile the devices do not share shows none of them", async () => {
  native.profile = "p2";
  native.devices.mockResolvedValue(view([tab(1)]));
  render(DeviceTabs);
  await vi.waitFor(() => expect(native.devices).toHaveBeenCalled());
  await new Promise((settle) => setTimeout(settle, 50));
  expect(page.getByRole("region").elements()).toHaveLength(0);
  expect(page.getByText("Devices").elements()).toHaveLength(0);
});

test("a device starts open with five tabs, then shows all on request", async () => {
  native.devices.mockResolvedValue(view([1, 2, 3, 4, 5, 6, 7].map((n) => tab(n))));
  render(DeviceTabs);
  const head = page.getByRole("button", { name: /iPhone/u }).first();
  await expect.element(head).toHaveAttribute("aria-expanded", "true");
  const list = page.getByRole("list", { name: "Tabs open on iPhone" });
  await expect.element(list).toBeVisible();
  expect(list.getByRole("listitem").elements()).toHaveLength(5);
  await page.getByRole("button", { name: "Show all 7" }).click();
  expect(list.getByRole("listitem").elements()).toHaveLength(7);
  await expect
    .element(page.getByRole("button", { name: "Show fewer" }))
    .toHaveAttribute("aria-expanded", "true");
});

test("only the tabs of the space in front show, and a gone space means the first", async () => {
  native.devices.mockResolvedValue(
    view([tab(1, "work"), tab(2, "play"), tab(3, "gone"), tab(4, null)]),
  );
  render(DeviceTabs);
  const list = page.getByRole("list", { name: "Tabs open on iPhone" });
  await expect.element(list).toBeVisible();
  const titles = () =>
    list
      .getByRole("button")
      .elements()
      .map((row) => row.querySelector(".tab-title")?.textContent);
  expect(titles()).toEqual(["Page 1", "Page 3", "Page 4"]);
});

test("a device that keeps no spaces shows every tab in every space", async () => {
  native.space.active = "play";
  native.devices.mockResolvedValue(view([tab(1, null), tab(2, null)]));
  render(DeviceTabs);
  const list = page.getByRole("list", { name: "Tabs open on iPhone" });
  await expect.element(list).toBeVisible();
  expect(list.getByRole("listitem").elements()).toHaveLength(2);
});

test("a click opens the tab here in a new tab", async () => {
  native.devices.mockResolvedValue(view([tab(1, "work", true)]));
  render(DeviceTabs);
  const row = page.getByRole("button", { name: "Open Page 1 from iPhone" });
  await expect.element(row).toBeVisible();
  await expect.element(row).toHaveTextContent(/In front/u);
  await row.click();
  expect(native.open).toHaveBeenCalledWith("https://site1.example/page", true);
});

test("the keyboard folds a device and opens a tab", async () => {
  native.devices.mockResolvedValue(view([tab(1)]));
  render(DeviceTabs);
  const head = page.getByRole("button", { name: /iPhone/u }).first();
  await expect.element(head).toBeVisible();
  (head.element() as HTMLElement).focus();
  await userEvent.keyboard("{Enter}");
  await expect.element(head).toHaveAttribute("aria-expanded", "false");
  expect(page.getByRole("list").elements()).toHaveLength(0);
  await userEvent.keyboard("{Enter}");
  await expect.element(head).toHaveAttribute("aria-expanded", "true");
  await userEvent.keyboard("{Tab}");
  expect(document.activeElement?.getAttribute("aria-label")).toBe("Open Page 1 from iPhone");
  await userEvent.keyboard("{Enter}");
  expect(native.open).toHaveBeenCalledWith("https://site1.example/page", true);
});

test("the list follows the change Rust reports", async () => {
  native.devices.mockResolvedValueOnce(view([tab(1)]));
  native.devices.mockResolvedValue(view([tab(1), tab(2)], "iPad"));
  render(DeviceTabs);
  await expect.element(page.getByRole("list", { name: "Tabs open on iPhone" })).toBeVisible();
  window.dispatchEvent(new CustomEvent(devices.DEVICES_CHANGED, { detail: true }));
  await expect.element(page.getByRole("list", { name: "Tabs open on iPad" })).toBeVisible();
});

test("motion stops when the system asks for less", async () => {
  native.devices.mockResolvedValue(view([tab(1)]));
  render(DeviceTabs);
  const head = page.getByRole("button", { name: /iPhone/u }).first();
  await expect.element(head).toBeVisible();
  const chevron = (head.element() as HTMLElement).querySelector(".chevron")!;
  const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const duration = getComputedStyle(chevron).transitionDuration;
  if (reduced) expect(duration).toMatch(/^0s/u);
  else expect(chevron.closest("section")).not.toBeNull();
});
