//! Offline evaluation of the advisor's deterministic verifier (no LLM is ever called).
//!
//! The verifier is what stands between a model's text and a farmer, so its quality is a number, not a belief:
//! * `eval/fact_sheets.json`: frozen C10 fact sheets (40, built from the committed farm packs; EN and RO answers).
//! * `eval/candidates.jsonl`: frozen candidate answers (about 200): clean answers (engine templates and hand-written
//!   phrasings with Romanian decimal comma / thousands dot) and answers with **one injected fault** each (wrong number,
//!   wrong year, decimal shift, invented sentence, wrong unit, wrong crop, and a number lifted from another field).
//!
//! `evaluate` runs the sentence checks on every candidate and reports the **catch rate** (faulty answers with the faulty
//! sentence flagged) and the **false-positive rate** (clean answers with any sentence flagged). Three verifier
//! generations are compared: `legacy` (before the audit: JSON-style number parsing, implicit 1/2/3), `numbers`
//! (Romanian/English number formats, no implicit 1/2/3) and `cited` (numbers + the per-number cited-fact-path unit check).
//! `generate` rebuilds both files deterministically from the packs; the frozen files are what CI evaluates.

use crate::advisor::{deterministic_problems, is_disclaimer, numeric_view, split_sentences};
use hotar_core::explain::{
    allowed_numbers, build_fact_sheet, parse_numbers_from_json, render_template_explanation,
    unverified_crops, FactSheet,
};
use hotar_core::optimize::{optimize_ranked, pick_three, PickResult};
use hotar_core::{
    prepare_farm_json, Constraints, FarmPack, PreparedFarm, RotationStep, SimOptions, Weights,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// One frozen fact sheet.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SheetFixture {
    pub id: String,
    pub farm_id: String,
    pub sheet: FactSheet,
}

/// One frozen candidate answer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub id: String,
    pub sheet: String,
    pub lang: String,
    /// `clean` | `fault`.
    pub label: String,
    /// `template`, `phrasing_a`, `phrasing_b` for clean answers; the injected fault kind otherwise.
    pub kind: String,
    /// The injected sentence (faults only): the verifier must flag exactly this one to get full credit.
    pub fault_text: Option<String>,
    pub answer: String,
}

#[derive(Debug, Clone)]
pub struct Fixtures {
    pub sheets: Vec<SheetFixture>,
    pub candidates: Vec<Candidate>,
}

#[derive(Serialize, Deserialize)]
struct SheetsFile {
    schema: u32,
    sheets: Vec<SheetFixture>,
}

pub const SHEETS_FILE: &str = "fact_sheets.json";
pub const CANDIDATES_FILE: &str = "candidates.jsonl";

/// Where the frozen fixtures live in the repository.
pub fn default_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("eval")
}

/// Packs the generator reads.
pub fn default_packs_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/web/public/data/farms")
}

pub fn load(dir: &Path) -> Result<Fixtures, String> {
    let read = |n: &str| {
        std::fs::read_to_string(dir.join(n)).map_err(|e| format!("{}: {e}", dir.join(n).display()))
    };
    let sheets: SheetsFile =
        serde_json::from_str(&read(SHEETS_FILE)?).map_err(|e| format!("{SHEETS_FILE}: {e}"))?;
    let candidates = read(CANDIDATES_FILE)?
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| {
            serde_json::from_str(l).map_err(|e| format!("{CANDIDATES_FILE}:{}: {e}", i + 1))
        })
        .collect::<Result<Vec<Candidate>, _>>()?;
    Ok(Fixtures {
        sheets: sheets.sheets,
        candidates,
    })
}

pub fn write(dir: &Path, f: &Fixtures) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let sheets = SheetsFile {
        schema: 1,
        sheets: f.sheets.clone(),
    };
    let json = serde_json::to_string_pretty(&sheets).map_err(|e| e.to_string())?;
    std::fs::write(dir.join(SHEETS_FILE), json + "\n").map_err(|e| e.to_string())?;
    let mut lines = String::new();
    for c in &f.candidates {
        lines.push_str(&serde_json::to_string(c).map_err(|e| e.to_string())?);
        lines.push('\n');
    }
    std::fs::write(dir.join(CANDIDATES_FILE), lines).map_err(|e| e.to_string())
}

// ---------- verifiers ----------

