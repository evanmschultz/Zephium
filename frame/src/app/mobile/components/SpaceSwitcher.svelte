<script lang="ts">
  import { Add01Icon } from "@hugeicons/core-free-icons";
  import Icon from "$shared/ui/Icon";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { longPress } from "../gestures";
  import { arrowMove, opensContextMenu } from "../model/keyboard";
  import SpaceMark from "./SpaceMark.svelte";
  import TabMenu, { type MenuItem } from "./TabMenu.svelte";

  let { app }: { app: MobileController } = $props();

  const spaces = $derived(app.library.spaces);
  const current = $derived(app.currentSpace);
  const applets = $derived(app.applets);

  let switcher: HTMLElement | undefined = $state();
  let menu = $state<{ name: string; at: { x: number; y: number }; bounds: DOMRect } | null>(null);

  /** An applet's actions: a long press, a secondary click, the menu key or Shift-F10. */
  function openMenu(name: string, at: { x: number; y: number }) {
    // An iPhone never splits: the applet's one action is its tap.
    if (!app.canSplit) return;
    const area = switcher?.closest<HTMLElement>(".sheet, .sidebar") ?? switcher;
    if (area) menu = { name, at, bounds: area.getBoundingClientRect() };
  }

  function actions(name: string): MenuItem[] {
    const list: MenuItem[] = [
      { label: copy.appletOpen(name), run: () => void app.openApplet(name) },
    ];
    if (app.canOpenAppletBeside(name))
      list.push({ label: copy.openAppletBeside(name), run: () => void app.openAppletBeside(name) });
    return list;
  }

  /** Left and Right, Home and End move between the buttons of one strip: the spaces, or the applets. */
  function keydown(event: KeyboardEvent) {
    const name = (event.currentTarget as HTMLElement).dataset.applet;
    if (name && opensContextMenu(event)) {
      event.preventDefault();
      const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
      openMenu(name, { x: rect.left + 8, y: rect.bottom });
      return;
    }
    const strip = (event.currentTarget as HTMLElement).closest("ul");
    const buttons = [...(strip?.querySelectorAll<HTMLElement>("button") ?? [])];
    const index = buttons.indexOf(event.target as HTMLElement);
    if (index < 0) return;
    const to = arrowMove(event.key, index, buttons.length, buttons.length);
    if (to === null) return;
    event.preventDefault();
    buttons[to]?.focus();
  }
</script>

<!-- The space shown, which opens its editor, then every space to switch
     to, and New space. -->
<div class="switcher" bind:this={switcher}>
  {#if current}
    <div class="current">
      <button
        type="button"
        class="name"
        aria-label={copy.editSpace(current.name)}
        onclick={() => app.editSpace(current.id)}
      >
        <SpaceMark space={current} size={18} />
        <span class="label">{current.name}</span>
      </button>
      <p class="waiting" role="status">
        {#if app.waitingToSync}<span class="dot" aria-hidden="true"></span>{copy.waitingToSync}{/if}
      </p>
    </div>
  {/if}
  <nav aria-label={copy.spaces}>
    <ul class="strip">
      {#each spaces as space (space.id)}
        <li>
          <button
            type="button"
            class="space"
            data-current={space.id === current?.id}
            aria-label={space.name}
            aria-current={space.id === current?.id ? "true" : undefined}
            title={space.name}
            onclick={() => void app.selectSpace(space.id)}
            onkeydown={keydown}
          >
            <SpaceMark {space} size={18} />
          </button>
        </li>
      {/each}
      <li>
        <button
          type="button"
          class="space add"
          aria-label={copy.newSpace}
          title={copy.newSpace}
          onclick={() => app.editSpace(null)}
          onkeydown={keydown}
        >
          <Icon icon={Add01Icon} size={16} />
        </button>
      </li>
    </ul>
  </nav>
  <!-- The applets sit beside the spaces: each takes the whole screen. -->
  {#if applets.length > 0}
    <nav aria-label={copy.applets}>
      <ul class="strip">
        {#each applets as applet (applet.name)}
          <li>
            <button
              type="button"
              class="space"
              data-current={applet.name === app.frontApplet}
              aria-label={applet.name}
              aria-current={applet.name === app.frontApplet ? "true" : undefined}
              title={applet.name}
              data-applet={applet.name}
              aria-haspopup={app.canSplit ? "menu" : undefined}
              aria-keyshortcuts={app.canSplit ? "Shift+F10" : undefined}
              onclick={() => void app.openApplet(applet.name)}
              onkeydown={keydown}
              onpointerdown={(event) => {
                if (event.button !== 2) return;
                event.preventDefault();
                openMenu(applet.name, { x: event.clientX, y: event.clientY });
              }}
              oncontextmenu={(event) => event.preventDefault()}
              {@attach longPress((at) => openMenu(applet.name, at))}
            >
              <SpaceMark space={{ name: applet.name, look: {} }} size={18} />
            </button>
          </li>
        {/each}
      </ul>
    </nav>
  {/if}
  {#if menu}
    <TabMenu
      label={copy.appletActions(menu.name)}
      items={actions(menu.name)}
      at={menu.at}
      bounds={menu.bounds}
      onclose={() => (menu = null)}
    />
  {/if}
</div>

<style>
  .switcher {
    display: grid;
    gap: 2px;
    min-width: 0;
  }

  .current {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }

  .name {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    min-height: 44px;
    padding: 0 8px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-text);
    font-size: 1rem;
    font-weight: 650;
    text-align: start;
  }

  .name:active {
    background: var(--row-pressed);
  }

  .label {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .waiting {
    display: flex;
    align-items: center;
    gap: 5px;
    flex: none;
    margin: 0 0 0 auto;
    color: var(--color-muted);
    font-size: 0.75rem;
  }

  .dot {
    width: 0.4375rem;
    height: 0.4375rem;
    border-radius: 50%;
    background: var(--color-warning);
  }

  .strip {
    display: flex;
    flex-wrap: wrap;
    gap: 2px;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .space {
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-muted);
  }

  .space[data-current="true"] {
    background: var(--row-active);
    box-shadow: var(--row-rim);
  }

  .space:active {
    background: var(--row-pressed);
  }

  @media (forced-colors: active) {
    .space[data-current="true"] {
      outline: 2px solid Highlight;
    }
  }
</style>
