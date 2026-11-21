import { afterEach, describe, expect, it, vi } from "vitest";
import { EngineUnavailableError, MOCK_ENGINE_ID, MOCK_SOLVER_ID, mockAllowed, unavailableEngine } from "./policy";
import { mockEngine } from "./mock";
import { isMockDerived } from "@/components/field/provenance";
import { DEFAULT_OPTS, type FarmPack, type PortfolioResult, type QuantResult } from "./types";
import { readFileSync } from "node:fs";
import { join } from "node:path";

afterEach(() => { vi.unstubAllEnvs(); });

describe("mock gating", () => {
  it("allows the mock in dev/test builds", () => {
    expect(mockAllowed()).toBe(true);
  });
  it("blocks the mock in a production build unless the explicit flag is set", () => {
    vi.stubEnv("NODE_ENV", "production");
    expect(mockAllowed()).toBe(false);
    vi.stubEnv("NEXT_PUBLIC_HOTAR_ALLOW_MOCK", "1");
    expect(mockAllowed()).toBe(true);
  });
  it("the unavailable engine rejects every call instead of answering", async () => {
    expect(unavailableEngine.kind).toBe("unavailable");
    await expect(unavailableEngine.simulateRotation("1", [], DEFAULT_OPTS)).rejects.toBeInstanceOf(EngineUnavailableError);
    await expect(unavailableEngine.quantSimulate("1", [], DEFAULT_OPTS, { paths: 1, fromYear: 2026, toYear: 2030, ssp: "ssp245", cashReserve: 0, seed: 1 })).rejects.toThrow(/unavailable/);
    await expect(unavailableEngine.releaseFarm("1")).resolves.toBeUndefined();
  });
});

const pack = (id: string): FarmPack =>
  JSON.parse(readFileSync(join(__dirname, "../../../../../apps/web/public/data/mock/farms", `${id}.json`), "utf8"));

describe("mock provenance", () => {
  const qp = { paths: 60, fromYear: 2026, toYear: 2035, ssp: "ssp245" as const, cashReserve: 300, seed: 7, debtService: 100, livingCost: 50 };
  it("tags quant and portfolio results as mock, with no real solver id and no lender metrics", async () => {
    const h = await mockEngine.prepareFarm(pack("iowa"));
    const [q] = await mockEngine.quantSimulate(h, [[{ crop: "maize", cover: false }, { crop: "soybean", cover: false }]], DEFAULT_OPTS, qp);
    expect(q.engine).toBe(MOCK_ENGINE_ID);
    expect(q.credit).toBeUndefined(); // PD / DSCR are lender numbers: Rust engine only
    expect(q.var99).toBeUndefined();
    expect(q.cvar99).toBeUndefined(); // 1-in-100 PML
    const p = await mockEngine.optimizePortfolio!(h, ["maize", "soybean", "wheat"], DEFAULT_OPTS, qp);
    expect(p.engine).toBe(MOCK_ENGINE_ID);
    expect(p.solver).toBe(MOCK_SOLVER_ID);
    expect(p.solver).not.toBe("exact-convex-cvar");
    expect(p.optimal.var99).toBeUndefined();
    expect(isMockDerived("wasm", q, null)).toBe(true);
    expect(isMockDerived("wasm", null, p)).toBe(true);
  });
  it("shows the banner for any mock-derived block but not for real Rust results", () => {
    const real = { engine: "hotar-quant-4" } as QuantResult;
    expect(isMockDerived("wasm", real, null)).toBe(false);
    expect(isMockDerived("wasm", real, { solver: "projected-supergradient" } as PortfolioResult)).toBe(false);
    expect(isMockDerived("mock", real, null)).toBe(true);
    expect(isMockDerived("wasm", real, { solver: MOCK_SOLVER_ID } as PortfolioResult)).toBe(true);
  });
  it("releaseFarm frees the handle (no unbounded growth)", async () => {
    const h = await mockEngine.prepareFarm(pack("iowa"));
    await mockEngine.releaseFarm(h);
    await expect(mockEngine.simulateRotation(h, [{ crop: "maize", cover: false }], DEFAULT_OPTS)).rejects.toThrow(/unknown farm handle/);
  });
});