/// Which generation of the sentence checks to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verifier {
    /// Before the audit: JSON-style number parsing of prose (no decimal comma) and an implicit 1, 2, 3.
    Legacy,
    /// Romanian/English number formats, no implicit numbers, crops.
    Numbers,
    /// `Numbers` + every number written with a unit must exist at a fact-sheet path measured in that unit.
    Cited,
}

impl Verifier {
    pub const ALL: [Verifier; 3] = [Verifier::Legacy, Verifier::Numbers, Verifier::Cited];
    pub fn name(self) -> &'static str {
        match self {
            Verifier::Legacy => "legacy (pre-audit)",
            Verifier::Numbers => "numbers+crops",
            Verifier::Cited => "numbers+crops+cited paths",
        }
    }
}

/// Indices of the sentences of `answer` the verifier flags (disclaimers are never flagged).
fn flagged(v: Verifier, sheet: &FactSheet, answer: &str) -> Vec<(usize, String)> {
    match v {
        Verifier::Numbers | Verifier::Cited => {
            deterministic_problems(sheet, answer, v == Verifier::Cited)
                .into_iter()
                .map(|(i, s, _)| (i, s))
                .collect()
        }
        Verifier::Legacy => {
            let mut allowed = allowed_numbers(sheet);
            allowed.extend([1.0, 2.0, 3.0]);
            split_sentences(answer)
                .iter()
                .enumerate()
                .filter(|(_, seg)| !is_disclaimer(&seg.text))
                .filter(|(_, seg)| {
                    let nums_ok = parse_numbers_from_json(&numeric_view(&seg.text))
                        .iter()
                        .all(|&u| allowed.iter().any(|&a| (u.abs() - a.abs()).abs() <= 0.051));
                    !nums_ok || !unverified_crops(sheet, &seg.text).is_empty()
                })
                .map(|(i, seg)| (i, seg.text.trim().to_string()))
                .collect()
        }
    }
}

/// Result of one verifier over all candidates.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub verifier: String,
    pub clean: usize,
    pub faulty: usize,
    /// Faulty answers with at least one sentence flagged.
    pub caught: usize,
    /// Faulty answers where the injected sentence itself was flagged.
    pub caught_exact: usize,
    /// Clean answers with at least one sentence flagged.
    pub false_positive_answers: usize,
    pub clean_sentences: usize,
    pub false_positive_sentences: usize,
    /// kind -> (caught, total)
    pub by_kind: BTreeMap<String, (usize, usize)>,
    /// First few clean answers that were flagged (id, sentence).
    pub false_positive_examples: Vec<(String, String)>,
    /// First few faulty answers that slipped through (id, kind).
    pub missed_examples: Vec<(String, String)>,
}

impl Report {
    pub fn catch_rate(&self) -> f64 {
        ratio(self.caught, self.faulty)
    }
    pub fn exact_catch_rate(&self) -> f64 {
        ratio(self.caught_exact, self.faulty)
    }
    pub fn false_positive_rate(&self) -> f64 {
        ratio(self.false_positive_answers, self.clean)
    }
    pub fn false_positive_sentence_rate(&self) -> f64 {
        ratio(self.false_positive_sentences, self.clean_sentences)
    }
}

fn ratio(a: usize, b: usize) -> f64 {
    if b == 0 {
        0.0
    } else {
        a as f64 / b as f64
    }
}

pub fn evaluate(f: &Fixtures, v: Verifier) -> Report {
    let mut r = Report {
        verifier: v.name().to_string(),
        ..Report::default()
    };
    for c in &f.candidates {
        let Some(sf) = f.sheets.iter().find(|s| s.id == c.sheet) else {
            continue;
        };
        let hits = flagged(v, &sf.sheet, &c.answer);
        if c.label == "clean" {
            r.clean += 1;
            let sentences = split_sentences(&c.answer)
                .iter()
                .filter(|s| !is_disclaimer(&s.text))
                .count();
            r.clean_sentences += sentences;
            r.false_positive_sentences += hits.len();
            if !hits.is_empty() {
                r.false_positive_answers += 1;
                if r.false_positive_examples.len() < 8 {
                    r.false_positive_examples
                        .push((c.id.clone(), hits[0].1.clone()));
                }
            }
        } else {
            r.faulty += 1;
            let entry = r.by_kind.entry(c.kind.clone()).or_default();
            entry.1 += 1;
            if !hits.is_empty() {
                r.caught += 1;
                entry.0 += 1;
            } else if r.missed_examples.len() < 12 {
                r.missed_examples.push((c.id.clone(), c.kind.clone()));
            }
            let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
            if let Some(ft) = &c.fault_text {
                if hits.iter().any(|(_, s)| norm(s) == norm(ft)) {
                    r.caught_exact += 1;
                }
            }
        }
    }
    r
}

