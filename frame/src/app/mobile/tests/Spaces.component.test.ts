import { afterEach, expect, test } from "vitest";
import { render } from "vitest-browser-svelte";
import { page, userEvent } from "vitest/browser";
import "../mobile.css";
import { MobileController } from "../controller.svelte";
import { copy } from "../copy";
import { createMockTransport } from "../mock";
import MobileApp from "../MobileApp.svelte";

// Spaces in the chrome, in WebKit: the iPad sidebar and the iPhone tab grid
// with the space switcher, Essentials, other devices' tabs, the delete
// warning, and Settings › Sync, by touch, keyboard and their names.

let dispose: (() => void) | null = null;
afterEach(() => {
  dispose?.();
  dispose = null;
});

async function chrome(options: { wide: boolean; paired: boolean }) {
  await page.viewport(options.wide ? 1180 : 390, options.wide ? 820 : 844);
  const transport = createMockTransport({ paired: options.paired });
  const app = new MobileController(transport);
  await app.start();
  dispose = () => app.dispose();
  await app.setNavigation(true);
  const screen = await render(MobileApp, { app, transport });
  return { app, transport, screen };
}

const focused = () => document.activeElement as HTMLElement | null;
const lastCommand = (transport: ReturnType<typeof createMockTransport>) =>
  transport.calls.at(-1)?.args as { command?: { kind: string } } | undefined;

test("the iPad sidebar: spaces, Essentials, kept pages, this iPad's tabs, then the devices", async () => {
  const { app } = await chrome({ wide: true, paired: true });
  const sidebar = page.getByRole("complementary", { name: copy.sidebar });
  await expect.element(sidebar.getByRole("navigation", { name: copy.spaces })).toBeVisible();
  const work = sidebar.getByRole("button", { name: "Work", exact: true });
  await expect.element(work).toHaveAttribute("aria-current", "true");
  await expect.element(sidebar.getByRole("button", { name: "Proton Mail" })).toBeVisible();
  await expect.element(sidebar.getByRole("heading", { name: copy.kept })).toBeVisible();
  await expect.element(sidebar.getByRole("heading", { name: copy.devices })).toBeVisible();
  // The Mac first, its tabs in this space only.
  const mac = sidebar.getByRole("button", { name: /^MacBook Pro/ });
  await expect.element(mac).toHaveAttribute("aria-expanded", "true");
  await expect
    .element(
      sidebar.getByRole("button", { name: copy.openOnDevice("tauri - Rust", "MacBook Pro") }),
    )
    .toBeVisible();
  await expect
    .element(sidebar.getByRole("button", { name: copy.openOnDevice("BBC Food", "MacBook Pro") }))
    .not.toBeInTheDocument();
  // "On your Mac" is gone; the foot is Private, History, Settings.
  await expect
    .element(sidebar.getByRole("button", { name: "On your Mac" }))
    .not.toBeInTheDocument();
  // Every new control is a 44-point target.
  for (const button of document.querySelectorAll<HTMLElement>(
    ".sidebar .switcher button, .sidebar .items button, .sidebar .devices button",
  )) {
    const box = button.getBoundingClientRect();
    expect(box.height, button.getAttribute("aria-label") ?? "").toBeGreaterThanOrEqual(44);
    expect(box.width, button.getAttribute("aria-label") ?? "").toBeGreaterThanOrEqual(44);
  }
  // Another space: its own tabs, and the devices' tabs in it.
  await sidebar.getByRole("button", { name: "Home", exact: true }).click();
  await expect
    .element(sidebar.getByRole("button", { name: "Home", exact: true }))
    .toHaveAttribute("aria-current", "true");
  expect(app.activeTab).toBeNull();
  await expect
    .element(sidebar.getByRole("button", { name: copy.openOnDevice("BBC Food", "MacBook Pro") }))
    .toBeVisible();
  await expect
    .element(sidebar.getByRole("button", { name: copy.openOnDevice("Kite - Wikipedia", "iPad") }))
    .toBeVisible();
  // The start page shows the space's Essentials.
  await expect
    .element(page.getByRole("main").getByRole("button", { name: "The New York Times" }))
    .toBeVisible();
});

