<script lang="ts">
  import Icon from "$shared/ui/Icon";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import type { SpaceIcon, SpaceLook } from "../ipc";
  import { hueOf, SPACE_COLORS, SPACE_SYMBOLS } from "../model/spaces";
  import Sheet from "./Sheet.svelte";
  import SpaceMark from "./SpaceMark.svelte";

  let { app, wide }: { app: MobileController; wide: boolean } = $props();

  const uid = $props.id();
  const space = $derived(
    app.editing === null
      ? null
      : (app.library.spaces.find((each) => each.id === app.editing) ?? null),
  );
  const index = $derived(space ? app.library.spaces.indexOf(space) : -1);
  // svelte-ignore state_referenced_locally
  let name = $state(space?.name ?? "");
  // svelte-ignore state_referenced_locally
  let color = $state(space ? hueOf(space.look) : 0);
  // svelte-ignore state_referenced_locally
  let icon = $state<SpaceIcon | null>(space?.look.icon ?? null);
  let saving = $state(false);
  const symbol = $derived(icon && "symbol" in icon ? icon.symbol : null);
  const emoji = $derived(icon && "emoji" in icon ? icon.emoji : null);
  const look = $derived<SpaceLook>({ ...(space?.look ?? {}), icon, color });
  const blank = $derived(name.trim() === "");

  async function save() {
    if (blank || saving) return;
    saving = true;
    try {
      await app.saveSpace(name.trim(), look);
    } finally {
      saving = false;
    }
  }
</script>

<Sheet title={space ? copy.editSpaceTitle : copy.newSpaceTitle} {wide} onclose={() => app.close()}>
  <form
    class="space"
    id={`${uid}-form`}
    onsubmit={(event) => {
      event.preventDefault();
      void save();
    }}
  >
    <div class="preview" aria-hidden="true">
      <SpaceMark space={{ name: name || "?", look }} size={28} />
    </div>
    <label class="field">
      <span>{copy.spaceName}</span>
      <input
        bind:value={name}
        type="text"
        maxlength="48"
        autocomplete="off"
        autocapitalize="words"
        enterkeyhint="done"
        data-autofocus={space ? undefined : ""}
        aria-invalid={blank}
      />
    </label>

    <fieldset>
      <legend>{copy.spaceColor}</legend>
      <div class="choices">
        {#each Array.from({ length: SPACE_COLORS }, (_, at) => at) as hue (hue)}
          <button
            type="button"
            class="swatch"
            data-hue={hue}
            aria-pressed={color === hue}
            aria-label={hue === 0 ? copy.noColor : copy.colorN(hue)}
            onclick={() => (color = hue)}
          ></button>
        {/each}
      </div>
    </fieldset>

    <fieldset>
      <legend>{copy.spaceIcon}</legend>
      <div class="choices">
        <button
          type="button"
          class="glyph"
          aria-pressed={icon === null}
          aria-label={copy.noIcon}
          onclick={() => (icon = null)}>–</button
        >
        {#if emoji}
          <button type="button" class="glyph" aria-pressed="true" aria-label={copy.keepsEmoji}
            >{emoji}</button
          >
        {/if}
        {#each SPACE_SYMBOLS as glyph, at (at)}
          <button
            type="button"
            class="glyph"
            aria-pressed={symbol === at}
            aria-label={copy.iconN(at + 1)}
            onclick={() => (icon = { symbol: at })}
          >
            <Icon icon={glyph} size={18} />
          </button>
        {/each}
      </div>
    </fieldset>

    {#if space}
      <div class="manage">
        <button
          type="button"
          class="plain"
          disabled={index <= 0}
          onclick={() => void app.moveSpace(space.id, false)}>{copy.moveEarlier}</button
        >
        <button
          type="button"
          class="plain"
          disabled={index >= app.library.spaces.length - 1}
          onclick={() => void app.moveSpace(space.id, true)}>{copy.moveLater}</button
        >
        <button type="button" class="plain danger" onclick={() => void app.deleteSpace(space.id)}
          >{copy.deleteSpaceAsk}</button
        >
      </div>
    {/if}
  </form>

  {#snippet footer()}
    <button type="button" class="action" onclick={() => app.close()}>{copy.cancel}</button>
    <button type="submit" form={`${uid}-form`} class="action primary" disabled={blank || saving}
      >{space ? copy.save : copy.create}</button
    >
  {/snippet}
</Sheet>

<style>
  .space {
    display: grid;
    gap: 18px;
    padding: 4px 20px 24px;
  }

  .preview {
    display: grid;
    place-items: center;
    width: 3.5rem;
    height: 3.5rem;
    margin: 0 auto;
    border-radius: var(--radius-card);
    background: var(--color-fill);
  }

  .field {
    display: grid;
    gap: 6px;
    color: var(--color-muted);
    font-size: 0.8125rem;
    font-weight: 600;
  }

  .field input {
    box-sizing: border-box;
    width: 100%;
    min-height: 44px;
    padding: 0 12px;
    border: 0;
    border-radius: var(--radius-control);
    background: var(--color-field);
    color: var(--color-text);
    font-size: 1rem;
    font-weight: 450;
  }

  .field input:focus-visible {
    outline: none;
    box-shadow: var(--shadow-field-focus);
  }

  fieldset {
    margin: 0;
    padding: 0;
    border: 0;
  }

  legend {
    margin-bottom: 6px;
    padding: 0;
    color: var(--color-muted);
    font-size: 0.8125rem;
    font-weight: 600;
  }

  .choices {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }

  .swatch,
  .glyph {
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    padding: 0;
    border: 0;
    border-radius: 50%;
    background: transparent;
    color: var(--color-text);
  }

  .glyph {
    border-radius: var(--radius-row);
    background: var(--color-fill);
  }

  .swatch::before {
    content: "";
    width: 1.625rem;
    height: 1.625rem;
    border-radius: 50%;
    background: var(--swatch, var(--color-fill-strong));
    box-shadow: inset 0 0 0 1px var(--color-border);
  }

  .swatch[aria-pressed="true"],
  .glyph[aria-pressed="true"] {
    box-shadow: 0 0 0 2px var(--color-lit);
  }

  .swatch[data-hue="1"] {
    --swatch: var(--avatar-1-top);
  }

  .swatch[data-hue="2"] {
    --swatch: var(--avatar-2-top);
  }

  .swatch[data-hue="3"] {
    --swatch: var(--avatar-3-top);
  }

  .swatch[data-hue="4"] {
    --swatch: var(--avatar-4-top);
  }

  .swatch[data-hue="5"] {
    --swatch: var(--avatar-5-top);
  }

  .swatch[data-hue="6"] {
    --swatch: var(--avatar-6-top);
  }

  .swatch[data-hue="7"] {
    --swatch: var(--avatar-7-top);
  }

  .swatch[data-hue="8"] {
    --swatch: var(--avatar-8-top);
  }

  .swatch[data-hue="9"] {
    --swatch: var(--avatar-9-top);
  }

  .manage {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .plain {
    min-height: 44px;
    padding: 0 14px;
    border: 0;
    border-radius: var(--radius-control);
    background: var(--color-fill);
    color: var(--color-text);
    font-weight: 600;
  }

  .plain:disabled {
    color: var(--color-faint);
  }

  .plain.danger {
    color: var(--color-danger);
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

  .action.primary {
    background: var(--color-lit);
    color: var(--color-on-lit);
  }

  .action:disabled {
    opacity: 0.5;
  }

  @media (forced-colors: active) {
    .swatch[aria-pressed="true"],
    .glyph[aria-pressed="true"] {
      outline: 2px solid Highlight;
    }
  }
</style>
