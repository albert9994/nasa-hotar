//! Candidate enumeration of the rotation optimizer (R13): complete, pool-order independent, no silent cap.

use hotar_core::crops::CROP_IDS;
use hotar_core::optimize::{
    canonicalize_rotation, enumerate_candidates, optimize, optimize_ranked,
};
use hotar_core::*;
use std::collections::BTreeSet;
use std::time::Instant;

fn load_real(id: &str) -> PreparedFarm {
    let p = format!(
        "{}/../../apps/web/public/data/farms/{id}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    prepare_farm_json(&std::fs::read_to_string(p).expect("pack")).expect("prepare")
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_string()).collect()
}

fn key(rot: &[RotationStep]) -> String {
    rot.iter()
        .map(|s| format!("{}{}", s.crop, if s.cover { "+" } else { "" }))
        .collect::<Vec<_>>()
        .join("|")
}

fn binom(n: usize, k: usize) -> usize {
    (0..k).fold(1, |acc, i| acc * (n - i) / (i + 1))
}

/// Combinatorial size of the candidate set for `k` non-fallow crops and `h` (0/1) fallow.
fn expected_count(k: usize, h: usize) -> usize {
    2 * k + 4 * binom(k, 2) + 2 * k * h + 8 * binom(k, 3) + 6 * binom(k, 2) * h
}

/// Independent oracle: every ordered sequence of up to three steps (distinct crops, fallow never covered, at most one cover
/// in a 3-cycle, no bare-fallow monoculture), reduced to its rotation class.
fn brute_force(crops: &[&str]) -> BTreeSet<String> {
    let steps: Vec<RotationStep> = crops
        .iter()
        .flat_map(|&c| {
            let mut v = vec![RotationStep::new(c, false)];
            if c != "fallow" {
                v.push(RotationStep::new(c, true));
            }
            v
        })
        .collect();
    let mut out = BTreeSet::new();
    let mut add = |seq: Vec<RotationStep>| {
        let distinct: BTreeSet<&str> = seq.iter().map(|s| s.crop.as_str()).collect();
        let covers = seq.iter().filter(|s| s.cover).count();
        let ok = distinct.len() == seq.len()
            && !(seq.len() == 1 && seq[0].crop == "fallow")
            && !(seq.len() == 3 && covers > 1);
        if ok {
            out.insert(key(&canonicalize_rotation(&seq)));
        }
    };
    for a in &steps {
        add(vec![a.clone()]);
        for b in &steps {
            add(vec![a.clone(), b.clone()]);
            for c in &steps {
                add(vec![a.clone(), b.clone(), c.clone()]);
            }
        }
    }
    out
}

#[test]
fn ten_crop_pool_enumerates_the_full_combinatorial_count() {
    let pool: Vec<String> = CROP_IDS.iter().map(|s| (*s).to_string()).collect();
    let c = enumerate_candidates(&pool).unwrap();
    // 9 non-fallow crops + fallow: nothing is truncated (the old generator stopped at 520 of 1023)
    assert_eq!(c.len(), expected_count(9, 1));
    assert_eq!(c.len(), 1068);
    let keys: BTreeSet<String> = c.iter().map(|r| key(r)).collect();
    assert_eq!(keys.len(), c.len(), "candidates must be unique");
    assert!(
        c.iter().all(|r| key(&canonicalize_rotation(r)) == key(r)),
        "canonical"
    );
    assert!(c.iter().flatten().all(|s| !(s.crop == "fallow" && s.cover)));
    assert!(c.iter().all(|r| !(r.len() == 1 && r[0].crop == "fallow")));
}

#[test]
fn enumeration_is_independent_of_pool_order() {
    let mut pool: Vec<String> = CROP_IDS.iter().map(|s| (*s).to_string()).collect();
    let base = enumerate_candidates(&pool).unwrap();
    pool.reverse();
    assert_eq!(enumerate_candidates(&pool).unwrap(), base);
    pool.rotate_left(3);
    assert_eq!(enumerate_candidates(&pool).unwrap(), base);
    // duplicates in the pool do not duplicate candidates
    pool.push("maize".into());
    assert_eq!(enumerate_candidates(&pool).unwrap(), base);
    // an empty pool means every crop
    assert_eq!(enumerate_candidates(&[]).unwrap(), base);
}

