<script lang="ts">
  import type { Snippet } from "svelte";
  import { onMount } from "svelte";
  import { copy } from "../copy";

  let {
    title,
    titleHidden = false,
    wide,
    kind = "full",
    alert = false,
    describedby,
    onclose,
    header,
    footer,
    children,
  }: {
    title: string;
    titleHidden?: boolean;
    /** The iPad layout: a floating panel instead of a full-screen sheet. */
    wide: boolean;
    /** Full covers the screen on a phone; action rises from the bottom. */
    kind?: "full" | "action";
    /** A question that needs an answer (a delete's confirm): an alert dialog. */
    alert?: boolean;
    /** The id of the text that says what the dialog asks. */
    describedby?: string;
    onclose: () => void;
    /** Replaces the title row, for a sheet led by a field. */
    header?: Snippet;
    footer?: Snippet;
    children: Snippet;
  } = $props();

  const uid = $props.id();
  let panel: HTMLElement | undefined = $state();

  // The sheet takes focus when it opens and gives it back when it closes,
  // so VoiceOver and a keyboard land inside it and return where they were.
  onMount(() => {
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const first = panel?.querySelector<HTMLElement>("[data-autofocus]") ?? panel;
    first?.focus({ preventScroll: true });
    return () => opener?.isConnected && opener.focus({ preventScroll: true });
  });

  function keydown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      onclose();
    }
  }
</script>

<div class="sheet-host" data-wide={wide} data-kind={kind}>
  <button class="scrim" type="button" tabindex="-1" aria-label={copy.close} onclick={onclose}
  ></button>
  <div
    bind:this={panel}
    class="sheet"
    role={alert ? "alertdialog" : "dialog"}
    aria-modal="true"
    aria-labelledby={uid}
    aria-describedby={describedby}
    tabindex="-1"
    onkeydown={keydown}
  >
    {#if header}
      <h2 id={uid} class="sr-only">{title}</h2>
      {@render header()}
    {:else}
      <header class="head">
        <h2 id={uid} class:sr-only={titleHidden}>{title}</h2>
        <button class="done" type="button" onclick={onclose}>{copy.done}</button>
      </header>
    {/if}
    <div class="body">{@render children()}</div>
    {#if footer}<footer class="foot">{@render footer()}</footer>{/if}
  </div>
</div>

<style>
  .sheet-host {
    position: fixed;
    inset: 0;
    z-index: 20;
    display: flex;
    flex-direction: column;
    justify-content: flex-end;
  }

  .scrim {
    position: absolute;
    inset: 0;
    border: 0;
    padding: 0;
    background: color-mix(in srgb, var(--color-canvas) 55%, transparent);
    animation: fade var(--motion-base) var(--ease-out);
  }

  .sheet {
    position: relative;
    display: flex;
    flex-direction: column;
    box-sizing: border-box;
    min-height: 0;
    background: var(--color-chrome);
    color: var(--color-text);
    outline: none;
    animation: rise var(--motion-slow) var(--ease-emphasized);
  }

  /* On an iPad every sheet is a panel floating over the dimmed window. */
  .sheet-host[data-wide="true"] {
    justify-content: flex-start;
    align-items: center;
    padding: max(48px, env(safe-area-inset-top)) 24px 24px;
  }

  .sheet-host[data-wide="true"] .sheet {
    width: min(560px, 100%);
    max-height: min(720px, 100%);
    border-radius: var(--radius-panel);
    background: var(--color-chrome);
    box-shadow: var(--shadow-overlay);
    overflow: hidden;
  }

  /* On a phone a full sheet is the whole screen, inside the safe area. */
  .sheet-host[data-wide="false"][data-kind="full"] .sheet {
    height: 100%;
    padding-top: env(safe-area-inset-top);
    padding-inline: env(safe-area-inset-left) env(safe-area-inset-right);
  }

  .sheet-host[data-wide="false"][data-kind="action"] .sheet {
    max-height: 85%;
    padding-bottom: env(safe-area-inset-bottom);
    padding-inline: env(safe-area-inset-left) env(safe-area-inset-right);
    border-start-start-radius: var(--radius-panel);
    border-start-end-radius: var(--radius-panel);
    box-shadow: var(--shadow-sheet);
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    min-height: 3.25rem;
    padding: 4px 8px 4px 20px;
  }

  h2 {
    margin: 0;
    font-size: 1.125rem;
    font-weight: 650;
    letter-spacing: -0.01em;
  }

  .done {
    margin-inline-start: auto;
    min-width: 44px;
    min-height: 44px;
    padding: 0 12px;
    border: 0;
    border-radius: var(--radius-control);
    background: transparent;
    color: var(--color-text);
    font-weight: 600;
  }

  .done:active {
    background: var(--color-fill-pressed);
  }

  .body {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    -webkit-overflow-scrolling: touch;
  }

  .foot {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    border-top: 1px solid var(--color-border);
  }

  .sheet-host[data-wide="false"][data-kind="full"] .foot {
    padding-bottom: max(8px, env(safe-area-inset-bottom));
  }

  @keyframes rise {
    from {
      transform: translateY(24px);
      opacity: 0;
    }
  }

  @keyframes fade {
    from {
      opacity: 0;
    }
  }
</style>