test("a device folds away, and its tab opens here in the space shown", async () => {
  const { app, transport } = await chrome({ wide: true, paired: true });
  const sidebar = page.getByRole("complementary", { name: copy.sidebar });
  const mac = sidebar.getByRole("button", { name: /^MacBook Pro/ });
  await mac.click();
  await expect.element(mac).toHaveAttribute("aria-expanded", "false");
  await mac.click();
  await sidebar
    .getByRole("button", { name: copy.openOnDevice("tauri - Rust", "MacBook Pro") })
    .click();
  await expect.poll(() => lastCommand(transport)?.command?.kind).toBe("openRemoteTab");
  expect(app.activeTab?.url).toBe("https://docs.rs/tauri/latest/tauri/");
});

test("a device lists five tabs, then Show all", async () => {
  const { transport } = await chrome({ wide: true, paired: true });
  transport.remote((library) => {
    const mac = library.devices.find((device) => device.name === "MacBook Pro")!;
    for (let n = 0; n < 6; n += 1)
      mac.tabs.push({
        url: `https://more.example/${n}`,
        title: `More ${n}`,
        spaceId: "space-work",
        active: false,
      });
  });
  const sidebar = page.getByRole("complementary", { name: copy.sidebar });
  const list = sidebar.getByRole("list", { name: "MacBook Pro" });
  const tabRows = () => list.getByRole("button", { name: /, open on MacBook Pro$/ }).elements();
  await expect.poll(() => tabRows().length).toBe(5);
  const more = sidebar.getByRole("button", { name: copy.showAllTabs(8, "MacBook Pro") });
  await expect.element(more).toHaveAttribute("aria-expanded", "false");
  (more.element() as HTMLElement).focus();
  await userEvent.keyboard("{Enter}");
  await expect.poll(() => tabRows().length).toBe(8);
  const fewer = sidebar.getByRole("button", { name: copy.showFewerTabs("MacBook Pro") });
  await expect.element(fewer).toHaveAttribute("aria-expanded", "true");
  expect(fewer.element().getBoundingClientRect().height).toBeGreaterThanOrEqual(44);
  await fewer.click();
  await expect.poll(() => tabRows().length).toBe(5);
});

test("the arrow keys walk the spaces; Return switches", async () => {
  const { app } = await chrome({ wide: true, paired: true });
  const strip = [
    ...document.querySelectorAll<HTMLElement>(
      `.sidebar nav[aria-label="${copy.spaces}"] .strip button`,
    ),
  ];
  expect(strip.map((button) => button.getAttribute("aria-label"))).toEqual([
    "Work",
    "Home",
    copy.newSpace,
  ]);
  strip[0]!.focus();
  await userEvent.keyboard("{ArrowRight}");
  expect(focused()).toBe(strip[1]);
  await userEvent.keyboard("{End}");
  expect(focused()).toBe(strip[2]);
  await userEvent.keyboard("{ArrowLeft}{Enter}");
  await expect.poll(() => app.currentSpace?.name).toBe("Home");
});

