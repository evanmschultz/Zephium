<script lang="ts">
  import {
    Add01Icon,
    ArrowLeft01Icon,
    ArrowRight01Icon,
    Cancel01Icon,
    HistoryIcon,
    IncognitoIcon,
    LaptopIcon,
    Refresh01Icon,
    Settings02Icon,
    SidebarLeftIcon,
  } from "@hugeicons/core-free-icons";
  import Icon from "$shared/ui/Icon";
  import IconButton from "$shared/ui/IconButton";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { hostOf, isBlank, titleOf } from "../model/format";
  import { arrowMove, opensContextMenu } from "../model/keyboard";
  import TabMark from "./TabMark.svelte";
  import TabMenu, { type MenuItem } from "./TabMenu.svelte";

  let {
    app,
    oncollapse,
    oncopy,
  }: { app: MobileController; oncollapse: () => void; oncopy: (url: string) => void } = $props();

  const tab = $derived(app.activeTab);
  const host = $derived(tab && !isBlank(tab.url) ? hostOf(tab.url) : "");

  let aside: HTMLElement | undefined = $state();
  let list: HTMLElement | undefined = $state();
  let menu = $state<{ id: string; at: { x: number; y: number }; bounds: DOMRect } | null>(null);
  const menuTab = $derived(
    menu ? (app.state.tabs.find((item) => item.id === menu?.id) ?? null) : null,
  );

  /** A tab's actions: from a secondary click, the menu key or Shift-F10. */
  function openMenu(id: string, at: { x: number; y: number }) {
    if (!aside) return;
    menu = { id, at, bounds: aside.getBoundingClientRect() };
  }

  function items(item: NonNullable<typeof menuTab>): MenuItem[] {
    const actions: MenuItem[] = [];
    if (!isBlank(item.url)) {
      actions.push({ label: copy.duplicateTab, run: () => void app.duplicate(item.id) });
      actions.push({ label: copy.copyLink, run: () => oncopy(item.url) });
    }
    actions.push({
      label: copy.closeTab(titleOf(item, copy.untitled)),
      run: () => void app.closeTab(item.id),
      destructive: true,
    });
    return actions;
  }

  /** Up, Down, Home and End move between the tabs; the menu key opens a tab's actions. */
  function listKeydown(event: KeyboardEvent) {
    const buttons = [...(list?.querySelectorAll<HTMLElement>("button.open") ?? [])];
    const index = buttons.indexOf(event.target as HTMLElement);
    if (index < 0) return;
    if (opensContextMenu(event)) {
      event.preventDefault();
      const rect = buttons[index]!.getBoundingClientRect();
      openMenu(app.state.tabs[index]!.id, { x: rect.left + 12, y: rect.bottom });
      return;
    }
    const to = arrowMove(event.key, index, buttons.length);
    if (to === null) return;
    event.preventDefault();
    buttons[to]?.focus();
  }

  /** A secondary click with a trackpad or a mouse. */
  function pointerdown(event: PointerEvent, id: string) {
    if (event.button !== 2) return;
    event.preventDefault();
    openMenu(id, { x: event.clientX, y: event.clientY });
  }

  function contextmenu(event: MouseEvent, id: string) {
    event.preventDefault();
    if (!menu) openMenu(id, { x: event.clientX, y: event.clientY });
  }
</script>

