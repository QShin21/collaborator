import { formatCap, formatTime, formatUptime, formatUsd } from "../format";
import type {
  HealthData,
  ModelItem,
  PriceOverride,
  RecentThread,
  SettingsView,
  SupervisorSettings,
  ToolResult,
} from "../types";

export type HomeTab = "setup" | "settings" | "threads" | "diagnostics";

export const TAB_LABELS: Record<HomeTab, string> = {
  setup: "开始",
  settings: "设置",
  threads: "最近的对话",
  diagnostics: "诊断",
};

export const WILL_SEND_ITEMS = [
  "你发给 GPT 的文字，包括粘贴的代码和文件片段。",
  "GPT 的可见回复和公开计划，包括其中引用的文件片段。",
  "命令执行结果的摘要，可能包含部分输出内容。发送前会尝试隐藏疑似密钥。",
] as const;

export const WILL_NOT_READ_ITEMS = ["本机文件的完整内容。", "图片和附件的原始内容。"] as const;

export const WILL_NOT_SEND_ITEMS = [
  "GPT 的内部推理、系统指令和开发者指令。",
  "环境变量和未经筛选的工具参数。",
] as const;

export const INTENSITY_OPTIONS = [
  {
    value: "economy",
    label: "省钱",
    description: "每轮由一个快速模型检查；到了关键节点再请强模型细看。",
  },
  {
    value: "standard",
    label: "标准",
    description: "每轮每个监督方各用快速模型检查一次；到了关键节点或意见不同时，请强模型细看。",
  },
  {
    value: "deep",
    label: "深度",
    description: "每轮每个监督方都用强模型，并做一次综合。最细，也最贵。",
  },
] as const;

export interface SeatModelsState {
  connectionKey: string;
  phase: "idle" | "testing" | "loaded" | "error";
  statusText: string;
  models: ModelItem[];
  recommended: { fast?: string | null; strong?: string | null } | null;
  errorText: string | null;
  autoRecommendAttempted: boolean;
}

export interface ModelOptionVM {
  id: string;
  label: string;
  deprecated: boolean;
}

export interface SupervisorCardVM {
  seat: number;
  /** What the user calls this reviewer; its seat when it has no name yet. */
  name: string;
  /** The seat, when the name does not already say it. */
  seatLabel: string | null;
  kindLabel: string;
  hostLine: string;
  state: string;
  statusText: string;
  statusIsError: boolean;
  showOpenKeyButton: boolean;
  showRetryButtons: boolean;
  showModelSelects: boolean;
  fastModel: string;
  strongModel: string;
  modelOptions: ModelOptionVM[];
  modelsLoading: boolean;
  modelsError: string | null;
  needsConsent: boolean;
  oldHostText: string;
  newHostText: string;
  cardError: string | null;
}

export interface WizardDraftValues {
  includeExisting: boolean;
  excludedDirs: string[];
  intensity: string;
  dailyBudget: string;
  autoRelay: boolean;
  autoGate: boolean;
}

export function seedWizardDraftsFromSettings(settings: SettingsView | null | undefined): WizardDraftValues {
  return {
    includeExisting: Boolean(settings?.consent?.include_existing_threads),
    excludedDirs: Array.isArray(settings?.excluded_dirs) ? [...settings.excluded_dirs] : [],
    intensity: settings?.intensity || "standard",
    dailyBudget: typeof settings?.daily_budget_usd === "number" ? String(settings.daily_budget_usd) : "",
    autoRelay: settings?.auto_relay ?? true,
    autoGate: settings?.auto_gate ?? false,
  };
}

export const INVALID_PRICE_ERROR = "没保存上：价格要填大于或等于 0 的数字";

export function validatePricePair(
  inputStr: string,
  outputStr: string,
): { ok: true; input: number; output: number } | { ok: false; error: string } {
  const inTrim = inputStr.trim();
  const outTrim = outputStr.trim();
  if (inTrim === "" || outTrim === "") {
    return { ok: false, error: INVALID_PRICE_ERROR };
  }
  const input = Number(inTrim);
  const output = Number(outTrim);
  if (!Number.isFinite(input) || input < 0 || !Number.isFinite(output) || output < 0) {
    return { ok: false, error: INVALID_PRICE_ERROR };
  }
  return { ok: true, input, output };
}

export function visibleTabs(setupComplete: boolean, allowDiagnosticsBeforeSetup = false): HomeTab[] {
  if (!setupComplete) {
    return allowDiagnosticsBeforeSetup ? ["setup", "diagnostics"] : ["setup"];
  }
  return ["setup", "settings", "threads", "diagnostics"];
}

