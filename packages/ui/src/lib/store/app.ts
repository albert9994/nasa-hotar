"use client";
// App state (Zustand). Shared by the full app (/app) and the lite demo on the site.
// Owners: Octa (O1). If your task needs more state, add it in a separate slice file next to this one
// (e.g. lib/store/replay.ts) instead of editing this file, so parallel PRs don't conflict.
import { create } from "zustand";
import { loadIndex, loadPack, takePackBytes } from "@/lib/data/packs";
import {
  DEFAULT_OPTS, DEFAULT_WEIGHTS, getEngine,
  type Constraints, type Engine, type FarmHandle, type FarmIndexEntry, type FarmPack, type MarginResult,
  type Opts, type PickResult, type Rotation, type RotationResult, type Weights,
} from "@/lib/engine";

export type Mode = "farmer" | "expert";

interface AppState {
  index: FarmIndexEntry[];
  farmId: string | null;
  pack: FarmPack | null;
  handle: FarmHandle | null;
  loading: boolean;
  /** load / prepare failure (index, pack, engine start-up) */
  error: string | null;
  /** the last recompute failed (engine error); cleared when the next one starts */
  computeError: string | null;

  rotation: Rotation;
  opts: Opts;
  weights: Weights;
  constraints: Constraints;
  mode: Mode;

  base: RotationResult | null;
  margin: MarginResult | null;
  picks: PickResult[];
  computing: boolean;

  init(): Promise<void>;
  selectFarm(id: string): Promise<void>;
  /** Live "click anywhere" farms (O5) come in as a pack built in memory. */
  usePack(pack: FarmPack, prepared?: FarmHandle): Promise<void>;
  setRotation(r: Rotation): void;
  setOpts(p: Partial<Opts>): void;
  setWeights(p: Partial<Weights>): void;
  setConstraints(p: Partial<Constraints>): void;
  setMode(m: Mode): void;
  recompute(): void;
}

let timer: ReturnType<typeof setTimeout> | null = null;
/** generation of the recompute / farm: a result is rendered only if it still belongs to the latest one */
let run = 0;
let selectSeq = 0;
/** the engine that issued the active handle (the engine can be swapped after boot; a handle is only valid on its own engine) */
let handleOwner: Engine | null = null;

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));
const release = (eng: Engine | null, h: FarmHandle | null) => {
  if (eng && h) void eng.releaseFarm(h).catch((e) => console.warn("releaseFarm failed", e));
};

export const useApp = create<AppState>((set, get) => ({
  index: [],
  farmId: null,
  pack: null,
  handle: null,
  loading: false,
  error: null,
  computeError: null,

  rotation: [],
  opts: DEFAULT_OPTS,
  weights: DEFAULT_WEIGHTS,
  constraints: { equipment: [], sellable: [] },
  mode: "farmer",

  base: null,
  margin: null,
  picks: [],
  computing: false,

  async init() {
    if (get().index.length) return;
    try {
      const index = await loadIndex();
      set({ index });
      if (!get().farmId && index[0]) await get().selectFarm(index[0].id);
    } catch (e) {
      set({ error: String(e) });
    }
  },

  async selectFarm(id) {
    const my = ++selectSeq;
    set({ loading: true, error: null, farmId: id });
    try {
      const eng = getEngine();
      const pack$ = loadPack(id);
      let pack: FarmPack, handle: FarmHandle | undefined;
      if (eng.prepareFarmBytes) {
        // worker engine: it parses the pack from transferred bytes while this thread parses its own copy (no structured clone of the pack)
        const handle$ = takePackBytes(id).then((b) => eng.prepareFarmBytes!(b)).catch(() => undefined);
        [pack, handle] = await Promise.all([pack$, handle$]);
      } else {
        pack = await pack$;
      }
      if (my !== selectSeq) { release(eng, handle ?? null); return; } // a newer farm was picked meanwhile
      await get().usePack(pack, handle);
    } catch (e) {
      if (my === selectSeq) set({ error: message(e), loading: false });
    }
  },

  async usePack(pack, prepared) {
    ++selectSeq; // a farm chosen by the user earlier must not overwrite this one when it finishes
    set({ loading: true, error: null });
    const eng = getEngine();
    let handle: FarmHandle;
    try {
      handle = prepared ?? (await eng.prepareFarm(pack));
    } catch (e) {
      set({ error: message(e), loading: false });
      throw e;
    }
    const prev = get().handle, prevOwner = handleOwner;
    handleOwner = eng;
    ++run; // drops in-flight results of the previous farm
    if (timer) clearTimeout(timer);
    set({
      pack, handle, farmId: pack.meta.id, loading: false,
      rotation: pack.meta.rotation.map((crop) => ({ crop, cover: false })),
      opts: { ...DEFAULT_OPTS }, picks: [], base: null, margin: null, computing: false, computeError: null,
    });
    if (prev && (prev !== handle || prevOwner !== eng)) release(prevOwner, prev); // one live handle per active farm, not one per switch
    get().recompute();
  },

  setRotation(rotation) { set({ rotation }); get().recompute(); },
  setOpts(p) { set({ opts: { ...get().opts, ...p } }); get().recompute(); },
  setWeights(p) { set({ weights: { ...get().weights, ...p } }); get().recompute(); },
  setConstraints(p) { set({ constraints: { ...get().constraints, ...p } }); get().recompute(); },
  setMode(mode) { set({ mode }); },

  recompute() {
    if (timer) clearTimeout(timer);
    timer = setTimeout(async () => {
      const { handle, rotation, opts, weights, constraints, pack } = get();
      if (!handle || !rotation.length) return;
      const my = ++run;
      set({ computing: true, computeError: null });
      try {
        const fs = getEngine();
        const [base, margin] = await Promise.all([
          fs.simulateRotation(handle, rotation, opts),
          fs.adaptationMargin(handle, rotation, opts),
        ]);
        if (my !== run) return;
        set({ base, margin });
        const pool = pack?.meta.cropPool ?? ["maize", "soybean", "wheat", "sorghum", "sunflower", "rapeseed", "pea", "barley", "fallow"];
        const ranked = await fs.optimize(handle, pool, opts, weights, rotation, constraints);
        const picks = await fs.pickThree(ranked, rotation);
        if (my !== run) return;
        set({ picks });
      } catch (e) {
        if (my === run) {
          console.warn("recompute failed", e);
          set({ computeError: message(e) });
        }
      } finally {
        // always leave the spinner state, but only for the run that still owns it (a newer run clears its own)
        if (my === run) set({ computing: false });
      }
    }, 60);
  },
}));
