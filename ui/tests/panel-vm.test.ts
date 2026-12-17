import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { buildPanelViewModel, buildReviewDetailViewModel } from "../src/panel/viewmodel";
import type { PanelSnapshot, ReviewDetailData } from "../src/types";
import { listFixtures, loadFixture } from "./helpers";

function vmFor(name: string, opts: { supportsDraft?: boolean; hooksHealth?: { ok: boolean; total: number; trusted: number } } = {}) {
  const snapshot = loadFixture<PanelSnapshot>(name);
  return buildPanelViewModel({
    phase: "ready",
    snapshot,
    nowMs: snapshot.now_ms ?? 1_797_445_351_900,
    locale: "zh-CN",
    timeZone: "Asia/Shanghai",
    supportsDraft: opts.supportsDraft ?? true,
    hooksHealth: opts.hooksHealth ?? null,
  });
}

describe("Panel viewmodel across all panel.* fixtures (10.3)", () => {
  const panelFixtures = listFixtures("panel.");

  it("renders every panel.* fixture without throwing", () => {
    assert.ok(panelFixtures.length >= 30);
    for (const name of panelFixtures) {
      assert.doesNotThrow(() => {
        const vm = vmFor(name);
        assert.ok(vm.kind === "panel" || vm.kind === "fullpage_message" || vm.kind === "skeleton");
      }, `failed on ${name}`);
    }
  });

  it("asserts key text on representative fixtures", () => {
    // panel.unknown
    const unknown = vmFor("panel.unknown");
    assert.equal(unknown.kind, "panel");
    assert.equal(unknown.top.label, "还没有判断");
    assert.equal(unknown.top.statusText, "");
    assert.equal(unknown.goal.emptyText, "等你和 GPT 开始");
    assert.equal(unknown.progress.emptyText, "等你和 GPT 开始");
    assert.equal(unknown.activity.emptyText, "等你和 GPT 开始");
    assert.equal(unknown.direction.emptyText, "等你和 GPT 开始");
    assert.equal(unknown.advice.emptyText, "等你和 GPT 开始");

    // panel.unknown with untrusted hooks
    const unknownHooks = vmFor("panel.unknown", { hooksHealth: { ok: true, total: 5, trusted: 3 } });
    assert.equal(unknownHooks.kind, "panel");
    assert.equal(unknownHooks.top.statusText, "未收到对话内容");
    assert.ok(unknownHooks.top.notices.some((n) => n.text.includes("已信任 3/5") && n.text.includes("“Review hooks”")));

    // panel.unconfigured
    const unconf = vmFor("panel.unconfigured");
    assert.equal(unconf.kind, "fullpage_message");
    assert.equal(unconf.message, "还没有配置监督模型。");
    assert.equal(unconf.action?.label, "去设置");

    // panel.undecided
    const undecided = vmFor("panel.undecided");
    assert.equal(undecided.kind, "fullpage_message");
    assert.ok(undecided.message.includes("默认不监督"));
    assert.equal(undecided.action?.label, "从现在开始监督");
    assert.equal(undecided.subnote, "只发这之后的内容");

    // panel.paused
    const paused = vmFor("panel.paused");
    assert.equal(paused.kind, "panel");
    assert.ok(paused.pauseBar !== null);
    assert.equal(paused.top.statusText, "已暂停");
    assert.ok(paused.goal.changedTurn === 3 && paused.goal.history.length > 0);
    assert.equal(paused.advice.items[0].stale, true);
    assert.equal(paused.advice.items[0].showSend, false);

    // panel.first-turn-running
    const firstTurn = vmFor("panel.first-turn-running");
    assert.equal(firstTurn.kind, "panel");
    assert.ok(firstTurn.activity.primaryText.startsWith("GPT 正在处理 · 已 "));
    assert.equal(firstTurn.direction.emptyText, "还没有检查结果");

    // panel.checking
    const checking = vmFor("panel.checking");
    assert.equal(checking.kind, "panel");
    assert.ok(checking.top.notices.some((n) => n.text.includes("正在检查")));

    // panel.check-failed
    const checkFailed = vmFor("panel.check-failed");
    assert.equal(checkFailed.kind, "panel");
    assert.equal(checkFailed.top.statusWarning, true);
    assert.ok(checkFailed.top.notices.some((n) => n.kind === "check_failed" && n.secondaryText === "下面是第 1 轮的结果。"));

    // panel.partial
    const partial = vmFor("panel.partial");
    assert.equal(partial.kind, "panel");
    assert.ok(partial.direction.failed.some((f) => f.includes("Claude：连接超时")));
    assert.ok(partial.direction.partialNote?.includes("本轮仅有 Gemini 的检查结果"));

    // panel.disagree
    const disagree = vmFor("panel.disagree");
    assert.equal(disagree.kind, "panel");
    assert.equal(disagree.direction.differsText, "两家看法不同");
    assert.equal(disagree.direction.differsRoundId, 1);
    assert.ok(disagree.direction.concerns.length > 0);
    assert.ok(disagree.direction.missing.length > 0);
    assert.equal(disagree.decisions.title, "需要你决定（1）");
    assert.equal(disagree.advice.items[0].source, "两家都提了");

    // panel.busy
    const busy = vmFor("panel.busy");
    assert.equal(busy.kind, "panel");
    assert.ok(busy.activity.primaryText.startsWith("GPT 正在运行 cargo test import · 已 "));

    // panel.gate-waiting
    const gateWait = vmFor("panel.gate-waiting");
    assert.equal(gateWait.kind, "panel");
    assert.ok(gateWait.activity.primaryText.startsWith("正在核实本轮结果，GPT 暂未结束 · 已 "));

    // panel.gate-blocked
    const gateBlocked = vmFor("panel.gate-blocked");
    assert.equal(gateBlocked.kind, "panel");
    assert.equal(gateBlocked.activity.primaryText, "本轮已自动返工一次，不再继续拦截。");
    assert.ok(gateBlocked.direction.blocking.includes("测试 resume_twice 还在失败"));

    // panel.goal-change
    const goalChange = vmFor("panel.goal-change");
    assert.equal(goalChange.kind, "panel");
    assert.equal(goalChange.top.supervisorsLine, "Claude（单家监督）");
    assert.equal(goalChange.decisions.items[0].kind, "goal_change");
    assert.equal(goalChange.goal.changedTurn, null);
    assert.equal(goalChange.goal.history.length, 0);

    // panel.decision-drafted (fixture has sent; also check drafted variant)
    const decDrafted = vmFor("panel.decision-drafted");
    assert.equal(decDrafted.kind, "panel");
    assert.equal(decDrafted.decisions.title, "你的决定");
    assert.ok(decDrafted.decisions.items[0].summaryLine.includes("已决定：撤回"));

    const draftedVariant = structuredClone(loadFixture<PanelSnapshot>("panel.decision-drafted"));
    if (draftedVariant.decisions?.[0]) draftedVariant.decisions[0].status = "drafted";
    const draftedVm = buildPanelViewModel({
      phase: "ready",
      snapshot: draftedVariant,
      nowMs: draftedVariant.now_ms ?? 0,
      supportsDraft: true,
    });
    assert.equal(draftedVm.kind, "panel");
    assert.equal(draftedVm.decisions.items[0].summaryLine, "已决定：撤回 · 已加入草稿，等待发送");

    // panel.followed
    const followed = vmFor("panel.followed");
    assert.equal(followed.kind, "panel");
    assert.equal(followed.decisions.items[0].summaryLine, "已决定：单独提交 · GPT 已按这个决定做");
    assert.equal(followed.goal.acceptance[0].statusLabel, "已满足");
    assert.equal(followed.progress.items[0].statusLabel, "已验收");

    // panel.relayed
    const relayed = vmFor("panel.relayed");
    assert.equal(relayed.kind, "panel");
    assert.equal(relayed.advice.items[0].stateText, "已自动转达");
    assert.equal(relayed.advice.lastRelay?.text, "第 3 轮 · 已自动转达 4 条意见");

    // panel.plans-compared
    const plansCompared = vmFor("panel.plans-compared");
    assert.equal(plansCompared.kind, "panel");
    assert.equal(plansCompared.plans.state, "compared");
    assert.equal(plansCompared.plans.points[0].recommendationLabel, "综合建议");
    assert.equal(plansCompared.plans.points[0].recommendation, "记在游标表里");

    // panel.plans-failed
    const plansFailed = vmFor("panel.plans-failed");
    assert.equal(plansFailed.kind, "panel");
    assert.ok(plansFailed.plans.failedText?.startsWith("独立方案没有出成："));

    // panel.ask-busy
    const askBusy = vmFor("panel.ask-busy");
    assert.equal(askBusy.kind, "panel");
    assert.equal(askBusy.ask.title, "问评审团 · 进行中");
    assert.equal(askBusy.ask.note, "正在问 Claude、Gemini…");

    // panel.ask-done
    const askDone = vmFor("panel.ask-done");
    assert.equal(askDone.kind, "panel");
    assert.ok(askDone.ask.mergedAnswer?.includes("两种都可行"));
    assert.equal(askDone.ask.collapseAnswers, true);

    // panel.ask-partial
    const askPartial = vmFor("panel.ask-partial");
    assert.equal(askPartial.kind, "panel");
    assert.equal(askPartial.ask.mergedAnswer, null);
    assert.equal(askPartial.ask.collapseAnswers, false);
    assert.ok(askPartial.ask.failed.includes("Gemini：连接超时"));

    // panel.ask-failed
    const askFailed = vmFor("panel.ask-failed");
    assert.equal(askFailed.kind, "panel");
    assert.equal(askFailed.ask.status, "failed");
    assert.equal(askFailed.ask.note, "这次提问未能完成，请重试。");

    // panel.budget-daily
    const budgetDaily = vmFor("panel.budget-daily");
    assert.equal(budgetDaily.kind, "panel");
    assert.equal(budgetDaily.banners[0].actionLabel, "调高上限");
    assert.equal(budgetDaily.banners[0].overlayTarget, "budget");

    // panel.consent-needed
    const consentNeeded = vmFor("panel.consent-needed");
    assert.equal(consentNeeded.kind, "panel");
    assert.equal(consentNeeded.banners[0].actionLabel, "去确认");
    assert.equal(consentNeeded.banners[0].overlayTarget, "supervisors");

    // Draft button hidden when host does not support draft (10.5)
    const noDraft = vmFor("panel.drift-reviewed", { supportsDraft: false });
    assert.equal(noDraft.kind, "panel");
    assert.equal(noDraft.advice.items[0].showSend, true);
    assert.equal(noDraft.advice.items[0].showDraft, false);
    assert.equal(noDraft.advice.reworkGroups[0].showDraft, false);
  });

  it("never throws when any top-level field of any panel.* fixture is deleted or set to null (10.4)", () => {
    for (const name of panelFixtures) {
      const original = loadFixture<Record<string, unknown>>(name);
      const keys = Object.keys(original);
      for (const key of keys) {
        const deletedCopy = structuredClone(original);
        delete deletedCopy[key];
        assert.doesNotThrow(
          () =>
            buildPanelViewModel({
              phase: "ready",
              snapshot: deletedCopy as PanelSnapshot,
              nowMs: 1_797_445_351_900,
              supportsDraft: true,
            }),
          `threw when deleting "${key}" from ${name}`,
        );

        const nullCopy = structuredClone(original);
        nullCopy[key] = null;
        assert.doesNotThrow(
          () =>
            buildPanelViewModel({
              phase: "ready",
              snapshot: nullCopy as PanelSnapshot,
              nowMs: 1_797_445_351_900,
              supportsDraft: true,
            }),
          `threw when setting "${key}" to null in ${name}`,
        );
      }
    }
  });
});

