"use client";
// Harvest outlook: this season's estimate, next season's planning range, what it is worth, and how far to trust it,
// in plain words. Numbers come from /data/outlook (hotar-outlook: the benchmarked models, docs/BACKTEST.md).
import { CalendarRange, CircleDollarSign, ShieldCheck, Wheat } from "lucide-react";
import { useMemo, useState, type ReactNode } from "react";
import type { CropId } from "@/lib/engine/types";
import { MAX_DISTANCE_KM, trust, verdict, type CropOutlook, type Estimate, type Trust } from "@/lib/data/outlook";
import { useOutlook } from "@/lib/data/use-outlook";
import { useFieldContext } from "@/lib/store/field-context";
import { useCropPlan } from "./next-season";
import { CropBadge } from "@/components/crops/crop-kit";
import { localName, useLocale, useT } from "@/lib/i18n";
import { useApp } from "@/lib/store/app";
import { cn } from "@/lib/utils";
import { baseAxis, EChart, tooltipStyle, type Tokens } from "./echart";
import { useF, useNames } from "./hooks";
import { Segmented } from "./segmented";
import { Panel, Skeleton } from "./ui";

const TONE: Record<"above" | "normal" | "below", string> = {
  above: "border-ok/30 bg-ok-soft text-ok",
  normal: "border-line-strong bg-surface-2 text-fg",
  below: "border-danger/30 bg-danger-soft text-danger",
};
const TRUST_TONE: Record<Trust, string> = {
  good: "border-ok/30 bg-ok-soft text-ok",
  fair: "border-warn/30 bg-warn-soft text-warn",
  weak: "border-danger/30 bg-danger-soft text-danger",
};

function Chip({ className, children }: { className: string; children: ReactNode }) {
  return <span className={cn("inline-flex items-center rounded-full border px-2.5 py-0.5 text-xs font-medium", className)}>{children}</span>;
}

function Card({ icon, title, sub, aside, children }: { icon: ReactNode; title: ReactNode; sub?: ReactNode; aside?: ReactNode; children: ReactNode }) {
  return (
    <section className="min-w-0 rounded-[var(--radius)] border border-line bg-surface p-4 shadow-[var(--shadow)] sm:p-5">
      <header className="mb-2 flex flex-wrap items-start justify-between gap-2">
        <div className="flex min-w-0 items-start gap-2">
          <span className="mt-0.5 text-primary [&>svg]:size-5" aria-hidden>{icon}</span>
          <div className="min-w-0">
            <h3 className="text-base font-semibold">{title}</h3>
            {sub && <p className="text-xs text-fg-muted">{sub}</p>}
          </div>
        </div>
        {aside}
      </header>
      <div className="space-y-2 text-sm leading-relaxed">{children}</div>
    </section>
  );
}

