import { describe, expect, it } from "vitest";
import type { ChatMessage } from "../state/models";
import {
  AVATAR_PALETTE,
  avatarColors,
  computeBubbleGrouping,
  extractOtpCode,
  findHighlightRanges,
  foldForSearch,
  formatBytes,
  initial,
} from "../utils/format";

describe("Vietnamese search folding & highlights", () => {
  it("folds Vietnamese diacritics and đ/Đ", () => {
    expect(foldForSearch("Nguyễn Đức")).toBe("nguyen duc");
    expect(foldForSearch("ĐÀ NẴNG")).toBe("da nang");
    expect(foldForSearch("Phở bò tái nạm")).toBe("pho bo tai nam");
  });

  it("finds diacritic-insensitive highlight ranges with exact original indices", () => {
    const text = "Chào anh Nguyễn Đức, gặp Đức lúc 5h nhé!";
    const ranges = findHighlightRanges(text, "duc");
    expect(ranges).toHaveLength(2);
    expect(text.slice(ranges[0].start, ranges[0].end)).toBe("Đức");
    expect(text.slice(ranges[1].start, ranges[1].end)).toBe("Đức");
  });
});

describe("OTP code extraction vectors", () => {
  it("extracts codes after strong Vietnamese and English keywords", () => {
    expect(extractOtpCode("Mã xác thực OTP của bạn là 482910.")).toBe("482910");
    expect(extractOtpCode("Your verification code is 739 201")).toBe("739201");
    expect(extractOtpCode("Passcode: 482-910 (valid 2 mins)")).toBe("482910");
    expect(extractOtpCode("Mã bảo mật đăng nhập:\n994120")).toBe("994120");
  });

  it("extracts codes after weak keywords and before keywords", () => {
    expect(extractOtpCode("Your code is 551234")).toBe("551234");
    expect(extractOtpCode("Mã của bạn là 8192")).toBe("8192");
    expect(extractOtpCode("739201 là mã xác nhận Zalo của bạn")).toBe("739201");
    expect(extractOtpCode("G-123456 is your Google verification code")).toBe("123456");
  });

  it("rejects non-OTP numbers like amounts, account numbers, phones, and years", () => {
    expect(extractOtpCode("Chuyển khoản 500000d vào STK 123456")).toBeNull();
    expect(extractOtpCode("Mã xác thực cho năm 2026 không hợp lệ")).toBeNull();
    expect(extractOtpCode("Số tài khoản: 1234567890")).toBeNull();
    expect(extractOtpCode("OTP cho hóa đơn 5000 vnd")).toBeNull();
  });
});

describe("Formatting & avatar colors", () => {
  it("formats bytes and initials cleanly", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(2048)).toBe("2.0 KB");
    expect(formatBytes(2_458_624)).toBe("2.3 MB");
    expect(initial("  đức")).toBe("Đ");
    expect(initial("")).toBe("?");
  });

  it("assigns deterministic avatar colors from the 12-color palette", () => {
    const a = avatarColors("user:u-duc");
    const b = avatarColors("user:u-duc");
    expect(a).toEqual(b);
    expect(AVATAR_PALETTE).toContainEqual(a);
  });
});

describe("Message bubble grouping geometry", () => {
  const mk = (id: string, fromId: string, isSelf: boolean, ts: number, recalled = false): ChatMessage => ({
    id,
    threadId: "g1",
    threadKind: "group",
    fromId,
    fromName: fromId,
    isSelf,
    ts,
    text: "hi",
    recalled,
  });

  it("tightens inner sender corners to 4px within 5-min runs and resets after gap or sender switch", () => {
    const t0 = new Date(2026, 5, 10, 10, 0, 0).getTime();
    const msgs = [
      mk("1", "u1", false, t0),
      mk("2", "u1", false, t0 + 60_000),
      mk("3", "u1", false, t0 + 120_000),
      mk("4", "me", true, t0 + 130_000),
      mk("5", "me", true, t0 + 140_000),
      mk("6", "me", true, t0 + 10 * 60_000), // >5 min gap breaks run
    ];

    const g = computeBubbleGrouping(msgs, true);
    // Incoming run of 3
    expect(g[0].isFirstInGroup).toBe(true);
    expect(g[0].isLastInGroup).toBe(false);
    expect(g[0].showSenderName).toBe(true);
    expect(g[0].showAvatar).toBe(false);
    expect(g[0].borderRadius).toBe("20px 20px 20px 4px");

    expect(g[1].borderRadius).toBe("4px 20px 20px 4px");

    expect(g[2].isLastInGroup).toBe(true);
    expect(g[2].showAvatar).toBe(true);
    expect(g[2].borderRadius).toBe("4px 20px 20px 20px");

    // Outgoing run of 2
    expect(g[3].borderRadius).toBe("20px 20px 4px 20px");
    expect(g[4].borderRadius).toBe("20px 4px 20px 20px");

    // Standalone after 5-min gap
    expect(g[5].isFirstInGroup).toBe(true);
    expect(g[5].isLastInGroup).toBe(true);
    expect(g[5].borderRadius).toBe("20px 20px 20px 20px");
  });
});
