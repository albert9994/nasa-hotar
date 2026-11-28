// Shapes from docs/CONTRACTS.md (C1, C2, C3, C10, C12).
// The UI only talks to the `Engine` interface, so the mock (today), the Rust WASM build (A6/A8)
// and the server (C9, plan B) are interchangeable.

export type CropId =
  | "maize" | "soybean" | "wheat" | "barley" | "sorghum"
  | "sunflower" | "pea" | "millet" | "rapeseed" | "fallow";

// ---------- C1 · farm pack ----------
// ---------- closed string sets accepted by the Rust engine (crates/hotar-core/src/quant.rs) ----------
// The engine falls back silently on unknown strings, so these unions are the only guard: keep them identical to the Rust values.
/** Climate scenario (`QuantConfig.ssp`, `SimOptions.ssp`); the pack carries monthly shapes for these two. */
export type Ssp = "ssp245" | "ssp585";
/** CMIP6 model weighting (`QuantConfig.gcm_weighting`): AR6 TCR likelihood or one model one vote. */
export type GcmWeighting = "tcr" | "equal";
/** Crop insurance product (`QuantConfig.insurance_type`). */
export type InsuranceType = "revenue" | "yield";
/** Sampling mode (`QuantConfig.rng_mode`): Owen-scrambled Sobol' RQMC or pseudo-random ChaCha8. */
export type RngMode = "rqmc" | "prng";

export interface FarmMeta {
  id: string; name: string; nameRo?: string; country?: string; lat: number; lon: number;
  elev?: number; slope?: number; rotation: CropId[]; note?: string;
  cropPool?: CropId[];
  costs?: Partial<Record<CropId, number>>; prices?: Partial<Record<CropId, number>>;
  calib?: Partial<Record<CropId, number>>; sources?: Record<string, string>;
  /** Quant-engine variance calibration of simulated yield anomalies per crop (observed / simulated variability). */
  yieldVar?: Partial<Record<CropId, number>>;
  /** App-side provenance of `calib` on live packs (lib/data/calibrate.ts); null = no region near enough. Ignored by the engine. */
  calibFrom?: CalibSource | null;
  /** County normal yield per crop at the calibration region's last official year, t/ha. Ignored by the engine. */
  countyNormal?: CountyNormal;
}
/** Where a live pack's yield calibration came from. */
export interface CalibSource { region: string; name: string; nameRo?: string; km: number; crops: number; from: number; to: number }
export type CountyNormal = Partial<Record<CropId, number>>;
export interface WeatherYear {
  tmax: number[]; tmin: number[]; prcp: number[];
  gwet?: number[]; rad?: number[]; rh?: number[]; wind?: number[];
}
export type SoilDepth = "0-5cm" | "5-15cm" | "15-30cm" | "30-60cm" | "60-100cm";
export type SoilProp = Partial<Record<SoilDepth, { mean: number; [k: string]: number }>>;
export interface ScenarioPoint { year: number; dT: number; dP: number }
export interface Scenarios {
  source?: string; models?: string[]; season?: string;
  ssp245?: { "2050": ScenarioStat; series: ScenarioPoint[] };
  ssp585?: { "2050": ScenarioStat; series: ScenarioPoint[] };
}
export interface ScenarioStat { dT: number; dT_p10: number; dT_p90: number; dP: number; dP_p10: number; dP_p90: number }
export interface FarmPack {
  meta: FarmMeta;
  weather: Record<string, WeatherYear>;
  soil?: Partial<Record<"sand" | "clay" | "silt" | "soc" | "bdod" | "phh2o", SoilProp>>;
  ndvi?: Record<string, [number, number | null][]>;
  scenarios?: Scenarios;
}
export type FarmIndexEntry = Pick<FarmMeta, "id" | "name" | "nameRo" | "country" | "lat" | "lon" | "slope" | "rotation" | "note">;