export function OutlookTab() {
  const t = useT();
  const f = useF();
  const names = useNames();
  const locale = useLocale((s) => s.locale);
  const pack = useApp((s) => s.pack);
  const rotation = useApp((s) => s.rotation);
  const res = useOutlook();
  const planOf = useCropPlan();
  const inGround = useFieldContext((s) => s.crop);
  const fieldId = useFieldContext((s) => s.fieldId);

  const crops = useMemo(() => {
    if (res.state !== "ok") return [] as CropId[];
    const have = Object.keys(res.data.crops) as CropId[];
    const mine = [inGround, ...rotation.map((s) => s.crop)].filter((c): c is CropId => !!c && have.includes(c));
    return [...new Set([...mine, ...have])];
  }, [res, rotation, inGround]);
  const [pick, setPick] = useState<CropId | null>(null);
  const crop = pick && crops.includes(pick) ? pick : crops[0];

  if (res.state === "loading" || !pack) {
    return <Panel title={t("outlook.title")}><p className="text-sm text-fg-muted">{t("outlook.loading")}</p><Skeleton className="mt-3 h-40 w-full" /></Panel>;
  }
  if (res.state === "error") return <Panel title={t("outlook.title")}><p className="text-sm text-danger">{t("outlook.error")}</p></Panel>;
  if (res.state === "none" || !crop) {
    return <Panel title={t("outlook.title")}><p className="text-sm text-fg-muted">{t("outlook.source_none", { km: MAX_DISTANCE_KM })}</p></Panel>;
  }

  const o = res.data.crops[crop] as CropOutlook;
  const region = localName(res.data, locale);
  const through = o.season?.weatherThrough ? new Date(o.season.weatherThrough).toLocaleDateString(locale === "ro" ? "ro-RO" : "en-GB", { day: "numeric", month: "long", year: "numeric" }) : "—";
  const t1 = (v: number) => f.num(v, 1);
  const pct = (v: number) => f.pct(Math.abs(v));
  const signed = (v: number) => `${v >= 0 ? "+" : "−"}${f.pct(Math.abs(v))}`;
  const cropName = names.crop(crop).toLowerCase();

  const plan = planOf?.(crop) ?? null;
  const pv = plan?.price ?? null;
  const scale = plan?.scale ?? 1;
  // the farmer's own level: every t/ha of this tab follows it (county when not given)
  const scaled = (e: Estimate | null): Estimate | null => (e && scale !== 1 ? { ...e, p10: e.p10 * scale, p50: e.p50 * scale, p90: e.p90 * scale, point: e.point * scale, normal: e.normal * scale } : e);
  const calib = pack.meta.calibFrom;

  return (
    <div className="flex min-w-0 flex-col gap-4" data-tour="outlook">
      <Panel
        title={t("outlook.title")}
        sub={t("outlook.sub")}
        aside={crops.length > 1 ? <Segmented<CropId> label={t("outlook.crop_pick")} value={crop} onChange={setPick} options={crops.map((c) => ({ value: c, label: names.crop(c) }))} className="flex-wrap" /> : undefined}
      >
        <div className="flex flex-wrap items-center gap-3">
          <CropBadge crop={crop} size={44} />
          <p className="min-w-0 flex-1 text-sm">{scale !== 1 ? t("outlook.field_scaled", { pct: f.pct(scale) }) : fieldId ? t("outlook.field_hint") : names.crop(crop)}</p>
        </div>
        <p className="mt-2 text-xs text-fg-muted">
          {res.own
            ? t("outlook.source_own", { region, last: o.lastOfficialYear, through })
            : t("outlook.source_near", { region, km: Math.round(res.km), last: o.lastOfficialYear, through })}
          {calib && <> {t("outlook.calib_note", { from: calib.from, to: calib.to })}</>}
        </p>
      </Panel>

      <div className="grid grid-cols-1 gap-4 @3xl:grid-cols-2">
        <SeasonCard e={scaled(o.season)} t={t} t1={t1} pct={pct} signed={signed} />
        <NextCard e={scaled(o.next)} t={t} t1={t1} />
        {pv && plan?.net && (
          <Card icon={<CircleDollarSign />} title={t("outlook.money_title")}>
            <p className={cn("display text-3xl", plan.net.mid < 0 && "text-danger")}>{t("outlook.money_value", { v: f.money(plan.net.mid) })}</p>
            <p>{t("outlook.money_range", { lo: f.money(plan.net.lo), hi: f.money(plan.net.hi), crop: cropName, cost: f.money(plan.cost) })}</p>
            <p>{t("outlook.price_line", { crop: cropName, year: plan.year, mid: f.money(pv.mid), lo: f.money(pv.lo), hi: f.money(pv.hi) })}</p>
            {pv.now != null && pv.lastYear != null && (
              <p className="text-fg-muted">
                {Math.abs(pv.now) < 0.03
                  ? t("outlook.price_now_flat", { year: pv.lastYear })
                  : t(pv.now > 0 ? "outlook.price_now_up" : "outlook.price_now_down", { year: pv.lastYear, pct: pct(pv.now) })}
              </p>
            )}
            <p className="text-xs text-fg-muted">{t("outlook.money_note")}</p>
          </Card>
        )}
        <TrustCard season={o.season} next={o.next} t={t} pct={(v) => f.pct(v / 100)} />
      </div>

      <Panel title={t("outlook.chart_title")}>
        <OutlookChart o={o} t={t} />
        <p className="mt-3 text-xs text-fg-muted">{t("outlook.method")}</p>
      </Panel>
    </div>
  );
}

