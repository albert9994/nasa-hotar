"use client";
// "Next season on this field": where the field stands in its rotation (from the crops really grown on it), what to sow
// next, whether that breaks a rotation rule, and what that crop is likely to leave per hectare next year: the
// benchmarked planning range of the harvest outlook, scaled to the farmer's usual yield, times next year's expected
// price, minus the crop's costs.
import { AlertTriangle, ArrowRight, CheckCircle2, Info } from "lucide-react";
import { useMemo } from "react";
import { CropBadge } from "@/components/crops/crop-kit";
import { nextSeason, type CropIssue, type NextSeason } from "@/lib/data/next-crop";
import { planFor, useOutlook, usePrices, type CropPlan } from "@/lib/data/use-outlook";
import { CROPS, type CropId, type Rotation } from "@/lib/engine";
import { useT } from "@/lib/i18n";
import { useApp } from "@/lib/store/app";
import { useAnalysis } from "@/lib/store/analysis";
import { useFieldContext } from "@/lib/store/field-context";
import { cn } from "@/lib/utils";
import { useF, useNames } from "./hooks";
import { Panel } from "./ui";

export interface NextPlan { ns: NextSeason; plan: CropPlan | null; insteadPlan: CropPlan | null }

/** Plan of one crop for next season on this field (null when no region with official yields grows it). */
export function useCropPlan() {
  const res = useOutlook();
  const prices = usePrices();
  const opts = useApp((s) => s.opts);
  const meta = useApp((s) => s.pack?.meta);
  const myYields = useFieldContext((s) => s.myYields);
  return useMemo(() => {
    if (res.state !== "ok") return null;
    return (c: CropId): CropPlan | null => {
      const cost = opts.costs[c] ?? meta?.costs?.[c] ?? CROPS[c].cost;
      return planFor(c, res.data, prices, cost, { localPrice: opts.prices[c] ?? meta?.prices?.[c], myYield: myYields[c] });
    };
  }, [res, prices, opts, meta, myYields]);
}

/** The next season for a rotation on the field being analysed; null without a real field (website demo). */
export function useNextPlan(rot: Rotation): NextPlan | null {
  const fieldId = useFieldContext((s) => s.fieldId);
  const crop = useFieldContext((s) => s.crop);
  const history = useFieldContext((s) => s.history);
  const plan = useCropPlan();
  return useMemo(() => {
    if (!fieldId || !rot.length) return null;
    const ns = nextSeason(rot.map((s) => s.crop), history, crop);
    return { ns, plan: plan?.(ns.planned) ?? null, insteadPlan: ns.instead ? plan?.(ns.instead) ?? null : null };
  }, [fieldId, crop, history, rot, plan]);
}

export function useIssueText() {
  const t = useT();
  const names = useNames();
  return (i: CropIssue) => {
    const s = t(`kit.issue_${i.code}`, {
      crop: names.crop(i.crop).toLowerCase(), prev: i.prev ? names.crop(i.prev).toLowerCase() : "", years: i.years ?? "", need: i.need ?? "",
    });
    return s.charAt(0).toUpperCase() + s.slice(1);
  };
}

const ISSUE_TONE = { danger: "text-danger", warn: "text-warn", good: "text-ok" } as const;
function IssueList({ issues }: { issues: CropIssue[] }) {
  const text = useIssueText();
  if (!issues.length) return null;
  return (
    <ul className="space-y-1.5">
      {issues.map((i, k) => {
        const Icon = i.level === "good" ? CheckCircle2 : AlertTriangle;
        return <li key={k} className={cn("flex items-start gap-2 text-sm", ISSUE_TONE[i.level])}><Icon className="mt-0.5 size-4 shrink-0" aria-hidden /><span>{text(i)}</span></li>;
      })}
    </ul>
  );
}

function PlanNumbers({ p }: { p: CropPlan }) {
  const t = useT();
  const f = useF();
  return (
    <div className="grid gap-3 @md:grid-cols-2">
      <div className="rounded-xl bg-surface-2 p-3">
        <p className="text-xs text-fg-muted">{t("kit.plan_yield", { year: p.year })}</p>
        <p className="display text-2xl">{f.num(p.point, 1)} <span className="text-sm text-fg-muted">t/ha</span></p>
        <p className="text-xs text-fg-muted">{t("kit.plan_yield_range", { lo: f.num(p.p10, 1), hi: f.num(p.p90, 1) })}</p>
      </div>
      {p.net && (
        <div className="rounded-xl bg-surface-2 p-3">
          <p className="text-xs text-fg-muted">{t("kit.plan_net")}</p>
          <p className={cn("display text-2xl", p.net.mid < 0 && "text-danger")}>{f.moneyPerHa(p.net.mid)}</p>
          <p className="text-xs text-fg-muted">{t("kit.plan_net_range", { lo: f.money(p.net.lo), hi: f.money(p.net.hi) })}</p>
        </div>
      )}
      <p className="text-xs text-fg-muted @md:col-span-2">
        {p.scale !== 1 ? t("kit.plan_scaled", { pct: f.num(p.scale * 100) }) : t("kit.plan_county")}{" "}
        {p.net && t("kit.plan_costs", { cost: f.money(p.cost), price: f.money(p.price!.mid) })}
      </p>
    </div>
  );
}

