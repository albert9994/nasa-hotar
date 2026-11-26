"use client";
// UI state of the field analysis panels (new slice; the app store stays untouched).
import { create } from "zustand";
import type { Ssp } from "@/lib/engine/types";

export const TABS = ["outlook", "overview", "risk", "stress", "futures", "rotations", "replay", "report", "satellite"] as const;
export type TabId = (typeof TABS)[number];
export type { Ssp };

/** Optional farm finance & policy inputs of the Futures tab, $/ha/year in today's money (USD, engine money). */
export interface Finance {
  /** 0 = off, else 0.65 / 0.75 / 0.85 revenue protection */
  insuranceCoverage: number;
  subsidyUsdHa: number;
  creditLimit: number;
  debtService: number;
  livingCost: number;
  /** cash land rent (arenda) on leased acreage, $/ha/year */
  landRentUsdHa: number;
  /** share of expected harvest forward-sold at planting projected price (0 / 0.25 / 0.50) */
  forwardShare: number;
  /** yield trend from cultivars / agronomy, fraction per year */
  techTrendYr: number;
}
export const NO_FINANCE: Finance = {
  insuranceCoverage: 0, subsidyUsdHa: 0, creditLimit: 0, debtService: 0, livingCost: 0,
  landRentUsdHa: 0, forwardShare: 0, techTrendYr: 0,
};

interface AnalysisState {
  tab: TabId;
  /** cash reserve per hectare in USD (engine money) used by the probability of ruin */
  cashReserve: number;
  ssp: Ssp;
  reportOpen: boolean;
  finance: Finance;
  /** compare the rotation with the first recommendation on the same futures */
  compare: boolean;
  setTab(t: TabId): void;
  setFinance(p: Partial<Finance>): void;
  setCompare(c: boolean): void;
  setCashReserve(v: number): void;
  setSsp(s: Ssp): void;
  setReportOpen(o: boolean): void;
}

export const useAnalysis = create<AnalysisState>((set) => ({
  tab: "outlook",
  cashReserve: 300,
  ssp: "ssp245",
  reportOpen: false,
  finance: NO_FINANCE,
  compare: true,
  setTab: (tab) => set({ tab }),
  setFinance: (p) => set((s) => ({ finance: { ...s.finance, ...p } })),
  setCompare: (compare) => set({ compare }),
  setCashReserve: (cashReserve) => set({ cashReserve: Math.max(0, cashReserve) }),
  setSsp: (ssp) => set({ ssp }),
  setReportOpen: (reportOpen) => set({ reportOpen }),
}));