<aside class="sidebar" aria-label={copy.sidebar} bind:this={aside}>
  <div class="controls">
    <IconButton
      icon={SidebarLeftIcon}
      label={copy.hideSidebar}
      size={20}
      buttonSize={44}
      onclick={oncollapse}
    />
    <span class="spacer"></span>
    <IconButton
      icon={ArrowLeft01Icon}
      label={copy.back}
      size={20}
      buttonSize={44}
      disabled={!tab?.canGoBack}
      onclick={() => void app.back()}
    />
    <IconButton
      icon={ArrowRight01Icon}
      label={copy.forward}
      size={20}
      buttonSize={44}
      disabled={!tab?.canGoForward}
      onclick={() => void app.forward()}
    />
    <IconButton
      icon={tab?.loading ? Cancel01Icon : Refresh01Icon}
      label={tab?.loading ? copy.stop : copy.reload}
      size={19}
      buttonSize={44}
      disabled={!host}
      onclick={() => void app.reloadOrStop()}
    />
  </div>

  <button
    type="button"
    class="address"
    data-private={tab?.private ?? false}
    aria-label={copy.addressButton(host)}
    onclick={() => (tab ? app.open("search") : app.startNewTab())}
  >
    {#if tab?.private}<Icon icon={IncognitoIcon} size={15} />{/if}
    <span class:placeholder={!host}>{host || copy.addressPlaceholder}</span>
    {#if tab?.loading}<span class="progress" style:--progress={Math.max(0.08, tab.progress)}
      ></span>{/if}
  </button>

  <nav class="tabs scrolls" aria-label={copy.tabs}>
    <ul bind:this={list}>
      {#each app.state.tabs as item (item.id)}
        {@const title = titleOf(item, copy.untitled)}
        <li class="tab" data-active={item.id === app.state.activeId}>
          <button
            type="button"
            class="open"
            aria-current={item.id === app.state.activeId ? "page" : undefined}
            aria-haspopup="menu"
            aria-keyshortcuts="Shift+F10"
            onclick={() => void app.activate(item.id)}
            onkeydown={listKeydown}
            onpointerdown={(event) => pointerdown(event, item.id)}
            oncontextmenu={(event) => contextmenu(event, item.id)}
          >
            <TabMark {item} isPrivate={item.private} />
            <span class="title">{title}</span>
          </button>
          <button
            type="button"
            class="close"
            aria-label={copy.closeTab(title)}
            onclick={() => void app.closeTab(item.id)}
          >
            <Icon icon={Cancel01Icon} size={14} strokeWidth={2} />
          </button>
        </li>
      {/each}
    </ul>
    <button type="button" class="new" onclick={() => app.startNewTab()}>
      <span class="plus" aria-hidden="true"><Icon icon={Add01Icon} size={16} /></span>
      <span>{copy.newTab}</span>
    </button>
  </nav>

  <div class="foot">
    <IconButton
      icon={IncognitoIcon}
      label={copy.newPrivateTab}
      size={20}
      buttonSize={44}
      onclick={() => app.startNewTab(true)}
    />
    <IconButton
      icon={HistoryIcon}
      label={copy.history}
      size={20}
      buttonSize={44}
      onclick={() => app.open("history")}
    />
    {#if app.state.sync.paired}
      <IconButton
        icon={LaptopIcon}
        label={copy.onYourMac}
        size={20}
        buttonSize={44}
        onclick={() => app.open("mac")}
      />
    {/if}
    <span class="spacer"></span>
    <IconButton
      icon={Settings02Icon}
      label={copy.settings}
      size={20}
      buttonSize={44}
      onclick={() => app.open("settings")}
    />
  </div>
  {#if menu && menuTab}
    <TabMenu
      label={copy.tabActions(titleOf(menuTab, copy.untitled))}
      items={items(menuTab)}
      at={menu.at}
      bounds={menu.bounds}
      onclose={() => (menu = null)}
    />
  {/if}
</aside>

<style>
  .sidebar {
    display: flex;
    flex-direction: column;
    box-sizing: border-box;
    width: 100%;
    height: 100%;
    padding: max(8px, env(safe-area-inset-top)) 8px max(8px, env(safe-area-inset-bottom))
      max(8px, env(safe-area-inset-left));
    background: var(--color-chrome);
  }

  .sidebar :global(.icon-button) {
    color: var(--color-muted);
  }

  .sidebar :global(.icon-button:disabled) {
    color: var(--color-faint);
  }

  .controls,
  .foot {
    display: flex;
    align-items: center;
    gap: 2px;
  }

  .spacer {
    flex: 1;
  }

  .address {
    position: relative;
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 44px;
    margin: 6px 0 10px;
    padding: 0 14px;
    overflow: hidden;
    border: 0;
    border-radius: var(--radius-control);
    background: var(--color-address);
    color: var(--color-muted);
    text-align: start;
    box-shadow: inset 0 0 0 1px var(--color-border);
  }

  .address[data-private="true"] {
    background: var(--color-lit-soft);
  }

  .address:active {
    background: var(--color-address-hover);
  }

  .address span:not(.progress) {
    overflow: hidden;
    color: var(--color-text);
    font-weight: 550;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .address span.placeholder {
    color: var(--color-muted);
    font-weight: 450;
  }

  .progress {
    position: absolute;
    inset-inline: 0;
    bottom: 0;
    height: 2px;
    background: var(--color-lit);
    transform: scaleX(var(--progress));
    transform-origin: left;
    transition: transform var(--motion-base) var(--ease-out);
  }

  .tabs {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
  }

  ul {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: 2px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .tab {
    display: flex;
    align-items: center;
    min-width: 0;
    border-radius: var(--radius-row);
  }

  .tab[data-active="true"] {
    background: var(--row-active);
    box-shadow: var(--row-rim);
  }

  .open {
    display: flex;
    align-items: center;
    gap: 10px;
    flex: 1;
    min-width: 0;
    min-height: 44px;
    padding: 0 4px 0 8px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-label-secondary);
    text-align: start;
  }

  .open:active {
    background: var(--row-pressed);
  }

  .tab[data-active="true"] .open {
    color: var(--color-text);
    font-weight: 550;
  }

  .title {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .close {
    display: grid;
    place-items: center;
    flex: none;
    width: 44px;
    height: 44px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-faint);
  }

  .close:active {
    background: var(--color-fill-pressed);
    color: var(--color-text);
  }

  .new {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    min-height: 44px;
    margin-top: 2px;
    padding: 0 8px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-muted);
    text-align: start;
  }

  .new:active {
    background: var(--row-pressed);
  }

  .plus {
    display: grid;
    place-items: center;
    width: 1.75rem;
    height: 1.75rem;
    border-radius: var(--radius-inset);
    background: var(--color-fill);
  }

  .foot {
    padding-top: 6px;
    border-top: 1px solid var(--color-border);
  }
</style>
