<script lang="ts">
  import { ClipboardIcon } from "@hugeicons/core-free-icons";
  import { onMount, tick } from "svelte";
  import Button from "$shared/ui/Button";
  import Icon from "$shared/ui/Icon";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import type { ConnectionInfo, Transport } from "../ipc";
  import {
    DEFAULT_REQUEST_CAP,
    DEFAULT_TOKEN_CAP,
    MAX_REQUEST_CAP,
    MAX_TOKEN_CAP,
    capReached,
    formatCount,
    isConnectionBase,
    isConnectionName,
    parseCap,
  } from "../model/applets";

  let { app, transport, applet }: { app: MobileController; transport: Transport; applet: string } =
    $props();

  const uid = $props.id();
  let connections = $state<ConnectionInfo[]>([]);
  /** The connection being changed, "" while adding one, or null. */
  let editing = $state<string | null>(null);
  let name = $state("");
  let base = $state("");
  let key = $state("");
  let tokenCap = $state("");
  let requestCap = $state("");
  let error = $state<string | null>(null);
  let saving = $state(false);
  let confirming = $state<string | null>(null);
  let nameField = $state<HTMLInputElement>();
  let baseField = $state<HTMLInputElement>();
  let addButton = $state<HTMLButtonElement>();
  let summary = $state<HTMLElement>();

  const editId = (connection: string) => `${uid}-${connection}-edit`;
  const askId = (connection: string) => `${uid}-${connection}-ask`;
  const confirmId = (connection: string) => `${uid}-${connection}-confirm`;

  /** Once the controls have changed, focus goes to the one with `id`, or
   *  the Add button, or the summary: never to the page's body. */
  function focusAfter(id: string | null): void {
    void tick().then(() => {
      const target = (id && document.getElementById(id)) || addButton || summary;
      target?.focus();
    });
  }

  const adding = $derived(editing === "");
  const nameOk = $derived(isConnectionName(name));
  const baseOk = $derived(isConnectionBase(base));
  const tokens = $derived(parseCap(tokenCap, MAX_TOKEN_CAP));
  const requests = $derived(parseCap(requestCap, MAX_REQUEST_CAP));
  const ready = $derived(
    nameOk && baseOk && tokens !== null && requests !== null && (!adding || key.trim() !== ""),
  );

  /** A cap as the list shows it: the number, or "no cap". */
  const capText = (cap: number) => (cap === 0 ? copy.connectionNoCap : formatCount(cap));

  async function refresh(): Promise<void> {
    try {
      connections = await transport.invoke("applet_connections_list", { name: applet });
    } catch {
      // The list stays as it was.
    }
  }

  onMount(() => void refresh());

  function start(connection: ConnectionInfo | null): void {
    confirming = null;
    error = null;
    key = "";
    editing = connection?.name ?? "";
    name = connection?.name ?? "";
    base = connection?.base ?? "";
    tokenCap = String(connection?.tokenCap ?? DEFAULT_TOKEN_CAP);
    requestCap = String(connection?.requestCap ?? DEFAULT_REQUEST_CAP);
    queueMicrotask(() => (connection ? baseField : nameField)?.focus());
  }

  function stop(): void {
    const was = editing;
    editing = null;
    name = "";
    base = "";
    key = "";
    tokenCap = "";
    requestCap = "";
    error = null;
    focusAfter(was ? editId(was) : null);
  }

  function ask(connection: string): void {
    confirming = connection;
    focusAfter(confirmId(connection));
  }

  function keep(connection: string): void {
    confirming = null;
    focusAfter(askId(connection));
  }

  async function pasteKey(): Promise<void> {
    try {
      key = (await navigator.clipboard.readText()).trim();
    } catch {
      // The person declined the paste; the field stays as it was.
    }
  }

  async function save(): Promise<void> {
    if (!ready || saving) return;
    saving = true;
    error = null;
    try {
      connections = await transport.invoke("applet_connection_save", {
        applet,
        name: name.trim(),
        base: base.trim(),
        key: key.trim() === "" ? null : key,
        tokenCap: tokens ?? undefined,
        requestCap: requests ?? undefined,
      });
      stop();
    } catch (failure) {
      error =
        typeof failure === "string"
          ? failure
          : failure instanceof Error
            ? failure.message
            : copy.failed;
    } finally {
      key = "";
      saving = false;
    }
  }

  async function remove(connection: string): Promise<void> {
    confirming = null;
    try {
      connections = await transport.invoke("applet_connection_remove", {
        applet,
        name: connection,
      });
    } catch {
      app.say(copy.failed);
      await refresh();
    }
    focusAfter(null);
  }
