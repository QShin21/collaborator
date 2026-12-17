import {
  errorReasonText,
  formatCap,
  formatElapsed,
  formatSupervisorsLine,
  formatTime,
  formatTokens,
  formatUsd,
  seatName,
  verdictLabel,
} from "../format";
import type {
  AdviceItem,
  BannerItem,
  DecisionItem,
  GoalAcceptance,
  GoalConstraint,
  GoalHistoryEntry,
  HooksHealth,
  PanelSnapshot,
  PlanPoint,
  ProgressItem,
  ReviewDetailData,
  ReworkItem,
  RoundSummary,
  SupervisorRef,
} from "../types";
import type { PanelPhase } from "./controller";

function str(v: unknown, fallback = ""): string {
  return typeof v === "string" ? v : fallback;
}

function num(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}

function bool(v: unknown, fallback = false): boolean {
  return typeof v === "boolean" ? v : fallback;
}

function arr<T>(v: unknown): T[] {
  return Array.isArray(v) ? (v as T[]) : [];
}

function rec(v: unknown): Record<string, unknown> | null {
  return typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

export type OverlayTarget = "setup" | "settings" | "diagnostics" | "budget" | "supervisors";

export interface PanelNoticeVM {
  kind: "stale_note" | "stale_goal" | "check_failed" | "connection" | "hooks";
  text: string;
  secondaryText?: string;
  canRetryCheck?: boolean;
  canOpenDiagnostics?: boolean;
}

export interface BannerVM {
  code: string;
  text: string;
  actionLabel: string;
  overlayTarget: OverlayTarget;
}

export interface TopVM {
  verdict: string | null;
  label: string;
  differsSuffix: boolean;
  turnText: string;
  reason: string;
  supervisorsLine: string;
  statusText: string;
  statusWarning: boolean;
  notices: PanelNoticeVM[];
  paused: boolean;
}

export interface DecisionOptionVM {
  index: number;
  label: string;
  cost: string;
  isRecommended: boolean;
}

export interface DecisionCardVM {
  id: number;
  kind: "choice" | "goal_change";
  question: string;
  options: DecisionOptionVM[];
  recommended: number | null;
  whyLine: string;
  status: string;
  isPending: boolean;
  chosen: number | null;
  chosenLabel: string;
  summaryLine: string;
  followWarning: boolean;
  canSendRecorded: boolean;
  canReopenRecorded: boolean;
  roundId: number | null;
  viewOriginalsLabel: string;
  stale: boolean;
}

export interface DecisionsSectionVM {
  visible: boolean;
  title: string;
  pendingCount: number;
  items: DecisionCardVM[];
}

export interface GoalAcceptanceVM {
  id: string;
  text: string;
  status: "unmet" | "claimed" | "evidenced" | "met";
  statusLabel: string;
  evidence: string;
  userConfirmed: boolean;
}

export interface GoalSectionVM {
  canEdit: boolean;
  skeleton: boolean;
  emptyText: string | null;
  text: string;
  userConfirmed: boolean;
  constraints: Array<{ text: string; userConfirmed: boolean }>;
  constraintsOverflowCount: number;
  acceptance: GoalAcceptanceVM[];
  acceptanceCollapsedList: GoalAcceptanceVM[];
  acceptanceOverflowTotal: number | null;
  changedTurn: number | null;
  history: Array<{ replacedTurn: number; text: string }>;
}

export interface ProgressItemVM {
  title: string;
  status: "accepted" | "evidenced" | "claimed";
  statusLabel: string;
  evidence: string;
}

export interface ProgressSectionVM {
  skeleton: boolean;
  emptyText: string | null;
  items: ProgressItemVM[];
  overflowCount: number;
}

export interface ActivitySectionVM {
  skeleton: boolean;
  emptyText: string | null;
  primaryText: string;
  liveSinceMs: number | null;
  livePrefix: string;
  phases: string[];
  notStartedText: string | null;
}

export interface DirectionSectionVM {
  skeleton: boolean;
  emptyText: string | null;
  stale: boolean;
  notes: string[];
  failed: string[];
  partialNote: string | null;
  differsText: string | null;
  differsRoundId: number | null;
  concerns: string[];
  blocking: string[];
  missing: string[];
}

export interface AdviceItemVM {
  id: number;
  number: number;
  text: string;
  doneWhen: string;
  basis: string;
  source: string;
  state: "new" | "sent" | "drafted" | "relayed";
  stateText: string | null;
  showSend: boolean;
  showDraft: boolean;
  stale: boolean;
  preview: string;
}

export interface ReworkGroupVM {
  key: string;
  roundId: number | null;
  firstAdviceId: number;
  texts: string[];
  state: "new" | "sent" | "drafted" | "relayed";
  stateText: string | null;
  showSend: boolean;
  showDraft: boolean;
  stale: boolean;
}

export interface AdviceSectionVM {
  skeleton: boolean;
  emptyText: string | null;
  items: AdviceItemVM[];
  reworkGroups: ReworkGroupVM[];
  lastRelay: { roundId: number; text: string } | null;
}

export interface PlanPointVM {
  question: string;
  gpt: string;
  pointIds: string[];
  recommendationLabel: string;
  recommendation: string;
  reason: string;
}

export interface PlansSectionVM {
  title: string;
  state: string;
  summary: string;
  proposalRound: number | null;
  compareRound: number | null;
  points: PlanPointVM[];
  emptyText: string | null;
  failedText: string | null;
}

export interface ReviewRowVM {
  id: number;
  kind: string;
  timeText: string;
  triggerLabel: string;
  status: string;
  summaryText: string;
}

export interface ReviewsSectionVM {
  title: string;
  count: number;
  items: ReviewRowVM[];
  hasMore: boolean;
  emptyText: string | null;
}

export interface AskSectionVM {
  title: string;
  busy: boolean;
  status: string;
  roundId: number | null;
  question: string;
  note: string | null;
  placeholder: string;
  askedQuestion: string | null;
  mergedAnswer: string | null;
  mergedDifferences: string[];
  mergedCaveats: string[];
  answers: Array<{ seat: number; name: string; answer: string; caveats: string[] }>;
  collapseAnswers: boolean;
  failed: string[];
}

export interface UsageSectionVM {
  summaryLine: string;
  seatsLine: string;
  footnote: string;
}

export type PanelViewModel =
  | { kind: "skeleton" }
  | {
      kind: "fullpage_message";
      message: string;
      subnote?: string;
      action?: {
        label: string;
        type: "start_worker" | "open_overlay" | "supervise" | "reload";
        overlayTarget?: OverlayTarget;
      };
    }
  | {
      kind: "panel";
      supervisors: SupervisorRef[];
      banners: BannerVM[];
      top: TopVM;
      pauseBar: { note: string } | null;
      decisions: DecisionsSectionVM;
      goal: GoalSectionVM;
      progress: ProgressSectionVM;
      activity: ActivitySectionVM;
      direction: DirectionSectionVM;
      advice: AdviceSectionVM;
      plans: PlansSectionVM;
      reviews: ReviewsSectionVM;
      ask: AskSectionVM;
      usage: UsageSectionVM;
    };

export interface PanelViewInput {
  phase: PanelPhase;
  errorMessage?: string;
  snapshot: PanelSnapshot | null;
  hooksHealth?: HooksHealth | null;
  showRetryNotice?: boolean;
  nowMs: number;
  locale?: string;
  timeZone?: string;
  supportsDraft: boolean;
}

function defaultScopeNote(scope: string): string {
  switch (scope) {
    case "excluded":
      return "这个项目在“不监督的项目”里，Collaborator 没有读取这条对话。";
    case "cloud":
      return "这条对话由云端协调，暂不支持监督。请换一条在本机运行的对话。";
    case "sub_agent":
      return "这是 GPT 自己开的子任务，不单独监督。";
    case "undecided":
      return "这条对话开始于你开启监督之前，默认不监督。";
    case "paused":
      return "监督已暂停。暂停期间的消息不会发送给监督方，恢复后也不会自动补发。";
    default:
      return "";
  }
}

function normalizeAcceptanceStatus(raw: string): "unmet" | "claimed" | "evidenced" | "met" {
  if (raw === "claimed" || raw === "evidenced" || raw === "met") return raw;
  return "unmet";
}

function acceptanceStatusLabel(status: "unmet" | "claimed" | "evidenced" | "met"): string {
  switch (status) {
    case "unmet":
      return "还没满足";
    case "claimed":
      return "GPT 说满足了，暂无证据";
    case "evidenced":
      return "已有证据，待核实";
    case "met":
      return "已满足";
  }
}

function normalizeProgressStatus(raw: string): "accepted" | "evidenced" | "claimed" {
  if (raw === "accepted" || raw === "evidenced") return raw;
  return "claimed";
}

function progressStatusLabel(status: "accepted" | "evidenced" | "claimed"): string {
  switch (status) {
    case "accepted":
      return "已验收";
    case "evidenced":
      return "已有证据，待核实";
    case "claimed":
      return "GPT 已报告完成，暂无证据";
  }
}

function adviceActionState(
  rawState: string,
  stale: boolean,
  supportsDraft: boolean,
): { state: "new" | "sent" | "drafted" | "relayed"; stateText: string | null; showSend: boolean; showDraft: boolean } {
  const state: "new" | "sent" | "drafted" | "relayed" =
    rawState === "sent" || rawState === "drafted" || rawState === "relayed" ? rawState : "new";
  if (stale) {
    const stateText =
      state === "sent" ? "已发给 GPT" : state === "drafted" ? "已加入草稿" : state === "relayed" ? "已自动转达" : null;
    return { state, stateText, showSend: false, showDraft: false };
  }
  switch (state) {
    case "new":
      return { state, stateText: null, showSend: true, showDraft: supportsDraft };
    case "sent":
      return { state, stateText: "已发给 GPT", showSend: false, showDraft: false };
    case "drafted":
      return { state, stateText: "已加入草稿", showSend: true, showDraft: false };
    case "relayed":
      return { state, stateText: "已自动转达", showSend: false, showDraft: false };
  }
}

export function buildPanelViewModel(input: PanelViewInput): PanelViewModel {
  const { phase, errorMessage, snapshot, hooksHealth, showRetryNotice, nowMs, locale, timeZone, supportsDraft } = input;

  if (phase === "fatal") {
    return {
      kind: "fullpage_message",
      message: "面板出了点问题。",
      action: { label: "重新加载", type: "reload" },
    };
  }
  if (phase === "worker_unavailable") {
    return {
      kind: "fullpage_message",
      message: "Collaborator 的后台进程没有运行。",
      action: { label: "启动", type: "start_worker" },
    };
  }
  if (phase === "worker_start_failed") {
    return {
      kind: "fullpage_message",
      message: "Collaborator 的后台进程没有运行。",
      action: { label: "启动失败，打开诊断", type: "open_overlay", overlayTarget: "diagnostics" },
    };
  }
  if (phase === "version_mismatch") {
    return {
      kind: "fullpage_message",
      message: str(errorMessage, "Collaborator 后台和插件版本不一致。"),
      action: { label: "打开诊断", type: "open_overlay", overlayTarget: "diagnostics" },
    };
  }
  if (phase === "unidentified_thread") {
    return {
      kind: "fullpage_message",
      message: "没能确认这个面板对应哪条对话，所以不显示任何内容。",
      action: { label: "打开诊断", type: "open_overlay", overlayTarget: "diagnostics" },
    };
  }
  if (phase === "loading" || !snapshot || typeof snapshot !== "object") {
    return { kind: "skeleton" };
  }

  const scope = str(snapshot.scope, "ready");
  const setupComplete = bool(snapshot.setup_complete, true);
  const scopeNote = str(snapshot.scope_note) || defaultScopeNote(scope);

  if (scope === "unconfigured" || !setupComplete) {
    return {
      kind: "fullpage_message",
      message: "还没有配置监督模型。",
      action: { label: "去设置", type: "open_overlay", overlayTarget: "setup" },
    };
  }
  if (scope === "excluded" || scope === "cloud" || scope === "sub_agent") {
    return { kind: "fullpage_message", message: scopeNote };
  }
  if (scope === "unreadable") {
    return {
      kind: "fullpage_message",
      message: scopeNote || "无法读取这条对话的内容。",
      action: { label: "打开诊断", type: "open_overlay", overlayTarget: "diagnostics" },
    };
  }
  if (scope === "undecided") {
    return {
      kind: "fullpage_message",
      message: scopeNote,
      subnote: "只发这之后的内容",
      action: { label: "从现在开始监督", type: "supervise" },
    };
  }

  const supervisors = arr<SupervisorRef>(snapshot.supervisors).filter(
    (s) => s && typeof s === "object" && typeof s.seat === "number",
  );
  const topRaw = rec(snapshot.top);
  const topStatusRaw = rec(topRaw?.status);
  const statusCode = str(topStatusRaw?.code);
  const statusTurn = num(topStatusRaw?.turn);
  const known = bool(snapshot.known, true);
  const notStarted = !known || statusCode === "no_content";

  const directionRaw = rec(snapshot.direction);
  const checkingFirstTurn =
    !notStarted &&
    directionRaw === null &&
    statusCode === "checking" &&
    (statusTurn === null || statusTurn <= 1);

  // Yellow banners (7.2).
  const banners: BannerVM[] = arr<BannerItem>(snapshot.banners)
    .filter((b) => b && typeof b === "object" && str(b.text).length > 0)
    .map((b) => ({
      code: str(b.code),
      text: str(b.text),
      actionLabel: str(b.action_label, "打开设置"),
      overlayTarget:
        b.action === "raise_budget"
          ? "budget"
          : b.action === "confirm_scope"
            ? "supervisors"
            : "settings",
    }));

  // Top 3 lines & notices (7.2).
  const verdict = typeof topRaw?.verdict === "string" ? topRaw.verdict : null;
  const label = notStarted ? "还没有判断" : str(topRaw?.label) || verdictLabel(verdict);
  const topTurn = num(topRaw?.turn);
  const differs = bool(topRaw?.differs, false);
  const fromReview = num(topRaw?.from_review);
  const differsSuffix = !notStarted && differs && fromReview === null;
  const turnText = !notStarted && verdict !== null && topTurn !== null ? `依据第 ${topTurn} 轮` : "";
  const reason = notStarted ? "" : str(topRaw?.reason);

  const untrustedHooks =
    notStarted &&
    hooksHealth &&
    hooksHealth.ok === true &&
    typeof hooksHealth.trusted === "number" &&
    typeof hooksHealth.total === "number" &&
    hooksHealth.trusted < hooksHealth.total
      ? { trusted: hooksHealth.trusted, total: hooksHealth.total }
      : null;

  const statusText = notStarted
    ? untrustedHooks
      ? "未收到对话内容"
      : ""
    : str(topStatusRaw?.text);

  const notices: PanelNoticeVM[] = [];
  if (untrustedHooks) {
    notices.push({
      kind: "hooks",
      text: `Collaborator 的钩子还没有全部信任（已信任 ${untrustedHooks.trusted}/${untrustedHooks.total}），所以收不到这条对话。在 ChatGPT 里点击输入框附近的“Review hooks”，或打开“设置 > Hooks”，逐个查看并信任，然后发一条新消息。`,
    });
  }
  const staleNote = str(topRaw?.stale_note);
  if (staleNote) {
    notices.push({ kind: "stale_note", text: staleNote });
  }
  if (bool(topRaw?.stale, false)) {
    notices.push({ kind: "stale_goal", text: "以下结论基于之前的目标，新的检查结果出来后会更新。" });
  }
  const checkFailedRaw = rec(snapshot.check_failed);
  if (checkFailedRaw && str(checkFailedRaw.note)) {
    const lastDone = num(checkFailedRaw.last_done);
    notices.push({
      kind: "check_failed",
      text: str(checkFailedRaw.note),
      secondaryText: lastDone !== null && lastDone > 0 ? `下面是第 ${lastDone} 轮的结果。` : undefined,
      canRetryCheck: true,
      canOpenDiagnostics: true,
    });
  }
  if (showRetryNotice) {
    notices.push({ kind: "connection", text: "暂时连不上 Collaborator，正在重试…" });
  }

  const top: TopVM = {
    verdict: notStarted ? null : verdict,
    label,
    differsSuffix,
    turnText,
    reason,
    supervisorsLine: formatSupervisorsLine(supervisors),
    statusText,
    statusWarning: statusCode === "failed",
    notices,
    paused: bool(snapshot.paused, scope === "paused"),
  };

  const pauseBar = scope === "paused" ? { note: scopeNote || defaultScopeNote("paused") } : null;

  // Decisions (7.3).
  const rawDecisions = arr<DecisionItem>(snapshot.decisions).filter(
    (d) => d && typeof d === "object" && typeof d.id === "number",
  );
  const pendingRaw = rawDecisions.filter((d) => str(d.status, "pending") === "pending");
  const decidedRaw = rawDecisions.filter((d) => str(d.status, "pending") !== "pending").slice(0, 5);
  const orderedDecisions = [...pendingRaw, ...decidedRaw];
  const viewOriginalsLabel =
    supervisors.length === 1 ? `查看 ${supervisors[0].name} 的原话` : "查看两家原话";

  const decisionCards: DecisionCardVM[] = orderedDecisions.map((d) => {
    const kind: "choice" | "goal_change" = d.kind === "goal_change" ? "goal_change" : "choice";
    const recommended = num(d.recommended);
    const options: DecisionOptionVM[] = arr(d.options).map((o, index) => {
      const opt = rec(o);
      return {
        index,
        label: str(opt?.label),
        cost: str(opt?.cost),
        isRecommended: recommended === index,
      };
    });
    const why = str(d.why);
    const recOption = recommended !== null ? options[recommended] : undefined;
    const whyLine = why ? (recOption?.label ? `为什么推荐${recOption.label}：${why}` : why) : "";
    const status = str(d.status, "pending");
    const chosen = num(d.chosen);
    const chosenLabel = chosen !== null && options[chosen] ? options[chosen].label : "";
    const follow = str(d.follow, "unknown");

    let summaryLine = "";
    let followWarning = false;
    if (kind === "goal_change") {
      summaryLine = `已决定：${chosenLabel}`;
    } else if (status === "sent") {
      if (follow === "followed") {
        summaryLine = `已决定：${chosenLabel} · GPT 已按这个决定做`;
      } else if (follow === "not_followed") {
        summaryLine = `已决定：${chosenLabel} · GPT 还没有按这个决定做`;
        followWarning = true;
      } else {
        summaryLine = `已决定：${chosenLabel} · 已发给 GPT，等待落实`;
      }
    } else if (status === "drafted") {
      summaryLine = `已决定：${chosenLabel} · 已加入草稿，等待发送`;
    } else if (status === "recorded") {
      summaryLine = `已决定：${chosenLabel} · 已记录，尚未发给 GPT`;
    } else if (status === "self") {
      summaryLine = "你选择自己处理";
    } else if (chosenLabel) {
      summaryLine = `已决定：${chosenLabel}`;
    }

    return {
      id: d.id,
      kind,
      question: str(d.question),
      options,
      recommended,
      whyLine,
      status,
      isPending: status === "pending",
      chosen,
      chosenLabel,
      summaryLine,
      followWarning,
      canSendRecorded: kind !== "goal_change" && status === "recorded",
      canReopenRecorded: kind !== "goal_change" && status === "recorded",
      roundId: num(d.round_id),
      viewOriginalsLabel,
      stale: bool(d.stale, false),
    };
  });

  const decisions: DecisionsSectionVM = {
    visible: decisionCards.length > 0,
    title: pendingRaw.length > 0 ? `需要你决定（${pendingRaw.length}）` : "你的决定",
    pendingCount: pendingRaw.length,
    items: decisionCards,
  };

  // Current Goal (7.4).
  const goalRaw = rec(snapshot.goal);
  let goal: GoalSectionVM;
  if (!goalRaw || !str(goalRaw.text)) {
    goal = {
      canEdit: !notStarted,
      skeleton: checkingFirstTurn,
      emptyText: notStarted ? "等你和 GPT 开始" : checkingFirstTurn ? null : "还没有整理出目标",
      text: "",
      userConfirmed: false,
      constraints: [],
      constraintsOverflowCount: 0,
      acceptance: [],
      acceptanceCollapsedList: [],
      acceptanceOverflowTotal: null,
      changedTurn: null,
      history: [],
    };
  } else {
    const constraints = arr<GoalConstraint>(goalRaw.constraints)
      .filter((c) => c && typeof c === "object" && str(c.text).length > 0)
      .map((c) => ({ text: str(c.text), userConfirmed: bool(c.user_confirmed, false) }));

    const acceptance: GoalAcceptanceVM[] = arr<GoalAcceptance>(goalRaw.acceptance)
      .filter((a) => a && typeof a === "object" && str(a.text).length > 0)
      .map((a, idx) => {
        const st = normalizeAcceptanceStatus(str(a.status));
        return {
          id: str(a.id, `A${idx + 1}`),
          text: str(a.text),
          status: st,
          statusLabel: acceptanceStatusLabel(st),
          evidence: str(a.evidence),
          userConfirmed: bool(a.user_confirmed, false),
        };
      });

    let acceptanceCollapsedList = acceptance;
    let acceptanceOverflowTotal: number | null = null;
    if (acceptance.length > 3) {
      const nonMet = acceptance.filter((a) => a.status !== "met");
      acceptanceCollapsedList = nonMet.length > 0 ? nonMet.slice(0, 3) : acceptance.slice(0, 3);
      acceptanceOverflowTotal = acceptance.length;
    }

    const changedTurn = num(goalRaw.changed_turn);
    const history =
      changedTurn !== null
        ? arr<GoalHistoryEntry>(goalRaw.history)
            .filter((h) => h && typeof h === "object" && str(h.text).length > 0)
            .map((h) => ({ replacedTurn: num(h.replaced_turn) ?? 0, text: str(h.text) }))
        : [];

    goal = {
      canEdit: !notStarted,
      skeleton: false,
      emptyText: null,
      text: str(goalRaw.text),
      userConfirmed: bool(goalRaw.user_confirmed, false),
      constraints,
      constraintsOverflowCount: Math.max(0, constraints.length - 3),
      acceptance,
      acceptanceCollapsedList,
      acceptanceOverflowTotal,
      changedTurn,
      history,
    };
  }

  // Progress (7.5).
  const progressItems: ProgressItemVM[] = arr<ProgressItem>(snapshot.progress)
    .filter((p) => p && typeof p === "object" && str(p.title).length > 0)
    .map((p) => {
      const st = normalizeProgressStatus(str(p.status));
      return {
        title: str(p.title),
        status: st,
        statusLabel: progressStatusLabel(st),
        evidence: str(p.evidence),
      };
    });
  const progress: ProgressSectionVM = {
    skeleton: progressItems.length === 0 && checkingFirstTurn,
    emptyText:
      progressItems.length > 0
        ? null
        : notStarted
          ? "等你和 GPT 开始"
          : checkingFirstTurn
            ? null
            : "还没有报告完成的事项",
    items: progressItems,
    overflowCount: Math.max(0, progressItems.length - 5),
  };

  // Activity (7.6).
  const activityRaw = rec(snapshot.activity);
  const gateRaw = rec(activityRaw?.gate);
  const running = bool(activityRaw?.running, false);
  const doing = str(activityRaw?.doing);
  const sinceMs = num(activityRaw?.since_ms);
  const phases = arr<string>(activityRaw?.phases).filter((p) => typeof p === "string" && p.length > 0);
  const notStartedCount = num(activityRaw?.not_started) ?? 0;

  let activity: ActivitySectionVM;
  if (notStarted) {
    activity = {
      skeleton: false,
      emptyText: "等你和 GPT 开始",
      primaryText: "",
      liveSinceMs: null,
      livePrefix: "",
      phases: [],
      notStartedText: null,
    };
  } else if (checkingFirstTurn && !gateRaw && !running && phases.length === 0 && notStartedCount === 0) {
    activity = {
      skeleton: true,
      emptyText: null,
      primaryText: "",
      liveSinceMs: null,
      livePrefix: "",
      phases: [],
      notStartedText: null,
    };
  } else {
    let primaryText = "等你的下一条消息";
    let liveSinceMs: number | null = null;
    let livePrefix = "";
    if (gateRaw && str(gateRaw.text)) {
      const gateText = str(gateRaw.text);
      const gateSince = num(gateRaw.since_ms);
      if (str(gateRaw.phase) === "waiting" && gateSince !== null) {
        livePrefix = gateText;
        liveSinceMs = gateSince;
        primaryText = `${gateText} · ${formatElapsed(nowMs - gateSince)}`;
      } else {
        primaryText = gateText;
      }
    } else if (running) {
      const prefix = doing ? `GPT ${doing}` : "GPT 正在处理";
      if (sinceMs !== null) {
        livePrefix = prefix;
        liveSinceMs = sinceMs;
        primaryText = `${prefix} · ${formatElapsed(nowMs - sinceMs)}`;
      } else {
        primaryText = prefix;
      }
    }
    activity = {
      skeleton: false,
      emptyText: null,
      primaryText,
      liveSinceMs,
      livePrefix,
      phases,
      notStartedText: notStartedCount > 0 ? `还没开始的 ${notStartedCount} 项` : null,
    };
  }

  // Direction (7.7).
  let direction: DirectionSectionVM;
  if (!directionRaw) {
    direction = {
      skeleton: checkingFirstTurn,
      emptyText: notStarted ? "等你和 GPT 开始" : checkingFirstTurn ? null : "还没有检查结果",
      stale: false,
      notes: [],
      failed: [],
      partialNote: null,
      differsText: null,
      differsRoundId: null,
      concerns: [],
      blocking: [],
      missing: [],
    };
  } else {
    const notes = arr(directionRaw.notes)
      .map((n) => rec(n))
      .filter((n): n is Record<string, unknown> => n !== null)
      .map((n) => {
        const name = str(n.name) || seatName(supervisors, num(n.seat) ?? 0);
        const lbl = str(n.label) || verdictLabel(str(n.verdict));
        const rsn = str(n.reason);
        return rsn ? `${name}：${lbl}。${rsn}` : `${name}：${lbl}`;
      });
    const failed = arr(directionRaw.failed)
      .map((f) => rec(f))
      .filter((f): f is Record<string, unknown> => f !== null)
      .map((f) => {
        const name = str(f.name) || seatName(supervisors, num(f.seat) ?? 0);
        const rsn = str(f.reason) || errorReasonText(str(f.code));
        return `${name}：${rsn}`;
      });
    const partialNote = str(directionRaw.partial_note) || null;
    const dirDiffers = bool(directionRaw.differs, false);
    const reviewRef = rec(directionRaw.review);
    const reviewRoundId = num(reviewRef?.round_id);
    const reviewStatus = str(reviewRef?.status);
    let differsText: string | null = null;
    let differsRoundId: number | null = null;
    if (dirDiffers) {
      if (!reviewRef || reviewStatus === "running" || reviewRoundId === null) {
        differsText = "两家看法不同，正在请它们细看";
      } else {
        differsText = "两家看法不同";
        differsRoundId = reviewRoundId;
      }
    }
    const concerns = arr(directionRaw.concerns)
      .map((c) => rec(c))
      .filter((c): c is Record<string, unknown> => c !== null && str(c.text).length > 0)
      .map((c) => {
        const name = str(c.name) || seatName(supervisors, num(c.seat) ?? 0);
        return `${name}：${str(c.text)}`;
      });
    const blocking = arr<string>(directionRaw.blocking).filter((s) => typeof s === "string" && s.length > 0);
    const missing = arr<string>(directionRaw.missing).filter((s) => typeof s === "string" && s.length > 0);

    direction = {
      skeleton: false,
      emptyText: null,
      stale: bool(directionRaw.stale, false),
      notes,
      failed,
      partialNote,
      differsText,
      differsRoundId,
      concerns,
      blocking,
      missing,
    };
  }

  // Advice (7.8).
  const adviceRaw = rec(snapshot.advice);
  const adviceItems: AdviceItemVM[] = arr<AdviceItem>(adviceRaw?.items)
    .filter((item) => item && typeof item === "object" && typeof item.id === "number")
    .map((item, idx) => {
      const stale = bool(item.stale, false);
      const act = adviceActionState(str(item.state, "new"), stale, supportsDraft);
      return {
        id: item.id,
        number: idx + 1,
        text: str(item.text),
        doneWhen: str(item.done_when),
        basis: str(item.basis),
        source: str(item.source),
        ...act,
        stale,
        preview: str(item.preview),
      };
    });

  const reworkRaw = arr<ReworkItem>(adviceRaw?.rework).filter(
    (item) => item && typeof item === "object" && str(item.text).length > 0,
  );
  const reworkByGroup = new Map<string, ReworkItem[]>();
  for (const item of reworkRaw) {
    const rid = num(item.round_id);
    const key = rid !== null ? `round:${rid}` : `advice:${item.id}`;
    const list = reworkByGroup.get(key);
    if (list) list.push(item);
    else reworkByGroup.set(key, [item]);
  }
  const reworkGroups: ReworkGroupVM[] = [];
  for (const [key, list] of reworkByGroup) {
    const first = list[0];
    const stale = bool(first.stale, false);
    const act = adviceActionState(str(first.state, "new"), stale, supportsDraft);
    reworkGroups.push({
      key,
      roundId: num(first.round_id),
      firstAdviceId: first.id,
      texts: list.map((i) => str(i.text)),
      ...act,
      stale,
    });
  }

  const lastRelayRaw = rec(adviceRaw?.last_relay);
  const lastRelayRound = num(lastRelayRaw?.round_id);
  const lastRelay =
    lastRelayRaw && lastRelayRound !== null && str(lastRelayRaw.text)
      ? {
          roundId: lastRelayRound,
          text:
            num(lastRelayRaw.turn) !== null
              ? `第 ${num(lastRelayRaw.turn)} 轮 · ${str(lastRelayRaw.text)}`
              : str(lastRelayRaw.text),
        }
      : null;

  const hasAdviceContent = adviceItems.length > 0 || reworkGroups.length > 0;
  const advice: AdviceSectionVM = {
    skeleton: !hasAdviceContent && checkingFirstTurn,
    emptyText: hasAdviceContent
      ? null
      : notStarted
        ? "等你和 GPT 开始"
        : checkingFirstTurn
          ? null
          : directionRaw !== null
            ? "这一轮没有额外的建议，按 GPT 的计划继续就行。"
            : "还没有检查结果",
    items: adviceItems,
    reworkGroups,
    lastRelay,
  };

  // Plans (7.9).
  const plansRaw = rec(snapshot.plans);
  const planState = str(plansRaw?.state, "none");
  const planInProgress = planState === "planning" || planState === "comparing";
  const recLabel = supervisors.length === 1 ? `${supervisors[0].name} 的建议` : "综合建议";
  const planPoints: PlanPointVM[] = arr<PlanPoint>(plansRaw?.points)
    .filter((p) => p && typeof p === "object")
    .map((p) => ({
      question: str(p.question),
      gpt: str(p.gpt),
      pointIds: arr<string>(p.point_ids).filter((id) => typeof id === "string"),
      recommendationLabel: recLabel,
      recommendation: str(p.recommendation),
      reason: str(p.reason),
    }));

  const plans: PlansSectionVM = {
    title: planInProgress ? "方案对比 · 进行中" : "方案对比",
    state: planState,
    summary: str(plansRaw?.summary),
    proposalRound: num(plansRaw?.proposal_round),
    compareRound: num(plansRaw?.compare_round),
    points: planPoints,
    emptyText: planState === "none" ? "这条对话还没有需要对比的方案" : null,
    failedText: planState === "failed" ? `独立方案没有出成：${str(plansRaw?.summary)}` : null,
  };

  // Reviews (7.10).
  const reviewsRaw = rec(snapshot.reviews);
  const reviewItemsRaw = arr<RoundSummary>(reviewsRaw?.items).filter(
    (r) => r && typeof r === "object" && typeof r.id === "number",
  );
  const reviewCount = num(reviewsRaw?.count) ?? reviewItemsRaw.length;
  const hasRunningReview = reviewItemsRaw.some((r) => str(r.status) === "running");
  const reviewRows: ReviewRowVM[] = reviewItemsRaw.map((r) => formatReviewRow(r, nowMs, locale, timeZone));
  const reviews: ReviewsSectionVM = {
    title: `评审记录（${reviewCount}）${hasRunningReview ? " · 进行中" : ""}`,
    count: reviewCount,
    items: reviewRows,
    hasMore: reviewCount > reviewRows.length,
    emptyText: reviewRows.length === 0 ? "还没有评审记录" : null,
  };

  // Ask (7.12).
  const askRaw = rec(snapshot.ask);
  const askBusy = bool(askRaw?.busy, false);
  const askStatus = str(askRaw?.status);
  const askedRaw = rec(askRaw?.asked);
  const mergedRaw = rec(askedRaw?.merged);
  const answers = arr(askedRaw?.answers)
    .map((a) => rec(a))
    .filter((a): a is Record<string, unknown> => a !== null)
    .map((a) => {
      const seat = num(a.seat) ?? 0;
      const body = rec(a.answer);
      return {
        seat,
        name: seatName(supervisors, seat),
        answer: str(body?.answer),
        caveats: arr<string>(body?.caveats).filter((c) => typeof c === "string" && c.length > 0),
      };
    });
  const askFailed = arr(askedRaw?.failed)
    .map((f) => rec(f))
    .filter((f): f is Record<string, unknown> => f !== null)
    .map((f) => {
      const name = str(f.name) || seatName(supervisors, num(f.seat) ?? 0);
      const rsn = str(f.reason) || errorReasonText(str(f.code));
      return `${name}：${rsn}`;
    });

  const ask: AskSectionVM = {
    title: askBusy ? "问评审团 · 进行中" : "问评审团",
    busy: askBusy,
    status: askStatus,
    roundId: num(askRaw?.round_id),
    question: str(askRaw?.question),
    note: str(askRaw?.note) || null,
    placeholder: "想问什么？比如：这个方案最大的风险是什么",
    askedQuestion: askedRaw ? str(askedRaw.question) || str(askRaw?.question) : null,
    mergedAnswer: mergedRaw ? str(mergedRaw.answer) || null : null,
    mergedDifferences: mergedRaw
      ? arr<string>(mergedRaw.differences).filter((s) => typeof s === "string" && s.length > 0)
      : [],
    mergedCaveats: mergedRaw
      ? arr<string>(mergedRaw.caveats).filter((s) => typeof s === "string" && s.length > 0)
      : [],
    answers,
    collapseAnswers: mergedRaw !== null && answers.length > 1,
    failed: askFailed,
  };

  // Usage (7.13).
  const usageRaw = rec(snapshot.usage);
  const threadUsd = num(usageRaw?.thread_usd) ?? 0;
  const threadCap = num(usageRaw?.thread_cap_usd);
  const todayUsd = num(usageRaw?.today_usd) ?? 0;
  const dailyCap = num(usageRaw?.daily_cap_usd);
  const threadPart =
    threadCap !== null
      ? `本对话${formatUsd(threadUsd)} / ${formatCap(threadCap)}`
      : `本对话${formatUsd(threadUsd)}`;
  const todayPart =
    dailyCap !== null ? `今天${formatUsd(todayUsd)} / ${formatCap(dailyCap)}` : `今天${formatUsd(todayUsd)}`;
  const seatsLine = arr(usageRaw?.by_seat)
    .map((u) => rec(u))
    .filter((u): u is Record<string, unknown> => u !== null)
    .map((u) => {
      const name = str(u.name) || seatName(supervisors, num(u.seat) ?? 0);
      const tokens = formatTokens(num(u.tokens) ?? 0);
      const cost = formatUsd(num(u.cost_usd) ?? 0);
      return `${name} ${tokens}（${cost}）`;
    })
    .join(" · ");

  const usage: UsageSectionVM = {
    summaryLine: `${threadPart} · ${todayPart}`,
    seatsLine,
    footnote: "按各家公开价格估算，和实际账单会有出入。",
  };

  return {
    kind: "panel",
    supervisors,
    banners,
    top,
    pauseBar,
    decisions,
    goal,
    progress,
    activity,
    direction,
    advice,
    plans,
    reviews,
    ask,
    usage,
  };
}

export function formatReviewRow(
  r: RoundSummary,
  nowMs: number,
  locale?: string,
  timeZone?: string,
): ReviewRowVM {
  const status = str(r.status);
  const rawSummary = str(r.summary);
  let summaryText = rawSummary;
  if (status === "running") {
    summaryText = "进行中…";
  } else if (status === "failed") {
    summaryText = `没有完成：${rawSummary}`;
  }
  const createdMs = num(r.created_ms);
  return {
    id: r.id,
    kind: str(r.kind),
    timeText: createdMs !== null ? formatTime(createdMs, nowMs, locale, timeZone) : "",
    triggerLabel: str(r.trigger_label, "评审"),
    status,
    summaryText,
  };
}

// ---- Review Detail ViewModel (7.11) ---------------------------------------------------------

export interface ReviewGroupClaimVM {
  seatName: string;
  text: string;
  evidence: string;
  notFound: boolean;
}

export interface ReviewGroupVM {
  topic: string;
  relationLabel: string;
  claims: ReviewGroupClaimVM[];
  reason: string;
}

export interface UnadoptedClaimVM {
  seatName: string;
  text: string;
  reason: string;
}

export interface ReviewSeatOriginalVM {
  seat: number;
  name: string;
  summary: string;
  claims: Array<{ text: string; evidence: string }>;
  nextSteps: Array<{ text: string; doneWhen: string; basis: string }>;
  rework: string[];
  uncertain: string[];
}

export interface ProposalSeatVM {
  seat: number;
  name: string;
  approach: string;
  points: Array<{ question: string; choice: string; why: string; alternatives: string }>;
  steps: string[];
  risks: string[];
  acceptance: string[];
  questions: string[];
}

export interface CompareDetailPointVM {
  question: string;
  gpt: string;
  positions: Array<{ name: string; choice: string; why: string; alternatives: string }>;
  recommendationLabel: string;
  recommendation: string;
  reason: string;
}

export type ReviewDetailViewModel =
  | { kind: "running"; text: string }
  | { kind: "failed"; text: string; failedLines: string[]; callsSummary: string }
  | {
      kind: "review";
      roundId: number;
      partialNotice: string | null;
      sideBySide: boolean;
      sideBySideNotice: string | null;
      conclusionHeading: string;
      verdictText: string;
      conclusion: string;
      nextSteps: Array<{ text: string; doneWhen: string; basis: string }>;
      rework: string[];
      decisionQuestions: string[];
      groups: ReviewGroupVM[];
      unadopted: UnadoptedClaimVM[];
      uncertain: string[];
      originals: ReviewSeatOriginalVM[];
      callsSummary: string;
    }
  | {
      kind: "compare";
      summary: string;
      points: CompareDetailPointVM[];
      proposals: ProposalSeatVM[];
      callsSummary: string;
    }
  | {
      kind: "proposal";
      summary: string;
      proposals: ProposalSeatVM[];
      failedLines: string[];
      callsSummary: string;
    }
  | { kind: "relay"; summary: string; heading: string; text: string; callsSummary: string }
  | { kind: "gate"; summary: string; heading: string; text: string; callsSummary: string };

function formatCallsSummary(calls: unknown, supervisors: SupervisorRef[]): string {
  return arr(calls)
    .map((c) => rec(c))
    .filter((c): c is Record<string, unknown> => c !== null)
    .map((c) => {
      const name = str(c.name) || seatName(supervisors, num(c.seat) ?? 0);
      if (bool(c.ok, true)) {
        const tokens = formatTokens(num(c.tokens) ?? 0);
        const cost = formatUsd(num(c.cost_usd) ?? 0);
        return `${name} ${tokens}（${cost}）`;
      }
      const rsn = str(c.reason) || errorReasonText(str(c.error));
      return `${name}：${rsn}`;
    })
    .join(" · ");
}

function parseProposals(rawProposals: unknown, supervisors: SupervisorRef[]): ProposalSeatVM[] {
  return arr(rawProposals)
    .map((p) => rec(p))
    .filter((p): p is Record<string, unknown> => p !== null)
    .map((p) => {
      const seat = num(p.seat) ?? 0;
      const body = rec(p.proposal);
      const points = arr(body?.points)
        .map((pt) => rec(pt))
        .filter((pt): pt is Record<string, unknown> => pt !== null)
        .map((pt) => ({
          question: str(pt.question),
          choice: str(pt.choice),
          why: str(pt.why),
          alternatives: str(pt.alternatives),
        }));
      return {
        seat,
        name: seatName(supervisors, seat),
        approach: str(body?.approach),
        points,
        steps: arr<string>(body?.steps).filter((s) => typeof s === "string" && s.length > 0),
        risks: arr<string>(body?.risks).filter((s) => typeof s === "string" && s.length > 0),
        acceptance: arr<string>(body?.acceptance).filter((s) => typeof s === "string" && s.length > 0),
        questions: arr<string>(body?.questions).filter((s) => typeof s === "string" && s.length > 0),
      };
    });
}

function relationLabel(relation: string): string {
  switch (relation) {
    case "agree":
      return "两家一致";
    case "conflict":
      return "两家相反";
    default:
      return "只有一家提了";
  }
}

export function buildReviewDetailViewModel(data: ReviewDetailData | null | undefined): ReviewDetailViewModel {
  const root = rec(data);
  const round = rec(root?.round);
  const supervisors = arr<SupervisorRef>(root?.supervisors).filter(
    (s) => s && typeof s === "object" && typeof s.seat === "number",
  );
  const callsSummary = formatCallsSummary(root?.calls, supervisors);
  const status = str(round?.status);
  const kind = str(round?.kind, "review");
  const summary = str(round?.summary);
  const roundId = num(round?.id) ?? 0;
  const detail = rec(round?.detail);

  if (status === "running") {
    return { kind: "running", text: "进行中…" };
  }

  if (status === "failed") {
    const failedLines = arr(detail?.failed)
      .map((f) => rec(f))
      .filter((f): f is Record<string, unknown> => f !== null)
      .map((f) => {
        const name = str(f.name) || seatName(supervisors, num(f.seat) ?? 0);
        const rsn = str(f.reason) || errorReasonText(str(f.code));
        return `${name}：${rsn}`;
      });
    return { kind: "failed", text: `没有完成：${summary}`, failedLines, callsSummary };
  }

  if (kind === "relay") {
    return {
      kind: "relay",
      summary,
      heading: "附给 GPT 的原话",
      text: str(detail?.text),
      callsSummary,
    };
  }

  if (kind === "gate") {
    return {
      kind: "gate",
      summary,
      heading: "让 GPT 继续时说的话",
      text: str(detail?.text),
      callsSummary,
    };
  }

  if (kind === "proposal") {
    const failedLines = arr(detail?.failed)
      .map((f) => rec(f))
      .filter((f): f is Record<string, unknown> => f !== null)
      .map((f) => {
        const name = str(f.name) || seatName(supervisors, num(f.seat) ?? 0);
        const rsn = str(f.reason) || errorReasonText(str(f.code));
        return `${name}：${rsn}`;
      });
    return {
      kind: "proposal",
      summary,
      proposals: parseProposals(detail?.proposals, supervisors),
      failedLines,
      callsSummary,
    };
  }

  if (kind === "compare") {
    const compared = rec(detail?.compared);
    const entries = arr(compared?.entries)
      .map((e) => rec(e))
      .filter((e): e is Record<string, unknown> => e !== null);
    const entryMap = new Map<string, { seat: number; choice: string; why: string; alternatives: string }>();
    for (const entry of entries) {
      const id = str(entry.id);
      const seat = num(entry.seat) ?? 0;
      const pt = rec(entry.point);
      if (id) {
        entryMap.set(id, {
          seat,
          choice: str(pt?.choice),
          why: str(pt?.why),
          alternatives: str(pt?.alternatives),
        });
      }
    }
    const recLabel = supervisors.length === 1 ? `${supervisors[0].name} 的建议` : "综合建议";
    const points: CompareDetailPointVM[] = arr(compared?.points)
      .map((p) => rec(p))
      .filter((p): p is Record<string, unknown> => p !== null)
      .map((p) => {
        const ids = arr<string>(p.point_ids);
        const positions = ids
          .map((id) => entryMap.get(id))
          .filter((e): e is NonNullable<typeof e> => Boolean(e))
          .map((e) => ({
            name: seatName(supervisors, e.seat),
            choice: e.choice,
            why: e.why,
            alternatives: e.alternatives,
          }));
        return {
          question: str(p.question),
          gpt: str(p.gpt),
          positions,
          recommendationLabel: recLabel,
          recommendation: str(p.recommendation),
          reason: str(p.reason),
        };
      });

    return {
      kind: "compare",
      summary,
      points,
      proposals: parseProposals(detail?.proposals, supervisors),
      callsSummary,
    };
  }

  // Default: review (synthesized, partial, or side_by_side).
  const reviewObj = rec(detail?.review);
  const reviewStatus = str(reviewObj?.status);
  const sideBySide = reviewStatus === "side_by_side" || status === "synthesis_failed";
  const seatReviews = arr(reviewObj?.reviews)
    .map((r) => rec(r))
    .filter((r): r is Record<string, unknown> => r !== null);
  const failedList = arr(reviewObj?.failed)
    .map((f) => rec(f))
    .filter((f): f is Record<string, unknown> => f !== null);

  const answeredSeats = new Set<number>(seatReviews.map((r) => num(r.seat) ?? 0).filter((s) => s > 0));
  const missingSeatNums = new Set<number>();
  for (const f of failedList) {
    const s = num(f.seat);
    if (s !== null) missingSeatNums.add(s);
  }
  for (const sup of supervisors) {
    if (!answeredSeats.has(sup.seat)) {
      missingSeatNums.add(sup.seat);
    }
  }

  let partialNotice: string | null = null;
  if (answeredSeats.size > 0 && missingSeatNums.size > 0) {
    const answeredNames = [...answeredSeats].map((s) => seatName(supervisors, s)).join("、");
    const missingNames = [...missingSeatNums].map((s) => seatName(supervisors, s)).join("、");
    partialNotice = `本次仅有 ${answeredNames} 的意见，${missingNames} 未能回应。`;
  }

  const claimMap = new Map<string, { seat: number; text: string; evidence: string; notFound: boolean }>();
  for (const rawClaim of arr(reviewObj?.claims)) {
    const c = rec(rawClaim);
    if (!c) continue;
    const id = str(c.id);
    const body = rec(c.claim);
    if (id) {
      claimMap.set(id, {
        seat: num(c.seat) ?? 0,
        text: str(body?.text),
        evidence: str(body?.evidence),
        notFound: str(c.grounding) === "not_found",
      });
    }
  }

  const merged = rec(reviewObj?.merged);
  const groups: ReviewGroupVM[] = [];
  const unadopted: UnadoptedClaimVM[] = [];

  if (!sideBySide && merged) {
    for (const rawGroup of arr(merged.groups)) {
      const g = rec(rawGroup);
      if (!g) continue;
      const claimIds = arr<string>(g.claim_ids).filter((id) => typeof id === "string");
      const adoptedSet = new Set(arr<string>(g.adopted).filter((id) => typeof id === "string"));
      const reason = str(g.reason);
      const groupClaims: ReviewGroupClaimVM[] = [];
      for (const cid of claimIds) {
        const cl = claimMap.get(cid);
        if (!cl) continue;
        const name = seatName(supervisors, cl.seat);
        groupClaims.push({ seatName: name, text: cl.text, evidence: cl.evidence, notFound: cl.notFound });
        if (!adoptedSet.has(cid)) {
          unadopted.push({ seatName: name, text: cl.text, reason });
        }
      }
      groups.push({
        topic: str(g.topic),
        relationLabel: relationLabel(str(g.relation)),
        claims: groupClaims,
        reason,
      });
    }
  }

  const nextSteps =
    !sideBySide && merged
      ? arr(merged.next_steps)
          .map((ns) => rec(ns))
          .filter((ns): ns is Record<string, unknown> => ns !== null && str(ns.text).length > 0)
          .map((ns) => ({ text: str(ns.text), doneWhen: str(ns.done_when), basis: str(ns.basis) }))
      : [];

  const rework =
    !sideBySide && merged
      ? arr<string>(merged.rework).filter((s) => typeof s === "string" && s.length > 0)
      : [];

  const decisionQuestions =
    !sideBySide && merged
      ? arr(merged.decisions)
          .map((d) => rec(d))
          .filter((d): d is Record<string, unknown> => d !== null && str(d.question).length > 0)
          .map((d) => str(d.question))
      : [];

  const uncertain =
    !sideBySide && merged
      ? arr<string>(merged.uncertain).filter((s) => typeof s === "string" && s.length > 0)
      : [];

  const originals: ReviewSeatOriginalVM[] = seatReviews.map((sr) => {
    const seat = num(sr.seat) ?? 0;
    const body = rec(sr.review);
    return {
      seat,
      name: seatName(supervisors, seat),
      summary: str(body?.summary),
      claims: arr(body?.claims)
        .map((c) => rec(c))
        .filter((c): c is Record<string, unknown> => c !== null && str(c.text).length > 0)
        .map((c) => ({ text: str(c.text), evidence: str(c.evidence) })),
      nextSteps: arr(body?.next_steps)
        .map((ns) => rec(ns))
        .filter((ns): ns is Record<string, unknown> => ns !== null && str(ns.text).length > 0)
        .map((ns) => ({ text: str(ns.text), doneWhen: str(ns.done_when), basis: str(ns.basis) })),
      rework: arr<string>(body?.rework).filter((s) => typeof s === "string" && s.length > 0),
      uncertain: arr<string>(body?.uncertain).filter((s) => typeof s === "string" && s.length > 0),
    };
  });

  const onlyName = originals.length === 1 ? originals[0].name : null;
  const conclusionHeading = onlyName ? `评审结论 · 仅 ${onlyName} 参与` : "评审结论";

  return {
    kind: "review",
    roundId,
    partialNotice,
    sideBySide,
    sideBySideNotice: sideBySide ? "两家意见已收到，暂时无法生成综合结论。" : null,
    conclusionHeading,
    verdictText: merged?.verdict ? verdictLabel(str(merged.verdict)) : "",
    conclusion: merged ? str(merged.conclusion) : summary,
    nextSteps,
    rework,
    decisionQuestions,
    groups,
    unadopted,
    uncertain,
    originals,
    callsSummary,
  };
}
