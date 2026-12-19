import { tick } from "svelte";
import { commands, type AppletSideView, type AppletSummary } from "$shared/ipc/bindings";
import { IS_MAC } from "$shared/platform";
import { appletCopy } from "./copy";
import { wholeRect } from "./rect";

/*
 * Which applet holds the window, as the chrome draws it. Native owns the
 * truth: the applet view, the stage that takes pages off the screen, and
 * the stage kept for the next launch. The chrome asks to open and leave,
 * and draws the band only once native says the applet shows.
 *
 * Beside the pages, native also says where the applet's strip stands after
 * each layout that moves it (`SIDE_EVENT`); the chrome draws the applet's
 * bar and the divider there, and the rest of the chrome stays usable.
 */

/** How often the list is read again while nothing else asks for it. */
const REFRESH_MS = 30_000;
/** The UI command native sends whenever an applet leaves the window. */
export const LEFT = "applet.left";
/** The event native sends when the applet beside the pages moves. */
export const SIDE_EVENT = "zephium:applet-side";

let applets = $state.raw<AppletSummary[]>([]);
let shown = $state<string | null>(null);
let opening = $state<string | null>(null);
let notice = $state("");
/** The shown applet stands beside the pages, at the right edge when true; null: the whole window. */
let beside = $state<boolean | null>(null);
/** Where native last laid the applet beside the pages out. */
let side = $state.raw<AppletSideView | null>(null);
let band: HTMLElement | null = null;
let returnTo: HTMLElement | null = null;
let fromPage = false;
/** What was in front when the applet opened: a change means the person wants pages. */
let front: { page: string | null; tab: string | null } | null = null;
let resumed = false;
let generation = 0;

export const list = () => applets;
export const shownApplet = () => shown;
export const openingApplet = () => opening;
/** An applet holds the window, or is about to: the rest of the chrome is inert. */
export const holdsWindow = () => (shown !== null || opening !== null) && beside === null;
/** The shown applet stands beside the pages: at the right edge when true. */
export const besideEdge = () => (shown === null ? null : beside);
/** Where the applet beside the pages, its bar and the divider stand. */
export const sideView = () => (shown === null || beside === null ? null : side);
/** A short line for a live region: why the last open did not happen. */
export const lastNotice = () => notice;

export async function refresh(): Promise<void> {
  if (!IS_MAC) return;
  const at = generation;
  let next: AppletSummary[];
  try {
    next = await commands.appletsList();
  } catch {
    return;
  }
  if (at !== generation) return;
  applets = next;
  const resume = next.find((applet) => applet.resume);
  if (!resumed && resume !== undefined && shown === null && opening === null) {
    resumed = true;
    void open(resume.name, { restoring: true, beside: resume.beside ?? null });
  }
  resumed = true;
}

/** The band tells where the applet starts: the bottom of the band. */
export function attachBand(element: HTMLElement | null): void {
  band = element;
}

function rect() {
  return wholeRect(
    band?.getBoundingClientRect().bottom ?? 0,
    window.innerWidth,
    window.innerHeight,
  );
}

/**
 * Opens applet `name` over the whole window under the band. Focus goes into
 * the applet; where it was is kept for the way back. `from` is the control
 * that asked: WebKit leaves a clicked button unfocused, so the way back
 * lands on it when the keyboard was nowhere in particular.
 */
export async function open(
  name: string,
  options: { restoring?: boolean; from?: HTMLElement; beside?: boolean | null } = {},
): Promise<boolean> {
  if (opening !== null) return false;
  if (shown === name) return true;
  const edge = options.beside ?? null;
  // An applet not fetched yet still opens: native fetches its files with
  // the first page, or shows a page that says why it could not.
  if (shown === null) {
    const active = document.activeElement;
    const somewhere = active instanceof HTMLElement && active !== document.body ? active : null;
    returnTo = options.restoring ? null : (somewhere ?? options.from ?? null);
    fromPage = !options.restoring && !document.hasFocus();
  }
  notice = "";
  opening = name;
  const was = beside;
  beside = edge;
  // The band is drawn first so the applet can start right under it.
  await tick();
  const place = rect();
  let done = false;
  try {
    const answer = place
      ? await commands.appletOpen(name, place, fromPage, edge)
      : { kind: "refused" as const, message: "there is no room in the window" };
    if (answer.kind === "done") {
      shown = name;
      done = true;
    } else {
      notice = appletCopy.refused(name, answer.message);
    }
  } catch {
    notice = appletCopy.refused(name, "try again");
  } finally {
    opening = null;
    if (!done) beside = shown === null ? null : was;
  }
  if (!done && shown === null) giveBackFocus();
  return done;
}

