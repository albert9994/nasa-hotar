import { describe, expect, it } from "vitest";
import { checkNext, nextInRotation, nextSeason } from "./next-crop";

describe("nextInRotation", () => {
  it("finds the field's place in its rotation from the real years", () => {
    expect(nextInRotation(["sunflower", "wheat", "maize", "wheat"], ["sunflower", "wheat", "maize"], "wheat").next).toBe("sunflower");
    expect(nextInRotation(["maize", "wheat"], ["wheat", "maize", "wheat"], "maize").next).toBe("wheat");
  });
  it("is pinned by the crop in the ground when the past is unknown", () => {
    expect(nextInRotation(["pea", "wheat", "rapeseed"], [null, null, null], "wheat").next).toBe("rapeseed");
  });
  it("starts the rotation where it fits when the field never followed it", () => {
    const r = nextInRotation(["pea", "wheat", "rapeseed"], ["maize", "sunflower", "maize"], "sunflower");
    expect(["pea", "wheat", "rapeseed"]).toContain(r.next);
    expect(r.matched).toBe(0);
  });
});

describe("checkNext", () => {
  it("flags a short sunflower break", () => {
    const i = checkNext("sunflower", ["sunflower", "wheat"]);
    expect(i).toContainEqual(expect.objectContaining({ code: "break_short", level: "danger", years: 2, need: 4 }));
    expect(checkNext("sunflower", ["sunflower", "wheat", "maize", "wheat"]).filter((x) => x.level !== "good")).toEqual([]);
  });
  it("forbids back-to-back rapeseed and warns rapeseed after sunflower", () => {
    expect(checkNext("rapeseed", ["wheat", "rapeseed"])[0]).toMatchObject({ code: "back_to_back", level: "danger" });
    expect(checkNext("rapeseed", ["wheat", "sunflower"])).toContainEqual(expect.objectContaining({ code: "sclerotinia_pair" }));
  });
  it("warns maize after maize and cereal after cereal, praises a legume before wheat", () => {
    expect(checkNext("maize", ["maize"])[0].code).toBe("maize_after_maize");
    expect(checkNext("barley", ["wheat"])[0].code).toBe("cereal_after_cereal");
    expect(checkNext("wheat", ["pea"])[0]).toMatchObject({ code: "legume_before", level: "good" });
  });
});

describe("nextSeason", () => {
  it("proposes another crop of the rotation when the planned one breaks a rule", () => {
    // a two-year sunflower/wheat rotation: sunflower comes back after only one year in between
    const n = nextSeason(["sunflower", "wheat"], [null, null, "sunflower"], "wheat");
    expect(n.planned).toBe("sunflower");
    expect(n.plannedIssues[0].level).toBe("danger");
    expect(n.instead).toBe("wheat");
  });
});
