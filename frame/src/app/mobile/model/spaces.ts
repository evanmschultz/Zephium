import {
  Airplane01Icon,
  Book02Icon,
  Briefcase01Icon,
  BulbIcon,
  Camera01Icon,
  CodeIcon,
  Coffee01Icon,
  Dumbbell01Icon,
  FavouriteIcon,
  GameController01Icon,
  Globe02Icon,
  Home01Icon,
  Leaf01Icon,
  Moon02Icon,
  Mortarboard01Icon,
  MusicNote01Icon,
  PaintBoardIcon,
  Rocket01Icon,
  ShoppingBag01Icon,
  StarIcon,
} from "@hugeicons/core-free-icons";
import type { IconSvgElement } from "@hugeicons/svelte";
import { copy } from "../copy";
import { isAppletUrl } from "./applets";
import type {
  DeleteWarning,
  DeviceTabs,
  LibraryState,
  RemoteTab,
  SpaceLook,
  SpaceView,
  Tab,
} from "../ipc";

/*
 * Spaces as the chrome draws them, as plain data: which tabs a space shows,
 * which of another device's tabs belong to it, a space's mark, and the words
 * of a delete's confirm. Native owns every rule; this only reads its state.
 */

/** The Mac's curated space symbols, in the order it stores their index. */
export const SPACE_SYMBOLS: readonly IconSvgElement[] = [
  Globe02Icon,
  Briefcase01Icon,
  Home01Icon,
  CodeIcon,
  PaintBoardIcon,
  Book02Icon,
  Mortarboard01Icon,
  MusicNote01Icon,
  Camera01Icon,
  GameController01Icon,
  Coffee01Icon,
  Leaf01Icon,
  FavouriteIcon,
  StarIcon,
  Rocket01Icon,
  Airplane01Icon,
  ShoppingBag01Icon,
  Dumbbell01Icon,
  BulbIcon,
  Moon02Icon,
];

/** Hues a space can wear, shared with the Mac's profile colours; 0 is none. */
export const SPACE_COLORS = 10;

/** A space's hue, 0 when it has none or one this build does not know. */
export function hueOf(look: SpaceLook): number {
  const color = look.color ?? 0;
  return Number.isInteger(color) && color > 0 && color < SPACE_COLORS ? color : 0;
}

/** What marks a space: its symbol, its emoji, or the first letter of its name. */
export function markOf(
  space: Pick<SpaceView, "name" | "look">,
): { symbol: IconSvgElement } | { text: string } {
  const icon = space.look.icon;
  if (icon && "symbol" in icon) return { symbol: SPACE_SYMBOLS[icon.symbol] ?? SPACE_SYMBOLS[0]! };
  if (icon && "emoji" in icon) return { text: icon.emoji };
  const first = [...space.name.trim()][0];
  return { text: first ? first.toUpperCase() : "·" };
}

/** Whether two looks are the same: what the editor compares before it saves. */
export function sameLook(a: SpaceLook, b: SpaceLook): boolean {
  return JSON.stringify(normal(a)) === JSON.stringify(normal(b));
}

function normal(look: SpaceLook): SpaceLook {
  return { icon: look.icon ?? null, color: look.color ?? 0, theme: look.theme ?? null };
}

/** The space tab `id` shows in: its own, else the space shown. */
export function spaceOfTab(library: LibraryState, id: string): string | null {
  return library.tabSpaces[id] ?? library.currentSpaceId;
}

/** This device's tabs that browse: every tab but the applets', which sit beside the spaces. */
export function browsingTabs(tabs: readonly Tab[]): Tab[] {
  return tabs.filter((tab) => !isAppletUrl(tab.url));
}

/** This device's tabs in a space, in order; every tab while there is no space. Never an applet's. */
export function tabsInSpace(
  tabs: readonly Tab[],
  library: LibraryState,
  space: string | null,
): Tab[] {
  const browsing = browsingTabs(tabs);
  if (space === null) return browsing;
  return browsing.filter((tab) => spaceOfTab(library, tab.id) === space);
}

/** A space's tabs that show as tabs: not those its Essentials and kept pages show. */
export function openTabsInSpace(
  tabs: readonly Tab[],
  library: LibraryState,
  space: string | null,
): Tab[] {
  return tabsInSpace(tabs, library, space).filter((tab) => !library.tabItems[tab.id]);
}

/**
 * Another device's tabs in a space. A device that puts its tabs in shared
 * spaces shows only the space's own, and a tab whose space is gone or not
 * named shows in the first space; a device that names no shared space at
 * all (an older build) shows every tab in every space.
 */
/** Another device's tabs listed before "Show all", as on the Mac. */
export const FIRST_REMOTE_TABS = 5;

export function remoteTabsIn(
  device: DeviceTabs,
  library: LibraryState,
  space: string | null,
): RemoteTab[] {
  const known = new Set(library.spaces.map((each) => each.id));
  const first = library.spaces[0]?.id ?? null;
  const placed = device.tabs.some((tab) => !!tab.spaceId && known.has(tab.spaceId));
  if (!placed || space === null) return device.tabs;
  return device.tabs.filter(
    (tab) => (tab.spaceId && known.has(tab.spaceId) ? tab.spaceId : first) === space,
  );
}

/** When a device was last heard of: the Mac's tabs are as old as the last exchange. */
export function seenAt(device: DeviceTabs, library: LibraryState): number | null {
  return device.lastSeen ?? library.sync.lastExchangeAt ?? null;
}

/** Whether a delete asks first: when it spreads, when it is refused, or when a space takes pages or tabs with it. */
export function asksToConfirm(warning: DeleteWarning): boolean {
  if (warning.refusal || warning.spreads) return true;
  return warning.target.kind === "space" && (warning.items > 0 || warning.tabsHere > 0);
}

/** The words of a delete's confirm; `confirm` is null when the delete is refused. */
export function deleteWording(warning: DeleteWarning): {
  title: string;
  lines: string[];
  confirm: string | null;
} {
  const target = warning.target;
  if (target.kind === "space") {
    if (warning.refusal === "lastSpace")
      return { title: copy.cannotDelete(target.name), lines: [copy.lastSpace], confirm: null };
    if (warning.refusal === "notEmpty")
      return {
        title: copy.cannotDelete(target.name),
        lines: [copy.notEmpty(warning.items, warning.tabsHere)],
        confirm: null,
      };
    const lines: string[] = [];
    if (warning.spreads) lines.push(copy.spreadsTo(warning.devices));
    const contents = copy.spaceContents(warning.items, warning.tabsHere);
    if (contents) lines.push(contents);
    if (warning.spreads) lines.push(copy.restoreHint(warning.restoreDays));
    return { title: copy.deleteSpaceTitle(target.name), lines, confirm: copy.deleteSpace };
  }
  const name = target.title.trim() || target.url;
  const lines: string[] = [];
  if (warning.spreads) {
    lines.push(copy.spreadsTo(warning.devices));
    lines.push(copy.restoreHint(warning.restoreDays));
  }
  return { title: copy.removeItemTitle(name, target.shelf), lines, confirm: copy.remove };
}
