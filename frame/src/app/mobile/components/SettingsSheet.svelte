<script lang="ts">
  import { ClipboardIcon } from "@hugeicons/core-free-icons";
  import Button from "$shared/ui/Button";
  import Icon from "$shared/ui/Icon";
  import SegmentedControl from "$shared/ui/SegmentedControl";
  import SettingsGroup from "$shared/ui/SettingsGroup";
  import Switch from "$shared/ui/Switch";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import type { PageLayoutMode, SearchEngine, Transport } from "../ipc";
  import { relativeTime } from "../model/format";
  import { isPairingLink } from "../model/pairing";
  import AppletsGroup from "./AppletsGroup.svelte";
  import MacSession from "./MacSession.svelte";
  import Sheet from "./Sheet.svelte";

  let { app, transport, wide }: { app: MobileController; transport: Transport; wide: boolean } =
    $props();

  const uid = $props.id();
  let link = $state("");
  let pairing = $state(false);
  let confirming = $state(false);
  const sync = $derived(app.state.sync);
  const asking = $derived(sync.pairing ?? null);
  const engines = (Object.keys(copy.engines) as SearchEngine[]).map((value) => ({
    value,
    label: copy.engines[value],
  }));
  const layouts = (Object.keys(copy.pageLayouts) as PageLayoutMode[]).map((value) => ({
    value,
    label: copy.pageLayouts[value],
  }));
  const status = $derived.by(() => {
    if (!sync.enabled) return copy.syncOff;
    if (sync.lastError) return sync.lastError;
    if (sync.lastSyncAt)
      return copy.lastSynced(relativeTime(sync.lastSyncAt, Math.floor(Date.now() / 1000)));
    return copy.neverSynced;
  });

  async function paste() {
    try {
      link = (await navigator.clipboard.readText()).trim();
    } catch {
      // The person declined the paste; the field stays as it was.
    }
  }

  async function pair() {
    pairing = true;
    try {
      if (await app.pair(link)) link = "";
    } finally {
      pairing = false;
    }
  }
</script>

