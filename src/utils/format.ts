/**
 * Formatting, Vietnamese search folding, highlight ranges, OTP extraction, avatar colors,
 * and message grouping utilities matching Android `Format.kt`, `OtpCode.kt`, and `Theme.kt`.
 */

import type { ChatMessage } from "../state/models";

const COMBINING_MARKS_RE = /\p{Mn}+/gu;
const SPACE_RUN_RE = /\s+/g;

/** Lowercase and strip Vietnamese diacritics so "duc" matches "Đức". */
export function foldForSearch(s: string): string {
  return s
    .replace(/[Đđ]/g, "d")
    .normalize("NFD")
    .replace(COMBINING_MARKS_RE, "")
    .toLowerCase();
}

export interface TextRange {
  start: number;
  end: number;
}

/**
 * Finds diacritic-insensitive highlight ranges `[start, end)` in `text` for `query`.
 * Preserves exact original string indices even when NFD decomposition expands characters.
 */
export function findHighlightRanges(text: string, query: string): TextRange[] {
  const needle = foldForSearch(query.trim());
  if (!needle || !text) return [];

  // Map each character index in the folded string back to its original UTF-16 index.
  let folded = "";
  const indexMap: number[] = [];
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    const f = foldForSearch(ch);
    for (let j = 0; j < f.length; j++) {
      folded += f[j];
      indexMap.push(i);
    }
  }

  const ranges: TextRange[] = [];
  let pos = 0;
  while (pos <= folded.length - needle.length) {
    const idx = folded.indexOf(needle, pos);
    if (idx < 0) break;
    const origStart = indexMap[idx];
    const origEnd = indexMap[idx + needle.length - 1] + 1;
    ranges.push({ start: origStart, end: origEnd });
    pos = idx + needle.length;
  }
  return ranges;
}

// ---- OTP extraction (exact port of OtpCode.kt / Rust store.rs) ----

const OTP_STRONG_RE =
  /\b(?:otp|ma\s*(?:xac\s*(?:thuc|nhan)|bao\s*mat|dang\s*nhap|kich\s*hoat|xac\s*minh|giao\s*dich|pin)|verification\s*code|security\s*code|auth(?:entication)?\s*code|confirm(?:ation)?\s*code|passcode|mat\s*khau\s*(?:dung\s*)?mot\s*lan|one[- ]time(?:\s*(?:code|password|pin))?)\b/g;

const OTP_WEAK_RE =
  /(?:^|[.!?:;,]\s*|\byour\s+|\bur\s+|\bsms\s+|\bthe\s+)code\s*(?::|\bis\b)\s*(?:g-)?|\bma\s*:\s*(?:g-)?|\bma\s+cua\s+(?:ban|quy\s+khach|minh)\s*(?:\bla\b|:)\s*(?:g-)?/g;

const OTP_BEFORE_RE =
  /\b(?:(?:la|is)\s+(?:your|the)\s+(?:[a-z]+\s+)?(?:(?:verification|security|login|confirmation|authentication)\s+)?code|(?:la\s+)?(?:otp|ma\s*(?:xac\s*(?:thuc|nhan)|bao\s*mat|dang\s*nhap|kich\s*hoat|xac\s*minh|giao\s*dich)|verification\s*code|security\s*code|passcode)|la\s+ma\s+cua\s+ban)\b/g;

const OTP_TOKEN_RE = /[0-9]+(?:[.,/:\-][0-9]+)*/g;
const OTP_UNIT_AFTER_RE =
  /^\s*(?:d|vnd|dong|usd|eur|k|tr|trieu|nghin|ngan|ty|%)(?:[^a-z0-9]|$)/;
const OTP_ACCOUNT_BEFORE_RE =
  /\b(?:tk|stk|sdt|hotline|tel|phone|account|acc|a\/c|card|cmnd|cccd|mst|tai\s+khoan|so\s+tk|so\s+the)\s*(?:so\b|no\b|number\b)?\s*[:#.]?\s*$/;
const OTP_YEAR_BEFORE_RE = /\b(?:nam|year)\s*$/;
const OTP_SENTENCE_END_RE = /[.!?](?:\s|$)/;
const OTP_WINDOW = 100;
const OTP_BEFORE_WINDOW = 24;

interface OtpToken {
  start: number;
  end: number;
}

function allDigits(s: string): boolean {
  if (!s.length) return false;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c < 48 || c > 57) return false;
  }
  return true;
}

