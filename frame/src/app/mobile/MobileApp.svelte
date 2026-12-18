<script lang="ts">
  import { onMount } from "svelte";
  import { MediaQuery } from "svelte/reactivity";
  import AddressSheet from "./components/AddressSheet.svelte";
  import HistorySheet from "./components/HistorySheet.svelte";
  import ConfirmSheet from "./components/ConfirmSheet.svelte";
  import MenuSheet from "./components/MenuSheet.svelte";
  import MoveSheet from "./components/MoveSheet.svelte";
  import PhoneBar from "./components/PhoneBar.svelte";
  import SettingsSheet from "./components/SettingsSheet.svelte";
  import Sidebar from "./components/Sidebar.svelte";
  import SpaceSheet from "./components/SpaceSheet.svelte";
  import StartPage from "./components/StartPage.svelte";
  import TabGrid from "./components/TabGrid.svelte";
  import WideBar from "./components/WideBar.svelte";
  import type { MobileController } from "./controller.svelte";
  import { copy } from "./copy";
  import type { Transport } from "./ipc";
  import { hostOf } from "./model/format";
  import { moveFocus } from "./focus";
  import { pageInsets, sheetArea, WIDE_QUERY } from "./model/layout";

  let { app, transport }: { app: MobileController; transport: Transport } = $props();

  const wideQuery = new MediaQuery(WIDE_QUERY, false);
  const wide = $derived(wideQuery.current);
  const sidebar = $derived(app.sidebar);
  let root: HTMLElement | undefined = $state();
  let slot: HTMLElement | undefined = $state();
  const blank = $derived(app.blank);
  const failure = $derived(app.failure);
  const bars = $derived(app.navigationShown);

  /** The open sheet's panel, which native cuts out of the page, or null. */
  function sheetPanel() {
    const host = root?.querySelector<HTMLElement>(".sheet-host");
    if (!host) return null;
    const panel = host.querySelector<HTMLElement>(".sheet");
    return {
      full: host.dataset.wide === "false" && host.dataset.kind === "full",
      panel: panel?.getBoundingClientRect() ?? null,
    };
  }

  // Native places the page views in the rect the slot occupies, so the rect
  // is sent on every change of size, orientation, keyboard and layout.
  function measure() {
    if (!slot) return;
    const viewport = {
      width: document.documentElement.clientWidth,
      height: window.innerHeight,
    };
    app.reportLayout(
      pageInsets(slot.getBoundingClientRect(), viewport),
      viewport,
      sheetArea(app.sheet !== null, sheetPanel()),
    );
  }

  onMount(() => {
    const observer = new ResizeObserver(measure);
    if (slot) observer.observe(slot);
    observer.observe(document.documentElement);
    const viewport = window.visualViewport;
    window.addEventListener("resize", measure);
    window.addEventListener("orientationchange", measure);
    viewport?.addEventListener("resize", measure);
    // A sheet's panel rises into place; its final rect is known once it has.
    document.addEventListener("animationend", measure);
    // Native takes the browser shortcuts before the chrome sees them; what
    // reaches here is the chrome's own keyboard: Tab between controls,
    // Escape out of a sheet.
    const keydown = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      if (app.shortcut(event)) {
        event.preventDefault();
      } else if (event.key === "Escape" && app.sheet) {
        event.preventDefault();
        app.close();
      } else if (event.key === "Tab" && !event.metaKey && !event.ctrlKey && !event.altKey) {
        if (root && moveFocus(root, event.shiftKey)) event.preventDefault();
      }
    };
    window.addEventListener("keydown", keydown);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", measure);
      window.removeEventListener("orientationchange", measure);
      viewport?.removeEventListener("resize", measure);
      document.removeEventListener("animationend", measure);
      window.removeEventListener("keydown", keydown);
    };
  });

  $effect(() => {
    app.wide = wide;
  });

  // A sheet opening or closing changes what native shows; the bars coming
  // or going change the rect.
  $effect(() => {
    void app.overlay;
    void app.sheet;
    void app.whole;
    void bars;
    void wide;
    void sidebar;
    measure();
  });

  // A panel that changes size (a list that grows, the keyboard) moves the
  // hole native cuts in the page.
  $effect(() => {
    if (!app.sheet || !root) return;
    const panel = root.querySelector<HTMLElement>(".sheet-host .sheet");
    if (!panel) return;
    const observer = new ResizeObserver(measure);
    observer.observe(panel);
    return () => observer.disconnect();
  });

  async function copyLink(url: string) {
    app.close();
    try {
      await navigator.clipboard.writeText(url);
      app.say(copy.copied);
    } catch {
      app.say(copy.failed);
    }
  }
</script>