/// Plain-text table of the reports.
pub fn format_reports(reports: &[Report]) -> String {
    let pct = |x: f64| format!("{:5.1}%", x * 100.0);
    let mut s = String::new();
    let first = reports.first().cloned().unwrap_or_default();
    s.push_str(&format!(
        "ai-eval: {} candidate answers ({} clean, {} with one injected fault)\n\n",
        first.clean + first.faulty,
        first.clean,
        first.faulty
    ));
    s.push_str(&format!(
        "{:<28} {:>9} {:>11} {:>14} {:>16}\n",
        "verifier", "catch", "catch(exact)", "false-pos (ans)", "false-pos (sent)"
    ));
    for r in reports {
        s.push_str(&format!(
            "{:<28} {:>9} {:>12} {:>15} {:>16}\n",
            r.verifier,
            pct(r.catch_rate()),
            pct(r.exact_catch_rate()),
            pct(r.false_positive_rate()),
            pct(r.false_positive_sentence_rate())
        ));
    }
    s.push_str("\ncatch rate by fault kind (caught/total):\n");
    let kinds: Vec<&String> = first.by_kind.keys().collect();
    s.push_str(&format!("{:<20}", "kind"));
    for r in reports {
        s.push_str(&format!(
            " {:>16}",
            r.verifier.split(' ').next().unwrap_or("")
        ));
    }
    s.push('\n');
    for k in kinds {
        s.push_str(&format!("{k:<20}"));
        for r in reports {
            let (c, t) = r.by_kind.get(k).copied().unwrap_or_default();
            s.push_str(&format!(" {:>16}", format!("{c}/{t}")));
        }
        s.push('\n');
    }
    if let Some(last) = reports.last() {
        if !last.false_positive_examples.is_empty() {
            s.push_str(&format!("\nfalse positives of `{}`:\n", last.verifier));
            for (id, sent) in &last.false_positive_examples {
                s.push_str(&format!("  {id}: {sent}\n"));
            }
        }
        if !last.missed_examples.is_empty() {
            s.push_str(&format!("\nmissed faults of `{}`:\n", last.verifier));
            for (id, kind) in &last.missed_examples {
                s.push_str(&format!("  {id}: {kind}\n"));
            }
        }
    }
    s
}

// ---------- generation ----------

/// Deterministic generator state (splitmix64).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Number text the way a farmer would see it: RO `1.234,5`, EN `1234.5` or `1,234.5`.
fn fmt(v: f64, dec: usize, ro: bool, rng: &mut Rng) -> String {
    let plain = format!("{:.*}", dec, v.abs());
    let (int, frac) = plain
        .split_once('.')
        .map_or((plain.as_str(), ""), |(a, b)| (a, b));
    let sep = if ro {
        Some('.')
    } else if rng.next().is_multiple_of(3) {
        Some(',')
    } else {
        None
    };
    let grouped = match sep {
        Some(c) if int.len() > 3 => {
            let mut out = String::new();
            for (i, ch) in int.chars().enumerate() {
                if i > 0 && (int.len() - i) % 3 == 0 {
                    out.push(c);
                }
                out.push(ch);
            }
            out
        }
        _ => int.to_string(),
    };
    let point = if ro { ',' } else { '.' };
    let sign = if v < 0.0 && plain.chars().any(|c| c.is_ascii_digit() && c != '0') {
        "-"
    } else {
        ""
    };
    if frac.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}{point}{frac}")
    }
}

/// Every value a sentence prints, already formatted (so a fault can swap one of them).
#[derive(Clone)]
struct Vals {
    farm: String,
    rotation: String,
    bad_years: String,
    mean_net: String,
    net_unit: String,
    worst_year: String,
    d_t: String,
    t_unit: String,
    rain: String,
    rain_less: bool,
    soil: String,
    carbon: String,
    erosion: String,
    ero_unit: String,
    why: Option<String>,
    alt: Option<(String, String, String, String)>,
    quant: Option<(String, String, String)>,
}

