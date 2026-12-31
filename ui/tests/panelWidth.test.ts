import { describe, expect, it } from "vitest";
import {
  clampPanelWidth,
  PANEL_DEFAULT_WIDTH,
  PANEL_MAX_WIDTH,
  PANEL_MIN_WIDTH,
} from "../src/components/panelWidth";

describe("clampPanelWidth", () => {
  it("has the spec limits", () => {
    expect([PANEL_MIN_WIDTH, PANEL_DEFAULT_WIDTH, PANEL_MAX_WIDTH]).toEqual([360, 360, 720]);
  });

  it("clamps below 360 to 360", () => {
    expect(clampPanelWidth(0)).toBe(360);
    expect(clampPanelWidth(359)).toBe(360);
  });

  it("clamps above 720 to 720", () => {
    expect(clampPanelWidth(721)).toBe(720);
    expect(clampPanelWidth(5000)).toBe(720);
  });

  it("keeps widths inside the range", () => {
    expect(clampPanelWidth(360)).toBe(360);
    expect(clampPanelWidth(512)).toBe(512);
    expect(clampPanelWidth(720)).toBe(720);
  });

  it("falls back to the default for values that are not numbers", () => {
    expect(clampPanelWidth(Number.NaN)).toBe(360);
  });
});
