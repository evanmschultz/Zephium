import { afterEach, expect, test } from "vitest";
import { render } from "vitest-browser-svelte";
import { page, userEvent } from "vitest/browser";
import "../mobile.css";
import { MobileController } from "../controller.svelte";
import { createMockTransport } from "../mock";
import MobileApp from "../MobileApp.svelte";

// The chrome with a hardware keyboard alone, in WebKit: Tab reaches every
// control, the arrow keys walk the tab list, a tab's actions open from the
// keyboard, and Escape closes what is open.

let dispose: (() => void) | null = null;
afterEach(() => {
  dispose?.();
  dispose = null;
});

async function wideChrome() {
  await page.viewport(1180, 820);
  const transport = createMockTransport();
  const app = new MobileController(transport);
  await app.start();
  dispose = () => app.dispose();
  // The bars show, as after the floating button or a shortcut.
  await app.setNavigation(true);
  const screen = await render(MobileApp, { app, transport });
  return { app, transport, screen };
}

const focused = () => document.activeElement as HTMLElement | null;
const name = (element: HTMLElement | null) =>
  element?.getAttribute("aria-label") ?? element?.textContent?.trim() ?? "";

test("Tab reaches every sidebar control in order and goes round", async () => {
  await wideChrome();
  const controls = [
    ...document.querySelectorAll<HTMLElement>(".sidebar button:not(:disabled)"),
  ].filter((button) => button.tabIndex >= 0);
  expect(controls.length).toBeGreaterThan(8);
  const seen: string[] = [];
  for (let step = 0; step < controls.length; step += 1) {
    await userEvent.keyboard("{Tab}");
    seen.push(name(focused()));
    expect(focused()?.matches(":focus-visible"), name(focused())).toBe(true);
  }
  expect(seen).toEqual(controls.map(name));
  // Past the last control it comes round to the first.
  await userEvent.keyboard("{Tab}");
  expect(focused()).toBe(controls[0]);
  await userEvent.keyboard("{Shift>}{Tab}{/Shift}");
  expect(focused()).toBe(controls.at(-1));
});

test("the arrow keys, Home and End walk the tab list; Return opens a tab", async () => {
  const { app, transport } = await wideChrome();
  const tabs = [...document.querySelectorAll<HTMLElement>(".sidebar button.open")];
  expect(tabs).toHaveLength(app.state.tabs.length);
  tabs[0]!.focus();
  await userEvent.keyboard("{ArrowDown}");
  expect(focused()).toBe(tabs[1]);
  await userEvent.keyboard("{End}");
  expect(focused()).toBe(tabs.at(-1));
  await userEvent.keyboard("{ArrowDown}");
  expect(focused()).toBe(tabs.at(-1));
  await userEvent.keyboard("{Home}");
  expect(focused()).toBe(tabs[0]);
  await userEvent.keyboard("{ArrowDown}{Enter}");
  await expect.poll(() => transport.calls.at(-1)?.command).toBe("tab_activate");
  expect(transport.calls.at(-1)?.args).toEqual({ id: app.state.tabs[1]!.id });
});

test("Shift-F10 opens a tab's actions; arrows move, Escape closes and returns", async () => {
  const { app, transport } = await wideChrome();
  const first = document.querySelector<HTMLElement>(".sidebar button.open")!;
  first.focus();
  await userEvent.keyboard("{Shift>}{F10}{/Shift}");
  const menu = page.getByRole("menu");
  await expect.element(menu).toBeVisible();
  const items = [...document.querySelectorAll<HTMLElement>("[role='menuitem']")];
  expect(items.map(name)).toEqual([
    "Duplicate tab",
    "Copy link",
    "Add to Essentials",
    `Close ${app.state.tabs[0]!.title || "New tab"}`,
  ]);
  expect(focused()).toBe(items[0]);
  await userEvent.keyboard("{ArrowDown}");
  expect(focused()).toBe(items[1]);
  await userEvent.keyboard("{ArrowUp}{ArrowUp}");
  expect(focused()).toBe(items.at(-1));
  await userEvent.keyboard("{Escape}");
  await expect.element(menu).not.toBeInTheDocument();
  expect(focused()).toBe(first);
  // The menu stays inside the sidebar, never under a page view.
  first.focus();
  await userEvent.keyboard("{Shift>}{F10}{/Shift}");
  const box = document.querySelector<HTMLElement>(".tab-menu")!.getBoundingClientRect();
  const side = document.querySelector<HTMLElement>(".sidebar")!.getBoundingClientRect();
  expect(box.left).toBeGreaterThanOrEqual(side.left);
  expect(box.right).toBeLessThanOrEqual(side.right);
  // Return runs the focused item: Duplicate tab.
  await userEvent.keyboard("{Enter}");
  await expect.poll(() => transport.calls.at(-1)?.command).toBe("tab_open");
  // Tab closes the menu rather than leave it open behind the focus.
  first.focus();
  await userEvent.keyboard("{Shift>}{F10}{/Shift}");
  await expect.element(page.getByRole("menu")).toBeVisible();
  await userEvent.keyboard("{Tab}");
  await expect.element(page.getByRole("menu")).not.toBeInTheDocument();
});

test("a secondary click on a tab opens its actions", async () => {
  const { app } = await wideChrome();
  const second = document.querySelectorAll<HTMLElement>(".sidebar button.open")[1]!;
  await userEvent.click(second, { button: "right" });
  await expect.element(page.getByRole("menu")).toBeVisible();
  expect(page.getByRole("menu").element().getAttribute("aria-label")).toBe(
    `Actions for ${app.state.tabs[1]!.title || "New tab"}`,
  );
});

test("Escape closes a sheet, and Tab stays inside it", async () => {
  const { app } = await wideChrome();
  app.open("settings");
  const dialog = page.getByRole("dialog");
  await expect.element(dialog).toBeVisible();
  const panel = document.querySelector<HTMLElement>(".sheet-host .sheet")!;
  for (let step = 0; step < 30; step += 1) {
    await userEvent.keyboard("{Tab}");
    expect(panel.contains(focused()), name(focused())).toBe(true);
  }
  await userEvent.keyboard("{Escape}");
  await expect.element(dialog).not.toBeInTheDocument();
  expect(app.sheet).toBeNull();
});
