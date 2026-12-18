<script lang="ts">
  import { IncognitoIcon } from "@hugeicons/core-free-icons";
  import Icon from "$shared/ui/Icon";
  import { monogram } from "../model/format";

  let {
    item,
    isPrivate = false,
    size = "regular",
  }: {
    item: { title: string; url: string };
    isPrivate?: boolean;
    size?: "regular" | "large";
  } = $props();

  // Page favicons are remote images, which the privileged chrome never
  // loads; a site is marked by its letter instead.
  const letter = $derived(monogram(item));
</script>

<span class="mark" data-size={size} data-private={isPrivate} aria-hidden="true">
  {#if isPrivate}<Icon
      icon={IncognitoIcon}
      size={size === "large" ? 22 : 16}
    />{:else if letter}{letter}{:else}<span class="dot"></span>{/if}
</span>

<style>
  .mark {
    display: inline-grid;
    place-items: center;
    flex: none;
    width: 1.75rem;
    height: 1.75rem;
    border-radius: var(--radius-inset);
    background: var(--color-fill-strong);
    color: var(--color-text);
    font-size: 0.8125rem;
    font-weight: 650;
    line-height: 1;
  }

  .mark[data-size="large"] {
    width: 2.75rem;
    height: 2.75rem;
    border-radius: var(--radius-row);
    font-size: 1.125rem;
  }

  .mark[data-private="true"] {
    background: var(--color-lit);
    color: var(--color-on-lit);
  }

  .dot {
    width: 0.375rem;
    height: 0.375rem;
    border-radius: 50%;
    background: currentcolor;
    opacity: 0.5;
  }
</style>