export function defaultTab(setupComplete: boolean): HomeTab {
  return setupComplete ? "settings" : "setup";
}

export function canAdvanceSetupStep1(settings: SettingsView | null | undefined): boolean {
  const sups = Array.isArray(settings?.supervisors) ? settings.supervisors : [];
  return sups.some((s) => s && (s.state === "models_chosen" || s.state === "ready"));
}

export function chosenSupervisorsForStep2(settings: SettingsView | null | undefined): Array<{ name: string; host: string }> {
  const sups = Array.isArray(settings?.supervisors) ? settings.supervisors : [];
  return sups
    .filter((s) => s && (s.state === "models_chosen" || s.state === "ready" || s.state === "needs_consent"))
    .map((s) => ({
      name: s.name && s.name.trim() ? s.name : `监督方 ${s.seat}`,
      host: s.host ?? "",
    }));
}

export function sortModelsForSelect(models: ModelItem[] | null | undefined): ModelOptionVM[] {
  const list = Array.isArray(models) ? models.filter((m) => m && typeof m.id === "string" && m.id.length > 0) : [];
  const active: ModelOptionVM[] = [];
  const deprecated: ModelOptionVM[] = [];
  for (const m of list) {
    const baseLabel = m.display_name && m.display_name.trim() ? m.display_name.trim() : m.id;
    if (m.deprecated) {
      deprecated.push({ id: m.id, label: `${baseLabel}（即将下线）`, deprecated: true });
    } else {
      active.push({ id: m.id, label: baseLabel, deprecated: false });
    }
  }
  return [...active, ...deprecated];
}

export function connectionKeyOf(s: SupervisorSettings): string {
  return `${s.seat}|${s.kind ?? ""}|${s.base_url ?? ""}|${Boolean(s.shares_seat1_connection)}|${Boolean(s.has_key)}`;
}

export function buildSupervisorCardVM(
  s: SupervisorSettings,
  runtime: SeatModelsState | undefined,
  cardError: string | null,
): SupervisorCardVM {
  const seatLabel = `监督方 ${s.seat}`;
  const kindLabel = s.kind_label ?? "";
  const name = s.name && s.name.trim() ? s.name.trim() : seatLabel;

  const hostLine = s.shares_seat1_connection
    ? "使用监督方 1 的连接配置"
    : `${s.host ?? ""}${s.official === false ? "（自定义地址）" : ""}`;

  const state = s.state ?? "no_key";
  const fastModel = s.fast_model ?? "";
  const strongModel = s.strong_model ?? "";

  let statusText = "";
  let statusIsError = false;
  let showOpenKeyButton = false;
  let showRetryButtons = false;
  let showModelSelects = false;
  const needsConsent = state === "needs_consent";

  if (state === "no_key") {
    statusText = "还没有保存密钥";
    showOpenKeyButton = true;
  } else if (state === "needs_models") {
    if (!runtime || runtime.phase === "idle") {
      statusText = "已保存，尚未测试";
    } else if (runtime.phase === "testing") {
      statusText = "正在测试…";
    } else if (runtime.phase === "error") {
      statusText = runtime.errorText || "连接失败";
      statusIsError = true;
      showRetryButtons = true;
    } else {
      statusText = runtime.statusText || "已连接";
      showModelSelects = true;
    }
  } else if (state === "models_chosen" || state === "ready") {
    statusText = "监督模型已选定";
    showModelSelects = true;
  } else if (state === "needs_consent") {
    statusText = "等待确认发送范围";
  }

  let modelOptions = sortModelsForSelect(runtime?.models);
  // Before fetching the full model list on ready/models_chosen cards, keep current choices selectable.
  const ensurePresent = (id: string): void => {
    if (id && !modelOptions.some((o) => o.id === id)) {
      modelOptions = [{ id, label: id, deprecated: false }, ...modelOptions];
    }
  };
  ensurePresent(fastModel);
  ensurePresent(strongModel);

  return {
    seat: s.seat,
    name,
    seatLabel: name === seatLabel ? null : seatLabel,
    kindLabel,
    hostLine,
    state,
    statusText,
    statusIsError,
    showOpenKeyButton,
    showRetryButtons,
    showModelSelects,
    fastModel,
    strongModel,
    modelOptions,
    modelsLoading: runtime?.phase === "testing",
    modelsError: showModelSelects && runtime?.phase === "error" ? runtime.errorText || "连接失败" : null,
    needsConsent,
    oldHostText: s.consented_host && s.consented_host.trim() ? s.consented_host : "（新增的监督方）",
    newHostText: s.host ?? "",
    cardError,
  };
}