// ---------- C2 · rotation + options ----------
export interface RotationStep { crop: CropId; cover: boolean }
export type Rotation = RotationStep[];
export interface Opts {
  dT: number; dP: number;
  sowShift: number; maturity: number; irrigCap: number;
  fieldFactor: number;
  failNet: number; failShare: number;
  prices: Partial<Record<CropId, number>>; costs: Partial<Record<CropId, number>>;
  /** Atmospheric CO2, ppm (default 420 = no fertilisation effect). Rust engine only. */
  co2ppm?: number;
  /** Extra calendar-month shifts: dT in °C, dP as a fraction, January first. Rust engine only. */
  monthly?: MonthlyShift;
  /** Scenario being explored; selects the pack's monthly shape and CO2 pathway. Rust engine only. */
  ssp?: Ssp;
}
export interface MonthlyShift { dT: number[]; dP: number[] }
export interface Weights { profit: number; stability: number; soil: number; water: number }
export type Equipment = "row_planter" | "grain_drill" | "corn_header" | "sunflower_header" | "irrigation";
export interface Constraints {
  maxCostPerHa?: number; maxInvestment?: number;
  equipment: Equipment[]; sellable: CropId[];
}

export const DEFAULT_OPTS: Opts = {
  dT: 0, dP: 0, sowShift: 0, maturity: 1, irrigCap: 0, fieldFactor: 1,
  failNet: 0, failShare: 0.2, prices: {}, costs: {},
};
export const DEFAULT_WEIGHTS: Weights = { profit: 3, stability: 3, soil: 2, water: 1 };

