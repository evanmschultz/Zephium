import { tick } from "svelte";
import { commands, type AppletSummary } from "$shared/ipc/bindings";
import { IS_MAC } from "$shared/platform";
import { appletCopy } from "./copy";
import { wholeRect } from "./rect";

/*
 * Which applet holds the window, as the chrome draws it. Native owns the
 * truth: the applet view, the stage that takes pages off the screen, and
 * the stage kept for the next launch. The chrome asks to open and leave,
 * and draws the band only once native says the applet shows.
 */

/** How often the list is read again while nothing else asks for it. */
const REFRESH_MS = 30_000;
/** The UI command native sends whenever an applet leaves the window. */
export const LEFT = "applet.left";

let applets = $state.raw<AppletSummary[]>([]);
let shown = $state<string | null>(null);
let opening = $state<string | null>(null);
let notice = $state("");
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
export const holdsWindow = () => shown !== null || opening !== null;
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
  const resume = next.find((applet) => applet.resume)?.name;
  if (!resumed && resume !== undefined && shown === null && opening === null) {
    resumed = true;
    void open(resume, { restoring: true });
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
  options: { restoring?: boolean; from?: HTMLElement } = {},
): Promise<boolean> {
  if (opening !== null) return false;
  if (shown === name) return true;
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
  // The band is drawn first so the applet can start right under it.
  await tick();
  const place = rect();
  let done = false;
  try {
    const answer = place
      ? await commands.appletOpen(name, place, fromPage)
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
  }
  if (!done && shown === null) giveBackFocus();
  return done;
}

/** What is in front now; a page or tab coming to the front leaves the applet. */
export function frontChanged(page: string | null, tab: string | null): void {
  if (shown === null) {
    front = null;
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
  window.addEventListener("focus", again);
  return () => {
    window.clearInterval(timer);
    window.removeEventListener("focus", again);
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
}