export function formatSaveError(message: string): string {
  const trimmed = message.trim();
  if (!trimmed) return "没保存上，请稍后再试。";
  return trimmed.startsWith("没保存上：") ? trimmed : `没保存上：${trimmed}`;
}

export function buildPriceOverrides(
  existing: PriceOverride[] | null | undefined,
  model: string,
  inputPerMtok: number,
  outputPerMtok: number,
): PriceOverride[] {
  const list = Array.isArray(existing) ? existing.map((p) => ({ ...p })) : [];
  const idx = list.findIndex((p) => p.model === model);
  const next: PriceOverride = { model, input_per_mtok: inputPerMtok, output_per_mtok: outputPerMtok };
  if (idx >= 0) {
    list[idx] = next;
  } else {
    list.push(next);
  }
  return list;
}

export interface RecentThreadVM {
  title: string;
  verdict: string | null;
  verdictLabel: string;
  paused: boolean;
  timeText: string;
  costText: string;
}

export function buildRecentThreadsVM(
  threads: RecentThread[] | null | undefined,
  nowMs: number,
  locale?: string,
  timeZone?: string,
): { emptyText: string | null; items: RecentThreadVM[] } {
  const list = Array.isArray(threads) ? threads.filter((t) => t && typeof t === "object") : [];
  if (list.length === 0) {
    return { emptyText: "还没有监督过任何对话。", items: [] };
  }
  return {
    emptyText: null,
    items: list.map((t) => ({
      title: t.title && t.title.trim() ? t.title : "（没有标题）",
      verdict: t.verdict || null,
      verdictLabel: t.verdict_label && t.verdict_label.trim() ? t.verdict_label : "还没有判断",
      paused: Boolean(t.paused),
      timeText:
        typeof t.last_event_ms === "number" && Number.isFinite(t.last_event_ms)
          ? formatTime(t.last_event_ms, nowMs, locale, timeZone)
          : "",
      costText: formatUsd(typeof t.cost_usd === "number" ? t.cost_usd : 0),
    })),
  };
}

/** Where the user reviews the hooks; only they can do it, and only in ChatGPT itself. */
export const NO_HOOKS = "没有找到 Collaborator 的钩子";
export const NO_HOOKS_HINT = "完全退出并重新打开 ChatGPT 桌面应用；如果还是没有，重新运行安装。";
export const HOOKS_HINT =
  "不信任它们，Collaborator 收不到对话。在 ChatGPT 里点击输入框附近的“Review hooks”，或打开“设置 > Hooks”，逐个查看并信任。";

export interface DiagnosticRowVM {
  label: string;
  /** `todo`: nothing is broken, but it waits for the user. */
  level: "ok" | "todo" | "error" | "unknown";
  text: string;
  /** What to do about it, where the text does not say so. */
  hint?: string;
  /** It is put right on the settings tab. */
  inSettings?: boolean;
}

export interface DiagnosticsVM {
  loading: boolean;
  rows: DiagnosticRowVM[];
  lastEventLine: string;
  copyText: string;
}

