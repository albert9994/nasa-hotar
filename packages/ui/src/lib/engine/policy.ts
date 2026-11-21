// Engine provenance policy: when is the TypeScript mock allowed to answer, and what answers instead?
//
// The mock (`mock.ts`) is a development stand-in with plausible, unvalidated numbers. It must never reach a farmer or a lender
// as if it were the Rust engine, so production builds gate it behind an explicit build flag:
//   Next.js : NEXT_PUBLIC_HOTAR_ALLOW_MOCK=1      Vite (desktop / mobile) : VITE_HOTAR_ALLOW_MOCK=1
// Development and test builds (NODE_ENV !== "production") always allow it. Without the flag, a failed WASM start-up leaves the
// `unavailableEngine` in place: every call rejects with `EngineUnavailableError`, so the UI shows an error instead of a number.
import type { Engine } from "./types";

export const MOCK_SOLVER_ID = "mock-illustrative";
export const MOCK_ENGINE_ID = "mock";

function env(name: "NEXT_PUBLIC_HOTAR_ALLOW_MOCK" | "VITE_HOTAR_ALLOW_MOCK"): string | undefined {
  try {
    // literal `process.env.NEXT_PUBLIC_*` is what Next inlines; `process` does not exist in Vite builds (caught below)
    if (name === "NEXT_PUBLIC_HOTAR_ALLOW_MOCK") return process.env.NEXT_PUBLIC_HOTAR_ALLOW_MOCK;
    return (import.meta as unknown as { env?: Record<string, string | undefined> }).env?.VITE_HOTAR_ALLOW_MOCK;
  } catch {
    return undefined;
  }
}

/** True when the TypeScript mock may stand in for the Rust engine (dev/test builds, or a production build with the flag). */
export function mockAllowed(): boolean {
  let prod = false;
  try { prod = process.env.NODE_ENV === "production"; } catch { prod = (import.meta as unknown as { env?: { PROD?: boolean } }).env?.PROD === true; }
  return !prod || env("NEXT_PUBLIC_HOTAR_ALLOW_MOCK") === "1" || env("VITE_HOTAR_ALLOW_MOCK") === "1";
}

export class EngineUnavailableError extends Error {
  constructor(detail = "the Rust engine is not available in this build") {
    super(`engine unavailable: ${detail}`);
    this.name = "EngineUnavailableError";
  }
}

/** A queued run was superseded by a newer one of the same group before it started. */
export class EngineCancelledError extends Error {
  constructor() { super("engine call cancelled (superseded)"); this.name = "EngineCancelledError"; }
}

/** The engine that stays in place when the Rust build cannot start and the mock is not allowed: fails loudly, never fabricates. */
export const unavailableEngine: Engine = (() => {
  const fail = async (): Promise<never> => { throw new EngineUnavailableError(); };
  return {
    kind: "unavailable",
    prepareFarm: fail, releaseFarm: async () => {},
    simulateSeason: fail, simulateRotation: fail, adaptationMargin: fail, frontier: fail, optimize: fail, pickThree: fail,
    marginYear: fail, marketShock: fail, quantSimulate: fail, optimizePortfolio: fail, factSheet: fail, validate: fail, score: fail,
  } satisfies Engine;
})();
