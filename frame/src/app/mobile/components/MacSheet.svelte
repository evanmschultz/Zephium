<script lang="ts">
  import { onMount } from "svelte";
  import type { MobileController } from "../controller.svelte";
  import { copy } from "../copy";
  import MacSession from "./MacSession.svelte";
  import Sheet from "./Sheet.svelte";

  let { app, wide }: { app: MobileController; wide: boolean } = $props();

  // Opening the sheet is the person asking: the Mac is read now, not before.
  onMount(() => {
    if (app.mac.status === "idle") void app.loadMacSession();
  });
</script>

<Sheet title={copy.onYourMac} {wide} onclose={() => app.close()}>
  <MacSession {app} />
</Sheet>