export function buildDiagnosticsVM(
  result: ToolResult<HealthData> | null,
  loading: boolean,
  locale?: string,
  timeZone?: string,
): DiagnosticsVM {
  const labels = ["插件", "钩子", "后台进程", "读取对话历史", "模型连接", "预算"] as const;

  if (loading || !result) {
    return {
      loading: true,
      rows: labels.map((label) => ({ label, level: "unknown", text: "正在检查…" })),
      lastEventLine: "最近一次收到对话事件：正在检查…",
      copyText: "",
    };
  }

  if (!result.ok) {
    const isUnavailable = result.error.code === "worker_unavailable";
    const isMismatch = result.error.code === "version_mismatch";
    const workerText = isUnavailable ? "没有运行" : isMismatch ? result.error.message : result.error.message;
    const rows: DiagnosticRowVM[] = [
      { label: "插件", level: "unknown", text: "—" },
      { label: "钩子", level: "unknown", text: "—" },
      { label: "后台进程", level: "error", text: workerText },
      { label: "读取对话历史", level: "unknown", text: "—" },
      { label: "模型连接", level: "unknown", text: "—" },
      { label: "预算", level: "unknown", text: "—" },
    ];
    const lastEventLine = "最近一次收到对话事件：未知";
    const copyText = [
      ...rows.map((r) => `${r.label}：${r.text}`),
      lastEventLine,
      "数据目录：未知",
      "等待处理的事件：未知",
      "宿主版本：未知",
    ].join("\n");
    return { loading: false, rows, lastEventLine, copyText };
  }

  const h = result;
  const nowMs = typeof h.now_ms === "number" ? h.now_ms : Date.now();

  // 1. 插件
  const pluginRow: DiagnosticRowVM = {
    label: "插件",
    level: "ok",
    text: `已安装，版本 ${h.app_version ?? "未知"}`,
  };

  // 2. 钩子
  let hooksRow: DiagnosticRowVM;
  if (h.hooks && h.hooks.ok === true) {
    const total = typeof h.hooks.total === "number" ? h.hooks.total : 0;
    const trusted = typeof h.hooks.trusted === "number" ? h.hooks.trusted : 0;
    if (total === 0) {
      hooksRow = { label: "钩子", level: "error", text: NO_HOOKS, hint: NO_HOOKS_HINT };
    } else if (trusted >= total) {
      hooksRow = { label: "钩子", level: "ok", text: `钩子已信任 ${trusted}/${total}` };
    } else {
      hooksRow = { label: "钩子", level: "todo", text: `还有 ${total - trusted} 个钩子等待审阅`, hint: HOOKS_HINT };
    }
  } else if (h.hooks && h.hooks.reason) {
    hooksRow = { label: "钩子", level: "unknown", text: h.hooks.reason };
  } else {
    hooksRow = { label: "钩子", level: "unknown", text: "—" };
  }

  // 3. 后台进程
  const uptimeMs =
    typeof h.started_ms === "number" && Number.isFinite(h.started_ms) ? Math.max(0, nowMs - h.started_ms) : 0;
  const workerRow: DiagnosticRowVM = {
    label: "后台进程",
    level: "ok",
    text: `运行中，${formatUptime(uptimeMs)}`,
  };

  // 4. 读取对话历史
  const historyRow: DiagnosticRowVM = h.history?.ok
    ? { label: "读取对话历史", level: "ok", text: "正常" }
    : { label: "读取对话历史", level: "error", text: h.history?.reason || "无法读取对话历史" };

  // 5. 模型连接
  let connRow: DiagnosticRowVM;
  const conns = Array.isArray(h.connections) ? h.connections : null;
  if (!conns) {
    connRow = { label: "模型连接", level: "unknown", text: "—" };
  } else if (conns.length === 0) {
    connRow = { label: "模型连接", level: "unknown", text: "还没有配置监督方" };
  } else {
    const hasErr = conns.some((c) => !c.ok);
    const text = conns.map((c) => `${c.name || `监督方 ${c.seat}`}：${c.status || ""}`).join("；");
    connRow = { label: "模型连接", level: hasErr ? "error" : "ok", text, inSettings: hasErr };
  }

  // 6. 预算
  const todayUsd = typeof h.budget?.today_usd === "number" ? h.budget.today_usd : 0;
  const dailyCap = typeof h.budget?.daily_cap_usd === "number" ? h.budget.daily_cap_usd : null;
  const usedUp = Boolean(h.budget?.used_up);
  let budgetText = `今天${formatUsd(todayUsd)}`;
  if (dailyCap !== null) {
    budgetText += ` / ${formatCap(dailyCap)}`;
  }
  if (usedUp) {
    budgetText += "，已用完";
  }
  const budgetRow: DiagnosticRowVM = {
    label: "预算",
    level: usedUp ? "error" : "ok",
    text: budgetText,
    inSettings: usedUp,
  };

  const rows = [pluginRow, hooksRow, workerRow, historyRow, connRow, budgetRow];
  const lastEventLine =
    typeof h.last_event_ms === "number" && Number.isFinite(h.last_event_ms)
      ? `最近一次收到对话事件：${formatTime(h.last_event_ms, nowMs, locale, timeZone)}`
      : "最近一次收到对话事件：还没有收到过";

  const copyText = [
    ...rows.map((r) => `${r.label}：${r.text}`),
    lastEventLine,
    `数据目录：${h.data_dir ?? "未知"}`,
    `等待处理的事件：${typeof h.pending_events === "number" ? h.pending_events : 0}`,
    `宿主版本：${h.host?.client_version || "未知"}`,
  ].join("\n");

  return { loading: false, rows, lastEventLine, copyText };
}
