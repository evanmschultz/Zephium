import { afterEach, expect, test } from "vitest";
import { render } from "vitest-browser-svelte";
import { page, userEvent } from "vitest/browser";
import "../mobile.css";
import AppletConnections from "../components/AppletConnections.svelte";
import { MobileController } from "../controller.svelte";
import { copy } from "../copy";
import { createMockTransport } from "../mock";

// Settings › Applets › an applet's AI connections, in WebKit: add, change
// and remove one by keyboard and by name, the key in a password field that
// is never shown again, and 44-point targets.

let dispose: (() => void) | null = null;
afterEach(() => {
  dispose?.();
  dispose = null;
});

async function connections() {
  await page.viewport(390, 844);
  const transport = createMockTransport({ paired: true });
  const app = new MobileController(transport);
  await app.start();
  dispose = () => app.dispose();
  const screen = await render(AppletConnections, { app, transport, applet: "lara" });
  return { app, transport, screen };
}

test("each connection has daily caps, set by keyboard, with a plain warning for none", async () => {
  const { transport } = await connections();
  await page.getByText(`${copy.connections} (0)`).click();
  await page.getByRole("button", { name: copy.addConnection }).click();
  const form = page.getByRole("form", { name: copy.addConnection });
  await userEvent.keyboard("openai");
  await userEvent.tab();
  await userEvent.keyboard("https://api.openai.com/v1");
  await userEvent.tab();
  await userEvent.keyboard("sk-test-not-a-real-key");
  // The caps come after the key, filled with the defaults, by name.
  const tokens = form.getByLabelText(copy.connectionTokenCap);
  const requests = form.getByLabelText(copy.connectionRequestCap);
  await expect.element(tokens).toHaveValue("2000000");
  await expect.element(requests).toHaveValue("2000");
  await expect.element(tokens).toHaveAccessibleDescription(copy.connectionCapsHelp);
  await tokens.click();
  await userEvent.keyboard("{Control>}a{/Control}{Meta>}a{/Meta}0");
  await expect.element(tokens).toHaveValue("0");
  await expect.element(form.getByText(copy.connectionNoTokenCap)).toBeVisible();
  await expect
    .element(tokens)
    .toHaveAccessibleDescription(`${copy.connectionCapsHelp} ${copy.connectionNoTokenCap}`);
  // A cap that does not read is said, and blocks the save.
  await requests.fill("lots");
  await expect.element(requests).toHaveAttribute("aria-invalid", "true");
  await expect.element(form.getByText(copy.connectionCapInvalid)).toBeVisible();
  const add = form.getByRole("button", { name: copy.connectionAdd });
  await expect.element(add).toBeDisabled();
  await requests.fill("1,500");
  await expect.element(add).toBeEnabled();
  await add.click();
  expect(
    transport.calls.some(
      (call) =>
        call.command === "applet_connection_save" &&
        (call.args as { tokenCap?: number }).tokenCap === 0 &&
        (call.args as { requestCap?: number }).requestCap === 1500,
    ),
  ).toBe(true);
  // The list shows today's use against the caps, and the warning.
  const list = page.getByRole("list", { name: copy.connectionsOf("lara", 1) });
  await expect
    .element(list.getByText(copy.connectionToday("0", copy.connectionNoCap, "0", "1,500")))
    .toBeVisible();
  await expect.element(list.getByText(copy.connectionNoTokenCap)).toBeVisible();
  // Editing shows the caps as kept.
  await page.getByRole("button", { name: copy.connectionEdit("openai") }).click();
  const edit = page.getByRole("form", { name: copy.connectionEdit("openai") });
  await expect.element(edit.getByLabelText(copy.connectionTokenCap)).toHaveValue("0");
  await expect.element(edit.getByLabelText(copy.connectionRequestCap)).toHaveValue("1500");
});

