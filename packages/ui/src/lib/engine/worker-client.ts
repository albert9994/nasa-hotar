// O1: main-thread side of the engine worker. Implements `Engine` by forwarding every call over Comlink.
import * as Comlink from "comlink";
import type { Engine } from "./types";
import { createLatestWins } from "./latest-wins";
import { EngineUnavailableError } from "./policy";
import type { WorkerApi } from "./worker";

export async function createWorkerEngine(): Promise<Engine> {
  const worker = new Worker(new URL("./worker.ts", import.meta.url), { type: "module" });
  const api = Comlink.wrap<WorkerApi>(worker);
  // Fail fast (and let the caller fall back) if the worker did not boot. The worker resolves `kind` only after its
  // WASM start-up finished, so this is the engine that will actually answer ("wasm", or "mock" after a labelled fallback).
  const kind = await Promise.race([
    Promise.resolve(api.kind),
    new Promise<never>((_, rej) => setTimeout(() => rej(new Error("engine worker timeout")), 20000)),
  ]);
  // production build without the Rust engine and without the mock flag: do not install a worker that only throws
  if (kind === "unavailable") { worker.terminate(); throw new EngineUnavailableError("the WASM engine failed to start in the worker"); }
  const e = api;
  const runs = createLatestWins();
  return {
    kind,
    prepareFarm: (...a) => e.prepareFarm(...a),
    // transfer (not copy) the pack's JSON bytes: the worker parses it, the main thread never serialises the pack
    prepareFarmBytes: (json) => (e as unknown as Required<Engine>).prepareFarmBytes(Comlink.transfer(json, [json])),
    releaseFarm: (...a) => e.releaseFarm(...a),
    cancelRuns: (group) => runs.cancel(group),
    simulateSeason: (...a) => e.simulateSeason(...a),
    simulateRotation: (...a) => e.simulateRotation(...a),
    adaptationMargin: (...a) => e.adaptationMargin(...a),
    frontier: (...a) => e.frontier(...a),
    optimize: (...a) => e.optimize(...a),
    pickThree: (...a) => e.pickThree(...a),
    marginYear: (...a) => e.marginYear(...a),
    marketShock: (...a) => e.marketShock(...a),
    quantSimulate: (h, rots, opts, p, qp, run) => {
      const call = () => e.quantSimulate(h, rots, opts, p, qp);
      return run ? runs.schedule(run.group, call) : call();
    },
    optimizePortfolio: (h, pool, opts, p, c, qp, run) => {
      const call = () => (e as unknown as Required<Engine>).optimizePortfolio(h, pool, opts, p, c, qp);
      return run ? runs.schedule(run.group, call) : call();
    },
    factSheet: (...a) => e.factSheet(...a),
    validate: (...a) => (e as unknown as Required<Engine>).validate(...a),
    score: (...a) => (e as unknown as Required<Engine>).score(...a),
  };
}
