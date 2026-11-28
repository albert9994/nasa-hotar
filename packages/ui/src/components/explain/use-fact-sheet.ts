"use client";
// Builds the C10 fact sheet from the app store through the engine interface, with names in the app language.
import { useEffect, useMemo, useState } from "react";
import { getEngine, type FactSheet } from "@/lib/engine";
import { useNames } from "@/components/field/hooks";
import { pickKey } from "@/components/field/numbers";
import { useT } from "@/lib/i18n";
import { useApp } from "@/lib/store/app";
import { useOutlook } from "@/lib/data/use-outlook";
import { localName, useLocale } from "@/lib/i18n";
import { useFieldContext } from "@/lib/store/field-context";
import { useCropPlan, useIssueText, useNextPlan } from "@/components/field/next-season";

const r2 = (v: number) => Math.round(v * 100) / 100;

const SOIL: Record<string, string> = { "clay loam": "clay_loam", "sandy loam": "sandy_loam", "silty clay loam": "silty_clay_loam", loam: "loam", "loam (default)": "default_loam" };
function localSoil(s: string, t: ReturnType<typeof useT>) {
  const k = SOIL[s];
  return k ? t(k === "default_loam" ? "farm.default_loam" : `farm.t_${k}`) : s;
}

export function useFactSheet() {
  const t = useT();
  const names = useNames();
  const handle = useApp((s) => s.handle);
  const rotation = useApp((s) => s.rotation);
  const opts = useApp((s) => s.opts);
  const picks = useApp((s) => s.picks);
  const base = useApp((s) => s.base);
  const [fact, setFact] = useState<FactSheet | null>(null);
  const outlook = useOutlook();
  const inGround = useFieldContext((s) => s.crop);
  const np = useNextPlan(rotation);
  const issueText = useIssueText();
  const planOf = useCropPlan();
  const locale = useLocale((s) => s.locale);
  useEffect(() => {
    if (!handle || !rotation.length || !base) { setFact(null); return; }
    let alive = true;
    getEngine().factSheet(handle, rotation, opts, picks).then((f) => { if (alive) setFact(f); }).catch(() => { if (alive) setFact(null); });
    return () => { alive = false; };
  }, [handle, rotation, opts, picks, base]);
  return useMemo(() => {
    if (!fact) return null;
    // the benchmarked outlook and the next season on this field, so the advisor talks about them too
    let season: FactSheet["outlook"];
    if (outlook.state === "ok") {
      const c = inGround ?? rotation[0]?.crop;
      const e = c ? outlook.data.crops[c]?.season : null;
      const scale = (c && planOf?.(c)?.scale) || 1;
      if (c && e) season = { crop: names.crop(c).toLowerCase(), region: localName(outlook.data, locale), year: e.year, seasonTHa: r2(e.point * scale), normalTHa: r2(e.normal * scale), poorHarvestChance: r2(e.pBad) };
    }
    let nextSeason: FactSheet["nextSeason"];
    if (np) {
      const crop = np.ns.instead ?? np.ns.planned;
      const p = np.ns.instead ? np.insteadPlan : np.plan;
      const issues = [...np.ns.plannedIssues.filter((i) => i.level !== "good"), ...(np.ns.instead ? np.ns.insteadIssues.filter((i) => i.level !== "good") : [])];
      nextSeason = {
        year: p?.year ?? new Date().getFullYear() + 1, crop: names.crop(crop).toLowerCase(), rotationCrop: names.crop(np.ns.planned).toLowerCase(),
        warnings: issues.map(issueText),
        ...(p ? { planTHa: r2(p.point), planLowTHa: r2(p.p10), planHighTHa: r2(p.p90) } : {}),
        ...(p?.net ? { netUsdHa: Math.round(p.net.mid), netLowUsdHa: Math.round(p.net.lo), netHighUsdHa: Math.round(p.net.hi) } : {}),
      };
    }
    return {
      ...fact,
      ...(season ? { outlook: season } : {}),
      ...(nextSeason ? { nextSeason } : {}),
      rotation: names.rotation(rotation),
      farm: { ...fact.farm, soil: localSoil(fact.farm.soil, t) },
      alternatives: fact.alternatives.map((a, i) => ({
        ...a,
        label: picks[i] ? t(`analysis.pick_${pickKey(picks[i].label)}`) : a.label,
        rotation: picks[i] ? names.rotation(picks[i].rot) : a.rotation,
      })),
    } satisfies FactSheet;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fact, rotation, picks, t.locale, outlook, inGround, np, locale, planOf]);
}
