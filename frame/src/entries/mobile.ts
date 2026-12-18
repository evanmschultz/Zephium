import { boot } from "$app/mobile/boot";
import { tauriTransport } from "$app/mobile/ipc";

// The iOS app's chrome. Outside the app (vite --mode mock, or the dev server
// in a plain browser) it runs on an in-memory stand-in for native; both
// conditions are build-time constants, so a production build has no mock.
const target = document.getElementById("root");
if (!(target instanceof HTMLElement)) throw new Error("trusted UI root is unavailable");
if (
  import.meta.env.MODE === "mock" ||
  (import.meta.env.DEV && !("__TAURI_INTERNALS__" in window))
) {
  void import("$app/mobile/mock").then(({ previewTransport }) => boot(target, previewTransport()));
} else {
  boot(target, tauriTransport());
}
