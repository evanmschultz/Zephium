<script lang="ts">
  import { onMount, tick } from "svelte";
  import { commands, type AppletSummary } from "$shared/ipc/bindings";
  import * as notices from "$session/notice.svelte";
  import Button from "$shared/ui/Button";
  import Icon from "$shared/ui/Icon";
  import SettingsGroup from "$shared/ui/SettingsGroup";
  import ClipboardIcon from "@hugeicons/core-free-icons/ClipboardIcon";
  import AppletConnections from "../applets/AppletConnections.svelte";
  import { appletsCopy as copy, isAppletLink, syncLine, unsent } from "../../lib/applets";

  /** How often the list is read again while this page is open: a sync
   *  round the Mac starts on its own shows here. */
  const REFRESH_MS = 4000;

  const uid = $props.id();
  let applets = $state.raw<AppletSummary[]>([]);
  let link = $state("");
  let adding = $state(false);
  let addError = $state<string | null>(null);
  let syncing = $state<string | null>(null);
  let confirming = $state<string | null>(null);
  let rowError = $state<{ name: string; message: string } | null>(null);
  let now = $state(Date.now());
  let linkField = $state<HTMLInputElement>();
  let epoch = 0;

  async function refresh(): Promise<void> {
    const at = ++epoch;
    try {
      const next = await commands.appletsList();
      if (at === epoch) applets = next;
    } catch {
      // The list stays as it was; the next refresh tries again.
    }
    now = Date.now();
  }

  onMount(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), REFRESH_MS);
    return () => clearInterval(timer);
  });

  async function paste(): Promise<void> {
    try {
      link = (await navigator.clipboard.readText()).trim();
    } catch {
      // The person declined the paste; the field stays as it was.
    }
    linkField?.focus();
  }

  async function add(): Promise<void> {
    addError = null;
    if (!isAppletLink(link)) {
      addError = copy.invalid;
      return;
    }
    adding = true;
    try {
      const answer = await commands.appletPair(link.trim());
      if (answer.kind === "paired") {
        link = "";
        notices.show(answer.message, "data");
        await refresh();
      } else if (answer.kind === "refused") {
        addError = answer.message;
      }
    } catch {
      addError = copy.failed;
    } finally {
      adding = false;
    }
  }

  async function syncNow(name: string): Promise<void> {
    if (syncing) return;
    syncing = name;
    rowError = null;
    try {
      const answer = await commands.appletSyncNow(name);
      if (answer.kind === "synced") {
        applets = applets.map((applet) => (applet.name === name ? answer.applet : applet));
      } else {
        rowError = { name, message: answer.message };
      }
    } catch {
      rowError = { name, message: copy.failed };
    } finally {
      syncing = null;
      now = Date.now();
    }
  }

  function ask(name: string): void {
    confirming = name;
    void tick().then(() => document.getElementById(`${uid}-${name}-confirm`)?.focus());
  }

  function keep(name: string): void {
    confirming = null;
    void tick().then(() => document.getElementById(`${uid}-${name}-ask`)?.focus());
  }

  async function remove(name: string): Promise<void> {
    confirming = null;
    rowError = null;
    const at = applets.findIndex((applet) => applet.name === name);
    const next = applets[at + 1] ?? applets[at - 1];
    try {
      const answer = await commands.appletRemove(name);
      if (answer.kind === "refused") {
        rowError = { name, message: answer.message };
        return;
      }
      notices.show(copy.removed(name), "data");
    } catch {
      rowError = { name, message: copy.failed };
      return;
    }
    await refresh();
    await tick();
    // The row is gone: focus goes to the row that took its place, or to Add.
    (next ? document.getElementById(`${uid}-${next.name}-sync`) : linkField)?.focus();
  }
</script>

