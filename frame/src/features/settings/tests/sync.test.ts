import { expect, test } from "vitest";
import { ago, countdown, nameProblem } from "../lib/sync";

test("a device name is refused when empty, too long, a control character or taken", () => {
  const taken = ["iPhone", " Work iPad "];
  const cases: [string, string | null][] = [
    ["iPad", null],
    ["  iPad  ", null],
    ["", "Use 1 to 64 characters."],
    ["   ", "Use 1 to 64 characters."],
    ["x".repeat(65), "Use 1 to 64 characters."],
    ["é".repeat(64), null],
    ["a\tb", "Use 1 to 64 characters."],
    [`a${String.fromCodePoint(0x85)}b`, "Use 1 to 64 characters."],
    ["IPHONE", "A linked device already has this name."],
    ["work ipad", "A linked device already has this name."],
  ];
  for (const [name, expected] of cases) expect(nameProblem(name, taken), name).toBe(expected);
});

test("the countdown reads as minutes and seconds and stops at zero", () => {
  expect(countdown(600)).toBe("10:00");
  expect(countdown(599.2)).toBe("10:00");
  expect(countdown(61)).toBe("1:01");
  expect(countdown(9)).toBe("0:09");
  expect(countdown(-4)).toBe("0:00");
});

test("last synced reads as short words", () => {
  const now = 1_000_000;
  expect(ago(now - 5, now)).toBe("just now");
  expect(ago(now + 30, now)).toBe("just now");
  expect(ago(now - 300, now)).toBe("5 min ago");
  expect(ago(now - 7200, now)).toBe("2 h ago");
  expect(ago(now - 86_400, now)).toBe("yesterday");
  expect(ago(now - 3 * 86_400, now)).toBe("3 days ago");
});
