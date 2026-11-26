import { describe, expect, it } from "vitest";
import { distanceKm, pickRegion, priceView, trust, verdict, type OutlookIndexEntry, type Track } from "./outlook";

const idx: OutlookIndexEntry[] = [
  { id: "baragan", name: "Baragan", lat: 44.5, lon: 27.5, crops: ["maize"] },
  { id: "iowa", name: "Story", lat: 42.03, lon: -93.62, crops: ["maize"] },
];

describe("pickRegion", () => {
  it("prefers the farm's own region", () => {
    expect(pickRegion(idx, { id: "iowa", lat: 0, lon: 0 })).toMatchObject({ own: true, km: 0 });
  });
  it("falls back to the nearest region within range", () => {
    const r = pickRegion(idx, { id: "live-1", lat: 44.8, lon: 27.2 });
    expect(r?.entry.id).toBe("baragan");
    expect(r?.own).toBe(false);
    expect(r!.km).toBeGreaterThan(30);
    expect(r!.km).toBeLessThan(50);
  });
  it("gives up when every region is too far", () => {
    expect(pickRegion(idx, { id: "x", lat: 10, lon: 10 })).toBeNull();
  });
});

describe("distanceKm", () => {
  it("is about 111 km per degree of latitude", () => {
    expect(distanceKm({ lat: 44, lon: 26 }, { lat: 45, lon: 26 })).toBeCloseTo(111.2, 0);
  });
});

describe("verdict", () => {
  it("reads +-7 % around normal as a normal year", () => {
    expect(verdict({ point: 5.2, normal: 5 }).v).toBe("normal");
    expect(verdict({ point: 5.5, normal: 5 }).v).toBe("above");
    expect(verdict({ point: 4.0, normal: 5 })).toEqual({ v: "below", diff: expect.closeTo(-0.2, 6) });
  });
});

describe("trust", () => {
  const t = (n: number, inBand: number, miss: number, trendMiss: number): Track => ({ n, inBand, meanMissPct: miss, trendMissPct: trendMiss, years: [] });
  it("is good only when the band holds and the estimate beats a normal-year guess", () => {
    expect(trust(t(20, 16, 20, 30))).toBe("good");
    expect(trust(t(20, 16, 29, 30))).toBe("fair");
  });
  it("is weak with a short record or a leaky band", () => {
    expect(trust(t(5, 5, 1, 30))).toBe("weak");
    expect(trust(t(20, 10, 10, 30))).toBe("weak");
    expect(trust(null)).toBe("weak");
  });
});

describe("priceView", () => {
  const p = { priceMean: 200, vol: 0.17, reversion: 0.19 };
  it("centres on the ten-year mean when the market is there", () => {
    const v = priceView({ ...p, lastDev: 0, lastYear: 2025 }, 2026);
    expect(v.mid).toBeCloseTo(200, 6);
    expect(v.lo).toBeLessThan(200);
    expect(v.hi).toBeGreaterThan(200);
  });
  it("starts from today's market and forgets it with distance", () => {
    const high = priceView({ ...p, lastDev: 0.3, lastYear: 2025 }, 2026);
    const later = priceView({ ...p, lastDev: 0.3, lastYear: 2025 }, 2040);
    expect(high.mid).toBeGreaterThan(240);
    expect(later.mid).toBeLessThan(high.mid);
    expect(later.mid).toBeGreaterThan(200);
    expect(high.now).toBeCloseTo(Math.exp(0.3) - 1, 6);
  });
  it("uses the farm's own price level when given", () => {
    expect(priceView({ ...p, lastDev: 0, lastYear: 2025 }, 2026, 180).mid).toBeCloseTo(180, 6);
  });
});
