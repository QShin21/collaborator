import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { Bridge } from "../src/bridge";
import {
  BACKOFF_DELAYS_MS,
  OPEN_FALLBACK_MS,
  POLL_WAIT_MS,
  PanelController,
  type PanelControllerState,
  type VisibilitySource,
} from "../src/panel/controller";
import { ReviewStore } from "../src/panel/review-cache";
import { buildReviewDetailViewModel } from "../src/panel/viewmodel";
import type { OpenThreadData, PanelSnapshot, ReviewDetailData } from "../src/types";
import { FakeClock, FakeHostChannel, flushMicrotasks, loadFixture, type RpcMessage } from "./helpers";

class FakeVisibility implements VisibilitySource {
  visibilityState: "visible" | "hidden" = "visible";
  private readonly listeners = new Set<() => void>();

  addEventListener(_type: "visibilitychange", listener: () => void): void {
    this.listeners.add(listener);
  }

  removeEventListener(_type: "visibilitychange", listener: () => void): void {
    this.listeners.delete(listener);
  }

  set(state: "visible" | "hidden"): void {
    this.visibilityState = state;
    for (const l of [...this.listeners]) l();
  }
}

function makeSnapshot(version: number): PanelSnapshot {
  const base = loadFixture<PanelSnapshot>("panel.on-track");
  return { ...base, version };
}

function setupPanelHarness(opts: { supportsDraft?: boolean } = {}) {
  const channel = new FakeHostChannel();
  const clock = new FakeClock(1_797_445_351_737);
  const visibility = new FakeVisibility();
  const bridge = new Bridge({
    appName: "collaborator-panel",
    appVersion: "0.1.0",
    win: channel.win,
    clock,
  });
  const states: PanelControllerState[] = [];
  const controller = new PanelController({
    bridge,
    clock,
    visibility,
    onChange: (s) => states.push({ ...s }),
  });

  const toolCalls: Array<{ id: number; name: string; args: Record<string, unknown> }> = [];
  const uiMessages: Array<{ id: number; params: Record<string, unknown> }> = [];
  let toolHandler: ((name: string, args: Record<string, unknown>, id: number) => void) | null = null;
  let messageHandler: ((params: Record<string, unknown>, id: number) => void) | null = null;

  channel.onPageMessage = (msg: RpcMessage) => {
    if (msg.method === "ui/initialize" && msg.id !== undefined) {
      channel.sendFromHost({
        jsonrpc: "2.0",
        id: msg.id,
        result: {
          protocolVersion: "2026-01-26",
          hostCapabilities: opts.supportsDraft ? { experimental: { "openai/message": true } } : {},
          hostContext: { theme: "light" },
        },
      });
      return;
    }
    if (msg.method === "tools/call" && typeof msg.id === "number") {
      const name = String(msg.params?.name ?? "");
      const args = (msg.params?.arguments ?? {}) as Record<string, unknown>;
      toolCalls.push({ id: msg.id, name, args });
      if (toolHandler) toolHandler(name, args, msg.id);
      return;
    }
    if (msg.method === "ui/message" && typeof msg.id === "number") {
      const params = (msg.params ?? {}) as Record<string, unknown>;
      uiMessages.push({ id: msg.id, params });
      if (messageHandler) messageHandler(params, msg.id);
    }
  };

  const replyTool = (id: number, structuredContent: unknown) => {
    channel.sendFromHost({ jsonrpc: "2.0", id, result: { structuredContent } });
  };

  return {
    channel,
    clock,
    visibility,
    bridge,
    controller,
    states,
    toolCalls,
    uiMessages,
    replyTool,
    setToolHandler(fn: (name: string, args: Record<string, unknown>, id: number) => void) {
      toolHandler = fn;
    },
    setMessageHandler(fn: (params: Record<string, unknown>, id: number) => void) {
      messageHandler = fn;
    },
  };
}

