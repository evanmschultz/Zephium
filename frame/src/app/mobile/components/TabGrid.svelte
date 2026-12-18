<script lang="ts">
  import { Add01Icon, Cancel01Icon, IncognitoIcon } from "@hugeicons/core-free-icons";
  import EmptyState from "$shared/ui/EmptyState";
  import Icon from "$shared/ui/Icon";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { hostOf, titleOf } from "../model/format";
  import { arrowMove } from "../model/keyboard";
  import Sheet from "./Sheet.svelte";
  import TabMark from "./TabMark.svelte";

  let { app, wide }: { app: MobileController; wide: boolean } = $props();
  const tabs = $derived(app.state.tabs);
  let grid: HTMLElement | undefined = $state();

  /** The arrow keys, Home and End move between the cards, a row at a time for Up and Down. */
  function keydown(event: KeyboardEvent) {
    const cards = [...(grid?.querySelectorAll<HTMLElement>("button.open") ?? [])];
    const index = cards.indexOf(event.target as HTMLElement);
    if (index < 0) return;
    const top = cards[0]?.getBoundingClientRect().top;
    const columns = Math.max(
      1,
      cards.filter((card) => card.getBoundingClientRect().top === top).length,
    );
    const to = arrowMove(event.key, index, cards.length, columns);
    if (to === null) return;
    event.preventDefault();
    cards[to]?.focus();
  }
</script>

<Sheet title={`${copy.tabs} (${tabs.length})`} {wide} onclose={() => app.close()}>
  {#if tabs.length}
    <ul class="grid" aria-label={copy.tabs} bind:this={grid}>
      {#each tabs as tab (tab.id)}
        {@const title = titleOf(tab, copy.untitled)}
        <li class="card" data-active={tab.id === app.state.activeId} data-private={tab.private}>
          <button
            type="button"
            class="open"
            aria-current={tab.id === app.state.activeId ? "page" : undefined}
            onclick={() => void app.activate(tab.id)}
            onkeydown={keydown}
          >
            <span class="top">
              <TabMark item={tab} isPrivate={tab.private} />
              <span class="host">{tab.private ? copy.privateTab : hostOf(tab.url)}</span>
            </span>
            <span class="title">{title}</span>
          </button>
          <button
            type="button"
            class="close"
            aria-label={copy.closeTab(title)}
            onclick={() => void app.closeTab(tab.id)}
          >
            <Icon icon={Cancel01Icon} size={14} strokeWidth={2.2} />
          </button>
        </li>
      {/each}
    </ul>
  {:else}
    <EmptyState title={copy.noTabsTitle} description={copy.noTabsBody} />
  {/if}

  {#snippet footer()}
    <button type="button" class="action" onclick={() => app.startNewTab(true)}>
      <Icon icon={IncognitoIcon} size={18} />
      <span>{copy.newPrivateTab}</span>
    </button>
    <button type="button" class="action primary" onclick={() => app.startNewTab()}>
      <Icon icon={Add01Icon} size={18} />
      <span>{copy.newTab}</span>
    </button>
  {/snippet}
</Sheet>

<style>
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(9.5rem, 100%), 1fr));
    gap: 12px;
    margin: 0;
    padding: 4px 16px 20px;
    list-style: none;
  }

  .card {
    position: relative;
    border-radius: var(--radius-card);
    background: var(--color-surface);
    box-shadow: var(--shadow-card);
  }

  .card[data-active="true"] {
    box-shadow: 0 0 0 2px var(--color-lit);
  }

  .open {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    gap: 14px;
    box-sizing: border-box;
    width: 100%;
    min-height: 8.5rem;
    padding: 14px 14px 16px;
    border: 0;
    border-radius: inherit;
    background: transparent;
    color: var(--color-text);
    text-align: start;
  }

  .open:active {
    background: var(--row-pressed);
  }

  .top {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    padding-inline-end: 36px;
  }

  .host {
    overflow: hidden;
    color: var(--color-muted);
    font-size: 0.8125rem;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .title {
    max-height: calc(1.3em * 3);
    overflow: hidden;
    font-size: 0.9375rem;
    font-weight: 550;
    line-height: 1.3;
    overflow-wrap: anywhere;
  }

  /* Always shown, never only on hover: a finger has no hover. */
  .close {
    position: absolute;
    inset-block-start: 2px;
    inset-inline-end: 2px;
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    border: 0;
    border-radius: var(--radius-capsule);
    background: transparent;
    color: var(--color-muted);
    isolation: isolate;
  }

  .close::before {
    content: "";
    position: absolute;
    width: 1.625rem;
    height: 1.625rem;
    border-radius: 50%;
    background: var(--color-fill-strong);
    z-index: -1;
  }

  .close:active::before {
    background: var(--color-fill-pressed);
  }

  .action {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    flex: 1;
    min-height: 44px;
    padding: 0 14px;
    border: 0;
    border-radius: var(--radius-control-large);
    background: var(--color-control);
    color: var(--color-on-control);
    font-weight: 600;
    box-shadow: var(--shadow-control);
  }

  .action.primary {
    background: var(--color-lit);
    color: var(--color-on-lit);
  }

  .action:active {
    scale: 0.97;
  }
</style>