</script>

<details class="connections">
  <summary bind:this={summary} aria-label={copy.connectionsSummary(applet, connections.length)}
    >{copy.connections} ({connections.length})</summary
  >
  <p class="help">{copy.connectionsHelp(applet)}</p>
  <ul aria-label={copy.connectionsOf(applet, connections.length)}>
    {#each connections as connection (connection.name)}
      <li>
        <div class="what">
          <strong>{connection.name}</strong>
          <span>{connection.base}</span>
          {#if connection.usage}
            <span
              >{copy.connectionToday(
                formatCount(connection.usage.tokensToday),
                capText(connection.usage.tokenCap),
                formatCount(connection.usage.requestsToday),
                capText(connection.usage.requestCap),
              )}</span
            >
            {#if capReached(connection.usage)}
              <span class="warning">{copy.connectionCapReached}</span>
            {/if}
          {/if}
          {#if connection.tokenCap === 0}
            <span class="warning">{copy.connectionNoTokenCap}</span>
          {/if}
          {#if connection.requestCap === 0}
            <span class="warning">{copy.connectionNoRequestCap}</span>
          {/if}
        </div>
        <div class="buttons">
          <Button
            id={editId(connection.name)}
            variant="secondary"
            aria-label={copy.connectionEdit(connection.name)}
            onclick={() => start(connection)}>{copy.edit}</Button
          >
          {#if confirming === connection.name}
            <span class="confirm" id={`${uid}-${connection.name}-remove`}
              >{copy.connectionRemoveConfirm(connection.name, applet)}</span
            >
            <Button
              id={confirmId(connection.name)}
              variant="danger"
              aria-describedby={`${uid}-${connection.name}-remove`}
              onclick={() => void remove(connection.name)}
              >{copy.connectionRemove(connection.name)}</Button
            >
            <Button variant="ghost" onclick={() => keep(connection.name)}>{copy.cancel}</Button>
          {:else}
            <Button
              id={askId(connection.name)}
              variant="ghost"
              aria-label={copy.connectionRemove(connection.name)}
              onclick={() => ask(connection.name)}>{copy.remove}</Button
            >
          {/if}
        </div>
      </li>
    {:else}
      <li class="empty">{copy.connectionsEmpty}</li>
    {/each}
  </ul>
  {#if editing === null}
    <Button bind:ref={addButton} variant="secondary" onclick={() => start(null)}
      >{copy.addConnection}</Button
    >
  {:else}
    <form
      aria-label={adding ? copy.addConnection : copy.connectionEdit(editing)}
      onsubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      <label for={`${uid}-name`}>{copy.connectionName}</label>
      <input
        id={`${uid}-name`}
        bind:this={nameField}
        bind:value={name}
        type="text"
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
        readonly={!adding}
        aria-describedby={`${uid}-name-help`}
        aria-invalid={name !== "" && !nameOk}
      />
      <p id={`${uid}-name-help`}>{copy.connectionNameHelp}</p>
      <label for={`${uid}-base`}>{copy.connectionBase}</label>
      <input
        id={`${uid}-base`}
        bind:this={baseField}
        bind:value={base}
        type="url"
        inputmode="url"
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
        placeholder={copy.connectionBasePlaceholder}
        aria-describedby={`${uid}-base-help`}
        aria-invalid={base !== "" && !baseOk}
      />
      <p id={`${uid}-base-help`}>{copy.connectionBaseHelp}</p>
      <label for={`${uid}-key`}>{copy.connectionKey}</label>
      <div class="key">
        <input
          id={`${uid}-key`}
          bind:value={key}
          type="password"
          autocomplete="off"
          autocapitalize="off"
          spellcheck="false"
          aria-describedby={`${uid}-key-help`}
        />
        <button
          type="button"
          class="paste"
          aria-label={copy.connectionPasteKey}
          onclick={() => void pasteKey()}
        >
          <Icon icon={ClipboardIcon} size={16} />
          <span>{copy.paste}</span>
        </button>
      </div>
      <p id={`${uid}-key-help`}>{adding ? copy.connectionKeyHelp : copy.connectionKeyKeep}</p>
      <p id={`${uid}-caps-help`}>{copy.connectionCapsHelp}</p>
      <label for={`${uid}-tokens`}>{copy.connectionTokenCap}</label>
      <input
        id={`${uid}-tokens`}
        bind:value={tokenCap}
        type="text"
        inputmode="numeric"
        autocomplete="off"
        spellcheck="false"
        aria-describedby={`${uid}-caps-help ${uid}-tokens-note`}
        aria-invalid={tokens === null}
      />
      {#if tokens === null}
        <p id={`${uid}-tokens-note`} class="error">{copy.connectionCapInvalid}</p>
      {:else if tokens === 0}
        <p id={`${uid}-tokens-note`} class="warning">{copy.connectionNoTokenCap}</p>
      {/if}
      <label for={`${uid}-requests`}>{copy.connectionRequestCap}</label>
      <input
        id={`${uid}-requests`}
        bind:value={requestCap}
        type="text"
        inputmode="numeric"
        autocomplete="off"
        spellcheck="false"
        aria-describedby={`${uid}-caps-help ${uid}-requests-note`}
        aria-invalid={requests === null}
      />
      {#if requests === null}
        <p id={`${uid}-requests-note`} class="error">{copy.connectionCapInvalid}</p>
      {:else if requests === 0}
        <p id={`${uid}-requests-note`} class="warning">{copy.connectionNoRequestCap}</p>
      {/if}
      {#if error}
        <p class="error" role="alert">{error}</p>
      {/if}
      <div class="buttons">
        <Button type="submit" variant="primary" pending={saving} disabled={!ready}
          >{adding ? copy.connectionAdd : copy.connectionSave}</Button
        >
        <Button variant="ghost" onclick={stop}>{copy.cancel}</Button>
      </div>
    </form>
  {/if}
</details>

<style>
  .connections {
    display: grid;
    gap: 8px;
  }

  .connections :global(.ui-button) {
    min-height: 44px;
    min-width: 44px;
  }

  summary {
    min-height: 44px;
    display: flex;
    align-items: center;
    color: var(--color-text);
    font-size: 0.875rem;
    font-weight: 600;
    cursor: pointer;
  }

  ul {
    display: grid;
    gap: 10px;
    margin: 0 0 10px;
    padding: 0;
    list-style: none;
  }

  li {
    display: grid;
    gap: 6px;
  }

  .what {
    display: grid;
    gap: 2px;
  }

  .what span,
  .empty,
  .help,
  form p {
    margin: 0;
    color: var(--color-muted);
    font-size: 0.875rem;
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
    font-size: 0.875rem;
  }

  form {
    display: grid;
    gap: 6px;
    margin-top: 8px;
  }

  label {
    color: var(--color-text);
    font-size: 0.875rem;
    font-weight: 600;
  }

  input {
    min-width: 0;
    height: 44px;
    padding-inline: 12px;
    border: 0;
    border-radius: var(--radius-control);
    outline: none;
    background: var(--color-field);
    color: var(--color-text);
    font-size: 0.9375rem;
  }

  input:focus-visible {
    box-shadow: var(--shadow-field-focus);
  }

  input[readonly] {
    color: var(--color-muted);
  }

  input::placeholder {
    color: var(--color-faint);
  }

  .key {
    display: flex;
    align-items: center;
    gap: 6px;
    border-radius: var(--radius-control);
    background: var(--color-field);
  }

  .key:focus-within {
    box-shadow: var(--shadow-field-focus);
  }

  .key input {
    flex: 1;
    box-shadow: none;
  }

  .paste {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-height: 44px;
    min-width: 44px;
    padding: 0 14px;
    border: 0;
    border-radius: var(--radius-control);
    background: transparent;
    color: var(--color-text);
    font-size: 0.875rem;
    font-weight: 600;
  }

  .paste:active {
    background: var(--color-fill-pressed);
  }

  .error {
    color: var(--color-danger);
  }

  .what .warning,
  form p.warning {
    color: var(--color-text);
    font-weight: 600;
  }
</style>