describe("PanelController open, polling, and recovery (10.2)", () => {
  it("opens from host tool-result notification without calling collaborator_thread", async () => {
    const h = setupPanelHarness();
    const openFixture = loadFixture<OpenThreadData>("open.thread");

    const startP = h.controller.start();
    await flushMicrotasks();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: openFixture },
    });
    await startP;
    await flushMicrotasks();

    assert.equal(h.controller.getState().phase, "ready");
    assert.equal(h.controller.getState().snapshot?.version, openFixture.snapshot.version);
    assert.equal(h.toolCalls.filter((c) => c.name === "collaborator_thread").length, 0);
    assert.equal(h.toolCalls[0].name, "snapshot");
    assert.equal(h.toolCalls[0].args.token, openFixture.token);
    assert.equal(h.toolCalls[0].args.wait_ms, POLL_WAIT_MS);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("falls back to collaborator_thread when tool-result does not arrive within 1.5s", async () => {
    const h = setupPanelHarness();
    const openFixture = loadFixture<OpenThreadData>("open.thread");
    h.setToolHandler((name, _args, id) => {
      if (name === "collaborator_thread") {
        h.replyTool(id, openFixture);
      }
    });

    await h.controller.start();
    await h.clock.tick(OPEN_FALLBACK_MS);

    assert.equal(h.toolCalls[0].name, "collaborator_thread");
    assert.equal(h.controller.getState().phase, "ready");
    assert.equal(h.toolCalls[1].name, "snapshot");

    h.controller.stop();
    h.bridge.dispose();
  });

  it("does not trigger re-render when snapshot returns unchanged", async () => {
    const h = setupPanelHarness();
    const openFixture = loadFixture<OpenThreadData>("open.thread");
    let pollCalls = 0;

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: openFixture },
    });
    await flushMicrotasks();

    const rendersBefore = h.states.length;
    const firstPoll = h.toolCalls[0];
    assert.equal(firstPoll.name, "snapshot");
    pollCalls++;

    h.replyTool(firstPoll.id, { ok: true, unchanged: true, version: openFixture.snapshot.version });
    await flushMicrotasks();

    assert.equal(h.states.length, rendersBefore);
    assert.equal(h.toolCalls.length, pollCalls + 1);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("backs off 1s, 2s, 5s, 10s on poll failures and shows retry notice after 3 failures", async () => {
    const h = setupPanelHarness();
    const openFixture = loadFixture<OpenThreadData>("open.thread");

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: openFixture },
    });
    await flushMicrotasks();

    for (let i = 0; i < 4; i++) {
      const current = h.toolCalls[h.toolCalls.length - 1];
      assert.equal(current.name, "snapshot");
      h.replyTool(current.id, { ok: false, error: { code: "internal", message: "db busy" } });
      await flushMicrotasks();

      const st = h.controller.getState();
      assert.equal(st.phase, "ready");
      assert.ok(st.snapshot !== null);
      assert.equal(st.showRetryNotice, i + 1 >= 3);

      const expectedDelay = BACKOFF_DELAYS_MS[Math.min(i, BACKOFF_DELAYS_MS.length - 1)];
      const countBefore = h.toolCalls.length;
      await h.clock.tick(expectedDelay - 1);
      assert.equal(h.toolCalls.length, countBefore);
      await h.clock.tick(1);
      assert.equal(h.toolCalls.length, countBefore + 1);
    }

    // Recovery resets failure count and clears retry notice.
    const recoveryCall = h.toolCalls[h.toolCalls.length - 1];
    h.replyTool(recoveryCall.id, { ok: true, unchanged: true, version: openFixture.snapshot.version });
    await flushMicrotasks();
    assert.equal(h.controller.getState().showRetryNotice, false);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("pauses polling when hidden and polls immediately with wait_ms: 0 when visible again", async () => {
    const h = setupPanelHarness();
    const openFixture = loadFixture<OpenThreadData>("open.thread");

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: openFixture },
    });
    await flushMicrotasks();

    const initialPoll = h.toolCalls[0];
    h.visibility.set("hidden");
    h.replyTool(initialPoll.id, { ok: true, unchanged: true, version: openFixture.snapshot.version });
    await flushMicrotasks();

    // No new poll while hidden.
    assert.equal(h.toolCalls.length, 1);

    // Becoming visible immediately issues wait_ms: 0.
    h.visibility.set("visible");
    await flushMicrotasks();
    assert.equal(h.toolCalls.length, 2);
    assert.equal(h.toolCalls[1].name, "snapshot");
    assert.equal(h.toolCalls[1].args.wait_ms, 0);

    // Next poll resumes POLL_WAIT_MS.
    h.replyTool(h.toolCalls[1].id, { ok: true, unchanged: true, version: openFixture.snapshot.version });
    await flushMicrotasks();
    assert.equal(h.toolCalls.length, 3);
    assert.equal(h.toolCalls[2].args.wait_ms, POLL_WAIT_MS);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("refreshes immediately after mutating action and discards stale in-flight poll response", async () => {
    const h = setupPanelHarness();
    const openFixture = loadFixture<OpenThreadData>("open.thread");

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: openFixture },
    });
    await flushMicrotasks();

    const stalePoll = h.toolCalls[0];
    assert.equal(stalePoll.name, "snapshot");

    // Trigger mutating action (clear_data can even lower snapshot version).
    const clearP = h.controller.withToken((token) => h.controller.api.clearData("thread", token), { mutates: true });
    await flushMicrotasks();
    const clearCall = h.toolCalls[1];
    assert.equal(clearCall.name, "clear_data");
    h.replyTool(clearCall.id, { ok: true, cleared: "thread" });
    await clearP;
    await flushMicrotasks();

    // Controller must immediately call snapshot with wait_ms: 0 and NO known_version.
    const freshPoll = h.toolCalls[2];
    assert.equal(freshPoll.name, "snapshot");
    assert.equal(freshPoll.args.wait_ms, 0);
    assert.equal(freshPoll.args.known_version, undefined);

    // Resolve fresh snapshot with a smaller version (version 2 after clear).
    h.replyTool(freshPoll.id, { ok: true, snapshot: makeSnapshot(2) });
    await flushMicrotasks();
    assert.equal(h.controller.getState().snapshot?.version, 2);

    // Now the older in-flight long-poll resolves with version 99 — must be ignored!
    h.replyTool(stalePoll.id, { ok: true, snapshot: makeSnapshot(99) });
    await flushMicrotasks();
    assert.equal(h.controller.getState().snapshot?.version, 2);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("auto-reopens once on bad_token/thread_mismatch/no_thread before entering unidentified_thread", async () => {
    for (const code of ["bad_token", "thread_mismatch", "no_thread"]) {
      const h = setupPanelHarness();
      const openFixture = loadFixture<OpenThreadData>("open.thread");

      await h.controller.start();
      h.channel.sendFromHost({
        jsonrpc: "2.0",
        method: "ui/notifications/tool-result",
        params: { structuredContent: openFixture },
      });
      await flushMicrotasks();

      // Case 1: recovery succeeds on reopen.
      const actP = h.controller.withToken((token) => h.controller.api.pause(token, true));
      await flushMicrotasks();
      const firstPause = h.toolCalls[h.toolCalls.length - 1];
      h.replyTool(firstPause.id, { ok: false, error: { code, message: "bad" } });
      await flushMicrotasks();

      const reopenCall = h.toolCalls[h.toolCalls.length - 1];
      assert.equal(reopenCall.name, "collaborator_thread");
      h.replyTool(reopenCall.id, { ...openFixture, token: "fresh-token" });
      await flushMicrotasks();

      const retriedPause = h.toolCalls[h.toolCalls.length - 1];
      assert.equal(retriedPause.name, "pause");
      assert.equal(retriedPause.args.token, "fresh-token");
      h.replyTool(retriedPause.id, { ok: true, paused: true });
      const res = await actP;
      assert.equal(res.ok, true);
      assert.equal(h.controller.getState().phase, "ready");

      // Case 2: retry still returns token error -> enters unidentified_thread.
      const actP2 = h.controller.withToken((token) => h.controller.api.pause(token, false));
      await flushMicrotasks();
      h.replyTool(h.toolCalls[h.toolCalls.length - 1].id, { ok: false, error: { code, message: "bad" } });
      await flushMicrotasks();
      h.replyTool(h.toolCalls[h.toolCalls.length - 1].id, { ...openFixture, token: "fresh-token-2" });
      await flushMicrotasks();
      h.replyTool(h.toolCalls[h.toolCalls.length - 1].id, { ok: false, error: { code, message: "still bad" } });
      await actP2;

      assert.equal(h.controller.getState().phase, "unidentified_thread");
      h.controller.stop();
      h.bridge.dispose();
    }
  });
});

