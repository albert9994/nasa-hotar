// Harvest outlook (`/data/outlook/<region>.json`, written by `hotar-outlook` in crates/hotar-bench from exactly the
// models the benchmark scores, docs/BACKTEST.md). Loading, the nearest region with official yields, and the plain
// judgements the outlook tab puts into words. Everything here is pure except the two fetches, so it is unit-tested.
import type { CropId } from "@/lib/engine/types";

export const OUTLOOK_ROOT = "/data/outlook";
/** A field further than this from every region with official yields gets no outlook (the region would not be its). */
export const MAX_DISTANCE_KM = 150;
/** "Normal" band around the trend yield, as a share: within it the year reads as normal. */
export const NORMAL_BAND = 0.07;

export interface TrackYear { year: number; actual: number; estimate: number; p10: number; p90: number }
export interface Track {
  n: number;
  /** years in which the real yield landed inside the 80 % band */
  inBand: number;
  /** mean miss of the estimate, % of the normal yield */
  meanMissPct: number;
  /** mean miss of the trend alone ("a normal year"), % of the normal yield */
  trendMissPct: number;
  years: TrackYear[];
}
export interface Estimate {
  year: number;
  stage: "endOfSeason" | "inSeason" | "preSeason";
  p10: number; p50: number; p90: number; point: number;
  /** the trend yield of that year */
  normal: number;
  /** probability of a bad year (< 85 % of normal) */
  pBad: number;
  weatherThrough?: string;
  track: Track | null;
}
export interface CropOutlook {
  lastOfficialYear: number;
  history: { year: number; yield: number; normal: number }[];
  season: Estimate | null;
  next: Estimate | null;
}
export interface RegionOutlook {
  region: string; name: string; nameRo?: string; country?: string; lat: number; lon: number;
  crops: Partial<Record<CropId, CropOutlook>>;
}
export interface OutlookIndexEntry { id: string; name: string; nameRo?: string; country?: string; lat: number; lon: number; crops: CropId[] }

/** Great-circle distance, km. */
export function distanceKm(a: { lat: number; lon: number }, b: { lat: number; lon: number }): number {
  const r = Math.PI / 180;
  const dLat = (b.lat - a.lat) * r;
  const dLon = (b.lon - a.lon) * r;
  const h = Math.sin(dLat / 2) ** 2 + Math.cos(a.lat * r) * Math.cos(b.lat * r) * Math.sin(dLon / 2) ** 2;
  return 2 * 6371 * Math.asin(Math.min(1, Math.sqrt(h)));
}

/** The region of `id` if it has an outlook, else the nearest one within `MAX_DISTANCE_KM`, else null. */
export function pickRegion(
  index: OutlookIndexEntry[], farm: { id: string; lat: number; lon: number },
): { entry: OutlookIndexEntry; km: number; own: boolean } | null {
  const own = index.find((e) => e.id === farm.id);
  if (own) return { entry: own, km: 0, own: true };
  let best: { entry: OutlookIndexEntry; km: number } | null = null;
  for (const e of index) {
    const km = distanceKm(farm, e);
    if (!best || km < best.km) best = { entry: e, km };
  }
  return best && best.km <= MAX_DISTANCE_KM ? { ...best, own: false } : null;
}

export type Verdict = "above" | "normal" | "below";
/** How the estimate compares with a normal year (the trend), with the relative difference. */
export function verdict(e: Pick<Estimate, "point" | "normal">): { v: Verdict; diff: number } {
  const diff = e.point / e.normal - 1;
  return { v: diff > NORMAL_BAND ? "above" : diff < -NORMAL_BAND ? "below" : "normal", diff };
}

export type Trust = "good" | "fair" | "weak";
/**
 * How far to trust an estimate, from its own track record in this region: "good" when the band held the outcome in
 * at least 7 of 10 years AND the estimate missed clearly less than "a normal year" did; "weak" with fewer than 8
 * tested years or a band that held fewer than 6 in 10; "fair" otherwise.
 */
export function trust(t: Track | null): Trust {
  if (!t || t.n < 8) return "weak";
  const hit = t.inBand / t.n;
  if (hit < 0.6) return "weak";
  if (hit >= 0.7 && t.meanMissPct <= 0.9 * t.trendMissPct) return "good";
  return "fair";
}

export interface CropPrice {
  priceMean: number; vol: number; reversion: number; lastDev?: number; lastYear?: number;
}
export interface PriceView {
  /** expected price next year, $/t (the farm's own price level if it set one) */
  mid: number; lo: number; hi: number;
  /** where the market stands against its ten-year mean at `lastYear`, as a share */
  now: number | null;
  lastYear: number | null;
}
/**
 * Next year's price as the quant engine sees it (`hotar_core::quant`, docs/SCIENCE.md): an OU in log price that starts
 * from the last observed market state (`lastDev`, decayed by `phi = e^-reversion` per year since `lastYear`) and
 * reverts toward the ten-year mean, with the one-year innovation as spread (80 % band).
 */
export function priceView(p: CropPrice, year: number, localMean?: number): PriceView {
  const k = Math.min(3, Math.max(0.05, p.reversion));
  const phi = Math.exp(-k);
  const mean = localMean && localMean > 0 ? localMean : p.priceMean;
  const dev = p.lastDev ?? 0;
  const gap = p.lastYear != null ? Math.max(1, year - p.lastYear) : 1;
  const x = dev * phi ** gap;
  const sd = p.vol * Math.sqrt((1 - Math.exp(-2 * k * Math.min(gap, 30))) / (2 * k));
  const mid = mean * Math.exp(x);
  return {
    mid, lo: mid * Math.exp(-1.2816 * sd), hi: mid * Math.exp(1.2816 * sd),
    now: p.lastDev != null ? Math.exp(p.lastDev) - 1 : null, lastYear: p.lastYear ?? null,
  };
}

let indexCache: Promise<OutlookIndexEntry[]> | null = null;
export function loadOutlookIndex(): Promise<OutlookIndexEntry[]> {
  if (!indexCache) {
    const p = fetch(`${OUTLOOK_ROOT}/index.json`).then(async (r) => {
      if (!r.ok) throw new Error(`outlook index: ${r.status}`);
      return ((await r.json()) as { regions: OutlookIndexEntry[] }).regions;
    });
    p.catch(() => { if (indexCache === p) indexCache = null; });
    indexCache = p;
  }
  return indexCache;
}

const cache = new Map<string, Promise<RegionOutlook>>();
export function loadOutlook(id: string): Promise<RegionOutlook> {
  let p = cache.get(id);
  if (!p) {
    p = fetch(`${OUTLOOK_ROOT}/${encodeURIComponent(id)}.json`).then((r) => {
      if (!r.ok) throw new Error(`outlook ${id}: ${r.status}`);
      return r.json() as Promise<RegionOutlook>;
    });
    const mine = p;
    mine.catch(() => { if (cache.get(id) === mine) cache.delete(id); });
    cache.set(id, p);
  }
  return p;
}
