import {
  errorReasonText,
  formatCap,
  formatElapsed,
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
import { NO_HOOKS, NO_HOOKS_HINT } from "../home/viewmodel";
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
  canRetryCheck?: boolean;
  canOpenDiagnostics?: boolean;
}

export interface BannerVM {
  code: string;
  text: string;
  actionLabel: string;
  overlayTarget: OverlayTarget;
}

/** One reviewer's place in a sentence: who, and which of the two marks stands for them. */
export interface SeatRef {
  seat: number;
  name: string;
}

export interface SeatNoteVM extends SeatRef {
  verdict: string | null;
  label: string;
  reason: string;
}

export interface SeatTextVM extends SeatRef {
  text: string;
}

/** One checked turn on the course at the top of the panel. A turn whose check failed has no verdict. */
export interface TrailPointVM {
  turn: number;
  verdict: string | null;
  label: string;
  reason: string;
  reviewed: boolean;
  current: boolean;
}

export interface TopVM {
  verdict: string | null;
  label: string;
  /** What the verdict rests on: which turn, and how closely it was looked at. */
  basis: string;
  reason: string;
  trail: TrailPointVM[];
  supervisors: SeatRef[];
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
  /** What was decided, then what became of it. */
  decidedText: string;
  outcomeText: string;
  followWarning: boolean;
  canSendRecorded: boolean;
  canReopenRecorded: boolean;
  roundId: number | null;
  viewOriginalsLabel: string;
  stale: boolean;
}

export interface DecisionsSectionVM {
  visible: boolean;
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
  /** Nothing is under way: the next move is the user's. */
  idle: boolean;
  /** The gate is at work: GPT's turn is being held, or was sent back. */
  gate: boolean;
  text: string;
  /** Set while the time spent is worth showing; the page keeps counting from it. */
  sinceMs: number | null;
  elapsedText: string;
  phases: string[];
  notStartedText: string | null;
}

export interface DirectionSectionVM {
  stale: boolean;
  notes: SeatNoteVM[];
  failed: SeatTextVM[];
  partialNote: string | null;
  differsText: string | null;
  differsRoundId: number | null;
  concerns: SeatTextVM[];
  blocking: string[];
  missing: string[];
}

export interface AdviceItemVM {
  id: number;
  text: string;
  doneWhen: string;
  basis: string;
  source: string;
  seats: SeatRef[];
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
  lastRelay: { roundId: number; turn: number | null; text: string } | null;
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
  busy: boolean;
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
  title: string;
  status: string;
  summaryText: string;
  superseded: boolean;
}

export interface ReviewsSectionVM {
  busy: boolean;
  count: number;
  emptyText: string | null;
}

export interface AskSectionVM {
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
  answers: Array<SeatRef & { answer: string; caveats: string[] }>;
  collapseAnswers: boolean;
  failed: SeatTextVM[];
}

export interface UsageMeterVM {
  label: string;
  spent: string;
  cap: string | null;
  /** How much of the cap is used, 0 to 1. Null when there is no cap. */
  used: number | null;
}

export interface UsageSectionVM {
  meters: UsageMeterVM[];
  seats: Array<SeatRef & { tokens: string; cost: string }>;
  footnote: string;
}

