import { describe, expect, it } from "vitest";
import { JitterBuffer, seqDiff } from "../utils/jitterBuffer";

describe("JitterBuffer (16-bit wrapping RTP)", () => {
  it("computes signed 16-bit sequence differences across wrap-around", () => {
    expect(seqDiff(10, 5)).toBe(5);
    expect(seqDiff(0, 65535)).toBe(1);
    expect(seqDiff(65535, 0)).toBe(-1);
    expect(seqDiff(2, 65534)).toBe(4);
  });

  it("reorders out-of-order packets across 65535 -> 0 boundary", () => {
    const jb = new JitterBuffer<string>(3, 16);
    jb.push({ seq: 65534, payload: "a" });
    jb.push({ seq: 0, payload: "c" });
    jb.push({ seq: 65535, payload: "b" });
    jb.push({ seq: 1, payload: "d" });

    expect(jb.pop()).toEqual({ kind: "frame", seq: 65534, payload: "a" });
    expect(jb.pop()).toEqual({ kind: "frame", seq: 65535, payload: "b" });
    expect(jb.pop()).toEqual({ kind: "frame", seq: 0, payload: "c" });
    expect(jb.pop()).toEqual({ kind: "frame", seq: 1, payload: "d" });
    expect(jb.pop()).toEqual({ kind: "empty" });
    expect(jb.getStats().reordered).toBeGreaterThanOrEqual(1);
  });

  it("emits PLC when a packet is lost and drops duplicates & late arrivals", () => {
    const jb = new JitterBuffer<string>(2, 16);
    expect(jb.push({ seq: 100, payload: "p0" })).toBe(true);
    expect(jb.push({ seq: 100, payload: "dup" })).toBe(false);
    expect(jb.push({ seq: 102, payload: "p2" })).toBe(true);

    expect(jb.pop()).toEqual({ kind: "frame", seq: 100, payload: "p0" });
    // seq 101 missing -> PLC
    expect(jb.pop()).toEqual({ kind: "plc", seq: 101 });
    // late arrival for seq 101 rejected
    expect(jb.push({ seq: 101, payload: "too-late" })).toBe(false);
    expect(jb.pop()).toEqual({ kind: "frame", seq: 102, payload: "p2" });

    const stats = jb.getStats();
    expect(stats.plcCount).toBe(1);
    expect(stats.droppedDuplicate).toBe(1);
    expect(stats.droppedLate).toBe(1);
  });
});
