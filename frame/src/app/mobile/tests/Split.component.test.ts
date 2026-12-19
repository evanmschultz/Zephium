import { afterEach, expect, test } from "vitest";
import { render } from "vitest-browser-svelte";
import { page, userEvent } from "vitest/browser";
import "../mobile.css";
import { MobileController } from "../controller.svelte";
import { copy } from "../copy";
import { createMockTransport } from "../mock";
import MobileApp from "../MobileApp.svelte";

// Two panes side by side on iPad, in WebKit: "Open beside" in a tab's menu
// and an applet's, "Close split", by keyboard and by name. An iPhone offers
// neither. Native draws the panes, the divider and the focus ring.

let dispose: (() => void) | null = null;
afterEach(() => {
  dispose?.();
  dispose = null;
});

async function chrome(device: "iPad" | "iPhone") {
  const wide = device === "iPad";
  await page.viewport(wide ? 1180 : 390, wide ? 820 : 844);
  const transport = createMockTransport({ paired: true, device });
  const app = new MobileController(transport);
  await app.start();
  dispose = () => app.dispose();
  await app.setNavigation(true);
  await render(MobileApp, { app, transport });
  return { app, transport };
}

const items = () =>
  [...document.querySelectorAll<HTMLElement>("[role='menuitem']")].map((item) =>
    item.textContent?.trim(),
  );

test("iPad sidebar: a tab's menu opens it beside the tab in front, then Close split", async () => {
  const { app } = await chrome("iPad");
  const rows = () => [...document.querySelectorAll<HTMLElement>(".sidebar button.open")];
  const [first, second] = app.openTabs;
  // The tab in front has nothing to go beside.
  rows()[0]!.focus();
  await userEvent.keyboard("{Shift>}{F10}{/Shift}");
  await expect.element(page.getByRole("menu")).toBeVisible();
  expect(items()).not.toContain(copy.openBeside);
  await userEvent.keyboard("{Escape}");
  rows()[1]!.focus();
  await userEvent.keyboard("{Shift>}{F10}{/Shift}");
  const beside = page.getByRole("menuitem", { name: copy.openBeside });
  await expect.element(beside).toBeVisible();
  // Its layout size: the menu's opening scale shrinks what the screen shows.
  expect((beside.element() as HTMLElement).offsetHeight).toBeGreaterThanOrEqual(44);
  await beside.click();
  await expect.poll(() => app.split).toEqual({ left: first!.id, right: second!.id, shown: true });
  expect(app.activeTab?.id).toBe(second!.id);
  // Either pane's menu closes the split.
  rows()[0]!.focus();
  await userEvent.keyboard("{Shift>}{F10}{/Shift}");
  await page.getByRole("menuitem", { name: copy.closeSplit }).click();
  await expect.poll(() => app.split).toBeNull();
});

test("iPad switcher: an applet's menu opens it beside the page in front, as a pane", async () => {
  const { app } = await chrome("iPad");
  const group = page
    .getByRole("complementary", { name: copy.sidebar })
    .getByRole("navigation", { name: copy.applets });
  const lara = group.getByRole("button", { name: "lara", exact: true });
  await expect.element(lara).toHaveAttribute("aria-haspopup", "menu");
  (lara.element() as HTMLElement).focus();
  await userEvent.keyboard("{Shift>}{F10}{/Shift}");
  await expect.element(page.getByRole("menu", { name: copy.appletActions("lara") })).toBeVisible();
  expect(items()).toEqual([copy.appletOpen("lara"), copy.openAppletBeside("lara")]);
  await page.getByRole("menuitem", { name: copy.openAppletBeside("lara") }).click();
  await expect.poll(() => app.split?.shown).toBe(true);
  // A pane, not the whole screen: the bars stay, no Back button.
  expect(app.frontApplet).toBeNull();
  expect(document.querySelector(".mobile")?.getAttribute("data-bars")).toBe("true");
});

test("an iPhone offers no Open beside", async () => {
  const { app } = await chrome("iPhone");
  app.open("tabs");
  await expect.element(page.getByRole("dialog")).toBeVisible();
  const cards = [...document.querySelectorAll<HTMLElement>(".grid button.open")];
  cards[1]!.focus();
  await userEvent.keyboard("{Shift>}{F10}{/Shift}");
  await expect.element(page.getByRole("menu")).toBeVisible();
  expect(items()).not.toContain(copy.openBeside);
  await userEvent.keyboard("{Escape}");
  const lara = page
    .getByRole("dialog")
    .getByRole("navigation", { name: copy.applets })
    .getByRole("button", { name: "lara", exact: true });
  expect(lara.element().getAttribute("aria-haspopup")).toBeNull();
});
