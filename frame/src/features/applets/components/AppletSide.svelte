<script lang="ts">
  import type { AppletSideView } from "$shared/ipc/bindings";
  import * as stage from "../lib/stage.svelte";
  import { appletCopy } from "../lib/copy";
  import AppletDivider from "./AppletDivider.svelte";

  /*
   * An applet beside the pages: a bar over its strip with its name and the
   * stage controls, and the divider in the gap between it and the pages.
   * Native lays both parts out and says where they stand; the chrome fills
   * the window under them, so the bar and the divider are ordinary chrome
   * controls, reached by Tab, with names VoiceOver reads.
   */

  let { name, view }: { name: string; view: AppletSideView } = $props();

  const bar = $derived(view.bar);
  const px = (value: number | null) => `${value ?? 0}px`;
  // The chrome's page area keeps clear of the applet's strip and the gap.
  const room = $derived((bar.width ?? 0) + (view.divider?.width ?? 0));

  $effect(() => {
    const root = document.documentElement;
    root.dataset["appletSide"] = view.right ? "right" : "left";
    root.style.setProperty("--applet-side-room", `${room}px`);
    return () => {
      delete root.dataset["appletSide"];
      root.style.removeProperty("--applet-side-room");
    };
  });
</script>

<section
  class="applet-side-bar"
  aria-label={appletCopy.sideBar(name)}
  style:left={px(bar.x)}
  style:top={px(bar.y)}
  style:width={px(bar.width)}
  style:height={px(bar.height)}
>
  <h2 class="applet-side-name" title={appletCopy.switchHint(name)}>{name}</h2>
  <button
    type="button"
    class="applet-side-control"
    aria-label={appletCopy.wholeLabel(name)}
    onclick={() => void stage.showWhole()}
  >
    {appletCopy.whole}
  </button>
  <button
    type="button"
    class="applet-side-control"
    aria-label={appletCopy.otherSideLabel(name, view.right)}
    onclick={() => void stage.showBeside(!view.right)}
  >
    {appletCopy.otherSide(view.right)}
  </button>
  <button
    type="button"
    class="applet-side-control"
    aria-label={appletCopy.closeLabel(name)}
    aria-keyshortcuts="Meta+Alt+B"
    onclick={() => void stage.leave()}
  >
    {appletCopy.close}
  </button>
</section>
<!-- A window too narrow for both parts gives the applet the whole region:
     no divider, and the bar keeps the way out. -->
{#if view.divider}
  <AppletDivider {name} {view} divider={view.divider} onmove={stage.moveDivider} />
{/if}

<style>
  .applet-side-bar {
    position: fixed;
    z-index: 30;
    display: flex;
    align-items: center;
    gap: 4px;
    box-sizing: border-box;
    padding-inline: 12px 4px;
    border-block-end: 1px solid var(--color-border);
    border-start-start-radius: var(--radius-row);
    border-start-end-radius: var(--radius-row);
    background: var(--color-chrome);
    color: var(--color-text);
  }

  .applet-side-name {
    flex: 1;
    min-inline-size: 0;
    margin: 0;
    overflow: hidden;
    font-size: 13px;
    font-weight: 600;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .applet-side-control {
    flex: none;
    min-block-size: 44px;
    min-inline-size: 44px;
    padding-inline: 10px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-label-secondary);
    font: inherit;
    font-size: 13px;
    cursor: default;
  }

  .applet-side-control:hover,
  .applet-side-control:focus-visible {
    background: var(--row-hover);
    color: var(--color-text);
  }

  .applet-side-control:focus-visible {
    outline: 2px solid var(--color-ring);
    outline-offset: -2px;
  }

  /* Fork: the chrome's page area (the browser shell's stage column) keeps
     clear of the applet's strip, so the New Tab page and a page that could
     not show stand beside the applet, not under it. */
  :global(html[data-applet-side="left"] .stage-column) {
    padding-inline-start: var(--applet-side-room);
  }

  :global(html[data-applet-side="right"] .stage-column) {
    padding-inline-end: var(--applet-side-room);
  }

  @media (forced-colors: active) {
    .applet-side-control {
      border: 1px solid ButtonText;
    }
  }
</style>
