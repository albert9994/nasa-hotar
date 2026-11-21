"use client";
// Futures to 2050: Monte Carlo fan chart, P(bad year), VaR/CVaR, probability of ruin, margin year range,
// head-to-head with the first recommendation (same futures), bad-year attribution, climate-model risk and the
// optional farm finance & policy inputs (insurance, subsidy, credit, debt, living costs, technology trend).
import { NumberInput } from "@/components/ui/number-input";
import { useEffect, useRef, useState } from "react";
import { RefreshCw, X } from "lucide-react";
import { EngineCancelledError, getEngine, type PortfolioResult, type QuantResult, type Rotation } from "@/lib/engine";
import { NATIVE_QUANT_PATHS } from "@/lib/engine/tauri";
import { useCurrency, useT } from "@/lib/i18n";
import { useApp } from "@/lib/store/app";
import { useAnalysis, type Finance, type Ssp } from "@/lib/store/analysis";
import { Button } from "@/components/ui/button";
import { PanelBoundary } from "@/components/ui/panel-boundary";
import { EChart, baseAxis, tooltipStyle } from "./echart";
import { fromUsd, toUsd } from "./fmt";
import { useF, useNames } from "./hooks";
import { pickKey } from "./numbers";
import { isMockDerived } from "./provenance";
import { Segmented } from "./segmented";
import { Hint, Panel, Skeleton, Spinner, Stat } from "./ui";

export const PATHS = 1000;
const FROM = 2026, TO = 2050;
/** Fixed seed: common random numbers across runs, so numbers move only when the inputs do. */
const SEED = 20260;

/** Paths the engine actually runs (the native desktop engine raises the floor). */
export function effectivePaths(): number {
  return getEngine().kind === "native" ? Math.max(PATHS, NATIVE_QUANT_PATHS) : PATHS;
}

const sameRotation = (a: Rotation, b: Rotation) =>
  a.length === b.length && a.every((s, i) => s.crop === b[i].crop && !!s.cover === !!b[i].cover);

const isCancelled = (e: unknown) => e instanceof EngineCancelledError || (e instanceof Error && e.name === "EngineCancelledError");
const GROUP_QUANT = "futures-quant", GROUP_PORTFOLIO = "futures-portfolio";

/** One finished run, tagged with the request it answers. Rendered only for the same farm handle; `sig` says whether it is current. */
interface QuantData {
  sig: string; handle: string;
  res: QuantResult | null; alt: { q: QuantResult; label: string } | null;
  portfolio: PortfolioResult | null; portfolioFailed: boolean;
  /** engine labels of the rotations the roadmap can switch to (index 1.. of the request) */
  targets: string[];
}

/** Runs quantSimulate in the engine (worker/WASM/native) with a loading state; debounced; stale runs are dropped and queued
 *  ones are cancelled (the worker client keeps one running + one pending call per group). Results are keyed by the request
 *  signature, so a late answer can never render under newer inputs, and never under another farm.
 *  With `compare` on, the first recommendation runs on the same worlds (common random numbers). */