// ---------- C3 · engine results ----------
export interface SeasonTrace {
  idx: number[]; fill: number[]; ks: number[]; tmax: number[]; stage: number[]; heat: number;
}
export interface SeasonResult {
  crop: CropId; year: number; sow: number; harvest: number;
  yield: number; net: number; matured: boolean;
  eta: number; etp: number; irr: number; rain: number; runoff: number; drain: number; stressDays: number;
  heatDays: number;
  factors: { water: number; heat: number; frost: number; duration: number; rotation: number };
  trace: SeasonTrace | null;
}
export interface RotationResult {
  years: number[]; farmNet: number[]; meanNet: number; minNet: number; worstYear: number;
  pFail: number; fails: number;
  yieldByCrop: Partial<Record<CropId, number[]>>;
  soilScore: number; socChangePct: number; erosion: number; waterUse: number;
  traced: SeasonResult[] | null;
}
export interface MarginResult {
  already: boolean; basePFail: number;
  dT: number; dTcapped: boolean; dP: number; dPcapped: boolean;
}
export interface FrontierResult { dTs: number[]; dPs: number[]; grid: number[][] }
export interface RankedRotation {
  rot: Rotation; base: RotationResult; stress: RotationResult;
  score: number; parts: Record<string, number>; viable: boolean;
  /** Stage-2 tail risk on shared Monte Carlo futures (native / server optimizer only). */
  tail?: { paths: number; meanAnnual: number; cvar95: number; pRuin: number; worstModelCvar95?: number };
  /** Rules that failed to run for this candidate (`"<rule id>: <error>"`); absent when every rule ran. */
  ruleErrors?: string[];
}
export type PickLabel = "Best balance" | "Drought shield" | "Soil builder";
/** Language-neutral companion of an engine reason string: a stable `code` plus its variables (rendered through i18n, `reasons.ts`). */
export interface ReasonCode { code: string; [var_: string]: string | number | boolean | null }
export interface PickResult {
  rot: Rotation; label: PickLabel; why: string;
  /** Structured `why` (`best_vs_baseline` | `best_score` | `drought_shield` | `soil_builder`); absent on old engines. */
  whyCode?: ReasonCode;
  base: RotationResult; stress: RotationResult;
}
export interface MarginYearResult { year: number | null | "now"; path: ScenarioPoint[] }
export interface QuantParams {
  paths: number; fromYear: number; toYear: number; ssp: Ssp; cashReserve: number; seed: number;
  /** $/ha/year in today's money (default 0). */
  debtService?: number; livingCost?: number;
  /** Also return the tornado `sensitivity` rows (runs the simulation 4 times). */
  sensitivity?: boolean;
  /** Apply the SSP CO2 pathway (default true) / report in today's dollars (default true). */
  co2?: boolean; real?: boolean;
  /** Mean block length of the weather bootstrap, years (3) and t-copula degrees of freedom (5). */
  blockYears?: number; tDf?: number;
  // ---- engine v2 (Rust engine; every default leaves the farm's finances unchanged) ----
  /** CMIP6 model weights: AR6 transient-climate-response likelihood ("tcr", default) or one model one vote. */
  gcmWeighting?: GcmWeighting;
  /** Carry each field's soil water into its next season (default true). */
  soilMemory?: boolean;
  /** Operating credit line, $/ha (ruin = cash below minus the line) and its nominal interest rate (0.08). */
  creditLimit?: number; creditRate?: number;
  /** Crop insurance: coverage 0 (off) .. 0.9, "revenue" (harvest-price option) or "yield", state share of the
   *  premium (0.5) and loading over the fair premium (0.10). */
  insuranceCoverage?: number; insuranceType?: InsuranceType; insuranceSubsidy?: number; insuranceLoad?: number;
  /** Decoupled direct payment, $/ha/year (CAP BISS ...). */
  subsidyUsdHa?: number;
  /** Cultivar / agronomy yield trend per year (0 isolates the climate signal). */
  techTrendYr?: number;
  /** Bad-year attribution (default true) and the observed-variability calibration of yields (default true). */
  attribution?: boolean; varianceCalibration?: boolean;
  /** Adaptation roadmap: the first result gets `adaptation` (keep / switch in year Y / switch on a trigger to each of
   *  the other rotations, same futures). Risk aversion λ of the score (1-λ)·mean + λ·CVaR95 (0.5), switch cost $/ha (40). */
  adapt?: boolean; riskAversion?: number; switchCost?: number;
  /** Real discount rate of the roadmap score (0.06). */
  discountRate?: number;
  // ---- engine v4 / Phase 1 (commercial finance, hedging, live conditioning, RQMC) ----
  /** Cash land rent (arenda) on leased acreage, $/ha/year (default 0). */
  landRentUsdHa?: number;
  /** Share of expected harvest forward-contracted at planting projected price, 0..0.90 (default 0). */
  forwardShare?: number;
  /** Live Year-0 spot prices ($/t) anchoring the OU initial state to current market levels. */
  spotPrices?: Partial<Record<CropId, number>>;
  /** Live Year-0 root-zone soil water fill fraction (0.05..1.0) from spring probes / satellite soil moisture. */
  initialSoilFill?: number;
  /** Random number generator mode: Owen-scrambled Sobol' RQMC ("rqmc", default) or pseudo-random ("prng"). */
  rngMode?: RngMode;
  /** Sample one calibration bootstrap replicate per path for price parameters (default true). */
  paramUncertainty?: boolean;
  /** Small RQMC runs: Monte Carlo SE from 8 independent re-randomisations (default true). */
  mcSeRerandomise?: boolean;
}
export type PolicyKind = "keep" | "static" | "switchAt" | "switchWhenCash" | "switchAfterBadYears";
export interface PolicyResult {
  kind: PolicyKind;
  /** index of the target rotation in the request (1.. = alternatives), null for keep */
  target: number | null;
  /** switch year / cash threshold $/ha / bad years in 5 */
  param: number | null;
  meanAnnual: number; cvar95: number; pRuin: number; objective: number;
  pSwitch: number; medianSwitchYear: number | null;
}
export interface AdaptationPlan {
  riskAversion: number; switchCost: number; discountRate?: number;
  keep: PolicyResult; bestStatic: PolicyResult; best: PolicyResult;
  /** $/ha/yr the option to wait and adapt is worth */
  valueOfFlexibility: number;
  /** [year, objective] of switching to the best alternative in each year */
  switchYearCurve: [number, number][];
  ranking: PolicyResult[];
}
export type RiskChannelId = "trend" | "weather" | "prices" | "inputCosts" | "insurance";
export interface RiskAttribution {
  /** Mean net of the worst 5 % path-years and mean of all, $/ha. */
  tailMean: number; mean: number;
  /** Exact Shapley split of `tailMean - mean`; `share` of the shortfall (negative = cushions bad years). */
  channels: { id: RiskChannelId; usdHa: number; share: number }[];
  topDriver: RiskChannelId;
}
export interface ModelRisk { model: string; weight: number; paths: number; meanAnnual: number; cvar95: number; pRuin: number; meanDtEnd: number }
export interface QuantResult {
  rotation: Rotation; years: number[];
  income: { p10: number[]; p50: number[]; p90: number[] };
  pBadYear: number[]; var95: number; cvar95: number; pRuin: number; maxDrawdownP50: number;
  marginYear: { p10: number | null; p50: number | null; p90: number | null };
  meanAnnual: number; sdAnnual: number; riskAdjusted: number;
  // ---- additive (Rust engine only) ----
  cumulative?: { p10: number[]; p50: number[]; p90: number[] };
  var95Cum?: number; cvar95Cum?: number; maxDrawdownPctP50?: number; pRuinByYear?: number[];
  /** Monte-Carlo standard errors of the headline numbers. */
  mcSe?: { meanAnnual: number; var95: number; cvar95: number; pRuin: number };
  meanDtEnd?: number; meanCo2End?: number;
  sensitivity?: { factor: string; label: string; deltaMeanAnnual: number; deltaCvar95: number; deltaPRuin: number }[];
  // ---- engine v2 ----
  incomeIqr?: { p25: number[]; p75: number[] };
  /** Per-CMIP6-model risk and the worst-model bound (packs with per-model data). */
  byModel?: ModelRisk[];
  robust?: { worstModel: string; worstCvar95: number; bestModel: string; bestCvar95: number; ambiguity: number };
  riskAttribution?: RiskAttribution;
  insurance?: { coverage: number; kind: InsuranceType; farmerPremium: number; fairPremium: number; meanIndemnity: number; pClaim: number };
  /** adaptation roadmap (first rotation, `adapt: true`) */
  adaptation?: AdaptationPlan;
  // ---- engine v4 / Phase 1 ----
  /** 1 % quantile and tail mean (1-in-100-year Probable Maximum Loss), $/ha. */
  var99?: number;
  cvar99?: number;
  /** Lender / agri-bank credit stress metrics (PD term structure + DSCR quantiles when debtService > 0). */
  credit?: { pd5y: number; pd10y: number; pdHorizon: number; dscrP10?: number | null; dscrP50?: number | null };
  /** Engine id that produced this result (`"hotar-quant-4"` ...); `"mock"` for the TypeScript stand-in (UI shows the illustrative banner). */
  engine?: string;
}

