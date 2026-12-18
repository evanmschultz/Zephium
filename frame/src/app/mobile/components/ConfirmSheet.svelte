<script lang="ts">
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { deleteWording } from "../model/spaces";
  import Sheet from "./Sheet.svelte";

  let { app, wide }: { app: MobileController; wide: boolean } = $props();

  const uid = $props.id();
  const wording = $derived(app.warning ? deleteWording(app.warning) : null);
</script>

<!-- Before a delete that spreads to every linked device, or one careful
     deletes refuses: what it removes and where, or why it cannot. -->
{#if wording}
  <Sheet
    title={wording.title}
    {wide}
    kind="action"
    alert
    describedby={`${uid}-body`}
    onclose={() => app.close()}
  >
    <div class="body" id={`${uid}-body`}>
      {#each wording.lines as line, at (at)}<p>{line}</p>{/each}
    </div>
    {#snippet footer()}
      {#if wording.confirm}
        <button type="button" class="action" data-autofocus onclick={() => app.close()}
          >{copy.cancel}</button
        >
        <button type="button" class="action danger" onclick={() => void app.confirmDelete()}
          >{wording.confirm}</button
        >
      {:else}
        <button type="button" class="action" data-autofocus onclick={() => app.close()}
          >{copy.ok}</button
        >
      {/if}
    {/snippet}
  </Sheet>
{/if}

<style>
  .body {
    display: grid;
    gap: 8px;
    padding: 0 20px 16px;
  }

  p {
    margin: 0;
    color: var(--color-label-secondary);
    font-size: 0.9375rem;
    line-height: 1.45;
  }

  .action {
    flex: 1;
    min-height: 44px;
    padding: 0 14px;
    border: 0;
    border-radius: var(--radius-control-large);
    background: var(--color-control);
    color: var(--color-on-control);
    font-weight: 600;
    box-shadow: var(--shadow-control);
  }

  .action.danger {
    background: var(--color-danger);
    color: var(--color-on-lit);
  }
</style>
