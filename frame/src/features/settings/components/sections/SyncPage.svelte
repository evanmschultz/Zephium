<script lang="ts">
  import { onMount, tick } from "svelte";
  import {
    commands,
    type SyncDevice,
    type SyncLinkRequest,
    type SyncRemoved,
    type SyncStatus,
  } from "$shared/ipc/bindings";
  import { devices } from "$domain/devices";
  import * as notices from "$session/notice.svelte";
  import Button from "$shared/ui/Button";
  import Icon from "$shared/ui/Icon";
  import SettingsGroup from "$shared/ui/SettingsGroup";
  import SettingsRow from "$shared/ui/SettingsRow";
  import Switch from "$shared/ui/Switch";
  import Delete02Icon from "@hugeicons/core-free-icons/Delete02Icon";
  import Link01Icon from "@hugeicons/core-free-icons/Link01Icon";
  import SmartPhone01Icon from "@hugeicons/core-free-icons/SmartPhone01Icon";
  import AccountDialog from "../account/AccountDialog.svelte";
  import LinkDialog from "../sync/LinkDialog.svelte";
  import { ago, syncCopy as copy } from "../../lib/sync";

  // Tailscale can change behind Zephium's back: read on open, when the
  // window comes back, and on Check again; never on a timer.
  let status = $state.raw<SyncStatus | null>(null);
  let checking = $state(false);
  let switching = $state(false);
  let carefulSwitching = $state(false);
  let linking = $state(false);
  let removing = $state.raw<SyncDevice | null>(null);
  let removePending = $state(false);
  let removeFailed = $state(false);
  let deciding = $state<string | null>(null);
  let removed = $state.raw<SyncRemoved[]>([]);
  let restoring = $state<string | null>(null);
  let restoreFailed = $state<string | null>(null);
  let restoreButtons: Record<string, HTMLButtonElement | undefined> = $state({});
  let removedEmpty = $state<HTMLElement | undefined>();
  let epoch = 0;
  let removedEpoch = 0;

  async function readRemoved() {
    const at = ++removedEpoch;
    try {
      const next = await commands.syncRemoved();
      if (at === removedEpoch) removed = next;
    } catch {
      // The last known list stands.
    }
  }

  async function restore(entry: SyncRemoved) {
    if (restoring) return;
    const at = removed.findIndex((held) => held.id === entry.id);
    const next = removed[at + 1] ?? removed[at - 1];
    restoring = entry.id;
    restoreFailed = null;
    const done = await commands.syncRestore(entry.id).catch(() => false);
    restoring = null;
    if (!done) {
      restoreFailed = entry.id;
      return;
    }
    notices.show(copy.restored(entry.name));
    await readRemoved();
    await tick();
    // The row is gone: focus goes to the row that took its place.
    (next ? restoreButtons[next.id] : removedEmpty)?.focus();
  }

  async function read() {
    const at = ++epoch;
    checking = true;
    try {
      const next = await commands.syncStatus();
      if (at === epoch) status = next;
    } catch {
      // The last known answer stands.
    } finally {
      if (at === epoch) checking = false;
    }
  }

  async function setEnabled(enabled: boolean) {
    switching = true;
    const at = ++epoch;
    try {
      const next = await commands.syncSetEnabled(enabled);
      if (at === epoch) status = next;
    } catch {
      // The switch shows what the Mac holds, so it springs back.
    } finally {
      switching = false;
    }
  }

  async function setCareful(careful: boolean) {
    carefulSwitching = true;
    const at = ++epoch;
    try {
      const next = await commands.syncSetCarefulDeletes(careful);
      if (at === epoch) status = next;
    } catch {
      // The switch shows what the Mac holds, so it springs back.
    } finally {
      carefulSwitching = false;
    }
  }

  async function remove() {
    const device = removing;
    if (!device || removePending) return;
    removePending = true;
    removeFailed = false;
    const removed = await commands.syncDeviceRemove(device.id).catch(() => false);
    removePending = false;
    if (!removed) {
      removeFailed = true;
      return;
    }
    removing = null;
    notices.show(copy.removed(device.name));
    void read();
  }

  async function approve(request: SyncLinkRequest) {
    if (deciding) return;
    deciding = request.id;
    const result = await commands.syncLinkApprove(request.id).catch(() => "gone" as const);
    deciding = null;
    if (result === "approved") notices.show(copy.approved(request.name));
    else if (result === "contested") notices.show(copy.contested);
    else notices.show(copy.requestGone);
    void read();
  }

  async function reject(request: SyncLinkRequest) {
    if (deciding) return;
    deciding = request.id;
    const rejected = await commands.syncLinkCancel(request.id).catch(() => false);
    deciding = null;
    notices.show(rejected ? copy.rejected(request.name) : copy.requestGone);
    void read();
  }

  onMount(() => {
    void read();
    void readRemoved();
    const reread = () => {
      void read();
      void readRemoved();
    };
    const rereadRemoved = () => void readRemoved();
    window.addEventListener("focus", reread);
    window.addEventListener(devices.DEVICES_CHANGED, rereadRemoved);
    return () => {
      window.removeEventListener("focus", reread);
      window.removeEventListener(devices.DEVICES_CHANGED, rereadRemoved);
    };
  });

  const connected = $derived(status?.tailscale === "connected");
  const tailscaleText = $derived.by(() => {
    if (!status) return copy.checking;
    if (status.tailscale === "connected")
      return copy.tailscaleState.connected(status.mac_name ?? "");
    return copy.tailscaleState[status.tailscale];
  });
  const linkBlocked = $derived(
    !status
      ? null
      : !status.enabled
        ? copy.linkNeedsSync
        : !connected
          ? copy.linkNeedsTailscale
          : status.full
            ? copy.linkFull
            : null,
  );
  const now = $derived.by(() => {
    void status;
    return Math.floor(Date.now() / 1000);
  });
