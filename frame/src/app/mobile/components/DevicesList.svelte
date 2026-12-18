<script lang="ts">
  import {
    ArrowDown01Icon,
    ArrowRight01Icon,
    LaptopIcon,
    SmartPhone01Icon,
    TabletIcon,
  } from "@hugeicons/core-free-icons";
  import Icon from "$shared/ui/Icon";
  import { SvelteSet } from "svelte/reactivity";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { hostOf, relativeTime, titleOf } from "../model/format";
  import { arrowMove } from "../model/keyboard";
  import { FIRST_REMOTE_TABS, remoteTabsIn, seenAt } from "../model/spaces";
  import TabMark from "./TabMark.svelte";

  let { app }: { app: MobileController } = $props();

  const uid = $props.id();
  const devices = $derived(app.library.devices);
  const tooOld = $derived(app.library.sync.macSupported === false);
  let root: HTMLElement | undefined = $state();
  /** Devices whose every tab is listed, not only the first few. */
  const whole = new SvelteSet<string>();

  const kindIcon = (kind: string) =>
    kind === "Mac" ? LaptopIcon : kind === "iPad" ? TabletIcon : SmartPhone01Icon;

  function seen(at: number | null): string {
    return at === null ? "" : copy.seen(relativeTime(at, Math.floor(Date.now() / 1000)));
  }

  /** Up and Down, Home and End walk the devices and their tabs. */
  function keydown(event: KeyboardEvent) {
    const buttons = [...(root?.querySelectorAll<HTMLElement>("button") ?? [])];
    const index = buttons.indexOf(event.target as HTMLElement);
    if (index < 0) return;
    const to = arrowMove(event.key, index, buttons.length);
    if (to === null) return;
    event.preventDefault();
    buttons[to]?.focus();
  }
</script>

<div class="devices" bind:this={root}>
  {#if !app.paired}
    <div class="explain">
      <p>{copy.linkFirst}</p>
      <button type="button" class="link" onclick={() => app.open("settings")}
        >{copy.linkInSettings}</button
      >
    </div>
  {:else if tooOld}
    <p class="explain">{copy.macTooOld}</p>
  {:else if devices.length === 0}
    <p class="explain">{copy.noDevicesYet}</p>
  {:else}
    <ul class="list">
      {#each devices as device, index (device.id)}
        {@const tabs = remoteTabsIn(device, app.library, app.library.currentSpaceId)}
        {@const all = whole.has(device.id)}
        {@const rows = all ? tabs : tabs.slice(0, FIRST_REMOTE_TABS)}
        {@const open = !app.folded[device.id]}
        {@const when = seen(seenAt(device, app.library))}
        <li>
          <h3>
            <button
              type="button"
              class="device"
              aria-expanded={open}
              aria-controls={`${uid}-${index}`}
              onclick={() => app.toggleDevice(device.id)}
              onkeydown={keydown}
            >
              <Icon icon={kindIcon(device.kind)} size={18} />
              <span class="name">{device.name}</span>
              {#if when}<span class="seen">{when}</span>{/if}
              <Icon icon={open ? ArrowDown01Icon : ArrowRight01Icon} size={14} />
            </button>
          </h3>
          {#if open}
            <ul id={`${uid}-${index}`} class="tabs" aria-label={device.name}>
              {#each rows as tab, at (`${at}:${tab.url}`)}
                {@const title = titleOf(tab, copy.untitled)}
                <li>
                  <button
                    type="button"
                    class="remote"
                    data-front={tab.active}
                    aria-label={copy.openOnDevice(title, device.name)}
                    onclick={() => void app.openRemote(tab.url, tab.title)}
                    onkeydown={keydown}
                  >
                    <TabMark item={tab} />
                    <span class="text">
                      <span class="title">{title}</span>
                      <span class="host">{hostOf(tab.url)}</span>
                    </span>
                  </button>
                </li>
              {:else}
                <li class="none">{copy.noTabsThere}</li>
              {/each}
              {#if tabs.length > FIRST_REMOTE_TABS}
                <li>
                  <button
                    type="button"
                    class="more"
                    aria-expanded={all}
                    onclick={() => (all ? whole.delete(device.id) : whole.add(device.id))}
                    onkeydown={keydown}
                    >{all
                      ? copy.showFewerTabs(device.name)
                      : copy.showAllTabs(tabs.length, device.name)}</button
                  >
                </li>
              {/if}
            </ul>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .devices {
    display: grid;
    gap: 4px;
  }

  .explain {
    margin: 0;
    padding: 4px 8px 8px;
    color: var(--color-muted);
    font-size: 0.875rem;
    line-height: 1.45;
  }

  .explain p {
    margin: 0 0 8px;
  }

  .link {
    min-height: 44px;
    padding: 0 14px;
    border: 0;
    border-radius: var(--radius-control);
    background: var(--color-control);
    color: var(--color-on-control);
    font-weight: 600;
    box-shadow: var(--shadow-control);
  }

  .list,
  .tabs {
    display: grid;
    gap: 2px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  h3 {
    margin: 0;
    font-size: inherit;
    font-weight: inherit;
  }

  .device {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-height: 44px;
    padding: 0 8px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-text);
    font-weight: 600;
    text-align: start;
  }

  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .seen {
    flex: none;
    color: var(--color-muted);
    font-size: 0.75rem;
    font-weight: 450;
  }

  .remote {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    min-height: 44px;
    padding: 4px 8px 4px 16px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-label-secondary);
    text-align: start;
  }

  .more {
    width: 100%;
    min-height: 44px;
    padding: 0 8px 0 16px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-text);
    font-weight: 550;
    text-align: start;
  }

  .device:active,
  .remote:active,
  .more:active {
    background: var(--row-pressed);
  }

  .text {
    display: grid;
    flex: 1;
    min-width: 0;
  }

  .title,
  .host {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .host {
    color: var(--color-muted);
    font-size: 0.75rem;
  }

  .remote[data-front="true"] .title {
    color: var(--color-text);
    font-weight: 550;
  }

  .none {
    padding: 8px 16px;
    color: var(--color-muted);
    font-size: 0.8125rem;
  }
</style>
