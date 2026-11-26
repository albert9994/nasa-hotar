#!/usr/bin/env bash
# Reproduces the committed backtest (docs/backtest.json) and diffs it numerically.
#
#   scripts/bench-repro.sh              # run hotar-bench --json and compare with docs/backtest.json
#   scripts/bench-repro.sh --update     # regenerate docs/backtest.json (and docs/BACKTEST.tables.md) instead
#
# Local script (no CI wiring). Needs cargo and python3. Exit 0 = reproduced within tolerance, 1 = drift,
# 2 = could not run. The scores are deterministic, so the default tolerances only absorb floating-point differences
# between compilers/platforms; loosen them with BENCH_ABS_TOL / BENCH_REL_TOL if you must.
set -euo pipefail
cd "$(dirname "$0")/.."

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

if [[ "${1:-}" == "--update" ]]; then
  cargo run --release -p hotar-bench -- --json docs/backtest.json --md docs/BACKTEST.tables.md >/dev/null
  echo "docs/backtest.json regenerated; update the numbers quoted in docs/BACKTEST.md"
  exit 0
fi

cargo run --release -q -p hotar-bench -- --quiet-load --json "$TMP/new.json" >/dev/null 2>"$TMP/err" \
  || { cat "$TMP/err" >&2; exit 2; }

python3 - docs/backtest.json "$TMP/new.json" <<'PY'
import json, math, os, sys

old, new = (json.load(open(p)) for p in sys.argv[1:3])
abs_tol = float(os.environ.get("BENCH_ABS_TOL", "1e-6"))
rel_tol = float(os.environ.get("BENCH_REL_TOL", "1e-6"))

# provenance names the commit and data that produced the numbers: compared for information, not for drift
# (the commit always differs). A different dataset, however, makes numeric drift expected: say so.
po, pn = old.get("provenance", {}), new.get("provenance", {})
for k in ("dataVersion", "manifestSha256", "protocol"):
    if po.get(k) != pn.get(k):
        print(f"note: provenance.{k} differs: committed {po.get(k)!r} vs now {pn.get(k)!r}")
print(f"committed at git {po.get('gitSha', '?')}, reproduced at git {pn.get('gitSha', '?')}")

drift = []

def walk(a, b, path):
    if isinstance(a, dict) and isinstance(b, dict):
        for k in sorted(set(a) | set(b)):
            if path == "" and k == "provenance":
                continue
            if k not in a or k not in b:
                drift.append(f"{path}/{k}: present on one side only")
            else:
                walk(a[k], b[k], f"{path}/{k}")
    elif isinstance(a, list) and isinstance(b, list):
        if len(a) != len(b):
            drift.append(f"{path}: length {len(a)} vs {len(b)}")
        for i, (x, y) in enumerate(zip(a, b)):
            walk(x, y, f"{path}[{i}]")
    elif isinstance(a, (int, float)) and isinstance(b, (int, float)) and not isinstance(a, bool):
        if not math.isclose(a, b, rel_tol=rel_tol, abs_tol=abs_tol):
            drift.append(f"{path}: {a} vs {b}")
    elif a != b:
        drift.append(f"{path}: {a!r} vs {b!r}")

walk(old, new, "")
if drift:
    print(f"DRIFT: {len(drift)} value(s) differ beyond tolerance (abs {abs_tol}, rel {rel_tol}):")
    for d in drift[:40]:
        print("  ", d)
    sys.exit(1)
print("OK: docs/backtest.json reproduced within tolerance")
PY
