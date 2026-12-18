import { describe, expect, it } from "vitest";
import { copy } from "../copy";
import { createMockTransport } from "../mock";
import { isAppletLink, unsent } from "../model/applets";

const LINK =
  "zephium-applet://pair?v=1&name=lara&base=https%3A%2F%2Fmac.tail1.ts.net&device=AAECAwQFBgcICQoLDA0ODw&secret=AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

describe("applets", () => {
  it("tells an applet pairing link by its shape", () => {
    const cases: Array<[string, boolean]> = [
      [LINK, true],
      [`  ${LINK}  `, true],
      [LINK.replace("zephium-applet", "ZEPHIUM-APPLET"), true],
      ["zephium-sync://pair?v=1&mac=m&secret=s&host=h", false],
      [LINK.replace(/&secret=[^&]+/, ""), false],
      [LINK.replace("name=lara&", ""), false],
      ["https://example.com/", false],
      [LINK + "x".repeat(2048), false],
    ];
    for (const [text, want] of cases) expect(isAppletLink(text), text.slice(0, 60)).toBe(want);
  });

  it("counts what is on this device only", () => {
    const applet = {
      name: "lara",
      server: "mac.tail1.ts.net",
      pendingEntries: 3,
      pendingBlobs: 2,
      syncing: false,
      ready: true,
    };
    expect(unsent(applet)).toBe(5);
  });

  it("warns that removing deletes the values kept only on this device", () => {
    // Local values (kv) never sync, so even with nothing unsent they go.
    for (const unsent of [0, 1, 4]) {
      const text = copy.appletRemoveConfirm("lara", unsent);
      expect(text).toContain("kept only on this device");
      expect(text).not.toContain("keeps none");
    }
  });

  it("the preview adds, syncs, opens and removes an applet", async () => {
    const transport = createMockTransport();
    expect(await transport.invoke("applets_list", {})).toEqual([]);
    await transport.invoke("applet_pair", { link: LINK });
    const [added] = await transport.invoke("applets_list", {});
    expect(added?.name).toBe("lara");
    const synced = await transport.invoke("applet_sync_now", { name: "lara" });
    expect(synced.pendingEntries).toBe(0);
    await transport.invoke("applet_open", { name: "lara" });
    expect(transport.snapshot().tabs.at(-1)?.url).toBe("applet://lara/");
    await transport.invoke("applet_remove", { name: "lara" });
    expect(await transport.invoke("applets_list", {})).toEqual([]);
  });
});
