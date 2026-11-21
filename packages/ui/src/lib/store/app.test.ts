import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mockEngine } from "@/lib/engine/mock";
import { setEngine } from "@/lib/engine";
import type { Engine, FarmPack } from "@/lib/engine/types";
import { useApp } from "./app";

const pack = (id: string): FarmPack => ({ meta: { id, name: id, lat: 0, lon: 0, rotation: ["maize", "soybean"] }, weather: {} }) as unknown as FarmPack;
const tick = (ms = 120) => new Promise((r) => setTimeout(r, ms));

/** A fake engine that counts live handles. */
function fake(over: Partial<Engine> = {}) {
  const live = new Set<string>();
  let n = 0;
  const e = {
    ...mockEngine,
    kind: "wasm",
    prepareFarm: vi.fn(async () => { const h = String(++n); live.add(h); return h; }),
    releaseFarm: vi.fn(async (h: string) => { live.delete(h); }),
    simulateRotation: vi.fn(async () => ({ years: [2000], farmNet: [1], meanNet: 1, minNet: 1, worstYear: 2000, pFail: 0, fails: 0, yieldByCrop: {}, soilScore: 1, socChangePct: 0, erosion: 0, waterUse: 0, traced: null })),
    adaptationMargin: vi.fn(async () => ({ already: false, basePFail: 0, dT: 1, dTcapped: false, dP: 0, dPcapped: false })),
    optimize: vi.fn(async () => []),
    pickThree: vi.fn(async () => []),
    ...over,
  } as unknown as Engine;
  return { e, live };
}

beforeEach(() => { useApp.setState({ handle: null, pack: null, computing: false, computeError: null, error: null, base: null, margin: null, picks: [] }); });
afterEach(() => { setEngine(mockEngine); });

describe("app store lifecycle", () => {
  it("switching farm 50 times keeps exactly one live handle", async () => {
    const { e, live } = fake();
    setEngine(e);
    for (let i = 0; i < 50; i++) await useApp.getState().usePack(pack(`f${i}`));
    await tick();
    expect(live.size).toBe(1);
    expect(live.has(useApp.getState().handle!)).toBe(true);
    expect(e.releaseFarm).toHaveBeenCalledTimes(49);
  });

  it("a failing engine call clears the spinner and sets an error", async () => {
    const { e } = fake({ simulateRotation: vi.fn(async () => { throw new Error("engine exploded"); }) as never });
    setEngine(e);
    vi.spyOn(console, "warn").mockImplementation(() => {});
    await useApp.getState().usePack(pack("a"));
    await tick();
    expect(useApp.getState().computing).toBe(false);
    expect(useApp.getState().computeError).toMatch(/engine exploded/);
  });

  it("drops the previous farm's in-flight result after a farm switch", async () => {
    let release!: () => void;
    const slow = new Promise<void>((r) => { release = r; });
    let first = true;
    const { e } = fake({
      simulateRotation: vi.fn(async () => {
        if (first) { first = false; await slow; return { meanNet: 111, years: [], fails: 0 } as never; }
        return { meanNet: 222, years: [], fails: 0 } as never;
      }) as never,
    });
    setEngine(e);
    await useApp.getState().usePack(pack("a"));
    await tick(90); // the first (slow) recompute is now in flight
    await useApp.getState().usePack(pack("b"));
    await tick();
    release();
    await tick();
    expect(useApp.getState().base?.meanNet).toBe(222);
    expect(useApp.getState().computing).toBe(false);
  });

  it("a prepared handle from the worker (transferred bytes) is used as is", async () => {
    const { e, live } = fake();
    setEngine(e);
    const h = await e.prepareFarm(pack("x"));
    await useApp.getState().usePack(pack("x"), h);
    expect(useApp.getState().handle).toBe(h);
    expect(e.prepareFarm).toHaveBeenCalledTimes(1);
    expect(live.size).toBe(1);
  });
});