export function useQuant() {
  const handle = useApp((s) => s.handle);
  const rotation = useApp((s) => s.rotation);
  const picks = useApp((s) => s.picks);
  const opts = useApp((s) => s.opts);
  const pack = useApp((s) => s.pack);
  const { ssp, cashReserve, finance, compare } = useAnalysis();
  const [data, setData] = useState<QuantData | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  const run = useRef(0);
  // with "compare" on: the distinct recommendations (at most 2) run on the same futures; the first is the overlay,
  // all of them are the switch targets of the adaptation roadmap
  const alts = compare ? picks.filter((p) => !sameRotation(p.rot, rotation)).slice(0, 2) : [];
  const altKey = alts.map((p) => p.label + JSON.stringify(p.rot)).join("|");
  const sig = JSON.stringify([handle, rotation, altKey, opts, ssp, cashReserve, finance, pack?.meta.cropPool ?? []]);
  const sigRef = useRef(sig);
  sigRef.current = sig;
  useEffect(() => {
    if (!handle || !rotation.length) return;
    const my = ++run.current;
    const mySig = sig;
    setBusy(true); setError(null);
    const rots = [rotation, ...alts.map((p) => p.rot)];
    const qp = {
      paths: PATHS, fromYear: FROM, toYear: TO, ssp, cashReserve, seed: SEED,
      debtService: finance.debtService, livingCost: finance.livingCost, creditLimit: finance.creditLimit,
      insuranceCoverage: finance.insuranceCoverage, subsidyUsdHa: finance.subsidyUsdHa,
      landRentUsdHa: finance.landRentUsdHa, forwardShare: finance.forwardShare, techTrendYr: finance.techTrendYr,
      adapt: alts.length > 0,
    };
    const pool = pack?.meta.cropPool ?? [];
    const timer = setTimeout(() => {
      const eng = getEngine();
      const current = () => my === run.current && mySig === sigRef.current;
      Promise.all([
        eng.quantSimulate(handle, rots, opts, qp, undefined, { group: GROUP_QUANT }),
        eng.optimizePortfolio
          ? eng.optimizePortfolio(handle, pool, opts, qp, undefined, undefined, { group: GROUP_PORTFOLIO })
              .then((p) => ({ p, failed: false }), (e) => { if (isCancelled(e)) throw e; console.warn("optimizePortfolio failed", e); return { p: null, failed: true }; })
          : Promise.resolve({ p: null, failed: false }),
      ])
        .then(([r, port]) => {
          if (!current()) return;
          setData({
            sig: mySig, handle,
            res: r[0] ?? null, alt: alts[0] && r[1] ? { q: r[1], label: alts[0].label } : null,
            portfolio: port.p, portfolioFailed: port.failed, targets: alts.map((p) => p.label),
          });
          setBusy(false);
        })
        .catch((e) => {
          if (isCancelled(e)) return; // superseded by a newer run, which owns the busy state
          console.warn("quantSimulate failed", e);
          if (current()) { setError(e instanceof Error ? e.message : String(e)); setBusy(false); }
        });
    }, 400);
    return () => clearTimeout(timer);
    // `nonce` re-runs the same seed (a retry), it does not reshuffle the futures
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [handle, rotation, opts, ssp, cashReserve, finance, altKey, nonce]);
  // leaving the tab: drop the answer in flight and any call still queued in the worker
  useEffect(() => () => { run.current++; getEngine().cancelRuns?.(GROUP_QUANT); getEngine().cancelRuns?.(GROUP_PORTFOLIO); }, []);
  /** Stop waiting for the current run: its answer is dropped and a queued call never starts (a running WASM call finishes, unseen). */
  const cancel = () => {
    run.current++;
    getEngine().cancelRuns?.(GROUP_QUANT); getEngine().cancelRuns?.(GROUP_PORTFOLIO);
    setBusy(false);
  };
  // never show another farm's numbers (the previous result of the same farm stays, dimmed, while a new run is on its way)
  const shown = data && data.handle === handle ? data : null;
  return {
    res: shown?.res ?? null, alt: shown?.alt ?? null, portfolio: shown?.portfolio ?? null, portfolioFailed: shown?.portfolioFailed ?? false,
    targets: shown?.targets ?? [], busy, error, stale: !!shown && shown.sig !== sig, cancel,
    rerun: () => setNonce((n) => n + 1),
  };
}

/** "When should I switch?": the best policy on the same futures, its gain over keeping, the switch-year curve. */
function RoadmapPanel({ q, targets }: { q: QuantResult; targets: string[] }) {
  const t = useT();
  const f = useF();
  const plan = q.adaptation;
  if (!plan) return null;
  const name = (i: number | null) => (i != null && targets[i - 1] ? t(`analysis.pick_${pickKey(targets[i - 1])}`) : "");
  const b = plan.best;
  // only the trigger rules switch in some futures and not others
  const adaptive = b.kind === "switchWhenCash" || b.kind === "switchAfterBadYears";
  const when = adaptive && b.medianSwitchYear != null && b.pSwitch > 0
    ? t("analysis.road_when", { share: f.pct(b.pSwitch), year: b.medianSwitchYear }) : "";
  const headline = (() => {
    switch (b.kind) {
      case "keep": return t("analysis.road_keep");
      case "static": return t("analysis.road_static", { name: name(b.target) });
      case "switchAt": return t("analysis.road_at", { name: name(b.target), year: b.param ?? "" , before: (b.param ?? 1) - 1 });
      case "switchWhenCash": return t("analysis.road_cash", { name: name(b.target), cash: f.money(b.param ?? 0) });
      default: return t("analysis.road_bad", { name: name(b.target), k: b.param ?? 2 });
    }
  })();
  const k = plan.keep;
  const curve = plan.switchYearCurve;
  return (
    <Panel title={<span className="flex items-center gap-1">{t("analysis.road_title")}<Hint text={t("analysis.gl_road", { lam: f.pct(plan.riskAversion), cost: f.money(plan.switchCost) })} /></span>}>
      <p className="text-lg font-medium">{headline}</p>
      {when && <p className="mt-1 text-sm text-fg-muted">{when}</p>}
      <dl className="mt-3 grid grid-cols-2 gap-x-4 gap-y-3 @md:grid-cols-4">
        <Stat label={t("analysis.cmp_mean")} value={f.signedMoney(b.meanAnnual - k.meanAnnual)} tone={b.meanAnnual >= k.meanAnnual ? "ok" : "danger"} sub={f.money(b.meanAnnual)} />
        <Stat label={t("analysis.cmp_cvar")} value={f.signedMoney(b.cvar95 - k.cvar95)} tone={b.cvar95 >= k.cvar95 ? "ok" : "danger"} sub={f.money(b.cvar95)} />
        <Stat label={t("analysis.cmp_ruin")} value={`${b.pRuin - k.pRuin > 0 ? "+" : ""}${f.pct(b.pRuin - k.pRuin, 1)}`} tone={b.pRuin <= k.pRuin ? "ok" : "danger"} sub={f.pct(b.pRuin, 1)} />
        <Stat label={t("analysis.road_flex")} hint={t("analysis.gl_flex")} value={f.money(plan.valueOfFlexibility)} />
      </dl>
      {curve.length > 1 && (
        <EChart
          className="mt-3 h-40" label={t("analysis.road_curve")} deps={[curve, f.locale, f.currency]}
          build={(kk) => ({
            animationDuration: 400,
            grid: { left: 8, right: 14, top: 18, bottom: 8, containLabel: true },
            tooltip: { trigger: "axis", ...tooltipStyle(kk), formatter: (p: unknown) => { const i = (p as { dataIndex: number }[])[0].dataIndex; return `${t("analysis.road_curve_tip", { year: curve[i][0] })}<br/>${f.money(curve[i][1])}`; } },
            xAxis: { type: "category", data: curve.map((c) => String(c[0])), ...baseAxis(kk), splitLine: { show: false } },
            yAxis: { type: "value", scale: true, ...baseAxis(kk), axisLine: { show: false }, axisLabel: { color: kk.muted, fontSize: 11, formatter: (v: number) => f.money(v) } },
            series: [{
              type: "line", data: curve.map((c) => c[1]), showSymbol: true, symbolSize: 5, lineStyle: { color: kk.leaf, width: 2 }, itemStyle: { color: kk.leaf },
              markLine: { silent: true, symbol: "none", lineStyle: { color: kk.fg, type: "dashed", width: 1 }, label: { formatter: t("analysis.road_keep_line"), color: kk.muted, fontSize: 11, position: "insideEndTop" }, data: [{ yAxis: k.objective }] },
            }],
          })}
        />
      )}
      <p className="mt-2 text-xs text-fg-muted">{t("analysis.road_note")}</p>
    </Panel>
  );
}

function FanChart({ q, failNet, alt }: { q: QuantResult; failNet: number; alt?: { q: QuantResult; name: string } | null }) {
  const t = useT();
  const f = useF();
  const iqr = q.incomeIqr;
  return (
    <EChart
      className="h-72" label={t("analysis.fan_aria")} deps={[q, failNet, alt, f.locale, f.currency]}
      build={(k) => ({
        animationDuration: 500,
        grid: { left: 8, right: 14, top: 20, bottom: 8, containLabel: true },
        tooltip: {
          trigger: "axis", ...tooltipStyle(k),
          formatter: (p: unknown) => {
            const i = (p as { dataIndex: number }[])[0].dataIndex;
            const mid = iqr ? `<br/>${t("analysis.fan_iqr")}: ${f.money(iqr.p25[i])} – ${f.money(iqr.p75[i])}` : "";
            const other = alt ? `<br/>${alt.name}: ${f.money(alt.q.income.p50[i])}` : "";
            return `<b>${q.years[i]}</b><br/>${t("analysis.fan_p50")}: ${f.money(q.income.p50[i])}${mid}<br/>${f.money(q.income.p10[i])} – ${f.money(q.income.p90[i])}${other}`;
          },
        },
        xAxis: { type: "category", data: q.years.map(String), boundaryGap: false, ...baseAxis(k), splitLine: { show: false } },
        yAxis: { type: "value", ...baseAxis(k), axisLine: { show: false }, axisLabel: { color: k.muted, fontSize: 11, formatter: (v: number) => f.money(v) } },
        series: [
          {
            type: "custom", silent: true, z: 1, data: [0],
            renderItem: (_p: unknown, api: { coord(v: number[]): number[] }) => {
              const up = q.years.map((_, i) => api.coord([i, q.income.p90[i]]));
              const down = q.years.map((_, i) => api.coord([i, q.income.p10[i]])).reverse();
              return { type: "polygon", shape: { points: [...up, ...down] }, style: { fill: k.dataSoft, stroke: "none" } };
            },
          },
          ...(iqr ? [{
            type: "custom", silent: true, z: 1, data: [0],
            renderItem: (_p: unknown, api: { coord(v: number[]): number[] }) => {
              const up = q.years.map((_, i) => api.coord([i, iqr.p75[i]]));
              const down = q.years.map((_, i) => api.coord([i, iqr.p25[i]])).reverse();
              return { type: "polygon", shape: { points: [...up, ...down] }, style: { fill: k.data, opacity: 0.22, stroke: "none" } };
            },
          }] : []),
          ...(alt ? [{ type: "line", name: "alt", data: alt.q.income.p50, showSymbol: false, lineStyle: { color: k.leaf, width: 2, type: "dashed" }, z: 4 }] : []),
          { type: "line", name: "p90", data: q.income.p90, showSymbol: false, lineStyle: { color: k.data, width: 1, opacity: 0.45 }, z: 2 },
          { type: "line", name: "p10", data: q.income.p10, showSymbol: false, lineStyle: { color: k.data, width: 1, opacity: 0.45 }, z: 2 },
          {
            type: "line", name: "p50", data: q.income.p50, showSymbol: false, lineStyle: { color: k.data, width: 2.5 }, z: 3,
            markLine: { silent: true, symbol: "none", lineStyle: { color: k.heat, type: "dashed", width: 1.2 }, label: { formatter: t("analysis.fan_bad_line"), color: k.heat, fontSize: 11, position: "insideStartTop", backgroundColor: k.surface, padding: [2, 6], borderRadius: 4 }, data: [{ yAxis: failNet }] },
          },
        ],
      })}
    />
  );
}

function PBadChart({ q, failShare }: { q: QuantResult; failShare: number }) {
  const t = useT();
  const f = useF();
  return (
    <EChart
      className="h-44" label={t("analysis.pbad_aria")} deps={[q, failShare, f.locale]}
      build={(k) => ({
        animationDuration: 500,
        grid: { left: 8, right: 14, top: 14, bottom: 8, containLabel: true },
        tooltip: { trigger: "axis", ...tooltipStyle(k), formatter: (p: unknown) => { const i = (p as { dataIndex: number }[])[0].dataIndex; return `<b>${q.years[i]}</b><br/>${f.pct(q.pBadYear[i])}`; } },
        xAxis: { type: "category", data: q.years.map(String), ...baseAxis(k), splitLine: { show: false } },
        yAxis: { type: "value", min: 0, max: 1, ...baseAxis(k), axisLine: { show: false }, axisLabel: { color: k.muted, fontSize: 11, formatter: (v: number) => f.pct(v) } },
        series: [{
          type: "bar", barMaxWidth: 16, data: q.pBadYear.map((v) => ({ value: v, itemStyle: { color: v > failShare ? k.heat : k.leaf, borderRadius: [3, 3, 0, 0] } })),
          markLine: { silent: true, symbol: "none", lineStyle: { color: k.fg, type: "dashed", width: 1 }, label: { show: false }, data: [{ yAxis: failShare }] },
        }],
      })}
    />
  );
}

/** Range bar from FROM to TO with the p10-p90 span and the median dot. */
function MarginYearBar({ my }: { my: QuantResult["marginYear"] }) {
  const t = useT();
  const span = TO - FROM;
  const pos = (y: number | null) => (y == null ? 100 : Math.max(0, Math.min(100, ((y - FROM) / span) * 100)));
  const a = pos(my.p10), b = pos(my.p90);
  return (
    <div className="mt-3">
      <div className="relative h-3 rounded-full bg-surface-2" role="img" aria-label={t("analysis.kpi_my")}>
        <span className="absolute inset-y-0 rounded-full bg-warn/40" style={{ left: `${a}%`, width: `${Math.max(2, b - a)}%` }} />
        {my.p50 != null && <span className="absolute top-1/2 size-4 -translate-x-1/2 -translate-y-1/2 rounded-full border-2 border-surface bg-warn" style={{ left: `${pos(my.p50)}%` }} />}
      </div>
      <div className="num mt-1 flex justify-between text-[11px] text-fg-muted"><span>{FROM}</span><span>{TO}</span></div>
    </div>
  );
}

/** Head-to-head on the same futures: deltas of the recommendation against the current rotation. */
function ComparePanel({ q, alt, name }: { q: QuantResult; alt: QuantResult; name: string }) {
  const t = useT();
  const f = useF();
  const d = (a: number, b: number) => (b - a >= 0 ? "ok" : "danger") as "ok" | "danger";
  const ruinTone = alt.pRuin <= q.pRuin ? "ok" : "danger";
  return (
    <Panel title={t("analysis.cmp_title", { label: name })} sub={t("analysis.cmp_note", { paths: f.num(effectivePaths()) })}>
      <dl className="grid grid-cols-3 gap-x-4 gap-y-3">
        <Stat label={t("analysis.cmp_mean")} value={f.signedMoney(alt.meanAnnual - q.meanAnnual)} tone={d(q.meanAnnual, alt.meanAnnual)} sub={f.money(alt.meanAnnual)} />
        <Stat label={t("analysis.cmp_cvar")} hint={t("analysis.gl_cvar")} value={f.signedMoney(alt.cvar95 - q.cvar95)} tone={d(q.cvar95, alt.cvar95)} sub={f.money(alt.cvar95)} />
        <Stat label={t("analysis.cmp_ruin")} hint={t("glossary.ruin")} value={`${alt.pRuin - q.pRuin > 0 ? "+" : ""}${f.pct(alt.pRuin - q.pRuin, 1)}`} tone={ruinTone} sub={f.pct(alt.pRuin, 1)} />
      </dl>
    </Panel>
  );
}

/** Where the worst 5 % of path-years come from (exact Shapley split). */
function AttributionPanel({ q }: { q: QuantResult }) {
  const t = useT();
  const f = useF();
  const a = q.riskAttribution;
  if (!a) return null;
  const max = Math.max(...a.channels.map((c) => Math.abs(c.share)), 0.01);
  return (
    <Panel title={<span className="flex items-center gap-1">{t("analysis.attr_title")}<Hint text={t("analysis.gl_attr")} /></span>}
      sub={t("analysis.attr_sub", { gap: f.money(a.mean - a.tailMean) })}>
      <ul className="flex flex-col gap-2.5">
        {[...a.channels].sort((x, y) => y.share - x.share).map((c) => (
          <li key={c.id} className="grid grid-cols-[minmax(0,11rem)_minmax(0,1fr)_auto] items-center gap-3 text-sm">
            <span className={c.id === a.topDriver ? "font-medium" : "text-fg-muted"}>{t(`analysis.attr_${c.id}`)}</span>
            <span className="relative h-2.5 rounded-full bg-surface-2" aria-hidden>
              <span className={`absolute inset-y-0 left-0 rounded-full ${c.share >= 0 ? "bg-heat" : "bg-leaf"}`} style={{ width: `${(Math.abs(c.share) / max) * 100}%` }} />
            </span>
            <span className="num text-right text-xs text-fg-muted">
              {c.share >= 0 ? f.pct(c.share) : t("analysis.attr_cushion")} · {f.signedMoney(c.usdHa)}
            </span>
          </li>
        ))}
      </ul>
    </Panel>
  );
}

/** Per-CMIP6-model risk and the worst-model bound. */
function ModelsPanel({ q }: { q: QuantResult }) {
  const t = useT();
  const f = useF();
  if (!q.byModel?.length) return null;
  const rows = [...q.byModel].sort((a, b) => a.cvar95 - b.cvar95);
  return (
    <Panel title={<span className="flex items-center gap-1">{t("analysis.gcm_title")}<Hint text={t("analysis.gl_gcm")} /></span>} sub={t("analysis.gcm_sub")}>
      {q.robust && (
        <dl className="mb-3 grid grid-cols-2 gap-x-4">
          <Stat label={t("analysis.gcm_worst")} value={f.money(q.robust.worstCvar95)} sub={q.robust.worstModel} tone={q.robust.worstCvar95 < 0 ? "danger" : undefined} />
          <Stat label={t("analysis.gcm_ambiguity")} value={f.signedMoney(q.robust.ambiguity)} />
        </dl>
      )}
      <table className="w-full text-xs">
        <tbody>
          {rows.map((m) => (
            <tr key={m.model} className="border-t border-line">
              <td className="py-1.5 pr-2">{m.model}</td>
              <td className="num py-1.5 pr-2 text-fg-muted">{f.warm(m.meanDtEnd)}</td>
              <td className="num py-1.5 pr-2 text-fg-muted">{t("analysis.gcm_weight")} {f.pct(m.weight)}</td>
              <td className="num py-1.5 text-right">{f.money(m.cvar95)}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </Panel>
  );
}

/** Optional finance & policy inputs (all zero = the farm on its own). */
function FinancePanel({ q }: { q: QuantResult | null }) {
  const t = useT();
  const f = useF();
  const currency = useCurrency((s) => s.currency);
  const { finance, setFinance } = useAnalysis();
  const money = (key: keyof Finance, label: string, hint?: string) => (
    <label className="flex flex-col gap-1 text-xs text-fg-muted">
      <span className="flex items-center gap-1">{label} ({currency}/ha)
        {hint && <Hint text={hint} />}</span>
      <NumberInput min={0} className="w-36" value={fromUsd(currency, finance[key])} suffix={currency}
        onValueChange={(v) => setFinance({ [key]: Math.max(0, toUsd(currency, v ?? 0)) })} />
    </label>
  );
  const ins = q?.insurance;
  return (
    <Panel>
      <details open={Object.values(finance).some((v) => v > 0)}>
        <summary className="cursor-pointer select-none">
          <span className="display text-xl">{t("analysis.fin_title")}</span>
          <span className="ml-2 text-sm text-fg-muted">{t("analysis.fin_sub")}</span>
        </summary>
        <div className="mt-4 flex flex-wrap items-end gap-x-6 gap-y-3">
          <div>
            <p className="mb-1 flex items-center gap-1 text-xs text-fg-muted">{t("analysis.fin_ins")}<Hint text={t("analysis.gl_ins")} /></p>
            <Segmented<number> label={t("analysis.fin_ins")} value={finance.insuranceCoverage} onChange={(v) => setFinance({ insuranceCoverage: v })}
              options={[{ value: 0, label: t("analysis.fin_ins_off") }, { value: 0.65, label: "65 %" }, { value: 0.75, label: "75 %" }, { value: 0.85, label: "85 %" }]} />
          </div>
          <div>
            <p className="mb-1 flex items-center gap-1 text-xs text-fg-muted">{t("analysis.fin_fwd")}<Hint text={t("analysis.gl_fwd")} /></p>
            <Segmented<number> label={t("analysis.fin_fwd")} value={finance.forwardShare} onChange={(v) => setFinance({ forwardShare: v })}
              options={[{ value: 0, label: t("analysis.fin_fwd_off") }, { value: 0.25, label: "25 %" }, { value: 0.5, label: "50 %" }]} />
          </div>
          <div>
            <p className="mb-1 flex items-center gap-1 text-xs text-fg-muted">{t("analysis.fin_tech")}<Hint text={t("analysis.gl_tech")} /></p>
            <Segmented<number> label={t("analysis.fin_tech")} value={finance.techTrendYr} onChange={(v) => setFinance({ techTrendYr: v })}
              options={[{ value: 0, label: t("analysis.fin_tech_off") }, { value: 0.005, label: t("analysis.fin_tech_rate", { pct: f.num(0.5, 1) }) }, { value: 0.01, label: t("analysis.fin_tech_rate", { pct: f.num(1) }) }]} />
          </div>
          {money("subsidyUsdHa", t("analysis.fin_subsidy"))}
          {money("landRentUsdHa", t("analysis.fin_rent"), t("analysis.gl_rent"))}
          {money("creditLimit", t("analysis.fin_credit"), t("analysis.gl_credit"))}
          {money("debtService", t("analysis.fin_debt"))}
          {money("livingCost", t("analysis.fin_living"))}
        </div>
        {ins && (
          <p className="mt-3 text-sm text-fg-muted">
            {t("analysis.fin_ins_line", { premium: f.money(ins.farmerPremium), payout: f.money(ins.meanIndemnity), claims: f.pct(ins.pClaim) })}
          </p>
        )}
      </details>
    </Panel>
  );
}

/** Lender / agri-bank stress test: 1-in-100-yr PML (CVaR99), PD term structure (5y / 10y / horizon), and DSCR quantiles. */
function CreditPanel({ q }: { q: QuantResult }) {
  const t = useT();
  const f = useF();
  const cr = q.credit;
  if (q.cvar99 == null && !cr) return null;
  return (
    <Panel title={<span className="flex items-center gap-1">{t("analysis.credit_title")}<Hint text={t("analysis.gl_pml")} /></span>} sub={t("analysis.credit_sub")}>
      <dl className="grid grid-cols-2 gap-x-4 gap-y-3">
        {q.cvar99 != null && (
          <Stat label={t("analysis.credit_pml")} hint={t("analysis.gl_pml")} value={f.money(q.cvar99)} tone={q.cvar99 < 0 ? "danger" : undefined} />
        )}
        {q.var99 != null && (
          <Stat label={t("analysis.credit_var99")} value={f.money(q.var99)} tone={q.var99 < 0 ? "danger" : undefined} />
        )}
        {cr && (
          <>
            <Stat label={t("analysis.credit_pd5")} value={f.pct(cr.pd5y, cr.pd5y > 0 && cr.pd5y < 0.1 ? 1 : 0)} tone={cr.pd5y > 0.1 ? "danger" : cr.pd5y > 0.02 ? "warn" : "ok"} />
            <Stat label={t("analysis.credit_pd10")} value={f.pct(cr.pd10y, cr.pd10y > 0 && cr.pd10y < 0.1 ? 1 : 0)} tone={cr.pd10y > 0.15 ? "danger" : cr.pd10y > 0.04 ? "warn" : "ok"} />
            {cr.dscrP10 != null && (
              <Stat label={t("analysis.credit_dscr10")} hint={t("analysis.gl_dscr")} value={`${f.num(cr.dscrP10, 2)}×`} tone={cr.dscrP10 < 1.0 ? "danger" : cr.dscrP10 < 1.25 ? "warn" : "ok"} />
            )}
            {cr.dscrP50 != null && (
              <Stat label={t("analysis.credit_dscr50")} hint={t("analysis.gl_dscr")} value={`${f.num(cr.dscrP50, 2)}×`} tone={cr.dscrP50 < 1.25 ? "warn" : "ok"} />
            )}
          </>
        )}
      </dl>
    </Panel>
  );
}

/** Mean–CVaR (projected supergradient) acreage portfolio split across the farm's candidate crop pool. */
function PortfolioPanel({ p }: { p: PortfolioResult | null }) {
  const t = useT();
  const f = useF();
  const names = useNames();
  if (!p || !p.allocations.length) return null;
  const active = p.allocations.filter((a) => a.share >= 0.01);
  const gain = p.optimal.cvar95 - p.equalWeight.cvar95;
  return (
    <Panel title={<span className="flex items-center gap-1">{t("analysis.port_title")}<Hint text={t("analysis.gl_port")} /></span>} sub={t("analysis.port_sub")}>
      <dl className="mb-3 grid grid-cols-3 gap-x-3 gap-y-2">
        <Stat label={t("analysis.port_mean")} value={f.money(p.optimal.meanAnnual)} />
        <Stat label={t("analysis.port_cvar")} value={f.money(p.optimal.cvar95)} tone={p.optimal.cvar95 < 0 ? "danger" : "ok"} />
        <Stat label={t("analysis.port_gain")} value={f.signedMoney(gain)} tone={gain >= 0 ? "ok" : undefined} />
      </dl>
      <ul className="flex flex-col gap-2">
        {active.map((a) => (
          <li key={a.crop} className="grid grid-cols-[minmax(0,7.5rem)_minmax(0,1fr)_auto] items-center gap-2.5 text-xs">
            <span className="truncate font-medium">{names.crop(a.crop)}</span>
            <span className="relative h-2.5 rounded-full bg-surface-2" aria-hidden>
              <span className="absolute inset-y-0 left-0 rounded-full bg-leaf" style={{ width: `${Math.min(100, a.share * 100)}%` }} />
            </span>
            <span className="num text-right text-fg-muted">
              {f.pct(a.share, 0)} <span className="text-[11px] opacity-75">({t("analysis.port_cap", { cap: f.pct(a.maxShare, 0) })})</span>
            </span>
          </li>
        ))}
      </ul>
    </Panel>
  );
}

export function FuturesTab() {
  const t = useT();
  const f = useF();
  const currency = useCurrency((s) => s.currency);
  const failNet = useApp((s) => s.opts.failNet);
  const failShare = useApp((s) => s.opts.failShare);
  const picks = useApp((s) => s.picks);
  const { ssp, setSsp, cashReserve, setCashReserve, compare, setCompare } = useAnalysis();
  const { res: q, alt, portfolio, portfolioFailed, targets, busy, error, rerun, cancel } = useQuant();
  const mock = isMockDerived(getEngine().kind, q, portfolio);
  const paths = effectivePaths();
  const altName = alt ? t(`analysis.pick_${pickKey(alt.label)}`) : "";
  const rotation = useApp((s) => s.rotation);
  const comparable = picks.find((p) => !sameRotation(p.rot, rotation));
  const firstPickName = comparable ? t(`analysis.pick_${pickKey(comparable.label)}`) : "";

  const mySentence = !q ? "" : q.marginYear.p50 != null
    ? t("analysis.my_sentence", { p10: q.marginYear.p10 ?? t("analysis.my_beyond"), p50: q.marginYear.p50, p90: q.marginYear.p90 ?? t("analysis.my_beyond") })
    : t("analysis.my_sentence_late");

  return (
    <div className="flex flex-col gap-4">
      <Panel title={t("analysis.fut_title")} sub={t("analysis.fut_intro", { paths: f.num(paths) })} tour="futures-controls"
        aside={busy
          ? <Button variant="outline" size="sm" onClick={cancel}><X className="size-3.5" aria-hidden />{t("analysis.fut_cancel")}</Button>
          : <Button variant="outline" size="sm" onClick={rerun}><RefreshCw className="size-3.5" aria-hidden />{t("analysis.fut_run")}</Button>}>
        <div className="flex flex-wrap items-end gap-x-6 gap-y-3">
          <div>
            <p className="mb-1 flex items-center gap-1 text-xs text-fg-muted">{t("analysis.fut_scenario")}<Hint text={t("analysis.gl_ssp")} /></p>
            <Segmented<Ssp> label={t("analysis.fut_scenario")} value={ssp} onChange={setSsp} options={[{ value: "ssp245", label: t("analysis.ssp_245") }, { value: "ssp585", label: t("analysis.ssp_585") }]} />
          </div>
          <label className="flex flex-col gap-1 text-xs text-fg-muted">
            <span className="flex items-center gap-1">{t("analysis.fut_reserve")} ({currency}/ha)<Hint text={t("glossary.ruin")} /></span>
            <NumberInput min={0} className="w-36" value={fromUsd(currency, cashReserve)} suffix={currency} onValueChange={(v) => setCashReserve(toUsd(currency, v ?? 0))} />
          </label>
          {comparable && (
            <label className="flex items-center gap-2 text-sm">
              <input type="checkbox" className="size-4 accent-[var(--primary)]" checked={compare} onChange={(e) => setCompare(e.target.checked)} />
              {t("analysis.cmp_toggle", { label: firstPickName })}
            </label>
          )}
          {q?.mcSe && (
            <span className="flex items-center gap-1 rounded-full bg-surface-2 px-3 py-1 text-xs text-fg-muted">
              <span className="num">{t("analysis.fut_precision", { se: f.money(q.mcSe.meanAnnual) })}</span><Hint text={t("analysis.gl_precision")} />
            </span>
          )}
          {mock && <p className="rounded-full bg-warn-soft px-3 py-1 text-xs text-warn">{t("analysis.fut_mock")}</p>}
        </div>
        {busy && <div className="mt-3"><Spinner label={t("analysis.fut_running", { paths: f.num(paths) })} /></div>}
        {error && <p role="alert" className="mt-3 text-sm text-danger">{t("analysis.fut_error")} <span className="text-xs text-fg-muted">{error}</span></p>}
      </Panel>

      <FinancePanel q={q} />

      {!q ? (
        <div className="grid gap-4 @3xl:grid-cols-2"><Skeleton className="h-80" /><Skeleton className="h-80" /></div>
      ) : (
        <div className={busy ? "pointer-events-none opacity-60 transition-opacity" : "transition-opacity"} aria-busy={busy}>
          <div className="grid grid-cols-1 gap-4 @4xl:grid-cols-[minmax(0,1fr)_minmax(0,22rem)]">
            <div className="flex min-w-0 flex-col gap-4">
              <Panel title={t("analysis.fan_title", { paths: f.num(paths) })} tour="fan-chart"
                aside={<span className="flex flex-wrap items-center gap-3 text-xs text-fg-muted">
                  <span className="flex items-center gap-1"><i className="h-0.5 w-4 bg-data" />{t("analysis.fan_p50")}<Hint text={t("analysis.gl_median")} /></span>
                  {q.incomeIqr && <span className="flex items-center gap-1"><i className="size-3 rounded-sm bg-data/40" />{t("analysis.fan_iqr")}<Hint text={t("analysis.gl_iqr")} /></span>}
                  <span className="flex items-center gap-1"><i className="size-3 rounded-sm bg-data-soft" />{t("analysis.fan_band")}<Hint text={t("analysis.gl_p10p90")} /></span>
                  {alt && <span className="flex items-center gap-1"><i className="h-0.5 w-4 border-t-2 border-dashed border-leaf" />{t("analysis.cmp_line", { label: altName })}</span>}
                </span>}>
                <FanChart q={q} failNet={failNet} alt={alt ? { q: alt.q, name: altName } : null} />
              </Panel>
              {alt && <ComparePanel q={q} alt={alt.q} name={altName} />}
              <RoadmapPanel q={q} targets={targets} />
              <Panel title={<span className="flex items-center gap-1">{t("analysis.pbad_title")}<Hint text={t("analysis.gl_pbad")} /></span>}>
                <PBadChart q={q} failShare={failShare} />
              </Panel>
              <AttributionPanel q={q} />
            </div>
            <div className="flex min-w-0 flex-col gap-4">
              <Panel title={t("analysis.kpi_my")} tour="margin-year" aside={<Hint text={t("analysis.gl_my")} />}>
                <p className="display num text-4xl">{q.marginYear.p50 ?? t("analysis.my_beyond")}</p>
                <p className="mt-1 text-sm text-fg-muted">{mySentence}</p>
                <MarginYearBar my={q.marginYear} />
              </Panel>
              <Panel tour="risk-numbers">
                <dl className="grid grid-cols-2 gap-x-4 gap-y-4">
                  <Stat label={t("analysis.kpi_var")} hint={t("glossary.var95")} value={f.money(q.var95)} tone={q.var95 < failNet ? "danger" : undefined} />
                  <Stat label={t("analysis.kpi_cvar")} hint={t("analysis.gl_cvar")} value={f.money(q.cvar95)} tone={q.cvar95 < 0 ? "danger" : undefined} />
                  <Stat label={t("analysis.kpi_ruin")} hint={t("glossary.ruin")} value={f.pct(q.pRuin, q.pRuin > 0 && q.pRuin < 0.1 ? 1 : 0)} tone={q.pRuin > 0.2 ? "danger" : q.pRuin > 0.05 ? "warn" : "ok"} />
                  <Stat label={t("analysis.kpi_mean")} value={f.money(q.meanAnnual)} />
                  <Stat label={t("analysis.kpi_sd")} hint={t("analysis.gl_sd")} value={f.money(q.sdAnnual)} />
                </dl>
              </Panel>
              <PanelBoundary name="credit"><CreditPanel q={q} /></PanelBoundary>
              {portfolioFailed && !portfolio && <p role="alert" className="rounded-[var(--radius)] border border-line bg-surface p-3 text-sm text-danger">{t("analysis.port_error")}</p>}
              <PanelBoundary name="portfolio"><PortfolioPanel p={portfolio} /></PanelBoundary>
              <PanelBoundary name="models"><ModelsPanel q={q} /></PanelBoundary>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
