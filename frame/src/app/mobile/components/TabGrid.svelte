<script lang="ts">
  import { Add01Icon, Cancel01Icon, HistoryIcon, IncognitoIcon } from "@hugeicons/core-free-icons";
  import EmptyState from "$shared/ui/EmptyState";
  import Icon from "$shared/ui/Icon";
  import SegmentedControl from "$shared/ui/SegmentedControl";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { longPress, swipe } from "../gestures";
  import { hostOf, isBlank, titleOf } from "../model/format";
  import { arrowMove, opensContextMenu } from "../model/keyboard";
  import DevicesList from "./DevicesList.svelte";
  import KeptItems from "./KeptItems.svelte";
  import Sheet from "./Sheet.svelte";
  import SpaceSwitcher from "./SpaceSwitcher.svelte";
  import TabMark from "./TabMark.svelte";
  import TabMenu, { type MenuItem } from "./TabMenu.svelte";

  let { app, wide }: { app: MobileController; wide: boolean } = $props();
  /** The space shown's tabs, but those its kept pages show above them. */
  const tabs = $derived(app.openTabs);
  const space = $derived(app.currentSpace);
  const views = $derived([
    { value: "here", label: copy.thisDevice(app.state.device) },
    { value: "devices", label: copy.devices },
  ]);
  let grid: HTMLElement | undefined = $state();
  let menu = $state<{ id: string; at: { x: number; y: number }; bounds: DOMRect } | null>(null);
  const menuTab = $derived(menu ? (tabs.find((tab) => tab.id === menu?.id) ?? null) : null);

  function openMenu(id: string, at: { x: number; y: number }) {
    const panel = grid?.closest<HTMLElement>(".sheet");
    if (panel) menu = { id, at, bounds: panel.getBoundingClientRect() };
  }

  /** A tab's actions: a long press, a secondary click, the menu key or Shift-F10. */
  function actions(tab: NonNullable<typeof menuTab>): MenuItem[] {
    const list: MenuItem[] = [];
    if (!isBlank(tab.url) && !tab.private)
      list.push({ label: copy.addToEssentials, run: () => void app.keepTab(tab.id) });
    if (app.library.spaces.length > 1)
      list.push({ label: copy.moveToSpace, run: () => app.startMove({ kind: "tab", id: tab.id }) });
    if (!isBlank(tab.url))
      list.push({ label: copy.duplicateTab, run: () => void app.duplicate(tab.id) });
    if (app.canOpenBeside(tab.id))
      list.push({ label: copy.openBeside, run: () => void app.openBeside(tab.id) });
    if (app.inSplit(tab.id))
      list.push({ label: copy.closeSplit, run: () => void app.closeSplit() });
    list.push({
      label: copy.closeTab(titleOf(tab, copy.untitled)),
      run: () => void app.closeTab(tab.id),
      destructive: true,
    });
    return list;
  }

  /** The arrow keys, Home and End move between the cards, a row at a time for Up and Down. */
  function keydown(event: KeyboardEvent) {
    const cards = [...(grid?.querySelectorAll<HTMLElement>("button.open") ?? [])];
    const index = cards.indexOf(event.target as HTMLElement);
    if (index < 0) return;
    if (opensContextMenu(event)) {
      event.preventDefault();
      const rect = cards[index]!.getBoundingClientRect();
      openMenu(tabs[index]!.id, { x: rect.left + 12, y: rect.bottom });
      return;
    }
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

<Sheet title={`${copy.tabs} (${app.spaceTabs.length})`} {wide} onclose={() => app.close()}>
  <div class="top" {@attach swipe((forward) => void app.stepSpace(forward))}>
    <SpaceSwitcher {app} />
    <SegmentedControl
      label={copy.tabs}
      options={views}
      value={app.gridView}
      full
      onchange={(value) => (app.gridView = value === "devices" ? "devices" : "here")}
    />
  </div>
  {#if app.gridView === "devices"}
    <div class="devices"><DevicesList {app} /></div>
  {:else}
    {#if space?.essentials.length}
      <section class="kept" aria-label={copy.essentials}>
        <KeptItems {app} shelf="essentials" items={space.essentials} layout="tiles" />
      </section>
    {/if}
    {#if space?.pinned.length}
      <section class="kept" aria-label={copy.kept}>
        <KeptItems {app} shelf="pinned" items={space.pinned} layout="rows" />
      </section>
    {/if}
    {#if tabs.length}
      <ul
        class="grid"
        aria-label={space ? `${copy.openTabs}, ${space.name}` : copy.tabs}
        bind:this={grid}
      >
        {#each tabs as tab (tab.id)}
          {@const title = titleOf(tab, copy.untitled)}
          <li class="card" data-active={tab.id === app.state.activeId} data-private={tab.private}>
            <button
              type="button"
              class="open"
              aria-current={tab.id === app.state.activeId ? "page" : undefined}
              aria-haspopup="menu"
              aria-keyshortcuts="Shift+F10"
              onclick={() => void app.activate(tab.id)}
              onkeydown={keydown}
              onpointerdown={(event) => {
                if (event.button !== 2) return;
                event.preventDefault();
                openMenu(tab.id, { x: event.clientX, y: event.clientY });
              }}
              oncontextmenu={(event) => event.preventDefault()}
              {@attach longPress((at) => openMenu(tab.id, at))}
            >
              <span class="top-line">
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
  {/if}
  {#if menu && menuTab}
    <TabMenu
      label={copy.tabActions(titleOf(menuTab, copy.untitled))}
      items={actions(menuTab)}
      at={menu.at}
      bounds={menu.bounds}
      onclose={() => (menu = null)}
    />
  {/if}

  {#snippet footer()}
    <button
      type="button"
      class="action icon"
      aria-label={copy.history}
      title={copy.history}
      onclick={() => app.open("history")}
    >
      <Icon icon={HistoryIcon} size={18} />
    </button>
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
  .top {
    display: grid;
    gap: 8px;
    padding: 0 16px 12px;
    touch-action: pan-y;
  }

  .kept {
    padding: 0 16px 12px;
  }

  .devices {
    padding: 0 8px 16px;
  }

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

  .top-line {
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

  .action.icon {
    flex: none;
    width: 44px;
    padding: 0;
  }

  .action.primary {
    background: var(--color-lit);
    color: var(--color-on-lit);
  }

  .action:active {
    scale: 0.97;
  }
</style>
