import { describe, expect, it } from "vitest";
import { createLatestWins } from "./latest-wins";
import { EngineCancelledError } from "./policy";

const gate = () => { let open!: () => void; const p = new Promise<void>((r) => { open = r; }); return { p, open }; };

describe("latest-wins scheduler", () => {
  it("runs one call, replaces the pending one with the newest, and never starts a superseded call", async () => {
    const lw = createLatestWins();
    const started: string[] = [];
    const g = gate();
    const a = lw.schedule("q", async () => { started.push("a"); await g.p; return "a"; });
    const b = lw.schedule("q", async () => { started.push("b"); return "b"; });
    const c = lw.schedule("q", async () => { started.push("c"); return "c"; });
    await expect(b).rejects.toBeInstanceOf(EngineCancelledError);
    g.open();
    expect(await a).toBe("a");
    expect(await c).toBe("c");
    expect(started).toEqual(["a", "c"]);
  });
  it("groups are independent and cancel() drops only the pending call", async () => {
    const lw = createLatestWins();
    const g = gate();
    const a = lw.schedule("one", async () => { await g.p; return 1; });
    const p = lw.schedule("one", async () => 2);
    const other = lw.schedule("two", async () => 3);
    lw.cancel("one");
    await expect(p).rejects.toBeInstanceOf(EngineCancelledError);
    expect(await other).toBe(3);
    g.open();
    expect(await a).toBe(1);
  });
  it("a failing call does not block the group", async () => {
    const lw = createLatestWins();
    await expect(lw.schedule("q", async () => { throw new Error("boom"); })).rejects.toThrow("boom");
    expect(await lw.schedule("q", async () => "ok")).toBe("ok");
  });
});