<SettingsGroup title={copy.group} description={copy.groupNote}>
  {#each applets as applet (applet.name)}
    <div class="row applet">
      <div class="status">
        <h3>{applet.name}</h3>
        <span>{applet.server}</span>
        <span class:error={!!applet.last_error && !applet.syncing}>{syncLine(applet, now)}</span>
        {#if unsent(applet) > 0}
          <span>{copy.unsent(unsent(applet))}</span>
        {/if}
        {#if !applet.ready}
          <span>{copy.notReady}</span>
        {/if}
      </div>
      <div class="buttons">
        <Button
          id={`${uid}-${applet.name}-sync`}
          size="compact"
          variant="secondary"
          aria-label={copy.syncNowLabel(applet.name)}
          pending={syncing === applet.name || applet.syncing}
          onclick={() => void syncNow(applet.name)}>{copy.syncNow}</Button
        >
        {#if confirming === applet.name}
          <span class="confirm" id={`${uid}-${applet.name}-remove`}
            >{copy.removeConfirm(applet.name, unsent(applet))}</span
          >
          <Button
            id={`${uid}-${applet.name}-confirm`}
            size="compact"
            variant="danger"
            aria-describedby={`${uid}-${applet.name}-remove`}
            onclick={() => void remove(applet.name)}>{copy.remove(applet.name)}</Button
          >
          <Button size="compact" variant="ghost" onclick={() => keep(applet.name)}
            >{copy.cancel}</Button
          >
        {:else}
          <Button
            id={`${uid}-${applet.name}-ask`}
            size="compact"
            variant="ghost"
            onclick={() => ask(applet.name)}>{copy.remove(applet.name)}</Button
          >
        {/if}
      </div>
      {#if rowError?.name === applet.name}
        <p class="error" role="alert">{rowError.message}</p>
      {/if}
      <AppletConnections applet={applet.name} />
    </div>
  {:else}
    <div class="row"><span class="empty">{copy.empty}</span></div>
  {/each}
  <div class="row">
    <form
      aria-labelledby={`${uid}-add`}
      onsubmit={(event) => {
        event.preventDefault();
        void add();
      }}
    >
      <h3 id={`${uid}-add`}>{copy.add}</h3>
      <p id={`${uid}-help`}>{copy.pasteHelp}</p>
      <div class="link">
        <label class="sr-only" for={`${uid}-link`}>{copy.linkLabel}</label>
        <input
          id={`${uid}-link`}
          bind:this={linkField}
          bind:value={link}
          type="text"
          inputmode="url"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          placeholder={copy.placeholder}
          aria-describedby={`${uid}-help`}
          aria-invalid={link.trim() !== "" && !isAppletLink(link)}
        />
        <button
          type="button"
          class="paste"
          aria-label={copy.pasteLink}
          onclick={() => void paste()}
        >
          <Icon icon={ClipboardIcon} size={16} />
          <span>{copy.paste}</span>
        </button>
      </div>
      {#if link.trim() && !isAppletLink(link)}
        <p class="error" role="alert">{copy.invalid}</p>
      {:else if addError}
        <p class="error" role="alert">{addError}</p>
      {/if}
      <div>
        <Button
          type="submit"
          size="compact"
          variant="primary"
          pending={adding}
          disabled={!isAppletLink(link)}>{copy.addButton}</Button
        >
      </div>
    </form>
  </div>
</SettingsGroup>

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

  .applet {
    display: grid;
    gap: 10px;
  }

  .status {
    display: grid;
    gap: 2px;
  }

  h3 {
    margin: 0;
    color: var(--color-text);
    font-size: var(--text-body);
    font-weight: 600;
  }

  .status span,
  .empty,
  form p {
    margin: 0;
    color: var(--color-muted);
    font-size: var(--text-label);
    line-height: 1.45;
    overflow-wrap: anywhere;
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  .confirm {
    flex-basis: 100%;
    color: var(--color-muted);
    font-size: var(--text-label);
  }

  form {
    display: grid;
    gap: 8px;
  }

  .link {
    display: flex;
    align-items: center;
    gap: 6px;
    min-height: 32px;
    padding-inline: 10px 0;
    border-radius: var(--radius-control);
    background: var(--color-field);
  }

  .link:focus-within {
    box-shadow: var(--shadow-field-focus);
  }

  .link input {
    flex: 1;
    min-width: 0;
    height: 32px;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--color-text);
    font-size: var(--text-body);
  }

  .link input::placeholder {
    color: var(--color-faint);
  }

  .paste {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-height: 32px;
    padding: 0 12px;
    border: 0;
    border-radius: var(--radius-control);
    background: transparent;
    color: var(--color-text);
    font-size: var(--text-label);
    font-weight: 600;
  }

  .paste:focus-visible {
    outline: 2px solid var(--color-ring);
    outline-offset: 2px;
  }

  .error,
  .status span.error {
    margin: 0;
    color: var(--color-danger);
  }

  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
  }
</style>