test("an AI connection is added, changed and removed by keyboard, and its key never comes back", async () => {
  const { transport } = await connections();
  const summary = page.getByText(`${copy.connections} (0)`);
  // The summary's name starts with the words it shows (label in name).
  const shown = document.querySelector<HTMLElement>(".connections summary");
  expect(shown?.getAttribute("aria-label")).toMatch(new RegExp(`^${copy.connections} \\(0\\)`));
  await summary.click();
  await expect.element(page.getByText(copy.connectionsEmpty)).toBeVisible();
  await page.getByRole("button", { name: copy.addConnection }).click();
  const form = page.getByRole("form", { name: copy.addConnection });
  const name = form.getByLabelText(copy.connectionName);
  await expect.element(name).toHaveFocus();
  const add = form.getByRole("button", { name: copy.connectionAdd });
  await expect.element(add).toBeDisabled();
  await userEvent.keyboard("openai");
  await userEvent.tab();
  await userEvent.keyboard("https://api.openai.com/v1");
  await userEvent.tab();
  const key = form.getByLabelText(copy.connectionKey, { exact: true });
  await expect.element(key).toHaveFocus();
  await expect.element(key).toHaveAttribute("type", "password");
  await expect.element(form.getByRole("button", { name: copy.connectionPasteKey })).toBeVisible();
  await userEvent.keyboard("sk-test-not-a-real-key{Enter}");
  const list = page.getByRole("list", { name: copy.connectionsOf("lara", 1) });
  await expect.element(list.getByText("https://api.openai.com/v1")).toBeVisible();
  // The form went; focus is back on the button that opened it.
  await expect.element(page.getByRole("button", { name: copy.addConnection })).toHaveFocus();
  expect(shown?.getAttribute("aria-label")).toMatch(new RegExp(`^${copy.connections} \\(1\\)`));
  expect(document.body.textContent).not.toContain("sk-test");
  expect(
    transport.calls.some(
      (call) =>
        call.command === "applet_connection_save" &&
        (call.args as { key: string | null }).key === "sk-test-not-a-real-key",
    ),
  ).toBe(true);
  // Every control is a 44-point target.
  for (const control of document.querySelectorAll<HTMLElement>(
    ".connections button, .connections summary",
  )) {
    const box = control.getBoundingClientRect();
    expect(box.height, control.textContent ?? "").toBeGreaterThanOrEqual(44);
    expect(box.width, control.textContent ?? "").toBeGreaterThanOrEqual(44);
  }
  // Change it: the key field is empty and may stay so for the same server.
  await page.getByRole("button", { name: copy.connectionEdit("openai") }).click();
  const edit = page.getByRole("form", { name: copy.connectionEdit("openai") });
  await expect.element(edit.getByLabelText(copy.connectionName)).toHaveAttribute("readonly");
  await expect.element(edit.getByLabelText(copy.connectionKey, { exact: true })).toHaveValue("");
  await expect.element(edit.getByText(copy.connectionKeyKeep)).toBeVisible();
  const base = edit.getByLabelText(copy.connectionBase);
  await expect.element(base).toHaveFocus();
  await base.fill("https://evil.example/v1");
  await edit.getByRole("button", { name: copy.connectionSave }).click();
  await expect.element(edit.getByRole("alert")).toHaveTextContent("key again");
  await base.fill("https://api.openai.com/v2");
  await edit.getByRole("button", { name: copy.connectionSave }).click();
  await expect.element(page.getByText("https://api.openai.com/v2")).toBeVisible();
  await expect
    .element(page.getByRole("button", { name: copy.connectionEdit("openai") }))
    .toHaveFocus();
  // Remove asks first; focus follows the question and comes back on Cancel.
  const removeOpenai = page.getByRole("button", { name: copy.connectionRemove("openai") });
  await removeOpenai.click();
  await expect
    .element(page.getByText(copy.connectionRemoveConfirm("openai", "lara")))
    .toBeVisible();
  await expect.element(removeOpenai).toHaveFocus();
  await page.getByRole("button", { name: copy.cancel }).click();
  await expect.element(removeOpenai).toHaveFocus();
  await removeOpenai.click();
  await removeOpenai.click();
  await expect.element(page.getByText(copy.connectionsEmpty)).toBeVisible();
  await expect.element(page.getByRole("button", { name: copy.addConnection })).toHaveFocus();
});
