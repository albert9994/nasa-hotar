//! C10 fact sheet, number verification and the deterministic template explanation.
//! The LLM only ever sees the fact sheet; every number it writes must appear in it (`verify_numbers_in_text`).

use crate::optimize::PickResult;
use crate::quant::{quant_simulate, QuantConfig};
use crate::rotation::{simulate_resolved, simulate_rotation};
use crate::rules::evaluate_rules;
use crate::stress::{
    adaptation_margin_with, margin_year_with, market_shock, MarginYearValue, MarketShockParams,
};
use crate::{
    rotation_label, round1, round2, Constraints, PreparedFarm, ResolvedRotation, Result,
    RotationStep, SimOptions,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FactFarm {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub soil: String,
    pub climate: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactRule {
    pub bad_year: String,
    pub tolerance: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactToday {
    pub bad_years: String,
    pub mean_net: f64,
    pub worst_year: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FactSafeUntil {
    pub ssp245: String,
    pub ssp585: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactMargin {
    #[serde(rename = "dT")]
    pub d_t: f64,
    /// Fraction (-0.2 = 20 % less rain).
    #[serde(rename = "dP")]
    pub d_p: f64,
    pub status: String,
    pub safe_until: FactSafeUntil,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FactAltMargin {
    #[serde(rename = "dT")]
    pub d_t: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactAlternative {
    pub label: String,
    pub rotation: String,
    pub bad_years: String,
    pub delta_net: f64,
    pub margin: FactAltMargin,
    pub soil_score: f64,
    pub fits_budget: bool,
    pub missing_equipment: Vec<String>,
    /// Change of CVaR95 and P(ruin) against the farmer's rotation on the *same* simulated futures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_cvar95: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_p_ruin: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactSoil {
    pub score: f64,
    pub carbon_trend_pct_yr: f64,
    pub erosion_t_ha_yr: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactMarket {
    pub price_pct: f64,
    pub bad_years_under_shock: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactQuant {
    pub paths: usize,
    pub horizon: String,
    #[serde(rename = "pBadYear2035")]
    pub p_bad_year_2035: f64,
    pub cvar95: f64,
    pub p_ruin: f64,
    pub margin_year_p50: Option<i32>,
    // ---- engine v2 (additive) ----
    #[serde(default)]
    pub mean_annual: f64,
    /// Monte-Carlo standard error of the mean annual income, $/ha.
    #[serde(default)]
    pub mc_se_mean: f64,
    /// Main cause of the worst 5 % of years (`trend` | `weather` | `prices` | `inputCosts` | `insurance`) and its
    /// share of the shortfall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_risk_driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_risk_share: Option<f64>,
    /// The CMIP6 model whose climate is worst for this rotation and its CVaR95.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worst_climate_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worst_model_cvar95: Option<f64>,
}

/// This season's harvest for the crop in the ground, from the benchmarked harvest outlook of the nearest region with
/// official yields (computed by `hotar-outlook`, attached to the sheet by the app; scaled to the farmer's usual yield).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactOutlook {
    pub crop: String,
    pub region: String,
    pub year: i32,
    pub season_t_ha: f64,
    pub normal_t_ha: f64,
    /// probability of a harvest under 85 % of normal (fraction)
    pub poor_harvest_chance: f64,
}

/// Next season on this field: the crop to sow from the field's real past crops and its rotation, rotation-rule
/// warnings, and the planning range (t/ha) and money after costs ($/ha) at next year's expected price.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactNextSeason {
    pub year: i32,
    pub crop: String,
    /// what the rotation alone would sow (differs from `crop` when that breaks a rotation rule on this field)
    pub rotation_crop: String,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_t_ha: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_low_t_ha: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_high_t_ha: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_usd_ha: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_low_usd_ha: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_high_usd_ha: Option<f64>,
}

/// C10 `FactSheet`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactSheet {
    pub farm: FactFarm,
    pub rotation: String,
    pub rule: FactRule,
    pub today: FactToday,
    pub margin: FactMargin,
    pub worst_year_why: Vec<String>,
    /// Same reasons as `worst_year_why`, structured (`drought` + `stressDays`, `heat_flowering` + `days`), for i18n.
    #[serde(default)]
    pub worst_year_why_codes: Vec<crate::ReasonCode>,
    pub alternatives: Vec<FactAlternative>,
    pub soil: FactSoil,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub market: Option<FactMarket>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quant: Option<FactQuant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outlook: Option<FactOutlook>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_season: Option<FactNextSeason>,
    pub sources: Vec<String>,
}

fn year_text(y: MarginYearValue) -> String {
    match y {
        MarginYearValue::Now => "now".to_string(),
        MarginYearValue::Year(y) => y.to_string(),
        MarginYearValue::Never => "after 2090".to_string(),
    }
}

/// Builds the C10 fact sheet from deterministic simulation output (never from model text).
pub fn build_fact_sheet(
    farm: &PreparedFarm,
    rotation: &[RotationStep],
    opts: &SimOptions,
    picks: &[PickResult],
    constraints: Option<&Constraints>,
) -> Result<FactSheet> {
    let rot = ResolvedRotation::new(rotation)?;
    let sim = |o: &SimOptions| simulate_resolved(farm, &rot, o, None);
    let base = sim(opts);
    let margin = adaptation_margin_with(opts, &sim);
    let n_years = base.years.len().max(1);

    // why was the worst year bad? read the traced seasons of that year
    let traced = simulate_rotation(farm, rotation, opts, Some(base.worst_year))?
        .traced
        .unwrap_or_default();
    let mut why = Vec::new();
    let mut why_codes = Vec::new();
    for s in &traced {
        if s.factors.water < 0.75 {
            why.push(format!(
                "{}: drought ({} stress days)",
                s.crop, s.stress_days
            ));
            why_codes.push(crate::ReasonCode::new(
                "drought",
                &[
                    ("crop", s.crop.to_string().into()),
                    ("stressDays", s.stress_days.into()),
                ],
            ));
        }
        if s.heat_days > 0 {
            why.push(format!(
                "{}: {} days of flowering heat",
                s.crop, s.heat_days
            ));
            why_codes.push(crate::ReasonCode::new(
                "heat_flowering",
                &[
                    ("crop", s.crop.to_string().into()),
                    ("days", s.heat_days.into()),
                ],
            ));
        }
    }
    why.truncate(3);
    why_codes.truncate(3);

    let safe = |ssp: &str| year_text(margin_year_with(opts, &farm.scenario_series(ssp), &sim).year);
    let status = if margin.already {
        "already_over"
    } else if margin.d_t < 1.0 {
        "tight"
    } else {
        "safe"
    };

    // Monte Carlo futures of the rotation and of every pick, on the same worlds (common random numbers)
    let cfg = QuantConfig {
        paths: 1000,
        ..Default::default()
    };
    let mut q_rots: Vec<Vec<RotationStep>> = vec![rotation.to_vec()];
    q_rots.extend(picks.iter().map(|p| p.rot.clone()));
    let qs = quant_simulate(farm, &q_rots, opts, &cfg, None).unwrap_or_default();

    let default_c = Constraints::default();
    let c = constraints.unwrap_or(&default_c);
    let alternatives = picks
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let r = ResolvedRotation::new(&p.rot).ok()?;
            let m = adaptation_margin_with(opts, &|o| simulate_resolved(farm, &r, o, None));
            let ev = evaluate_rules(farm, &r, opts, c);
            let (dc, dr) = match (qs.first(), qs.get(i + 1)) {
                (Some(a), Some(b)) => (
                    Some(round1(b.cvar95 - a.cvar95)),
                    Some((b.p_ruin - a.p_ruin) * 1000.0).map(|v| v.round() / 1000.0),
                ),
                _ => (None, None),
            };
            Some(FactAlternative {
                label: p.label.clone(),
                rotation: rotation_label(&p.rot),
                bad_years: format!("{}/{}", p.base.fails, n_years),
                delta_net: round1(p.base.mean_net - base.mean_net),
                margin: FactAltMargin { d_t: m.d_t },
                soil_score: p.base.soil_score,
                fits_budget: ev.fits_budget,
                missing_equipment: ev.missing_equipment,
                delta_cvar95: dc,
                delta_p_ruin: dr,
            })
        })
        .collect();

    let shocked = market_shock(
        farm,
        rotation,
        opts,
        &MarketShockParams {
            price_pct: -30.0,
            input_pct: 0.0,
        },
    )?;
    let quant = qs.first().map(|q| {
        let top = q
            .risk_attribution
            .as_ref()
            .and_then(|a| a.channels.iter().find(|c| c.id == a.top_driver));
        FactQuant {
            paths: cfg.paths,
            horizon: format!("{}-{}", cfg.from_year, cfg.to_year),
            p_bad_year_2035: q
                .years
                .iter()
                .position(|&y| y == 2035)
                .and_then(|i| q.p_bad_year.get(i).copied())
                .unwrap_or(base.p_fail),
            cvar95: q.cvar95,
            p_ruin: q.p_ruin,
            margin_year_p50: q.margin_year.p50,
            mean_annual: q.mean_annual,
            mc_se_mean: q.mc_se.mean_annual,
            top_risk_driver: top.map(|c| c.id.clone()),
            top_risk_share: top.map(|c| crate::round2(c.share)),
            worst_climate_model: q.robust.as_ref().map(|r| r.worst_model.clone()),
            worst_model_cvar95: q.robust.as_ref().map(|r| r.worst_cvar95),
        }
    });

    Ok(FactSheet {
        farm: FactFarm {
            name: farm.meta.name.clone(),
            lat: farm.meta.lat,
            lon: farm.meta.lon,
            soil: farm.soil.texture_class.clone(),
            climate: format!(
                "{:.1} °C, {:.0} mm/yr",
                farm.mean_annual_temp_c(),
                farm.mean_annual_precip_mm()
            ),
        },
        rotation: rotation_label(rotation),
        rule: FactRule {
            bad_year: format!("net < {:.0} $/ha", opts.fail_net),
            tolerance: format!(
                "1 year in {}",
                (1.0 / opts.fail_share.max(0.05)).round() as i32
            ),
        },
        today: FactToday {
            bad_years: format!("{}/{}", base.fails, n_years),
            mean_net: base.mean_net,
            worst_year: base.worst_year,
        },
        margin: FactMargin {
            d_t: margin.d_t,
            d_p: margin.d_p,
            status: status.to_string(),
            safe_until: FactSafeUntil {
                ssp245: safe("ssp245"),
                ssp585: safe("ssp585"),
            },
        },
        worst_year_why: why,
        worst_year_why_codes: why_codes,
        alternatives,
        soil: FactSoil {
            score: base.soil_score,
            carbon_trend_pct_yr: base.soc_change_pct,
            erosion_t_ha_yr: base.erosion,
        },
        market: Some(FactMarket {
            price_pct: -30.0,
            bad_years_under_shock: format!("{}/{}", shocked.fails, n_years),
        }),
        quant,
        outlook: None,
        next_season: None,
        sources: ["NASA POWER", "SoilGrids", "MODIS NDVI", "NEX-GDDP-CMIP6"]
            .map(String::from)
            .to_vec(),
    })
}

/// Extracts every number in a machine-written JSON string (negative and decimal included). JSON uses `.` as the
/// decimal point and `,` as a separator, so this never applies the Romanian / English thousands rules of
/// [`parse_numbers_from_str`]. Use it for the fact sheet and the score breakdown, not for model text.
pub fn parse_numbers_from_json(s: &str) -> Vec<f64> {
    let b = s.as_bytes();
    let (mut nums, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let neg = (b[i] == b'-' || b[i] == b'+')
            && i + 1 < b.len()
            && b[i + 1].is_ascii_digit()
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
        if b[i].is_ascii_digit() || neg {
            let start = i;
            if neg {
                i += 1;
            }
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < b.len() && b[i] == b'.' && b[i + 1].is_ascii_digit() {
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            if let Ok(v) = s[start..i].parse::<f64>() {
                nums.push(v);
            }
        } else {
            i += 1;
        }
    }
    nums
}

/// One number as written in prose, with its byte span and every reading it can have (`values[0]` is the primary one).
#[derive(Debug, Clone, PartialEq)]
pub struct NumToken {
    pub start: usize,
    pub end: usize,
    pub values: Vec<f64>,
}

fn digits_only(parts: &[&str]) -> String {
    parts.concat()
}

fn is_thousands_head(d0: &str) -> bool {
    (1..=3).contains(&d0.len()) && !d0.starts_with('0')
}

/// Numbers in prose (EN and RO). `,` and `.` are decimal marks or thousands marks depending on the shape:
/// `1.234,5` (RO) and `1,234.5` (EN) -> 1234.5; `12,5` -> 12.5; `3.5` -> 3.5; `1.234.567` -> 1234567;
/// a lone group of exactly three digits (`1,234` / `1.234`) is ambiguous and yields both readings (decimal first);
/// `1,2,3` and `2030,2035` are lists. A leading `-` / `+` is a sign when it does not follow a letter or digit.
pub fn number_tokens(s: &str) -> Vec<NumToken> {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let neg = (b[i] == b'-' || b[i] == b'+')
            && i + 1 < b.len()
            && b[i + 1].is_ascii_digit()
            && (i == 0 || !b[i - 1].is_ascii_alphanumeric());
        if !(b[i].is_ascii_digit() || neg) {
            i += 1;
            continue;
        }
        let start = i;
        let sign = if neg && b[i] == b'-' { -1.0 } else { 1.0 };
        if neg {
            i += 1;
        }
        let d0_start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let d0 = &s[d0_start..i];
        // groups `<sep><digits>` glued to the number
        let mut seps: Vec<(u8, &str)> = Vec::new();
        let mut j = i;
        while j + 1 < b.len() && (b[j] == b'.' || b[j] == b',') && b[j + 1].is_ascii_digit() {
            let g0 = j + 1;
            let mut k = g0;
            while k < b.len() && b[k].is_ascii_digit() {
                k += 1;
            }
            seps.push((b[j], &s[g0..k]));
            j = k;
        }
        let val = |t: &str| t.parse::<f64>().ok().map(|v| v * sign);
        let mut push = |end: usize, values: Vec<f64>| {
            if !values.is_empty() {
                out.push(NumToken { start, end, values });
            }
        };
        let first_char = seps.first().map(|g| g.0);
        let same_sep = seps.iter().all(|g| Some(g.0) == first_char);
        match seps.len() {
            0 => {
                push(i, val(d0).into_iter().collect());
            }
            1 => {
                let (c, g) = seps[0];
                let dec = val(&format!("{d0}.{g}"));
                let thousands = (g.len() == 3 && is_thousands_head(d0))
                    .then(|| val(&digits_only(&[d0, g])))
                    .flatten();
                if c == b',' && g.len() > 3 {
                    // `2030,2035`: a list, not a decimal
                    push(i, val(d0).into_iter().collect());
                    i = j - g.len();
                    continue;
                }
                push(j, dec.into_iter().chain(thousands).collect());
                i = j;
                continue;
            }
            _ => {
                let groups_ok = seps[..seps.len() - 1].iter().all(|g| g.1.len() == 3);
                let (last_c, last_g) = seps[seps.len() - 1];
                if same_sep && is_thousands_head(d0) && seps.iter().all(|g| g.1.len() == 3) {
                    // 1.234.567 / 1,234,567
                    let all: Vec<&str> = std::iter::once(d0)
                        .chain(seps.iter().map(|g| g.1))
                        .collect();
                    push(j, val(&digits_only(&all)).into_iter().collect());
                    i = j;
                    continue;
                }
                let prev_same = seps[..seps.len() - 1].iter().all(|g| g.0 == seps[0].0);
                if !same_sep
                    && prev_same
                    && seps[0].0 != last_c
                    && groups_ok
                    && is_thousands_head(d0)
                {
                    // 1.234,5 (RO) / 1,234.5 (EN)
                    let int: Vec<&str> = std::iter::once(d0)
                        .chain(seps[..seps.len() - 1].iter().map(|g| g.1))
                        .collect();
                    let t = format!("{}.{last_g}", digits_only(&int));
                    push(j, val(&t).into_iter().collect());
                    i = j;
                    continue;
                }
                if same_sep && first_char == Some(b',') {
                    // a list (`1,2,3`): every group is its own integer
                    push(i, val(d0).into_iter().collect());
                    let mut pos = i;
                    for (_, g) in &seps {
                        let gs = pos + 1;
                        out.push(NumToken {
                            start: gs,
                            end: gs + g.len(),
                            values: g.parse::<f64>().ok().into_iter().collect(),
                        });
                        pos = gs + g.len();
                    }
                    i = j;
                    continue;
                }
                // `1.2.3` / mixed oddities: the first group is a decimal, the rest is parsed on its own
                let t = format!("{d0}.{}", seps[0].1);
                let end = d0_start + d0.len() + 1 + seps[0].1.len();
                push(end, val(&t).into_iter().collect());
                i = end;
                continue;
            }
        }
    }
    out
}

/// Extracts every number in text a person or a model wrote (negative, decimal, RO decimal comma, thousands marks).
/// Ambiguous tokens contribute their primary reading; verification uses all readings (see [`verify_numbers_in_text`]).
pub fn parse_numbers_from_str(s: &str) -> Vec<f64> {
    number_tokens(s)
        .into_iter()
        .filter_map(|t| t.values.first().copied())
        .collect()
}

/// Numbers the fact sheet allows (plus abs / rounded / percent forms of fractions). The old implicit `1, 2, 3`
/// is gone: a model that writes "2 °C" must be citing a number the sheet really contains.
pub fn allowed_numbers(sheet: &FactSheet) -> Vec<f64> {
    let json = serde_json::to_string(sheet).unwrap_or_default();
    let mut raw = parse_numbers_from_json(&json);
    for v in raw.clone() {
        raw.push(v.abs());
        raw.push(v.round());
        if v.abs() <= 1.0 {
            raw.push((v * 100.0).round());
            raw.push(round1(v * 100.0));
            raw.push((v.abs() * 100.0).round());
            // a farmer may round -20.5 % down to "20 %" as well as up
            raw.push((v.abs() * 100.0).floor());
            raw.push((v.abs() * 100.0).ceil());
        }
    }
    raw
}

fn number_allowed(allowed: &[f64], u: f64) -> bool {
    allowed.iter().any(|&a| (u.abs() - a.abs()).abs() <= 0.051)
}

/// C10 rule: every number in `text` must exist in the fact sheet. Returns `(ok, used numbers)`.
pub fn verify_numbers_in_text(sheet: &FactSheet, text: &str) -> (bool, Vec<f64>) {
    verify_numbers_with(&allowed_numbers(sheet), text)
}

fn verify_numbers_with(allowed: &[f64], text: &str) -> (bool, Vec<f64>) {
    let (mut ok, mut used) = (true, Vec::new());
    for t in number_tokens(text) {
        match t.values.iter().find(|&&v| number_allowed(allowed, v)) {
            Some(&v) => used.push(v),
            None => {
                ok = false;
                used.extend(t.values.first().copied());
            }
        }
    }
    (ok, used)
}

/// Physical unit written right after a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Money,
    Temp,
    Pct,
    TPerHa,
    Mm,
    Days,
}

/// Unit named right after (or, for `$`, right before) the number at `[start, end)` of `text`. Lower-case, EN + RO.
pub fn unit_near(text: &str, start: usize, end: usize) -> Option<Unit> {
    if text[..start].ends_with(['$', '€']) {
        return Some(Unit::Money);
    }
    let rest = text[end..].trim_start_matches(' ').to_lowercase();
    let word_end = |n: usize| !rest[n..].starts_with(|c: char| c.is_alphabetic());
    let starts = |p: &str| rest.starts_with(p);
    if starts("$")
        || starts("€")
        || starts("usd")
        || starts("eur")
        || (starts("lei") && word_end(3))
        || (starts("ron") && word_end(3))
    {
        Some(Unit::Money)
    } else if starts("°")
        || starts("º")
        || starts("celsius")
        || starts("degrees")
        || starts("grade")
    {
        Some(Unit::Temp)
    } else if starts("%") || starts("percent") || starts("procent") {
        Some(Unit::Pct)
    } else if starts("t/ha") || starts("tonnes") || starts("tone") || starts("tons") {
        Some(Unit::TPerHa)
    } else if starts("mm") && word_end(2) {
        Some(Unit::Mm)
    } else if starts("days") || starts("zile") || starts("day ") {
        Some(Unit::Days)
    } else {
        None
    }
}

/// One number of the fact sheet with the path it lives at and the unit it is measured in (`None` = unitless).
#[derive(Debug, Clone, PartialEq)]
pub struct Leaf {
    pub path: String,
    pub value: f64,
    pub unit: Option<Unit>,
}

/// Unit of a numeric JSON field, by key; fractions (`dP`, probabilities) also get a x100 percent reading.
fn key_unit(key: &str) -> (Option<Unit>, bool) {
    match key {
        "meanNet" | "deltaNet" | "cvar95" | "meanAnnual" | "mcSeMean" | "worstModelCvar95"
        | "deltaCvar95" | "netUsdHa" | "netLowUsdHa" | "netHighUsdHa" => (Some(Unit::Money), false),
        "dT" => (Some(Unit::Temp), false),
        "carbonTrendPctYr" | "pricePct" => (Some(Unit::Pct), false),
        "erosionTHaYr" | "seasonTHa" | "normalTHa" | "planTHa" | "planLowTHa" | "planHighTHa" => {
            (Some(Unit::TPerHa), false)
        }
        "dP" | "pBadYear2035" | "pRuin" | "deltaPRuin" | "topRiskShare" | "poorHarvestChance" => {
            (None, true)
        }
        _ => (None, false),
    }
}

fn collect_leaves(v: &serde_json::Value, path: &str, key: &str, out: &mut Vec<Leaf>) {
    use serde_json::Value;
    match v {
        Value::Number(n) => {
            let Some(x) = n.as_f64() else { return };
            let (unit, frac) = key_unit(key);
            out.push(Leaf {
                path: path.to_string(),
                value: x,
                unit,
            });
            if frac {
                for p in [x * 100.0, (x * 100.0).floor(), (x * 100.0).ceil()] {
                    out.push(Leaf {
                        path: path.to_string(),
                        value: p,
                        unit: Some(Unit::Pct),
                    });
                }
            }
        }
        Value::String(s) => {
            for t in number_tokens(s) {
                if let Some(&x) = t.values.first() {
                    out.push(Leaf {
                        path: path.to_string(),
                        value: x,
                        unit: unit_near(s, t.start, t.end),
                    });
                }
            }
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                collect_leaves(x, &format!("{path}[{i}]"), key, out);
            }
        }
        Value::Object(m) => {
            for (k, x) in m {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                collect_leaves(x, &p, k, out);
            }
        }
        _ => {}
    }
}

/// Everything needed to ground sentences against one fact sheet, computed once.
#[derive(Debug, Clone)]
pub struct Grounding {
    allowed: Vec<f64>,
    crops: Vec<&'static str>,
    leaves: Vec<Leaf>,
}

/// Why a number in a sentence is not backed by the fact sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberProblem {
    /// The value appears nowhere in the sheet.
    Absent,
    /// The value exists in the sheet, but not with the unit the sentence gives it (`450 t/ha` for a `$/ha` field).
    WrongUnit,
}

impl Grounding {
    pub fn new(sheet: &FactSheet) -> Self {
        let json = serde_json::to_value(sheet).unwrap_or_default();
        let mut leaves = Vec::new();
        collect_leaves(&json, "", "", &mut leaves);
        let mut allowed = allowed_numbers(sheet);
        if sheet.quant.is_some() {
            // CVaR95 is "the average of the worst 5 % of futures" ("1 in 20"): method constants the prompts use in plain
            // words, not data, so a farmer-friendly sentence may state them
            for (v, unit) in [
                (5.0, Some(Unit::Pct)),
                (95.0, Some(Unit::Pct)),
                (20.0, None),
                (1.0, None),
            ] {
                leaves.push(Leaf {
                    path: "quant.tail".into(),
                    value: v,
                    unit,
                });
                allowed.push(v);
            }
        }
        Self {
            allowed,
            crops: crops_mentioned(&json.to_string()),
            leaves,
        }
    }

    /// Crops named in `text` that the sheet never mentions.
    pub fn unverified_crops(&self, text: &str) -> Vec<&'static str> {
        crops_mentioned(text)
            .into_iter()
            .filter(|c| !self.crops.contains(c))
            .collect()
    }

    /// Plain C10 check: every number exists somewhere in the sheet (all readings of ambiguous tokens count).
    pub fn numbers_ok(&self, text: &str) -> bool {
        verify_numbers_with(&self.allowed, text).0
    }

    /// Fact-sheet paths that can back `value` written with `unit` (`None` = no unit written: any leaf).
    pub fn cite_paths(&self, value: f64, unit: Option<Unit>) -> Vec<&str> {
        self.leaves
            .iter()
            .filter(|l| unit.is_none() || l.unit == unit)
            .filter(|l| {
                number_allowed(&[l.value, l.value.round()], value)
                    || (l.value.abs() <= 1.0 && number_allowed(&[(l.value * 100.0).round()], value))
            })
            .map(|l| l.path.as_str())
            .collect()
    }

    /// Per-number grounding of one sentence: each number must (a) exist in the sheet and (b) when the sentence gives it a
    /// unit, exist at a path measured in that unit. `None` = grounded.
    pub fn number_problem(&self, text: &str) -> Option<NumberProblem> {
        for t in number_tokens(text) {
            if !t.values.iter().any(|&v| number_allowed(&self.allowed, v)) {
                return Some(NumberProblem::Absent);
            }
            if let Some(u) = unit_near(text, t.start, t.end) {
                if !t
                    .values
                    .iter()
                    .any(|&v| !self.cite_paths(v, Some(u)).is_empty())
                {
                    return Some(NumberProblem::WrongUnit);
                }
            }
        }
        None
    }
}

