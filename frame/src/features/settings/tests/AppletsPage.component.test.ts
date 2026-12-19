import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { render } from "vitest-browser-svelte";
import { page, userEvent } from "vitest/browser";
import type {
  AppletConnection,
  AppletConnections,
  AppletDone,
  AppletPairing,
  AppletSummary,
  AppletSynced,
} from "$shared/ipc/bindings";
import AppletsPage from "../components/sections/AppletsPage.svelte";

const LINK =
  "zephium-applet://pair?v=1&name=notes&base=https%3A%2F%2Fnotes.tail.ts.net&device=d&secret=s3cr3t";

const native = vi.hoisted(() => ({
  list: vi.fn(async (): Promise<AppletSummary[]> => []),
  pair: vi.fn(async (_link: string): Promise<AppletPairing> => ({ kind: "cancelled" })),
  syncNow: vi.fn(),
  remove: vi.fn(async (_name: string): Promise<AppletDone> => ({ kind: "done" })),
  connections: vi.fn(async (_name: string): Promise<AppletConnections> => ({
    kind: "list",
    connections: [],
  })),
  save: vi.fn(),
  removeConnection: vi.fn(),
}));

vi.mock("$shared/ipc/bindings", async () => {
  const { mockBindings } = await import("$shared/testing/bindings");
  return mockBindings({
    appletsList: native.list,
    appletPair: native.pair,
    appletSyncNow: native.syncNow,
    appletRemove: native.remove,
    appletConnectionsList: native.connections,
    appletConnectionSave: native.save,
    appletConnectionRemove: native.removeConnection,
  });
});

const connection = (overrides: Partial<AppletConnection> = {}): AppletConnection => ({
  name: "openai",
  base: "https://api.openai.com/v1",
  token_cap: 2_000_000,
  request_cap: 2_000,
  usage: null,
  ...overrides,
});

const lara = (overrides: Partial<AppletSummary> = {}): AppletSummary => ({
  name: "lara",
  server: "lara.tail.ts.net",
  last_sync_at: null,
  last_error: null,
  pending_entries: 0,
  pending_blobs: 0,
  syncing: false,
  ready: true,
  ...overrides,
});

beforeEach(() => {
  vi.clearAllMocks();
  native.list.mockResolvedValue([lara()]);
  native.connections.mockResolvedValue({ kind: "list", connections: [] });
});

afterEach(() => {
  vi.useRealTimers();
});

test("each applet's controls carry its name and are reached by keyboard", async () => {
  render(AppletsPage);
  const sync = page.getByRole("button", { name: "Sync lara now" });
  await expect.element(sync).toBeVisible();
  await expect.element(page.getByRole("heading", { name: "lara" })).toBeVisible();
  await expect.element(page.getByRole("button", { name: "Remove lara" })).toBeVisible();
  await expect.element(page.getByText("AI connections (0)")).toBeVisible();
  (sync.element() as HTMLElement).focus();
  await userEvent.tab();
  expect(document.activeElement?.textContent).toContain("Remove lara");
});

test("Sync now shows the fresh status, and a refusal says why beside the applet", async () => {
  native.syncNow.mockResolvedValueOnce({
    kind: "synced",
    applet: lara({ pending_entries: 2 }),
  } satisfies AppletSynced);
  render(AppletsPage);
  await page.getByRole("button", { name: "Sync lara now" }).click();
  expect(native.syncNow).toHaveBeenCalledWith("lara");
  await expect.element(page.getByText("2 changes wait to sync")).toBeVisible();
  native.syncNow.mockResolvedValueOnce({
    kind: "refused",
    message: "this applet is not added",
  } satisfies AppletSynced);
  await page.getByRole("button", { name: "Sync lara now" }).click();
  await expect.element(page.getByRole("alert")).toHaveTextContent("this applet is not added");
});

test("removing asks first, names what would be lost, and moves focus on", async () => {
  native.list.mockResolvedValue([lara({ pending_entries: 1 })]);
  render(AppletsPage);
  await page.getByRole("button", { name: "Remove lara" }).click();
  const confirm = page.getByRole("button", { name: "Remove lara" });
  await expect.element(confirm).toHaveFocus();
  await expect
    .element(confirm)
    .toHaveAccessibleDescription(/1 note or file on this Mac is not synced yet/u);
  await page.getByRole("button", { name: "Cancel" }).click();
  expect(native.remove).not.toHaveBeenCalled();
  await page.getByRole("button", { name: "Remove lara" }).click();
  native.list.mockResolvedValue([]);
  await page.getByRole("button", { name: "Remove lara" }).click();
  expect(native.remove).toHaveBeenCalledWith("lara");
  await expect.element(page.getByText("No applets yet.")).toBeVisible();
  await expect.element(page.getByRole("textbox", { name: "Applet pairing link" })).toHaveFocus();
});

