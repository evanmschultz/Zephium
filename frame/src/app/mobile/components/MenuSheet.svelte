<script lang="ts">
  import {
    Add01Icon,
    ArrowRight01Icon,
    Copy01Icon,
    HistoryIcon,
    IncognitoIcon,
    Search01Icon,
    Settings02Icon,
    Share01Icon,
    StarIcon,
  } from "@hugeicons/core-free-icons";
  import type { IconSvgElement } from "@hugeicons/svelte";
  import Icon from "$shared/ui/Icon";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import { isBlank } from "../model/format";
  import Sheet from "./Sheet.svelte";

  let {
    app,
    wide,
    oncopy,
  }: { app: MobileController; wide: boolean; oncopy: (url: string) => void } = $props();

  type Item = { label: string; icon: IconSvgElement; run: () => void };

  const items = $derived.by(() => {
    const list: Item[] = [
      { label: copy.newTab, icon: Add01Icon, run: () => app.startNewTab() },
      { label: copy.newPrivateTab, icon: IncognitoIcon, run: () => app.startNewTab(true) },
    ];
    const tab = app.activeTab;
    if (tab && !isBlank(tab.url)) {
      list.push({ label: copy.share, icon: Share01Icon, run: () => void app.share() });
      list.push({ label: copy.copyLink, icon: Copy01Icon, run: () => oncopy(tab.url) });
      if (!tab.error)
        list.push({ label: copy.findInPage, icon: Search01Icon, run: () => void app.findInPage() });
      if (!tab.private && !app.library.tabItems[tab.id])
        list.push({
          label: copy.addToEssentials,
          icon: StarIcon,
          run: () => {
            app.close();
            void app.keepTab(tab.id);
          },
        });
    }
    if (tab && app.library.spaces.length > 1)
      list.push({
        label: copy.moveToSpace,
        icon: ArrowRight01Icon,
        run: () => app.startMove({ kind: "tab", id: tab.id }),
      });
    list.push({ label: copy.history, icon: HistoryIcon, run: () => app.open("history") });
    list.push({ label: copy.settings, icon: Settings02Icon, run: () => app.open("settings") });
    return list;
  });
</script>

<Sheet title={copy.menu} titleHidden {wide} kind="action" onclose={() => app.close()}>
  <ul class="menu">
    {#each items as item (item.label)}
      <li>
        <button
          type="button"
          class="item"
          data-autofocus={item === items[0] ? "" : undefined}
          onclick={item.run}
        >
          <Icon icon={item.icon} size={20} />
          <span>{item.label}</span>
        </button>
      </li>
    {/each}
  </ul>
</Sheet>

<style>
  .menu {
    margin: 0;
    padding: 0 8px 8px;
    list-style: none;
  }

  .item {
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

  .item :global(svg) {
    color: var(--color-muted);
  }

  .item:active {
    background: var(--row-pressed);
  }
</style>
