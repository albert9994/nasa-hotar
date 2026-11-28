"use client";
// The harvest outlook of the field being analysed (nearest region with official yields), shared by every panel that
// uses it: the outlook tab, "what needs attention", the next-season card, the rotation cards, the advisor and the report.
import { useEffect, useState } from "react";
import { loadQuantParams } from "@/lib/engine/quant-params";
import type { CropId, FarmPack } from "@/lib/engine/types";
import { useApp } from "@/lib/store/app";
import { loadOutlook, loadOutlookIndex, pickRegion, priceView, type CropPrice, type Estimate, type PriceView, type RegionOutlook } from "./outlook";

export type OutlookState =
  | { state: "loading" }
  | { state: "error" }
  | { state: "none" }
  | { state: "ok"; data: RegionOutlook; km: number; own: boolean };

const memo = new Map<string, Promise<OutlookState>>();
function fetchFor(meta: FarmPack["meta"]): Promise<OutlookState> {
  const key = `${meta.id}|${meta.lat.toFixed(3)}|${meta.lon.toFixed(3)}`;
  let p = memo.get(key);
  if (!p) {
    p = loadOutlookIndex().then(async (index): Promise<OutlookState> => {
      const pick = pickRegion(index, meta);
      if (!pick) return { state: "none" };
      return { state: "ok", data: await loadOutlook(pick.entry.id), km: pick.km, own: pick.own };
    });
    const mine = p;
    mine.catch(() => { if (memo.get(key) === mine) memo.delete(key); });
    memo.set(key, p);
  }
  return p;
}

export function useOutlook(): OutlookState {
  const meta = useApp((s) => s.pack?.meta);
  const [res, setRes] = useState<OutlookState>({ state: "loading" });
  useEffect(() => {
    if (!meta) return;
    let live = true;
    setRes({ state: "loading" });
    fetchFor(meta).then((r) => { if (live) setRes(r); }).catch(() => { if (live) setRes({ state: "error" }); });
    return () => { live = false; };
  }, [meta]);
  return res;
}

let pricesP: Promise<Record<string, CropPrice>> | null = null;
export function usePrices(): Record<string, CropPrice> | null {
  const [p, setP] = useState<Record<string, CropPrice> | null>(null);
  useEffect(() => {
    let live = true;
    pricesP ??= loadQuantParams().then((q) => (q as { crops?: Record<string, CropPrice> } | undefined)?.crops ?? {}).catch(() => ({}));
    pricesP.then((c) => { if (live) setP(c); });
    return () => { live = false; };
  }, []);
  return p;
}

/** Next season for one crop on this field: planning yield (county range scaled by the farmer's usual yield when given),
 *  expected price and the money left after the crop's costs, all per hectare ($, engine money). */
export interface CropPlan {
  crop: CropId; year: number;
  /** t/ha */
  p10: number; point: number; p90: number;
  /** the county's normal and the field scale applied (1 = county average) */
  normal: number; scale: number;
  price: PriceView | null;
  cost: number;
  /** $/ha after costs at the expected price: low (p10 yield, low price), mid, high */
  net: { lo: number; mid: number; hi: number } | null;
  pBad: number;
}

export function planFor(
  crop: CropId, o: RegionOutlook, prices: Record<string, CropPrice> | null, cost: number,
  opts: { localPrice?: number; myYield?: number },
): CropPlan | null {
  const co = o.crops[crop];
  const e: Estimate | null | undefined = co?.next;
  if (!co || !e) return null;
  const scale = opts.myYield && e.normal > 0 ? Math.min(2.5, Math.max(0.3, opts.myYield / e.normal)) : 1;
  const p = prices?.[crop];
  const price = p ? priceView(p, e.year, opts.localPrice) : null;
  const net = price ? {
    lo: e.p10 * scale * price.lo - cost,
    mid: e.point * scale * price.mid - cost,
    hi: e.p90 * scale * price.hi - cost,
  } : null;
  return { crop, year: e.year, p10: e.p10 * scale, point: e.point * scale, p90: e.p90 * scale, normal: e.normal, scale, price, cost, net, pBad: e.pBad };
}