/// Crop vocabulary (EN + RO, diacritics folded, lower case): canonical id -> spellings a model might use.
const CROP_TERMS: &[(&str, &[&str])] = &[
    (
        "maize",
        &["maize", "corn", "porumb", "porumbul", "porumbului"],
    ),
    ("soybean", &["soybean", "soybeans", "soy", "soia", "soiei"]),
    ("wheat", &["wheat", "grau", "graul", "graului"]),
    ("barley", &["barley", "orz", "orzul", "orzului"]),
    ("sorghum", &["sorghum", "sorg", "sorgul", "sorgului"]),
    (
        "sunflower",
        &[
            "sunflower",
            "sunflowers",
            "floarea soarelui",
            "floarea-soarelui",
        ],
    ),
    ("pea", &["pea", "peas", "mazare", "mazarea", "mazarii"]),
    ("millet", &["millet", "mei", "meiul", "meiului"]),
    ("rye", &["rye", "secara", "secarei"]),
    ("rapeseed", &["rapeseed", "canola", "rapita", "rapitei"]),
    (
        "potato",
        &["potato", "potatoes", "cartof", "cartofi", "cartofii"],
    ),
    (
        "sugar_beet",
        &["sugar beet", "sugar beets", "sfecla", "sfecla de zahar"],
    ),
    ("oats", &["oat", "oats", "ovaz", "ovazul"]),
    ("alfalfa", &["alfalfa", "lucerna", "lucerne"]),
    ("cotton", &["cotton", "bumbac"]),
    ("rice", &["rice", "orez", "orezul"]),
];