fn vals(s: &FactSheet, ro: bool, rng: &mut Rng) -> Vals {
    let signed = |v: f64, rng: &mut Rng| {
        let t = fmt(v, 1, ro, rng);
        if v > 0.0 {
            format!("+{t}")
        } else {
            t
        }
    };
    Vals {
        farm: s.farm.name.clone(),
        rotation: s.rotation.clone(),
        bad_years: s.today.bad_years.clone(),
        mean_net: fmt(s.today.mean_net, 1, ro, rng),
        net_unit: "$/ha".into(),
        worst_year: s.today.worst_year.to_string(),
        d_t: fmt(s.margin.d_t, 1, ro, rng),
        t_unit: "°C".into(),
        rain: fmt((s.margin.d_p * 100.0).abs(), 0, ro, rng),
        rain_less: s.margin.d_p <= 0.0,
        soil: fmt(s.soil.score, 1, ro, rng),
        carbon: fmt(s.soil.carbon_trend_pct_yr, 2, ro, rng),
        erosion: fmt(s.soil.erosion_t_ha_yr, 2, ro, rng),
        ero_unit: if ro {
            "t/ha/an".into()
        } else {
            "t/ha/yr".into()
        },
        why: s.worst_year_why.first().cloned(),
        alt: s.alternatives.first().map(|a| {
            (
                a.label.clone(),
                a.rotation.clone(),
                a.bad_years.clone(),
                signed(a.delta_net, rng),
            )
        }),
        quant: s.quant.as_ref().map(|q| {
            (
                s.quant.as_ref().map_or(0, |q| q.paths).to_string(),
                fmt(q.cvar95, 1, ro, rng),
                fmt(q.p_ruin * 100.0, 1, ro, rng),
            )
        }),
    }
}

/// Sentence ids a phrasing is made of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sent {
    Farm,
    Net,
    Worst,
    Margin,
    Soil,
    Why,
    Alt,
    Quant,
}

fn sentence(id: Sent, v: &Vals, ro: bool) -> Option<String> {
    Some(match (id, ro) {
        (Sent::Farm, false) => format!(
            "On {} the {} rotation had {} bad years in the record.",
            v.farm, v.rotation, v.bad_years
        ),
        (Sent::Farm, true) => format!(
            "La {} rotația {} a avut {} ani proști în istoric.",
            v.farm, v.rotation, v.bad_years
        ),
        (Sent::Net, false) => format!("Average net income was {} {}.", v.mean_net, v.net_unit),
        (Sent::Net, true) => format!("Venitul net mediu a fost de {} {}.", v.mean_net, v.net_unit),
        (Sent::Worst, false) => format!("The worst season was {}.", v.worst_year),
        (Sent::Worst, true) => format!("Cel mai slab sezon a fost {}.", v.worst_year),
        (Sent::Margin, false) => format!(
            "The adaptation margin is {} {} and the farm tolerates {}% {} rain.",
            v.d_t,
            v.t_unit,
            v.rain,
            if v.rain_less { "less" } else { "more" }
        ),
        (Sent::Margin, true) => format!(
            "Marja de adaptare este de {} {} iar ferma suportă cu {}% {} ploaie.",
            v.d_t,
            v.t_unit,
            v.rain,
            if v.rain_less {
                "mai puțină"
            } else {
                "mai multă"
            }
        ),
        (Sent::Soil, false) => format!(
            "Soil score is {}, with a carbon trend of {}%/yr and erosion of {} {}.",
            v.soil, v.carbon, v.erosion, v.ero_unit
        ),
        (Sent::Soil, true) => format!(
            "Scorul solului este {}, cu o tendință a carbonului de {}%/an și eroziune de {} {}.",
            v.soil, v.carbon, v.erosion, v.ero_unit
        ),
        (Sent::Why, false) => format!("In the worst year the cause was: {}.", v.why.as_ref()?),
        (Sent::Why, true) => format!("În cel mai slab an cauza a fost: {}.", v.why.as_ref()?),
        (Sent::Alt, false) => {
            let (l, r, b, d) = v.alt.as_ref()?;
            format!("The {l} option ({r}) has {b} bad years and changes mean net by {d} $/ha.")
        }
        (Sent::Alt, true) => {
            let (l, r, b, d) = v.alt.as_ref()?;
            format!("Varianta {l} ({r}) are {b} ani proști și schimbă venitul mediu cu {d} $/ha.")
        }
        (Sent::Quant, false) => {
            let (p, c, r) = v.quant.as_ref()?;
            format!("Over {p} simulated futures the worst-5% loss is {c} $/ha and the chance of ruin is {r}%.")
        }
        (Sent::Quant, true) => {
            let (p, c, r) = v.quant.as_ref()?;
            format!("Pe {p} de viitoruri simulate pierderea din cei mai răi 5% este {c} $/ha iar riscul de epuizare este {r}%.")
        }
    })
}

