import { describe, expect, it } from "vitest";
import { fitLine } from "./fitline";

describe("fitLine", () => {
  it("leaves a line that fits as it is", () => {
    expect(fitLine(14.4, 16)).toEqual({ squeeze: 1, cut: false });
  });

  // STOP on a Mac without Iosevka: 17.236 wide in a box of 16.
  it("squeezes a line that is a fraction too wide", () => {
    const { squeeze, cut } = fitLine(17.236, 16);
    expect(squeeze).toBeCloseTo(0.9283, 4);
    expect(cut).toBe(false);
  });

  it("takes an exact fit for one, whatever the arithmetic left over", () => {
    expect(fitLine(18.0000019, 18)).toEqual({ squeeze: 1, cut: false });
  });

  it("cuts only what would be squashed past reading", () => {
    expect(fitLine(100, 60)).toEqual({ squeeze: 0.6, cut: false });
    expect(fitLine(101, 60)).toEqual({ squeeze: 1, cut: true });
  });
});
