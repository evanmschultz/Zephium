<script lang="ts">
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { spaceOfTab } from "../model/spaces";
  import Sheet from "./Sheet.svelte";
  import SpaceMark from "./SpaceMark.svelte";

  let { app, wide }: { app: MobileController; wide: boolean } = $props();

  /** The space what moves is in now; it is not offered. */
  const from = $derived.by(() => {
    const moving = app.moving;
    if (!moving) return null;
    if (moving.kind === "tab") return spaceOfTab(app.library, moving.id);
    return (
      app.library.spaces.find((space) =>
        [...space.essentials, ...space.pinned].some((item) => item.id === moving.id),
      )?.id ?? null
    );
  });
  const spaces = $derived(app.library.spaces.filter((space) => space.id !== from));
</script>

<Sheet title={copy.moveTitle} {wide} kind="action" onclose={() => app.close()}>
  <ul class="spaces">
    {#each spaces as space, at (space.id)}
      <li>
        <button
          type="button"
          class="space"
          data-autofocus={at === 0 ? "" : undefined}
          onclick={() => void app.moveTo(space.id)}
        >
          <SpaceMark {space} size={20} />
          <span>{space.name}</span>
        </button>
      </li>
    {/each}
  </ul>
</Sheet>

<style>
  .spaces {
    margin: 0;
    padding: 0 8px 8px;
    list-style: none;
  }

  .space {
    display: flex;
    align-items: center;
    gap: 14px;
    width: 100%;
    min-height: 50px;
    padding: 0 14px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-text);
    font-size: 1.0625rem;
    text-align: start;
  }

  .space:active {
    background: var(--row-pressed);
  }
</style>