export type PanelViewModel =
  | { kind: "skeleton" }
  | {
      kind: "fullpage_message";
      title: string;
      /** Why it is so, where the title does not say it all. */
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
  const { phase, errorMessage, snapshot, hooksHealth, showRetryNotice, nowMs, supportsDraft } = input;

  if (phase === "fatal") {
    return {
      kind: "fullpage_message",
      title: "面板出了点问题",
      message: "",
      action: { label: "重新加载", type: "reload" },
    };
  }
  if (phase === "worker_unavailable") {
    return {
      kind: "fullpage_message",
      title: "后台进程没有运行",
      message: "现在不会检查任何对话，启动后会接着监督。",
      action: { label: "启动", type: "start_worker" },
    };
  }
  if (phase === "worker_start_failed") {
    return {
      kind: "fullpage_message",
      title: "后台进程没能启动",
      message: "现在不会检查任何对话。",
      action: { label: "打开诊断", type: "open_overlay", overlayTarget: "diagnostics" },
    };
  }
  if (phase === "version_mismatch") {
    return {
      kind: "fullpage_message",
      title: "后台和插件版本不一致",
      message: str(errorMessage),
      action: { label: "打开诊断", type: "open_overlay", overlayTarget: "diagnostics" },
    };
  }
  if (phase === "unidentified_thread") {
    return {
      kind: "fullpage_message",
      title: "认不出这是哪条对话",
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
    // The only reviewer there is may just wait for the user to agree to where it sends.
    const waiting = arr<BannerItem>(snapshot.banners).find((b) => b && b.code === "consent_needed" && str(b.text));
    if (waiting) {
      return {
        kind: "fullpage_message",
        title: "等你确认发送范围",
        message: str(waiting.text),
        action: { label: str(waiting.action_label, "去确认"), type: "open_overlay", overlayTarget: "setup" },
      };
    }
    return {
      kind: "fullpage_message",
      title: "还没有配置监督模型",
      message: "选一家或两家外部模型，让它们看着你和 GPT 的对话，方向偏了就告诉你。",
      action: { label: "去设置", type: "open_overlay", overlayTarget: "setup" },
    };
  }
  if (scope === "excluded") {
    return {
      kind: "fullpage_message",
      title: "这个项目不监督",
      message: scopeNote,
      action: { label: "去设置", type: "open_overlay", overlayTarget: "settings" },
    };
  }
  if (scope === "cloud" || scope === "sub_agent") {
    return { kind: "fullpage_message", title: "这条对话不监督", message: scopeNote };
  }
  if (scope === "unreadable") {
    return {
      kind: "fullpage_message",
      title: "读不到这条对话",
      message: scopeNote,
      action: { label: "打开诊断", type: "open_overlay", overlayTarget: "diagnostics" },
    };
  }
  if (scope === "undecided") {
    return {
      kind: "fullpage_message",
      title: "还没有监督这条对话",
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
  const reviewed = !notStarted && fromReview !== null;
  const reason = notStarted ? "" : str(topRaw?.reason);
  // A review can overrule the quick check of the same turn. What each reviewer said is then from before.
  const quickVerdicts = arr(directionRaw?.notes).map((n) => str(rec(n)?.verdict)).filter(Boolean);
  const notesTurn = num(directionRaw?.turn);
  const overruled =
    reviewed &&
    verdict !== null &&
    notesTurn === topTurn &&
    quickVerdicts.length > 0 &&
    !quickVerdicts.includes(verdict);

  const untrustedHooks =
    notStarted &&
    hooksHealth &&
    hooksHealth.ok === true &&
    typeof hooksHealth.trusted === "number" &&
    typeof hooksHealth.total === "number" &&
    (hooksHealth.trusted < hooksHealth.total || hooksHealth.total === 0)
      ? { trusted: hooksHealth.trusted, total: hooksHealth.total }
      : null;

  let statusText = notStarted ? (untrustedHooks ? "未收到对话内容" : "") : str(topStatusRaw?.text);
  let basis = "";
  if (verdict === null && statusCode === "idle" && banners.length === 0 && bool(rec(snapshot.activity)?.running, false)) {
    // The first thing a new conversation shows: say that this is a wait, not a fault.
    statusText = "GPT 做完这一轮后开始检查";
  }
  if (!notStarted && verdict !== null && topTurn !== null) {
    const sameTurn = statusCode === "checked" && statusTurn === topTurn && statusText !== "";
    basis = [
      // The status says the turn already when nothing has happened since.
      sameTurn ? statusText : `依据第 ${topTurn} 轮`,
      overruled ? "评审后改判" : reviewed ? "评审过" : "",
      differs && !reviewed ? "两家看法不同" : "",
    ]
      .filter(Boolean)
      .join("，");
    if (sameTurn) statusText = "";
  }

  const notices: PanelNoticeVM[] = [];
  if (untrustedHooks) {
    notices.push({
      kind: "hooks",
      canOpenDiagnostics: untrustedHooks.total === 0,
      text:
        untrustedHooks.total === 0
          ? `${NO_HOOKS}，所以收不到这条对话。${NO_HOOKS_HINT}`
          : `Collaborator 的钩子还没有全部信任（已信任 ${untrustedHooks.trusted}/${untrustedHooks.total}），所以收不到这条对话。在 ChatGPT 里点击输入框附近的“Review hooks”，或打开“设置 > Hooks”，逐个查看并信任，然后发一条新消息。`,
    });
  }
  const staleNote = str(topRaw?.stale_note);
  // The line under the verdict names both turns when it has both; then the note would only repeat it.
  if (staleNote && !(basis && statusText)) {
    notices.push({ kind: "stale_note", text: staleNote });
  }
  if (bool(topRaw?.stale, false)) {
    notices.push({ kind: "stale_goal", text: "这个判断基于之前的目标，新的检查结果出来后会更新。" });
  }
  const checkFailedRaw = rec(snapshot.check_failed);
  if (checkFailedRaw && str(checkFailedRaw.note)) {
    notices.push({
      kind: "check_failed",
      text: str(checkFailedRaw.note),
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
    basis,
    reason,
    trail: notStarted ? [] : buildTrail(snapshot.trail, topTurn),
    supervisors: supervisors.map((s) => ({ seat: s.seat, name: seatName(supervisors, s.seat) })),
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

    let decidedText = chosenLabel ? `已决定：${chosenLabel}` : "";
    let outcomeText = "";
    let followWarning = false;
    if (kind !== "goal_change") {
      if (status === "sent") {
        if (follow === "followed") {
          outcomeText = "GPT 已按这个决定做";
        } else if (follow === "not_followed") {
          outcomeText = "GPT 还没有按这个决定做";
          followWarning = true;
        } else {
          outcomeText = "已发给 GPT，等待落实";
        }
      } else if (status === "drafted") {
        outcomeText = "已加入草稿，等待发送";
      } else if (status === "recorded") {
        outcomeText = "已记录，尚未发给 GPT";
      } else if (status === "self") {
        decidedText = "你选择自己处理";
      }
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
      decidedText,
      outcomeText,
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
      idle: true,
      gate: false,
      text: "",
      sinceMs: null,
      elapsedText: "",
      phases: [],
      notStartedText: null,
    };
  } else if (checkingFirstTurn && !gateRaw && !running && phases.length === 0 && notStartedCount === 0) {
    activity = {
      skeleton: true,
      emptyText: null,
      idle: true,
      gate: false,
      text: "",
      sinceMs: null,
      elapsedText: "",
      phases: [],
      notStartedText: null,
    };
  } else {
    let idle = false;
    let text = "等你的下一条消息";
    let since: number | null = null;
    if (gateRaw && str(gateRaw.text)) {
      // Sent back once, GPT is still at it. The worker's words are for when it has stopped again.
      text = str(gateRaw.phase) === "blocked" && running ? "这一轮还没做完，已让 GPT 继续" : str(gateRaw.text);
      since = str(gateRaw.phase) === "waiting" ? num(gateRaw.since_ms) : null;
    } else if (running) {
      text = doing ? `GPT ${doing}` : "GPT 正在处理";
      since = sinceMs;
    } else {
      idle = true;
    }
    activity = {
      skeleton: false,
      emptyText: null,
      idle,
      gate: Boolean(gateRaw && str(gateRaw.text)),
      text,
      sinceMs: since,
      elapsedText: since === null ? "" : formatElapsed(nowMs - since),
      phases,
      notStartedText: notStartedCount > 0 ? `还没开始的 ${notStartedCount} 项` : null,
    };
  }

  // Direction (7.7).
  let direction: DirectionSectionVM;
  if (!directionRaw) {
    direction = {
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
      .map((n): SeatNoteVM => {
        const seatVerdict = str(n.verdict) || null;
        return {
          ...seatRef(n, supervisors),
          verdict: seatVerdict,
          label: str(n.label) || verdictLabel(seatVerdict),
          reason: str(n.reason),
        };
      });
    const failed = seatFailures(directionRaw.failed, supervisors);
    // On the economy setting one reviewer checks each turn; the other has not failed, it was not asked.
    const askedOne = supervisors.length > 1 && notes.length === 1 && failed.length === 0 && !reviewed;
    const dirDiffers = bool(directionRaw.differs, false);
    const reviewRef = rec(directionRaw.review);
    const reviewRoundId = num(reviewRef?.round_id);
    const reviewStatus = str(reviewRef?.status);
    const partialNote =
      str(directionRaw.partial_note) ||
      (reviewStatus === "synthesis_failed"
        ? "评审的意见都收到了，但没能合成一个结论。"
        : askedOne
          ? `这一轮只请了 ${notes[0].name} 检查。`
          : null);
    let differsText: string | null = null;
    let differsRoundId: number | null = null;
    if (overruled || reviewStatus === "synthesis_failed") {
      differsText = "评审前的快速判断";
      differsRoundId = reviewRoundId ?? fromReview;
    } else if (reviewed && notesTurn !== null && notesTurn !== topTurn) {
      // The verdict comes from a review of a turn that has no quick check of its own.
      differsText = `第 ${notesTurn} 轮检查时的判断`;
    } else if (dirDiffers && reviewStatus === "running") {
      differsText = "两家看法不同，正在请它们细看";
    } else if (dirDiffers && reviewRoundId !== null) {
      differsText = "两家看法不同";
      differsRoundId = reviewRoundId;
    }
    const concerns = arr(directionRaw.concerns)
      .map((c) => rec(c))
      .filter((c): c is Record<string, unknown> => c !== null && str(c.text).length > 0)
      .map((c): SeatTextVM => ({ ...seatRef(c, supervisors), text: str(c.text) }));
    const blocking = arr<string>(directionRaw.blocking).filter((s) => typeof s === "string" && s.length > 0);
    const missing = arr<string>(directionRaw.missing).filter((s) => typeof s === "string" && s.length > 0);

    direction = {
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
  // The verdict on a later turn already covers what GPT was told before it: that is no next step any more.
  const over = (item: AdviceItem | ReworkItem): boolean =>
    (item.state === "relayed" || item.state === "sent") && topTurn !== null && (num(item.turn) ?? topTurn) < topTurn;
  const adviceItems: AdviceItemVM[] = arr<AdviceItem>(adviceRaw?.items)
    .filter((item) => item && typeof item === "object" && typeof item.id === "number" && !over(item))
    .map((item) => {
      const stale = bool(item.stale, false);
      const act = adviceActionState(str(item.state, "new"), stale, supportsDraft);
      return {
        id: item.id,
        text: str(item.text),
        doneWhen: str(item.done_when),
        basis: str(item.basis),
        source: str(item.source),
        seats: arr<number>(item.seats)
          .filter((seat) => typeof seat === "number")
          .map((seat) => ({ seat, name: seatName(supervisors, seat) })),
        ...act,
        stale,
        preview: str(item.preview),
      };
    });

  const reworkRaw = arr<ReworkItem>(adviceRaw?.rework).filter(
    (item) => item && typeof item === "object" && str(item.text).length > 0 && !over(item),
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
          turn: num(lastRelayRaw.turn),
          text: str(lastRelayRaw.text),
        }
      : null;

  const hasAdviceContent = adviceItems.length > 0 || reworkGroups.length > 0;
  // With a newer turn on its way, "go on as planned" would speak of a turn nobody has looked at yet.
  const overtaken = topTurn !== null && statusTurn !== null && statusTurn > topTurn;
  // Nor may it stand next to anything that says otherwise.
  const reviewState = str(rec(directionRaw?.review)?.status);
  const goOn =
    verdict === "on_track" &&
    !bool(topRaw?.stale, false) &&
    pendingRaw.length === 0 &&
    reviewState !== "running" &&
    reviewState !== "synthesis_failed" &&
    direction.concerns.length === 0 &&
    direction.blocking.length === 0;
  const advice: AdviceSectionVM = {
    skeleton: !hasAdviceContent && checkingFirstTurn,
    emptyText: hasAdviceContent
      ? null
      : notStarted
        ? "等你和 GPT 开始"
        : checkingFirstTurn
          ? null
          : directionRaw === null
            ? // The verdict above already says that there is none.
              null
            : direction.blocking.length > 0
              ? // What keeps the turn from being done stands right above.
                null
              : overtaken
                ? `第 ${topTurn} 轮没有额外的建议。`
                : goOn
                  ? "这一轮没有额外的建议，按 GPT 的计划继续就行。"
                  : "这一轮没有额外的建议。",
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
    busy: planInProgress,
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
  const reviews: ReviewsSectionVM = {
    busy: hasRunningReview,
    count: reviewCount,
    emptyText: reviewItemsRaw.length === 0 ? "还没有评审记录。到了关键的一轮，会请强模型细看。" : null,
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
  const ask: AskSectionVM = {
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
    failed: seatFailures(askedRaw?.failed, supervisors),
  };

  // Usage (7.13).
  const usageRaw = rec(snapshot.usage);
  const usage: UsageSectionVM = {
    meters: [
      usageMeter("本对话", num(usageRaw?.thread_usd) ?? 0, num(usageRaw?.thread_cap_usd)),
      usageMeter("今天", num(usageRaw?.today_usd) ?? 0, num(usageRaw?.daily_cap_usd)),
    ],
    seats: arr(usageRaw?.by_seat)
      .map((u) => rec(u))
      .filter((u): u is Record<string, unknown> => u !== null)
      .map((u) => ({
        ...seatRef(u, supervisors),
        tokens: formatTokens(num(u.tokens) ?? 0),
        cost: formatUsd(num(u.cost_usd) ?? 0),
      })),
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

function seatRef(raw: Record<string, unknown>, supervisors: SupervisorRef[]): SeatRef {
  const seat = num(raw.seat) ?? 0;
  return { seat, name: str(raw.name) || seatName(supervisors, seat) };
}

/** The reviewers who did not answer, each with the few words that say why. */
function seatFailures(raw: unknown, supervisors: SupervisorRef[]): SeatTextVM[] {
  return arr(raw)
    .map((f) => rec(f))
    .filter((f): f is Record<string, unknown> => f !== null)
    .map((f) => ({ ...seatRef(f, supervisors), text: str(f.reason) || errorReasonText(str(f.code)) }));
}

function buildTrail(raw: unknown, currentTurn: number | null): TrailPointVM[] {
  const points: TrailPointVM[] = [];
  for (const entry of arr(raw)) {
    const p = rec(entry);
    const turn = num(p?.turn);
    if (!p || turn === null) continue;
    const verdict = str(p.verdict) || null;
    points.push({
      turn,
      verdict,
      label: verdict === null ? "检查失败" : verdictLabel(verdict),
      reason: str(p.reason),
      reviewed: bool(p.reviewed, false),
      current: turn === currentTurn,
    });
  }
  return points;
}

function usageMeter(label: string, spent: number, cap: number | null): UsageMeterVM {
  return {
    label,
    spent: formatUsd(spent),
    cap: cap === null ? null : formatCap(cap),
    used: cap === null ? null : cap > 0 ? Math.min(1, Math.max(0, spent / cap)) : 1,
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
  const turn = num(r.turn);
  const label = str(r.trigger_label, "评审");
  return {
    id: r.id,
    kind: str(r.kind),
    timeText: createdMs !== null ? formatTime(createdMs, nowMs, locale, timeZone) : "",
    title: turn ? `第 ${turn} 轮 ${label}` : label,
    status,
    summaryText,
    superseded: bool(r.superseded, false),
  };
}

// ---- Review Detail ViewModel (7.11) ---------------------------------------------------------

export interface ReviewGroupClaimVM extends SeatTextVM {
  evidence: string;
  notFound: boolean;
}

export interface ReviewGroupVM {
  topic: string;
  relation: "agree" | "conflict" | "single";
  relationLabel: string;
  claims: ReviewGroupClaimVM[];
  reason: string;
}

export interface UnadoptedClaimVM extends SeatTextVM {
  reason: string;
}

export interface ReviewSeatOriginalVM extends SeatRef {
  summary: string;
  claims: Array<{ text: string; evidence: string }>;
  nextSteps: Array<{ text: string; doneWhen: string; basis: string }>;
  rework: string[];
  uncertain: string[];
}

export interface ProposalSeatVM extends SeatRef {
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
  positions: Array<SeatRef & { choice: string; why: string; alternatives: string }>;
  recommendationLabel: string;
  recommendation: string;
  reason: string;
}

export type ReviewDetailViewModel =
  | { kind: "running"; text: string }
  | { kind: "failed"; text: string; failed: SeatTextVM[]; calls: SeatTextVM[] }
  | {
      kind: "review";
      roundId: number;
      partialNotice: string | null;
      sideBySide: boolean;
      sideBySideNotice: string | null;
      onlyName: string | null;
      verdict: string | null;
      verdictText: string;
      conclusion: string;
      nextSteps: Array<{ text: string; doneWhen: string; basis: string }>;
      rework: string[];
      decisionQuestions: string[];
      groups: ReviewGroupVM[];
      unadopted: UnadoptedClaimVM[];
      uncertain: string[];
      originals: ReviewSeatOriginalVM[];
      calls: SeatTextVM[];
    }
  | {
      kind: "compare";
      summary: string;
      points: CompareDetailPointVM[];
      proposals: ProposalSeatVM[];
      calls: SeatTextVM[];
    }
  | {
      kind: "proposal";
      summary: string;
      proposals: ProposalSeatVM[];
      failed: SeatTextVM[];
      calls: SeatTextVM[];
    }
  | { kind: "relay"; summary: string; heading: string; text: string; calls: SeatTextVM[] }
  | { kind: "gate"; summary: string; heading: string; text: string; calls: SeatTextVM[] };

const CALL_KINDS: Record<string, string> = {
  quick: "检查",
  review: "评审",
  synthesis: "综合",
  proposal: "出方案",
  compare: "对比",
  ask: "回答",
};

/** What each reviewer was asked for in this round and what it cost, one line per call. */
function callLines(calls: unknown, supervisors: SupervisorRef[]): SeatTextVM[] {
  return arr(calls)
    .map((c) => rec(c))
    .filter((c): c is Record<string, unknown> => c !== null)
    .map((c) => {
      const text = bool(c.ok, true)
        ? `${formatTokens(num(c.tokens) ?? 0)}（${formatUsd(num(c.cost_usd) ?? 0)}）`
        : str(c.reason) || errorReasonText(str(c.error));
      const who = seatRef(c, supervisors);
      const what = CALL_KINDS[str(c.kind)];
      return { ...who, name: what ? `${who.name} ${what}` : who.name, text };
    });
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

function relationOf(relation: string): "agree" | "conflict" | "single" {
  return relation === "agree" || relation === "conflict" ? relation : "single";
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
  const calls = callLines(root?.calls, supervisors);
  const status = str(round?.status);
  const kind = str(round?.kind, "review");
  const summary = str(round?.summary);
  const roundId = num(round?.id) ?? 0;
  const detail = rec(round?.detail);

  if (status === "running") {
    return { kind: "running", text: "进行中…" };
  }

  if (status === "failed") {
    return { kind: "failed", text: `没有完成：${summary}`, failed: seatFailures(detail?.failed, supervisors), calls };
  }

  if (kind === "relay") {
    return {
      kind: "relay",
      summary,
      heading: "附给 GPT 的原话",
      text: str(detail?.text),
      calls,
    };
  }

  if (kind === "gate") {
    return {
      kind: "gate",
      summary,
      heading: "让 GPT 继续时说的话",
      text: str(detail?.text),
      calls,
    };
  }

  if (kind === "proposal") {
    return {
      kind: "proposal",
      summary,
      proposals: parseProposals(detail?.proposals, supervisors),
      failed: seatFailures(detail?.failed, supervisors),
      calls,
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
            seat: e.seat,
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
      calls,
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
        const who = { seat: cl.seat, name: seatName(supervisors, cl.seat), text: cl.text };
        groupClaims.push({ ...who, evidence: cl.evidence, notFound: cl.notFound });
        if (!adoptedSet.has(cid)) {
          unadopted.push({ ...who, reason });
        }
      }
      groups.push({
        topic: str(g.topic),
        relation: relationOf(str(g.relation)),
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

  return {
    kind: "review",
    roundId,
    partialNotice,
    sideBySide,
    sideBySideNotice: sideBySide ? "还没有综合结论，下面是两家各自的原话。" : null,
    onlyName: originals.length === 1 ? originals[0].name : null,
    verdict: merged ? str(merged.verdict) || null : null,
    verdictText: merged?.verdict ? verdictLabel(str(merged.verdict)) : "",
    conclusion: merged ? str(merged.conclusion) : summary,
    nextSteps,
    rework,
    decisionQuestions,
    groups,
    unadopted,
    uncertain,
    originals,
    calls,
  };
}
