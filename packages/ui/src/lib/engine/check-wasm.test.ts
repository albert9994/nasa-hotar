import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import exportsSpec from "./wasm-exports.json";

// scripts/check-wasm.mjs is the local gate that fails when ensure-wasm wrote the placeholder or the build lacks required exports.
const script = join(__dirname, "../../../../../scripts/check-wasm.mjs");
const { checkWasm } = (await import(/* @vite-ignore */ script)) as { checkWasm(dir: string): string[] };

const dirs: string[] = [];
const fixture = (js: string, wasmBytes: number) => {
  const d = mkdtempSync(join(tmpdir(), "hotar-wasm-"));
  dirs.push(d);
  mkdirSync(d, { recursive: true });
  writeFileSync(join(d, "hotar_wasm.js"), js);
  // valid empty module header + padding custom section is not needed: tiny files fail the size check first
  writeFileSync(join(d, "hotar_wasm_bg.wasm"), Buffer.concat([Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]), Buffer.alloc(Math.max(0, wasmBytes - 8))]));
  return d;
};
afterAll(() => { for (const d of dirs) rmSync(d, { recursive: true, force: true }); });

const glue = (names: readonly string[]) => names.map((n) => `export function ${n}() {}`).join("\n") + "\nexport default function init() {}\n";

describe("scripts/check-wasm.mjs", () => {
  it("fails on the placeholder written when wasm-pack is missing", () => {
    const d = fixture("// HOTAR_WASM_PLACEHOLDER\nexport default async function init() { throw new Error('x'); }\n", 8);
    const problems = checkWasm(d);
    expect(problems.join(" ")).toMatch(/placeholder/);
    expect(problems.join(" ")).toMatch(/bytes/);
  });
  it("fails when a required export is missing from the glue", () => {
    const names = exportsSpec.required.filter((n) => n !== "score");
    const problems = checkWasm(fixture(glue(names), 200_000));
    expect(problems.join(" ")).toMatch(/lacks required exports: score/);
  });
  it("passes a complete build", () => {
    // 200 000 zero bytes after the header is not a valid module, so only the validity problem may remain
    const problems = checkWasm(fixture(glue(exportsSpec.required), 200_000));
    expect(problems.filter((p) => !/not a valid WebAssembly/.test(p))).toEqual([]);
  });
  it("reports a missing build", () => {
    expect(checkWasm(join(tmpdir(), "hotar-wasm-does-not-exist"))[0]).toMatch(/missing/);
  });
});
