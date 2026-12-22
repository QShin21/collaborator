import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { focusAfter, leadingButton } from "../src/panel/render";
import { buildPanelViewModel, buildReviewDetailViewModel, formatReviewRow } from "../src/panel/viewmodel";
import type { PanelSnapshot, ReviewDetailData } from "../src/types";
import { listFixtures, loadFixture } from "./helpers";

function vmFor(name: string, opts: { supportsDraft?: boolean; hooksHealth?: { ok: boolean; total: number; trusted: number } } = {}) {
  const snapshot = loadFixture<PanelSnapshot>(name);
  return buildPanelViewModel({
    phase: "ready",
    snapshot,
    nowMs: snapshot.now_ms ?? 1_797_445_351_900,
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
    assert.equal(unknown.advice.emptyText, "等你和 GPT 开始");

    // panel.unknown with untrusted hooks
    const unknownHooks = vmFor("panel.unknown", { hooksHealth: { ok: true, total: 5, trusted: 3 } });
    assert.equal(unknownHooks.kind, "panel");
    assert.equal(unknownHooks.top.statusText, "未收到对话内容");
    assert.ok(unknownHooks.top.notices.some((n) => n.text.includes("已信任 3/5") && n.text.includes("“Review hooks”")));

    // panel.unconfigured
    const unconf = vmFor("panel.unconfigured");
    assert.equal(unconf.kind, "fullpage_message");
    assert.equal(unconf.title, "还没有配置监督模型");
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
    assert.equal(firstTurn.activity.text, "GPT 正在处理");
    assert.ok(firstTurn.activity.elapsedText.startsWith("已 "));
    // The verdict above says that there is none yet; nothing else has to repeat it.
    assert.equal(firstTurn.top.label, "还没有判断");
    assert.equal(firstTurn.advice.emptyText, null);

    // panel.checking
    const checking = vmFor("panel.checking");
    assert.equal(checking.kind, "panel");
    assert.deepEqual([checking.top.basis, checking.top.statusText], ["依据第 1 轮", "正在检查第 2 轮…"]);
    assert.deepEqual(checking.top.notices, []);

    // panel.check-failed
    const checkFailed = vmFor("panel.check-failed");
    assert.equal(checkFailed.kind, "panel");
    assert.equal(checkFailed.top.statusWarning, true);
    assert.ok(checkFailed.top.notices.some((n) => n.kind === "check_failed"));

    // panel.partial
    const partial = vmFor("panel.partial");
    assert.equal(partial.kind, "panel");
    assert.deepEqual(partial.direction.failed, [{ seat: 1, name: "Claude", text: "连接超时" }]);
    assert.deepEqual(
      partial.direction.notes.map((n) => [n.seat, n.name, n.label]),
      [[2, "Gemini", "方向正常"]],
    );
    assert.ok(partial.direction.partialNote?.includes("本轮仅有 Gemini 的检查结果"));

    // panel.disagree
    const disagree = vmFor("panel.disagree");
    assert.equal(disagree.kind, "panel");
    assert.equal(disagree.direction.differsText, "两家看法不同");
    assert.equal(disagree.direction.differsRoundId, 1);
    assert.deepEqual(
      disagree.direction.notes.map((n) => [n.seat, n.name, n.verdict]),
      [
        [1, "Claude", "on_track"],
        [2, "Gemini", "maybe_off"],
      ],
    );
    assert.equal(disagree.direction.concerns[0].name, "Gemini");
    assert.ok(disagree.direction.concerns[0].text.length > 0);
    assert.ok(disagree.direction.missing.length > 0);
    assert.equal(disagree.decisions.pendingCount, 1);
    assert.equal(disagree.advice.items[0].source, "两家都提了");
    assert.deepEqual(disagree.advice.items[0].seats, [
      { seat: 1, name: "Claude" },
      { seat: 2, name: "Gemini" },
    ]);

    // panel.busy
    const busy = vmFor("panel.busy");
    assert.equal(busy.kind, "panel");
    assert.equal(busy.activity.text, "GPT 正在运行 cargo test import");
    assert.equal(busy.activity.idle, false);
    assert.ok(busy.activity.sinceMs !== null && busy.activity.elapsedText.startsWith("已 "));

    // panel.gate-waiting
    const gateWait = vmFor("panel.gate-waiting");
    assert.equal(gateWait.kind, "panel");
    assert.equal(gateWait.activity.text, "正在核实本轮结果，GPT 暂未结束");
    assert.ok(gateWait.activity.sinceMs !== null && gateWait.activity.elapsedText.startsWith("已 "));

    // panel.gate-blocked
    const gateBlocked = vmFor("panel.gate-blocked");
    assert.equal(gateBlocked.kind, "panel");
    assert.equal(gateBlocked.activity.text, "这一轮还没做完，已让 GPT 继续");
    assert.equal(gateBlocked.activity.sinceMs, null);
    assert.ok(gateBlocked.direction.blocking.includes("测试 resume_twice 还在失败"));

    // panel.goal-change
    const goalChange = vmFor("panel.goal-change");
    assert.equal(goalChange.kind, "panel");
    assert.deepEqual(goalChange.top.supervisors, [{ seat: 1, name: "Claude" }]);
    assert.equal(goalChange.decisions.items[0].kind, "goal_change");
    assert.equal(goalChange.goal.changedTurn, null);
    assert.equal(goalChange.goal.history.length, 0);

    // panel.decision-drafted (fixture has sent; also check drafted variant)
    const decDrafted = vmFor("panel.decision-drafted");
    assert.equal(decDrafted.kind, "panel");
    assert.equal(decDrafted.decisions.pendingCount, 0);
    assert.equal(decDrafted.decisions.items[0].decidedText, "已决定：撤回");

    const draftedVariant = structuredClone(loadFixture<PanelSnapshot>("panel.decision-drafted"));
    if (draftedVariant.decisions?.[0]) draftedVariant.decisions[0].status = "drafted";
    const draftedVm = buildPanelViewModel({
      phase: "ready",
      snapshot: draftedVariant,
      nowMs: draftedVariant.now_ms ?? 0,
      supportsDraft: true,
    });
    assert.equal(draftedVm.kind, "panel");
    assert.equal(draftedVm.decisions.items[0].decidedText, "已决定：撤回");
    assert.equal(draftedVm.decisions.items[0].outcomeText, "已加入草稿，等待发送");

    // panel.followed
    const followed = vmFor("panel.followed");
    assert.equal(followed.kind, "panel");
    assert.equal(followed.decisions.items[0].decidedText, "已决定：单独提交");
    assert.equal(followed.decisions.items[0].outcomeText, "GPT 已按这个决定做");
    assert.deepEqual([followed.advice.items, followed.advice.reworkGroups], [[], []], "told before the turn just judged");
    assert.equal(followed.advice.emptyText, "这一轮没有额外的建议，按 GPT 的计划继续就行。");
    assert.ok(followed.advice.lastRelay);
    assert.equal(followed.goal.acceptance[0].statusLabel, "已满足");
    assert.equal(followed.progress.items[0].statusLabel, "已验收");

    // panel.relayed
    const relayed = vmFor("panel.relayed");
    assert.equal(relayed.kind, "panel");
    assert.equal(relayed.advice.items[0].stateText, "已自动转达");
    assert.equal(relayed.advice.lastRelay?.turn, 3);
    assert.equal(relayed.advice.lastRelay?.text, "已自动转达 4 条意见");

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
    assert.equal(askBusy.ask.busy, true);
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
    assert.deepEqual(askPartial.ask.failed, [{ seat: 2, name: "Gemini", text: "连接超时" }]);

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
    assert.equal(sideBySide.sideBySideNotice, "还没有综合结论，下面是两家各自的原话。");
    assert.equal(sideBySide.originals.length, 2);

    const review = buildReviewDetailViewModel(loadFixture<ReviewDetailData>("review-detail.review"));
    assert.equal(review.kind, "review");
    assert.equal(review.sideBySide, false);
    assert.equal(review.onlyName, null);
    assert.equal(review.verdict, "maybe_off");
    assert.equal(review.verdictText, "可能偏离");
    assert.equal(review.groups.length, 2);
    assert.ok(review.calls.some((c) => c.seat === 1 && c.name === "Claude 评审" && c.text.startsWith("1,100 token（")));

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

describe("What the panel says about where a verdict comes from", () => {
  const changed = (name: string, change: (snapshot: PanelSnapshot) => void) => {
    const snapshot = structuredClone(loadFixture<PanelSnapshot>(name));
    change(snapshot);
    const vm = buildPanelViewModel({ phase: "ready", snapshot, nowMs: snapshot.now_ms ?? 0, supportsDraft: true });
    assert.equal(vm.kind, "panel");
    return vm;
  };

  it("names the turn once when nothing has happened since, and both turns when something has", () => {
    const same = changed("panel.on-track", () => {});
    assert.match(same.top.basis, /^第 1 轮已检查 \d\d:\d\d$/);
    assert.equal(same.top.statusText, "");

    const failed = changed("panel.check-failed", () => {});
    assert.deepEqual([failed.top.basis, failed.top.statusText], ["依据第 1 轮", "第 2 轮检查失败"]);
    assert.equal(failed.advice.emptyText, "第 1 轮没有额外的建议。");
  });

  it("says so when a review overruled what every reviewer had said at first", () => {
    const overruled = changed("panel.review-single", () => {});
    assert.ok(overruled.top.basis.endsWith("，评审后改判"));
    assert.equal(overruled.direction.differsText, "评审前的快速判断");
    assert.equal(overruled.direction.differsRoundId, 2);

    const upheld = changed("panel.drift-reviewed", () => {});
    assert.ok(upheld.top.basis.endsWith("，评审过"));
    assert.equal(upheld.direction.differsText, null);
  });

  it("does not hide that a review came to no common conclusion", () => {
    const vm = changed("panel.synthesis-failed", () => {});
    assert.equal(vm.direction.differsText, "评审前的快速判断");
    assert.equal(vm.direction.partialNote, "评审的意见都收到了，但没能合成一个结论。");
    assert.equal(vm.direction.differsRoundId, 1);
  });

  it("does not take the check of an earlier turn for one that the review overruled", () => {
    const vm = changed("panel.review-single", (snapshot) => {
      snapshot.top!.turn = snapshot.direction!.turn! + 1;
    });
    assert.ok(vm.top.basis.endsWith("，评审过"));
    assert.equal(vm.direction.differsText, "第 1 轮检查时的判断");
    assert.equal(vm.direction.differsRoundId, null);
  });

  it("promises a closer look only while there is one", () => {
    const reviewing = changed("panel.reviewing", () => {});
    assert.equal(reviewing.direction.differsText, "两家看法不同，正在请它们细看");
    const nobody = changed("panel.reviewing", (snapshot) => {
      snapshot.direction!.review = null;
    });
    assert.equal(nobody.direction.differsText, null);
  });

  it("says to go on with the plan only when nothing on the page says otherwise", () => {
    const goOn = "这一轮没有额外的建议，按 GPT 的计划继续就行。";
    const plain = "这一轮没有额外的建议。";
    assert.equal(changed("panel.on-track", () => {}).advice.emptyText, goOn);
    for (const name of ["panel.plans-compared", "panel.goal-change", "panel.comparing"]) {
      assert.equal(changed(name, () => {}).advice.emptyText, plain, name);
    }
    const unfinished = changed("panel.on-track", (snapshot) => {
      snapshot.direction!.blocking = ["测试还在失败"];
    });
    assert.equal(unfinished.advice.emptyText, null, "the list of what is open stands right above");
    const oldGoal = changed("panel.on-track", (snapshot) => {
      snapshot.top!.stale = true;
    });
    assert.equal(oldGoal.advice.emptyText, plain);
  });

  it("keeps what GPT was told until a later turn has been judged", () => {
    const told = (turn: number, state: "relayed" | "sent" | "new" | "drafted") =>
      changed("panel.relayed", (snapshot) => {
        snapshot.top!.turn = 5;
        for (const item of [...snapshot.advice!.items!, ...snapshot.advice!.rework!]) Object.assign(item, { turn, state });
      }).advice;
    for (const state of ["relayed", "sent"] as const) {
      assert.equal(told(4, state).items.length + told(4, state).reworkGroups.length, 0, state);
      assert.ok(told(5, state).items.length > 0, `${state} about the turn on show`);
    }
    // Nobody knows whether a draft went out, and new advice has not been heard at all.
    for (const state of ["new", "drafted"] as const) assert.ok(told(4, state).items.length > 0, state);
  });

  it("says that the first verdict is on its way, unless something stands in its way", () => {
    const status = (name: string) => changed(name, () => {}).top.statusText;
    assert.equal(status("panel.first-turn-running"), "GPT 做完这一轮后开始检查");
    assert.equal(status("panel.consent-needed"), "");
    assert.equal(status("panel.on-track"), "");
  });

  it("does not take missing hooks for a conversation that has not begun", () => {
    const vm = vmFor("panel.unknown", { hooksHealth: { ok: true, total: 0, trusted: 0 } });
    assert.equal(vm.kind, "panel");
    const notice = vm.top.notices.find((n) => n.kind === "hooks");
    assert.ok(notice?.text.startsWith("没有找到 Collaborator 的钩子"));
    assert.equal(notice?.canOpenDiagnostics, true);
  });

  it("says what a lone reviewer is waiting for instead of calling it missing", () => {
    const snapshot = structuredClone(loadFixture<PanelSnapshot>("panel.unconfigured"));
    snapshot.banners = [{ code: "consent_needed", text: "Claude 的地址改了，确认后才会继续发送。", action: "confirm_scope", action_label: "去确认" }];
    const vm = buildPanelViewModel({ phase: "ready", snapshot, nowMs: 0, supportsDraft: true });
    assert.equal(vm.kind, "fullpage_message");
    assert.deepEqual([vm.title, vm.message, vm.action?.label], ["等你确认发送范围", snapshot.banners[0].text, "去确认"]);
  });

  it("blames only the reviewers that were asked and did not answer", () => {
    const data = structuredClone(loadFixture<ReviewDetailData>("review-detail.review"));
    const review = data.round!.detail!.review as unknown as { reviews: unknown[]; failed: unknown[] };
    review.reviews = review.reviews.slice(0, 1);
    review.failed = [];
    const alone = buildReviewDetailViewModel(data);
    assert.equal(alone.kind, "review");
    assert.equal(alone.partialNotice, null);
    review.failed = [{ seat: 2, reason: "连接超时" }];
    const failed = buildReviewDetailViewModel(data);
    assert.equal(failed.kind, "review");
    assert.equal(failed.partialNotice, "本次仅有 Claude 的意见，Gemini 未能回应。");
  });

  it("tells a reviewer that was not asked from one that did not answer", () => {
    const quiet = (snapshot: PanelSnapshot): void => {
      snapshot.direction!.notes = snapshot.direction!.notes!.slice(0, 1);
    };
    assert.equal(changed("panel.on-track", quiet).direction.partialNote, "这一轮只请了 Claude 检查。");
    assert.equal(changed("panel.on-track", () => {}).direction.partialNote, null);
    assert.match(changed("panel.partial", () => {}).direction.partialNote ?? "", /连接超时/);
    // With one reviewer set up there is nobody who could have been asked as well.
    assert.equal(changed("panel.budget-daily", () => {}).direction.partialNote, null);
  });

  it("says which turn a review was of, unless that is not known", () => {
    const round = { id: 4, trigger_label: "自动转达", status: "done", summary: "已自动转达 1 条意见" };
    assert.equal(formatReviewRow({ ...round, turn: 6 } as never, 0).title, "第 6 轮 自动转达");
    assert.equal(formatReviewRow({ ...round, turn: 0 } as never, 0).title, "自动转达");
    assert.equal(formatReviewRow(round as never, 0).title, "自动转达");
    assert.equal(formatReviewRow(round as never, 0).superseded, false);
    assert.equal(formatReviewRow({ ...round, superseded: true } as never, 0).superseded, true);
  });
});

describe("What stands out and where the focus goes", () => {
  it("leaves one filled button: saving, sending, resuming, choosing, then the first suggestion", () => {
    const all = ["pause:resume", "dec:choose:3", "advice:send:1", "goal:save", "dec:send:2"];
    assert.equal(leadingButton(all), "goal:save");
    assert.equal(leadingButton(all.filter((k) => k !== "goal:save")), "dec:send:2");
    assert.equal(leadingButton(["dec:choose:3", "pause:resume"]), "pause:resume");
    assert.equal(leadingButton(["advice:send:1", "advice:send:2", "dec:choose:3"]), "dec:choose:3");
    assert.equal(leadingButton(["advice:send:1", "rework:send:round:7"]), "advice:send:1");
    assert.equal(leadingButton([]), undefined);
  });

  it("never moves the focus from choosing on to the button that sends", () => {
    assert.equal(focusAfter("dec:choose:3"), "dec:question:3");
    assert.equal(focusAfter("dec:send:3"), "dec:decided:3");
    assert.equal(focusAfter("rework:send:round:7"), "rework:preview:round:7");
    assert.equal(focusAfter("goal:cancel"), "goal:edit-btn");
    assert.equal(focusAfter("menu:pause"), "top:menu-btn");
    assert.equal(focusAfter("section:usage"), null);
  });
});