function isAsciiLetter(ch: string): boolean {
  const c = ch.charCodeAt(0);
  return (c >= 97 && c <= 122) || (c >= 65 && c <= 90);
}

function otpCandidate(line: string, toks: OtpToken[], i: number): string | null {
  const t = toks[i];
  const text = line.slice(t.start, t.end);
  const prefix = line.slice(0, t.start);

  if (t.start > 0 && isAsciiLetter(line[t.start - 1])) return null;
  if (t.end < line.length && isAsciiLetter(line[t.end])) return null;
  if (prefix.endsWith("$")) return null;

  let code: string;
  if (allDigits(text) && text.length >= 4 && text.length <= 8) {
    code = text;
  } else if (
    text.length === 7 &&
    text[3] === "-" &&
    allDigits(text.slice(0, 3)) &&
    allDigits(text.slice(4, 7))
  ) {
    code = text.slice(0, 3) + text.slice(4, 7);
  } else if (allDigits(text) && text.length === 3) {
    const next = toks[i + 1];
    if (!next) return null;
    const nextText = line.slice(next.start, next.end);
    const gapOk = next.start === t.end + 1 && line[t.end] === " ";
    if (!(gapOk && allDigits(nextText) && nextText.length === 3)) return null;
    const prev = i > 0 ? toks[i - 1] : null;
    const chainedBefore =
      prev !== null &&
      prev.end + 1 === t.start &&
      line[prev.end] === " " &&
      allDigits(line.slice(prev.start, prev.end)) &&
      prev.end - prev.start <= 3;
    const after = toks[i + 2] ?? null;
    const chainedAfter =
      after !== null &&
      after.start === next.end + 1 &&
      line[next.end] === " " &&
      allDigits(line.slice(after.start, after.end)) &&
      after.end - after.start === 3;
    if (chainedBefore || chainedAfter) return null;
    code = text + nextText;
  } else {
    return null;
  }

  const end = text.length === 3 && allDigits(text) ? toks[i + 1].end : t.end;
  if (end < line.length && isAsciiLetter(line[end])) return null;
  if (
    end < line.length &&
    (line[end] === "." || line[end] === ",") &&
    end + 1 < line.length &&
    line[end + 1] >= "0" &&
    line[end + 1] <= "9"
  ) {
    return null;
  }
  if (OTP_UNIT_AFTER_RE.test(line.slice(end))) return null;
  if (OTP_ACCOUNT_BEFORE_RE.test(prefix)) return null;
  if (
    code.length === 4 &&
    (code.startsWith("19") || code.startsWith("20")) &&
    OTP_YEAR_BEFORE_RE.test(prefix)
  ) {
    return null;
  }
  return code;
}

function otpInLine(line: string): string | null {
  const toks: OtpToken[] = [];
  OTP_TOKEN_RE.lastIndex = 0;
  let tm: RegExpExecArray | null;
  while ((tm = OTP_TOKEN_RE.exec(line)) !== null) {
    toks.push({ start: tm.index, end: tm.index + tm[0].length });
  }
  if (toks.length === 0) return null;

  // 1. Strong keyword followed by first code-like number in same sentence
  OTP_STRONG_RE.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = OTP_STRONG_RE.exec(line)) !== null) {
    const mEnd = m.index + m[0].length;
    const limit = Math.min(line.length, mEnd + OTP_WINDOW);
    for (let i = 0; i < toks.length; i++) {
      const t = toks[i];
      if (t.start < mEnd || t.start > limit) continue;
      if (OTP_SENTENCE_END_RE.test(line.slice(mEnd, t.start))) break;
      const candidate = otpCandidate(line, toks, i);
      if (candidate) return candidate;
    }
  }

  // 2. Weak keyword directly followed by code
  OTP_WEAK_RE.lastIndex = 0;
  while ((m = OTP_WEAK_RE.exec(line)) !== null) {
    const mEnd = m.index + m[0].length;
    const i = toks.findIndex((t) => t.start === mEnd);
    if (i >= 0) {
      const candidate = otpCandidate(line, toks, i);
      if (candidate) return candidate;
    }
  }

  // 3. Code directly before a keyword
  OTP_BEFORE_RE.lastIndex = 0;
  while ((m = OTP_BEFORE_RE.exec(line)) !== null) {
    const mStart = m.index;
    let i = -1;
    for (let k = toks.length - 1; k >= 0; k--) {
      if (toks[k].end <= mStart) {
        i = k;
        break;
      }
    }
    if (i < 0) continue;
    const first =
      i > 0 &&
      toks[i].end - toks[i].start === 3 &&
      toks[i - 1].end + 1 === toks[i].start
        ? i - 1
        : i;
    const gap = line.slice(toks[i].end, mStart);
    if (gap.length > OTP_BEFORE_WINDOW || OTP_SENTENCE_END_RE.test(gap)) continue;
    const candidate = otpCandidate(line, toks, first);
    if (candidate) return candidate;
  }

  return null;
}

