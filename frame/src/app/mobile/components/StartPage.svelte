<script lang="ts">
  import { Search01Icon } from "@hugeicons/core-free-icons";
  import { onMount } from "svelte";
  import Icon from "$shared/ui/Icon";
  import ZephiumTile from "$shared/ui/ZephiumTile";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import type { HistoryEntry, Transport } from "../ipc";
  import { hostOf, titleOf } from "../model/format";
  import KeptItems from "./KeptItems.svelte";
  import TabMark from "./TabMark.svelte";

  let { app, transport }: { app: MobileController; transport: Transport } = $props();

  const uid = $props.id();
  const isPrivate = $derived(app.activeTab?.private ?? false);
  const space = $derived(app.currentSpace);
  let recent = $state<HistoryEntry[]>([]);

  onMount(() => {
    void transport
      .invoke("history_page", { before: null, limit: 6 })
      .then((entries) => (recent = entries))
      .catch(() => undefined);
  });
</script>

<div class="start scrolls">
  <div class="hero">
    <ZephiumTile size={56} />
    <h1>{copy.startTitle}</h1>
    <button
      type="button"
      class="search"
      onclick={() => (app.activeTab ? app.open("search") : app.startNewTab())}
    >
      <Icon icon={Search01Icon} size={18} />
      <span>{isPrivate ? copy.privateAddressPlaceholder : copy.startSearch}</span>
    </button>
  </div>
  {#if space?.essentials.length && !isPrivate}
    <section aria-labelledby={`${uid}-essentials`}>
      <h2 id={`${uid}-essentials`}>{copy.essentials} · {space.name}</h2>
      <KeptItems {app} shelf="essentials" items={space.essentials} layout="tiles" />
    </section>
  {/if}
  {#if recent.length && !isPrivate}
    <section aria-label={copy.recent}>
      <h2>{copy.recent}</h2>
      <ul>
        {#each recent as entry (entry.id)}
          <li>
            <button type="button" class="site" onclick={() => void app.visit(entry.url)}>
              <TabMark item={entry} size="large" />
              <span>{titleOf(entry, hostOf(entry.url))}</span>
            </button>
          </li>
        {/each}
      </ul>
    </section>
  {/if}
</div>

<style>
  .start {
    box-sizing: border-box;
    height: 100%;
    overflow-y: auto;
    padding: 12vh 20px 32px;
    background: var(--color-page);
  }

  .hero {
    display: grid;
    justify-items: center;
    gap: 16px;
    max-width: 34rem;
    margin: 0 auto;
  }

  h1 {
    margin: 0;
    font-size: 1.75rem;
    font-weight: 700;
    letter-spacing: -0.02em;
  }

  .search {
    display: flex;
    align-items: center;
    gap: 10px;
    box-sizing: border-box;
    width: 100%;
    min-height: 52px;
    padding: 0 18px;
    border: 0;
    border-radius: var(--radius-panel);
    background: var(--color-field);
    color: var(--color-muted);
    font-size: 1.0625rem;
    text-align: start;
  }

  .search:active {
    background: var(--color-field-hover);
  }

  section {
    max-width: 34rem;
    margin: 36px auto 0;
  }

  h2 {
    margin: 0 4px 10px;
    color: var(--color-muted);
    font-size: 0.8125rem;
    font-weight: 600;
  }

  ul {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(5rem, 1fr));
    gap: 8px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .site {
    display: grid;
    justify-items: center;
    gap: 6px;
    width: 100%;
    min-height: 44px;
    padding: 8px 4px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-label-secondary);
    font-size: 0.75rem;
  }

  .site span:last-child {
    max-width: 100%;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .site:active {
    background: var(--row-pressed);
  }
</style>
