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
  import TabMark from "./TabMark.svelte";

  let { app, oncollapse }: { app: MobileController; oncollapse: () => void } = $props();

  const tab = $derived(app.activeTab);
  const host = $derived(tab && !isBlank(tab.url) ? hostOf(tab.url) : "");
</script>

<aside class="sidebar" aria-label={copy.sidebar}>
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
    <ul>
      {#each app.state.tabs as item (item.id)}
        {@const title = titleOf(item, copy.untitled)}
        <li class="tab" data-active={item.id === app.state.activeId}>
          <button
            type="button"
            class="open"
            aria-current={item.id === app.state.activeId ? "page" : undefined}
            onclick={() => void app.activate(item.id)}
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