describe("Review detail viewmodel across all review-detail.* fixtures (10.6)", () => {
  const detailFixtures = listFixtures("review-detail.");

  it("renders every review-detail.* fixture cleanly", () => {
    assert.ok(detailFixtures.length >= 6);
    for (const name of detailFixtures) {
      if (name === "review-detail.list") continue;
      const raw = loadFixture<ReviewDetailData>(name);
      assert.doesNotThrow(() => {
        const vm = buildReviewDetailViewModel(raw);
        assert.ok(vm.kind);
      }, `failed on ${name}`);
    }

    const sideBySide = buildReviewDetailViewModel(loadFixture<ReviewDetailData>("review-detail.side-by-side"));
    assert.equal(sideBySide.kind, "review");
    assert.equal(sideBySide.sideBySide, true);
    assert.equal(sideBySide.sideBySideNotice, "两家意见已收到，暂时无法生成综合结论。");
    assert.equal(sideBySide.originals.length, 2);

    const review = buildReviewDetailViewModel(loadFixture<ReviewDetailData>("review-detail.review"));
    assert.equal(review.kind, "review");
    assert.equal(review.sideBySide, false);
    assert.equal(review.conclusionHeading, "评审结论");
    assert.equal(review.groups.length, 2);
    assert.ok(review.callsSummary.includes("Claude 1,100 token"));

    const compare = buildReviewDetailViewModel(loadFixture<ReviewDetailData>("review-detail.compare"));
    assert.equal(compare.kind, "compare");
    assert.equal(compare.points.length, 1);
    assert.equal(compare.proposals.length, 2);

    const proposal = buildReviewDetailViewModel(loadFixture<ReviewDetailData>("review-detail.proposal"));
    assert.equal(proposal.kind, "proposal");
    assert.equal(proposal.proposals.length, 2);

    const relay = buildReviewDetailViewModel(loadFixture<ReviewDetailData>("review-detail.relay"));
    assert.equal(relay.kind, "relay");
    assert.equal(relay.heading, "附给 GPT 的原话");
    assert.ok(relay.text.includes("独立评审模型"));

    const gate = buildReviewDetailViewModel(loadFixture<ReviewDetailData>("review-detail.gate"));
    assert.equal(gate.kind, "gate");
    assert.equal(gate.heading, "让 GPT 继续时说的话");
    assert.ok(gate.text.includes("还不能结束"));
  });
});