fn fold_ascii(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'ă' | 'â' | 'Ă' | 'Â' => 'a',
            'î' | 'Î' => 'i',
            'ș' | 'ş' | 'Ș' | 'Ş' => 's',
            'ț' | 'ţ' | 'Ț' | 'Ţ' => 't',
            c => c.to_ascii_lowercase(),
        })
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect()
}

/// Canonical ids of crops named in `text` (EN/RO spellings, word-boundary match).
pub fn crops_mentioned(text: &str) -> Vec<&'static str> {
    let words: Vec<String> = fold_ascii(text)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let hay = format!(" {} ", words.join(" "));
    CROP_TERMS
        .iter()
        .filter(|(_, terms)| {
            terms.iter().any(|t| {
                let t = fold_ascii(t);
                let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
                hay.contains(&format!(" {t} "))
            })
        })
        .map(|(id, _)| *id)
        .collect()
}

/// Crops named in `text` that the fact sheet never mentions (rotation, alternatives, why-text). Empty = ok.
pub fn unverified_crops(sheet: &FactSheet, text: &str) -> Vec<&'static str> {
    let allowed = crops_mentioned(&serde_json::to_string(sheet).unwrap_or_default());
    crops_mentioned(text)
        .into_iter()
        .filter(|c| !allowed.contains(c))
        .collect()
}

