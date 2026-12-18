<script lang="ts" module>
  /** One action of the menu. */
  export type MenuItem = { label: string; run: () => void; destructive?: boolean };
</script>

<script lang="ts">
  import { onMount } from "svelte";
  import { copy } from "../copy";
  import { arrowMove } from "../model/keyboard";

  let {
    label,
    items,
    at,
    bounds,
    onclose,
  }: {
    label: string;
    items: MenuItem[];
    /** Where it opens: the pointer, or the row it is for. */
    at: { x: number; y: number };
    /** The area it stays inside, so it never goes under a page view. */
    bounds: DOMRect;
    onclose: () => void;
  } = $props();

  let menu: HTMLElement | undefined = $state();
  let left = $state(0);
  let top = $state(0);

  const buttons = () => [...(menu?.querySelectorAll<HTMLElement>("[role='menuitem']") ?? [])];

  // It takes the focus and gives it back where it was, as a menu does.
  onMount(() => {
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const rect = menu?.getBoundingClientRect();
    const width = rect?.width ?? 0;
    const height = rect?.height ?? 0;
    left = Math.max(bounds.left + 4, Math.min(at.x, bounds.right - width - 4));
    top = at.y + height > bounds.bottom - 4 ? Math.max(bounds.top + 4, at.y - height) : at.y;
    buttons()[0]?.focus();
    return () => opener?.isConnected && opener.focus({ preventScroll: true });
  });

  function keydown(event: KeyboardEvent) {
    const list = buttons();
    const index = list.indexOf(document.activeElement as HTMLElement);
    if (event.key === "Escape" || event.key === "Tab") {
      event.preventDefault();
      event.stopPropagation();
      onclose();
      return;
    }
    const to = arrowMove(event.key, index, list.length);
    if (to !== null) {
      event.preventDefault();
      list[to]?.focus();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      // Past either end it goes round.
      event.preventDefault();
      list[event.key === "ArrowDown" ? 0 : list.length - 1]?.focus();
    }
  }
</script>

<!-- A press anywhere else closes it. -->
<button
  class="menu-scrim"
  type="button"
  tabindex="-1"
  aria-label={copy.close}
  onpointerdown={onclose}
></button>
<div
  bind:this={menu}
  class="tab-menu"
  role="menu"
  aria-label={label}
  tabindex="-1"
  style:left="{left}px"
  style:top="{top}px"
  onkeydown={keydown}
>
  {#each items as item (item.label)}
    <button
      type="button"
      role="menuitem"
      tabindex="-1"
      class:destructive={item.destructive}
      onclick={() => {
        onclose();
        item.run();
      }}>{item.label}</button
    >
  {/each}
</div>

<style>
  .menu-scrim {
    position: fixed;
    inset: 0;
    z-index: 20;
    padding: 0;
    border: 0;
    background: transparent;
  }

  .tab-menu {
    position: fixed;
    z-index: 21;
    display: grid;
    min-width: 200px;
    padding: 6px;
    border-radius: var(--radius-control);
    background: var(--color-surface);
    box-shadow: var(--shadow-menu);
    animation: menu-in var(--motion-base) var(--ease-out);
  }

  .tab-menu button {
    min-height: 44px;
    padding: 0 12px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-text);
    text-align: start;
    font-size: 0.9375rem;
    cursor: pointer;
  }

  .tab-menu button:focus-visible,
  .tab-menu button:focus {
    outline: 2px solid var(--color-ring);
    outline-offset: -2px;
    background: var(--color-fill);
  }

  .tab-menu button:active {
    background: var(--color-fill-pressed);
  }

  .tab-menu button.destructive {
    color: var(--color-danger);
  }

  @keyframes menu-in {
    from {
      opacity: 0;
      transform: scale(0.96);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .tab-menu {
      animation: none;
    }
  }
</style>
