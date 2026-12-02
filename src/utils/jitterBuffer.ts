/**
 * 16-bit wrapping RTP sequence-number jitter buffer for WebCodecs Opus voice calls.
 * Reorders out-of-order packets, drops duplicates/late packets, and signals PLC
 * (Packet Loss Concealment) when an expected sequence number is missing.
 */

export interface JitterPacket<T = Uint8Array> {
  seq: number; // uint16 (0..65535)
  timestamp?: number;
  payload: T;
}

export interface JitterPopResult<T = Uint8Array> {
  kind: "frame" | "plc" | "empty";
  seq?: number;
  payload?: T;
}

export interface JitterBufferStats {
  received: number;
  played: number;
  plcCount: number;
  droppedLate: number;
  droppedDuplicate: number;
  reordered: number;
  buffered: number;
}

/** Signed 16-bit modular difference `a - b` in `[-32768, 32767]`. */
export function seqDiff(a: number, b: number): number {
  const diff = ((a & 0xffff) - (b & 0xffff)) & 0xffff;
  return diff >= 0x8000 ? diff - 0x10000 : diff;
}

export class JitterBuffer<T = Uint8Array> {
  private readonly targetDepth: number;
  private readonly maxDepth: number;
  private readonly slots = new Map<number, JitterPacket<T>>();
  private initialized = false;
  private primed = false;
  private nextSeq = 0;
  private maxSeqSeen = 0;

  private received = 0;
  private played = 0;
  private plcCount = 0;
  private droppedLate = 0;
  private droppedDuplicate = 0;
  private reordered = 0;

  constructor(targetDepth = 3, maxDepth = 32) {
    this.targetDepth = Math.max(1, targetDepth);
    this.maxDepth = Math.max(this.targetDepth + 2, maxDepth);
  }

  push(packet: JitterPacket<T>): boolean {
    const seq = packet.seq & 0xffff;
    this.received++;

    if (!this.initialized) {
      this.initialized = true;
      this.nextSeq = seq;
      this.maxSeqSeen = seq;
      this.slots.set(seq, { ...packet, seq });
      if (this.slots.size >= this.targetDepth) this.primed = true;
      return true;
    }

    const diffFromNext = seqDiff(seq, this.nextSeq);
    if (diffFromNext < 0) {
      // If we haven't started playing yet, allow an earlier packet to rewind nextSeq
      if (!this.primed && diffFromNext > -this.maxDepth) {
        this.nextSeq = seq;
      } else {
        this.droppedLate++;
        return false;
      }
    }

    if (this.slots.has(seq)) {
      this.droppedDuplicate++;
      return false;
    }

    if (seqDiff(seq, this.maxSeqSeen) < 0) {
      this.reordered++;
    } else {
      this.maxSeqSeen = seq;
    }

    this.slots.set(seq, { ...packet, seq });

    // Evict oldest frames if buffer exceeds maxDepth to bound latency
    while (this.slots.size > this.maxDepth) {
      this.slots.delete(this.nextSeq);
      this.nextSeq = (this.nextSeq + 1) & 0xffff;
    }

    if (!this.primed && this.slots.size >= this.targetDepth) {
      this.primed = true;
    }
    return true;
  }

  pop(): JitterPopResult<T> {
    if (!this.initialized || !this.primed) {
      return { kind: "empty" };
    }

    if (this.slots.size === 0) {
      this.primed = false;
      return { kind: "empty" };
    }

    const expected = this.nextSeq;
    const hit = this.slots.get(expected);
    this.nextSeq = (expected + 1) & 0xffff;

    if (hit) {
      this.slots.delete(expected);
      this.played++;
      return { kind: "frame", seq: expected, payload: hit.payload };
    }

    // Expected frame is missing while newer frames exist -> signal PLC
    this.plcCount++;
    return { kind: "plc", seq: expected };
  }

  reset(): void {
    this.slots.clear();
    this.initialized = false;
    this.primed = false;
    this.nextSeq = 0;
    this.maxSeqSeen = 0;
  }

  getStats(): JitterBufferStats {
    return {
      received: this.received,
      played: this.played,
      plcCount: this.plcCount,
      droppedLate: this.droppedLate,
      droppedDuplicate: this.droppedDuplicate,
      reordered: this.reordered,
      buffered: this.slots.size,
    };
  }
}