describe("Delivery ordering and capability flags (10.5)", () => {
  it("sends ui/message before deliver/decide and skips tool when ui/message fails", async () => {
    const h = setupPanelHarness({ supportsDraft: true });
    const openFixture = loadFixture<OpenThreadData>("open.thread");
    const exactText = openFixture.snapshot.advice?.items?.[0]?.preview ?? "";
    assert.ok(exactText.length > 0);

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: openFixture },
    });
    await flushMicrotasks();

    // Failure in ui/message must NOT call deliver.
    const callsBeforeFail = h.toolCalls.length;
    h.setMessageHandler((_params, id) => {
      h.channel.sendFromHost({ jsonrpc: "2.0", id, result: { isError: true } });
    });
    const failedOutcome = await h.controller.sendAndCommit(exactText, true, (token) =>
      h.controller.api.deliver(token, { advice_id: 2, how: "send" }),
    );
    assert.equal(failedOutcome.ok, false);
    if (!failedOutcome.ok) {
      assert.equal(failedOutcome.stage, "message");
      assert.equal(failedOutcome.message, "没能发出去，请重试。");
    }
    assert.equal(h.toolCalls.length, callsBeforeFail);

    // Success calls ui/message first with exact verbatim text and _meta, then deliver.
    const sequence: string[] = [];
    h.setMessageHandler((params, id) => {
      sequence.push("ui/message");
      const content = params.content as Array<{ text: string }>;
      assert.equal(content[0].text, exactText);
      assert.deepEqual(params._meta, { "openai/message": { target: "active", send: false } });
      h.channel.sendFromHost({ jsonrpc: "2.0", id, result: {} });
    });
    h.setToolHandler((name, _args, id) => {
      if (name === "deliver") {
        sequence.push("deliver");
        h.replyTool(id, { ok: true, text: exactText, state: "drafted" });
      }
    });

    const okOutcome = await h.controller.sendAndCommit(exactText, false, (token) =>
      h.controller.api.deliver(token, { advice_id: 2, how: "draft" }),
    );
    assert.equal(okOutcome.ok, true);
    assert.deepEqual(sequence, ["ui/message", "deliver"]);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("omits _meta when host does not declare openai/message capability", async () => {
    const h = setupPanelHarness({ supportsDraft: false });
    const exactText = "【来自 Collaborator 的建议】\n下一步建议：测试。";

    await h.controller.start();
    assert.equal(h.bridge.supportsDraft, false);

    h.setMessageHandler((params, id) => {
      assert.equal(params._meta, undefined);
      const content = params.content as Array<{ text: string }>;
      assert.equal(content[0].text, exactText);
      h.channel.sendFromHost({ jsonrpc: "2.0", id, result: {} });
    });

    const sent = await h.bridge.sendMessage(exactText, true);
    assert.equal(sent, true);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("sends ui/message before decide (send & draft) and skips decide when ui/message fails (10.5)", async () => {
    const h = setupPanelHarness({ supportsDraft: true });
    const openFixture = loadFixture<OpenThreadData>("open.thread");
    const previewFixture = loadFixture<{ ok: true; text: string }>("decide.preview");
    const exactText = previewFixture.text;
    assert.ok(exactText.length > 0);

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: openFixture },
    });
    await flushMicrotasks();

    // 1. Failure in ui/message must NOT call decide.
    const callsBeforeFail = h.toolCalls.length;
    h.setMessageHandler((_params, id) => {
      h.channel.sendFromHost({ jsonrpc: "2.0", id, result: { isError: true } });
    });
    const failedOutcome = await h.controller.sendAndCommit(exactText, true, (token) =>
      h.controller.api.decide(token, { id: 1, how: "send", choice: 0 }),
    );
    assert.equal(failedOutcome.ok, false);
    if (!failedOutcome.ok) {
      assert.equal(failedOutcome.stage, "message");
      assert.equal(failedOutcome.message, "没能发出去，请重试。");
    }
    assert.equal(h.toolCalls.length, callsBeforeFail);

    // 2. Success (how: "send") sends ui/message first with send: true, then calls decide(how: "send").
    const sendSeq: string[] = [];
    h.setMessageHandler((params, id) => {
      sendSeq.push("ui/message");
      const content = params.content as Array<{ text: string }>;
      assert.equal(content[0].text, exactText);
      assert.deepEqual(params._meta, { "openai/message": { target: "active", send: true } });
      h.channel.sendFromHost({ jsonrpc: "2.0", id, result: {} });
    });
    h.setToolHandler((name, args, id) => {
      if (name === "decide") {
        sendSeq.push(`decide:${String(args.how)}`);
        assert.equal(args.id, 1);
        assert.equal(args.choice, 0);
        h.replyTool(id, { ok: true, status: "sent", text: exactText });
      }
    });
    const sendOutcome = await h.controller.sendAndCommit(exactText, true, (token) =>
      h.controller.api.decide(token, { id: 1, how: "send", choice: 0 }),
    );
    assert.equal(sendOutcome.ok, true);
    assert.deepEqual(sendSeq, ["ui/message", "decide:send"]);

    // 3. Success (how: "draft") sends ui/message first with send: false, then calls decide(how: "draft").
    const draftSeq: string[] = [];
    h.setMessageHandler((params, id) => {
      draftSeq.push("ui/message");
      const content = params.content as Array<{ text: string }>;
      assert.equal(content[0].text, exactText);
      assert.deepEqual(params._meta, { "openai/message": { target: "active", send: false } });
      h.channel.sendFromHost({ jsonrpc: "2.0", id, result: {} });
    });
    h.setToolHandler((name, args, id) => {
      if (name === "decide") {
        draftSeq.push(`decide:${String(args.how)}`);
        assert.equal(args.id, 1);
        assert.equal(args.choice, 1);
        h.replyTool(id, loadFixture("decide.draft"));
      }
    });
    const draftOutcome = await h.controller.sendAndCommit(exactText, false, (token) =>
      h.controller.api.decide(token, { id: 1, how: "draft", choice: 1 }),
    );
    assert.equal(draftOutcome.ok, true);
    assert.deepEqual(draftSeq, ["ui/message", "decide:draft"]);

    h.controller.stop();
    h.bridge.dispose();
  });
});

