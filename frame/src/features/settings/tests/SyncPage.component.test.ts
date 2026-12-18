import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import { page, userEvent } from "vitest/browser";
import type {
  SyncLinkRequest,
  SyncLinkStart,
  SyncLinkState,
  SyncRemoved,
  SyncStatus,
} from "$shared/ipc/bindings";
import { devices } from "$domain/devices";
import SyncPage from "../components/sections/SyncPage.svelte";

const LINK =
  "zephium-sync://pair?v=1&mac=m1&device=dev-ipad&host=mac.tail.ts.net&ips=100.64.0.1&port=47821&secret=s3cr3t";

const native = vi.hoisted(() => ({
  status: vi.fn(),
  setEnabled: vi.fn(),
  start: vi.fn(),
  state: vi.fn(),
  cancel: vi.fn(async (_id: string) => true),
  approve: vi.fn(),
  remove: vi.fn(async (_id: string) => true),
  modal: vi.fn(async (_open: boolean) => {}),
  removed: vi.fn(async (): Promise<SyncRemoved[]> => []),
  restore: vi.fn(async (_id: string) => true),
}));

vi.mock("$shared/ipc/bindings", async () => {
  const { mockBindings } = await import("$shared/testing/bindings");
  return mockBindings({
    syncStatus: native.status,
    syncSetEnabled: native.setEnabled,
    syncLinkStart: native.start,
    syncLinkState: native.state,
    syncLinkCancel: native.cancel,
    syncLinkApprove: native.approve,
    syncDeviceRemove: native.remove,
    chromeModal: native.modal,
    syncRemoved: native.removed,
    syncRestore: native.restore,
  });
});

