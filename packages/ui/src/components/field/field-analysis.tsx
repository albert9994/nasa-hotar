"use client";
// The field analysis workspace: nine tabs over the active farm in the `useApp` store.
// Shared by the web app (/app) and the desktop app. Each tab and key widget carries a `data-tour` id for the walkthrough.
import { Activity, BarChart3, FileText, Flame, Layers, Satellite, SlidersHorizontal, Sprout, Wheat } from "lucide-react";
import { useId, type ReactNode } from "react";
import { DroughtReplay } from "@/components/replay/drought-replay";
import { ExplainPanel } from "@/components/explain/explain-panel";
import { ReportDialog } from "@/components/explain/report";
import { PanelBoundary } from "@/components/ui/panel-boundary";
import { useT } from "@/lib/i18n";
import { useApp } from "@/lib/store/app";
import { TABS, useAnalysis, type TabId } from "@/lib/store/analysis";
import { cn } from "@/lib/utils";
import { FrontierPanel } from "./frontier";
import { FuturesTab } from "./futures-tab";
import { OutlookTab } from "./outlook-tab";
import { OverviewTab } from "./overview-tab";
import { RotationsTab } from "./rotations-tab";
import { SatelliteTab } from "./satellite-tab";
import { StressTab } from "./stress-tab";
import { Tabs, type TabDef } from "./tabs";

const ICON: Record<TabId, ReactNode> = {
  outlook: <Wheat className="size-4" aria-hidden />,
  overview: <Sprout className="size-4" aria-hidden />, risk: <Flame className="size-4" aria-hidden />, stress: <SlidersHorizontal className="size-4" aria-hidden />,
  futures: <Activity className="size-4" aria-hidden />, rotations: <Layers className="size-4" aria-hidden />, replay: <BarChart3 className="size-4" aria-hidden />,
  report: <FileText className="size-4" aria-hidden />, satellite: <Satellite className="size-4" aria-hidden />,
};

export function FieldAnalysis({ className, tabs: only, tabsClassName }: { className?: string; /** subset of tabs to show (default all) */ tabs?: TabId[]; /** e.g. make the tab bar sticky inside a scrolling panel */ tabsClassName?: string }) {
  const t = useT();
  const prefix = useId();
  const tab = useAnalysis((s) => s.tab);
  const setTab = useAnalysis((s) => s.setTab);
  const pack = useApp((s) => s.pack);
  const loading = useApp((s) => s.loading);
  const loadError = useApp((s) => s.error);
  const computeError = useApp((s) => s.computeError);
  const recompute = useApp((s) => s.recompute);
  const ids = (only ?? [...TABS]).filter((x) => TABS.includes(x));
  const defs: TabDef<TabId>[] = ids.map((id) => ({ id, label: t(`analysis.tab_${id}`), icon: ICON[id] }));
  const active = ids.includes(tab) ? tab : ids[0];

  return (
    <div className={cn("flex min-w-0 flex-col gap-4", className)} data-tour="field-analysis">
      {(loadError || computeError) && (
        <div role="alert" className="flex flex-wrap items-center gap-3 rounded-[var(--radius)] border border-line bg-surface p-3 text-sm text-danger">
          <span className="min-w-0 flex-1 break-words">{t("analysis.compute_error", { detail: loadError ?? computeError ?? "" })}</span>
          {computeError && !loadError && <button type="button" onClick={recompute} className="h-8 rounded-full border border-line-strong px-3 text-xs text-fg hover:bg-surface-2">{t("common.retry")}</button>}
        </div>
      )}
      <div className={tabsClassName}><Tabs tabs={defs} value={active} onChange={setTab} label={t("analysis.tabs_label")} idPrefix={prefix} /></div>
      <div role="tabpanel" id={`${prefix}-panel-${active}`} aria-labelledby={`${prefix}-tab-${active}`} tabIndex={0} className="@container min-w-0 focus-visible:outline-offset-4" aria-busy={loading}>
        {!pack && !loading ? (
          <p className="rounded-[var(--radius)] border border-dashed border-line-strong p-6 text-sm text-fg-muted">{t("analysis.empty")}</p>
        ) : (
          // one failing tab (e.g. a malformed engine result reaching a chart) degrades to a card; the other tabs keep working
          <PanelBoundary key={active} name={active}>
            {active === "outlook" ? <OutlookTab />
              : active === "overview" ? <OverviewTab />
              : active === "risk" ? <FrontierPanel />
              : active === "stress" ? <StressTab />
              : active === "futures" ? <FuturesTab />
              : active === "rotations" ? <RotationsTab />
              : active === "replay" ? <DroughtReplay />
              : active === "report" ? <ExplainPanel />
              : <SatelliteTab />}
          </PanelBoundary>
        )}
      </div>
      <ReportDialog />
    </div>
  );
}
