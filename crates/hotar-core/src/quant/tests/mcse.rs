//! Monte-Carlo standard errors under RQMC (ENG-QUANT-007).

use super::*;

fn sd(v: &[f64]) -> f64 {
    let m = v.iter().sum::<f64>() / v.len() as f64;
    (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (v.len() - 1) as f64).sqrt()
}

/// 192 paths without per-model trajectories is 3 complete 64-point replicates (< 4): the reported error must come from
/// independent re-randomisations and agree with the empirical spread of the estimate over seeds. (The old batch means
/// of the single net reported 10.98 against an empirical 8.51 for the mean here: not a valid error either way.)
#[test]
fn small_rqmc_runs_report_the_error_of_independent_rerandomisations() {
    let f = iowa();
    let r = rot(&["maize", "soybean"]);
    let o = SimOptions::default();
    let (mut means, mut ses, mut cvars, mut cvse) = (vec![], vec![], vec![], vec![]);
    for s in 0..16u64 {
        let c = QuantConfig {
            seed: 500 + 13 * s,
            ..cfg(192)
        };
        let q = quant_simulate(&f, std::slice::from_ref(&r), &o, &c, None).unwrap();
        means.push(q[0].mean_annual);
        ses.push(q[0].mc_se.mean_annual);
        cvars.push(q[0].cvar95);
        cvse.push(q[0].mc_se.cvar95);
    }
    let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let (rm, rc) = (avg(&ses) / sd(&means), avg(&cvse) / sd(&cvars));
    assert!(
        (0.6..1.5).contains(&rm),
        "mean: reported {} vs empirical {}",
        avg(&ses),
        sd(&means)
    );
    assert!(
        (0.6..1.6).contains(&rc),
        "cvar95: reported {} vs empirical {}",
        avg(&cvse),
        sd(&cvars)
    );
}

#[test]
fn rerandomisation_changes_only_the_error_and_is_skipped_when_it_is_not_needed() {
    let f = iowa();
    let r = rot(&["maize", "soybean"]);
    let o = SimOptions::default();
    let run = |c: &QuantConfig| {
        quant_simulate(&f, std::slice::from_ref(&r), &o, c, None)
            .unwrap()
            .remove(0)
    };
    // too few replicates: only `mc_se` differs between the two modes
    let small = cfg(128);
    let (on, off) = (
        run(&small),
        run(&QuantConfig {
            mc_se_rerandomise: false,
            ..small.clone()
        }),
    );
    assert_ne!(on.mc_se, off.mc_se);
    assert_eq!(
        QuantResult {
            mc_se: off.mc_se.clone(),
            ..on.clone()
        },
        off
    );
    // 4 complete replicates (fallback climate: 4 x 64 paths): the replicate error is used, the flag is irrelevant
    let enough = cfg(256);
    assert_eq!(
        run(&enough),
        run(&QuantConfig {
            mc_se_rerandomise: false,
            ..enough.clone()
        })
    );
    // the plain PRNG mode keeps its (valid, i.i.d.) batch means
    let prng = QuantConfig {
        rng_mode: RngMode::Prng,
        ..small.clone()
    };
    assert_eq!(
        run(&prng),
        run(&QuantConfig {
            mc_se_rerandomise: false,
            ..prng.clone()
        })
    );
    // a call is reproducible (the re-randomisation seeds derive from the seed)
    assert_eq!(run(&small), on);
}
