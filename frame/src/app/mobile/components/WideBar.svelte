<script lang="ts">
  import {
    Add01Icon,
    ArrowLeft01Icon,
    ArrowRight01Icon,
    Cancel01Icon,
    LayoutGridIcon,
    MoreHorizontalIcon,
    Refresh01Icon,
    SidebarLeftIcon,
  } from "@hugeicons/core-free-icons";
  import IconButton from "$shared/ui/IconButton";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { hostOf, isBlank } from "../model/format";

  let { app, onexpand }: { app: MobileController; onexpand: () => void } = $props();

  const tab = $derived(app.activeTab);
  const host = $derived(tab && !isBlank(tab.url) ? hostOf(tab.url) : "");
</script>

<!-- The iPad's bar while the sidebar is hidden: the page gets the width. -->
<nav class="wide-bar" aria-label={copy.appName}>
  <IconButton
    icon={SidebarLeftIcon}
    label={copy.showSidebar}
    size={20}
    buttonSize={44}
    onclick={onexpand}
  />
  <IconButton
    icon={ArrowLeft01Icon}
    label={copy.back}
    size={20}
    buttonSize={44}
    disabled={!tab?.canGoBack}
    onclick={() => void app.back()}
  />
  <IconButton
    icon={ArrowRight01Icon}
    label={copy.forward}
    size={20}
    buttonSize={44}
    disabled={!tab?.canGoForward}
    onclick={() => void app.forward()}
  />
  <IconButton
    icon={tab?.loading ? Cancel01Icon : Refresh01Icon}
    label={tab?.loading ? copy.stop : copy.reload}
    size={20}
    buttonSize={44}
    disabled={!host}
    onclick={() => void app.reloadOrStop()}
  />
  <button
    type="button"
    class="address"
    aria-label={copy.addressButton(host)}
    onclick={() => (tab ? app.open("search") : app.startNewTab())}
  >
    <span class:placeholder={!host}>{host || copy.addressPlaceholder}</span>
  </button>
  <IconButton
    icon={LayoutGridIcon}
    label={copy.showTabs(app.browsingTabs.length)}
    size={20}
    buttonSize={44}
    onclick={() => app.open("tabs")}
  />
  <IconButton
    icon={Add01Icon}
    label={copy.newTab}
    size={20}
    buttonSize={44}
    onclick={() => app.startNewTab()}
  />
  <IconButton
    icon={MoreHorizontalIcon}
    label={copy.menu}
    size={20}
    buttonSize={44}
    haspopup="dialog"
    expanded={app.sheet === "menu"}
    onclick={() => app.open("menu")}
  />
</nav>

<style>
  .wide-bar {
    display: flex;
    align-items: center;
    gap: 2px;
    padding: max(4px, env(safe-area-inset-top)) max(8px, env(safe-area-inset-right)) 4px
      max(8px, env(safe-area-inset-left));
    background: var(--color-chrome);
  }

  .wide-bar :global(.icon-button) {
    color: var(--color-muted);
  }

  .wide-bar :global(.icon-button:disabled) {
    color: var(--color-faint);
  }

  .address {
    flex: 1;
    min-width: 0;
    max-width: 40rem;
    min-height: 44px;
    margin-inline: auto;
    padding: 0 14px;
    border: 0;
    border-radius: var(--radius-control);
    background: var(--color-address);
    color: var(--color-text);
    font-weight: 550;
  }

  .address span {
    display: block;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .address .placeholder {
    color: var(--color-muted);
    font-weight: 450;
  }
</style>