/// Deterministic fallback explanation (`"ro"` / `"en"`; modes `short`, `plan`, `chat`).
/// "This season / next season" sentences of the template (empty without an outlook or next-season block).
fn season_lines(sheet: &FactSheet, ro: bool) -> String {
    let mut out = String::new();
    if let Some(o) = &sheet.outlook {
        out += &if ro {
            format!(
                "Sezonul {}: {} în {} cam {:.1} t/ha, față de {:.1} t/ha într-un an normal. ",
                o.year, o.crop, o.region, o.season_t_ha, o.normal_t_ha
            )
        } else {
            format!(
                "Season {}: {} in {} at about {:.1} t/ha against {:.1} t/ha in a normal year. ",
                o.year, o.crop, o.region, o.season_t_ha, o.normal_t_ha
            )
        };
    }
    if let Some(n) = &sheet.next_season {
        out += &if ro {
            format!("Sezonul viitor ({}): {} pe această parcelă", n.year, n.crop)
        } else {
            format!("Next season ({}): {} on this field", n.year, n.crop)
        };
        if let (Some(p), Some(lo), Some(hi)) = (n.plan_t_ha, n.plan_low_t_ha, n.plan_high_t_ha) {
            out += &format!(", {p:.1} t/ha ({lo:.1}-{hi:.1})");
        }
        if let Some(v) = n.net_usd_ha {
            out += &if ro {
                format!(", cam {v:.0} $/ha după costuri")
            } else {
                format!(", about {v:.0} $/ha after costs")
            };
        }
        out += ". ";
        if !n.warnings.is_empty() {
            out += &n.warnings.join(" ");
            out += " ";
        }
    }
    out
}

