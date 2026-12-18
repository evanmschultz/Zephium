<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import {
    commands,
    type SyncLinkCode,
    type SyncLinkRefusal,
    type SyncLinkRequest,
  } from "$shared/ipc/bindings";
  import Button from "$shared/ui/Button";
  import Field from "$shared/ui/Field";
  import AccountDialog from "../account/AccountDialog.svelte";
  import { countdown, nameProblem, syncCopy as copy } from "../../lib/sync";
  import QrCode from "./QrCode.svelte";

  let {
    open = $bindable(false),
    suggested,
    taken,
    onchange,
  }: {
    open?: boolean;
    suggested: string;
    /** Names already in use, linked or waiting. */
    taken: readonly string[];
    /** A device asked, was approved or was rejected: the page should read it. */
    onchange: () => void;
  } = $props();

  // name → code (waiting for the device to scan) → asking (the owner
  // compares the code and approves or rejects) → linked or rejected.
  type Step = "name" | "code" | "asking" | "linked" | "rejected" | "expired";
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
  let request = $state.raw<SyncLinkRequest | null>(null);
  let deciding = $state<"approve" | "reject" | null>(null);
  let gone = $state(false);
  let closeTimer: ReturnType<typeof setTimeout> | undefined;

  const problem = $derived(nameProblem(name, taken));
  const left = $derived(code ? (code.expires_at ?? 0) - now : 0);
  const status = $derived.by(() => {
    if (step === "code") return copy.waiting;
    if (step === "asking" && request) return copy.asksStatus(request.name);
    if (step === "linked" && code) return copy.approvedStatus(code.name);
    if (step === "rejected" && code) return copy.rejectedStatus(code.name);
    return "";
  });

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
    request = null;
    gone = false;
    showLink = false;
    copied = null;
  }

  // A code nobody used goes with the dialog; a device that already asks
  // stays under "Waiting for your approval" on the page.
  function closed() {
    clearTimeout(closeTimer);
    if (step === "code" && code) void commands.syncLinkCancel(code.device_id).catch(() => false);
    code = null;
    request = null;
    showLink = false;
  }

  /** The secret leaves the dialog once a device used the code. */
  function forgetLink() {
    if (code) code = { ...code, link: "", qr_path: "" };
    showLink = false;
  }

  function linked() {
    step = "linked";
    request = null;
    onchange();
    closeTimer = setTimeout(() => (open = false), 2500);
  }

  async function approve() {
    if (!request || deciding) return;
    const id = request.id;
    deciding = "approve";
    try {
      const result = await commands.syncLinkApprove(id);
      if (request?.id !== id) return;
      if (result === "approved") linked();
      else if (result === "contested") request = { ...request, contested: true };
      else gone = true;
    } catch {
      gone = true;
    } finally {
      deciding = null;
    }
  }

  async function reject() {
    if (!request || deciding) return;
    const id = request.id;
    deciding = "reject";
    try {
      // False: it is no longer waiting (approved elsewhere, as from the
      // command line, or gone). The next check of its state says which.
      if (!(await commands.syncLinkCancel(id))) {
        gone = true;
        return;
      }
      step = "rejected";
      request = null;
      onchange();
    } catch {
      gone = true;
    } finally {
      deciding = null;
    }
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

  // While the code or the request shows: the countdown ticks and the Mac
  // is asked whether the device has asked, or was approved elsewhere.
  $effect(() => {
    if ((step !== "code" && step !== "asking") || !code) return;
    const id = code.device_id;
    let asking = false;
    const timer = setInterval(() => {
      now = Date.now() / 1000;
      if (asking) return;
      asking = true;
      commands
        .syncLinkState(id)
        .then((state) => {
          if (code?.device_id !== id || (step !== "code" && step !== "asking")) return;
          if (state.state === "asking") {
            if (step === "code") {
              forgetLink();
              step = "asking";
              onchange();
            }
            // A decision in flight owns the request until it settles.
            if (!deciding) request = state.request;
          } else if (state.state === "linked") {
            forgetLink();
            linked();
          } else if (state.state === "expired" || state.state === "gone") {
            step = "expired";
            code = null;
            request = null;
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
  {:else if step === "asking" && request}
    <div class="ask">
      <p class="scan">{copy.asks(request.name)}</p>
      {#if request.model}<p class="quiet">{copy.model(request.model)}</p>{/if}
      <p>{copy.checkCode}</p>
      <p class="digits" aria-label={copy.codeLabel(request.code)}>{request.code}</p>
      {#if request.contested}<p class="error" role="alert">{copy.contested}</p>{/if}
      {#if gone}<p class="error" role="alert">{copy.requestGone}</p>{/if}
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
  {:else if step === "asking" && request}
    <footer>
      <Button
        variant="danger"
        pending={deciding === "reject"}
        disabled={!!deciding && deciding !== "reject"}
        onclick={() => void reject()}>{copy.reject}</Button
      >
      <Button
        variant="primary"
        pending={deciding === "approve"}
        disabled={request.contested || gone || (!!deciding && deciding !== "approve")}
        onclick={() => void approve()}>{copy.approve}</Button
      >
    </footer>
  {:else if step === "linked" || step === "rejected"}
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
  .ask {
    display: grid;
    justify-items: center;
    gap: 8px;
    text-align: center;
  }

  .digits {
    margin-block: 4px;
    color: var(--color-text);
    font-family: var(--font-mono);
    font-size: 2rem;
    font-variant-numeric: tabular-nums;
    font-weight: 600;
    letter-spacing: 0.08em;
  }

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
