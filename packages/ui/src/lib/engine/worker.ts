// O1: runs the engine inside a Web Worker so the UI thread never blocks (Comlink).
// The Rust engine (WASM) is loaded here, inside the worker. If that fails (module missing, no WebAssembly, init error, stale build)
// the worker falls back to the TypeScript mock ONLY where policy.ts allows it (dev/test, or a production build with the explicit flag);
// otherwise it reports kind "unavailable" and the main thread installs the failing `unavailableEngine`. Optional methods never fall
// back silently: they throw, like `validate`, so a number is either from the Rust engine or visibly labelled as the mock.
import * as Comlink from "comlink";
import { mockAllowed, unavailableEngine } from "./policy";
import type { Engine, FarmPack } from "./types";

let impl: Engine = unavailableEngine;
const ready: Promise<void> = (async () => {
  try {
    const { createWasmEngine } = await import("./wasm");
    impl = await createWasmEngine();
  } catch (err) {
    if (mockAllowed()) {
      console.warn("engine-wasm unavailable in the worker, using the TypeScript mock (results are labelled illustrative)", err);
      impl = (await import("./mock")).mockEngine;
    } else {
      console.error("engine-wasm unavailable in the worker and the mock is disabled in this build", err);
      impl = unavailableEngine;
    }
  }
})();

const need = <K extends keyof Engine>(name: K): NonNullable<Engine[K]> => {
  const f = impl[name];
  if (typeof f !== "function") throw new Error(`${String(name)} is not available in the ${impl.kind} engine`);
  return (f as (...a: unknown[]) => unknown).bind(impl) as NonNullable<Engine[K]>;
};

/** Every call waits for the (one-time) WASM start-up, then goes to whichever engine won. */
const engine: Engine = {
  // Comlink awaits promise-valued properties, so the main thread reads the *final* kind ("wasm", "mock" or "unavailable")
  get kind() { return ready.then(() => impl.kind) as unknown as Engine["kind"]; },
  prepareFarm: async (...a) => (await ready, impl.prepareFarm(...a)),
  prepareFarmBytes: async (json) => (await ready, impl.prepareFarm(JSON.parse(new TextDecoder().decode(json)) as FarmPack)),
  releaseFarm: async (...a) => (await ready, impl.releaseFarm(...a)),
  simulateSeason: async (...a) => (await ready, impl.simulateSeason(...a)),
  simulateRotation: async (...a) => (await ready, impl.simulateRotation(...a)),
  adaptationMargin: async (...a) => (await ready, impl.adaptationMargin(...a)),
  frontier: async (...a) => (await ready, impl.frontier(...a)),
  optimize: async (...a) => (await ready, impl.optimize(...a)),
  pickThree: async (...a) => (await ready, impl.pickThree(...a)),
  marginYear: async (...a) => (await ready, impl.marginYear(...a)),
  marketShock: async (...a) => (await ready, impl.marketShock(...a)),
  quantSimulate: async (h, rots, opts, p, qp) => (await ready, impl.quantSimulate(h, rots, opts, p, qp)),
  optimizePortfolio: async (...a) => (await ready, need("optimizePortfolio")(...a)),
  factSheet: async (...a) => (await ready, impl.factSheet(...a)),
  validate: async (...a) => (await ready, need("validate")(...a)),
  score: async (...a) => (await ready, need("score")(...a)),
};
export type WorkerApi = Engine;
Comlink.expose(engine);