test("an Essential's actions; Remove warns that it goes from every linked device", async () => {
  const { app } = await chrome({ wide: true, paired: true });
  const tile = document.querySelector<HTMLElement>(".sidebar .items[data-layout='tiles'] button")!;
  tile.focus();
  await userEvent.keyboard("{Shift>}{F10}{/Shift}");
  const menu = page.getByRole("menu");
  await expect.element(menu).toBeVisible();
  expect(
    [...document.querySelectorAll<HTMLElement>("[role='menuitem']")].map((item) =>
      item.textContent?.trim(),
    ),
  ).toEqual([copy.open, copy.moveToSpace, copy.remove]);
  await page.getByRole("menuitem", { name: copy.remove }).click();
  const dialog = page.getByRole("alertdialog");
  await expect.element(dialog).toBeVisible();
  await expect
    .element(dialog)
    .toHaveAccessibleDescription(
      `${copy.spreadsTo(["MacBook Pro", "iPad"])} ${copy.restoreHint(30)}`,
    );
  // The focus starts on Cancel, the safe answer.
  expect(focused()?.textContent?.trim()).toBe(copy.cancel);
  await page.getByRole("button", { name: copy.remove, exact: true }).click();
  await expect.element(dialog).not.toBeInTheDocument();
  expect(app.currentSpace?.essentials.map((item) => item.title)).not.toContain("Proton Mail");
});

test("the iPhone tab grid: the space switcher, This iPhone or Devices, and History", async () => {
  const { app } = await chrome({ wide: false, paired: true });
  app.open("tabs");
  const dialog = page.getByRole("dialog");
  await expect.element(dialog.getByRole("navigation", { name: copy.spaces })).toBeVisible();
  const here = dialog.getByRole("radio", { name: copy.thisDevice(null) });
  await expect.element(here).toBeChecked();
  await expect.element(dialog.getByRole("button", { name: "Proton Mail" })).toBeVisible();
  await dialog.getByRole("radio", { name: copy.devices }).click();
  await expect.element(dialog.getByRole("button", { name: /^MacBook Pro/ })).toBeVisible();
  await dialog.getByRole("button", { name: copy.history }).click();
  await expect.poll(() => app.sheet).toBe("history");
});

for (const wide of [false, true]) {
  test(`the switcher's Applets group on ${wide ? "an iPad" : "a phone"}: named 44-point buttons after the spaces, arrow keys, takeover`, async () => {
    const { app, transport } = await chrome({ wide, paired: true });
    await transport.invoke("applet_pair", {
      link: "zephium-applet://pair?name=notes&base=https%3A%2F%2Fm.ts.net&secret=s",
    });
    if (!wide) app.open("tabs");
    const scope = wide
      ? page.getByRole("complementary", { name: copy.sidebar })
      : page.getByRole("dialog");
    const group = scope.getByRole("navigation", { name: copy.applets });
    await expect.element(group).toBeVisible();
    // After the spaces, in reading order.
    const navs = [...scope.element().querySelectorAll<HTMLElement>(".switcher nav")];
    expect(navs.map((nav) => nav.getAttribute("aria-label"))).toEqual([copy.spaces, copy.applets]);
    const lara = group.getByRole("button", { name: "lara", exact: true });
    const notes = group.getByRole("button", { name: "notes", exact: true });
    for (const button of [lara, notes]) {
      const box = button.element().getBoundingClientRect();
      expect(box.width).toBeGreaterThanOrEqual(44);
      expect(box.height).toBeGreaterThanOrEqual(44);
    }
    // The same roving as the spaces, inside the group.
    (lara.element() as HTMLElement).focus();
    await userEvent.keyboard("{ArrowRight}");
    expect(focused()?.getAttribute("aria-label")).toBe("notes");
    await userEvent.keyboard("{Home}");
    expect(focused()?.getAttribute("aria-label")).toBe("lara");
    // Opening one takes the whole screen: no bars, no sheet, its tab in no space.
    const tabs = app.spaceTabs.length;
    await userEvent.keyboard("{Enter}");
    await expect.poll(() => app.frontApplet).toBe("lara");
    expect(app.sheet).toBeNull();
    expect(app.spaceTabs).toHaveLength(tabs);
    await expect
      .element(page.getByRole("navigation", { name: copy.applets }))
      .not.toBeInTheDocument();
    expect(document.querySelector(".mobile")?.getAttribute("data-bars")).toBe("false");
    // Back in the switcher, the applet in front is marked.
    app.open("tabs");
    await expect
      .element(page.getByRole("dialog").getByRole("button", { name: "lara", exact: true }))
      .toHaveAttribute("aria-current", "true");
  });
}

