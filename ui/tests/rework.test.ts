import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { Bridge } from "../src/bridge";
import { computeModalTop } from "../src/dom";
import { HomeController, SETTINGS_POLL_MS } from "../src/home/controller";
import {
  buildSupervisorCardVM,
  INVALID_PRICE_ERROR,
  seedWizardDraftsFromSettings,
  validatePricePair,
} from "../src/home/viewmodel";
import { ReviewStore } from "../src/panel/review-cache";
import { BusyLock, RenderScheduler, shouldClearAskDraft } from "../src/render-guard";
import type { HomeOverviewData, ReviewDetailData, RoundSummary, SettingsView } from "../src/types";
import { FakeClock, FakeHostChannel, flushMicrotasks, loadFixture, type RpcMessage } from "./helpers";

function setupHomeController() {
  const channel = new FakeHostChannel();
  const clock = new FakeClock(1_797_445_352_000);
  const bridge = new Bridge({
    appName: "collaborator-home",
    appVersion: "0.1.0",
    win: channel.win,
    clock,
  });

  const toolCalls: Array<{ id: number; name: string; args: Record<string, unknown> }> = [];
  let toolHandler: ((name: string, args: Record<string, unknown>, id: number) => void) | null = null;

  channel.onPageMessage = (msg: RpcMessage) => {
    if (msg.method === "ui/initialize" && msg.id !== undefined) {
      channel.sendFromHost({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: "2026-01-26" } });
      return;
    }
    if (msg.method === "tools/call" && typeof msg.id === "number") {
      const name = String(msg.params?.name ?? "");
      const args = (msg.params?.arguments ?? {}) as Record<string, unknown>;
      toolCalls.push({ id: msg.id, name, args });
      if (toolHandler) toolHandler(name, args, msg.id);
    }
  };

  const replyTool = (id: number, structuredContent: unknown) => {
    channel.sendFromHost({ jsonrpc: "2.0", id, result: { structuredContent } });
  };

  const controller = new HomeController({
    bridge,
    clock,
    standalone: true,
    onChange: () => {},
  });

  return {
    channel,
    clock,
    bridge,
    controller,
    toolCalls,
    replyTool,
    setToolHandler(fn: (name: string, args: Record<string, unknown>, id: number) => void) {
      toolHandler = fn;
    },
  };
}

function makeRound(id: number, overrides: Partial<RoundSummary> = {}): RoundSummary {
  return {
    id,
    kind: "review",
    trigger: "turn",
    status: "done",
    summary: `第 ${id} 条摘要`,
    created_ms: 1_797_445_000_000 + id * 1000,
    finished_ms: 1_797_445_000_500 + id * 1000,
    ...overrides,
  };
}

