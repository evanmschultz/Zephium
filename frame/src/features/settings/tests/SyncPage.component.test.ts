import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import { page } from "vitest/browser";
import type { SyncLinkStart, SyncStatus } from "$shared/ipc/bindings";
import SyncPage from "../components/sections/SyncPage.svelte";

const LINK =
  "zephium-sync://pair?v=1&mac=m1&device=dev-ipad&host=mac.tail.ts.net&ips=100.64.0.1&port=47821&secret=s3cr3t";

const native = vi.hoisted(() => ({
  status: vi.fn(),
  setEnabled: vi.fn(),
  start: vi.fn(),
  state: vi.fn(),
  cancel: vi.fn(async (_id: string) => true),
  remove: vi.fn(async (_id: string) => true),
  modal: vi.fn(async (_open: boolean) => {}),
}));

vi.mock("$shared/ipc/bindings", async () => {
  const { mockBindings } = await import("$shared/testing/bindings");
  return mockBindings({
    syncStatus: native.status,
    syncSetEnabled: native.setEnabled,
    syncLinkStart: native.start,
    syncLinkState: native.state,
    syncLinkCancel: native.cancel,
    syncDeviceRemove: native.remove,
    chromeModal: native.modal,
  });
});

function status(overrides: Partial<SyncStatus> = {}): SyncStatus {
  return {
    available: true,
    enabled: true,
    tailscale: "connected",
    mac_name: "mac.tail.ts.net",
    devices: [{ id: "dev-iphone", name: "iPhone", last_seen: Math.floor(Date.now() / 1000) - 300 }],
    suggested_name: "iPad",
    full: false,
    ...overrides,
  };
}

const code: SyncLinkStart = {
  kind: "code",
  code: {
    device_id: "dev-ipad",
    name: "iPad",
    link: LINK,
    qr_size: 21,
    qr_path: "M0 0h7v1h-7z",
    expires_at: Math.floor(Date.now() / 1000) + 600,
  },
};

beforeEach(() => {
  native.status.mockResolvedValue(status());
  native.start.mockResolvedValue(code);
  native.state.mockResolvedValue("waiting");
});
afterEach(() => vi.clearAllMocks());

const linkButton = () => page.getByRole("button", { name: "Link a device" });

test("the page says how Tailscale stands and lists linked devices", async () => {
  await render(SyncPage);
  await expect.element(page.getByText("Connected as mac.tail.ts.net")).toBeVisible();
  await expect.element(page.getByRole("switch", { name: "Sync history" })).toBeChecked();
  await expect.element(page.getByRole("heading", { name: "iPhone" })).toBeVisible();
  await expect.element(page.getByText("Last synced 5 min ago")).toBeVisible();
  await expect.element(linkButton()).toBeEnabled();
});

test("without Tailscale the page says what to do and linking waits", async () => {
  native.status.mockResolvedValue(status({ tailscale: "signed_out", mac_name: null, devices: [] }));
  await render(SyncPage);
  await expect
    .element(page.getByText("Tailscale is not signed in. Open Tailscale and sign in"))
    .toBeVisible();
  await expect.element(page.getByText("No device is linked yet.")).toBeVisible();
  await expect.element(linkButton()).toBeDisabled();
  await expect
    .element(page.getByText("Connect Tailscale on this Mac to link a device."))
    .toBeVisible();
  native.status.mockResolvedValue(status());
  await page.getByRole("button", { name: "Check again" }).click();
  await expect.element(linkButton()).toBeEnabled();
  expect(native.status).toHaveBeenCalledTimes(2);
});

