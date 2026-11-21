// Provenance of the numbers a Futures block shows. The illustrative banner (`analysis.fut_mock`) must render whenever ANY displayed
// block came from the TypeScript stand-in, not only when the whole engine is the mock.
import { MOCK_ENGINE_ID, MOCK_SOLVER_ID } from "@/lib/engine/policy";
import type { PortfolioResult, QuantResult } from "@/lib/engine/types";

/** True when the engine is the mock or any result carries the mock tag / the mock's solver id. */
export function isMockDerived(kind: string, res: QuantResult | null, portfolio: PortfolioResult | null): boolean {
  return kind === "mock" || res?.engine === MOCK_ENGINE_ID || portfolio?.engine === MOCK_ENGINE_ID || portfolio?.solver === MOCK_SOLVER_ID;
}