/** Overview card. */
export function NextSeasonCard() {
  const t = useT();
  const names = useNames();
  const rotation = useApp((s) => s.rotation);
  const setTab = useAnalysis((s) => s.setTab);
  const np = useNextPlan(rotation);
  if (!np) return null;
  const { ns, plan, insteadPlan } = np;
  const blocked = !!ns.instead;
  const year = plan?.year ?? new Date().getFullYear() + 1;
  return (
    <Panel title={t("kit.next_title", { year })} sub={t("kit.next_sub")} tour="next-season">
      <div className="flex flex-col gap-4">
        <div className="flex items-center gap-4">
          <CropBadge crop={blocked ? ns.instead : ns.planned} size={64} />
          <div className="min-w-0">
            <p className="text-lg font-semibold leading-snug">
              {blocked ? t("kit.next_instead", { crop: names.crop(ns.instead!).toLowerCase() }) : t("kit.next_sow", { crop: names.crop(ns.planned).toLowerCase() })}
            </p>
            <p className="text-sm text-fg-muted">
              {ns.known > 1 && ns.matched <= 1 ? t("kit.next_new_rotation") : t("kit.next_from_rotation")}
            </p>
          </div>
        </div>
        {blocked && (
          <div className="rounded-xl border border-danger/30 bg-danger-soft/50 p-3">
            <p className="mb-1.5 flex items-center gap-2 text-sm font-medium"><CropBadge crop={ns.planned} size={24} />{t("kit.next_planned_was", { crop: names.crop(ns.planned).toLowerCase() })}</p>
            <IssueList issues={ns.plannedIssues} />
          </div>
        )}
        <IssueList issues={blocked ? ns.insteadIssues : ns.plannedIssues} />
        {(blocked ? insteadPlan : plan) ? <PlanNumbers p={(blocked ? insteadPlan : plan)!} /> : (
          <p className="flex items-start gap-2 text-sm text-fg-muted"><Info className="mt-0.5 size-4 shrink-0" aria-hidden />{t("kit.plan_none")}</p>
        )}
        <button type="button" onClick={() => setTab("rotations")} className="flex items-center gap-1 self-start rounded-full border border-line px-3 py-1.5 text-xs font-medium text-fg-muted hover:bg-surface-2 hover:text-fg">
          {t("kit.next_compare")}<ArrowRight className="size-3.5" aria-hidden />
        </button>
      </div>
    </Panel>
  );
}

/** One line on a rotation card: what this rotation would have you sow next on this field, and what it may leave. */
export function NextSeasonRow({ rot }: { rot: Rotation }) {
  const t = useT();
  const f = useF();
  const names = useNames();
  const text = useIssueText();
  const np = useNextPlan(rot);
  if (!np) return null;
  const { ns } = np;
  const crop = ns.instead ?? ns.planned;
  const p = ns.instead ? np.insteadPlan : np.plan;
  const worst = (ns.instead ? ns.insteadIssues : ns.plannedIssues).find((i) => i.level !== "good");
  return (
    <div className="mt-3 rounded-xl border border-line bg-surface-2/60 p-2.5">
      <p className="text-[11px] font-medium uppercase tracking-wide text-fg-muted">{t("kit.row_next", { year: p?.year ?? new Date().getFullYear() + 1 })}</p>
      <div className="mt-1 flex items-center gap-2">
        <CropBadge crop={crop} size={30} />
        <div className="min-w-0 text-sm">
          <p className="font-medium">{names.crop(crop)}{ns.instead && <span className="ml-1 text-xs font-normal text-warn">{t("kit.row_instead", { crop: names.crop(ns.planned).toLowerCase() })}</span>}</p>
          {p?.net && <p className="text-xs text-fg-muted">{t("kit.row_net", { v: f.moneyPerHa(p.net.mid), y: f.num(p.point, 1) })}</p>}
        </div>
      </div>
      {worst && <p className={cn("mt-1.5 flex items-start gap-1.5 text-xs", ISSUE_TONE[worst.level])}><AlertTriangle className="mt-0.5 size-3.5 shrink-0" aria-hidden />{text(worst)}</p>}
    </div>
  );
}
