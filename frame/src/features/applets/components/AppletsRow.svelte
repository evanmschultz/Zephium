<script lang="ts">
  import { IS_MAC } from "$shared/platform";
  import * as stage from "../lib/stage.svelte";
  import { appletCopy } from "../lib/copy";

  /*
   * The applets, under the spaces: each opens over the whole window, like a
   * space that takes the screen. Nothing shows until one is added in
   * Settings › Applets.
   */
  const applets = $derived(IS_MAC ? stage.list() : []);
</script>

{#if applets.length > 0}
  <nav class="applets" aria-label={appletCopy.group}>
    <ul role="list">
      {#each applets as applet (applet.name)}
        <li>
          <button
            type="button"
            class="applet"
            aria-label={appletCopy.open(applet.name)}
            aria-current={stage.shownApplet() === applet.name ? "page" : undefined}
            title={applet.ready ? undefined : appletCopy.notReady(applet.name)}
            onclick={(event) => void stage.open(applet.name, { from: event.currentTarget })}
          >
            <span class="applet-mark" aria-hidden="true">{applet.name.charAt(0).toUpperCase()}</span
            >
            <span class="applet-label">{applet.name}</span>
          </button>
        </li>
      {/each}
    </ul>
    <p class="applet-notice" role="status">{stage.lastNotice()}</p>
  </nav>
{/if}

<style>
  .applets {
    flex: none;
    padding-inline: var(--sidebar-inset);
    padding-block: 2px 4px;
  }

  ul {
    display: flex;
    flex-direction: column;
    gap: var(--sidebar-row-gap);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .applet {
    display: flex;
    align-items: center;
    gap: 10px;
    inline-size: 100%;
    min-inline-size: 0;
    block-size: var(--row-sidebar);
    padding-inline: 8px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-label-secondary);
    font: inherit;
    font-size: var(--sidebar-row-text);
    font-weight: var(--sidebar-row-weight);
    text-align: start;
    cursor: default;
    outline: none;
    transition:
      background-color var(--motion-fast) var(--ease-out),
      color var(--motion-fast) var(--ease-out);
  }

  .applet:hover,
  .applet:focus-visible {
    background: var(--row-hover);
    color: var(--color-text);
  }

  .applet:focus-visible {
    box-shadow: var(--row-rim);
  }

  .applet-mark {
    display: grid;
    flex: none;
    place-items: center;
    inline-size: 16px;
    block-size: 16px;
    border-radius: 4px;
    background: var(--color-fill-strong);
    color: var(--color-text);
    font-size: 10px;
    font-weight: 700;
  }

  .applet-label {
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .applet-notice {
    margin: 0;
    padding-inline: 8px;
    color: var(--color-muted);
    font-size: 12px;
  }

  .applet-notice:empty {
    display: none;
  }

  @media (forced-colors: active) {
    .applet:focus-visible {
      outline: 2px solid Highlight;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .applet {
      transition: none;
    }
  }
</style>
