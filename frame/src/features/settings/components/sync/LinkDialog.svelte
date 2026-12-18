<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import { commands, type SyncLinkCode, type SyncLinkRefusal } from "$shared/ipc/bindings";
  import Button from "$shared/ui/Button";
  import Field from "$shared/ui/Field";
  import AccountDialog from "../account/AccountDialog.svelte";
  import { countdown, nameProblem, syncCopy as copy } from "../../lib/sync";
  import QrCode from "./QrCode.svelte";

  let {
    open = $bindable(false),
    suggested,
    taken,
    onlinked,
  }: {
    open?: boolean;
    suggested: string;
    /** Names already in use, linked or waiting. */
    taken: readonly string[];
    /** A device linked: the list should read it. */
    onlinked: () => void;
  } = $props();

  type Step = "name" | "code" | "linked" | "expired";
  let step = $state<Step>("name");
  let name = $state("");
  let touched = $state(false);
  let starting = $state(false);
  let refused = $state<SyncLinkRefusal | null>(null);
  // The code holds the device secret: it lives here only while it shows.
  let code = $state.raw<SyncLinkCode | null>(null);
  let now = $state(Date.now() / 1000);
  let showLink = $state(false);
  let copied = $state<"copied" | "failed" | null>(null);
  let closeTimer: ReturnType<typeof setTimeout> | undefined;

  const problem = $derived(nameProblem(name, taken));
  const left = $derived(code ? (code.expires_at ?? 0) - now : 0);
  const status = $derived(
    step === "code" ? copy.waiting : step === "linked" && code ? copy.linked(code.name) : "",
  );

  // Each time it opens it starts over at the name; closing it before the
  // device used the code withdraws the code.
  $effect(() => {
    if (open) untrack(opened);
    else untrack(closed);
  });

  function opened() {
    step = "name";
    name = suggested;
    touched = false;
    refused = null;
    code = null;
    showLink = false;
    copied = null;
  }

  function closed() {
    clearTimeout(closeTimer);
    if (step === "code" && code) void commands.syncLinkCancel(code.device_id).catch(() => false);
    code = null;
    showLink = false;
  }

  // The page can go away with the dialog open: the code goes with it.
  onDestroy(closed);

  async function start() {
    touched = true;
    if (problem || starting) return;
    starting = true;
    refused = null;
    try {
      const result = await commands.syncLinkStart(name.trim());
      if (!open) {
        // Closed while the code was being made: it must not outlive the dialog.
        if (result.kind === "code") void commands.syncLinkCancel(result.code.device_id);
        return;
      }
      if (result.kind === "refused") {
        refused = result.reason;
        return;
      }
      code = result.code;
      now = Date.now() / 1000;
      showLink = false;
      copied = null;
      step = "code";
    } catch {
      refused = "failed";
    } finally {
      starting = false;
    }
  }

  // While the code shows: the countdown ticks and the Mac is asked whether
  // the device has signed its first request.
  $effect(() => {
    if (step !== "code" || !code) return;
    const id = code.device_id;
    let asking = false;
    const timer = setInterval(() => {
      now = Date.now() / 1000;
      if (asking) return;
      asking = true;
      commands
        .syncLinkState(id)
        .then((state) => {
          if (code?.device_id !== id || step !== "code") return;
          if (state === "linked") {
            step = "linked";
            code = { ...code, link: "", qr_path: "" };
            onlinked();
            closeTimer = setTimeout(() => (open = false), 2500);
          } else if (state === "expired" || state === "gone") {
            step = "expired";
            code = null;
          }
        })
        .catch(() => {
          // Asked again on the next tick.
        })
        .finally(() => (asking = false));
    }, 1000);
    return () => clearInterval(timer);
  });

  async function copyLink() {
    if (!code) return;
    copied = await navigator.clipboard.writeText(code.link).then(
      () => "copied" as const,
      () => "failed" as const,
    );
  }
</script>