/**
 * Moves the applet that shows beside the pages, at the right edge when
 * `right`, or to the other edge when it stands there already. The pages
 * and the sidebar come back beside it.
 */
export async function showBeside(right: boolean): Promise<boolean> {
  const name = shown;
  if (name === null || opening !== null) return false;
  const was = beside;
  beside = right;
  try {
    const answer = await commands.appletOpen(name, rect() ?? FALLBACK, false, right);
    if (answer.kind === "done") return true;
    notice = appletCopy.refused(name, answer.message);
  } catch {
    notice = appletCopy.refused(name, "try again");
  }
  beside = was;
  return false;
}

/** Gives the applet that stands beside the pages the whole window again. */
export async function showWhole(): Promise<boolean> {
  const name = shown;
  if (name === null || beside === null || opening !== null) return false;
  const was = beside;
  beside = null;
  // The band is drawn first so the applet can start right under it.
  await tick();
  const place = rect();
  try {
    const answer = place
      ? await commands.appletOpen(name, place, false, null)
      : { kind: "refused" as const, message: "there is no room in the window" };
    if (answer.kind === "done") return true;
    notice = appletCopy.refused(name, answer.message);
  } catch {
    notice = appletCopy.refused(name, "try again");
  }
  beside = was;
  return false;
}

/**
 * Asks for the applet's strip beside the pages to end at divider middle
 * `x`: native holds the share within bounds and lays both parts out.
 */
export async function moveDivider(x: number): Promise<void> {
  const view = side;
  if (view === null || beside === null || !Number.isFinite(x)) return;
  const bar = view.bar;
  if (view.divider === null) return;
  const half = (view.divider.width ?? 0) / 2;
  const [left, top, width, height] = [bar.x ?? 0, bar.y ?? 0, bar.width ?? 0, bar.height ?? 0];
  // The strip the person asks for: from the applet's outer edge to the divider.
  const strip = view.right
    ? { x: x + half, y: top, width: left + width - (x + half), height }
    : { x: left, y: top, width: x - half - left, height };
  if (strip.width < 1) strip.width = 1;
  try {
    const answer = await commands.appletSetRect(strip);
    if (answer.kind === "beside" && answer.view !== null) side = answer.view;
  } catch {
    // Native's next place still comes as an event.
  }
}

/** Native says where the applet beside the pages stands, or that none does. */
function placed(view: AppletSideView | null): void {
  side = view;
}

const FALLBACK = { x: 0, y: 0, width: 1, height: 1 };

/** What is in front now; a page or tab coming to the front leaves the applet. */
export function frontChanged(page: string | null, tab: string | null): void {
  if (shown === null) {
    front = null;
    return;
  }
  if (beside !== null) {
    // Beside the pages, tabs come and go beside the applet; a browser page
    // the chrome draws over the whole window still sends it away.
    front = { page, tab };
    if (page !== null) void leave();
    return;
  }
  if (front === null) {
    front = { page, tab };
    return;
  }
  if (front.page !== page || front.tab !== tab) {
    front = null;
    void leave();
  }
}

/** Back to the browser: native hides the applet and puts the pages back. */
export async function leave(): Promise<void> {
  if (shown === null) return;
  try {
    await commands.appletLeave();
  } catch {
    // Native's `applet.left` still says when it is gone.
    return;
  }
  left();
}

/** Native says the applet left the window, by the band, the menu or a removal. */
export function left(): void {
  if (shown === null && opening === null) return;
  shown = null;
  front = null;
  beside = null;
  side = null;
  void tick().then(giveBackFocus);
}

function giveBackFocus() {
  const target = returnTo;
  returnTo = null;
  // A page takes the keyboard back natively; the chrome's own control here.
  if (!fromPage && target?.isConnected) target.focus();
}

/** Reads the list now, again every `REFRESH_MS`, and when the window comes back. */
export function watch(): () => void {
  void refresh();
  const timer = window.setInterval(() => void refresh(), REFRESH_MS);
  const again = () => void refresh();
  const moved = (event: Event) => placed((event as CustomEvent<AppletSideView | null>).detail);
  window.addEventListener("focus", again);
  window.addEventListener(SIDE_EVENT, moved);
  return () => {
    window.clearInterval(timer);
    window.removeEventListener("focus", again);
    window.removeEventListener(SIDE_EVENT, moved);
  };
}

/** Forgets everything: for a chrome that starts again, and tests. */
export function reset(): void {
  generation += 1;
  applets = [];
  shown = null;
  opening = null;
  notice = "";
  band = null;
  returnTo = null;
  fromPage = false;
  front = null;
  resumed = false;
  beside = null;
  side = null;
}
