<script lang="ts">
  // Light margin a scanner needs around the code, in modules.
  const QUIET = 4;
  let { size, path, label }: { size: number; path: string; label: string } = $props();
  const side = $derived(size + QUIET * 2);
</script>

<!-- Dark on white in every theme: cameras read a code by its contrast. -->
<svg
  class="qr"
  role="img"
  aria-label={label}
  viewBox="0 0 {side} {side}"
  shape-rendering="crispEdges"
>
  <rect width={side} height={side} fill="#fff" />
  <path d={path} transform="translate({QUIET} {QUIET})" fill="#000" />
</svg>

<style>
  .qr {
    display: block;
    inline-size: 232px;
    block-size: 232px;
    border-radius: var(--radius-control);
    forced-color-adjust: none;
  }
</style>
