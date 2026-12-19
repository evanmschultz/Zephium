import { describe, expect, it } from "vitest";
import type { AppletSummary } from "$shared/ipc/bindings";
import { isAppletLink, isConnectionBase, isConnectionName, syncLine, unsent } from "../lib/applets";

const applet = (overrides: Partial<AppletSummary> = {}): AppletSummary => ({
  name: "lara",
  server: "lara.tail.ts.net",
  last_sync_at: null,
  last_error: null,
  pending_entries: 0,
  pending_blobs: 0,
  syncing: false,
  ready: true,
  ...overrides,
});

describe("applet links", () => {
  it("takes only a whole pairing link", () => {
    const link =
      "zephium-applet://pair?v=1&name=lara&base=https%3A%2F%2Flara.tail.ts.net&secret=abc";
    expect(isAppletLink(link)).toBe(true);
    expect(isAppletLink(`  ${link}  `)).toBe(true);
    expect(isAppletLink("zephium-applet://pair?v=1&name=lara&base=x")).toBe(false);
    expect(isAppletLink("zephium-sync://pair?name=lara&base=x&secret=y")).toBe(false);
    expect(isAppletLink(`${link}&pad=${"a".repeat(2048)}`)).toBe(false);
    expect(isAppletLink("")).toBe(false);
  });
});

describe("connections", () => {
  it("names a connection as native does", () => {
    for (const good of ["openai", "a", "my-model-2", "a".repeat(32)]) {
      expect(isConnectionName(good), good).toBe(true);
    }
    for (const bad of ["", "OpenAI", "1x", "-x", "a b", "a".repeat(33)]) {
      expect(isConnectionName(bad), bad).toBe(false);
    }
  });

  it("takes only a plain https address on a domain name", () => {
    for (const good of [
      "https://api.openai.com/v1",
      "https://openrouter.ai/api/v1",
      "https://x.dev",
    ]) {
      expect(isConnectionBase(good), good).toBe(true);
    }
    for (const bad of [
      "http://api.openai.com/v1",
      "https://127.0.0.1/v1",
      "https://[::1]/v1",
      "https://user:pw@api.openai.com",
      "https://api.openai.com/v1?x=1",
      "https://api.openai.com/v1#x",
      "https://api.openai.com/../v1",
      "https://api.openai.com//v1",
      "https://api.openai.com/v%31",
      "",
      `https://${"a".repeat(512)}.com`,
    ]) {
      expect(isConnectionBase(bad), bad).toBe(false);
    }
  });
});

describe("sync line", () => {
  const now = Date.UTC(2026, 11, 18, 12);
  it("says how the sync stands, the newest state first", () => {
    expect(syncLine(applet({ syncing: true, last_error: "x" }), now)).toBe("Syncing…");
    expect(syncLine(applet({ last_error: "the server is off" }), now)).toBe("The server is off");
    expect(syncLine(applet({ last_sync_at: now - 5 * 60_000 }), now)).toBe("Last synced 5 min ago");
    expect(syncLine(applet(), now)).toBe("Not synced yet");
  });

  it("counts notes and files not yet on the server", () => {
    expect(unsent(applet({ pending_entries: 2, pending_blobs: 1 }))).toBe(3);
  });
});
