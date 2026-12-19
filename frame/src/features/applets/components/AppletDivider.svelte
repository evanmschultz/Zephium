<script lang="ts">
  import { onMount } from "svelte";
  import type { AppletRect, AppletSideView } from "$shared/ipc/bindings";
  import { appletCopy } from "../lib/copy";

  /*
   * The divider between an applet beside the pages and the pages: a fork
   * copy of the split feature's Dividers behaviour (pointer capture, one
   * move per animation frame, keyboard steps of 12 and 36 points), drawn in
   * the gap native leaves between the two. Native holds the share within
   * bounds and says where the divider then stands.
   */

  let {
    name,
    view,
    divider,
    onmove,
  }: {
    name: string;
    view: AppletSideView;
    divider: AppletRect;
    onmove: (x: number) => Promise<void>;
  } = $props();

  const KEYBOARD_STEP = 12;
  const KEYBOARD_LARGE_STEP = 36;

  let animationFrame = 0;
  let activePointer: number | null = null;
  let captureTarget: HTMLElement | null = null;
  let previousCursor = "";
  let keyboardBusy = false;
  let pendingX: number | null = null;

  const coordinate = (value: number | null): number => value ?? 0;
  /*
   * The left part's share in percent: the applet's at the left edge, the
   * page's at the right. It is the share the strip shows, not the one kept:
   * in a tight window each part's narrowest width can hold the strip wider
   * than the kept share.
   */
  const applet = $derived(Math.round(Math.min(100, Math.max(0, (view.share ?? 0.5) * 100))));
  const position = $derived(view.right ? 100 - applet : applet);

  function middle(): number {
    return coordinate(divider.x) + coordinate(divider.width) / 2;
  }

  function restorePointerState(): void {
    const target = captureTarget;
    const pointer = activePointer;
    activePointer = null;
    captureTarget = null;
    // Releasing capture can deliver lostpointercapture synchronously.
    if (target && pointer != null && target.hasPointerCapture(pointer)) {
      target.releasePointerCapture(pointer);
    }
    document.body.style.cursor = previousCursor;
  }

  function handleMove(event: PointerEvent): void {
    if (event.pointerId !== activePointer) return;
    pendingX = event.clientX;
    if (animationFrame !== 0) return;
    animationFrame = requestAnimationFrame(() => {
      animationFrame = 0;
      const x = pendingX;
      pendingX = null;
      if (x !== null) void onmove(x);
    });
  }

  function finishPointer(x: number | null): void {
    if (activePointer == null) return;
    if (animationFrame !== 0) {
      cancelAnimationFrame(animationFrame);
      animationFrame = 0;
    }
    const last = x ?? pendingX;
    pendingX = null;
    if (last !== null) void onmove(last);
    restorePointerState();
  }

  function handleUp(event: PointerEvent): void {
    if (event.pointerId !== activePointer) return;
    finishPointer(event.type === "pointerup" ? event.clientX : null);
  }

  const handleBlur = () => finishPointer(null);

  function handleDown(event: PointerEvent): void {
    if (activePointer != null || event.button !== 0) return;
    event.preventDefault();
    activePointer = event.pointerId;
    captureTarget = event.currentTarget as HTMLElement;
    previousCursor = document.body.style.cursor;
    captureTarget.setPointerCapture(event.pointerId);
    document.body.style.cursor = "col-resize";
  }

  async function handleKeydown(event: KeyboardEvent): Promise<void> {
    let direction = 0;
    if (event.key === "ArrowLeft" || event.key === "ArrowDown") direction = -1;
    if (event.key === "ArrowRight" || event.key === "ArrowUp") direction = 1;
    let target: number | null = null;
    if (direction !== 0) {
      const step = event.shiftKey ? KEYBOARD_LARGE_STEP : KEYBOARD_STEP;
      target = middle() + direction * step;
    } else if (event.key === "Home") {
      target = -1e6;
    } else if (event.key === "End") {
      target = 1e6;
    }
    if (target === null || keyboardBusy) return;
    event.preventDefault();
    keyboardBusy = true;
    try {
      // Awaiting keeps key presses in order; native holds the bounds.
      await onmove(target);
    } finally {
      keyboardBusy = false;
    }
  }

  onMount(() => {
    window.addEventListener("pointermove", handleMove);
    window.addEventListener("pointerup", handleUp);
    window.addEventListener("pointercancel", handleUp);
    window.addEventListener("lostpointercapture", handleUp);
    window.addEventListener("blur", handleBlur);

    return () => {
      window.removeEventListener("pointermove", handleMove);
      window.removeEventListener("pointerup", handleUp);
      window.removeEventListener("pointercancel", handleUp);
      window.removeEventListener("lostpointercapture", handleUp);
      window.removeEventListener("blur", handleBlur);
      finishPointer(null);
    };
  });
</script>

<!-- A focusable separator is the WAI-ARIA window splitter; Svelte counts
     every separator as static. The same ignore as SidebarResizeHandle. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<div
  class="applet-divider"
  role="separator"
  tabindex="0"
  aria-label={appletCopy.divider(name)}
  aria-orientation="vertical"
  aria-valuemin={0}
  aria-valuemax={100}
  aria-valuenow={position}
  aria-valuetext={appletCopy.dividerValue(name, applet, view.right)}
  style:left={`${coordinate(divider.x)}px`}
  style:top={`${coordinate(divider.y)}px`}
  style:width={`${coordinate(divider.width)}px`}
  style:height={`${coordinate(divider.height)}px`}
  onpointerdown={handleDown}
  onkeydown={(event) => void handleKeydown(event)}
>
  <span class="applet-divider-line" aria-hidden="true"></span>
</div>

<style>
  .applet-divider {
    position: fixed;
    z-index: 40;
    touch-action: none;
    cursor: col-resize;
    outline: none;
  }

  .applet-divider-line {
    position: absolute;
    inset-block: 0;
    inset-inline-start: 50%;
    inline-size: 1px;
    background: var(--color-border);
    opacity: 0;
    transform: translateX(-50%);
    transition: opacity var(--motion-fast) var(--ease-out);
    pointer-events: none;
  }

  .applet-divider:hover .applet-divider-line {
    opacity: 0.8;
  }

  .applet-divider:focus-visible .applet-divider-line {
    inline-size: 2px;
    background: var(--color-ring);
    opacity: 1;
  }

  @media (forced-colors: active) {
    .applet-divider-line {
      background: CanvasText;
      opacity: 1;
    }

    .applet-divider:focus-visible .applet-divider-line {
      background: Highlight;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .applet-divider-line {
      transition: none;
    }
  }
</style>
