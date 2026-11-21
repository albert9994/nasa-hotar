//! Corpus test of the embedded Rhai rules (C12): every rule runs on a generated corpus without a runtime error, and every
//! rule branch (code) fires at least once. Before this test 7 of the 14 rules were never exercised and an error in a script
//! silently dropped the rule.

use hotar_core::rules::{evaluate_rules, rule_ids, RulesEvaluation};
use hotar_core::*;
use std::collections::{BTreeMap, BTreeSet};

fn farm(
    id: &str,
    slope: f64,
    ph: f64,
    country: Option<&str>,
    grace: Option<f64>,
    pool: &[&str],
) -> PreparedFarm {
    let mut pack = FarmPack {
        meta: FarmMeta {
            id: id.into(),
            slope,
            country: country.map(String::from),
            grace_trend_cm_yr: grace,
            crop_pool: pool.iter().map(|s| (*s).to_string()).collect(),
            ..Default::default()
        },
        ..Default::default()
    };
    pack.weather.insert(
        "2020".into(),
        RawWeatherYear {
            tmax: vec![20.0; 365],
            tmin: vec![8.0; 365],
            prcp: vec![1.0; 365],
            ..Default::default()
        },
    );
    let mut f = prepare_farm(pack).unwrap();
    f.soil.ph = ph;
    f
}

const CROPS: [&str; 10] = [
    "maize",
    "soybean",
    "wheat",
    "sorghum",
    "sunflower",
    "pea",
    "barley",
    "millet",
    "rapeseed",
    "fallow",
];

/// Every rotation of 1..=3 crops (with repeats), each with no cover and with every non-fallow step covered, plus a few
/// 4- and 5-step rotations that reach the "every 3rd year" branches.
fn rotations() -> Vec<Vec<RotationStep>> {
    let mut out: Vec<Vec<RotationStep>> = Vec::new();
    let mut n3 = 0usize;
    let mut push = |seq: &[&str]| {
        for covered in [false, true] {
            out.push(
                seq.iter()
                    .map(|&c| RotationStep::new(c, covered && c != "fallow"))
                    .collect(),
            );
        }
    };
    for a in CROPS {
        push(&[a]);
        for b in CROPS {
            push(&[a, b]);
            for c in CROPS {
                // a third of the 3-step rotations (the interpreter is slow in debug builds); the coverage assertions below
                // are what guarantee that nothing is left unexercised
                n3 += 1;
                if n3.is_multiple_of(3) {
                    push(&[a, b, c]);
                }
            }
        }
    }
    for seq in [
        vec!["sunflower", "wheat", "maize", "soybean"],
        vec!["sunflower", "wheat", "maize", "pea", "barley"],
        vec!["rapeseed", "wheat", "maize", "sunflower", "pea"],
        vec!["rapeseed", "wheat", "maize", "pea"],
        vec!["pea", "wheat", "maize", "wheat"],
        vec!["wheat", "maize", "soybean", "sorghum"],
    ] {
        push(&seq);
    }
    out
}

fn farms() -> Vec<(&'static str, PreparedFarm)> {
    vec![
        // flat, neutral pH, no country: most rules; Corn-Belt id triggers the fallow rule
        ("iowa", farm("iowa", 0.5, 6.6, None, None, &[])),
        // steep, acidic, EU country, groundwater decline, a restricted market pool
        (
            "ro-steep-acid",
            farm(
                "baragan",
                6.0,
                4.5,
                Some("RO"),
                Some(-1.5),
                &["wheat", "maize", "sunflower", "pea"],
            ),
        ),
        // alkaline, mid slope, no id-based special cases
        ("alkaline", farm("custom", 3.5, 8.5, Some("US"), None, &[])),
        // slope exactly where the fallow and erosion rules start
        ("kansas-4pct", farm("kansas", 4.0, 7.0, None, None, &[])),
    ]
}

fn constraint_sets() -> Vec<(&'static str, Constraints)> {
    vec![
        ("default", Constraints::default()),
        (
            "equipment-no-budget",
            Constraints {
                equipment: vec!["grain_drill".into()],
                sellable: vec!["wheat".into(), "barley".into(), "pea".into()],
                ..Default::default()
            },
        ),
        (
            "equipment-with-budget",
            Constraints {
                equipment: vec!["grain_drill".into()],
                max_investment: Some(50_000.0),
                max_cost_per_ha: Some(1.0e9),
                ..Default::default()
            },
        ),
    ]
}

/// `rule id -> codes that must fire somewhere in the corpus`.
fn expected_codes() -> BTreeMap<&'static str, Vec<&'static str>> {
    BTreeMap::from([
        (
            "01_sunflower_break",
            vec![
                "sunflower_back_to_back",
                "sunflower_every_2",
                "sunflower_every_3",
            ],
        ),
        (
            "02_pea_root_rot_break",
            vec!["pea_continuous", "pea_every_2"],
        ),
        (
            "03_continuous_corn",
            vec!["continuous_maize", "back_to_back_maize"],
        ),
        ("04_legume_before_cereal", vec!["legume_before_cereal"]),
        (
            "05_same_family_back_to_back",
            vec!["all_cereal", "grass_back_to_back"],
        ),
        (
            "06_eu_cap_gaec7_diversification",
            vec!["gaec7_violation", "gaec7_qualifies"],
        ),
        (
            "07_cover_crop_erosion_shield",
            vec!["cover_protects_slope", "bare_wide_row_slope"],
        ),
        (
            "08_bare_fallow_slope_penalty",
            vec!["bare_fallow_slope", "fallow_uneconomic"],
        ),
        (
            "09_equipment_fit",
            vec!["missing_equipment_no_budget", "missing_equipment"],
        ),
        ("10_local_market_sellable", vec!["not_sellable"]),
        ("11_soil_ph_limits", vec!["acidic_ph", "alkaline_ph"]),
        ("12_drought_escape_phenology", vec!["drought_escape"]),
        (
            "13_groundwater_irrigation_risk",
            vec!["groundwater_decline"],
        ),
        (
            "14_rapeseed_break",
            vec![
                "rapeseed_back_to_back",
                "rapeseed_sunflower_adjacent",
                "rapeseed_every_2",
                "rapeseed_every_3",
            ],
        ),
    ])
}

