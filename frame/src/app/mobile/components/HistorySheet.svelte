<script lang="ts">
  import { Cancel01Icon, Clock01Icon, Search01Icon } from "@hugeicons/core-free-icons";
  import { onMount, untrack } from "svelte";
  import Button from "$shared/ui/Button";
  import EmptyState from "$shared/ui/EmptyState";
  import Icon from "$shared/ui/Icon";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { HistoryModel } from "../history.svelte";
  import type { Transport } from "../ipc";
  import {
    clockTime,
    dayLabel,
    groupByDay,
    hostOf,
    titleOf,
    type ClearSpan,
  } from "../model/format";
  import Sheet from "./Sheet.svelte";

  let { app, transport, wide }: { app: MobileController; transport: Transport; wide: boolean } =
    $props();

  const uid = $props.id();
  const model = untrack(() => new HistoryModel(transport));
  let clearing = $state(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const now = Math.floor(Date.now() / 1000);
  const groups = $derived(groupByDay(model.entries));
  const spans: Array<{ span: ClearSpan; label: string }> = [
    { span: "hour", label: copy.clearHour },
    { span: "today", label: copy.clearToday },
    { span: "week", label: copy.clearWeek },
    { span: "all", label: copy.clearAll },
  ];

  onMount(() => {
    void model.reload("");
    return () => clearTimeout(timer);
  });

  function search(text: string) {
    clearTimeout(timer);
    timer = setTimeout(() => void model.reload(text), 120);
  }

  async function clear(span: ClearSpan) {
    clearing = false;
    if (!(await model.clear(span))) app.say(copy.failed);
  }

  async function forget(url: string) {
    if (!(await model.forget(url))) app.say(copy.failed);
  }
</script>

<Sheet title={copy.history} {wide} onclose={() => app.close()}>
  <div class="tools">
    <label class="search">
      <Icon icon={Search01Icon} size={16} />
      <span class="sr-only">{copy.historySearch}</span>
      <input
        type="search"
        placeholder={copy.historySearch}
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
        enterkeyhint="search"
        oninput={(event) => search(event.currentTarget.value)}
      />
    </label>
  </div>

  {#if clearing}
    <section class="clear" aria-labelledby={`${uid}-clear`}>
      <h3 id={`${uid}-clear`}>{copy.clearTitle}</h3>
      {#each spans as choice (choice.span)}
        <Button variant="danger" onclick={() => void clear(choice.span)}>{choice.label}</Button>
      {/each}
      <Button variant="ghost" onclick={() => (clearing = false)}>{copy.cancel}</Button>
    </section>
  {:else if model.entries.length}
    {#each groups as group (group.day)}
      <section class="day" aria-label={dayLabel(group.day, now)}>
        <h3>{dayLabel(group.day, now)}</h3>
        <ul>
          {#each group.entries as entry (entry.id)}
            {@const title = titleOf(entry, entry.url)}
            <li class="entry">
              <button type="button" class="visit" onclick={() => void app.visit(entry.url)}>
                <span class="copy">
                  <span class="title">{title}</span>
                  <span class="sub">{hostOf(entry.url)} · {clockTime(entry.visitedAt)}</span>
                </span>
              </button>
              <button
                type="button"
                class="forget"
                aria-label={copy.forget(title)}
                onclick={() => void forget(entry.url)}
              >
                <Icon icon={Cancel01Icon} size={15} />
              </button>
            </li>
          {/each}
        </ul>
      </section>
    {/each}
    {#if !model.done}
      <div class="more">
        <Button variant="ghost" pending={model.loading} onclick={() => void model.more()}
          >{copy.loadMore}</Button
        >
      </div>
    {/if}
  {:else if !model.loading}
    <EmptyState
      title={model.query.trim() ? copy.historyNoMatch : copy.historyEmptyTitle}
      description={model.query.trim() ? "" : copy.historyEmptyBody}
    >
      {#snippet icon()}<Icon icon={Clock01Icon} size={20} />{/snippet}
    </EmptyState>
  {/if}

  {#snippet footer()}
    <Button variant="danger" disabled={clearing} onclick={() => (clearing = true)}
      >{copy.clearHistory}</Button
    >
  {/snippet}
</Sheet>

<style>
  .tools {
    position: sticky;
    top: 0;
    z-index: 1;
    padding: 0 16px 8px;
    background: inherit;
  }

  .search {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 44px;
    padding-inline: 12px;
    border-radius: var(--radius-control);
    background: var(--color-field);
    color: var(--color-muted);
  }

  .search:focus-within {
    box-shadow: var(--shadow-field-focus);
  }

  input {
    flex: 1;
    min-width: 0;
    height: 44px;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--color-text);
    font-size: 1rem;
  }

  input::placeholder {
    color: var(--color-faint);
  }

  .day {
    padding: 0 8px;
  }

  h3 {
    margin: 14px 12px 4px;
    color: var(--color-muted);
    font-size: 0.8125rem;
    font-weight: 600;
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .entry {
    display: flex;
    align-items: center;
  }

  .visit {
    flex: 1;
    min-width: 0;
    min-height: 52px;
    padding: 6px 12px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-text);
    text-align: start;
  }

  .visit:active {
    background: var(--row-pressed);
  }

  .copy {
    display: grid;
    gap: 1px;
  }

  .title,
  .sub {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .sub {
    color: var(--color-muted);
    font-size: 0.8125rem;
  }

  .forget {
    display: grid;
    place-items: center;
    flex: none;
    width: 44px;
    height: 44px;
    border: 0;
    border-radius: var(--radius-capsule);
    background: transparent;
    color: var(--color-faint);
  }

  .forget:active {
    background: var(--color-fill-pressed);
    color: var(--color-text);
  }

  .more {
    display: flex;
    justify-content: center;
    padding: 12px 0 20px;
  }

  .clear {
    display: grid;
    gap: 8px;
    padding: 8px 16px 20px;
  }

  .clear h3 {
    margin: 4px 0;
    color: var(--color-text);
    font-size: 1rem;
  }
</style>
