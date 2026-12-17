import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  formatCap,
  formatDuration,
  formatElapsed,
  formatSupervisorsLine,
  formatTime,
  formatTokens,
  formatUptime,
  formatUsd,
  seatName,
  verdictLabel,
} from "../src/format";

describe("format utilities (5.4)", () => {
  it("formats elapsed duration under 60s, under 60m, and hours", () => {
    assert.equal(formatElapsed(-5000), "已 0 秒");
    assert.equal(formatElapsed(0), "已 0 秒");
    assert.equal(formatElapsed(40_000), "已 40 秒");
    assert.equal(formatElapsed(59_900), "已 59 秒");
    assert.equal(formatElapsed(60_000), "已 1 分 00 秒");
    assert.equal(formatElapsed(185_000), "已 3 分 05 秒");
    assert.equal(formatElapsed(3_600_000 + 12 * 60_000), "已 1 小时 12 分");
    assert.equal(formatUptime(185_000), "已运行 3 分 05 秒");
    assert.equal(formatDuration(40_000), "40 秒");
  });

  it("formats same-day and other-day timestamps in 24-hour time", () => {
    const day1 = Date.UTC(2026, 11, 16, 4, 4, 0); // 12:04 in Asia/Shanghai (+8)
    const day2 = Date.UTC(2026, 11, 17, 1, 30, 0); // 09:30 in Asia/Shanghai (+8)
    const midnight = Date.UTC(2026, 11, 16, 16, 5, 0); // 00:05 on Dec 17 in Asia/Shanghai (+8)

    assert.equal(formatTime(day1, day1 + 60_000, "zh-CN", "Asia/Shanghai"), "12:04");
    assert.equal(formatTime(day1, day2, "zh-CN", "Asia/Shanghai"), "12月16日 12:04");
    assert.equal(formatTime(midnight, day2, "zh-CN", "Asia/Shanghai"), "00:05");
  });

  it("formats USD amounts, sub-cent threshold, and caps", () => {
    assert.equal(formatUsd(0), "约 $0.00");
    assert.equal(formatUsd(0.001), "不到 $0.01");
    assert.equal(formatUsd(0.0049), "不到 $0.01");
    assert.equal(formatUsd(0.005), "约 $0.01");
    assert.equal(formatUsd(0.42), "约 $0.42");
    assert.equal(formatCap(1), "上限 $1.00");
    assert.equal(formatCap(2.5), "上限 $2.50");
  });

  it("formats token counts with thousands separators", () => {
    assert.equal(formatTokens(0), "0 token");
    assert.equal(formatTokens(950), "950 token");
    assert.equal(formatTokens(12400), "12,400 token");
    assert.equal(formatTokens(1234567), "1,234,567 token");
  });

  it("formats verdict labels and supervisor lines", () => {
    assert.equal(verdictLabel("on_track"), "方向正常");
    assert.equal(verdictLabel("maybe_off"), "可能偏离");
    assert.equal(verdictLabel("off_goal"), "已偏离目标");
    assert.equal(verdictLabel("looping"), "原地打转");
    assert.equal(verdictLabel(null), "还没有判断");

    assert.equal(formatSupervisorsLine([{ seat: 1, name: "Claude" }]), "Claude（单家监督）");
    assert.equal(
      formatSupervisorsLine([
        { seat: 1, name: "Claude" },
        { seat: 2, name: "Gemini" },
      ]),
      "Claude · Gemini",
    );
    assert.equal(seatName([{ seat: 1, name: "Claude" }], 1), "Claude");
    assert.equal(seatName([{ seat: 1, name: "Claude" }], 2), "监督方 2");
  });
});
