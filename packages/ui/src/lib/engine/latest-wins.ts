// Latest-wins scheduler for long engine runs (Futures: quantSimulate / optimizePortfolio).
// The engine worker runs synchronous WASM, so a call cannot be interrupted once started, and every call queued behind it would
// still run to completion even when its result is already stale. This keeps at most ONE call per group running and ONE pending:
// a newer call replaces the pending one (which rejects with EngineCancelledError without ever reaching the engine).
import { EngineCancelledError } from "./policy";

interface Pending { run: () => Promise<unknown>; resolve: (v: never) => void; reject: (e: unknown) => void }
interface Slot { running: boolean; pending: Pending | null }

export function createLatestWins() {
  const slots = new Map<string, Slot>();
  const slot = (g: string) => { let s = slots.get(g); if (!s) { s = { running: false, pending: null }; slots.set(g, s); } return s; };

  function pump(group: string) {
    const s = slot(group);
    if (s.running || !s.pending) return;
    const job = s.pending;
    s.pending = null;
    s.running = true;
    job.run().then(job.resolve as (v: unknown) => void, job.reject).finally(() => { s.running = false; pump(group); });
  }

  return {
    /** Runs `fn` now if the group is idle, else queues it as the single pending call (cancelling the previous pending one). */
    schedule<T>(group: string, fn: () => Promise<T>): Promise<T> {
      return new Promise<T>((resolve, reject) => {
        const s = slot(group);
        s.pending?.reject(new EngineCancelledError());
        s.pending = { run: fn, resolve: resolve as (v: never) => void, reject };
        pump(group);
      });
    },
    /** Rejects the pending (not yet running) call of the group. */
    cancel(group: string) {
      const s = slots.get(group);
      if (s?.pending) { s.pending.reject(new EngineCancelledError()); s.pending = null; }
    },
  };
}
