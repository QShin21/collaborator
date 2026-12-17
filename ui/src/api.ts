import { BRIDGE_UNAVAILABLE_MESSAGE, type Bridge } from "./bridge";
import type {
  AskAcceptedData,
  ClearDataResult,
  ConveneData,
  DecideData,
  DeliverData,
  EditGoalData,
  HealthData,
  HomeOverviewData,
  ModelsData,
  OpenSettingsData,
  OpenThreadData,
  PauseData,
  ReviewDetailData,
  ReviewListData,
  SettingsPatch,
  SettingsReadData,
  SettingsUpdateData,
  SnapshotData,
  ToolResult,
} from "./types";

export const TOKEN_ERROR_CODES = new Set(["bad_token", "thread_mismatch", "no_thread"]);

export function isTokenError(code: string): boolean {
  return TOKEN_ERROR_CODES.has(code);
}

export function normalizeStructuredResult<T extends object>(raw: unknown): ToolResult<T> {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    return { ok: false, error: { code: "bad_result", message: BRIDGE_UNAVAILABLE_MESSAGE } };
  }
  const obj = raw as Record<string, unknown>;
  if (typeof obj.ok !== "boolean") {
    return { ok: false, error: { code: "bad_result", message: BRIDGE_UNAVAILABLE_MESSAGE } };
  }
  if (obj.ok === false) {
    const err = typeof obj.error === "object" && obj.error !== null ? (obj.error as Record<string, unknown>) : {};
    return {
      ok: false,
      error: {
        code: typeof err.code === "string" && err.code ? err.code : "unknown",
        message: typeof err.message === "string" && err.message ? err.message : BRIDGE_UNAVAILABLE_MESSAGE,
      },
    };
  }
  return obj as { ok: true } & T;
}

export class Api {
  constructor(readonly bridge: Bridge) {}

  openThread(): Promise<ToolResult<OpenThreadData>> {
    return this.bridge.callTool<OpenThreadData>("collaborator_thread", {});
  }

  snapshot(
    token: string,
    opts: { known_version?: number; wait_ms?: number } = {},
  ): Promise<ToolResult<SnapshotData>> {
    const args: Record<string, unknown> = { token };
    if (opts.known_version !== undefined) args.known_version = opts.known_version;
    if (opts.wait_ms !== undefined) args.wait_ms = opts.wait_ms;
    return this.bridge.callTool<SnapshotData>("snapshot", args);
  }

  reviewDetail(token: string, roundId: number): Promise<ToolResult<ReviewDetailData>> {
    return this.bridge.callTool<ReviewDetailData>("review_detail", { token, round_id: roundId });
  }

  reviewList(token: string, beforeId?: number): Promise<ToolResult<ReviewListData>> {
    const args: Record<string, unknown> = { token };
    if (beforeId !== undefined) args.before_id = beforeId;
    return this.bridge.callTool<ReviewListData>("review_detail", args);
  }

  decide(
    token: string,
    opts: { id: number; how: "preview" | "send" | "draft" | "record" | "self" | "reopen"; choice?: number },
  ): Promise<ToolResult<DecideData>> {
    const args: Record<string, unknown> = { token, id: opts.id, how: opts.how };
    if (opts.choice !== undefined) args.choice = opts.choice;
    return this.bridge.callTool<DecideData>("decide", args);
  }

  deliver(
    token: string,
    opts: { advice_id?: number; round_id?: number; how: "preview" | "send" | "draft" },
  ): Promise<ToolResult<DeliverData>> {
    const args: Record<string, unknown> = { token, how: opts.how };
    if (opts.advice_id !== undefined) args.advice_id = opts.advice_id;
    if (opts.round_id !== undefined) args.round_id = opts.round_id;
    return this.bridge.callTool<DeliverData>("deliver", args);
  }

