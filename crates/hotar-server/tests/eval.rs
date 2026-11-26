//! The frozen verifier evaluation (see `hotar_server::eval`): offline, deterministic, no LLM.
//! The thresholds are floors/ceilings for the verifier the server runs; raise them when the verifier improves.

use hotar_server::eval::{self, Verifier};

/// Floors / ceiling for the verifier the server runs (measured: catch 78.3 %, exact 78.3 %, false positives 0 %).
/// The ~22 % that slips through is the `misattributed` kind (a real number attached to the wrong quantity, in the right
/// unit) plus a wrong-unit case on a zero value: a unit-level check cannot see those; the judge call is the second line.
const CATCH_MIN: f64 = 0.75;
const EXACT_CATCH_MIN: f64 = 0.75;
const FP_MAX: f64 = 0.02;

fn fixtures() -> eval::Fixtures {
    eval::load(&eval::default_dir())
        .expect("frozen fixtures (cargo run -p hotar-server --bin ai-eval -- --generate)")
}

#[test]
fn fixtures_are_well_formed() {
    let f = fixtures();
    assert!(f.sheets.len() >= 40, "{} sheets", f.sheets.len());
    assert!(
        f.candidates.len() >= 190,
        "{} candidates",
        f.candidates.len()
    );
    for c in &f.candidates {
        assert!(
            f.sheets.iter().any(|s| s.id == c.sheet),
            "{} names a missing sheet",
            c.id
        );
        assert!(matches!(c.label.as_str(), "clean" | "fault"));
        assert_eq!(c.label == "fault", c.fault_text.is_some(), "{}", c.id);
    }
    for lang in ["ro", "en"] {
        assert!(
            f.candidates
                .iter()
                .any(|c| c.lang == lang && c.label == "clean"),
            "{lang}"
        );
        assert!(
            f.candidates
                .iter()
                .any(|c| c.lang == lang && c.label == "fault"),
            "{lang}"
        );
    }
    let kinds: std::collections::BTreeSet<&str> = f
        .candidates
        .iter()
        .filter(|c| c.label == "fault")
        .map(|c| c.kind.as_str())
        .collect();
    assert!(kinds.len() >= 7, "{kinds:?}");
}

#[test]
fn the_server_verifier_meets_the_agreed_catch_and_false_positive_rates() {
    let f = fixtures();
    let r = eval::evaluate(&f, Verifier::Cited);
    println!("{}", eval::format_reports(std::slice::from_ref(&r)));
    assert!(
        r.catch_rate() >= CATCH_MIN,
        "catch rate {:.3}",
        r.catch_rate()
    );
    assert!(
        r.exact_catch_rate() >= EXACT_CATCH_MIN,
        "exact catch rate {:.3}",
        r.exact_catch_rate()
    );
    assert!(
        r.false_positive_rate() <= FP_MAX,
        "false-positive rate {:.3}: {:?}",
        r.false_positive_rate(),
        r.false_positive_examples
    );
}

#[test]
fn the_audit_fixes_are_measurable() {
    let f = fixtures();
    let legacy = eval::evaluate(&f, Verifier::Legacy);
    let numbers = eval::evaluate(&f, Verifier::Numbers);
    let cited = eval::evaluate(&f, Verifier::Cited);
    // Romanian decimal comma / thousands dot: the pre-audit parser rejected true answers
    assert!(
        legacy.false_positive_rate() > numbers.false_positive_rate() + 0.2,
        "{legacy:?} {numbers:?}"
    );
    // a right number with a wrong unit is only caught by the cited-path check
    let unit = |r: &eval::Report| r.by_kind.get("wrong_unit").copied().unwrap_or_default();
    assert_eq!(unit(&numbers).0, 0, "numbers alone cannot see units");
    // (the rest are values that legitimately exist at a path of that unit too, e.g. a 0.0 margin)
    assert!(
        unit(&cited).0 * 100 >= unit(&cited).1 * 75,
        "cited paths catch most wrong units: {:?}",
        unit(&cited)
    );
}
