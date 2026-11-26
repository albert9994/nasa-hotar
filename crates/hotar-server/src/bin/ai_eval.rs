//! `ai-eval`: offline evaluation of the advisor's answer verifier on frozen fixtures (no LLM, no network).
//!
//! ```text
//! cargo run -p hotar-server --bin ai-eval                      # report on crates/hotar-server/eval/
//! cargo run -p hotar-server --bin ai-eval -- --min-catch 0.9 --max-fp 0.05   # exit 1 below the thresholds (CI)
//! cargo run -p hotar-server --bin ai-eval -- --generate        # rebuild the fixtures from the committed packs
//! ```
//! Thresholds apply to the strongest verifier (the one the server runs).

use hotar_server::eval::{self, Verifier};
use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut dir, mut generate, mut json) = (eval::default_dir(), false, false);
    let (mut min_catch, mut max_fp) = (None::<f64>, None::<f64>);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--generate" => generate = true,
            "--json" => json = true,
            "--dir" => dir = args.next().map(PathBuf::from).unwrap_or(dir),
            "--min-catch" => min_catch = args.next().and_then(|v| v.parse().ok()),
            "--max-fp" => max_fp = args.next().and_then(|v| v.parse().ok()),
            other => {
                eprintln!("unknown argument {other:?}");
                std::process::exit(2);
            }
        }
    }
    if generate {
        match eval::generate(&eval::default_packs_dir())
            .and_then(|f| eval::write(&dir, &f).map(|()| f))
        {
            Ok(f) => eprintln!(
                "wrote {} sheets and {} candidates to {}",
                f.sheets.len(),
                f.candidates.len(),
                dir.display()
            ),
            Err(e) => {
                eprintln!("generate failed: {e}");
                std::process::exit(1);
            }
        }
    }
    let fixtures = match eval::load(&dir) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("cannot load fixtures: {e}");
            std::process::exit(1);
        }
    };
    let reports: Vec<_> = Verifier::ALL
        .iter()
        .map(|v| eval::evaluate(&fixtures, *v))
        .collect();
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&reports).unwrap_or_default()
        );
    } else {
        print!("{}", eval::format_reports(&reports));
    }
    let best = reports.last().expect("three verifiers");
    let mut fail = false;
    if let Some(m) = min_catch.filter(|m| best.catch_rate() < *m) {
        eprintln!("FAIL: catch rate {:.3} < {m}", best.catch_rate());
        fail = true;
    }
    if let Some(m) = max_fp.filter(|m| best.false_positive_rate() > *m) {
        eprintln!(
            "FAIL: false-positive rate {:.3} > {m}",
            best.false_positive_rate()
        );
        fail = true;
    }
    if fail {
        std::process::exit(1);
    }
}
