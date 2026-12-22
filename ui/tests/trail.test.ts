import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { numberedPoints, trailGeometry, trailSummary } from "../src/panel/trail";
import { buildPanelViewModel, type TrailPointVM } from "../src/panel/viewmodel";
import type { PanelSnapshot } from "../src/types";
import { loadFixture } from "./helpers";

const at = (...verdicts: Array<string | null>) => verdicts.map((verdict) => ({ verdict }));

function trailOf(trail: unknown, topTurn = 3): TrailPointVM[] {
  const snapshot = { ...loadFixture<PanelSnapshot>("panel.on-track"), trail } as PanelSnapshot;
  snapshot.top = { ...snapshot.top, turn: topTurn };
  const vm = buildPanelViewModel({ phase: "ready", snapshot, nowMs: 0, supportsDraft: true });
  assert.equal(vm.kind, "panel");
  return vm.top.trail;
}

describe("The course at the top of the panel", () => {
  it("lies further from the line the further the turn was from the goal", () => {
    const { depth, zones } = trailGeometry(at("on_track", "maybe_off", "off_goal", "looping", "on_track"));
    assert.deepEqual(depth, [0, 1, 2, 0, 0]);
    assert.equal(zones, 3);
  });

  it("shows no more shallow ground than the conversation has touched", () => {
    assert.equal(trailGeometry(at("on_track", "looping")).zones, 1);
    assert.equal(trailGeometry(at("on_track", "maybe_off", "on_track")).zones, 2);
  });

  it("does not move for a turn nobody could check, and draws no way into or out of it", () => {
    const { depth, on, off } = trailGeometry(at("maybe_off", null, "on_track", "on_track", "maybe_off"));
    assert.deepEqual(depth, [1, 1, 0, 0, 1]);
    assert.equal(on.match(/M/g)?.length, 1);
    assert.equal(off.match(/M/g)?.length, 1);
  });

  it("starts on the line when the very first turn could not be checked", () => {
    assert.deepEqual(trailGeometry(at(null, "on_track")).depth, [0, 0]);
  });

  it("draws nothing between turns when there is only one", () => {
    const { on, off } = trailGeometry(at("off_goal"));
    assert.equal(on + off, "");
  });

  it("stays between the two turns it joins", () => {
    const { on, off } = trailGeometry(at("on_track", "maybe_off", "off_goal", "maybe_off", "on_track", "off_goal"));
    for (const stretch of (on + off).split("M").slice(1)) {
      const [, y0, , y1, , y2, , y3] = stretch.split(/[ C]/).map(Number);
      for (const y of [y1, y2]) assert.ok(y >= Math.min(y0, y3) && y <= Math.max(y0, y3), stretch);
    }
  });

  it("says the course in words, with equal neighbours taken together", () => {
    const points = trailOf([
      { turn: 1, verdict: "on_track" },
      { turn: 2, verdict: "on_track" },
      { turn: 3, verdict: null },
      { turn: 5, verdict: "off_goal", reviewed: true },
    ]);
    assert.equal(trailSummary(points), "第 1 到 2 轮方向正常，第 3 轮检查失败，第 5 轮已偏离目标");
  });

  it("marks the turn the verdict above rests on, and skips what it cannot read", () => {
    const points = trailOf([{ turn: 2, verdict: "on_track" }, null, "x", { verdict: "on_track" }, { turn: 3, verdict: "looping", reason: "又改回去了" }]);
    assert.deepEqual(
      points.map((p) => [p.turn, p.current, p.label, p.reason]),
      [
        [2, false, "方向正常", ""],
        [3, true, "原地打转", "又改回去了"],
      ],
    );
  });

  it("numbers a stretch of equal verdicts where it begins, and always the current turn", () => {
    const points = trailOf(
      ["on_track", "on_track", "maybe_off", "maybe_off", "maybe_off", "on_track"].map((verdict, i) => ({ turn: i + 4, verdict })),
      8,
    );
    const numbers = (selected: number | null) => [...numberedPoints(points, selected)].sort((a, b) => a - b).map((i) => points[i].turn);
    assert.deepEqual(numbers(null), [4, 6, 8, 9]);
    assert.deepEqual(numbers(7), [4, 6, 7, 8, 9]);
  });

  it("keeps wide numbers from running into each other, the current turn first", () => {
    const zigzag = Array.from({ length: 16 }, (_, i) => ({ turn: i + 113, verdict: i % 2 ? "maybe_off" : "on_track" }));
    const placed = [...numberedPoints(trailOf(zigzag, 128), 127)].sort((a, b) => a - b);
    assert.ok(placed.includes(15) && !placed.includes(14));
    for (let i = 1; i < placed.length; i++) assert.ok(placed[i] - placed[i - 1] >= 2);
  });

  it("is empty when an older worker does not send it", () => {
    assert.deepEqual(trailOf(undefined), []);
    assert.deepEqual(trailOf(null), []);
  });
});
