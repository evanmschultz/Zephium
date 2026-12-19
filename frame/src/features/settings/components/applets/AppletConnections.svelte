<script lang="ts">
  import { onMount, tick } from "svelte";
  import { commands, type AppletConnection, type AppletConnections } from "$shared/ipc/bindings";
  import Button from "$shared/ui/Button";
  import Icon from "$shared/ui/Icon";
  import ClipboardIcon from "@hugeicons/core-free-icons/ClipboardIcon";
  import {
    DEFAULT_REQUEST_CAP,
    DEFAULT_TOKEN_CAP,
    MAX_REQUEST_CAP,
    MAX_TOKEN_CAP,
    appletsCopy as copy,
    capReached,
    capText,
    formatCount,
    isConnectionBase,
    isConnectionName,
    parseCap,
  } from "../../lib/applets";

  let { applet }: { applet: string } = $props();

  const uid = $props.id();
  let connections = $state.raw<AppletConnection[]>([]);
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
  /** Why the last removal did not go through. */
  let removeError = $state<string | null>(null);
  let nameField = $state<HTMLInputElement>();
  let baseField = $state<HTMLInputElement>();
  let addButton = $state<HTMLButtonElement>();
  let summary = $state<HTMLElement>();

  // Applet names are lower-case letters, digits and hyphens, so they make
  // safe element ids.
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

  /** Takes a list answer; a refusal's words come back for the caller. */
  function take(answer: AppletConnections): string | null {
    if (answer.kind === "list") {
      connections = answer.connections;
      return null;
    }
    return answer.message;
  }

  async function refresh(): Promise<void> {
    try {
      take(await commands.appletConnectionsList(applet));
    } catch {
      // The list stays as it was.
    }
  }

  onMount(() => void refresh());

  function start(connection: AppletConnection | null): void {
    confirming = null;
    error = null;
    key = "";
    editing = connection?.name ?? "";
    name = connection?.name ?? "";
    base = connection?.base ?? "";
    tokenCap = String(connection?.token_cap ?? DEFAULT_TOKEN_CAP);
    requestCap = String(connection?.request_cap ?? DEFAULT_REQUEST_CAP);
    void tick().then(() => (connection ? baseField : nameField)?.focus());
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
      const refused = take(
        await commands.appletConnectionSave(
          applet,
          name.trim(),
          base.trim(),
          key.trim() === "" ? null : key,
          tokens,
          requests,
        ),
      );
      if (refused) error = refused;
      else stop();
    } catch {
      error = copy.failed;
    } finally {
      key = "";
      saving = false;
    }
  }

  async function remove(connection: string): Promise<void> {
    confirming = null;
    removeError = null;
    try {
      removeError = take(await commands.appletConnectionRemove(applet, connection));
    } catch {
      removeError = copy.failed;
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
                formatCount(connection.usage.tokens_today),
                capText(connection.usage.token_cap),
                formatCount(connection.usage.requests_today),
                capText(connection.usage.request_cap),
              )}</span
            >
            {#if capReached(connection.usage)}
              <span class="warning">{copy.connectionCapReached}</span>
            {/if}
          {/if}
          {#if connection.token_cap === 0}
            <span class="warning">{copy.connectionNoTokenCap}</span>
          {/if}
          {#if connection.request_cap === 0}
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
              onclick={() => ask(connection.name)}>{copy.removeShort}</Button
            >
          {/if}
        </div>
      </li>
    {:else}
      <li class="empty">{copy.connectionsEmpty}</li>
    {/each}
  </ul>
  {#if removeError}
    <p class="error" role="alert">{removeError}</p>
  {/if}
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
        aria-describedby={tokens === null || tokens === 0
          ? `${uid}-caps-help ${uid}-tokens-note`
          : `${uid}-caps-help`}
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
        aria-describedby={requests === null || requests === 0
          ? `${uid}-caps-help ${uid}-requests-note`
          : `${uid}-caps-help`}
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

  summary {
    min-height: 32px;
    display: flex;
    align-items: center;
    color: var(--color-text);
    font-size: 13px;
    font-weight: 600;
    cursor: pointer;
  }

  summary:focus-visible {
    outline: 2px solid var(--color-ring);
    outline-offset: 2px;
    border-radius: var(--radius-control);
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
    font-size: 13px;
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
    font-size: 13px;
  }

  form {
    display: grid;
    gap: 6px;
    margin-top: 8px;
  }

  label {
    color: var(--color-text);
    font-size: 13px;
    font-weight: 600;
  }

  input {
    min-width: 0;
    height: 32px;
    padding-inline: 10px;
    border: 0;
    border-radius: var(--radius-control);
    outline: none;
    background: var(--color-field);
    color: var(--color-text);
    font-size: 13px;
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
    background: transparent;
    box-shadow: none;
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
    font-size: 13px;
    font-weight: 600;
  }

  .paste:focus-visible {
    outline: 2px solid var(--color-ring);
    outline-offset: 2px;
  }

  .error {
    margin: 0;
    color: var(--color-danger);
    font-size: 13px;
  }

  .what .warning,
  form p.warning {
    color: var(--color-text);
    font-weight: 600;
  }
</style>