</script>

{#if status && !status.available}
  <p class="sync-note" role="alert">{copy.refusal.unavailable}</p>
{:else}
  <SettingsGroup title={copy.macGroup} description={copy.macNote}>
    <SettingsRow settingId="sync.tailscale" title={copy.tailscale} description={tailscaleText}>
      <div class="tailscale">
        <span class="dot" data-on={connected} aria-hidden="true"></span>
        <Button size="compact" variant="ghost" pending={checking} onclick={() => void read()}
          >{copy.checkAgain}</Button
        >
      </div>
    </SettingsRow>
    <SettingsRow settingId="sync.enabled" title={copy.syncTitle} description={copy.syncHelp}>
      <Switch
        label={copy.syncTitle}
        labelHidden
        checked={status?.enabled ?? false}
        disabled={!status || switching}
        onchange={(value) => void setEnabled(value)}
      />
    </SettingsRow>
    <SettingsRow
      settingId="sync.careful-deletes"
      title={copy.carefulTitle}
      description={copy.carefulHelp}
    >
      <Switch
        label={copy.carefulTitle}
        labelHidden
        checked={status?.careful_deletes ?? false}
        disabled={!status || carefulSwitching}
        onchange={(value) => void setCareful(value)}
      />
    </SettingsRow>
  </SettingsGroup>

  {#if status?.requests.length}
    <SettingsGroup title={copy.requestsGroup} description={copy.requestsNote}>
      {#each status.requests as request (request.id)}
        <div class="device-row request">
          <span class="tile" aria-hidden="true"
            ><Icon icon={SmartPhone01Icon} size={17} strokeWidth={1.5} /></span
          >
          <div class="copy">
            <h3>{request.name}</h3>
            <p>
              {copy.requestRow(request.code)}
              {#if request.model}{copy.model(request.model)}{/if}
            </p>
            {#if request.contested}<p class="sync-error" role="alert">{copy.contested}</p>{/if}
          </div>
          <Button
            size="compact"
            variant="ghost"
            aria-label={copy.rejectLabel(request.name)}
            pending={deciding === request.id}
            disabled={!!deciding}
            onclick={() => void reject(request)}>{copy.reject}</Button
          >
          <Button
            size="compact"
            variant="primary"
            aria-label={copy.approveLabel(request.name)}
            disabled={!!deciding || request.contested}
            onclick={() => void approve(request)}>{copy.approve}</Button
          >
        </div>
      {/each}
    </SettingsGroup>
  {/if}

  <SettingsGroup title={copy.devicesGroup} description={copy.devicesNote}>
    {#each status?.devices ?? [] as device (device.id)}
      <div class="device-row">
        <span class="tile" aria-hidden="true"
          ><Icon icon={SmartPhone01Icon} size={17} strokeWidth={1.5} /></span
        >
        <div class="copy">
          <h3>{device.name}</h3>
          <p>
            {device.last_seen ? copy.lastSynced(ago(device.last_seen, now)) : copy.notHeardFrom}
          </p>
        </div>
        <Button
          size="compact"
          variant="ghost"
          aria-label={copy.removeLabel(device.name)}
          onclick={() => {
            removeFailed = false;
            removing = device;
          }}>{copy.remove}</Button
        >
      </div>
    {:else}
      {#if status}<p class="device-empty">{copy.noDevices}</p>{/if}
    {/each}
    <div class="device-row device-add" data-setting="sync.link">
      <span class="tile add" aria-hidden="true"
        ><Icon icon={Link01Icon} size={17} strokeWidth={1.5} /></span
      >
      <div class="copy">
        <h3>{copy.linkTitle}</h3>
        <p>{linkBlocked ?? copy.linkDescription}</p>
      </div>
      <Button size="compact" disabled={!status || !!linkBlocked} onclick={() => (linking = true)}
        >{copy.linkTitle}</Button
      >
    </div>
  </SettingsGroup>

  <SettingsGroup title={copy.removedGroup} description={copy.removedNote}>
    {#if removed.length}
      <ul class="removed-list" aria-label={copy.removedGroup}>
        {#each removed as entry (entry.id)}
          <li class="device-row">
            <span class="tile" aria-hidden="true"
              ><Icon
                icon={entry.kind === "space" ? Delete02Icon : Link01Icon}
                size={17}
                strokeWidth={1.5}
              /></span
            >
            <div class="copy">
              <h3>{entry.name}</h3>
              <p>{copy.removedRow(entry, ago(entry.removed_at ?? 0, now))}</p>
              {#if restoreFailed === entry.id}<p class="sync-error" role="alert">
                  {copy.restoreFailed}
                </p>{/if}
            </div>
            <Button
              size="compact"
              variant="ghost"
              bind:ref={restoreButtons[entry.id]}
              aria-label={copy.restoreLabel(entry.name)}
              pending={restoring === entry.id}
              disabled={!!restoring}
              onclick={() => void restore(entry)}>{copy.restore}</Button
            >
          </li>
        {/each}
      </ul>
    {:else}
      <p class="device-empty" tabindex="-1" bind:this={removedEmpty}>{copy.removedEmpty}</p>
    {/if}
  </SettingsGroup>
{/if}

{#if status}
  <LinkDialog
    bind:open={linking}
    suggested={status.suggested_name}
    taken={status.devices.map((device) => device.name)}
    onchange={() => void read()}
  />
{/if}

<AccountDialog
  bind:open={
    () => removing !== null,
    (open) => {
      if (!open && !removePending) removing = null;
    }
  }
  title={removing ? copy.removeTitle(removing.name) : ""}
  description={copy.removeBody}
>
  <form
    onsubmit={(event) => {
      event.preventDefault();
      void remove();
    }}
  >
    {#if removeFailed}<p class="sync-error" role="alert">{copy.removeFailed}</p>{/if}
    <footer>
      <Button disabled={removePending} onclick={() => (removing = null)}>{copy.cancel}</Button>
      <Button type="submit" variant="danger" pending={removePending}>{copy.remove}</Button>
    </footer>
  </form>
</AccountDialog>

<style>
  .sync-note {
    margin: 0 16px;
    color: var(--color-muted);
    font-size: var(--text-label);
    line-height: 1.5;
  }

  .sync-error {
    margin: 0;
    color: var(--color-danger);
    font-size: var(--text-body);
  }

  .tailscale {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .dot {
    flex: none;
    inline-size: 6px;
    block-size: 6px;
    border-radius: var(--radius-capsule);
    background: var(--color-warning);
  }

  .dot[data-on="true"] {
    background: var(--color-success);
  }

  .device-row {
    position: relative;
    display: flex;
    align-items: center;
    gap: 12px;
    box-sizing: border-box;
    min-height: var(--row-page);
    padding: 12px 18px 12px 14px;
  }

  .device-row + .device-row::before,
  .device-empty + .device-row::before {
    content: "";
    position: absolute;
    inset-inline: 58px 0;
    top: 0;
    height: 1px;
    background: var(--color-border);
  }

  .device-empty {
    margin: 0;
    padding: 14px 18px;
    color: var(--color-muted);
    font-size: var(--text-label);
  }

  .removed-list {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .tile {
    display: grid;
    flex: none;
    inline-size: 32px;
    block-size: 32px;
    border-radius: var(--radius-control);
    background: var(--color-fill);
    color: var(--color-text);
    place-items: center;
  }

  .tile.add {
    border: 1px dashed var(--color-border-strong);
    box-sizing: border-box;
    background: none;
    color: var(--color-muted);
  }

  .copy {
    flex: 1;
    min-width: 0;
  }

  h3 {
    margin: 0;
    overflow: hidden;
    color: var(--color-text);
    font-size: var(--text-page-title);
    font-weight: 500;
    line-height: 19px;
    letter-spacing: -0.008em;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .copy p {
    margin: 2px 0 0;
    color: var(--color-muted);
    font-size: var(--text-label);
    line-height: 1.5;
  }
</style>
