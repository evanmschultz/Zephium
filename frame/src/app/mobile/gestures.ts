import type { Attachment } from "svelte/attachments";

/*
 * Touch gestures the chrome adds to its controls, as attachments. Each one
 * only adds a way: every action it starts also has a button, a key or a
 * menu, so VoiceOver, Switch Control and a keyboard reach it too.
 */

/** How long a finger rests before a press becomes a long press. */
const LONG_PRESS_MS = 500;
/** How far a finger may drift and still press, in CSS px. */
const SLOP = 10;
/** How far a swipe travels sideways, in CSS px, before it counts. */
const SWIPE = 56;

/**
 * Calls `onpress` with the touch point when a finger rests on the element
 * (VoiceOver: a double tap held). The click that ends a long press is
 * swallowed, so the control does not also act as if tapped.
 */
export function longPress(
  onpress: (at: { x: number; y: number }) => void,
): Attachment<HTMLElement> {
  return (node) => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    let start: { x: number; y: number } | null = null;
    let fired = false;
    const cancel = () => {
      clearTimeout(timer);
      start = null;
    };
    const down = (event: PointerEvent) => {
      if (event.pointerType === "mouse" || event.button !== 0) return;
      fired = false;
      start = { x: event.clientX, y: event.clientY };
      timer = setTimeout(() => {
        if (!start) return;
        fired = true;
        onpress(start);
        start = null;
      }, LONG_PRESS_MS);
    };
    const move = (event: PointerEvent) => {
      if (start && Math.hypot(event.clientX - start.x, event.clientY - start.y) > SLOP) cancel();
    };
    const click = (event: MouseEvent) => {
      if (!fired) return;
      fired = false;
      event.preventDefault();
      event.stopImmediatePropagation();
    };
    // WebKit's own long-press callout would cover the menu.
    const menu = (event: Event) => {
      if (fired || start) event.preventDefault();
    };
    node.addEventListener("pointerdown", down);
    node.addEventListener("pointermove", move);
    node.addEventListener("pointerup", cancel);
    node.addEventListener("pointercancel", cancel);
    node.addEventListener("click", click, true);
    node.addEventListener("contextmenu", menu);
    return () => {
      cancel();
      node.removeEventListener("pointerdown", down);
      node.removeEventListener("pointermove", move);
      node.removeEventListener("pointerup", cancel);
      node.removeEventListener("pointercancel", cancel);
      node.removeEventListener("click", click, true);
      node.removeEventListener("contextmenu", menu);
    };
  };
}

/**
 * Calls `onswipe` when a finger moves across the element sideways, as a
 * swipe between spaces: `forward` when it moves to the left. A mostly
 * vertical move (a scroll) never counts.
 */
export function swipe(onswipe: (forward: boolean) => void): Attachment<HTMLElement> {
  return (node) => {
    let start: { x: number; y: number; id: number } | null = null;
    const down = (event: PointerEvent) => {
      if (event.pointerType !== "touch") return;
      start = { x: event.clientX, y: event.clientY, id: event.pointerId };
    };
    const up = (event: PointerEvent) => {
      if (!start || event.pointerId !== start.id) return;
      const dx = event.clientX - start.x;
      const dy = event.clientY - start.y;
      start = null;
      if (Math.abs(dx) >= SWIPE && Math.abs(dx) > Math.abs(dy) * 2) onswipe(dx < 0);
    };
    const cancel = () => (start = null);
    node.addEventListener("pointerdown", down);
    node.addEventListener("pointerup", up);
    node.addEventListener("pointercancel", cancel);
    return () => {
      node.removeEventListener("pointerdown", down);
      node.removeEventListener("pointerup", up);
      node.removeEventListener("pointercancel", cancel);
    };
  };
}
