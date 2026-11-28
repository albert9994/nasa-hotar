import { describe, expect, it } from "vitest";
import { applyUsualYields, countyNormal, levelFactor, observedFromOutlook, recentWindow, varianceFactor } from "./calibrate";
import type { FarmPack } from "@/lib/engine/types";
import type { RegionOutlook } from "./outlook";

const region: RegionOutlook = {
  region: "r", name: "R", lat: 0, lon: 0,
  crops: {
    maize: { lastOfficialYear: 2025, history: [{ year: 2024, yield: 5, normal: 6 }, { year: 2025, yield: 7, normal: 6.1 }], season: null, next: null },
    wheat: { lastOfficialYear: 2023, history: [{ year: 2023, yield: 4, normal: 4.2 }], season: null, next: null },
  },
};

describe("calibration", () => {
  it("mirrors level_factors: shrunk log-ratio over the window, null under 8 years", () => {
    const pairs = Array.from({ length: 10 }, (_, i) => [2016 + i, 6, 4] as [number, number, number]);
    const f = levelFactor(pairs, 2016, 2025)!;
    expect(f).toBeCloseTo(Math.exp(Math.log(1.5) * (10 / 15)), 3);
    expect(levelFactor(pairs.slice(0, 7), 2016, 2025)).toBeNull();
    expect(levelFactor(pairs.map(([y]) => [y, 20, 1] as [number, number, number]), 2016, 2025)).toBe(2);
  });
  it("mirrors variance_factors", () => {
    expect(varianceFactor({ n: 12, r: 0.5, rmse: 1, bias: 0, calib: 1, pairs: [], rDetrended: 0.4, cvObs: 0.1, cvSim: 0.2 })).toBeCloseTo(0.7);
    expect(varianceFactor({ n: 9, r: 0.5, rmse: 1, bias: 0, calib: 1, pairs: [], rDetrended: 0.4, cvObs: 0.1, cvSim: 0.2 })).toBeNull();
  });
  it("reads observed yields, county normals and the recent window from an outlook", () => {
    expect(observedFromOutlook(region).crops.maize.years).toEqual({ "2024": 5, "2025": 7 });
    expect(countyNormal(region)).toEqual({ maize: 6.1, wheat: 4.2 });
    expect(recentWindow(region)).toEqual({ from: 2016, to: 2025 });
  });
  it("scales calibration by the farmer's usual yield", () => {
    const pack = { meta: { id: "x", name: "x", lat: 0, lon: 0, rotation: [], calib: { maize: 1.5 } }, weather: {} } as unknown as FarmPack;
    expect(applyUsualYields(pack, { maize: 1.2, wheat: 0.8 }).meta.calib).toEqual({ maize: 1.8, wheat: 0.8 });
    expect(applyUsualYields(pack, undefined)).toBe(pack);
  });
});