test("a pasted link goes to native only when it is whole, and a refusal is read out", async () => {
  render(AppletsPage);
  const field = page.getByRole("textbox", { name: "Applet pairing link" });
  const add = page.getByRole("button", { name: "Add", exact: true });
  await expect.element(add).toBeDisabled();
  await field.fill("not a link");
  await expect.element(page.getByRole("alert")).toHaveTextContent("not an applet pairing link");
  await expect.element(field).toHaveAttribute("aria-invalid", "true");
  await field.fill(LINK);
  native.pair.mockResolvedValueOnce({
    kind: "refused",
    message: "the server must be on Tailscale",
  });
  await add.click();
  expect(native.pair).toHaveBeenCalledWith(LINK);
  await expect
    .element(page.getByRole("alert"))
    .toHaveTextContent("the server must be on Tailscale");
  native.pair.mockResolvedValueOnce({ kind: "paired", message: "Added notes" });
  native.list.mockResolvedValue([lara(), lara({ name: "notes" })]);
  await add.click();
  await expect.element(page.getByRole("button", { name: "Sync notes now" })).toBeVisible();
  await expect.element(field).toHaveValue("");
});

test("a connection's key is never shown, and leaving it empty keeps the present one", async () => {
  native.connections.mockResolvedValue({
    kind: "list",
    connections: [connection()],
  });
  native.save.mockResolvedValue({
    kind: "list",
    connections: [connection({ base: "https://api.example.com/v1" })],
  } satisfies AppletConnections);
  render(AppletsPage);
  await page.getByText("AI connections (1)").click();
  await page.getByRole("button", { name: "Edit openai" }).click();
  const base = page.getByRole("textbox", { name: "Address" });
  await expect.element(base).toHaveFocus();
  await expect.element(page.getByLabelText("API key", { exact: true })).toHaveValue("");
  await base.fill("https://api.example.com/v1");
  await page.getByRole("button", { name: "Save" }).click();
  expect(native.save).toHaveBeenCalledWith(
    "lara",
    "openai",
    "https://api.example.com/v1",
    null,
    2_000_000,
    2_000,
  );
  await expect.element(page.getByText("https://api.example.com/v1")).toBeVisible();
  await expect.element(page.getByRole("button", { name: "Edit openai" })).toHaveFocus();
});

test("a refused connection keeps the form open and says why", async () => {
  native.save.mockResolvedValue({
    kind: "refused",
    message: "the address must be https",
  } satisfies AppletConnections);
  render(AppletsPage);
  await page.getByText("AI connections (0)").click();
  await page.getByRole("button", { name: "Add an AI connection" }).click();
  await expect.element(page.getByRole("textbox", { name: "Name" })).toHaveFocus();
  await page.getByRole("textbox", { name: "Name" }).fill("openai");
  await page.getByRole("textbox", { name: "Address" }).fill("https://api.openai.com/v1");
  await page.getByLabelText("API key", { exact: true }).fill("sk-test");
  await page.getByRole("button", { name: "Add connection" }).click();
  await expect.element(page.getByRole("alert")).toHaveTextContent("the address must be https");
  await expect.element(page.getByLabelText("API key", { exact: true })).toHaveValue("");
});

test("each connection shows today's use against its caps, and the caps can be set", async () => {
  native.connections.mockResolvedValue({
    kind: "list",
    connections: [
      connection({
        request_cap: 0,
        usage: {
          tokens_today: 2_000_000,
          requests_today: 12,
          token_cap: 2_000_000,
          request_cap: 0,
          resets_at: 1_700_000_000_000,
        },
      }),
    ],
  });
  native.save.mockResolvedValue({
    kind: "list",
    connections: [connection({ token_cap: 500_000, request_cap: 100 })],
  } satisfies AppletConnections);
  render(AppletsPage);
  await page.getByText("AI connections (1)").click();
  await expect
    .element(page.getByText("Today: 2,000,000 of 2,000,000 tokens, 12 of no cap requests."))
    .toBeVisible();
  await expect
    .element(page.getByText("A daily cap is reached. Requests start again at midnight."))
    .toBeVisible();
  await expect
    .element(
      page.getByText("No request cap: this connection may make any number of requests a day."),
    )
    .toBeVisible();

  await page.getByRole("button", { name: "Edit openai" }).click();
  const tokens = page.getByRole("textbox", { name: "Tokens a day" });
  const requests = page.getByRole("textbox", { name: "Requests a day" });
  await expect.element(tokens).toHaveValue("2000000");
  await expect.element(requests).toHaveValue("0");
  await tokens.fill("lots");
  await expect.element(tokens).toHaveAttribute("aria-invalid", "true");
  await expect.element(page.getByRole("button", { name: "Save" })).toBeDisabled();
  await tokens.fill("500,000");
  await requests.fill("100");
  // Every id a cap field names for its description is on the page.
  for (const field of [tokens, requests]) {
    const ids = (field.element().getAttribute("aria-describedby") ?? "").split(" ");
    expect(ids.length).toBeGreaterThan(0);
    for (const id of ids) expect(document.getElementById(id), id).not.toBeNull();
  }
  await page.getByRole("button", { name: "Save" }).click();
  expect(native.save).toHaveBeenCalledWith(
    "lara",
    "openai",
    "https://api.openai.com/v1",
    null,
    500_000,
    100,
  );
});