test("a code shows, waits, and says Linked the moment the device signs in", async () => {
  await render(SyncPage);
  await linkButton().click();
  const dialog = page.getByRole("dialog");
  await expect.element(dialog.getByRole("textbox", { name: "Device name" })).toHaveValue("iPad");
  await dialog.getByRole("button", { name: "Show code" }).click();
  expect(native.start).toHaveBeenCalledWith("iPad");
  await expect.element(dialog.getByRole("img", { name: "QR code to link iPad" })).toBeVisible();
  await expect
    .element(dialog.getByText("Open the Camera on your iPhone or iPad and point it at this code"))
    .toBeVisible();
  await expect.element(dialog.getByRole("status")).toHaveTextContent("Waiting for the device…");
  await expect.element(dialog.getByText(/The code works for (10:00|9:5\d)\./u)).toBeVisible();

  native.status.mockResolvedValue(
    status({ devices: [...status().devices, { id: "dev-ipad", name: "iPad", last_seen: null }] }),
  );
  native.state.mockResolvedValue("linked");
  await expect
    .element(dialog.getByRole("status"), { timeout: 3000 })
    .toHaveTextContent("Linked: iPad");
  await expect.element(page.getByRole("heading", { name: "iPad" })).toBeVisible();
  await expect.element(page.getByText("Never synced")).toBeVisible();
  await expect.element(page.getByRole("dialog"), { timeout: 4000 }).not.toBeInTheDocument();
  expect(native.cancel).not.toHaveBeenCalled();
});

test("closing the dialog before the device used the code withdraws it", async () => {
  await render(SyncPage);
  await linkButton().click();
  await page.getByRole("button", { name: "Show code" }).click();
  await expect.element(page.getByRole("img", { name: "QR code to link iPad" })).toBeVisible();
  await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click();
  await expect.element(page.getByRole("dialog")).not.toBeInTheDocument();
  expect(native.cancel).toHaveBeenCalledWith("dev-ipad");
});

test("a device that cannot scan gets the link behind a disclosure", async () => {
  await render(SyncPage);
  await linkButton().click();
  await page.getByRole("button", { name: "Show code" }).click();
  const field = page.getByRole("textbox", { name: "Pairing link" });
  await expect.element(field).not.toBeInTheDocument();
  await page.getByText("Show link instead").click();
  await expect.element(field).toHaveValue(LINK);
  await expect.element(page.getByRole("button", { name: "Copy link" })).toBeVisible();
});

test("an expired code says so and offers a new one", async () => {
  native.state.mockResolvedValue("expired");
  await render(SyncPage);
  await linkButton().click();
  await page.getByRole("button", { name: "Show code" }).click();
  await expect
    .element(page.getByRole("alert"), { timeout: 3000 })
    .toHaveTextContent("This code expired");
  await expect
    .element(page.getByRole("img", { name: "QR code to link iPad" }))
    .not.toBeInTheDocument();
  native.state.mockResolvedValue("waiting");
  await page.getByRole("button", { name: "Make a new code" }).click();
  await expect.element(page.getByRole("img", { name: "QR code to link iPad" })).toBeVisible();
  expect(native.start).toHaveBeenCalledTimes(2);
});

test("a name already in use is refused before a code is made", async () => {
  await render(SyncPage);
  await linkButton().click();
  const name = page.getByRole("textbox", { name: "Device name" });
  await name.fill("iphone");
  await expect.element(page.getByText("A linked device already has this name.")).toBeVisible();
  await expect.element(page.getByRole("button", { name: "Show code" })).toBeDisabled();
  expect(native.start).not.toHaveBeenCalled();
});

test("Remove asks first, then unlinks the device", async () => {
  await render(SyncPage);
  await page.getByRole("button", { name: "Remove iPhone" }).click();
  const dialog = page.getByRole("dialog", { name: "Remove iPhone?" });
  await expect.element(dialog).toBeVisible();
  expect(native.remove).not.toHaveBeenCalled();
  native.status.mockResolvedValue(status({ devices: [] }));
  await dialog.getByRole("button", { name: "Remove" }).click();
  expect(native.remove).toHaveBeenCalledWith("dev-iphone");
  await expect.element(page.getByText("No device is linked yet.")).toBeVisible();
});