describe("RenderScheduler & BusyLock & Ask draft rules (Rework #1, #2, #3, #5, #7, #15)", () => {
  it("prevents nested re-entrant renders, suppresses blur during rebuild, and flushes queued render once (#1)", () => {
    let calls = 0;
    let activeDepth = 0;
    let maxDepth = 0;
    let blurSuppressedInside = false;

    const scheduler = new RenderScheduler(() => {
      calls++;
      activeDepth++;
      maxDepth = Math.max(maxDepth, activeDepth);
      blurSuppressedInside = scheduler.isSuppressingBlur();
      if (calls === 1) {
        // Simulate a nested requestRender triggered mid-rebuild.
        scheduler.requestRender();
        scheduler.requestRender();
      }
      activeDepth--;
    });

    assert.equal(scheduler.isSuppressingBlur(), false);
    scheduler.requestRender();
    assert.equal(scheduler.isSuppressingBlur(), false);
    assert.equal(maxDepth, 1, "renders must never nest");
    assert.equal(blurSuppressedInside, true, "blur must be suppressed during rebuild");
    assert.equal(calls, 2, "nested requests collapse into one follow-up pass");
  });

  it("defers renders during IME composition and flushes once on compositionend (#5)", () => {
    let calls = 0;
    const scheduler = new RenderScheduler(() => {
      calls++;
    });

    scheduler.beginComposition();
    scheduler.requestRender();
    scheduler.requestRender();
    assert.equal(calls, 0);
    assert.equal(scheduler.hasPending, true);

    scheduler.endComposition();
    assert.equal(calls, 1);
    assert.equal(scheduler.hasPending, false);
  });

  it("tracks programmatic focus restoration without leaking state on throw (#7)", () => {
    const scheduler = new RenderScheduler(() => {});
    assert.equal(scheduler.isRestoringFocus(), false);
    let inside = false;
    scheduler.withProgrammaticFocus(() => {
      inside = scheduler.isRestoringFocus();
    });
    assert.equal(inside, true);
    assert.equal(scheduler.isRestoringFocus(), false);

    assert.throws(() => {
      scheduler.withProgrammaticFocus(() => {
        throw new Error("boom");
      });
    });
    assert.equal(scheduler.isRestoringFocus(), false);
  });

  it("shares group lock across sibling buttons while marking only the clicked button active (#2, #3)", () => {
    const lock = new BusyLock();
    assert.equal(lock.tryAcquire("advice:2", "send"), true);
    // Sibling button ("draft") in the same group is rejected and locked.
    assert.equal(lock.tryAcquire("advice:2", "draft"), false);
    assert.equal(lock.isLocked("advice:2"), true);
    assert.equal(lock.isActiveButton("advice:2", "send"), true);
    assert.equal(lock.isActiveButton("advice:2", "draft"), false);

    // Independent item group is unaffected.
    assert.equal(lock.isLocked("advice:3"), false);
    assert.equal(lock.tryAcquire("advice:3", "draft"), true);

    lock.release("advice:2");
    assert.equal(lock.isLocked("advice:2"), false);
    assert.equal(lock.isActiveButton("advice:2", "send"), false);
    assert.equal(lock.tryAcquire("advice:2", "draft"), true);
  });

  it("only clears ask input when user did not modify draft while waiting (#15)", () => {
    assert.equal(shouldClearAskDraft("这段改得对吗？", "这段改得对吗？"), true);
    assert.equal(shouldClearAskDraft("  这段改得对吗？  ", "这段改得对吗？"), true);
    assert.equal(shouldClearAskDraft("下一个问题：还要改测试吗？", "这段改得对吗？"), false);
  });
});

