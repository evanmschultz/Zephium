<script lang="ts">
  import { Cancel01Icon, UndoIcon } from "@hugeicons/core-free-icons";
  import { devices, devicesCopy as copy } from "$domain/devices";
  import { tabs } from "$domain/tabs";
  import * as attention from "$session/attention.svelte";
  import * as notices from "$session/notice.svelte";
  import Button from "$shared/ui/Button";
  import IconButton from "$shared/ui/IconButton";
  import type { SyncUndo } from "$shared/ipc/bindings";
  import { on } from "svelte/events";

  /** `compact`: the rail, with room for the Undo button alone. */
  let { compact = false }: { compact?: boolean } = $props();

  /** Long enough to read the line and reach Undo; held while the pointer or
   *  focus is on it, so no one is timed out of it. */
  const LINGER = 8000;

  $effect(() => devices.watch());

  let gone = $state<string | null>(null);
  let held = $state(false);
  let pending = $state(false);
  /** The offer held with the pointer or focus. It stays while held, even
   *  once Rust no longer offers it to a sidebar drawn now; its Undo still
   *  works. */
  let latched = $state.raw<SyncUndo | null>(null);

  const live = $derived.by(() => {
    const next = devices.undoOffer();
    if (!next || next.key === gone || !devices.shares(tabs.profile()?.id)) return null;
    return next;
  });
  const offer = $derived(held && latched && latched.key !== gone ? latched : live);

  // A put-away column comes out while there is something to undo.
  $effect(() => {
    if (offer) return attention.hold();
  });

  // A change made here first: Rust offers it, this line shows it.
  $effect(() => {
    const shown = offer;
    if (!shown || held || pending) return;
    const timer = setTimeout(() => (gone = shown.key), LINGER);
    return () => clearTimeout(timer);
  });

  function text(shown: SyncUndo) {
    const title = shown.title.trim() || copy.untitled;
    if (shown.kind === "essentials") return copy.undoEssentials(title, shown.count);
    if (shown.kind === "pinned") return copy.undoPinned(title, shown.count);
    return copy.undoRemoved(title, shown.count);
  }

  async function undo(shown: SyncUndo) {
    if (pending) return;
    pending = true;
    const done = await devices.undo(shown.key);
    pending = false;
    gone = shown.key;
    held = false;
    if (!done) notices.show(copy.undoFailed, "data");
  }

  function dismiss(shown: SyncUndo) {
    gone = shown.key;
    held = false;
  }

  /** Holds the line while the pointer or focus is on it; Escape inside
   *  dismisses it. */
  function holding(shown: SyncUndo) {
    const hold = () => {
      held = true;
      latched = shown;
    };
    return (element: HTMLElement) => {
      const off = [
        on(element, "pointerenter", hold),
        on(element, "pointerleave", () => (held = false)),
        on(element, "focusin", hold),
        on(element, "focusout", (event) => {
          if (!element.contains(event.relatedTarget as Node | null)) held = false;
        }),
        on(element, "keydown", (event) => {
          if (event.key !== "Escape") return;
          event.stopPropagation();
          dismiss(shown);
        }),
      ];
      return () => off.forEach((stop) => stop());
    };
  }
</script>

<!-- Always present, so a screen reader hears each new line as it comes. -->
<p class="sr-only" role="status">{offer ? text(offer) : ""}</p>
{#if offer && compact}
  {@const shown = offer}
  {#key shown.key}
    <div class="sync-undo-rail" {@attach holding(shown)}>
      <IconButton
        icon={UndoIcon}
        label={copy.undoNamed(text(shown))}
        size={15}
        buttonSize={32}
        {pending}
        onclick={() => void undo(shown)}
      />
    </div>
  {/key}
{:else if offer}
  {@const shown = offer}
  {#key shown.key}
    <div
      class="sync-undo"
      role="group"
      aria-labelledby={`sync-undo-${shown.key}`}
      {@attach holding(shown)}
    >
      <p class="text" id={`sync-undo-${shown.key}`}>{text(shown)}</p>
      <Button size="compact" variant="ghost" {pending} onclick={() => void undo(shown)}
        >{copy.undo}</Button
      >
      <IconButton
        icon={Cancel01Icon}
        label={copy.dismiss}
        size={12}
        buttonSize={24}
        onclick={() => dismiss(shown)}
      />
    </div>
  {/key}
{/if}

<style>
  .sync-undo {
    display: flex;
    flex: none;
    align-items: center;
    gap: 6px;
    margin: 6px var(--sidebar-inset);
    padding: 6px 6px 6px 12px;
    border-radius: var(--radius-row);
    background: var(--row-active);
    box-shadow: var(--row-rim);
    animation: rise var(--motion-base) var(--ease-emphasized) both;
  }

  .sync-undo-rail {
    display: grid;
    flex: none;
    place-items: center;
    margin: 4px auto;
    border-radius: var(--radius-row);
    background: var(--row-active);
    box-shadow: var(--row-rim);
    animation: rise var(--motion-base) var(--ease-emphasized) both;
  }

  .text {
    flex: 1;
    min-inline-size: 0;
    margin: 0;
    color: var(--color-text);
    font-size: var(--text-label);
    font-weight: 500;
    line-height: 1.35;
    overflow-wrap: anywhere;
  }

  @keyframes rise {
    from {
      opacity: 0;
      translate: 0 6px;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .sync-undo,
    .sync-undo-rail {
      animation: none;
    }
  }
</style>
