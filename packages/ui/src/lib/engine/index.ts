// The single place that decides which engine answers. In the browser the engine lives in a Web Worker (Comlink, O1) and
// is the Rust engine compiled to WASM (`wasm.ts`, loaded inside the worker). If the WASM cannot load, the worker falls back to
// the TypeScript mock (real NASA POWER data, results labelled illustrative) where policy.ts allows it (dev/test, or the explicit
// build flag); in a production build without the flag the engine stays `unavailableEngine`, which rejects every call instead
// of inventing numbers. Every engine implements the same `Engine` interface (C3), so the UI does not change.
// `getEngine().kind` says which one answers ("wasm" | "native" | "mock" | "server" | "unavailable").
import { mockEngine } from "./mock";
import { mockAllowed, unavailableEngine } from "./policy";
import type { Engine } from "./types";

export { EngineCancelledError, EngineUnavailableError, MOCK_ENGINE_ID, MOCK_SOLVER_ID, mockAllowed } from "./policy";

/** The engine used before (or without) a worker: the mock where allowed, else the failing engine. */
const fallbackEngine = (): Engine => (mockAllowed() ? mockEngine : unavailableEngine);

let current: Engine = fallbackEngine();

export function getEngine(): Engine {
  return current;
}
export function setEngine(e: Engine) {
  current = e;
}

export type EngineVia = "main thread" | "web worker" | "native";
export { createWasmEngine } from "./wasm";
let via: EngineVia = "main thread";
export function setEngineVia(v: EngineVia) {
  via = v;
}
export function engineVia(): EngineVia {
  return via;
}

let booting: Promise<EngineVia> | null = null;
/** Moves the engine into a Web Worker when the browser supports it; falls back to the main-thread mock on any error. Idempotent. */
export function useWorkerEngine(): Promise<EngineVia> {
  if (!booting) {
    booting = (async () => {
      if (typeof window === "undefined" || typeof window.Worker === "undefined") return via;
      try {
        const { createWorkerEngine } = await import("./worker-client");
        setEngine(await createWorkerEngine());
        via = "web worker";
      } catch (err) {
        console.warn("engine worker unavailable, using the main-thread fallback engine", err);
        setEngine(fallbackEngine());
        via = "main thread";
      }
      return via;
    })();
  }
  return booting;
}
export * from "./types";
export { CROPS, cropName, rotationLabel, DEFAULT_SERIES } from "./mock";