fn fired(e: &RulesEvaluation, seen: &mut BTreeMap<String, BTreeSet<String>>) {
    for h in &e.rules {
        seen.entry(h.id.clone())
            .or_default()
            .insert(h.code.clone().unwrap_or_default());
    }
}

/// Runs the whole corpus on one farm; returns the (rule id -> codes) that fired and the number of evaluations.
fn run_farm(
    fname: &str,
    f: &PreparedFarm,
    rots: &[Vec<RotationStep>],
) -> (BTreeMap<String, BTreeSet<String>>, usize) {
    let opts = SimOptions::default();
    let mut seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut evaluations = 0usize;
    for (cname, c) in constraint_sets() {
        // the equipment / market constraint sets only need the short rotations (their rules look at crops, not order)
        for rot in rots.iter().filter(|r| cname == "default" || r.len() <= 2) {
            let resolved = ResolvedRotation::new(rot).unwrap();
            let e = evaluate_rules(f, &resolved, &opts, &c);
            assert!(
                e.rule_errors.is_empty(),
                "rule errors on farm {fname}, constraints {cname}, rotation {}: {:?}",
                rotation_label(rot),
                e.rule_errors
            );
            assert!(
                (-40..=25).contains(&e.total_delta),
                "total_delta {}",
                e.total_delta
            );
            fired(&e, &mut seen);
            evaluations += 1;
        }
    }
    (seen, evaluations)
}

#[test]
fn every_rule_runs_cleanly_and_every_branch_fires_on_the_corpus() {
    let rots = rotations();
    let mut seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut evaluations = 0usize;
    // one thread per farm: the corpus is ~10k evaluations of 14 interpreted scripts
    std::thread::scope(|scope| {
        let handles: Vec<_> = farms()
            .into_iter()
            .map(|(fname, f)| {
                let rots = &rots;
                scope.spawn(move || run_farm(fname, &f, rots))
            })
            .collect();
        for h in handles {
            let (s, n) = h.join().expect("corpus thread");
            evaluations += n;
            for (id, codes) in s {
                seen.entry(id).or_default().extend(codes);
            }
        }
    });
    assert!(evaluations > 5_000, "{evaluations}");

    // every one of the 14 rules fired at least once ...
    for id in rule_ids() {
        assert!(
            seen.contains_key(id),
            "rule {id} never fired on the corpus; fired: {:?}",
            seen.keys()
        );
    }
    // ... and so did every branch of it
    for (id, codes) in expected_codes() {
        let got = &seen[id];
        for code in codes {
            assert!(
                got.contains(code),
                "{id}: branch {code:?} never fired (fired: {got:?})"
            );
        }
    }
}

#[test]
fn rule_hits_are_invariant_under_cyclic_shifts_of_the_rotation() {
    let opts = SimOptions::default();
    let all = farms();
    let sets = constraint_sets();
    // shift invariance of which rule branches fire (the rotation is a cycle)
    for (fname, f) in &all {
        for rot in rotations().iter().filter(|r| r.len() > 1).step_by(29) {
            let base = evaluate_rules(f, &ResolvedRotation::new(rot).unwrap(), &opts, &sets[0].1);
            let key = |e: &RulesEvaluation| -> BTreeSet<(String, Option<String>)> {
                e.rules
                    .iter()
                    .map(|h| (h.id.clone(), h.code.clone()))
                    .collect()
            };
            for shift in 1..rot.len() {
                let mut r2 = rot.clone();
                r2.rotate_left(shift);
                let e2 = evaluate_rules(f, &ResolvedRotation::new(&r2).unwrap(), &opts, &sets[0].1);
                assert_eq!(
                    key(&base),
                    key(&e2),
                    "farm {fname}: {} vs shift {shift}",
                    rotation_label(rot)
                );
                assert_eq!(base.excluded_by, e2.excluded_by);
            }
        }
    }
}

#[test]
fn score_and_ranked_results_carry_no_rule_warnings_on_a_normal_run() {
    use hotar_core::score::compute_score;
    let f = farm("baragan", 2.0, 6.5, Some("RO"), None, &[]);
    let s = compute_score(
        &f,
        &[
            RotationStep::new("maize", false),
            RotationStep::new("wheat", false),
        ],
        &SimOptions::default(),
        &Weights::default(),
        &Constraints::default(),
        None,
    )
    .unwrap();
    assert!(s.warnings.is_empty(), "{:?}", s.warnings);
    // an empty list is not serialized (existing clients see no new key)
    assert!(serde_json::to_value(&s).unwrap().get("warnings").is_none());
}
