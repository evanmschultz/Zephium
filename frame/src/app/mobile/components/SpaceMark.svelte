<script lang="ts">
  import Icon from "$shared/ui/Icon";
  import type { SpaceView } from "../ipc";
  import { hueOf, markOf } from "../model/spaces";

  let {
    space,
    size = 18,
  }: {
    space: Pick<SpaceView, "name" | "look">;
    size?: number;
  } = $props();

  const mark = $derived(markOf(space));
  const hue = $derived(hueOf(space.look));
</script>

<!-- A space's symbol or emoji in its hue, or its first letter; decoration
     only, as the space's name always goes with it. -->
<span class="space-mark" data-hue={hue} style:--mark-size={`${size}px`} aria-hidden="true">
  {#if "symbol" in mark}<Icon icon={mark.symbol} {size} strokeWidth={1.8} />{:else}<span
      class="text">{mark.text}</span
    >{/if}
</span>

<style>
  .space-mark {
    --mark-ink: var(--color-label-secondary);

    display: inline-grid;
    flex: none;
    place-items: center;
    inline-size: var(--mark-size);
    block-size: var(--mark-size);
    color: var(--mark-ink);
  }

  .text {
    font-size: calc(var(--mark-size) * 0.82);
    font-weight: 650;
    line-height: 1;
  }

  .space-mark[data-hue="1"] {
    --mark-ink: var(--avatar-1-bottom);
  }

  .space-mark[data-hue="2"] {
    --mark-ink: var(--avatar-2-bottom);
  }

  .space-mark[data-hue="3"] {
    --mark-ink: var(--avatar-3-bottom);
  }

  .space-mark[data-hue="4"] {
    --mark-ink: var(--avatar-4-bottom);
  }

  .space-mark[data-hue="5"] {
    --mark-ink: var(--avatar-5-bottom);
  }

  .space-mark[data-hue="6"] {
    --mark-ink: var(--avatar-6-bottom);
  }

  .space-mark[data-hue="7"] {
    --mark-ink: var(--avatar-7-bottom);
  }

  .space-mark[data-hue="8"] {
    --mark-ink: var(--avatar-8-bottom);
  }

  .space-mark[data-hue="9"] {
    --mark-ink: var(--avatar-9-bottom);
  }

  :global(:root[data-theme="dark"]) .space-mark[data-hue="1"] {
    --mark-ink: var(--avatar-1-top);
  }

  :global(:root[data-theme="dark"]) .space-mark[data-hue="2"] {
    --mark-ink: var(--avatar-2-top);
  }

  :global(:root[data-theme="dark"]) .space-mark[data-hue="3"] {
    --mark-ink: var(--avatar-3-top);
  }

  :global(:root[data-theme="dark"]) .space-mark[data-hue="4"] {
    --mark-ink: var(--avatar-4-top);
  }

  :global(:root[data-theme="dark"]) .space-mark[data-hue="5"] {
    --mark-ink: var(--avatar-5-top);
  }

  :global(:root[data-theme="dark"]) .space-mark[data-hue="6"] {
    --mark-ink: var(--avatar-6-top);
  }

  :global(:root[data-theme="dark"]) .space-mark[data-hue="7"] {
    --mark-ink: var(--avatar-7-top);
  }

  :global(:root[data-theme="dark"]) .space-mark[data-hue="8"] {
    --mark-ink: var(--avatar-8-top);
  }

  :global(:root[data-theme="dark"]) .space-mark[data-hue="9"] {
    --mark-ink: var(--avatar-9-top);
  }

  @media (forced-colors: active) {
    .space-mark {
      --mark-ink: CanvasText;
    }
  }
</style>
