<script lang="ts">
  import {
    ArrowLeft01Icon,
    ArrowRight01Icon,
    Cancel01Icon,
    IncognitoIcon,
    MoreHorizontalIcon,
    Refresh01Icon,
  } from "@hugeicons/core-free-icons";
  import Icon from "$shared/ui/Icon";
  import IconButton from "$shared/ui/IconButton";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { hostOf, isBlank } from "../model/format";

  let { app }: { app: MobileController } = $props();

  const tab = $derived(app.activeTab);
  const host = $derived(tab && !isBlank(tab.url) ? hostOf(tab.url) : "");
  /** The space shown's tabs: the grid this opens shows them. */
  const count = $derived(app.spaceTabs.length);
</script>

<nav class="bar" aria-label={copy.appName} data-private={tab?.private ?? false}>
  {#if tab?.loading}
    <div
      class="progress"
      role="progressbar"
      aria-label={copy.loading}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(tab.progress * 100)}
      style:--progress={Math.max(0.08, tab.progress)}
    ></div>
  {/if}
  <IconButton
    icon={ArrowLeft01Icon}
    label={copy.back}
    size={22}
    buttonSize={44}
    disabled={!tab?.canGoBack}
    onclick={() => void app.back()}
  />
  <IconButton
    icon={ArrowRight01Icon}
    label={copy.forward}
    size={22}
    buttonSize={44}
    disabled={!tab?.canGoForward}
    onclick={() => void app.forward()}
  />
  <div class="pill">
    <button
      type="button"
      class="address"
      aria-label={copy.addressButton(host)}
      onclick={() => (tab ? app.open("search") : app.startNewTab())}
    >
      {#if tab?.private}<Icon icon={IncognitoIcon} size={15} />{/if}
      <span class="host" class:placeholder={!host}>{host || copy.addressPlaceholder}</span>
    </button>
    {#if host}
      <button
        type="button"
        class="reload"
        aria-label={tab?.loading ? copy.stop : copy.reload}
        onclick={() => void app.reloadOrStop()}
      >
        <Icon icon={tab?.loading ? Cancel01Icon : Refresh01Icon} size={17} />
      </button>
    {/if}
  </div>
  <button
    type="button"
    class="count"
    aria-label={copy.showTabs(count)}
    onclick={() => app.open("tabs")}
  >
    <span aria-hidden="true">{count > 99 ? "∞" : count}</span>
  </button>
  <IconButton
    icon={MoreHorizontalIcon}
    label={copy.menu}
    size={22}
    buttonSize={44}
    haspopup="dialog"
    expanded={app.sheet === "menu"}
    onclick={() => app.open("menu")}
  />
</nav>

<style>
  .bar {
    position: relative;
    display: flex;
    align-items: center;
    gap: 2px;
    box-sizing: border-box;
    padding: 6px max(6px, env(safe-area-inset-right)) max(6px, env(safe-area-inset-bottom))
      max(6px, env(safe-area-inset-left));
    background: var(--color-chrome);
    border-top: 1px solid var(--color-border);
  }

  .bar :global(.icon-button) {
    color: var(--color-text);
    border-radius: var(--radius-capsule);
  }

  .bar :global(.icon-button:disabled) {
    color: var(--color-faint);
  }

  .progress {
    position: absolute;
    inset-inline: 0;
    top: -1px;
    height: 2px;
    background: var(--color-lit);
    transform: scaleX(var(--progress));
    transform-origin: left;
    transition: transform var(--motion-base) var(--ease-out);
  }

  :global([dir="rtl"]) .progress {
    transform-origin: right;
  }

  .pill {
    display: flex;
    align-items: center;
    flex: 1;
    min-width: 0;
    min-height: 44px;
    margin-inline: 4px;
    border-radius: var(--radius-capsule);
    background: var(--color-address);
    box-shadow: inset 0 0 0 1px var(--color-border);
  }

  .bar[data-private="true"] .pill {
    background: var(--color-lit-soft);
  }

  .address {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
    flex: 1;
    min-width: 0;
    min-height: 44px;
    padding-inline: 14px 4px;
    border: 0;
    border-radius: var(--radius-capsule);
    background: transparent;
    color: var(--color-muted);
  }

  .address:active {
    background: var(--color-fill-pressed);
  }

  .host {
    overflow: hidden;
    color: var(--color-text);
    font-size: 0.9375rem;
    font-weight: 550;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .host.placeholder {
    color: var(--color-muted);
    font-weight: 450;
  }

  .reload {
    display: grid;
    place-items: center;
    flex: none;
    width: 44px;
    height: 44px;
    border: 0;
    border-radius: var(--radius-capsule);
    background: transparent;
    color: var(--color-muted);
  }

  .reload:active {
    background: var(--color-fill-pressed);
  }

  .count {
    display: grid;
    place-items: center;
    flex: none;
    width: 44px;
    height: 44px;
    padding: 0;
    border: 0;
    border-radius: var(--radius-capsule);
    background: transparent;
    color: var(--color-text);
  }

  .count span {
    display: grid;
    place-items: center;
    min-width: 1.375rem;
    height: 1.375rem;
    padding-inline: 3px;
    box-sizing: border-box;
    border: 1.75px solid currentcolor;
    border-radius: var(--radius-inset);
    font-size: 0.75rem;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
  }

  .count:active {
    background: var(--color-fill-pressed);
  }
</style>