describe("ReviewStore cache invalidation, clear, pagination, and deep-link rules (Rework #8, #10, #11, #15)", () => {
  it("invalidates cached detail when status, summary, or finished_ms changes and refetches open rows (#8)", () => {
    const store = new ReviewStore();
    const detail = loadFixture<ReviewDetailData>("review-detail.side-by-side");
    const row1 = makeRound(1, { status: "synthesis_failed", summary: "两家意见已收到", finished_ms: 1000 });

    assert.deepEqual(store.syncWithSnapshot(1, [row1]), []);
    assert.equal(store.openRow(1, true), true);
    store.finishFetchSuccess(1, { ...detail, round: row1 }, true);
    assert.ok(store.getDetail(1));

    // Unchanged row keeps cache intact.
    assert.deepEqual(store.syncWithSnapshot(1, [row1]), []);
    assert.ok(store.getDetail(1));

    // Direct synthesis_failed -> done transition invalidates cache and requests refetch.
    const row1Done = makeRound(1, { status: "done", summary: "已综合", finished_ms: 2000 });
    assert.deepEqual(store.syncWithSnapshot(1, [row1Done]), [1]);
    assert.equal(store.getDetail(1), undefined);

    // Re-cache and test summary-only change.
    store.finishFetchSuccess(1, { ...detail, round: row1Done }, true);
    const row1NewSummary = makeRound(1, { status: "done", summary: "更新后的摘要", finished_ms: 2000 });
    assert.deepEqual(store.syncWithSnapshot(1, [row1NewSummary]), [1]);

    // Re-cache and test finished_ms-only change.
    store.finishFetchSuccess(1, { ...detail, round: row1NewSummary }, true);
    const row1NewTime = makeRound(1, { status: "done", summary: "更新后的摘要", finished_ms: 3000 });
    assert.deepEqual(store.syncWithSnapshot(1, [row1NewTime]), [1]);
  });

  it("unconditionally clears extra items, temp top round, caches, and open state when reviews.count === 0 (#10)", () => {
    const store = new ReviewStore();
    const detail = loadFixture<ReviewDetailData>("review-detail.review");
    const rows = [makeRound(5), makeRound(4)];

    store.syncWithSnapshot(5, rows);
    store.appendOlderPage([makeRound(3), makeRound(2)], true);
    store.openRow(1, false);
    store.finishFetchSuccess(1, { ...detail, round: makeRound(1) }, false);

    assert.equal(store.getDisplayRounds(rows).rows.length, 5);
    assert.ok(store.getDetail(1));

    // Snapshot after clear_data reports count: 0 -> everything must vanish.
    store.syncWithSnapshot(0, []);
    const after = store.getDisplayRounds([]);
    assert.equal(after.rows.length, 0);
    assert.equal(after.placeholderRoundId, null);
    assert.equal(after.hasMore, false);
    assert.equal(store.getDetail(1), undefined);
    assert.equal(store.isOpen(1), false);
  });

  it("preserves items pushed past the snapshot window after pagination so no middle item disappears (#15)", () => {
    const store = new ReviewStore();
    const initialWindow = [makeRound(10), makeRound(9), makeRound(8)];
    store.syncWithSnapshot(6, initialWindow);
    store.appendOlderPage([makeRound(7), makeRound(6), makeRound(5)], false);

    assert.deepEqual(
      store.getDisplayRounds(initialWindow).rows.map((r) => r.id),
      [10, 9, 8, 7, 6, 5],
    );

    // New review #11 arrives; snapshot window shifts to [11, 10, 9], pushing #8 out of snapshotItems!
    const nextWindow = [makeRound(11), makeRound(10), makeRound(9)];
    store.syncWithSnapshot(7, nextWindow);

    assert.deepEqual(
      store.getDisplayRounds(nextWindow).rows.map((r) => r.id),
      [11, 10, 9, 8, 7, 6, 5],
    );
  });

  it("tracks placeholder, error display, and pending scroll target for out-of-list deep-links (#11)", () => {
    const store = new ReviewStore();
    const detail = loadFixture<ReviewDetailData>("review-detail.review");
    const windowRows = [makeRound(25), makeRound(24)];
    store.syncWithSnapshot(25, windowRows);

    // Jump to round #2 (not in top window).
    assert.equal(store.openRow(2, false), true);
    assert.equal(store.getPendingScrollRoundId(), 2);
    store.beginFetch(2);

    // While loading, placeholder row #2 is exposed at top.
    const loadingDisplay = store.getDisplayRounds(windowRows);
    assert.equal(loadingDisplay.placeholderRoundId, 2);

    // If fetch fails, placeholder row stays visible with error message!
    store.finishFetchError(2, "暂时查不到详情");
    const errDisplay = store.getDisplayRounds(windowRows);
    assert.equal(errDisplay.placeholderRoundId, 2);
    assert.equal(store.getError(2), "暂时查不到详情");

    // Retry succeeds -> promoted to tempTopRound at top, placeholder cleared.
    store.beginFetch(2);
    store.finishFetchSuccess(2, { ...detail, round: makeRound(2) }, false);
    const loadedDisplay = store.getDisplayRounds(windowRows);
    assert.equal(loadedDisplay.placeholderRoundId, null);
    assert.equal(loadedDisplay.rows[0].id, 2);

    // Jumping to another out-of-list round (#1) replaces tempTopRound cleanly with placeholder #1.
    store.openRow(1, false);
    assert.equal(store.getDisplayRounds(windowRows).placeholderRoundId, 1);
  });
});

