<script lang="ts">
  import { LaptopIcon } from "@hugeicons/core-free-icons";
  import Button from "$shared/ui/Button";
  import Icon from "$shared/ui/Icon";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import type { Link } from "../ipc";
  import { hostOf, titleOf } from "../model/format";
  import TabMark from "./TabMark.svelte";

  let { app }: { app: MobileController } = $props();

  const sections = (space: { favorites: Link[]; pinned: Link[]; today: Link[] }) =>
    [
      { name: copy.favorites, links: space.favorites },
      { name: copy.pinned, links: space.pinned },
      { name: copy.todayTabs, links: space.today },
    ].filter((section) => section.links.length);
</script>

<div class="mac">
  {#if app.mac.status === "ready"}
    {#if app.mac.session.spaces.every((space) => !sections(space).length)}
      <p class="note">{copy.macEmpty}</p>
    {/if}
    {#each app.mac.session.spaces as space, at (`${at}:${space.name}`)}
      {#if sections(space).length}
        <section class="space" aria-label={space.name}>
          <h3>{space.name}</h3>
          {#each sections(space) as section (section.name)}
            <h4>{section.name}</h4>
            <ul>
              {#each section.links as link, index (`${index}:${link.url}`)}
                <li>
                  <button type="button" class="link" onclick={() => void app.visit(link.url, true)}>
                    <TabMark item={link} />
                    <span class="copy">
                      <span class="title">{titleOf(link, link.url)}</span>
                      <span class="sub">{hostOf(link.url)}</span>
                    </span>
                  </button>
                </li>
              {/each}
            </ul>
          {/each}
        </section>
      {/if}
    {/each}
    <div class="actions">
      <Button variant="ghost" onclick={() => void app.loadMacSession()}>{copy.refresh}</Button>
    </div>
  {:else}
    <div class="ask">
      <span class="glyph" aria-hidden="true"><Icon icon={LaptopIcon} size={22} /></span>
      <p class="note">{app.mac.status === "error" ? copy.macUnreachable : copy.onYourMacHelp}</p>
      <Button
        variant="secondary"
        pending={app.mac.status === "loading"}
        onclick={() => void app.loadMacSession()}>{copy.showMacTabs}</Button
      >
    </div>
  {/if}
</div>

<style>
  .mac {
    padding: 0 8px 16px;
  }

  h3 {
    margin: 16px 12px 2px;
    font-size: 1.0625rem;
    font-weight: 650;
  }

  h4 {
    margin: 10px 12px 2px;
    color: var(--color-muted);
    font-size: 0.8125rem;
    font-weight: 600;
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .link {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    min-height: 52px;
    padding: 6px 12px;
    border: 0;
    border-radius: var(--radius-row);
    background: transparent;
    color: var(--color-text);
    text-align: start;
  }

  .link:active {
    background: var(--row-pressed);
  }

  .copy {
    display: grid;
    gap: 1px;
    min-width: 0;
  }

  .title,
  .sub {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .sub {
    color: var(--color-muted);
    font-size: 0.8125rem;
  }

  .ask {
    display: grid;
    justify-items: center;
    gap: 12px;
    padding: 28px 16px;
    text-align: center;
  }

  .glyph {
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    border-radius: var(--radius-card);
    background: var(--color-fill);
    color: var(--color-muted);
  }

  .note {
    max-width: 34ch;
    margin: 0;
    color: var(--color-muted);
    line-height: 1.5;
  }

  .actions {
    display: flex;
    justify-content: center;
    padding-top: 12px;
  }

  .ask :global(.ui-button),
  .actions :global(.ui-button) {
    min-height: 44px;
  }
</style>