function status(overrides: Partial<SyncStatus> = {}): SyncStatus {
  return {
    available: true,
    enabled: true,
    tailscale: "connected",
    mac_name: "mac.tail.ts.net",
    devices: [{ id: "dev-iphone", name: "iPhone", last_seen: Math.floor(Date.now() / 1000) - 300 }],
    requests: [],
    suggested_name: "iPad",
    full: false,
    careful_deletes: false,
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

const asking = (overrides: Partial<SyncLinkRequest> = {}): SyncLinkRequest => ({
  id: "dev-ipad",
  name: "iPad",
  code: "472 915",
  model: "iPad",
  contested: false,
  expires_at: Math.floor(Date.now() / 1000) + 600,
  ...overrides,
});

const waiting: SyncLinkState = { state: "waiting" };
const asks = (overrides: Partial<SyncLinkRequest> = {}): SyncLinkState => ({
  state: "asking",
  request: asking(overrides),
});

beforeEach(() => {
  native.removed.mockResolvedValue([]);
  native.restore.mockResolvedValue(true);
  native.status.mockResolvedValue(status());
  native.start.mockResolvedValue(code);
  native.state.mockResolvedValue(waiting);
  native.approve.mockResolvedValue("approved");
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

test("a code shows and waits for the device to scan; nothing reads as linked", async () => {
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
  await expect
    .element(dialog.getByRole("status"))
    .toHaveTextContent("Waiting for the device to scan…");
  await expect.element(dialog.getByText(/The code works for (10:00|9:5\d)\./u)).toBeVisible();
  await new Promise((done) => setTimeout(done, 1500));
  await expect.element(dialog.getByRole("button", { name: "Approve" })).not.toBeInTheDocument();
  await expect.element(page.getByRole("heading", { name: "iPad" })).not.toBeInTheDocument();
  expect(native.approve).not.toHaveBeenCalled();
  await dialog.getByRole("button", { name: "Cancel" }).click();
  expect(native.cancel).toHaveBeenCalledWith("dev-ipad");
});

test("a device that asks shows its code in the dialog, and Approve links it", async () => {
  await render(SyncPage);
  await linkButton().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Show code" }).click();
  await expect.element(dialog.getByRole("img", { name: "QR code to link iPad" })).toBeVisible();

  native.state.mockResolvedValue(asks());
  await expect
    .element(dialog.getByRole("status"), { timeout: 3000 })
    .toHaveTextContent("iPad asks to link – approve or reject.");
  await expect.element(dialog.getByText("iPad asks to link.")).toBeVisible();
  await expect.element(dialog.getByText("Check that it shows this code:")).toBeVisible();
  await expect.element(dialog.getByLabelText("Code 4 7 2 9 1 5")).toHaveTextContent("472 915");
  await expect
    .element(dialog.getByRole("img", { name: "QR code to link iPad" }))
    .not.toBeInTheDocument();
  await expect.element(dialog.getByText("Show link instead")).not.toBeInTheDocument();

  native.status.mockResolvedValue(
    status({ devices: [...status().devices, { id: "dev-ipad", name: "iPad", last_seen: null }] }),
  );
  await dialog.getByRole("button", { name: "Approve" }).click();
  expect(native.approve).toHaveBeenCalledWith("dev-ipad");
  // Approved is not linked: the device has not reached the Mac since.
  await expect
    .element(dialog.getByRole("status"))
    .toHaveTextContent("Approved: iPad. Waiting for the device…");
  await expect.element(page.getByRole("heading", { name: "iPad" })).toBeVisible();
  await expect.element(page.getByText("Approved, waiting for the device")).toBeVisible();
  await expect.element(page.getByRole("dialog"), { timeout: 4000 }).not.toBeInTheDocument();
  expect(native.cancel).not.toHaveBeenCalled();
});

test("Reject in the dialog refuses the device at once", async () => {
  await render(SyncPage);
  await linkButton().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Show code" }).click();
  native.state.mockResolvedValue(asks());
  await expect
    .element(dialog.getByRole("button", { name: "Reject" }), { timeout: 3000 })
    .toBeVisible();
  await dialog.getByRole("button", { name: "Reject" }).click();
  expect(native.cancel).toHaveBeenCalledWith("dev-ipad");
  expect(native.approve).not.toHaveBeenCalled();
  await expect.element(dialog.getByRole("status")).toHaveTextContent("Rejected iPad.");
});

test("Reject that comes too late does not say the device was rejected", async () => {
  native.cancel.mockResolvedValueOnce(false);
  await render(SyncPage);
  await linkButton().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Show code" }).click();
  native.state.mockResolvedValue(asks());
  await expect
    .element(dialog.getByRole("button", { name: "Reject" }), { timeout: 3000 })
    .toBeVisible();
  await dialog.getByRole("button", { name: "Reject" }).click();
  expect(native.cancel).toHaveBeenCalledWith("dev-ipad");
  await expect
    .element(dialog.getByRole("alert"))
    .toHaveTextContent("This request is no longer waiting.");
  await expect.element(dialog.getByRole("status")).not.toHaveTextContent("Rejected iPad.");
  await expect.element(dialog.getByRole("button", { name: "Approve" })).toBeDisabled();
});

test("a code two devices used cannot be approved", async () => {
  native.approve.mockResolvedValue("contested");
  await render(SyncPage);
  await linkButton().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Show code" }).click();
  native.state.mockResolvedValue(asks());
  await expect
    .element(dialog.getByRole("button", { name: "Approve" }), { timeout: 3000 })
    .toBeEnabled();
  await dialog.getByRole("button", { name: "Approve" }).click();
  await expect.element(dialog.getByRole("alert")).toHaveTextContent("Two devices used this code");
  await expect.element(dialog.getByRole("button", { name: "Approve" })).toBeDisabled();
});

test("closing the dialog while a device asks keeps it waiting for approval on the page", async () => {
  await render(SyncPage);
  await linkButton().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Show code" }).click();
  native.status.mockResolvedValue(status({ requests: [asking()] }));
  native.state.mockResolvedValue(asks());
  await expect
    .element(dialog.getByRole("button", { name: "Approve" }), { timeout: 3000 })
    .toBeVisible();
  await userEvent.keyboard("{Escape}");
  await expect.element(page.getByRole("dialog")).not.toBeInTheDocument();
  expect(native.cancel).not.toHaveBeenCalled();
  await expect.element(page.getByText("Waiting for your approval")).toBeVisible();
  await expect.element(page.getByText("Asks to link. Check that it shows 472 915.")).toBeVisible();
  await expect.element(page.getByRole("button", { name: "Approve iPad" })).toBeEnabled();
});

test("the page lists each device that asks, with Approve and Reject", async () => {
  native.status.mockResolvedValue(
    status({
      requests: [
        asking(),
        asking({ id: "dev-other", name: "Work iPad", code: "118 204", contested: true }),
      ],
    }),
  );
  await render(SyncPage);
  await expect.element(page.getByText("Waiting for your approval")).toBeVisible();
  await expect.element(page.getByText("Asks to link. Check that it shows 118 204.")).toBeVisible();
  await expect.element(page.getByRole("button", { name: "Approve Work iPad" })).toBeDisabled();
  await expect.element(page.getByRole("alert")).toHaveTextContent("Two devices used this code");
  // Waiting devices are never listed as linked.
  await expect.element(page.getByRole("button", { name: "Remove iPad" })).not.toBeInTheDocument();

  native.status.mockResolvedValue(
    status({
      devices: [...status().devices, { id: "dev-ipad", name: "iPad", last_seen: null }],
      requests: [asking({ id: "dev-other", name: "Work iPad", code: "118 204", contested: true })],
    }),
  );
  await page.getByRole("button", { name: "Approve iPad" }).click();
  expect(native.approve).toHaveBeenCalledWith("dev-ipad");
  await expect.element(page.getByRole("button", { name: "Remove iPad" })).toBeVisible();

  native.status.mockResolvedValue(
    status({ devices: [...status().devices, { id: "dev-ipad", name: "iPad", last_seen: null }] }),
  );
  await page.getByRole("button", { name: "Reject Work iPad" }).click();
  expect(native.cancel).toHaveBeenCalledWith("dev-other");
  await expect.element(page.getByText("Waiting for your approval")).not.toBeInTheDocument();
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
  native.state.mockResolvedValue({ state: "expired" });
  await render(SyncPage);
  await linkButton().click();
  await page.getByRole("button", { name: "Show code" }).click();
  await expect
    .element(page.getByRole("alert"), { timeout: 3000 })
    .toHaveTextContent("This code expired");
  await expect
    .element(page.getByRole("img", { name: "QR code to link iPad" }))
    .not.toBeInTheDocument();
  native.state.mockResolvedValue(waiting);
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

const record = (overrides: Partial<SyncRemoved> = {}): SyncRemoved => ({
  id: "7",
  kind: "page",
  name: "Wiki",
  space_name: "Work",
  pages: 1,
  by: "iPhone",
  removed_at: Math.floor(Date.now() / 1000) - 7200,
  ...overrides,
});

test("Recently removed lists what synced deletes removed, by name, when and where", async () => {
  native.removed.mockResolvedValue([
    record(),
    record({ id: "8", kind: "space", name: "Play", space_name: null, pages: 3, by: "Studio" }),
  ]);
  await render(SyncPage);
  const list = page.getByRole("list", { name: "Recently removed by sync" });
  await expect.element(list).toBeVisible();
  expect(list.getByRole("listitem").elements()).toHaveLength(2);
  await expect.element(list.getByRole("heading", { name: "Wiki" })).toBeVisible();
  await expect.element(list.getByText("From Work, removed on iPhone 2 h ago")).toBeVisible();
  await expect.element(list.getByText(/^Space with 3 pages, removed on Studio/u)).toBeVisible();
});

test("Restore puts a record back from the keyboard and focus moves to the next row", async () => {
  native.removed.mockResolvedValueOnce([record(), record({ id: "8", name: "Docs" })]);
  native.removed.mockResolvedValue([record({ id: "8", name: "Docs" })]);
  await render(SyncPage);
  const first = page.getByRole("button", { name: "Restore Wiki" });
  await expect.element(first).toBeVisible();
  (first.element() as HTMLElement).focus();
  await userEvent.keyboard("{Enter}");
  expect(native.restore).toHaveBeenCalledWith("7");
  await expect.element(first).not.toBeInTheDocument();
  await vi.waitFor(() =>
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Restore Docs"),
  );
});

test("a restore that fails says so in its row, and an empty list says nothing was removed", async () => {
  native.restore.mockResolvedValue(false);
  native.removed.mockResolvedValueOnce([record()]);
  await render(SyncPage);
  await page.getByRole("button", { name: "Restore Wiki" }).click();
  await expect.element(page.getByRole("alert")).toHaveTextContent("It was not restored.");

  native.removed.mockResolvedValue([]);
  window.dispatchEvent(new CustomEvent(devices.DEVICES_CHANGED, { detail: true }));
  await expect.element(page.getByText("Nothing was removed in the last 30 days.")).toBeVisible();
});
