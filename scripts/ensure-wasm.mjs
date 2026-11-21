#!/usr/bin/env node
// Makes sure packages/engine-wasm exists before the web app is built or served.
//  1. already built (wasm-pack output present)      -> nothing to do (--require also verifies it is a complete, current build)
//  2. wasm-pack + cargo available                   -> build it (scripts/build-wasm.mjs: size profile `release-wasm`)
//  3. otherwise write an inert placeholder          -> the dev app starts and the engine worker falls back to the labelled TS mock
//
// `--require` (production builds: `pnpm build`, `cf:build`): never write the placeholder, fail the build instead, unless the mock is
// explicitly allowed (HOTAR_ALLOW_MOCK_ENGINE=1 / NEXT_PUBLIC_HOTAR_ALLOW_MOCK=1). A production site must not ship the stand-in by accident.
import { existsSync, mkdirSync, writeFileSync, readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { checkWasm } from "./check-wasm.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const out = join(root, "packages", "engine-wasm");
const js = join(out, "hotar_wasm.js");
const required = process.argv.includes("--require") || process.env.HOTAR_REQUIRE_WASM === "1";
const mockOk = process.env.HOTAR_ALLOW_MOCK_ENGINE === "1" || process.env.NEXT_PUBLIC_HOTAR_ALLOW_MOCK === "1";
const isStub = () => existsSync(js) && readFileSync(js, "utf8").includes("HOTAR_WASM_PLACEHOLDER");

if (existsSync(js) && !isStub()) {
  const problems = required ? checkWasm(out) : [];
  if (!problems.length) process.exit(0);
  for (const p of problems) console.warn(`[engine-wasm] ${p}`); // stale or broken build: rebuild below
}

const has = (cmd) => spawnSync(cmd, ["--version"], { stdio: "ignore" }).status === 0;
if (has("wasm-pack") && has("cargo")) {
  const r = spawnSync(process.execPath, [join(root, "scripts", "build-wasm.mjs")], { cwd: root, stdio: "inherit" });
  if (r.status === 0) process.exit(0);
  console.warn("[engine-wasm] the wasm build failed");
} else {
  console.warn("[engine-wasm] wasm-pack/cargo not found");
}

if (required && !mockOk) {
  console.error("[engine-wasm] no real engine build and the mock is not allowed in this build: install wasm-pack (`cargo install wasm-pack`) and run `pnpm wasm`, or set HOTAR_ALLOW_MOCK_ENGINE=1 AND NEXT_PUBLIC_HOTAR_ALLOW_MOCK=1 to ship the illustrative stand-in knowingly.");
  process.exit(1);
}
console.warn("[engine-wasm] using the placeholder: the app falls back to the TypeScript mock (results are labelled illustrative)");
mkdirSync(out, { recursive: true });
writeFileSync(
  js,
  `// HOTAR_WASM_PLACEHOLDER: run \`pnpm wasm\` to build the real engine. The app falls back to the TypeScript mock (labelled illustrative).
export default async function init() { throw new Error("engine-wasm is not built (run pnpm wasm)"); }
`,
);
// smallest valid WebAssembly module, so bundlers that resolve \`new URL("..._bg.wasm", import.meta.url)\` find a file
writeFileSync(join(out, "hotar_wasm_bg.wasm"), Buffer.from([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]));