  editGoal(
    token: string,
    opts: { goal: string; constraints: string[]; acceptance: string[] },
  ): Promise<ToolResult<EditGoalData>> {
    return this.bridge.callTool<EditGoalData>("edit_goal", {
      token,
      goal: opts.goal,
      constraints: opts.constraints,
      acceptance: opts.acceptance,
    });
  }

  ask(token: string, question: string): Promise<ToolResult<AskAcceptedData>> {
    return this.bridge.callTool<AskAcceptedData>("ask", { token, question });
  }

  convene(
    token: string,
    opts: { what?: "review" | "recheck" | "resynthesize"; focus?: string; round_id?: number } = {},
  ): Promise<ToolResult<ConveneData>> {
    const args: Record<string, unknown> = { token };
    if (opts.what !== undefined) args.what = opts.what;
    if (opts.focus !== undefined) args.focus = opts.focus;
    if (opts.round_id !== undefined) args.round_id = opts.round_id;
    return this.bridge.callTool<ConveneData>("convene", args);
  }

  pause(token: string, paused: boolean, backfill?: boolean): Promise<ToolResult<PauseData>> {
    const args: Record<string, unknown> = { token, paused };
    if (backfill !== undefined) args.backfill = backfill;
    return this.bridge.callTool<PauseData>("pause", args);
  }

  supervise(token: string): Promise<ToolResult<Record<string, unknown>>> {
    return this.bridge.callTool("supervise", { token });
  }

  clearData(scope: "thread" | "all", token?: string): Promise<ToolResult<ClearDataResult>> {
    const args: Record<string, unknown> = { scope };
    if (scope === "thread" && token) args.token = token;
    return this.bridge.callTool<ClearDataResult>("clear_data", args);
  }

  openHome(): Promise<ToolResult<HomeOverviewData>> {
    return this.bridge.callTool<HomeOverviewData>("collaborator_home", {});
  }

  home(): Promise<ToolResult<HomeOverviewData>> {
    return this.bridge.callTool<HomeOverviewData>("home", {});
  }

  settingsRead(): Promise<ToolResult<SettingsReadData>> {
    return this.bridge.callTool<SettingsReadData>("settings_read", {});
  }

  settingsUpdate(patch: SettingsPatch): Promise<ToolResult<SettingsUpdateData>> {
    return this.bridge.callTool<SettingsUpdateData>("settings_update", { patch });
  }

  models(seat: number): Promise<ToolResult<ModelsData>> {
    return this.bridge.callTool<ModelsData>("models", { seat });
  }

  openSettings(): Promise<ToolResult<OpenSettingsData>> {
    return this.bridge.callTool<OpenSettingsData>("open_settings", {});
  }

  health(opts: { deep?: boolean; hooks?: boolean; connections?: boolean } = {}): Promise<ToolResult<HealthData>> {
    const args: Record<string, unknown> = {};
    if (opts.deep !== undefined) args.deep = opts.deep;
    if (opts.hooks !== undefined) args.hooks = opts.hooks;
    if (opts.connections !== undefined) args.connections = opts.connections;
    return this.bridge.callTool<HealthData>("health", args);
  }
}

export type DeliverOutcome<T extends object> =
  | { ok: true; result: { ok: true } & T }
  | { ok: false; stage: "message"; message: string }
  | { ok: false; stage: "tool"; code: string; message: string };

/**
 * Enforces contract 4.5 ordering: send via ui/message first; only commit the state change
 * to Collaborator if the host accepted the message.
 */
export async function deliverWithMessage<T extends object>(
  bridge: Bridge,
  text: string,
  send: boolean,
  commit: () => Promise<ToolResult<T>>,
): Promise<DeliverOutcome<T>> {
  const sent = await bridge.sendMessage(text, send);
  if (!sent) {
    return { ok: false, stage: "message", message: "没能发出去，请重试。" };
  }
  const result = await commit();
  if (!result.ok) {
    return { ok: false, stage: "tool", code: result.error.code, message: result.error.message };
  }
  return { ok: true, result };
}