pub fn render_template_explanation(
    sheet: &FactSheet,
    lang: &str,
    mode: &str,
    question: Option<&str>,
) -> String {
    let ro = lang.trim().to_ascii_lowercase().starts_with("ro");
    let why = if sheet.worst_year_why.is_empty() {
        "water stress".to_string()
    } else {
        sheet.worst_year_why.join(", ")
    };
    let alt = sheet.alternatives.first().map_or(String::new(), |a| {
        if ro {
            format!(
                "Alternativa {} ({}) are {} ani proști, schimbă venitul mediu cu {:+.1} $/ha, marjă {:+.1} °C, scor sol {:.1}.",
                a.label, a.rotation, a.bad_years, a.delta_net, a.margin.d_t, a.soil_score
            )
        } else {
            format!(
                "The {} option ({}) has {} bad years, shifts mean net by {:+.1} $/ha, margin {:+.1} °C, soil score {:.1}.",
                a.label, a.rotation, a.bad_years, a.delta_net, a.margin.d_t, a.soil_score
            )
        }
    });
    let rain = round2(sheet.margin.d_p * 100.0);
    let extra = match (&sheet.quant, &sheet.market) {
        (Some(q), Some(m)) => {
            if ro {
                format!(
                    "Pe {} traiectorii ({}): P(an prost 2035) {:.2}, CVaR95 {:.1} $/ha, risc de epuizare {:.2}. La preț {}%: {} ani proști.",
                    q.paths, q.horizon, q.p_bad_year_2035, q.cvar95, q.p_ruin, m.price_pct, m.bad_years_under_shock
                )
            } else {
                format!(
                    "Across {} paths ({}): P(bad year 2035) {:.2}, CVaR95 {:.1} $/ha, ruin probability {:.2}. At a {}% price shock: {} bad years.",
                    q.paths, q.horizon, q.p_bad_year_2035, q.cvar95, q.p_ruin, m.price_pct, m.bad_years_under_shock
                )
            }
        }
        _ => String::new(),
    };
    let driver = sheet.quant.as_ref().and_then(|q| {
        let d = q.top_risk_driver.as_deref()?;
        let share = q.top_risk_share?;
        let name = match (d, ro) {
            ("weather", false) => "weather and soil water",
            ("weather", true) => "vremea și apa din sol",
            ("prices", false) => "crop prices",
            ("prices", true) => "prețul recoltei",
            ("inputCosts", false) => "fertiliser and fuel costs",
            ("inputCosts", true) => "costul îngrășămintelor și motorinei",
            ("trend", false) => "the long-run climate and cost trend",
            ("trend", true) => "tendința pe termen lung a climei și costurilor",
            (_, false) => "insurance",
            (_, true) => "asigurarea",
        };
        let worst = match (&q.worst_climate_model, q.worst_model_cvar95) {
            (Some(m), Some(v)) if ro => {
                format!(" Cel mai rău model climatic: {m} (CVaR95 {v:.1} $/ha).")
            }
            (Some(m), Some(v)) => format!(" Worst climate model: {m} (CVaR95 {v:.1} $/ha)."),
            _ => String::new(),
        };
        Some(if ro {
            format!(
                " Anii cei mai răi vin mai ales din {name} ({:.0}% din pierdere).{worst}",
                share * 100.0
            )
        } else {
            format!(
                " The worst years come mostly from {name} ({:.0}% of the shortfall).{worst}",
                share * 100.0
            )
        })
    });
    let extra = match driver {
        Some(d) if !extra.is_empty() => format!("{extra}{d}"),
        _ => extra,
    };
    let season = season_lines(sheet, ro);
    let prefix = match question {
        Some(q) if !q.trim().is_empty() => {
            if ro {
                "Răspuns bazat pe fișa de fapte: "
            } else {
                "Fact-sheet answer: "
            }
        }
        _ => "",
    };
    let long = mode.eq_ignore_ascii_case("plan");
    if ro {
        format!(
            "{prefix}Pentru {} ({:.2}, {:.2}), rotația {} are {} ani proști (venit mediu {:.1} $/ha, cel mai greu an {} din cauza: {}), marjă {:.1} °C ({:.1}% ploaie). Sol: scor {:.1} ({:+.2}%/an carbon, {:.2} t/ha/an eroziune). {season}{} {} Acesta este un instrument de planificare (planning aid, not a guarantee).",
            sheet.farm.name, sheet.farm.lat, sheet.farm.lon, sheet.rotation, sheet.today.bad_years,
            sheet.today.mean_net, sheet.today.worst_year, why, sheet.margin.d_t, rain,
            sheet.soil.score, sheet.soil.carbon_trend_pct_yr, sheet.soil.erosion_t_ha_yr, alt,
            if long { &extra } else { "" }
        )
    } else {
        format!(
            "{prefix}For {} ({:.2}, {:.2}), rotation {} has {} bad years (mean net {:.1} $/ha, worst year {} due to: {}) and an adaptation margin of {:.1} °C ({:.1}% rain). Soil: score {:.1} ({:+.2}%/yr carbon, {:.2} t/ha/yr erosion). {season}{} {} This is a planning aid, not a guarantee.",
            sheet.farm.name, sheet.farm.lat, sheet.farm.lon, sheet.rotation, sheet.today.bad_years,
            sheet.today.mean_net, sheet.today.worst_year, why, sheet.margin.d_t, rain,
            sheet.soil.score, sheet.soil.carbon_trend_pct_yr, sheet.soil.erosion_t_ha_yr, alt,
            if long { &extra } else { "" }
        )
    }
}