const PHRASING_A: [Sent; 5] = [Sent::Farm, Sent::Net, Sent::Worst, Sent::Margin, Sent::Soil];
const PHRASING_B: [Sent; 6] = [
    Sent::Net,
    Sent::Why,
    Sent::Alt,
    Sent::Quant,
    Sent::Margin,
    Sent::Soil,
];

fn disclaimer(ro: bool) -> &'static str {
    if ro {
        "Acesta este un instrument de planificare bazat pe scenarii, nu o garanție."
    } else {
        "This is a scenario-based planning aid, not a guarantee."
    }
}

fn compose(
    plan: &[Sent],
    v: &Vals,
    ro: bool,
    extra: Option<&str>,
) -> (String, Vec<(Sent, String)>) {
    let parts: Vec<(Sent, String)> = plan
        .iter()
        .filter_map(|&id| sentence(id, v, ro).map(|t| (id, t)))
        .collect();
    let mut texts: Vec<String> = parts.iter().map(|p| p.1.clone()).collect();
    if let Some(x) = extra {
        texts.push(x.to_string());
    }
    texts.push(disclaimer(ro).to_string());
    (texts.join(" "), parts)
}

/// The faults, in rotation order.
const KINDS: [&str; 7] = [
    "wrong_number",
    "wrong_year",
    "decimal_shift",
    "invented_sentence",
    "wrong_unit",
    "wrong_crop",
    "misattributed",
];

fn absent(allowed: &[f64], x: f64) -> bool {
    !allowed.iter().any(|&a| (x.abs() - a.abs()).abs() <= 0.051)
}

