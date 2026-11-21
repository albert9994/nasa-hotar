// Farm pack loader (C1). Mock packs = real NASA POWER + SoilGrids + MODIS data cached by the old prototype,
// until Luca's pipeline (LU1) writes public/data/farms/. Switch DATA_ROOT then.
import type { FarmIndexEntry, FarmPack } from "@/lib/engine/types";

export const DATA_ROOT = "/data/farms"; // real packs (A3): NASA POWER + SoilGrids + MODIS + NEX-GDDP-CMIP6
/** The farm the app opens first (= first entry of index.json), so its pack can be fetched in parallel with index.json and the engine boot. */
export const DEFAULT_FARM_ID = "iowa";

let indexCache: Promise<FarmIndexEntry[]> | null = null;
const bytesCache = new Map<string, Promise<ArrayBuffer>>();
const packCache = new Map<string, Promise<FarmPack>>();

/** index.json, fetched once (a failed fetch is not cached, so a retry works). */
export function loadIndex(): Promise<FarmIndexEntry[]> {
  if (!indexCache) {
    const p = fetch(`${DATA_ROOT}/index.json`).then((r) => {
      if (!r.ok) throw new Error(`index.json: ${r.status}`);
      return r.json() as Promise<FarmIndexEntry[]>;
    });
    p.catch(() => { if (indexCache === p) indexCache = null; });
    indexCache = p;
  }
  return indexCache;
}

/** The pack's raw JSON bytes (one network fetch per pack); `loadPack` parses them and `takePackBytes` hands a copy to the engine worker. */
function loadPackBytes(id: string): Promise<ArrayBuffer> {
  let p = bytesCache.get(id);
  if (!p) {
    p = fetch(`${DATA_ROOT}/${id}.json`).then((r) => {
      if (!r.ok) throw new Error(`${id}.json: ${r.status}`);
      return r.arrayBuffer();
    });
    const mine = p;
    mine.catch(() => { if (bytesCache.get(id) === mine) bytesCache.delete(id); });
    bytesCache.set(id, p);
  }
  return p;
}

export function loadPack(id: string): Promise<FarmPack> {
  let p = packCache.get(id);
  if (!p) {
    p = loadPackBytes(id).then((b) => JSON.parse(new TextDecoder().decode(b)) as FarmPack);
    const mine = p;
    mine.catch(() => { if (packCache.get(id) === mine) packCache.delete(id); });
    packCache.set(id, p);
  }
  return p;
}

/** A fresh copy of the pack's JSON bytes, for transferring to the engine worker (a transfer detaches the buffer, so never hand out the cached one). */
export async function takePackBytes(id: string): Promise<ArrayBuffer> {
  return (await loadPackBytes(id)).slice(0);
}

/** Starts the network work of the boot sequence without waiting for anything: index.json and the first pack, in parallel with the worker / WASM start-up. */
export function prefetchBoot(farmId?: string | null): void {
  loadIndex().catch(() => {});
  loadPack(farmId || DEFAULT_FARM_ID).catch(() => {});
}
