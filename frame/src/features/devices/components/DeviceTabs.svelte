<script lang="ts">
  import { ArrowRight01Icon, LaptopIcon, SmartPhone01Icon } from "@hugeicons/core-free-icons";
  import {
    devices,
    devicesCopy as copy,
    FIRST_ROWS,
    hostOf,
    seenAgo,
    tabsInSpace,
  } from "$domain/devices";
  import { tabs } from "$domain/tabs";
  import { commands, type SyncDeviceTab, type SyncDeviceTabs } from "$shared/ipc/bindings";
  import Icon from "$shared/ui/Icon";
  import { SvelteSet } from "svelte/reactivity";

  // Devices start open; the owner's choice holds while the window runs.
  const collapsed = new SvelteSet<string>();
  const expanded = new SvelteSet<string>();

  $effect(() => devices.watch());

  const spaceIds = $derived(tabs.spaces().map((space) => space.id));
  const now = $derived.by(() => {
    void devices.list();
    return Math.floor(Date.now() / 1000);
  });

  function toggle(set: SvelteSet<string>, id: string) {
    if (!set.delete(id)) set.add(id);
  }

  function meta(device: SyncDeviceTabs) {
    return device.last_seen === null
      ? copy.notSeen(device.kind)
      : copy.seen(device.kind, seenAgo(device.last_seen, now));
  }

  function open(tab: SyncDeviceTab) {
    void commands.browserOpenUrl(tab.url, true).catch(() => undefined);
  }
</script>

<!-- Only the shared profile's windows show other devices: a private window
     keeps to itself, and another profile is not the one they share. -->
{#if devices.shares(tabs.profile()?.id)}
  <section class="devices" aria-label={copy.groupLabel}>
    <h2 class="devices-heading">{copy.heading}</h2>
    {#each devices.list() as device (device.id)}
      {@const shown = tabsInSpace(device.tabs, tabs.activeSpaceId(), spaceIds)}
      {@const open_ = !collapsed.has(device.id)}
      {@const all = expanded.has(device.id)}
      {@const rows = all ? shown : shown.slice(0, FIRST_ROWS)}
      <div class="device">
        <button
          type="button"
          class="device-head"
          aria-expanded={open_}
          aria-controls={`device-tabs-${device.id}`}
          onclick={() => toggle(collapsed, device.id)}
        >
          <span class="chevron" data-open={open_} aria-hidden="true"
            ><Icon icon={ArrowRight01Icon} size={12} /></span
          >
          <span class="glyph" aria-hidden="true"
            ><Icon icon={device.kind === "Mac" ? LaptopIcon : SmartPhone01Icon} size={15} /></span
          >
          <span class="device-text">
            <span class="device-name">{device.name}</span>
            <span class="device-meta">{meta(device)}</span>
          </span>
        </button>
        <div id={`device-tabs-${device.id}`} hidden={!open_}>
          {#if open_}
            {#if rows.length}
              <ul class="device-tabs" aria-label={copy.tabsOf(device.name)}>
                {#each rows as tab, at (`${at}:${tab.url}`)}
                  <li>
                    <button
                      type="button"
                      class="device-tab"
                      title={tab.url}
                      aria-label={copy.open(tab.title || hostOf(tab.url), device.name)}
                      onclick={() => open(tab)}
                    >
                      <span class="tab-title">{tab.title || hostOf(tab.url)}</span>
                      <span class="tab-host"
                        >{hostOf(tab.url)}{#if tab.active}<span class="front">
                            · {copy.inFront}</span
                          >{/if}</span
                      >
                    </button>
                  </li>
                {/each}
              </ul>
              {#if shown.length > FIRST_ROWS}
                <button
                  type="button"
                  class="show-all"
                  aria-expanded={all}
                  onclick={() => toggle(expanded, device.id)}
                  >{all ? copy.showFewer : copy.showAll(shown.length)}</button
                >
              {/if}
            {:else}
              <p class="device-empty">{copy.noTabs}</p>
            {/if}
          {/if}
        </div>
      </div>
    {/each}
  </section>
{/if}

<style>
  .devices {
    display: flex;
    flex-direction: column;
    gap: 2px;
    margin-block-start: 8px;
    padding-inline: var(--sidebar-inset);
  }

  .devices-heading {
    margin: 0;
    padding: 6px 8px 2px;
    color: var(--color-muted);
    font-size: var(--text-label);
    font-weight: 500;
  }

  .device-head,
  .device-tab,
  .show-all {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-inline-size: 0;
    min-height: var(--row-sidebar);
    padding-inline: 8px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-text);
    font: inherit;
    font-size: var(--sidebar-row-text);
    text-align: start;
    cursor: default;
    transition: background-color var(--motion-fast) var(--ease-out);
  }

  .chevron {
    display: grid;
    flex: none;
    color: var(--color-muted);
    place-items: center;
    transition: transform var(--motion-fast) var(--ease-out);
  }

  .chevron[data-open="true"] {
    transform: rotate(90deg);
  }

  .glyph {
    display: grid;
    flex: none;
    color: var(--color-label-secondary);
    place-items: center;
  }

  .device-text,
  .device-tab {
    flex-direction: column;
    align-items: flex-start;
    gap: 0;
  }

  .device-text {
    display: flex;
    flex: 1;
    min-inline-size: 0;
  }

  .device-name,
  .device-meta,
  .tab-title,
  .tab-host {
    max-inline-size: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .device-meta,
  .tab-host,
  .device-empty {
    color: var(--color-muted);
    font-size: var(--text-label);
  }

  .device-tabs {
    display: flex;
    flex-direction: column;
    gap: 1px;
    margin: 0;
    padding: 0 0 0 20px;
    list-style: none;
  }

  .device-tab {
    justify-content: center;
    padding-block: 3px;
  }

  .show-all {
    margin-inline-start: 20px;
    width: calc(100% - 20px);
    color: var(--color-muted);
  }

  .device-empty {
    margin: 0;
    padding: 4px 8px 6px 28px;
  }

  .device-head:hover,
  .device-tab:hover,
  .show-all:hover {
    background: var(--row-hover);
  }

  @media (prefers-reduced-motion: reduce) {
    .device-head,
    .device-tab,
    .show-all,
    .chevron {
      transition: none;
    }
  }
</style>