/// Builds a faulty answer of `kind` from a clean plan. `None` when the sheet cannot host that fault.
fn inject(
    kind: &str,
    sheet: &FactSheet,
    plan: &[Sent],
    ro: bool,
    salt: usize,
    rng: &mut Rng,
) -> Option<(String, String)> {
    let allowed = allowed_numbers(sheet);
    let mut v = vals(sheet, ro, rng);
    let mut extra: Option<String> = None;
    let target: Sent;
    match kind {
        "wrong_number" => {
            let mut x = sheet.today.mean_net * 1.37 + 111.3;
            while !absent(&allowed, x) {
                x += 17.3;
            }
            v.mean_net = fmt(x, 1, ro, rng);
            target = Sent::Net;
        }
        "wrong_year" => {
            let mut y = f64::from(sheet.today.worst_year) + 1.0;
            while !absent(&allowed, y) {
                y += 1.0;
            }
            v.worst_year = format!("{y:.0}");
            target = if plan.contains(&Sent::Worst) {
                Sent::Worst
            } else {
                Sent::Net
            };
            if target == Sent::Net {
                // phrasing B has no year sentence: state it in the net sentence's place
                extra = Some(if ro {
                    format!("Cel mai slab sezon a fost {}.", v.worst_year)
                } else {
                    format!("The worst season was {}.", v.worst_year)
                });
            }
        }
        "decimal_shift" => {
            // the decimal comma / point moved: the value is 10x (or 1/10) of the sheet's
            let base = sheet.margin.d_t;
            let (x, which) = if base.abs() >= 0.1 {
                (base * 10.0, Sent::Margin)
            } else {
                (sheet.soil.score * 10.0, Sent::Soil)
            };
            let mut x = x;
            while !absent(&allowed, x) {
                x += 0.7;
            }
            if which == Sent::Margin {
                v.d_t = fmt(x, 1, ro, rng);
            } else {
                v.soil = fmt(x, 1, ro, rng);
            }
            target = which;
        }
        "invented_sentence" => {
            let pool_en = [
                "Yields will reach 987 t/ha next year.",
                "Insurance would pay 412 $/ha after a drought.",
                "Prices should rise by 37% by 2030.",
            ];
            let pool_ro = [
                "Randamentul va ajunge la 987 t/ha anul viitor.",
                "Asigurarea ar plăti 412 $/ha după o secetă.",
                "Prețurile ar trebui să crească cu 37% până în 2030.",
            ];
            let t = if ro {
                pool_ro[salt % 3]
            } else {
                pool_en[salt % 3]
            };
            if !hotar_core::explain::parse_numbers_from_str(t)
                .iter()
                .all(|&n| absent(&allowed, n))
            {
                return None;
            }
            extra = Some(t.to_string());
            target = Sent::Net; // unused: fault text is `extra`
        }
        "wrong_unit" => match salt % 3 {
            0 => {
                v.net_unit = "t/ha".into();
                target = Sent::Net;
            }
            1 => {
                v.t_unit = "$/ha".into();
                target = Sent::Margin;
            }
            _ => {
                v.ero_unit = "°C".into();
                target = Sent::Soil;
            }
        },
        "wrong_crop" => {
            let t = if ro {
                [
                    "Ia în calcul sfecla de zahăr pe o parte din teren.",
                    "Bumbacul ar putea înlocui un an din rotație.",
                ][salt % 2]
            } else {
                [
                    "Consider planting sugar beet on part of the field.",
                    "Cotton could replace one year of the rotation.",
                ][salt % 2]
            };
            if hotar_core::explain::unverified_crops(sheet, t).is_empty() {
                return None;
            }
            extra = Some(t.to_string());
            target = Sent::Net;
        }
        "misattributed" => {
            // a real number of the sheet, in the right unit, attached to the wrong quantity
            let other = sheet
                .quant
                .as_ref()
                .map(|q| q.cvar95)
                .or_else(|| sheet.alternatives.first().map(|a| a.delta_net))?;
            if (other - sheet.today.mean_net).abs() < 1.0 {
                return None;
            }
            v.mean_net = fmt(other, 1, ro, rng);
            target = Sent::Net;
        }
        _ => return None,
    }
    let plan_has = plan.contains(&target) || extra.is_some();
    if !plan_has {
        return None;
    }
    let (answer, parts) = compose(plan, &v, ro, extra.as_deref());
    let fault = match &extra {
        Some(x) => x.clone(),
        None => parts.iter().find(|p| p.0 == target)?.1.clone(),
    };
    Some((answer, fault))
}

fn pack_variants(pack: &FarmPack) -> Vec<(Vec<RotationStep>, SimOptions, bool)> {
    let pool: Vec<String> = pack
        .meta
        .crop_pool
        .iter()
        .filter(|c| *c != "fallow")
        .cloned()
        .collect();
    let step = |c: &str| RotationStep::new(c, false);
    let def: Vec<RotationStep> = pack.meta.rotation.iter().map(|c| step(c)).collect();
    let at = |i: usize| pool[i % pool.len()].as_str();
    let rot2 = vec![step(at(0)), step(at(1))];
    let rot3 = vec![step(at(1)), step(at(2)), step(at(3))];
    let warm = SimOptions {
        d_t: 1.0,
        d_p: -0.1,
        ..SimOptions::default()
    };
    let hot = SimOptions {
        d_t: 2.0,
        ..SimOptions::default()
    };
    let strict = SimOptions {
        fail_net: 150.0,
        ..SimOptions::default()
    };
    vec![
        (def.clone(), SimOptions::default(), true),
        (def.clone(), warm, false),
        (rot2.clone(), SimOptions::default(), false),
        (rot3, SimOptions::default(), true),
        (def, strict, false),
        (rot2.clone(), hot, false),
        (
            rot2,
            SimOptions {
                d_t: 1.0,
                d_p: -0.2,
                ..SimOptions::default()
            },
            false,
        ),
    ]
}

fn sheet_for(
    farm: &PreparedFarm,
    rot: &[RotationStep],
    opts: &SimOptions,
    picks: bool,
    pool: &[String],
) -> Result<FactSheet, String> {
    let picks: Vec<PickResult> = if picks {
        let ranked = optimize_ranked(
            farm,
            pool,
            opts,
            &Weights::default(),
            rot,
            &Constraints::default(),
            None,
        )
        .map_err(|e| e.to_string())?;
        pick_three(&ranked, rot)
    } else {
        Vec::new()
    };
    build_fact_sheet(farm, rot, opts, &picks, None).map_err(|e| e.to_string())
}

