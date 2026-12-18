<script lang="ts">
  import { tick } from "svelte";
  import Button from "$shared/ui/Button";
  import SettingsGroup from "$shared/ui/SettingsGroup";
  import Switch from "$shared/ui/Switch";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { relativeTime } from "../model/format";

  let { app }: { app: MobileController } = $props();

  const library = $derived(app.library);
  const sync = $derived(library.sync);
  /** The restore record the Mac keeps; every device reads the same. */
  const days = 30;
  const now = () => Math.floor(Date.now() / 1000);
  let list: HTMLElement | undefined = $state();
  let restoring = $state<number | null>(null);

  const status = $derived.by(() => {
    if (sync.macSupported === false) return { text: copy.macTooOld, error: true };
    if (sync.lastError) return { text: sync.lastError, error: true };
    if (sync.lastExchangeAt)
      return { text: copy.spacesSynced(relativeTime(sync.lastExchangeAt, now())), error: false };
    return { text: copy.spacesNotSynced, error: false };
  });

  /** Restores a record; the focus goes to the next row's button, as the row leaves. */
  async function restore(entry: number, at: number) {
    restoring = entry;
    try {
      if (!(await app.restoreRemoved(entry))) return;
    } finally {
      restoring = null;
    }
    await tick();
    const buttons = [...(list?.querySelectorAll<HTMLElement>("button") ?? [])];
    (buttons[at] ?? buttons.at(-1))?.focus();
  }
</script>

<SettingsGroup title={copy.spaces} description={copy.carefulHelp}>
  {#if app.paired}
    <div class="row status">
      <span class:error={status.error} role="status">{status.text}</span>
      {#if sync.pendingEdits > 0}<span>{copy.editsWaiting(sync.pendingEdits)}</span>{/if}
      {#if sync.saveError}<span class="error" role="alert">{sync.saveError}</span>{/if}
    </div>
  {/if}
  <div class="row">
    <Switch
      label={copy.careful}
      checked={library.carefulDeletes}
      onchange={(on) => void app.setCarefulDeletes(on)}
    />
  </div>
</SettingsGroup>

{#if app.paired}
  <SettingsGroup title={copy.recentlyRemoved} description={copy.recentlyRemovedHelp(days)}>
    {#if library.trash.length}
      <ul class="removed" aria-label={copy.recentlyRemoved} bind:this={list}>
        {#each library.trash as entry, at (entry.id)}
          <li class="row entry">
            <span class="what">
              <strong>{entry.name}</strong>
              <span
                >{entry.kind === "space"
                  ? copy.spaceCount(entry.count)
                  : copy.inSpace(entry.spaceName)}</span
              >
              <span>{copy.removedOn(entry.by, relativeTime(entry.removedAt, now()))}</span>
            </span>
            <Button
              variant="secondary"
              pending={restoring === entry.id}
              aria-label={copy.restoreNamed(entry.name)}
              onclick={() => void restore(entry.id, at)}>{copy.restore}</Button
            >
          </li>
        {/each}
      </ul>
    {:else}
      <p class="row none">{copy.nothingRemoved}</p>
    {/if}
  </SettingsGroup>
{/if}

<style>
  .row {
    position: relative;
    padding: 12px 16px;
  }

  .row + .row::before {
    content: "";
    position: absolute;
    inset-inline: 16px 0;
    top: 0;
    height: 1px;
    background: var(--color-border);
  }

  .status {
    display: grid;
    gap: 2px;
    color: var(--color-muted);
    font-size: 0.875rem;
  }

  .error {
    color: var(--color-danger);
  }

  .removed {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .entry {
    display: flex;
    align-items: center;
    gap: 12px;
  }

  .what {
    display: grid;
    flex: 1;
    min-width: 0;
    gap: 2px;
    color: var(--color-muted);
    font-size: 0.8125rem;
  }

  .what strong {
    overflow: hidden;
    color: var(--color-text);
    font-size: 0.9375rem;
    font-weight: 600;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .none {
    margin: 0;
    color: var(--color-muted);
    font-size: 0.875rem;
  }
</style>