type T = ReturnType<typeof useT>;

function SeasonCard({ e, t, t1, pct, signed }: { e: Estimate | null; t: T; t1(v: number): string; pct(v: number): string; signed(v: number): string }) {
  if (!e) {
    return <Card icon={<Wheat />} title={t("outlook.season_title", { year: "" }).trim()}><p className="text-fg-muted">{t("outlook.season_none")}</p></Card>;
  }
  const { v, diff } = verdict(e);
  return (
    <Card
      icon={<Wheat />}
      title={t("outlook.season_title", { year: e.year })}
      sub={t(e.stage === "endOfSeason" ? "outlook.season_end" : "outlook.season_mid")}
      aside={<Chip className={TONE[v]}>{t(`outlook.v_${v}`, { d: signed(diff) })}</Chip>}
    >
      <p className="display text-3xl">{t("outlook.season_value", { v: t1(e.point) })}</p>
      <p>{t("outlook.season_range", { lo: t1(e.p10), hi: t1(e.p90) })}</p>
      <p>{t("outlook.season_normal", { n: t1(e.normal) })} {t("outlook.p_bad", { p: pct(e.pBad) })}</p>
      {e.stage === "endOfSeason" && <p className="text-xs text-fg-muted">{t("outlook.season_done")} {t("outlook.season_official", { year: e.year })}</p>}
    </Card>
  );
}

function NextCard({ e, t, t1 }: { e: Estimate | null; t: T; t1(v: number): string }) {
  if (!e) return null;
  return (
    <Card icon={<CalendarRange />} title={t("outlook.next_title", { year: e.year })}>
      <p className="display text-3xl">{t("outlook.next_value", { v: t1(e.point) })}</p>
      <p>{t("outlook.next_range", { lo: t1(e.p10), hi: t1(e.p90) })}</p>
      <p className="text-fg-muted">{t("outlook.next_honest")}</p>
      <p className="font-medium">{t("outlook.next_tip")}</p>
    </Card>
  );
}

function TrustCard({ season, next, t, pct }: { season: Estimate | null; next: Estimate | null; t: T; pct(v: number): string }) {
  const tr = season?.track ?? null;
  const level = trust(tr);
  const from = tr?.years[0]?.year ?? next?.track?.years[0]?.year;
  return (
    <Card icon={<ShieldCheck />} title={t("outlook.trust_title")} aside={tr ? <Chip className={TRUST_TONE[level]}>{t(`outlook.trust_${level}`)}</Chip> : undefined}>
      {tr && (
        <>
          <p>{t("outlook.trust_line", { from: from ?? "", hit: tr.inBand, n: tr.n })}</p>
          <p>{t("outlook.trust_miss", { miss: pct(tr.meanMissPct), trend: pct(tr.trendMissPct) })}</p>
          {tr.n < 8 && <p className="text-warn">{t("outlook.trust_few", { n: tr.n })}</p>}
        </>
      )}
      {next?.track && <p className="text-fg-muted">{t("outlook.trust_next", { miss: pct(next.track.meanMissPct) })}</p>}
    </Card>
  );
}

