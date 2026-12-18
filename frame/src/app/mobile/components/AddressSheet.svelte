<script lang="ts">
  import {
    ArrowUpRight01Icon,
    Clock01Icon,
    Globe02Icon,
    IncognitoIcon,
    LayoutGridIcon,
    Search01Icon,
  } from "@hugeicons/core-free-icons";
  import { onMount, untrack } from "svelte";
  import Icon from "$shared/ui/Icon";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import type { HistoryEntry, Transport } from "../ipc";
  import { isBlank, titleOf } from "../model/format";
  import {
    buildSuggestions,
    suggestionHost,
    suggestionKey,
    type Suggestion,
  } from "../model/suggestions";
  import Sheet from "./Sheet.svelte";

  let { app, transport, wide }: { app: MobileController; transport: Transport; wide: boolean } =
    $props();

  // Where the sheet was opened for is fixed for its life; it is remounted
  // when the target changes.
  const { editing, isPrivate } = untrack(() => {
    const target = app.target;
    const editing = target.kind === "active" ? app.activeTab : null;
    return {
      editing,
      isPrivate: target.kind === "new" ? target.private : (editing?.private ?? false),
    };
  });
  let value = $state(editing && !isBlank(editing.url) ? editing.url : "");
  let input: HTMLInputElement | undefined = $state();
  let history = $state<HistoryEntry[]>([]);
  let recent = $state<HistoryEntry[]>([]);
  let generation = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const engine = $derived(copy.engines[app.state.settings.searchEngine]);
  const rows = $derived(
    buildSuggestions(value, {
      engine: app.state.settings.searchEngine,
      tabs: app.state.tabs,
      history,
      editingId: editing?.id ?? null,
    }),
  );

  onMount(() => {
    input?.select();
    if (!isPrivate)
      void transport
        .invoke("history_page", { before: null, limit: 8 })
        .then((entries) => (recent = entries))
        .catch(() => undefined);
    return () => clearTimeout(timer);
  });

  // Private typing never reads history: what is typed there stays there.
  function typed(text: string) {
    clearTimeout(timer);
    const query = text.trim();
    const asked = ++generation;
    if (!query || isPrivate) {
      history = [];
      return;
    }
    timer = setTimeout(() => {
      transport
        .invoke("history_search", { query, limit: 12 })
        .then((entries) => {
          if (asked === generation) history = entries;
        })
        .catch(() => undefined);
    }, 90);
  }

  function choose(row: Suggestion) {
    switch (row.kind) {
      case "go":
      case "search":
        void app.submit(row.input);
        return;
      case "tab":
        void app.activate(row.tab.id);
        return;
      case "history":
        void app.submit(row.entry.url);
    }
  }

  function label(row: Suggestion): string {
    switch (row.kind) {
      case "go":
        return copy.goTo(row.input);
      case "search":
        return copy.searchFor(row.input, engine);
      case "tab":
        return titleOf(row.tab, copy.untitled);
      case "history":
        return titleOf(row.entry, row.entry.url);
    }
  }
</script>

<Sheet title={copy.addressLabel} {wide} onclose={() => app.close()}>
  {#snippet header()}
    <form
      class="field-row"
      role="search"
      onsubmit={(event) => {
        event.preventDefault();
        void app.submit(value);
      }}
    >
      <label class="field" data-private={isPrivate}>
        <Icon icon={isPrivate ? IncognitoIcon : Search01Icon} size={17} />
        <span class="sr-only">{copy.addressLabel}</span>
        <input
          bind:this={input}
          bind:value
          data-autofocus
          type="search"
          enterkeyhint="go"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          placeholder={isPrivate ? copy.privateAddressPlaceholder : copy.addressPlaceholder}
          oninput={(event) => typed(event.currentTarget.value)}
        />
      </label>
      <button class="cancel" type="button" onclick={() => app.close()}>{copy.cancel}</button>
    </form>
  {/snippet}

  {#if rows.length}
    <ul class="rows" aria-label={copy.suggestions}>
      {#each rows as row (suggestionKey(row))}
        <li>
          <button type="button" class="row" onclick={() => choose(row)}>
            <span class="glyph" aria-hidden="true">
              <Icon
                icon={row.kind === "go"
                  ? Globe02Icon
                  : row.kind === "search"
                    ? Search01Icon
                    : row.kind === "tab"
                      ? LayoutGridIcon
                      : Clock01Icon}
                size={18}
              />
            </span>
            <span class="copy">
              <span class="title">{label(row)}</span>
              {#if suggestionHost(row)}<span class="sub"
                  >{row.kind === "tab" ? `${copy.switchToTab} · ` : ""}{suggestionHost(row)}</span
                >{/if}
            </span>
            {#if row.kind === "history" || row.kind === "go"}
              <span class="go" aria-hidden="true"><Icon icon={ArrowUpRight01Icon} size={16} /></span
              >
            {/if}
          </button>
        </li>
      {/each}
    </ul>
  {:else if recent.length}
    <h3 class="heading">{copy.recent}</h3>
    <ul class="rows" aria-label={copy.recent}>
      {#each recent as entry (entry.id)}
        <li>
          <button type="button" class="row" onclick={() => void app.submit(entry.url)}>
            <span class="glyph" aria-hidden="true"><Icon icon={Clock01Icon} size={18} /></span>
            <span class="copy">
              <span class="title">{titleOf(entry, entry.url)}</span>
              <span class="sub">{entry.url}</span>
            </span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</Sheet>

<style>
  .field-row {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 10px 8px 10px 12px;
  }

  .field {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    min-width: 0;
    min-height: 44px;
    padding-inline: 14px;
    border-radius: var(--radius-control-large);
    background: var(--color-field);
    color: var(--color-muted);
    box-shadow: var(--shadow-field-focus);
  }

  .field[data-private="true"] {
    background: var(--color-lit-soft);
  }

  input {
    flex: 1;
    min-width: 0;
    height: 44px;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--color-text);
    font-size: 1.0625rem;
  }

  input::placeholder {
    color: var(--color-faint);
  }

  input::-webkit-search-decoration {
    appearance: none;
  }

  .cancel {
    min-height: 44px;
    padding: 0 10px;
    border: 0;
    border-radius: var(--radius-control);
    background: transparent;
    color: var(--color-text);
    font-weight: 550;
  }

  .cancel:active {
    background: var(--color-fill-pressed);
  }

  .heading {
    margin: 12px 20px 4px;
    color: var(--color-muted);
    font-size: 0.8125rem;
    font-weight: 600;
  }

  .rows {
    margin: 0;
    padding: 4px 8px 16px;
    list-style: none;
  }

  .row {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    min-height: 52px;
    padding: 6px 12px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-text);
    text-align: start;
  }

  .row:active {
    background: var(--row-pressed);
  }

  .glyph {
    display: grid;
    place-items: center;
    flex: none;
    width: 2rem;
    height: 2rem;
    border-radius: var(--radius-inset);
    background: var(--color-fill);
    color: var(--color-muted);
  }

  .copy {
    display: grid;
    gap: 1px;
    flex: 1;
    min-width: 0;
  }

  .title,
  .sub {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .title {
    font-size: 1rem;
  }

  .sub {
    color: var(--color-muted);
    font-size: 0.8125rem;
  }

  .go {
    color: var(--color-faint);
  }
</style>