/** Extracts a 4–8 digit OTP code (digits only) from message text, or `null`. */
export function extractOtpCode(text: string): string | null {
  if (!text || !text.trim()) return null;
  const folded = foldForSearch(text);
  let prevStrong = false;
  for (const raw of folded.split(/\r?\n/)) {
    const line = raw.trim();
    const hit = otpInLine(line);
    if (hit) return hit;
    if (prevStrong && allDigits(line)) {
      const cand = otpCandidate(line, [{ start: 0, end: line.length }], 0);
      if (cand) return cand;
    }
    OTP_STRONG_RE.lastIndex = 0;
    prevStrong = OTP_STRONG_RE.test(line);
  }
  return null;
}

// ---- Time & Byte Formatting ----

const MINUTE_MS = 60_000;
const HOUR_MS = 60 * MINUTE_MS;
const DAY_MS = 24 * HOUR_MS;

export function dayKey(ts: number): number {
  const d = new Date(ts);
  const startOfYear = new Date(d.getFullYear(), 0, 1).getTime();
  const dayOfYear = Math.floor((d.getTime() - startOfYear) / DAY_MS) + 1;
  return d.getFullYear() * 1000 + dayOfYear;
}

export function sameDay(a: number, b: number): boolean {
  const da = new Date(a);
  const db = new Date(b);
  return (
    da.getFullYear() === db.getFullYear() &&
    da.getMonth() === db.getMonth() &&
    da.getDate() === db.getDate()
  );
}

export function formatClock(ts: number): string {
  const d = new Date(ts);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

export function formatThreadTime(ts: number, now: number = Date.now()): string {
  if (!ts) return "";
  if (sameDay(ts, now)) return formatClock(ts);
  const diff = now - ts;
  if (diff >= 0 && diff < 6 * DAY_MS) {
    return new Date(ts).toLocaleDateString(undefined, { weekday: "short" });
  }
  const d = new Date(ts);
  const dd = String(d.getDate()).padStart(2, "0");
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const yy = String(d.getFullYear()).slice(-2);
  return `${dd}/${mm}/${yy}`;
}

export function formatDay(ts: number, now: number = Date.now()): string {
  if (sameDay(ts, now)) return "Today";
  if (sameDay(ts, now - DAY_MS)) return "Yesterday";
  return new Date(ts).toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
    year: new Date(ts).getFullYear() === new Date(now).getFullYear() ? undefined : "numeric",
  });
}

export function formatPresence(lastOnline: number, now: number = Date.now()): string {
  const ms = lastOnline < 100_000_000_000 ? lastOnline * 1000 : lastOnline;
  const diff = Math.max(0, now - ms);
  if (diff < 5 * MINUTE_MS) return "Active now";
  const mins = Math.floor(diff / MINUTE_MS);
  if (mins < 60) return `Active ${mins}m ago`;
  const hours = Math.floor(diff / HOUR_MS);
  if (hours < 24 && sameDay(ms, now)) return `Active ${hours}h ago`;
  if (sameDay(ms, now - DAY_MS)) return "Active yesterday";
  if (hours < 24) return `Active ${hours}h ago`;
  const days = Math.floor(diff / DAY_MS);
  if (days < 7) return `Active ${days}d ago`;
  return `Active ${new Date(ms).toLocaleDateString(undefined, { month: "short", day: "numeric" })}`;
}

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || !Number.isFinite(bytes) || bytes < 0) return "0 B";
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let val = bytes / 1024;
  let idx = 0;
  while (val >= 1024 && idx < units.length - 1) {
    val /= 1024;
    idx++;
  }
  return `${val < 10 ? val.toFixed(1) : Math.round(val)} ${units[idx]}`;
}

