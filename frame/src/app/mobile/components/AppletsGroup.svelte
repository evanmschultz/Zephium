<script lang="ts">
  import { ClipboardIcon } from "@hugeicons/core-free-icons";
  import { onMount } from "svelte";
  import Button from "$shared/ui/Button";
  import Icon from "$shared/ui/Icon";
  import SettingsGroup from "$shared/ui/SettingsGroup";
  import AppletConnections from "./AppletConnections.svelte";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import type { AppletInfo, Transport } from "../ipc";
  import { isAppletLink, unsent } from "../model/applets";
  import { relativeTime } from "../model/format";

  let { app, transport }: { app: MobileController; transport: Transport } = $props();

  /** How often the list is read again while Settings is open. */
  const REFRESH_MS = 4000;

  const uid = $props.id();
  let applets = $state<AppletInfo[]>([]);
  let link = $state("");
  let adding = $state(false);
  let syncing = $state<string | null>(null);
  let confirming = $state<string | null>(null);

  async function refresh(): Promise<void> {
    try {
      applets = await transport.invoke("applets_list", {});
    } catch {
      // The list stays as it was; the next refresh tries again.
    }
  }

  onMount(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), REFRESH_MS);
    return () => clearInterval(timer);
  });

  function status(applet: AppletInfo): string {
    if (applet.syncing) return copy.appletSyncing;
    if (applet.lastError)
      return applet.lastError.charAt(0).toUpperCase() + applet.lastError.slice(1);
    if (applet.lastSyncAt)
      return copy.lastSynced(
        relativeTime(Math.floor(applet.lastSyncAt / 1000), Math.floor(Date.now() / 1000)),
      );
    return copy.neverSynced;
  }

  async function paste(): Promise<void> {
    try {
      link = (await navigator.clipboard.readText()).trim();
    } catch {
      // The person declined the paste; the field stays as it was.
    }
  }

  async function add(): Promise<void> {
    if (!isAppletLink(link)) {
      app.say(copy.appletInvalid);
      return;
    }
    adding = true;
    try {
      await transport.invoke("applet_pair", { link: link.trim() });
      link = "";
    } catch (error) {
      app.say(typeof error === "string" ? error : copy.failed);
    } finally {
      adding = false;
    }
  }

  async function syncNow(name: string): Promise<void> {
    if (syncing) return;
    syncing = name;
    try {
      const info = await transport.invoke("applet_sync_now", { name });
      applets = applets.map((applet) => (applet.name === name ? info : applet));
    } catch {
      app.say(copy.failed);
    } finally {
      syncing = null;
    }
  }

  async function open(name: string): Promise<void> {
    app.close();
    try {
      await transport.invoke("applet_open", { name });
    } catch {
      app.say(copy.failed);
    }
  }

  async function remove(name: string): Promise<void> {
    confirming = null;
    try {
      await transport.invoke("applet_remove", { name });
    } catch {
      app.say(copy.failed);
    }
    await refresh();
  }
</script>

<SettingsGroup title={copy.applets} description={copy.appletsHelp}>
  {#each applets as applet (applet.name)}
    <div class="row applet">
      <div class="status">
        <strong>{applet.name}</strong>
        <span>{applet.server}</span>
        <span class:error={!!applet.lastError && !applet.syncing} role="status"
          >{status(applet)}</span
        >
        {#if unsent(applet) > 0}
          <span>{copy.appletUnsent(unsent(applet))}</span>
        {/if}
        {#if !applet.ready}
          <span>{copy.appletNotReady}</span>
        {/if}
      </div>
      <div class="buttons">
        <Button
          variant="primary"
          aria-label={copy.appletOpen(applet.name)}
          onclick={() => void open(applet.name)}>{copy.appletOpen(applet.name)}</Button
        >
        <Button
          variant="secondary"
          aria-label={copy.appletSyncNow(applet.name)}
          pending={syncing === applet.name || applet.syncing}
          onclick={() => void syncNow(applet.name)}>{copy.syncNow}</Button
        >
        {#if confirming === applet.name}
          <span class="confirm" id={`${uid}-${applet.name}-remove`}
            >{copy.appletRemoveConfirm(applet.name, unsent(applet))}</span
          >
          <Button
            variant="danger"
            aria-describedby={`${uid}-${applet.name}-remove`}
            onclick={() => void remove(applet.name)}>{copy.appletRemove(applet.name)}</Button
          >
          <Button variant="ghost" onclick={() => (confirming = null)}>{copy.cancel}</Button>
        {:else}
          <Button variant="ghost" onclick={() => (confirming = applet.name)}
            >{copy.appletRemove(applet.name)}</Button
          >
        {/if}
      </div>
      <AppletConnections {app} {transport} applet={applet.name} />
    </div>
  {:else}
    <div class="row"><span class="empty">{copy.appletsEmpty}</span></div>
  {/each}
  <div class="row">
    <details class="add">
      <summary>{copy.addApplet}</summary>
      <form
        onsubmit={(event) => {
          event.preventDefault();
          void add();
        }}
      >
        <p id={`${uid}-help`}>{copy.appletPasteHelp}</p>
        <div class="link">
          <label class="sr-only" for={`${uid}-link`}>{copy.appletLinkLabel}</label>
          <input
            id={`${uid}-link`}
            bind:value={link}
            type="text"
            inputmode="url"
            autocomplete="off"
            autocapitalize="off"
            spellcheck="false"
            placeholder={copy.appletPlaceholder}
            aria-describedby={`${uid}-help`}
            aria-invalid={link.trim() !== "" && !isAppletLink(link)}
          />
          <button type="button" class="paste" onclick={() => void paste()}>
            <Icon icon={ClipboardIcon} size={16} />
            <span>{copy.paste}</span>
          </button>
        </div>
        {#if link.trim() && !isAppletLink(link)}
          <p class="error" role="alert">{copy.appletInvalid}</p>
        {/if}
        <Button type="submit" variant="primary" pending={adding} disabled={!isAppletLink(link)}
          >{copy.appletAdd}</Button
        >
      </form>
    </details>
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

  .status span,
  .empty {
    color: var(--color-muted);
    font-size: 0.875rem;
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
    gap: 10px;
  }

  form p {
    margin: 0;
    color: var(--color-muted);
    font-size: 0.875rem;
    line-height: 1.45;
  }

  .add summary {
    min-height: 44px;
    display: flex;
    align-items: center;
    color: var(--color-text);
    font-size: 0.875rem;
    font-weight: 600;
    cursor: pointer;
  }

  .link {
    display: flex;
    align-items: center;
    gap: 6px;
    min-height: 44px;
    padding-inline: 12px 0;
    border-radius: var(--radius-control);
    background: var(--color-field);
  }

  .link:focus-within {
    box-shadow: var(--shadow-field-focus);
  }

  .link input {
    flex: 1;
    min-width: 0;
    height: 44px;
    border: 0;
    outline: none;
    background: transparent;
    color: var(--color-text);
    font-size: 0.9375rem;
  }

  .link input::placeholder {
    color: var(--color-faint);
  }

  .paste {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-height: 44px;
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

  .error,
  .status span.error {
    color: var(--color-danger);
  }
</style>