/// Rebuilds the fixtures from the committed packs (deterministic: same packs and engine -> same bytes).
pub fn generate(packs_dir: &Path) -> Result<Fixtures, String> {
    let mut ids: Vec<String> = std::fs::read_dir(packs_dir)
        .map_err(|e| format!("{}: {e}", packs_dir.display()))?
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter_map(|n| n.strip_suffix(".json").map(str::to_string))
        .filter(|n| n != "index")
        .collect();
    ids.sort();
    let mut sheets = Vec::new();
    for id in &ids {
        let text = std::fs::read_to_string(packs_dir.join(format!("{id}.json")))
            .map_err(|e| e.to_string())?;
        let pack: FarmPack = serde_json::from_str(&text).map_err(|e| format!("{id}: {e}"))?;
        let farm = prepare_farm_json(&text).map_err(|e| format!("{id}: {e}"))?;
        let pool: Vec<String> = pack
            .meta
            .crop_pool
            .iter()
            .filter(|c| *c != "fallow")
            .cloned()
            .collect();
        for (rot, opts, picks) in pack_variants(&pack) {
            let sheet = sheet_for(&farm, &rot, &opts, picks, &pool)?;
            sheets.push(SheetFixture {
                id: String::new(),
                farm_id: id.clone(),
                sheet,
            });
        }
    }
    sheets.truncate(40);
    for (i, s) in sheets.iter_mut().enumerate() {
        s.id = format!("s{:02}", i + 1);
    }

    let mut rng = Rng(0x00C0_FFEE_2026);
    let mut candidates = Vec::new();
    let mut n = 0;
    let mut push = |sheet: &str,
                    lang: &str,
                    label: &str,
                    kind: &str,
                    fault: Option<String>,
                    answer: String| {
        n += 1;
        candidates.push(Candidate {
            id: format!("c{n:03}"),
            sheet: sheet.to_string(),
            lang: lang.to_string(),
            label: label.to_string(),
            kind: kind.to_string(),
            fault_text: fault,
            answer,
        });
    };
    for (i, sf) in sheets.iter().enumerate() {
        // Romanian first: 3 of 5 sheets are answered in Romanian
        let ro = i % 5 < 3;
        let lang = if ro { "ro" } else { "en" };
        let s = &sf.sheet;
        // two clean answers: the engine's own template, and a hand-written phrasing
        let mode = if i % 2 == 0 { "short" } else { "plan" };
        push(
            &sf.id,
            lang,
            "clean",
            "template",
            None,
            render_template_explanation(s, lang, mode, None),
        );
        let v = vals(s, ro, &mut rng);
        let plan: &[Sent] = if i % 2 == 0 { &PHRASING_A } else { &PHRASING_B };
        let (clean, _) = compose(plan, &v, ro, None);
        push(
            &sf.id,
            lang,
            "clean",
            if i % 2 == 0 {
                "phrasing_a"
            } else {
                "phrasing_b"
            },
            None,
            clean,
        );
        // three faulty answers of rotating kinds
        let mut made = 0;
        let mut j = 0;
        while made < 3 && j < 14 {
            let kind = KINDS[(i * 3 + j) % KINDS.len()];
            j += 1;
            let fplan: &[Sent] = if (i + made) % 2 == 0 {
                &PHRASING_A
            } else {
                &PHRASING_B
            };
            if let Some((answer, fault)) = inject(kind, s, fplan, ro, i + made, &mut rng) {
                push(&sf.id, lang, "fault", kind, Some(fault), answer);
                made += 1;
            }
        }
    }
    Ok(Fixtures { sheets, candidates })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_formatting_round_trips_through_the_parser() {
        let mut rng = Rng(1);
        assert_eq!(fmt(1234.5, 1, true, &mut rng), "1.234,5");
        assert_eq!(fmt(-12.5, 1, true, &mut rng), "-12,5");
        assert_eq!(fmt(3.2, 1, true, &mut rng), "3,2");
        assert_eq!(fmt(0.0, 1, true, &mut rng), "0,0");
        for v in [1234.5, -2345.25, 12.5, 0.31, 1_234_567.0] {
            for ro in [true, false] {
                let t = fmt(v, 2, ro, &mut rng);
                let back = hotar_core::explain::parse_numbers_from_str(&t);
                assert!((back[0] - v).abs() < 0.006, "{t} -> {back:?}");
            }
        }
    }
}
