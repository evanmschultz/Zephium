<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { uiCommands } from "$domain/ui-commands";
  import { surface } from "$domain/surface";
  import { tabs } from "$domain/tabs";
  import { commands } from "$shared/ipc/bindings";
  import * as stage from "../lib/stage.svelte";
  import { appletCopy } from "../lib/copy";
  import { wholeRect } from "../lib/rect";

  /*
   * The thin band over an applet that holds the window: room for the
   * traffic lights, the applet's name and the way back. Native draws the
   * applet right under it, so nothing privileged draws over the applet. The
   * rest of the chrome is inert while it shows.
   */

  let element = $state<HTMLElement>();
  const name = $derived(stage.shownApplet() ?? stage.openingApplet());

  $effect(() => stage.attachBand(element ?? null));
  onMount(() => stage.watch());

  // Native says the applet left: by the menu, a removal, or the band itself.
  let handled = untrack(() => uiCommands.uiCommand().seq);
  $effect(() => {
    const command = uiCommands.uiCommand();
    if (command.seq === 0 || command.seq === handled) return;
    handled = command.seq;
    if (command.id === stage.LEFT) untrack(stage.left);
  });

  // A browser page or another tab coming to the front means the pages.
  $effect(() => {
    const page = surface.currentPage();
    const tab = tabs.activeId();
    void stage.shownApplet();
    untrack(() => stage.frontChanged(page, tab));
  });

  $effect(() => {
    if (stage.shownApplet() === null) return;
    const follow = () => {
      const bottom = element?.getBoundingClientRect().bottom ?? 0;
      const rect = wholeRect(bottom, window.innerWidth, window.innerHeight);
      if (rect) void commands.appletSetRect(rect);
    };
    window.addEventListener("resize", follow);
    return () => window.removeEventListener("resize", follow);
  });
</script>

{#if name}
  <header
    bind:this={element}
    class="applet-band"
    aria-label={appletCopy.band(name)}
    data-tauri-drag-region
  >
    <h1 class="applet-name" data-tauri-drag-region>
      {stage.shownApplet() === null ? appletCopy.opening(name) : name}
    </h1>
    <button
      type="button"
      class="applet-back"
      aria-keyshortcuts="Meta+Alt+B"
      title={`${appletCopy.back} (${appletCopy.backKeys})`}
      onclick={() => void stage.leave()}
    >
      {appletCopy.back}
    </button>
  </header>
{/if}

<style>
  .applet-band {
    position: fixed;
    inset-block-start: 0;
    inset-inline: 0;
    z-index: 30;
    display: flex;
    align-items: center;
    gap: 8px;
    block-size: 44px;
    padding-inline: calc(var(--traffic-light-inset) + 12px) 8px;
    border-block-end: 1px solid var(--color-border);
    background: var(--color-chrome);
    color: var(--color-text);
  }

  .applet-name {
    flex: 1;
    min-inline-size: 0;
    margin: 0;
    overflow: hidden;
    font-size: 13px;
    font-weight: 600;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .applet-back {
    flex: none;
    min-block-size: 44px;
    min-inline-size: 44px;
    padding-inline: 12px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-label-secondary);
    font: inherit;
    font-size: 13px;
    cursor: default;
  }

  .applet-back:hover,
  .applet-back:focus-visible {
    background: var(--row-hover);
    color: var(--color-text);
  }

  .applet-back:focus-visible {
    outline: 2px solid var(--color-ring);
    outline-offset: -2px;
  }

  @media (forced-colors: active) {
    .applet-back {
      border: 1px solid ButtonText;
    }
  }
</style>
