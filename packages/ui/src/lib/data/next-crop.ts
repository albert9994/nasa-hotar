// "What do I sow next on this field?" The rotation rules (rules/*.rhai) judge a rotation as an endless loop; a farmer
// starts from the crops that are really on the field. This finds where the field stands in its rotation from the actual
// past years, names the next crop, and checks it against those years with the same break rules (sunflower and rapeseed
// 4-year break, pea root rot, maize after maize, cereal after cereal, rapeseed next to sunflower, legume before a cereal).
// Pure, so it is unit-tested.
import type { CropId } from "@/lib/engine/types";

export type IssueLevel = "danger" | "warn" | "good";
export interface CropIssue {
  code: "back_to_back" | "break_short" | "sclerotinia_pair" | "maize_after_maize" | "cereal_after_cereal" | "legume_before";
  level: IssueLevel;
  crop: CropId;
  /** the earlier crop involved */
  prev?: CropId;
  /** years since that crop was last on the field (1 = last year) */
  years?: number;
  /** recommended break in years */
  need?: number;
}

const CEREALS: CropId[] = ["wheat", "barley", "maize", "sorghum", "millet"];
const LEGUMES: CropId[] = ["pea", "soybean"];
/** crops that need a break of this many years between two crops */
const BREAK: Partial<Record<CropId, number>> = { sunflower: 4, rapeseed: 4, pea: 4 };

/**
 * Break-rule check of sowing `next` after `past` (oldest first, null = unknown). `danger` items mean "don't";
 * `good` items are reasons in favour.
 */
export function checkNext(next: CropId, past: (CropId | null)[]): CropIssue[] {
  const out: CropIssue[] = [];
  if (next === "fallow") return out;
  const last = past[past.length - 1] ?? null;
  const since = (c: CropId) => {
    for (let k = past.length - 1; k >= 0; k--) if (past[k] === c) return past.length - k;
    return null;
  };
  const need = BREAK[next];
  if (last === next && next !== "wheat" && next !== "barley" && next !== "maize") {
    out.push({ code: "back_to_back", level: "danger", crop: next, prev: last, years: 1, need });
  } else if (need) {
    const y = since(next);
    if (y != null && y < need) out.push({ code: "break_short", level: y <= 2 ? "danger" : "warn", crop: next, years: y, need });
  }
  if (last && ((next === "sunflower" && last === "rapeseed") || (next === "rapeseed" && last === "sunflower"))) {
    out.push({ code: "sclerotinia_pair", level: "warn", crop: next, prev: last, years: 1 });
  }
  if (next === "maize" && last === "maize") out.push({ code: "maize_after_maize", level: "warn", crop: next, prev: last, years: 1 });
  else if (last && CEREALS.includes(next) && CEREALS.includes(last)) out.push({ code: "cereal_after_cereal", level: "warn", crop: next, prev: last, years: 1 });
  if (last && LEGUMES.includes(last) && (CEREALS.includes(next) || next === "rapeseed")) out.push({ code: "legume_before", level: "good", crop: next, prev: last, years: 1 });
  return out;
}

/**
 * Where the field stands in `rotation`, judged from the actual crops (`past` + `now`, oldest first): the cyclic offset
 * that matches the most years, recent years weighing more. Returns the crop that follows `now`.
 */
export function nextInRotation(rotation: CropId[], past: (CropId | null)[], now: CropId | null): { next: CropId; matched: number } {
  const n = rotation.length;
  if (!n) throw new Error("empty rotation");
  const seq = [...past, now];
  let best = { k: 0, score: -1, matched: 0 };
  for (let k = 0; k < n; k++) {
    let score = 0, matched = 0;
    seq.forEach((c, j) => {
      if (c && rotation[(k + j) % n] === c) { score += j + 1; matched++; }
    });
    // the current crop pins the position more than any old year
    if (now && rotation[(k + seq.length - 1) % n] === now) score += seq.length * 2;
    if (score > best.score) best = { k, score, matched };
  }
  return { next: rotation[(best.k + seq.length) % n], matched: best.matched };
}

export interface NextSeason {
  /** the rotation's next crop */
  planned: CropId;
  plannedIssues: CropIssue[];
  /** when the planned crop breaks a rule badly: the first crop of the rotation, in order, that does not */
  instead: CropId | null;
  insteadIssues: CropIssue[];
  /** how many of the field's recorded years fit the rotation (0 = the field has not followed it so far) */
  matched: number;
  known: number;
}

export function nextSeason(rotation: CropId[], past: (CropId | null)[], now: CropId | null): NextSeason {
  const { next, matched } = nextInRotation(rotation, past, now);
  const seq = [...past, now];
  const plannedIssues = checkNext(next, seq);
  let instead: CropId | null = null;
  let insteadIssues: CropIssue[] = [];
  if (plannedIssues.some((i) => i.level === "danger")) {
    const start = rotation.indexOf(next);
    for (let s = 1; s < rotation.length; s++) {
      const c = rotation[(start + s) % rotation.length];
      if (c === next) continue;
      const iss = checkNext(c, seq);
      if (!iss.some((i) => i.level === "danger")) { instead = c; insteadIssues = iss; break; }
    }
  }
  return { planned: next, plannedIssues, instead, insteadIssues, matched, known: seq.filter(Boolean).length };
}