#[cfg(test)]
mod crop_tests {
    use super::*;

    #[test]
    fn finds_crops_in_both_languages() {
        assert_eq!(
            crops_mentioned("Plantează porumb și soia."),
            vec!["maize", "soybean"]
        );
        assert_eq!(
            crops_mentioned("Winter wheat then sugar-beet"),
            vec!["wheat", "sugar_beet"]
        );
        assert!(crops_mentioned("peak heat, cornerstone").is_empty());
    }
}

#[cfg(test)]
mod number_tests {
    use super::*;

    fn vals(s: &str) -> Vec<f64> {
        parse_numbers_from_str(s)
    }

    #[test]
    fn romanian_and_english_number_formats() {
        assert_eq!(vals("1.234,5 lei"), [1234.5]);
        assert_eq!(vals("12,5 t/ha"), [12.5]);
        assert_eq!(vals("3,2%"), [3.2]);
        assert_eq!(vals("1,234.5"), [1234.5]);
        assert_eq!(vals("3.5 $/ha"), [3.5]);
        assert_eq!(vals("-3,5 °C"), [-3.5]);
        assert_eq!(vals("1.234.567 lei"), [1_234_567.0]);
        assert_eq!(vals("1,234,567"), [1_234_567.0]);
        assert_eq!(vals("in 2030, 2035 and 2040"), [2030.0, 2035.0, 2040.0]);
        assert_eq!(vals("years 4,5,6"), [4.0, 5.0, 6.0]);
        assert_eq!(vals("2030,2035"), [2030.0, 2035.0]);
        assert_eq!(vals("ssp 1.2.3"), [1.2, 3.0]);
        assert_eq!(vals("no digits"), Vec::<f64>::new());
    }