export interface PortfolioConstraints {
  maxShare?: Partial<Record<CropId, number>>;
  maxSclerotiniaShare?: number;
  riskAversion?: number;
  excludeFallow?: boolean;
}
export interface CropAllocation {
  crop: CropId;
  share: number;
  standaloneMean: number;
  standaloneCvar95: number;
  maxShare: number;
}
export interface FrontierPoint {
  riskAversion: number;
  meanAnnual: number;
  sdAnnual: number;
  var95: number;
  cvar95: number;
  /** 1 % quantile / tail mean (PML); absent in the TypeScript stand-in. */
  var99?: number;
  cvar99?: number;
  weights: Partial<Record<CropId, number>>;
}
export interface PortfolioResult {
  optimal: FrontierPoint;
  allocations: CropAllocation[];
  frontier: FrontierPoint[];
  equalWeight: FrontierPoint;
  scenarios: number;
  /** Solver id from the Rust engine; the TypeScript stand-in uses `MOCK_SOLVER_ID` ("mock-illustrative"). */
  solver: string;
  /** `"mock"` when produced by the TypeScript stand-in (never set by the Rust engine). */
  engine?: string;
  /** Rust engine: `true` when the requested share caps could not hold the whole farm (or the shared Sclerotinia cap left no
   *  feasible mix) and were relaxed; `allocations[].maxShare` shows the caps actually enforced. Absent on the mock / old engines. */
  constraintsRelaxed?: boolean;
  /** Human-readable note per relaxation applied (English; empty / absent when nothing was relaxed). */
  relaxationNotes?: string[];
}
/** `validate` result per crop (C5 county yields vs simulated). `pairs` = [year, observed, simulated]. */
export interface CropValidation {
  n: number; r: number; rmse: number; bias: number; calib: number; pairs: [number, number, number][];
  /** Year-to-year skill: r against detrended observations, CVs and their ratio, observed worst year among the 3 simulated worst. */
  rDetrended?: number; cvObs?: number; cvSim?: number; cvRatio?: number; worstHit?: boolean;
}
export interface ObservedYields { crops: Record<string, { years: Record<string, number> }> }