export function formatDuration(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms) || ms <= 0) return "0:00";
  const totalSec = Math.floor(ms / 1000);
  const h = Math.floor(totalSec / 3600);
  const m = Math.floor((totalSec % 3600) / 60);
  const s = totalSec % 60;
  if (h > 0) {
    return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  }
  return `${m}:${String(s).padStart(2, "0")}`;
}

export function initial(name: string): string {
  const trimmed = name.trim();
  if (!trimmed) return "?";
  const first = Array.from(trimmed)[0];
  return first ? first.toUpperCase() : "?";
}

// ---- Exact 12-color AvatarPalette from Theme.kt ----

export interface AvatarColors {
  container: string;
  content: string;
}

export const AVATAR_PALETTE: ReadonlyArray<AvatarColors> = [
  { container: "#DCE5FD", content: "#1F4FD1" }, // blue
  { container: "#D6ECF6", content: "#0B6A96" }, // sky
  { container: "#CFEDE6", content: "#0B6F5C" }, // teal
  { container: "#D9EDD3", content: "#2E7A1E" }, // green
  { container: "#ECEBCB", content: "#6B6512" }, // olive
  { container: "#FCEBC8", content: "#8A5A00" }, // amber
  { container: "#FDDFD0", content: "#B24A12" }, // orange
  { container: "#FBD9DA", content: "#B3261E" }, // red
  { container: "#F9D9EA", content: "#A8216E" }, // pink
  { container: "#EBDDFB", content: "#6D3CC4" }, // purple
  { container: "#E0E0F8", content: "#4A4AB8" }, // indigo
  { container: "#DEE1E6", content: "#4B5563" }, // slate
];

/** Java-compatible String.hashCode() so avatar colors match Android identically. */
export function javaHashCode(str: string): number {
  let h = 0;
  for (let i = 0; i < str.length; i++) {
    h = (Math.imul(31, h) + str.charCodeAt(i)) | 0;
  }
  return h;
}

export function avatarColors(key: string): AvatarColors {
  const n = AVATAR_PALETTE.length;
  const idx = ((javaHashCode(key) % n) + n) % n;
  return AVATAR_PALETTE[idx];
}

export function senderNameColor(key: string, isDark: boolean): string {
  const c = avatarColors(key);
  return isDark ? c.container : c.content;
}

// ---- Delivery, System Labels, Previews, Bubble Grouping ----

export type DeliveryState = "sent" | "delivered" | "read" | null;

export function deliveryState(msg: ChatMessage): DeliveryState {
  if (!msg.isSelf || msg.recalled) return null;
  if (msg.status === "seen" || (msg.seenCount ?? 0) > 0) return "read";
  if (msg.status === "delivered") return "delivered";
  if (msg.status === "sent") return "sent";
  return null;
}

export function statusLabel(msg: ChatMessage): string | null {
  if (!msg.isSelf || msg.recalled) return null;
  if (msg.threadKind === "group" && (msg.seenCount ?? 0) > 0) {
    return `Seen by ${msg.seenCount}`;
  }
  if (msg.status === "seen") return "Seen";
  if (msg.status === "delivered") return "Delivered";
  if (msg.status === "sent") return "Sent";
  return null;
}

export function muteLabel(mutedUntil: number | null | undefined): string {
  if (mutedUntil == null) return "";
  if (mutedUntil === -1) return "Muted until turned on";
  return `Muted until ${formatClock(mutedUntil)}`;
}

const SYSTEM_MSG_TYPES = new Set([
  "chat.call.feedback",
  "chat.system",
  "chat.notice",
  "group.event",
  "chat.list.action",
]);

export function systemMessageLabel(msg: ChatMessage): string | null {
  if (msg.recalled) return null;
  if (msg.attachment?.kind === "call") return null;
  if (msg.msgType === "chat.call.feedback") return "Call audio issue?";
  if (msg.attachment?.poll?.event) {
    const who = msg.isSelf ? "You" : msg.fromName?.trim() || null;
    const q = (msg.attachment.poll.question ?? "").replace(SPACE_RUN_RE, " ").trim();
    if (who && q) return `${who} updated the poll: ${q}`;
    if (who) return `${who} updated a poll`;
    return q ? `Poll updated: ${q}` : "Poll updated";
  }
  const raw = (msg.text || "").replace(SPACE_RUN_RE, " ").trim();
  if (!raw) return null;
  const folded = foldForSearch(raw);
  if (folded.includes("am thanh cuoc goi co van de")) return "Call audio issue?";
  if (folded === "dang nhap zalo tren may tinh thanh cong") return "Logged in to Zalo on PC";
  if (folded === "ban tro thanh thanh vien cua cong dong") return "You joined the community";
  if (folded === "cac ban da tro thanh ban be" || folded === "cac ban da ket ban tren zalo") {
    return "You are now connected on Zalo";
  }
  if (folded === "ban da roi khoi nhom") return "You left the group";
  if (SYSTEM_MSG_TYPES.has(msg.msgType ?? "") || /^\[system\]/i.test(raw)) {
    return raw.replace(/^\[system\]/i, "").trim() || null;
  }
  return null;
}