<AccountDialog
  bind:open
  title={copy.linkTitle}
  description={step === "name" ? copy.nameDescription : undefined}
  width={440}
>
  {#if step === "name"}
    <form
      onsubmit={(event) => {
        event.preventDefault();
        void start();
      }}
    >
      <Field
        label={copy.nameLabel}
        bind:value={name}
        maxlength={64}
        autocomplete="off"
        spellcheck="false"
        error={(touched || name !== suggested) && problem ? problem : undefined}
      />
      {#if refused}<p class="error" role="alert">{copy.refusal[refused]}</p>{/if}
      <footer>
        <Button onclick={() => (open = false)}>{copy.cancel}</Button>
        <Button type="submit" variant="primary" pending={starting} disabled={!!problem}
          >{copy.showCode}</Button
        >
      </footer>
    </form>
  {:else if step === "code" && code}
    <div class="code">
      <p class="scan">{copy.scan}</p>
      <QrCode size={code.qr_size} path={code.qr_path} label={copy.qrLabel(code.name)} />
      <p class="quiet">{copy.scanThen}</p>
    </div>
  {:else if step === "expired"}
    <p class="error" role="alert">{copy.expired}</p>
  {/if}
  <!-- One live region for the whole wait, so the change to linked is read. -->
  <p class="state" class:linked={step === "linked"} role="status">{status}</p>
  {#if step === "code" && code}
    <p class="quiet expiry">{copy.expiresIn(countdown(left))}</p>
    <details class="instead" bind:open={showLink}>
      <summary>{copy.showLink}</summary>
      {#if showLink}
        <p class="quiet help">{copy.linkHelp}</p>
        <div class="link">
          <Field
            label={copy.linkField}
            labelHidden
            readonly
            value={code.link}
            spellcheck="false"
            class="link-text"
          />
          <Button size="compact" onclick={() => void copyLink()}>{copy.copyLink}</Button>
        </div>
        {#if copied}<p class="quiet help" role="status">
            {copied === "copied" ? copy.copied : copy.copyFailed}
          </p>{/if}
      {/if}
    </details>
    <footer>
      <Button onclick={() => (open = false)}>{copy.cancel}</Button>
    </footer>
  {:else if step === "linked"}
    <footer>
      <Button variant="primary" onclick={() => (open = false)}>{copy.done}</Button>
    </footer>
  {:else if step === "expired"}
    <footer>
      <Button onclick={() => (open = false)}>{copy.cancel}</Button>
      <Button variant="primary" pending={starting} onclick={() => void start()}
        >{copy.newCode}</Button
      >
    </footer>
  {/if}
</AccountDialog>

<style>
  .code {
    display: grid;
    justify-items: center;
    gap: 12px;
    text-align: center;
  }

  p {
    margin: 0;
    font-size: var(--text-body);
    line-height: 1.5;
  }

  .scan {
    font-weight: 500;
    color: var(--color-text);
  }

  .quiet {
    color: var(--color-muted);
    font-size: var(--text-label);
  }

  .state {
    margin-block-start: 12px;
    color: var(--color-text);
    text-align: center;
  }

  .state:empty {
    display: none;
  }

  .linked {
    color: var(--color-success);
    font-weight: 500;
  }

  .expiry {
    text-align: center;
  }

  .error {
    margin-block-start: 12px;
    color: var(--color-danger);
  }

  .instead {
    margin-block-start: 18px;
  }

  .instead summary {
    color: var(--color-muted);
    font-size: var(--text-label);
    cursor: pointer;
  }

  .instead summary:focus-visible {
    outline: 2px solid var(--color-ring);
    outline-offset: 2px;
    border-radius: var(--radius-control-compact);
  }

  .help {
    margin-block: 8px;
  }

  .link {
    display: flex;
    gap: 8px;
    align-items: center;
  }

  .link :global(.link-text) {
    flex: 1;
  }

  .link :global(.link-text input) {
    font-family: var(--font-mono);
    font-size: var(--text-caption);
  }
</style>