// ---------- C10 · LLM fact sheet ----------
export interface FactSheet {
  farm: { name: string; lat: number; lon: number; soil: string; climate: string };
  rotation: string;
  rule: { badYear: string; tolerance: string };
  today: { badYears: string; meanNet: number; worstYear: number };
  margin: { dT: number; dP: number; status: "safe" | "tight" | "already_over"; safeUntil: { ssp245: string; ssp585: string } };
  worstYearWhy: string[];
  /** Same reasons as `worstYearWhy`, structured: `{code:"drought", crop, stressDays}` | `{code:"heat_flowering", crop, days}`. */
  worstYearWhyCodes?: ReasonCode[];
  alternatives: {
    label: string; rotation: string; badYears: string; deltaNet: number;
    margin: { dT: number }; soilScore: number; fitsBudget: boolean; missingEquipment: string[];
    /** change of CVaR95 / P(ruin) vs the farmer's rotation on the same simulated futures */
    deltaCvar95?: number; deltaPRuin?: number;
  }[];
  soil: { score: number; carbonTrendPctYr: number; erosionTHaYr: number };
  market?: { pricePct: number; badYearsUnderShock: string };
  quant?: {
    paths: number; horizon: string; pBadYear2035: number; cvar95: number; pRuin: number; marginYearP50: number | null;
    /** engine v2: mean, its Monte-Carlo SE, main bad-year driver and its share, worst CMIP6 model and its CVaR95 */
    meanAnnual?: number; mcSeMean?: number; topRiskDriver?: RiskChannelId; topRiskShare?: number;
    worstClimateModel?: string; worstModelCvar95?: number;
  };
  /** This season's harvest of the crop in the ground (benchmarked harvest outlook, attached by the app). */
  outlook?: { crop: string; region: string; year: number; seasonTHa: number; normalTHa: number; poorHarvestChance: number };
  /** Next season on this field: crop to sow, rotation-rule warnings, planning range (t/ha) and net after costs ($/ha). */
  nextSeason?: {
    year: number; crop: string; rotationCrop: string; warnings: string[];
    planTHa?: number; planLowTHa?: number; planHighTHa?: number; netUsdHa?: number; netLowUsdHa?: number; netHighUsdHa?: number;
  };
  sources: string[];
}