<Sheet title={copy.settings} {wide} onclose={() => app.close()}>
  <div class="settings">
    <SettingsGroup title={copy.searchEngine} description={copy.searchEngineHelp}>
      <div class="row">
        <SegmentedControl
          label={copy.searchEngine}
          options={engines}
          value={app.state.settings.searchEngine}
          full
          onchange={(value) => void app.setSearchEngine(value as SearchEngine)}
        />
      </div>
    </SettingsGroup>

    <SettingsGroup title={copy.pageLayout} description={copy.pageLayoutHelp}>
      <div class="row">
        <SegmentedControl
          label={copy.pageLayout}
          options={layouts}
          value={app.state.settings.pageLayout}
          full
          onchange={(value) => void app.setPageLayout(value as PageLayoutMode)}
        />
      </div>
    </SettingsGroup>

    <SettingsGroup title={copy.privacy}>
      <div class="row">
        <Switch
          label={copy.contentBlocking}
          description={copy.contentBlockingHelp}
          checked={app.state.settings.contentBlocking}
          onchange={(on) => void app.setContentBlocking(on)}
        />
      </div>
    </SettingsGroup>

    <SettingsGroup title={copy.sync} description={copy.syncHelp}>
      {#if asking}
        <!-- Not paired while this shows: the Mac approves first. -->
        <div class="row pairing" data-stage={asking.stage}>
          <strong>{copy.pairingWith(asking.macName)}</strong>
          {#if asking.code}
            <p class="digits" aria-label={copy.codeLabel(asking.code)}>{asking.code}</p>
          {/if}
          <p class="message" role={asking.stage === "ended" ? "alert" : "status"}>
            {asking.message}
          </p>
          {#if asking.problem}<p class="error">{asking.problem}</p>{/if}
          <div class="buttons">
            <Button
              variant={asking.stage === "ended" ? "secondary" : "ghost"}
              onclick={() => void app.cancelPairing()}
              >{asking.stage === "ended" ? copy.ok : copy.cancelPairing}</Button
            >
          </div>
        </div>
      {/if}
      {#if sync.paired}
        <div class="row status">
          <strong>{sync.macName ? copy.syncedWith(sync.macName) : copy.pairedMac}</strong>
          <span class:error={!!sync.lastError} role="status">{status}</span>
        </div>
        <div class="row">
          <Switch
            label={copy.syncEnabled}
            checked={sync.enabled}
            onchange={(on) => void app.setSyncEnabled(on)}
          />
        </div>
        <div class="row buttons">
          <Button
            variant="secondary"
            disabled={!sync.enabled}
            pending={app.syncing}
            onclick={() => void app.syncNow()}>{copy.syncNow}</Button
          >
          {#if confirming}
            <span class="confirm" id={`${uid}-unpair`}>{copy.unpairConfirm}</span>
            <Button
              variant="danger"
              aria-describedby={`${uid}-unpair`}
              onclick={() => {
                confirming = false;
                void app.unpair();
              }}>{copy.unpair}</Button
            >
            <Button variant="ghost" onclick={() => (confirming = false)}>{copy.cancel}</Button>
          {:else}
            <Button variant="ghost" onclick={() => (confirming = true)}>{copy.unpair}</Button>
          {/if}
        </div>
      {:else if !asking || asking.stage === "ended"}
        <div class="row pair">
          <strong>{copy.pairTitle}</strong>
          <p class="scan">{copy.pairScan}</p>
          <Button variant="primary" onclick={() => void app.scan()}>{copy.scanCode}</Button>
          <details class="paste-instead">
            <summary>{copy.pasteInstead}</summary>
            <form
              class="pair"
              onsubmit={(event) => {
                event.preventDefault();
                void pair();
              }}
            >
              <p id={`${uid}-pair-help`}>{copy.pasteHelp}</p>
              <div class="link">
                <label class="sr-only" for={`${uid}-link`}>{copy.pairLabel}</label>
                <input
                  id={`${uid}-link`}
                  bind:value={link}
                  type="text"
                  inputmode="url"
                  autocomplete="off"
                  autocapitalize="off"
                  spellcheck="false"
                  placeholder={copy.pairPlaceholder}
                  aria-describedby={`${uid}-pair-help`}
                  aria-invalid={link.trim() !== "" && !isPairingLink(link)}
                />
                <button type="button" class="paste" onclick={() => void paste()}>
                  <Icon icon={ClipboardIcon} size={16} />
                  <span>{copy.paste}</span>
                </button>
              </div>
              {#if link.trim() && !isPairingLink(link)}
                <p class="error" role="alert">{copy.pairInvalid}</p>
              {/if}
              <Button
                type="submit"
                variant="primary"
                pending={pairing}
                disabled={!isPairingLink(link)}>{copy.pair}</Button
              >
            </form>
          </details>
        </div>
      {/if}
    </SettingsGroup>

    <AppletsGroup {app} {transport} />

    <SettingsGroup title={copy.pencil} description={copy.pencilHelp}>
      <div class="row">
        <Button variant="secondary" onclick={() => void app.openPencilTest()}
          >{copy.pencilTest}</Button
        >
      </div>
    </SettingsGroup>

    <SettingsGroup title={copy.keyboard} description={copy.keyboardHelp}>
      <div class="row">
        <Button variant="secondary" onclick={() => void app.openKeyboardTest()}
          >{copy.keyboardTest}</Button
        >
      </div>
    </SettingsGroup>

    {#if sync.paired}
      <SettingsGroup title={copy.onYourMac}>
        <MacSession {app} />
      </SettingsGroup>
    {/if}
  </div>
</Sheet>

<style>
  .settings {
    /* Touch metrics for the shared controls drawn here. */
    --control-height: 2.75rem;
    --control-regular: 2.75rem;
    --control-inset: 16px;
    --text-label: 0.9375rem;
    --text-body: 1rem;

    padding: 8px 16px max(24px, env(safe-area-inset-bottom));
  }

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
  }

  .status span {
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

  .pair {
    display: grid;
    gap: 10px;
  }

  .pairing {
    display: grid;
    gap: 8px;
  }

  .pairing p {
    margin: 0;
    font-size: 0.9375rem;
    line-height: 1.45;
  }

  .pairing .digits {
    color: var(--color-text);
    font-size: 2.25rem;
    font-variant-numeric: tabular-nums;
    font-weight: 700;
    letter-spacing: 0.08em;
  }

  .pairing[data-stage="ended"] .message {
    color: var(--color-danger);
  }

  .pair p {
    margin: 0;
    color: var(--color-muted);
    font-size: 0.875rem;
    line-height: 1.45;
  }

  .pair p.scan {
    color: var(--color-text);
    font-size: 0.9375rem;
  }

  .paste-instead summary {
    min-height: 44px;
    display: flex;
    align-items: center;
    color: var(--color-text);
    font-size: 0.875rem;
    font-weight: 600;
    cursor: pointer;
  }

  .paste-instead[open] summary {
    margin-bottom: 4px;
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
