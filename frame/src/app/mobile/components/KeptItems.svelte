<script lang="ts">
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { longPress } from "../gestures";
  import type { ItemView, Shelf } from "../ipc";
  import { titleOf } from "../model/format";
  import { arrowMove, opensContextMenu } from "../model/keyboard";
  import TabMark from "./TabMark.svelte";
  import TabMenu, { type MenuItem } from "./TabMenu.svelte";

  let {
    app,
    shelf,
    items,
    layout,
  }: {
    app: MobileController;
    shelf: Shelf;
    items: ItemView[];
    /** Tiles for Essentials, rows for kept pages. */
    layout: "tiles" | "rows";
  } = $props();

  let list: HTMLElement | undefined = $state();
  let menu = $state<{ id: string; at: { x: number; y: number }; bounds: DOMRect } | null>(null);
  const menuItem = $derived(menu ? (items.find((item) => item.id === menu?.id) ?? null) : null);
  /** The item whose tab is in front. */
  const front = $derived(
    app.state.activeId ? (app.library.tabItems[app.state.activeId] ?? null) : null,
  );

  function openMenu(id: string, at: { x: number; y: number }) {
    const area = list?.closest<HTMLElement>(".sidebar, .sheet, .start") ?? list;
    if (!area) return;
    menu = { id, at, bounds: area.getBoundingClientRect() };
  }

  function actions(item: ItemView): MenuItem[] {
    return [
      { label: copy.open, run: () => void app.openItem(item.id) },
      { label: copy.moveToSpace, run: () => app.startMove({ kind: "item", id: item.id, shelf }) },
      { label: copy.remove, run: () => void app.removeItem(item.id), destructive: true },
    ];
  }

  function keydown(event: KeyboardEvent, id: string) {
    const buttons = [...(list?.querySelectorAll<HTMLElement>("button.item") ?? [])];
    const index = buttons.indexOf(event.target as HTMLElement);
    if (index < 0) return;
    if (opensContextMenu(event)) {
      event.preventDefault();
      const rect = buttons[index]!.getBoundingClientRect();
      openMenu(id, { x: rect.left + 12, y: rect.bottom });
      return;
    }
    const columns = layout === "tiles" ? Math.max(1, Math.round((list?.clientWidth ?? 0) / 72)) : 1;
    const to = arrowMove(event.key, index, buttons.length, columns);
    if (to === null) return;
    event.preventDefault();
    buttons[to]?.focus();
  }

  function pointerdown(event: PointerEvent, id: string) {
    if (event.button !== 2) return;
    event.preventDefault();
    openMenu(id, { x: event.clientX, y: event.clientY });
  }
</script>

<ul class="items" data-layout={layout} bind:this={list}>
  {#each items as item (item.id)}
    {@const title = titleOf(item, item.url)}
    <li>
      <button
        type="button"
        class="item"
        data-active={item.id === front}
        aria-current={item.id === front ? "page" : undefined}
        aria-haspopup="menu"
        aria-keyshortcuts="Shift+F10"
        aria-label={item.pending ? `${title}, ${copy.notSynced}` : title}
        onclick={() => void app.openItem(item.id)}
        onkeydown={(event) => keydown(event, item.id)}
        onpointerdown={(event) => pointerdown(event, item.id)}
        oncontextmenu={(event) => event.preventDefault()}
        {@attach longPress((at) => openMenu(item.id, at))}
      >
        <TabMark {item} size={layout === "tiles" ? "large" : "regular"} />
        <span class="title">{title}</span>
        {#if item.pending}<span class="pending" aria-hidden="true"></span>{/if}
      </button>
    </li>
  {/each}
</ul>
{#if menu && menuItem}
  <TabMenu
    label={copy.itemActions(titleOf(menuItem, menuItem.url))}
    items={actions(menuItem)}
    at={menu.at}
    bounds={menu.bounds}
    onclose={() => (menu = null)}
  />
{/if}

<style>
  .items {
    display: grid;
    gap: 2px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .items[data-layout="tiles"] {
    grid-template-columns: repeat(auto-fill, minmax(4.25rem, 1fr));
    gap: 6px;
  }

  .item {
    position: relative;
    display: flex;
    align-items: center;
    gap: 10px;
    box-sizing: border-box;
    width: 100%;
    min-width: 0;
    min-height: 44px;
    padding: 0 8px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-label-secondary);
    text-align: start;
    -webkit-touch-callout: none;
  }

  .items[data-layout="tiles"] .item {
    flex-direction: column;
    justify-content: center;
    gap: 4px;
    min-height: 4.5rem;
    padding: 6px 2px;
    background: var(--color-fill);
    font-size: 0.6875rem;
    text-align: center;
  }

  .items .item[data-active="true"] {
    background: var(--row-active);
    box-shadow: var(--row-rim);
    color: var(--color-text);
  }

  .items .item:active {
    background: var(--row-pressed);
  }

  .title {
    flex: 1;
    min-width: 0;
    max-width: 100%;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .items[data-layout="tiles"] .title {
    flex: none;
  }

  .pending {
    position: absolute;
    inset-block-start: 5px;
    inset-inline-end: 5px;
    width: 0.4375rem;
    height: 0.4375rem;
    border-radius: 50%;
    background: var(--color-warning);
  }
</style>