// ---------- C12 · Hotar Score ----------
export interface ScoreResult {
  rotation: string; score: number; confidence: "low" | "medium" | "high";
  subscores: { climate: number; financialRisk: number; profit: number; soil: number; water: number; feasibility: number };
  weights: Record<string, number>; base: number;
  rules: { id: string; delta: number; reason: string; /** stable code of the rule branch, for i18n */ code?: string; vars?: Record<string, string | number | boolean> }[];
  excludedBy: string | null;
  llm: { delta: number; reason: string; confidence: string } | null;
  waterfall: [string, number][];
  /** Rules that failed to run for this rotation (`"<rule id>: <error>"`); absent when every rule ran. */
  warnings?: string[];
}

// ---------- the interface the UI uses ----------
export type FarmHandle = string;
/** Which engine answers. `"unavailable"` = the Rust engine could not start and the mock is disabled (production build): every call rejects. */
export type EngineKind = "mock" | "wasm" | "native" | "server" | "unavailable";
/** Optional scheduling hint for long runs: calls with the same `group` supersede each other. A superseded call that has not
 *  reached the engine yet rejects with `EngineCancelledError`; a call that is already running cannot be interrupted (sync WASM). */
export interface RunControl { group: string }
export interface Engine {
  kind: EngineKind;
  prepareFarm(pack: FarmPack): Promise<FarmHandle>;
  /** Same as `prepareFarm`, from the pack's JSON text (UTF-8) so a worker engine receives it by transfer, not by structured clone. */
  prepareFarmBytes?(json: ArrayBuffer): Promise<FarmHandle>;
  /** Frees a prepared farm. Idempotent; an unknown handle is not an error. Call it when the farm is no longer active. */
  releaseFarm(h: FarmHandle): Promise<void>;
  /** Drops queued (not yet running) calls of this `RunControl.group`. */
  cancelRuns?(group: string): void;
  simulateSeason(h: FarmHandle, crop: CropId, year: number, opts: Opts, trace?: boolean): Promise<SeasonResult>;
  simulateRotation(h: FarmHandle, rot: Rotation, opts: Opts, traceYear?: number): Promise<RotationResult>;
  adaptationMargin(h: FarmHandle, rot: Rotation, opts: Opts): Promise<MarginResult>;
  frontier(h: FarmHandle, rot: Rotation, opts: Opts): Promise<FrontierResult>;
  optimize(h: FarmHandle, pool: CropId[], opts: Opts, w: Weights, baseline: Rotation, c: Constraints): Promise<RankedRotation[]>;
  pickThree(ranked: RankedRotation[], baseline: Rotation): Promise<PickResult[]>;
  marginYear(h: FarmHandle, rot: Rotation, opts: Opts, series: ScenarioPoint[]): Promise<MarginYearResult>;
  marketShock(h: FarmHandle, rot: Rotation, opts: Opts, shock: { pricePct: number; inputPct: number }): Promise<RotationResult>;
  /** `quantParams` = C11 `quant_params.json` (Rust engine: parameters; the mock ignores them). */
  quantSimulate(h: FarmHandle, rots: Rotation[], opts: Opts, p: QuantParams, quantParams?: unknown, run?: RunControl): Promise<QuantResult[]>;
  /** Exact non-MC convex Mean–CVaR continuous hectare portfolio optimizer on shared RQMC scenarios. */
  optimizePortfolio?(h: FarmHandle, pool: CropId[], opts: Opts, p: QuantParams, constraints?: PortfolioConstraints, quantParams?: unknown, run?: RunControl): Promise<PortfolioResult>;
  factSheet(h: FarmHandle, rot: Rotation, opts: Opts, picks: PickResult[]): Promise<FactSheet>;
  /** Calibration report vs observed county yields (Rust engine only). */
  validate?(h: FarmHandle, observed: ObservedYields, opts?: Opts): Promise<Record<string, CropValidation>>;
  /** C12 Hotar Score computed by the Rust engine (WASM and native). The UI falls back to the labelled TypeScript score when absent. */
  score?(h: FarmHandle, rot: Rotation, opts: Opts, w?: Weights, c?: Constraints): Promise<ScoreResult>;
}