test("a tab card's long press keeps it as an Essential or moves it", async () => {
  const { app } = await chrome({ wide: false, paired: true });
  app.open("tabs");
  await expect.element(page.getByRole("dialog")).toBeVisible();
  const card = document.querySelector<HTMLElement>(".grid button.open")!;
  card.focus();
  await userEvent.keyboard("{Shift>}{F10}{/Shift}");
  await expect.element(page.getByRole("menuitem", { name: copy.addToEssentials })).toBeVisible();
  await page.getByRole("menuitem", { name: copy.moveToSpace }).click();
  await expect.poll(() => app.sheet).toBe("move");
  await page.getByRole("button", { name: "Home" }).click();
  await expect.poll(() => app.currentSpace?.name).toBe("Home");
});

test("unlinked: one space of its own, and the devices say how to link", async () => {
  const { app } = await chrome({ wide: true, paired: false });
  const sidebar = page.getByRole("complementary", { name: copy.sidebar });
  await expect
    .element(sidebar.getByRole("button", { name: "Personal", exact: true }))
    .toBeVisible();
  await expect.element(sidebar.getByText(copy.linkFirst)).toBeVisible();
  await sidebar.getByRole("button", { name: copy.linkInSettings }).click();
  await expect.poll(() => app.sheet).toBe("settings");
});

test("Settings › Sync: careful deletes, and a restore moves the focus to the next row", async () => {
  const { app, transport } = await chrome({ wide: true, paired: true });
  transport.remote((library) =>
    library.trash.push({
      id: 2,
      removedAt: 1,
      by: "iPad",
      kind: "space",
      name: "Trips",
      spaceName: "Trips",
      count: 3,
    }),
  );
  app.open("settings");
  const dialog = page.getByRole("dialog");
  const careful = dialog.getByRole("switch", { name: copy.careful });
  await expect.element(careful).not.toBeChecked();
  await careful.click();
  await expect.element(careful).toBeChecked();
  const list = dialog.getByRole("list", { name: copy.recentlyRemoved });
  await expect.element(list).toBeVisible();
  await list.getByRole("button", { name: copy.restoreNamed("Team wiki") }).click();
  await expect
    .element(list.getByRole("button", { name: copy.restoreNamed("Team wiki") }))
    .not.toBeInTheDocument();
  await expect.poll(() => focused()?.getAttribute("aria-label")).toBe(copy.restoreNamed("Trips"));
  await expect.element(dialog.getByText("On your Mac", { exact: true })).not.toBeInTheDocument();
});

test("the space editor makes a space by keyboard, and Escape goes back to the tab grid", async () => {
  const { app } = await chrome({ wide: false, paired: true });
  app.open("tabs");
  await page.getByRole("button", { name: copy.newSpace }).click();
  const editor = page.getByRole("dialog", { name: copy.newSpaceTitle });
  await expect.element(editor).toBeVisible();
  expect(focused()?.tagName).toBe("INPUT");
  await userEvent.keyboard("Trips");
  await editor.getByRole("button", { name: copy.colorN(3) }).click();
  await expect
    .element(editor.getByRole("button", { name: copy.colorN(3) }))
    .toHaveAttribute("aria-pressed", "true");
  await editor.getByRole("button", { name: copy.create }).click();
  await expect.poll(() => app.currentSpace?.name).toBe("Trips");
  expect(app.sheet).toBe("tabs");
  app.editSpace(app.currentSpace!.id);
  await expect.element(page.getByRole("dialog", { name: copy.editSpaceTitle })).toBeVisible();
  await userEvent.keyboard("{Escape}");
  await expect.poll(() => app.sheet).toBe("tabs");
});