function OutlookChart({ o, t }: { o: CropOutlook; t: T }) {
  const years = o.history.map((h) => h.year);
  const extra: { year: number; e: Estimate; kind: "est" | "plan" }[] = [];
  if (o.season) extra.push({ year: o.season.year, e: o.season, kind: "est" });
  if (o.next) extra.push({ year: o.next.year, e: o.next, kind: "plan" });
  // years between the last official yield and the estimates (regions whose statistics stop early) stay empty
  const last = years[years.length - 1] ?? o.lastOfficialYear;
  const end = extra.length ? extra[extra.length - 1].year : last;
  const cats: number[] = [];
  for (let y = years[0] ?? last; y <= end; y++) cats.push(y);
  const at = (y: number) => cats.indexOf(y);
  const build = (k: Tokens) => {
    const bars = cats.map((y) => {
      const h = o.history.find((x) => x.year === y);
      if (!h) return null;
      return { value: h.yield, itemStyle: { color: h.yield < 0.85 * h.normal ? k.danger : k.data, borderRadius: [3, 3, 0, 0] } };
    });
    const normal = cats.map((y) => o.history.find((x) => x.year === y)?.normal ?? extra.find((x) => x.year === y)?.e.normal ?? null);
    const ranges = extra.map((x) => [at(x.year), x.e.p10, x.e.p90, x.e.point, x.kind === "est" ? 1 : 0]);
    return {
      grid: { left: 8, right: 8, top: 16, bottom: 8, containLabel: true },
      tooltip: { trigger: "axis", ...tooltipStyle(k) },
      xAxis: { type: "category", data: cats.map(String), ...baseAxis(k) },
      yAxis: { type: "value", name: "t/ha", nameTextStyle: { color: k.muted, fontSize: 11 }, ...baseAxis(k) },
      series: [
        { name: t("outlook.chart_official"), type: "bar", data: bars, barMaxWidth: 18 },
        { name: t("outlook.chart_normal"), type: "line", data: normal, symbol: "none", connectNulls: true, lineStyle: { color: k.muted, type: "dashed", width: 1.5 } },
        {
          name: t("outlook.chart_plan"), type: "custom", data: ranges, z: 5,
          renderItem: (_p: unknown, api: { value(i: number): number; coord(v: number[]): number[]; size(v: number[]): number[] }) => {
            const x = api.value(0);
            const lo = api.coord([x, api.value(1)]);
            const hi = api.coord([x, api.value(2)]);
            const mid = api.coord([x, api.value(3)]);
            const w = api.size([1, 0])[0] * 0.45;
            const est = api.value(4) === 1;
            const color = est ? k.primary : k.warn;
            return {
              type: "group",
              children: [
                { type: "rect", shape: { x: lo[0] - w / 2, y: hi[1], width: w, height: lo[1] - hi[1], r: 3 }, style: { fill: color, opacity: 0.3, stroke: color, lineWidth: 1 } },
                { type: "line", shape: { x1: lo[0] - w / 2, y1: mid[1], x2: lo[0] + w / 2, y2: mid[1] }, style: { stroke: color, lineWidth: 3 } },
              ],
            };
          },
          tooltip: { valueFormatter: () => "" },
        },
      ],
    };
  };
  return (
    <div>
      <EChart build={build} label={t("outlook.chart_aria")} className="h-64 w-full" deps={[o, t]} />
      <ul className="mt-2 flex flex-wrap gap-x-4 gap-y-1 text-xs text-fg-muted">
        <li className="flex items-center gap-1.5"><span className="size-2.5 rounded-sm bg-data" aria-hidden />{t("outlook.chart_official")}</li>
        <li className="flex items-center gap-1.5"><span className="size-2.5 rounded-sm bg-danger" aria-hidden />{t("outlook.chart_bad")}</li>
        <li className="flex items-center gap-1.5"><span className="h-0 w-4 border-t-2 border-dashed border-fg-muted" aria-hidden />{t("outlook.chart_normal")}</li>
        {o.season && <li className="flex items-center gap-1.5"><span className="size-2.5 rounded-sm bg-primary/40" aria-hidden />{t("outlook.chart_est")} {o.season.year}</li>}
        {o.next && <li className="flex items-center gap-1.5"><span className="size-2.5 rounded-sm bg-warn/40" aria-hidden />{t("outlook.chart_plan")} {o.next.year}</li>}
      </ul>
    </div>
  );
}
