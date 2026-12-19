import { describe, expect, it } from "vitest";
import { copy } from "../copy";
import { createMockTransport } from "../mock";
import {
  appletNameOf,
  capReached,
  formatCount,
  isAppletLink,
  isAppletUrl,
  isConnectionBase,
  isConnectionName,
  MAX_REQUEST_CAP,
  MAX_TOKEN_CAP,
  parseCap,
  unsent,
} from "../model/applets";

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

  it("tells an applet's tab by its address, as native does", () => {
    const cases: Array<[string, string | null]> = [
      ["applet://lara/", "lara"],
      ["applet://lara", "lara"],
      ["applet://lara/notes?id=1#top", "lara"],
      ["APPLET://lara/", "lara"],
      ["applet://notes-2/", "notes-2"],
      ["applet://Lara/", null],
      ["applet://2lara/", null],
      ["applet://lara.evil/", null],
      [`applet://${"a".repeat(33)}/`, null],
      ["https://lara/", null],
      ["about:blank", null],
      ["", null],
    ];
    for (const [url, name] of cases) {
      expect(appletNameOf(url), url).toBe(name);
      expect(isAppletUrl(url), url).toBe(name !== null);
    }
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

  it("tells a connection name and address by their shape", () => {
    for (const [text, want] of [
      ["openai", true],
      ["local-llm2", true],
      ["OpenAI", false],
      ["2fast", false],
      ["a b", false],
      ["", false],
      ["a".repeat(33), false],
    ] as Array<[string, boolean]>)
      expect(isConnectionName(text), text).toBe(want);
    for (const [text, want] of [
      ["https://api.openai.com/v1", true],
      [" https://openrouter.ai/api/v1/ ", true],
      ["https://llm.example.com:8443", true],
      ["http://api.openai.com/v1", false],
      ["https://1.2.3.4/v1", false],
      ["https://[::1]/v1", false],
      ["https://user:pw@api.openai.com", false],
      ["https://api.openai.com/v1?x=1", false],
      ["https://api.openai.com/v1#x", false],
      ["https://api.openai.com/v1/../x", false],
      ["https://api.openai.com/v1//x", false],
      ["https://api.openai.com/v%31", false],
      ["api.openai.com", false],
      ["", false],
    ] as Array<[string, boolean]>)
      expect(isConnectionBase(text), text).toBe(want);
  });

  it("the preview keeps connections per applet and never hands back a key", async () => {
    const transport = createMockTransport({ paired: true });
    const save = (args: { name: string; base: string; key: string | null }) =>
      transport.invoke("applet_connection_save", { applet: "lara", ...args });
    expect(await transport.invoke("applet_connections_list", { name: "lara" })).toEqual([]);
    await expect(
      save({ name: "openai", base: "https://api.openai.com/v1", key: null }),
    ).rejects.toThrow("needs its key");
    const added = await save({
      name: "openai",
      base: "https://api.openai.com/v1/",
      key: "sk-test-not-a-real-key",
    });
    expect(added).toEqual([
      expect.objectContaining({
        name: "openai",
        base: "https://api.openai.com/v1",
        tokenCap: 2_000_000,
        requestCap: 2_000,
      }),
    ]);
    expect(JSON.stringify(added)).not.toContain("sk-test");
    // Same server, no key: kept. Another server: the key again.
    await save({ name: "openai", base: "https://api.openai.com/v2", key: null });
    await expect(
      save({ name: "openai", base: "https://evil.example/v1", key: null }),
    ).rejects.toThrow("key again");
    expect(
      await transport.invoke("applet_connection_remove", { applet: "lara", name: "openai" }),
    ).toEqual([]);
    await save({ name: "openai", base: "https://api.openai.com/v1", key: "sk-test-x" });
    await transport.invoke("applet_remove", { name: "lara" });
    expect(await transport.invoke("applet_connections_list", { name: "lara" })).toEqual([]);
  });

  it("reads a daily cap as a whole number, 0 for none", () => {
    const cases: Array<[string, number, number | null]> = [
      ["2000000", MAX_TOKEN_CAP, 2_000_000],
      [" 2,000,000 ", MAX_TOKEN_CAP, 2_000_000],
      ["2 000_000", MAX_TOKEN_CAP, 2_000_000],
      ["0", MAX_TOKEN_CAP, 0],
      ["", MAX_TOKEN_CAP, null],
      ["-1", MAX_TOKEN_CAP, null],
      ["1.5", MAX_TOKEN_CAP, null],
      ["1e6", MAX_TOKEN_CAP, null],
      ["lots", MAX_TOKEN_CAP, null],
      [String(MAX_REQUEST_CAP), MAX_REQUEST_CAP, MAX_REQUEST_CAP],
      [String(MAX_REQUEST_CAP + 1), MAX_REQUEST_CAP, null],
      ["99999999999999", MAX_TOKEN_CAP, null],
    ];
    for (const [text, max, want] of cases) expect(parseCap(text, max), text).toBe(want);
    expect(formatCount(2_000_000)).toBe("2,000,000");
  });

  it("tells when a daily cap is reached, and 0 is never reached", () => {
    const usage = { tokensToday: 10, requestsToday: 2, tokenCap: 10, requestCap: 5, resetsAt: 0 };
    expect(capReached(usage)).toBe(true);
    expect(capReached({ ...usage, tokenCap: 11 })).toBe(false);
    expect(capReached({ ...usage, tokenCap: 0, requestCap: 2 })).toBe(true);
    expect(capReached({ ...usage, tokenCap: 0, requestCap: 0 })).toBe(false);
  });

  it("the preview keeps each connection's caps and shows today's use", async () => {
    const transport = createMockTransport({ paired: true });
    const base = { applet: "lara", base: "https://api.openai.com/v1" };
    await transport.invoke("applet_connection_save", {
      ...base,
      name: "openai",
      key: "sk-test-x",
      tokenCap: 0,
    });
    let [shown] = await transport.invoke("applet_connections_list", { name: "lara" });
    expect(shown).toMatchObject({ tokenCap: 0, requestCap: 2_000 });
    expect(shown?.usage).toMatchObject({ tokensToday: 0, requestsToday: 0, tokenCap: 0 });
    expect(shown?.usage?.resetsAt).toBeGreaterThan(Date.now());
    // Left out, a cap stays as it was.
    await transport.invoke("applet_connection_save", { ...base, name: "openai", key: null });
    [shown] = await transport.invoke("applet_connections_list", { name: "lara" });
    expect(shown).toMatchObject({ tokenCap: 0, requestCap: 2_000 });
    await expect(
      transport.invoke("applet_connection_save", {
        ...base,
        name: "openai",
        key: null,
        requestCap: MAX_REQUEST_CAP + 1,
      }),
    ).rejects.toThrow("request cap");
  });

  it("the preview adds, syncs, opens and removes an applet", async () => {
    const transport = createMockTransport();
    expect(await transport.invoke("applets_list", {})).toEqual([]);
    await transport.invoke("applet_pair", { link: LINK });
    const [added] = await transport.invoke("applets_list", {});
    expect(added?.name).toBe("lara");
    const synced = await transport.invoke("applet_sync_now", { name: "lara" });
    expect(synced.pendingEntries).toBe(0);
    const opened = await transport.invoke("applet_open", { name: "lara" });
    expect(transport.snapshot().tabs.at(-1)?.url).toBe("applet://lara/");
    // Its one tab, reused.
    const count = transport.snapshot().tabs.length;
    expect(await transport.invoke("applet_open", { name: "lara" })).toBe(opened);
    expect(transport.snapshot().tabs).toHaveLength(count);
    await expect(transport.invoke("applet_open", { name: "other" })).rejects.toThrow();
    await transport.invoke("applet_remove", { name: "lara" });
    expect(await transport.invoke("applets_list", {})).toEqual([]);
  });
});
