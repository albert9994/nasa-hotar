// Ties the field simulator to real harvests. A field the farmer drew gets a live pack (NASA POWER + SoilGrids) that the
// simulator has never been checked against, so its yields can sit far from what farms around it actually harvest (the
// bundled regions carry `meta.calib` for exactly this reason, crates/hotar-core/examples/calibrate_yields.rs).
// Here the same correction is made in the app: the nearest region with official yields (the harvest-outlook regions)
// is replayed on the field's own weather, and each crop's yield level (and, for the quant engine, its year-to-year
// spread) is scaled to the county record. Same formulas as `hotar_core::validate::{level_factors, variance_factors}`.
import type { CalibSource, CountyNormal, CropId, CropValidation, Engine, FarmPack, ObservedYields } from "@/lib/engine/types";
import { loadOutlook, loadOutlookIndex, pickRegion, type RegionOutlook } from "./outlook";

export type { CalibSource, CountyNormal };


/** Observed county yields of a region outlook in the engine's `validate` shape. */
export function observedFromOutlook(o: RegionOutlook): ObservedYields {
  const crops: ObservedYields["crops"] = {};
  for (const [c, co] of Object.entries(o.crops)) {
    if (!co?.history.length) continue;
    crops[c] = { years: Object.fromEntries(co.history.map((h) => [String(h.year), h.yield])) };
  }
  return { crops };
}

export function countyNormal(o: RegionOutlook): CountyNormal {
  const out: CountyNormal = {};
  for (const [c, co] of Object.entries(o.crops)) {
    const last = co?.history[co.history.length - 1];
    if (last) out[c as CropId] = last.normal;
  }
  return out;
}

const r3 = (v: number) => Math.round(v * 1000) / 1000;

/** Yield-level factor of one crop: recent observed / simulated mean over the same years, log-ratio shrunk by n/(n+5),
 *  0.5..2.0; null with fewer than 8 years (`level_factors`). `pairs` = [year, observed, simulated]. */
export function levelFactor(pairs: [number, number, number][], from: number, to: number): number | null {
  let so = 0, ss = 0, n = 0;
  for (const [y, o, s] of pairs) {
    if (y < from || y > to || !(o > 0) || !(s > 0)) continue;
    so += o; ss += s; n++;
  }
  if (n < 8 || ss <= 0) return null;
  const w = n / (n + 5);
  return r3(Math.min(2, Math.max(0.5, Math.exp(Math.log(so / ss) * w))));
}

/** Quant-engine variability factor: cvObs × 1.4 / cvSim, 0.3..2.0, only with n >= 10 and detrended r >= 0.2. */
export function varianceFactor(v: CropValidation): number | null {
  if (v.n < 10 || (v.rDetrended ?? 0) < 0.2 || !(v.cvSim! > 1e-6) || !(v.cvObs! > 1e-6)) return null;
  return r3(Math.min(2, Math.max(0.3, (v.cvObs! * 1.4) / v.cvSim!)));
}

/** The ten most recent official years (the window the bundled calibration uses, 2016-2025). */
export function recentWindow(o: RegionOutlook): { from: number; to: number } {
  const to = Math.max(...Object.values(o.crops).map((c) => c?.lastOfficialYear ?? 0));
  return { from: to - 9, to };
}

/**
 * Calibrates a live pack in place against the nearest region with official yields. Returns the pack (unchanged when
 * it already carries a calibration, no region is near enough, or the engine cannot replay the record).
 */
export async function calibrateLivePack(pack: FarmPack, engine: Engine): Promise<FarmPack> {
  if (pack.meta.calibFrom !== undefined || (pack.meta.calib && Object.keys(pack.meta.calib).length)) return pack;
  if (!engine.validate) return pack;
  const index = await loadOutlookIndex();
  const pick = pickRegion(index, pack.meta);
  if (!pick) return { ...pack, meta: { ...pack.meta, calibFrom: null } };
  const region = await loadOutlook(pick.entry.id);
  const { from, to } = recentWindow(region);
  const bare: FarmPack = { ...pack, meta: { ...pack.meta, calib: {}, yieldVar: {} } };
  const h = await engine.prepareFarm(bare);
  let report: Record<string, CropValidation>;
  try {
    report = await engine.validate(h, observedFromOutlook(region));
  } finally {
    void engine.releaseFarm(h).catch(() => undefined);
  }
  const calib: Partial<Record<CropId, number>> = {};
  const yieldVar: Partial<Record<CropId, number>> = {};
  for (const [crop, v] of Object.entries(report)) {
    const lf = levelFactor(v.pairs, from, to);
    if (lf != null) calib[crop as CropId] = lf;
    const vf = varianceFactor(v);
    if (vf != null) yieldVar[crop as CropId] = vf;
  }
  const n = Object.keys(calib).length;
  return {
    ...pack,
    meta: {
      ...pack.meta,
      calib, yieldVar,
      countyNormal: countyNormal(region),
      calibFrom: n ? { region: region.region, name: region.name, nameRo: region.nameRo, km: Math.round(pick.km), crops: n, from, to } : null,
      sources: { ...pack.meta.sources, ...(n ? { calibration: `Yield level scaled to official yields of ${region.name} (${from}-${to})` } : {}) },
    },
  };
}

/** The farmer's own usual yields (t/ha) on top of the county calibration: calib × usual / county normal, 0.4..2.2. */
export function applyUsualYields(pack: FarmPack, factors: Partial<Record<CropId, number>> | undefined): FarmPack {
  if (!factors || !Object.keys(factors).length) return pack;
  const calib = { ...pack.meta.calib };
  for (const [c, f] of Object.entries(factors)) {
    if (!(f && f > 0)) continue;
    calib[c as CropId] = r3(Math.min(2.2, Math.max(0.4, (calib[c as CropId] ?? 1) * f)));
  }
  return { ...pack, meta: { ...pack.meta, calib } };
}