<!-- Over a bar, never over the page: native page views sit above the chrome,
     so anything drawn over the page area would be hidden, and taking room from
     the page would make it jump. -->
{#snippet noticeHost(at: "top" | "bottom")}
  <div class="notice-host" data-at={at} role="status" aria-live="polite">
    {#if app.notice}
      <button type="button" class="notice" onclick={() => app.dismissNotice()}>{app.notice}</button>
    {/if}
  </div>
{/snippet}

<!-- In the whole-screen layout the bars come and go (`app.navigationShown`);
     the page view then covers the window, and native's floating button
     brings them back. -->
<div
  class="mobile"
  bind:this={root}
  data-layout={wide ? "wide" : "phone"}
  data-sidebar={wide && sidebar && bars}
  data-bars={bars}
>
  {#if bars && wide && sidebar}
    <div class="side">
      <Sidebar
        {app}
        oncollapse={() => (app.sidebar = false)}
        oncopy={(url) => void copyLink(url)}
      />
      {@render noticeHost("bottom")}
    </div>
  {/if}
  <div class="main">
    {#if bars && wide && !sidebar}
      <WideBar {app} onexpand={() => (app.sidebar = true)} />
      {@render noticeHost("top")}
    {:else if bars && !wide}
      <div class="status-bar" aria-hidden="true"></div>
    {/if}
    <main class="page" bind:this={slot} aria-label={copy.appName}>
      {#if app.ready && blank}
        <StartPage {app} {transport} />
      {:else if failure && app.activeTab}
        <div class="failure" role="alert">
          <h2>{copy.loadFailed}</h2>
          <p>{failure}</p>
          <p class="failed-host">{hostOf(app.activeTab.url)}</p>
          <button type="button" class="retry" onclick={() => void app.reloadOrStop()}
            >{copy.retry}</button
          >
        </div>
      {/if}
    </main>
    {#if bars && !wide}
      <PhoneBar {app} />
      {@render noticeHost("bottom")}
    {/if}
  </div>

  {#if app.sheet === "search"}
    {#key app.target}<AddressSheet {app} {transport} {wide} />{/key}
  {:else if app.sheet === "tabs"}
    <TabGrid {app} {wide} />
  {:else if app.sheet === "menu"}
    <MenuSheet {app} {wide} oncopy={(url) => void copyLink(url)} />
  {:else if app.sheet === "history"}
    <HistorySheet {app} {transport} {wide} />
  {:else if app.sheet === "settings"}
    <SettingsSheet {app} {transport} {wide} />
  {:else if app.sheet === "space"}
    {#key app.editing}<SpaceSheet {app} {wide} />{/key}
  {:else if app.sheet === "move"}
    <MoveSheet {app} {wide} />
  {:else if app.sheet === "confirm"}
    <ConfirmSheet {app} {wide} />
  {/if}
</div>

<style>
  .mobile {
    display: flex;
    height: 100%;
    background: var(--color-chrome);
  }

  .side {
    position: relative;
    flex: none;
    width: clamp(260px, 28vw, 320px);
    height: 100%;
  }

  .main {
    position: relative;
    display: flex;
    flex-direction: column;
    flex: 1;
    min-width: 0;
    height: 100%;
  }

  .status-bar {
    flex: none;
    height: env(safe-area-inset-top);
  }

  .mobile[data-layout="wide"][data-sidebar="true"] .main {
    padding-top: env(safe-area-inset-top);
  }

  .page {
    position: relative;
    flex: 1;
    min-height: 0;
    background: var(--color-page);
  }

  .failure {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 8px;
    height: 100%;
    padding: 24px;
    box-sizing: border-box;
    color: var(--color-text);
    text-align: center;
  }

  .failure h2 {
    margin: 0;
    font-size: 1.25rem;
    font-weight: 650;
  }

  .failure p {
    margin: 0;
    max-width: 28rem;
    color: var(--color-muted);
  }

  .failure .failed-host {
    overflow-wrap: anywhere;
    font-size: 0.875rem;
  }

  .retry {
    min-height: 44px;
    margin-top: 8px;
    padding: 0 22px;
    border: 0;
    border-radius: var(--radius-control);
    background: var(--color-lit);
    color: var(--color-on-lit);
    font-size: 1rem;
    font-weight: 600;
  }

  .notice-host {
    position: absolute;
    left: 0;
    right: 0;
    z-index: 2;
    display: flex;
    justify-content: center;
    pointer-events: none;
  }

  .notice-host[data-at="bottom"] {
    bottom: 0;
    padding-bottom: max(6px, env(safe-area-inset-bottom));
  }

  .notice-host[data-at="top"] {
    top: 0;
    padding-top: max(4px, env(safe-area-inset-top));
  }

  .notice {
    flex: 1;
    min-height: 44px;
    margin: 0 8px;
    pointer-events: auto;
    padding: 10px 18px;
    border: 0;
    border-radius: var(--radius-control);
    background: var(--color-lit);
    color: var(--color-on-lit);
    font-size: 0.9375rem;
    font-weight: 550;
    text-align: center;
  }
</style>
