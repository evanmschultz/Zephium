import "./mobile.css";
import { mount } from "svelte";
import { MobileController } from "./controller.svelte";
import type { Transport } from "./ipc";
import MobileApp from "./MobileApp.svelte";

/**
 * Starts the mobile chrome on its transport. The mobile app runs on iOS
 * only, so nothing here reads the desktop's platform flags: an iPad's
 * WebView reports itself as a Mac.
 */
export function boot(target: HTMLElement, transport: Transport): void {
  const root = document.documentElement;
  root.dataset.platform = "ios";
  // Dynamic Type: WebKit sizes its system body face by the text size chosen
  // in iOS Settings, and every rem in the chrome follows the root's size.
  if (CSS.supports("font", "-apple-system-body")) root.style.font = "-apple-system-body";
  // The chrome is controls, not a document: a long press selects nothing
  // but what a person typed.
  document.addEventListener("selectstart", (event) => {
    const node = event.target instanceof Node ? event.target : null;
    const element = node instanceof Element ? node : (node?.parentElement ?? null);
    if (!element?.closest("input, textarea")) event.preventDefault();
  });
  const light = window.matchMedia("(prefers-color-scheme: light)");
  const theme = () => (root.dataset.theme = light.matches ? "light" : "dark");
  theme();
  light.addEventListener("change", theme);
  const app = new MobileController(transport);
  mount(MobileApp, { target, props: { app, transport } });
  void app.start();
}
