import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";
import tailwindcss from "@tailwindcss/vite";
import { alias } from "./aliases.ts";

/**
 * The iOS app's chrome, built on its own into dist-mobile, which the
 * zephium-mobile crate embeds. `--mode mock` builds the browser preview on
 * an in-memory stand-in for native; every other build refuses it.
 */
export default defineConfig(({ mode }) => ({
  appType: "mpa",
  resolve: { alias },
  plugins: [svelte(), tailwindcss(), mobileBoundaries(mode === "mock")],
  clearScreen: false,
  optimizeDeps: { entries: ["mobile.html", "src/app/mobile/**/*.{ts,svelte}", "!src/**/tests/**"] },
  server: { port: 1421, strictPort: true },
  preview: { port: 1421, strictPort: true },
  build: {
    outDir: "dist-mobile",
    emptyOutDir: true,
    target: ["es2022", "safari17"],
    // Bundled assets have no network latency; native module imports
    // schedule their own dependencies.
    modulePreload: false,
    rolldownOptions: {
      input: { mobile: fileURLToPath(new URL("./mobile.html", import.meta.url)) },
    },
  },
}));

/**
 * What the shipped mobile chrome may never contain: the preview's mock, test
 * code, and the desktop's command bindings or platform flags, whose
 * commands do not exist in the mobile app.
 */
function mobileBoundaries(preview: boolean): Plugin {
  return {
    name: "zephium-mobile-boundaries",
    apply: "build",
    generateBundle(_options, bundle) {
      for (const item of Object.values(bundle)) {
        if (item.type !== "chunk") continue;
        for (const id of Object.keys(item.modules)) {
          if (
            /\/src\/shared\/ipc\/|\/src\/shared\/platform\.ts$/u.test(id) ||
            /\/src\/(?:shared\/testing|.*\/tests)\//u.test(id) ||
            /\.test\.[jt]s$/u.test(id)
          )
            this.error(`Desktop or test module in the mobile chrome: ${id}`);
          if (!preview && /\/src\/app\/mobile\/mock\.ts$/u.test(id))
            this.error(`The preview's mock is in a production build: ${id}`);
        }
      }
    },
  };
}