#[test]
fn small_pools_match_the_exhaustive_brute_force() {
    for crops in [
        vec!["maize", "wheat"],
        vec!["maize", "wheat", "fallow"],
        vec!["pea", "maize", "wheat", "sunflower"],
        vec!["rapeseed", "fallow", "wheat", "pea", "barley"],
    ] {
        let k = crops.iter().filter(|c| **c != "fallow").count();
        let h = crops.len() - k;
        let got = enumerate_candidates(&strings(&crops)).unwrap();
        let got_keys: BTreeSet<String> = got.iter().map(|r| key(r)).collect();
        assert_eq!(got_keys, brute_force(&crops), "{crops:?}");
        assert_eq!(got.len(), expected_count(k, h), "{crops:?}");
    }
}

#[test]
fn the_optimizer_evaluates_every_candidate_of_a_small_pool() {
    let f = load_real("baragan");
    let crops = ["pea", "maize", "wheat", "fallow"];
    let baseline = vec![
        RotationStep::new("maize", false),
        RotationStep::new("wheat", false),
    ];
    let ranked = optimize(
        &f,
        &strings(&crops),
        &SimOptions::default(),
        &Weights::default(),
        &baseline,
        &Constraints::default(),
    )
    .unwrap();
    let ranked_keys: BTreeSet<String> = ranked
        .iter()
        .map(|r| key(&canonicalize_rotation(&r.rot)))
        .collect();
    assert_eq!(ranked_keys, brute_force(&crops));
    assert_eq!(ranked.len(), ranked_keys.len());
    // the head of the ranking is the optimum of the (complete) set under the optimizer's order
    assert!(ranked
        .windows(2)
        .all(|w| (w[0].viable, w[0].score) >= (w[1].viable, w[1].score)));
}

#[test]
fn optimize_ranked_adds_the_tail_rerank_with_the_named_constants() {
    use hotar_core::optimize::{TAIL_RERANK_PATHS, TAIL_RERANK_TOP_N};
    let f = load_real("iowa");
    let baseline = vec![
        RotationStep::new("maize", false),
        RotationStep::new("soybean", false),
    ];
    let pool = strings(&["maize", "soybean", "wheat", "sorghum", "pea"]);
    let (o, w, c) = (
        SimOptions::default(),
        Weights::default(),
        Constraints::default(),
    );
    let ranked = optimize_ranked(&f, &pool, &o, &w, &baseline, &c, None).unwrap();
    let with_tail = ranked.iter().filter(|r| r.tail.is_some()).count();
    assert!(with_tail >= TAIL_RERANK_TOP_N, "{with_tail}");
    assert!(ranked
        .iter()
        .filter_map(|r| r.tail.as_ref())
        .all(|t| t.paths == TAIL_RERANK_PATHS));
    // deterministic: a second run is bit-identical
    let again = optimize_ranked(&f, &pool, &o, &w, &baseline, &c, None).unwrap();
    assert_eq!(
        serde_json::to_string(&ranked).unwrap(),
        serde_json::to_string(&again).unwrap()
    );
}

/// Wall-clock of the full 10-crop Romanian pool (`cargo test --release -p hotar-core --test optimizer_candidates -- --ignored --nocapture`).
#[test]
#[ignore = "timing probe"]
fn timing_ten_crop_pool() {
    let f = load_real("baragan");
    let pool: Vec<String> = CROP_IDS.iter().map(|s| (*s).to_string()).collect();
    let baseline = vec![
        RotationStep::new("maize", false),
        RotationStep::new("wheat", false),
    ];
    let t = Instant::now();
    let ranked = optimize(
        &f,
        &pool,
        &SimOptions::default(),
        &Weights::default(),
        &baseline,
        &Constraints::default(),
    )
    .unwrap();
    eprintln!(
        "optimize 10-crop pool: {} candidates ranked in {:.0} ms",
        ranked.len(),
        t.elapsed().as_secs_f64() * 1e3
    );
}

#[test]
#[ignore = "probe"]
fn top3_probe() {
    for (id, pool) in [
        ("iowa", vec![]),
        ("baragan", vec![]),
        (
            "baragan",
            vec!["maize", "wheat", "sunflower", "soybean", "barley", "pea"],
        ),
    ] {
        let f = load_real(id);
        let pool: Vec<String> = pool.into_iter().map(String::from).collect();
        let baseline = vec![
            RotationStep::new("maize", false),
            RotationStep::new("wheat", false),
        ];
        let ranked = optimize(
            &f,
            &pool,
            &SimOptions::default(),
            &Weights::default(),
            &baseline,
            &Constraints::default(),
        )
        .unwrap();
        let top: Vec<String> = ranked
            .iter()
            .take(3)
            .map(|r| format!("{} {}", rotation_label(&r.rot), r.score))
            .collect();
        eprintln!("{id} pool={} n={} top3={top:?}", pool.len(), ranked.len());
    }
}