describe("Resynthesize flow and refresh hold (10.6 & Rework #2, #8)", () => {
  it("calls convene(resynthesize), holds whenRefreshed until snapshot returns, and invalidates stale side-by-side detail", async () => {
    const h = setupPanelHarness();
    const sideBySideSnap = structuredClone(loadFixture<PanelSnapshot>("panel.synthesis-failed"));
    const sideBySideDetail = loadFixture<ReviewDetailData>("review-detail.side-by-side");
    const reviewDetail = loadFixture<ReviewDetailData>("review-detail.review");
    const roundId = sideBySideSnap.reviews?.items?.[0]?.id ?? 1;

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: { ok: true, token: "tok-resynth", snapshot: sideBySideSnap } },
    });
    await flushMicrotasks();

    // Expand round and cache initial synthesis_failed detail.
    const store = new ReviewStore();
    store.syncWithSnapshot(sideBySideSnap.reviews?.count ?? 1, sideBySideSnap.reviews?.items ?? []);
    assert.equal(store.openRow(roundId, true), true);
    store.finishFetchSuccess(roundId, sideBySideDetail, true);
    const beforeVm = buildReviewDetailViewModel(store.getDetail(roundId)!);
    assert.equal(beforeVm.kind, "review");
    if (beforeVm.kind === "review") {
      assert.equal(beforeVm.sideBySide, true);
    }

    // Trigger resynthesize through PanelController.withToken(..., { mutates: true }).
    const actP = h.controller.withToken(
      (token) => h.controller.api.convene(token, { what: "resynthesize", round_id: roundId }),
      { mutates: true },
    );
    await flushMicrotasks();
    const conveneCall = h.toolCalls[h.toolCalls.length - 1];
    assert.equal(conveneCall.name, "convene");
    assert.deepEqual(conveneCall.args, { token: "tok-resynth", what: "resynthesize", round_id: roundId });

    h.replyTool(conveneCall.id, { ok: true, round_id: roundId });
    const res = await actP;
    assert.equal(res.ok, true);

    // whenRefreshed() must stay pending until the follow-up snapshot(wait_ms: 0) completes (#2).
    let refreshed = false;
    const waitP = h.controller.whenRefreshed().then(() => {
      refreshed = true;
    });
    await flushMicrotasks();
    assert.equal(refreshed, false);

    const refreshCall = h.toolCalls[h.toolCalls.length - 1];
    assert.equal(refreshCall.name, "snapshot");
    assert.equal(refreshCall.args.wait_ms, 0);

    // Backend transitions row directly from synthesis_failed -> done (no running state).
    const doneSnap = structuredClone(sideBySideSnap);
    doneSnap.version = (doneSnap.version ?? 1) + 1;
    if (doneSnap.reviews?.items?.[0]) {
      doneSnap.reviews.items[0].status = "done";
      doneSnap.reviews.items[0].summary = "偏离目标 · 已综合";
      doneSnap.reviews.items[0].finished_ms = 1_797_445_400_000;
    }
    h.replyTool(refreshCall.id, { ok: true, snapshot: doneSnap });
    await waitP;
    assert.equal(refreshed, true);

    // ReviewStore invalidates cached side-by-side detail and returns roundId for immediate refetch (#8).
    const toRefetch = store.syncWithSnapshot(doneSnap.reviews?.count ?? 1, doneSnap.reviews?.items ?? []);
    assert.deepEqual(toRefetch, [roundId]);
    assert.equal(store.getDetail(roundId), undefined);

    // Refetch returns synthesized review detail.
    store.finishFetchSuccess(roundId, reviewDetail, true);
    const afterVm = buildReviewDetailViewModel(store.getDetail(roundId)!);
    assert.equal(afterVm.kind, "review");
    if (afterVm.kind === "review") {
      assert.equal(afterVm.sideBySide, false);
      assert.equal(afterVm.onlyName, null);
      assert.ok(afterVm.verdictText.length > 0);
    }

    h.controller.stop();
    h.bridge.dispose();
  });
});
