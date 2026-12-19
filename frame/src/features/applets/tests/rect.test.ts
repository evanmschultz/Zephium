import { describe, expect, test } from "vitest";
import { wholeRect } from "../lib/rect";

describe("wholeRect", () => {
  test.each([
    ["under the band", 44, 1200, 800, { x: 0, y: 44, width: 1200, height: 756 }],
    [
      "a fractional band rounds up, never under it",
      43.2,
      1200,
      800,
      { x: 0, y: 44, width: 1200, height: 756 },
    ],
    ["no band yet", 0, 1200, 800, { x: 0, y: 0, width: 1200, height: 800 }],
    [
      "a band that is not a number counts as none",
      Number.NaN,
      1200,
      800,
      { x: 0, y: 0, width: 1200, height: 800 },
    ],
    ["a negative band counts as none", -5, 1200, 800, { x: 0, y: 0, width: 1200, height: 800 }],
  ])("%s", (_what, band, width, height, want) => {
    expect(wholeRect(band, width, height)).toEqual(want);
  });

  test.each([
    ["no room under the band", 44, 1200, 44],
    ["no width", 44, 0, 800],
    ["a window that is not a number", 44, Number.NaN, 800],
    ["an endless window", 44, 1200, Number.POSITIVE_INFINITY],
  ])("%s: nothing to show in", (_what, band, width, height) => {
    expect(wholeRect(band, width, height)).toBeNull();
  });
});
