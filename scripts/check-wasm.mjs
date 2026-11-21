#!/usr/bin/env node
// Local gate (CI can call it later): fails unless packages/engine-wasm holds a REAL build of crates/hotar-wasm.
//   - hotar_wasm.js must not be the placeholder written by ensure-wasm.mjs when wasm-pack is unavailable
//   - hotar_wasm_bg.wasm must be a valid, non-trivial WebAssembly module
//   - the JS glue must export every function the web engine needs (packages/ui/src/lib/engine/wasm-exports.json), so a stale
//     build can never make the app silently fall back to the TypeScript mock for one feature
// Usage: node scripts/check-wasm.mjs [out-dir]      (default: packages/engine-wasm)
import { existsSync, readFileSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const MIN_WASM_BYTES = 100_000; // the real engine is ~2.5 MB; the placeholder module is 8 bytes

export function loadRequiredExports() {
  const spec = JSON.parse(readFileSync(join(root, "packages", "ui", "src", "lib", "engine", "wasm-exports.json"), "utf8"));
  return spec.required;
}

/** Returns a list of problems (empty = ok). */
export function checkWasm(out = join(root, "packages", "engine-wasm")) {
  const problems = [];
  const js = join(out, "hotar_wasm.js");
  const wasm = join(out, "hotar_wasm_bg.wasm");
  if (!existsSync(js) || !existsSync(wasm)) return [`missing ${js} or ${wasm}: run \`pnpm wasm\``];
  const glue = readFileSync(js, "utf8");
  if (glue.includes("HOTAR_WASM_PLACEHOLDER")) problems.push("hotar_wasm.js is the placeholder written when wasm-pack was missing: run `pnpm wasm`");
  const bytes = readFileSync(wasm);
  if (bytes.length < MIN_WASM_BYTES) problems.push(`hotar_wasm_bg.wasm is only ${statSync(wasm).size} bytes (expected a full engine build)`);
  else if (!WebAssembly.validate(bytes)) problems.push("hotar_wasm_bg.wasm is not a valid WebAssembly module");
  const exported = new Set([...glue.matchAll(/^export function (\w+)/gm)].map((m) => m[1]));
  const missing = loadRequiredExports().filter((n) => !exported.has(n));
  if (missing.length && !glue.includes("HOTAR_WASM_PLACEHOLDER")) problems.push(`hotar_wasm.js lacks required exports: ${missing.join(", ")} (stale build? run \`pnpm wasm\`)`);
  return problems;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const problems = checkWasm(process.argv[2] ? resolve(process.argv[2]) : undefined);
  if (problems.length) {
    for (const p of problems) console.error(`[check-wasm] ${p}`);
    process.exit(1);
  }
  console.log(`[check-wasm] ok: real engine build with all ${loadRequiredExports().length} required exports`);
}