    #[test]
    fn lone_three_digit_group_has_both_readings() {
        let t = number_tokens("avem 1,234 ha");
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].values, [1.234, 1234.0]);
        let t = number_tokens("avem 1.234 ha");
        assert_eq!(t[0].values, [1.234, 1234.0]);
        // not a thousands head: only the decimal reading
        assert_eq!(number_tokens("0,123")[0].values, [0.123]);
        assert_eq!(number_tokens("1234,567")[0].values, [1234.567]);
    }

    #[test]
    fn json_numbers_keep_plain_dot_semantics() {
        assert_eq!(
            parse_numbers_from_json("[1,2,3,1234.5,-0.2]"),
            [1.0, 2.0, 3.0, 1234.5, -0.2]
        );
    }

    fn sheet() -> FactSheet {
        serde_json::from_value(serde_json::json!({
            "farm": {"name": "Test", "lat": 45.1, "lon": 25.3, "soil": "loam", "climate": "9.1 °C, 600 mm/yr"},
            "rotation": "maize → soybean",
            "rule": {"badYear": "net < 300 $/ha", "tolerance": "1 year in 5"},
            "today": {"badYears": "4/24", "meanNet": 1234.5, "worstYear": 2012},
            "margin": {"dT": 1.5, "dP": -0.2, "status": "tight", "safeUntil": {"ssp245": "2054", "ssp585": "now"}},
            "worstYearWhy": ["maize: drought (12 stress days)"],
            "alternatives": [],
            "soil": {"score": 55.3, "carbonTrendPctYr": 0.31, "erosionTHaYr": 2.4},
            "sources": ["NASA POWER"]
        }))
        .unwrap()
    }

    #[test]
    fn ro_decimal_formats_verify_against_the_sheet() {
        let s = sheet();
        assert!(verify_numbers_in_text(&s, "Venitul mediu este 1.234,5 $/ha.").0);
        assert!(verify_numbers_in_text(&s, "Mean net is 1,234.5 $/ha.").0);
        assert!(verify_numbers_in_text(&s, "Marja este 1,5 °C.").0);
        assert!(!verify_numbers_in_text(&s, "Venitul mediu este 1.534,5 $/ha.").0);
        // the old implicit 1, 2, 3 no longer pass unless the sheet has them (it has no 3)
        assert!(!verify_numbers_in_text(&s, "Plant 3 crops.").0);
    }

    #[test]
    fn season_and_next_season_reach_the_template_and_verify() {
        let mut v = serde_json::to_value(sheet()).unwrap();
        v["outlook"] = serde_json::json!({"crop": "winter wheat", "region": "Ialomita", "year": 2026,
            "seasonTHa": 5.42, "normalTHa": 4.9, "poorHarvestChance": 0.13});
        v["nextSeason"] = serde_json::json!({"year": 2027, "crop": "sunflower", "rotationCrop": "sunflower",
            "warnings": [], "planTHa": 2.1, "planLowTHa": 1.4, "planHighTHa": 2.8, "netUsdHa": 437.0});
        let s: FactSheet = serde_json::from_value(v).unwrap();
        let text = render_template_explanation(&s, "en", "short", None);
        assert!(text.contains("Next season (2027): sunflower on this field, 2.1 t/ha (1.4-2.8), about 437 $/ha after costs."), "{text}");
        assert!(text.contains("5.4 t/ha"), "{text}");
        assert!(verify_numbers_in_text(&s, &text).0, "{text}");
        let g = Grounding::new(&s);
        assert_eq!(g.number_problem("Plan with 2.1 t/ha next year."), None);
        assert_eq!(g.number_problem("It leaves 437 $/ha after costs."), None);
        assert_eq!(g.number_problem("A poor harvest has a 13% chance."), None);
        // sheets without the new blocks still serialise without them
        assert!(!serde_json::to_string(&sheet())
            .unwrap()
            .contains("nextSeason"));
    }

    #[test]
    fn units_are_tied_to_the_field() {
        let s = sheet();
        let g = Grounding::new(&s);
        assert_eq!(g.number_problem("Mean net is 1234.5 $/ha."), None);
        assert_eq!(g.number_problem("Margin 1.5 °C and 20% less rain."), None);
        assert_eq!(g.number_problem("Erosion 2.4 t/ha/yr."), None);
        assert_eq!(g.number_problem("Soil score 55.3."), None);
        assert_eq!(
            g.number_problem("Mean net is 1234.5 t/ha."),
            Some(NumberProblem::WrongUnit)
        );
        assert_eq!(
            g.number_problem("Margin 1.5 $/ha."),
            Some(NumberProblem::WrongUnit)
        );
        assert_eq!(
            g.number_problem("Margin 987 °C."),
            Some(NumberProblem::Absent)
        );
        assert!(g
            .cite_paths(1234.5, Some(Unit::Money))
            .contains(&"today.meanNet"));
        assert!(g.cite_paths(20.0, Some(Unit::Pct)).contains(&"margin.dP"));
        assert!(g
            .cite_paths(600.0, Some(Unit::Mm))
            .contains(&"farm.climate"));
    }

    #[test]
    fn unit_detection() {
        let at = |s: &str| {
            let t = &number_tokens(s)[0];
            unit_near(s, t.start, t.end)
        };
        assert_eq!(at("12 $/ha"), Some(Unit::Money));
        assert_eq!(at("$12"), Some(Unit::Money));
        assert_eq!(at("12 lei/ha"), Some(Unit::Money));
        assert_eq!(at("12 °C"), Some(Unit::Temp));
        assert_eq!(at("12%"), Some(Unit::Pct));
        assert_eq!(at("12 t/ha"), Some(Unit::TPerHa));
        assert_eq!(at("12 mm"), Some(Unit::Mm));
        assert_eq!(at("12 zile"), Some(Unit::Days));
        assert_eq!(at("12 ani"), None);
        assert_eq!(at("12 minutes"), None);
    }
}