export function previewMessage(msg: ChatMessage | null | undefined): string {
  if (!msg) return "";
  if (msg.recalled) return "Message recalled";
  const sys = systemMessageLabel(msg);
  if (sys) return sys;
  let raw = msg.text;
  if (!raw || !raw.trim()) {
    const att = msg.attachment;
    if (att) {
      const label =
        att.kind === "photo"
          ? "Photo"
          : att.kind === "video"
            ? "Video"
            : att.kind === "voice"
              ? "Voice message"
              : att.kind === "sticker"
                ? "Sticker"
                : att.kind === "gif"
                  ? "GIF"
                  : att.kind === "poll"
                    ? `Poll: ${att.poll?.question || att.title || ""}`
                    : att.kind === "call"
                      ? att.call?.missed
                        ? "Missed call"
                        : att.call?.video
                          ? "Video call"
                          : "Voice call"
                      : att.title || "Attachment";
      raw = `📎 ${label}`.trim();
    } else {
      raw = "";
    }
  }
  const body = raw.replace(SPACE_RUN_RE, " ").trim();
  if (msg.threadKind !== "group") return body;
  if (msg.isSelf) return `You: ${body}`;
  if (msg.fromName?.trim()) return `${msg.fromName}: ${body}`;
  return body;
}

// ---- Message Bubble Grouping Geometry (5-min runs, 20px / 4px corners) ----

export const GROUP_WINDOW_MS = 5 * 60 * 1000;

export interface BubbleGrouping {
  isFirstInGroup: boolean;
  isLastInGroup: boolean;
  showDayHeader: boolean;
  showSenderName: boolean;
  showAvatar: boolean;
  borderRadius: string;
}

function canGroupMessages(a: ChatMessage, b: ChatMessage): boolean {
  if (a.recalled || b.recalled) return false;
  if (systemMessageLabel(a) || systemMessageLabel(b)) return false;
  if (!sameDay(a.ts, b.ts)) return false;
  if (Boolean(a.isSelf) !== Boolean(b.isSelf)) return false;
  if ((a.fromId || "") !== (b.fromId || "")) return false;
  return Math.abs(b.ts - a.ts) <= GROUP_WINDOW_MS;
}

/**
 * Computes grouping flags & exact M3E asymmetric corner radii (`20px` outer, `4px` inner
 * stacked on the sender side) for a chronological message list.
 */
export function computeBubbleGrouping(
  messages: ChatMessage[],
  isGroupThread: boolean,
): BubbleGrouping[] {
  return messages.map((msg, i) => {
    const prev = i > 0 ? messages[i - 1] : null;
    const next = i < messages.length - 1 ? messages[i + 1] : null;

    const showDayHeader = !prev || !sameDay(prev.ts, msg.ts);
    const groupedWithPrev = prev !== null && canGroupMessages(prev, msg);
    const groupedWithNext = next !== null && canGroupMessages(msg, next);

    const isFirstInGroup = !groupedWithPrev;
    const isLastInGroup = !groupedWithNext;
    const self = Boolean(msg.isSelf);

    // Outgoing (right-aligned): right corners tighten to 4px inside a run.
    // Incoming (left-aligned): left corners tighten to 4px inside a run.
    const tl = !self && !isFirstInGroup ? "4px" : "20px";
    const tr = self && !isFirstInGroup ? "4px" : "20px";
    const br = self && !isLastInGroup ? "4px" : "20px";
    const bl = !self && !isLastInGroup ? "4px" : "20px";

    return {
      isFirstInGroup,
      isLastInGroup,
      showDayHeader,
      showSenderName: isGroupThread && !self && isFirstInGroup,
      showAvatar: isGroupThread && !self && isLastInGroup,
      borderRadius: `${tl} ${tr} ${br} ${bl}`,
    };
  });
}