describe("Modal positioning helper (Rework #18)", () => {
  it("positions modal near trigger inside tall pages and stretches short pages", () => {
    // Tall page (1445px), trigger near top (menu button at 16px) -> stays near top, not viewport center (650px).
    const nearTop = computeModalTop(16, 180, 1445, 12);
    assert.equal(nearTop.top, 16);
    assert.equal(nearTop.requiredPageHeight, 1445);

    // Tall page (1445px), trigger near bottom (1380px) -> clamped so dialog never exceeds page bottom.
    const nearBottom = computeModalTop(1380, 180, 1445, 12);
    assert.equal(nearBottom.top, 1445 - 180 - 12);
    assert.equal(nearBottom.requiredPageHeight, 1445);

    // Short page (125px), dialog taller than page (180px) -> page stretches to dialogHeight + 2*margin.
    const shortPage = computeModalTop(80, 180, 125, 12);
    assert.equal(shortPage.requiredPageHeight, 204);
    assert.equal(shortPage.top, 12);
  });
});

describe("Wizard draft seeding, price validation, stale settings_read, model retry & copy fixes (Rework #6, #7, #14, #16, #23, #24)", () => {
  it("re-seeds all wizard drafts from current settings on restartSetupWizard so excluded_dirs are preserved (#6)", async () => {
    const h = setupHomeController();
    const overview = structuredClone(loadFixture<HomeOverviewData>("home.overview"));
    overview.settings!.excluded_dirs = ["C:\\existing"];

    const updatedSettings: SettingsView = {
      ...overview.settings!,
      excluded_dirs: ["C:\\existing", "D:\\secret"],
      intensity: "deep",
      daily_budget_usd: 8,
      auto_relay: false,
      auto_gate: true,
    };

    h.setToolHandler((name, _args, id) => {
      if (name === "settings_update") {
        h.replyTool(id, { ok: true, settings: updatedSettings, saved: true });
      } else if (name === "health") {
        h.replyTool(id, loadFixture("home.health-deep"));
      }
    });

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: overview },
    });
    await flushMicrotasks();

    // User adds D:\secret and tweaks settings on the Settings tab.
    await h.controller.saveSetting("excluded_dirs", { excluded_dirs: ["C:\\existing", "D:\\secret"] });

    // Pure helper check.
    const seeded = seedWizardDraftsFromSettings(updatedSettings);
    assert.deepEqual(seeded.excludedDirs, ["C:\\existing", "D:\\secret"]);
    assert.equal(seeded.intensity, "deep");
    assert.equal(seeded.dailyBudget, "8");
    assert.equal(seeded.autoRelay, false);
    assert.equal(seeded.autoGate, true);

    // Now user restarts the setup wizard: all draft fields must reflect latest settings!
    h.controller.restartSetupWizard();
    const st = h.controller.getState();
    assert.deepEqual(st.setupExcludedDirs, ["C:\\existing", "D:\\secret"]);
    assert.equal(st.setupIntensity, "deep");
    assert.equal(st.setupDailyBudget, "8");
    assert.equal(st.setupAutoRelay, false);
    assert.equal(st.setupAutoGate, true);

    // Submitting step 3 preserves D:\secret instead of wiping excluded_dirs to [].
    await h.controller.submitSetupStep3();
    const lastUpdate = h.toolCalls.filter((c) => c.name === "settings_update").pop();
    assert.ok(lastUpdate);
    const patch = lastUpdate.args.patch as { excluded_dirs?: string[] };
    assert.deepEqual(patch.excluded_dirs, ["C:\\existing", "D:\\secret"]);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("validates price inputs strictly and refuses blank strings without saving 0 (#14)", () => {
    assert.deepEqual(validatePricePair("", "15"), { ok: false, error: INVALID_PRICE_ERROR });
    assert.deepEqual(validatePricePair("3", "   "), { ok: false, error: INVALID_PRICE_ERROR });
    assert.deepEqual(validatePricePair("-1", "15"), { ok: false, error: INVALID_PRICE_ERROR });
    assert.deepEqual(validatePricePair("abc", "15"), { ok: false, error: INVALID_PRICE_ERROR });
    assert.deepEqual(validatePricePair("0", "0"), { ok: true, input: 0, output: 0 });
    assert.deepEqual(validatePricePair(" 3.5 ", "15.25"), { ok: true, input: 3.5, output: 15.25 });
  });

  it("discards stale in-flight settings_read poll that started before a newer settings_update (#16)", async () => {
    const h = setupHomeController();
    const overview = structuredClone(loadFixture<HomeOverviewData>("home.overview"));
    const staleSettings = structuredClone(overview.settings!);
    staleSettings.intensity = "standard";
    staleSettings.supervisors![0].fast_model = "old-fast";

    const newerSettings = structuredClone(overview.settings!);
    newerSettings.intensity = "deep";
    newerSettings.supervisors![0].fast_model = "new-fast";

    let pendingReadId: number | null = null;
    h.setToolHandler((name, _args, id) => {
      if (name === "settings_read") {
        pendingReadId = id; // Hold poll in flight!
      } else if (name === "settings_update") {
        h.replyTool(id, { ok: true, settings: newerSettings, saved: true });
      }
    });

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: overview },
    });
    await flushMicrotasks();

    // Trigger 2s settings_read poll and leave it in flight.
    await h.clock.tick(SETTINGS_POLL_MS);
    assert.ok(pendingReadId !== null, "expected settings_read poll to be in flight");

    // While settings_read is in flight, user saves a newer setting!
    const ok = await h.controller.saveSetting("intensity", { intensity: "deep" });
    assert.equal(ok, true);
    assert.equal(h.controller.getState().settings?.intensity, "deep");
    assert.equal(h.controller.getState().settings?.supervisors?.[0]?.fast_model, "new-fast");

    // Now the older settings_read returns stale data — MUST be discarded!
    h.replyTool(pendingReadId, { ok: true, settings: staleSettings });
    await flushMicrotasks();
    assert.equal(h.controller.getState().settings?.intensity, "deep");
    assert.equal(h.controller.getState().settings?.supervisors?.[0]?.fast_model, "new-fast");

    h.controller.stop();
    h.bridge.dispose();
  });

  it("does not loop models calls on focus after error until explicit user retry (#7)", async () => {
    const h = setupHomeController();
    const overview = loadFixture<HomeOverviewData>("home.overview");
    let modelsCalls = 0;

    h.setToolHandler((name, _args, id) => {
      if (name === "models") {
        modelsCalls++;
        h.replyTool(id, loadFixture("models.refused"));
      }
    });

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: overview },
    });
    await flushMicrotasks();

    // First dropdown focus triggers models once -> fails.
    await h.controller.ensureSeatModelsForDropdown(1, { allowRetry: false });
    assert.equal(modelsCalls, 1);
    assert.equal(h.controller.getState().seatModels[1]?.phase, "error");

    // Subsequent focus events without allowRetry must NOT retry!
    await h.controller.ensureSeatModelsForDropdown(1, { allowRetry: false });
    await h.controller.ensureSeatModelsForDropdown(1, { allowRetry: false });
    assert.equal(modelsCalls, 1);

    // Explicit user click / retry button passes allowRetry: true -> retries once.
    await h.controller.ensureSeatModelsForDropdown(1, { allowRetry: true });
    assert.equal(modelsCalls, 2);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("formats supervisor card title without nested parentheses (#23) and shows 已清除 toast on clearAllRecords (#24)", async () => {
    const overview = loadFixture<HomeOverviewData>("home.overview");
    const seat1 = overview.settings!.supervisors![0];
    const vm = buildSupervisorCardVM(seat1, undefined, null);
    assert.equal(vm.name, "Claude");
    assert.equal(vm.seatLabel, "监督方 1");
    assert.equal(vm.kindLabel, "Anthropic（Claude）");
    const unnamed = buildSupervisorCardVM({ ...seat1, name: "" }, undefined, null);
    assert.equal(unnamed.name, "监督方 1");
    assert.equal(unnamed.seatLabel, null, "the seat is not said twice");

    const h = setupHomeController();
    h.setToolHandler((name, _args, id) => {
      if (name === "clear_data") {
        h.replyTool(id, { ok: true, cleared: "all" });
      }
    });
    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: overview },
    });
    await flushMicrotasks();

    const ok = await h.controller.clearAllRecords();
    assert.equal(ok, true);
    assert.equal(h.controller.getState().toastMessage, "已清除");

    h.controller.stop();
    h.bridge.dispose();
  });
});
