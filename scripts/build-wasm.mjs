#!/usr/bin/env node
// Builds the Rust engine for the browser into packages/engine-wasm (what `pnpm wasm` runs).
//   - cargo profile `release-wasm` (root Cargo.toml): opt-level "s", panic=abort, strip; the native crates keep the speed `release` profile
//   - wasm-pack runs with --no-opt: wasm-pack ignores per-profile wasm-opt settings for custom profiles and runs a bare `-O` that
//     fails on modern rustc output, so the optional Binaryen pass is run here with the right feature flags
//   - then scripts/check-wasm.mjs verifies the result is a real build with every export the app needs
// Env:  HOTAR_WASM_OPT=1          run `wasm-opt -Os` afterwards (off by default: measured +6 % brotli size, -7.5 % raw size)
//       HOTAR_WASM_OPT_LEVEL=s|z  rustc opt-level for the wasm build (default "s", see Cargo.toml; "z" = smaller, ~13 % slower)
import { existsSync, readdirSync, readFileSync, renameSync, statSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";
import { checkWasm } from "./check-wasm.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const out = join(root, "packages", "engine-wasm");
const wasmFile = join(out, "hotar_wasm_bg.wasm");

function findWasmOpt() {
  if (spawnSync("wasm-opt", ["--version"], { stdio: "ignore" }).status === 0) return "wasm-opt";
  // wasm-pack downloads Binaryen into its cache on first use
  for (const dir of [join(homedir(), "Library", "Caches", ".wasm-pack"), join(homedir(), ".cache", ".wasm-pack"), join(process.env.LOCALAPPDATA ?? "", ".wasm-pack")]) {
    if (!existsSync(dir)) continue;
    for (const d of readdirSync(dir)) {
      for (const bin of ["wasm-opt", "wasm-opt.exe"]) {
        const p = join(dir, d, "bin", bin);
        if (d.startsWith("wasm-opt") && existsSync(p)) return p;
      }
    }
  }
  return null;
}

const env = { ...process.env };
if (process.env.HOTAR_WASM_OPT_LEVEL) env.CARGO_PROFILE_RELEASE_WASM_OPT_LEVEL = process.env.HOTAR_WASM_OPT_LEVEL;

console.log("[engine-wasm] wasm-pack build --profile release-wasm ...");
const r = spawnSync(
  "wasm-pack",
  ["build", "crates/hotar-wasm", "--target", "web", "--profile", "release-wasm", "--no-opt", "--out-dir", "../../packages/engine-wasm"],
  { cwd: root, stdio: "inherit", env },
);
if (r.status !== 0) {
  console.error("[engine-wasm] wasm-pack failed");
  process.exit(r.status ?? 1);
}

if (process.env.HOTAR_WASM_OPT === "1") {
  const bin = findWasmOpt();
  if (!bin) console.warn("[engine-wasm] HOTAR_WASM_OPT=1 but wasm-opt (Binaryen) was not found: skipping");
  else {
    const tmp = `${wasmFile}.opt`;
    const o = spawnSync(bin, [wasmFile, "-Os", "--all-features", "-o", tmp], { stdio: "inherit" });
    if (o.status === 0) renameSync(tmp, wasmFile);
    else console.warn("[engine-wasm] wasm-opt failed: keeping the unoptimised module");
  }
}

const bytes = readFileSync(wasmFile);
console.log(`[engine-wasm] hotar_wasm_bg.wasm ${statSync(wasmFile).size} bytes, ${gzipSync(bytes, { level: 9 }).length} gzip -9`);
const problems = checkWasm(out);
if (problems.length) {
  for (const p of problems) console.error(`[engine-wasm] ${p}`);
  process.exit(1);
}
