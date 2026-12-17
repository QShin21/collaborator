import { Api, deliverWithMessage, isTokenError, normalizeStructuredResult, type DeliverOutcome } from "../api";
import { systemClock, type Bridge, type ClockLike } from "../bridge";
import type { HooksHealth, OpenThreadData, PanelSnapshot, ToolResult } from "../types";

export const POLL_WAIT_MS = 10_000;
export const OPEN_FALLBACK_MS = 1500;
export const BACKOFF_DELAYS_MS = [1000, 2000, 5000, 10_000] as const;
export const HOOKS_RECHECK_MS = 30_000;
export const RETRY_NOTICE_THRESHOLD = 3;

export type PanelPhase =
  | "loading"
  | "ready"
  | "worker_unavailable"
  | "worker_start_failed"
  | "version_mismatch"
  | "unidentified_thread"
  | "fatal";

export interface VisibilitySource {
  readonly visibilityState: "visible" | "hidden" | string;
  addEventListener(type: "visibilitychange", listener: () => void): void;
  removeEventListener(type: "visibilitychange", listener: () => void): void;
}

export interface PanelControllerState {
  phase: PanelPhase;
  errorMessage: string;
  snapshot: PanelSnapshot | null;
  hooksHealth: HooksHealth | null;
  showRetryNotice: boolean;
  consecutiveFailures: number;
}

export interface PanelControllerOptions {
  bridge: Bridge;
  api?: Api;
  clock?: ClockLike;
  visibility?: VisibilitySource;
  onChange: (state: PanelControllerState) => void;
}

export function isNoContentSnapshot(snapshot: PanelSnapshot | null): boolean {
  if (!snapshot) return false;
  if (snapshot.scope === "unconfigured" || snapshot.setup_complete === false) return false;
  if (
    snapshot.scope === "excluded" ||
    snapshot.scope === "cloud" ||
    snapshot.scope === "sub_agent" ||
    snapshot.scope === "unreadable" ||
    snapshot.scope === "undecided"
  ) {
    return false;
  }
  return snapshot.known === false || snapshot.top?.status?.code === "no_content";
}

export class PanelController {
  readonly bridge: Bridge;
  readonly api: Api;
  private readonly clock: ClockLike;
  private readonly visibility: VisibilitySource | null;
  private readonly onChange: (state: PanelControllerState) => void;

  private phase: PanelPhase = "loading";
  private errorMessage = "";
  private token: string | null = null;
  private snapshot: PanelSnapshot | null = null;
  private clockOffset = 0;
  private consecutiveFailures = 0;
  private backoffIndex = 0;
  private hooksHealth: HooksHealth | null = null;
  private hooksCheckedForEmpty = false;
  private lastHooksCheckMs = 0;
  private hooksCheckInFlight = false;

  private generation = 0;
  private stopped = false;
  private started = false;
  private fallbackTimer: unknown = null;
  private pollTimer: unknown = null;
  private pollInFlight = false;
  private pausedForHidden = false;
  private pendingRefreshGen: number | null = null;
  private refreshWaiters: Array<() => void> = [];

  private unsubToolResult: (() => void) | null = null;
  private unsubToolCancelled: (() => void) | null = null;
  private unsubTeardown: (() => void) | null = null;
  private readonly boundVisibility: () => void;

  constructor(options: PanelControllerOptions) {
    this.bridge = options.bridge;
    this.api = options.api ?? new Api(options.bridge);
    this.clock = options.clock ?? systemClock;
    this.visibility =
      options.visibility ??
      (typeof document !== "undefined" ? (document as unknown as VisibilitySource) : null);
    this.onChange = options.onChange;
    this.boundVisibility = () => this.handleVisibilityChange();
  }

  getState(): PanelControllerState {
    return {
      phase: this.phase,
      errorMessage: this.errorMessage,
      snapshot: this.snapshot,
      hooksHealth: this.hooksHealth,
      showRetryNotice: this.consecutiveFailures >= RETRY_NOTICE_THRESHOLD,
      consecutiveFailures: this.consecutiveFailures,
    };
  }

  getNowMs(): number {
    return this.clock.now() - this.clockOffset;
  }

  async start(): Promise<void> {
    if (this.started) {
      this.resetForReload();
    }
    this.started = true;
    this.stopped = false;
    this.phase = "loading";
    this.errorMessage = "";
    this.emit();

    this.unsubToolResult = this.bridge.onToolResult((sc) => {
      void this.handleEntryResult(normalizeStructuredResult<OpenThreadData>(sc), "notification");
    });
    this.unsubToolCancelled = this.bridge.onToolCancelled(() => {
      if (this.phase === "loading" && !this.token) {
        this.clearFallbackTimer();
        void this.openViaTool();
      }
    });
    this.unsubTeardown = this.bridge.onTeardown(() => {
      this.stop();
    });
    if (this.visibility) {
      this.visibility.addEventListener("visibilitychange", this.boundVisibility);
    }

    await this.bridge.initialize();
    if (this.stopped || this.bridge.isTornDown) return;

    // Fallback if host does not push ui/notifications/tool-result within 1.5s (5.1).
    if (!this.token && this.phase === "loading") {
      this.clearFallbackTimer();
      this.fallbackTimer = this.clock.setTimeout(() => {
        this.fallbackTimer = null;
        if (!this.stopped && !this.token && this.phase === "loading") {
          void this.openViaTool();
        }
      }, OPEN_FALLBACK_MS);
    }
  }

  async reload(): Promise<void> {
    this.resetForReload();
    this.phase = "loading";
    this.errorMessage = "";
    this.emit();
    await this.openViaTool();
  }

  stop(): void {
    this.stopped = true;
    this.generation++;
    this.resolveRefreshWaiters();
    this.clearFallbackTimer();
    this.clearPollTimer();
    if (this.unsubToolResult) {
      this.unsubToolResult();
      this.unsubToolResult = null;
    }
    if (this.unsubToolCancelled) {
      this.unsubToolCancelled();
      this.unsubToolCancelled = null;
    }
    if (this.unsubTeardown) {
      this.unsubTeardown();
      this.unsubTeardown = null;
    }
    if (this.visibility) {
      this.visibility.removeEventListener("visibilitychange", this.boundVisibility);
    }
  }

  async retryStartWorker(): Promise<void> {
    if (this.stopped) return;
    const res = await this.api.openThread();
    if (this.stopped) return;
    if (res.ok && typeof res.token === "string" && res.snapshot) {
      this.adoptOpenData(res.token, res.snapshot);
      return;
    }
    if (!res.ok) {
      if (res.error.code === "worker_unavailable") {
        this.phase = "worker_start_failed";
        this.errorMessage = res.error.message;
        this.emit();
        return;
      }
      await this.handleEntryFailure(res.error.code, res.error.message, true);
    }
  }

  /**
   * Immediately fetches a fresh snapshot (wait_ms: 0, no known_version) and invalidates any
   * in-flight long-poll from an older generation (5.2).
   */
  refreshNow(): void {
    if (this.stopped || this.bridge.isTornDown || this.phase !== "ready" || !this.token) {
      this.resolveRefreshWaiters();
      return;
    }
    this.clearPollTimer();
    this.generation++;
    this.pausedForHidden = false;
    this.pendingRefreshGen = this.generation;
    void this.runPoll(this.generation, 0, false);
  }

  /**
   * Resolves once the currently pending refreshNow() snapshot fetch completes (Rework #2).
   */
  whenRefreshed(): Promise<void> {
    if (this.pendingRefreshGen === null) {
      return Promise.resolve();
    }
    return new Promise((resolve) => {
      this.refreshWaiters.push(resolve);
    });
  }

  private resolveRefreshWaiters(gen?: number): void {
    if (gen !== undefined && this.pendingRefreshGen !== null && gen < this.pendingRefreshGen) {
      return;
    }
    this.pendingRefreshGen = null;
    if (this.refreshWaiters.length === 0) return;
    const list = this.refreshWaiters;
    this.refreshWaiters = [];
    for (const resolve of list) resolve();
  }

  async withToken<T extends object>(
    fn: (token: string) => Promise<ToolResult<T>>,
    opts: { mutates?: boolean } = {},
  ): Promise<ToolResult<T>> {
    if (!this.token) {
      return { ok: false, error: { code: "no_thread", message: "没能确认这个面板对应哪条对话，所以不显示任何内容。" } };
    }
    let res = await fn(this.token);
    if (!res.ok && isTokenError(res.error.code)) {
      const reopened = await this.reopenForTokenRecovery();
      if (!reopened || !this.token) {
        return res;
      }
      res = await fn(this.token);
      if (!res.ok && isTokenError(res.error.code)) {
        this.enterUnidentifiedThread();
        return res;
      }
    }

    if (!res.ok) {
      if (res.error.code === "worker_unavailable") {
        this.enterTerminalPhase("worker_unavailable", res.error.message);
      } else if (res.error.code === "version_mismatch") {
        this.enterTerminalPhase("version_mismatch", res.error.message);
      } else if (res.error.code === "bad_params" || res.error.code === "not_found") {
        // Contract 4.6: refresh snapshot after bad_params or not_found.
        this.refreshNow();
      }
      return res;
    }

    if (opts.mutates) {
      this.refreshNow();
    }
    return res;
  }

  async sendAndCommit<T extends object>(
    text: string,
    send: boolean,
    commit: (token: string) => Promise<ToolResult<T>>,
  ): Promise<DeliverOutcome<T>> {
    return deliverWithMessage(this.bridge, text, send, () => this.withToken(commit, { mutates: true }));
  }

  private resetForReload(): void {
    this.generation++;
    this.resolveRefreshWaiters();
    this.clearFallbackTimer();
    this.clearPollTimer();
    this.token = null;
    this.snapshot = null;
    this.consecutiveFailures = 0;
    this.backoffIndex = 0;
    this.hooksHealth = null;
    this.hooksCheckedForEmpty = false;
    this.pollInFlight = false;
    this.pausedForHidden = false;
  }

  private clearFallbackTimer(): void {
    if (this.fallbackTimer !== null) {
      this.clock.clearTimeout(this.fallbackTimer);
      this.fallbackTimer = null;
    }
  }

  private clearPollTimer(): void {
    if (this.pollTimer !== null) {
      this.clock.clearTimeout(this.pollTimer);
      this.pollTimer = null;
    }
  }

  private isHidden(): boolean {
    return this.visibility !== null && this.visibility.visibilityState === "hidden";
  }

  private emit(): void {
    this.onChange(this.getState());
  }

  private async openViaTool(): Promise<void> {
    if (this.stopped || this.bridge.isTornDown) return;
    const res = await this.api.openThread();
    if (this.stopped || this.bridge.isTornDown) return;
    await this.handleEntryResult(res, "tool");
  }

  private async handleEntryResult(
    res: ToolResult<OpenThreadData>,
    source: "notification" | "tool",
  ): Promise<void> {
    if (this.stopped || this.bridge.isTornDown) return;
    if (res.ok && typeof res.token === "string" && res.token && res.snapshot) {
      this.clearFallbackTimer();
      // Latest tool-result with token wins (5.1).
      this.adoptOpenData(res.token, res.snapshot);
      return;
    }

    // Ignore malformed tool-result notifications if we already opened cleanly.
    if (source === "notification" && this.token) return;

    this.clearFallbackTimer();
    if (!res.ok) {
      await this.handleEntryFailure(res.error.code, res.error.message, source === "tool");
    }
  }

  private async handleEntryFailure(code: string, message: string, alreadyRetriedTool: boolean): Promise<void> {
    if (code === "worker_unavailable") {
      this.enterTerminalPhase("worker_unavailable", message);
      return;
    }
    if (code === "version_mismatch") {
      this.enterTerminalPhase("version_mismatch", message);
      return;
    }
    if (isTokenError(code)) {
      if (!alreadyRetriedTool) {
        const retry = await this.api.openThread();
        if (this.stopped || this.bridge.isTornDown) return;
        if (retry.ok && typeof retry.token === "string" && retry.snapshot) {
          this.adoptOpenData(retry.token, retry.snapshot);
          return;
        }
        if (!retry.ok) {
          if (retry.error.code === "worker_unavailable") {
            this.enterTerminalPhase("worker_unavailable", retry.error.message);
            return;
          }
          if (retry.error.code === "version_mismatch") {
            this.enterTerminalPhase("version_mismatch", retry.error.message);
            return;
          }
        }
      }
      this.enterUnidentifiedThread();
      return;
    }

    // Transient error during initial open: retry with backoff.
    this.consecutiveFailures++;
    this.emit();
    const delay = BACKOFF_DELAYS_MS[Math.min(this.backoffIndex, BACKOFF_DELAYS_MS.length - 1)];
    this.backoffIndex++;
    this.clearPollTimer();
    this.pollTimer = this.clock.setTimeout(() => {
      this.pollTimer = null;
      if (!this.stopped && !this.token) {
        void this.openViaTool();
      }
    }, delay);
  }

  private adoptOpenData(token: string, snapshot: PanelSnapshot): void {
    this.clearPollTimer();
    this.token = token;
    this.phase = "ready";
    this.errorMessage = "";
    this.consecutiveFailures = 0;
    this.backoffIndex = 0;
    this.generation++;
    this.updateSnapshot(snapshot);
    this.emit();
    this.resolveRefreshWaiters();
    this.maybeCheckHooks(false);
    this.scheduleNextPoll(this.generation, POLL_WAIT_MS, true);
  }

  private updateSnapshot(snapshot: PanelSnapshot): void {
    this.snapshot = snapshot;
    if (typeof snapshot.now_ms === "number" && Number.isFinite(snapshot.now_ms)) {
      this.clockOffset = this.clock.now() - snapshot.now_ms;
    }
    if (!isNoContentSnapshot(snapshot)) {
      this.hooksHealth = null;
      this.hooksCheckedForEmpty = false;
    }
  }

  private enterTerminalPhase(phase: PanelPhase, message: string): void {
    this.clearFallbackTimer();
    this.clearPollTimer();
    this.generation++;
    this.resolveRefreshWaiters();
    this.phase = phase;
    this.errorMessage = message;
    this.emit();
  }

  private enterUnidentifiedThread(): void {
    this.enterTerminalPhase("unidentified_thread", "没能确认这个面板对应哪条对话，所以不显示任何内容。");
  }

  private async reopenForTokenRecovery(): Promise<boolean> {
    const res = await this.api.openThread();
    if (this.stopped || this.bridge.isTornDown) return false;
    if (res.ok && typeof res.token === "string" && res.token && res.snapshot) {
      this.token = res.token;
      this.updateSnapshot(res.snapshot);
      this.consecutiveFailures = 0;
      this.backoffIndex = 0;
      this.emit();
      return true;
    }
    if (!res.ok) {
      if (res.error.code === "worker_unavailable") {
        this.enterTerminalPhase("worker_unavailable", res.error.message);
      } else if (res.error.code === "version_mismatch") {
        this.enterTerminalPhase("version_mismatch", res.error.message);
      } else if (isTokenError(res.error.code)) {
        this.enterUnidentifiedThread();
      }
    }
    return false;
  }

  private scheduleNextPoll(gen: number, waitMs: number, includeVersion: boolean): void {
    if (this.stopped || this.bridge.isTornDown || this.phase !== "ready" || !this.token) return;
    if (gen !== this.generation) return;
    if (this.isHidden()) {
      this.pausedForHidden = true;
      return;
    }
    this.pausedForHidden = false;
    void this.runPoll(gen, waitMs, includeVersion);
  }

  private async runPoll(gen: number, waitMs: number, includeVersion: boolean): Promise<void> {
    if (this.stopped || this.bridge.isTornDown || this.phase !== "ready" || !this.token) {
      this.resolveRefreshWaiters(gen);
      return;
    }
    if (gen !== this.generation) return;
    if (this.isHidden()) {
      this.pausedForHidden = true;
      this.resolveRefreshWaiters(gen);
      return;
    }

    this.pollInFlight = true;
    const knownVersion =
      includeVersion && typeof this.snapshot?.version === "number" ? this.snapshot.version : undefined;

    let res = await this.api.snapshot(this.token, {
      ...(knownVersion !== undefined ? { known_version: knownVersion } : {}),
      wait_ms: waitMs,
    });

    if (gen !== this.generation || this.stopped || this.bridge.isTornDown) return;

    // Auto-reopen once on token errors (5.3).
    if (!res.ok && isTokenError(res.error.code)) {
      const recovered = await this.reopenForTokenRecovery();
      if (gen !== this.generation || this.stopped || this.bridge.isTornDown) return;
      if (!recovered || !this.token) {
        this.pollInFlight = false;
        this.resolveRefreshWaiters(gen);
        return;
      }
      res = await this.api.snapshot(this.token, { wait_ms: 0 });
      if (gen !== this.generation || this.stopped || this.bridge.isTornDown) return;
      if (!res.ok && isTokenError(res.error.code)) {
        this.pollInFlight = false;
        this.enterUnidentifiedThread();
        return;
      }
    }

    this.pollInFlight = false;
    if (gen !== this.generation || this.stopped || this.bridge.isTornDown) return;

    if (res.ok) {
      const hadRetryNotice = this.consecutiveFailures >= RETRY_NOTICE_THRESHOLD;
      this.consecutiveFailures = 0;
      this.backoffIndex = 0;
      if (res.unchanged) {
        if (hadRetryNotice) {
          this.emit();
        }
      } else if (res.snapshot) {
        this.updateSnapshot(res.snapshot);
        this.emit();
        this.maybeCheckHooks(false);
      }
      this.resolveRefreshWaiters(gen);
      this.scheduleNextPoll(gen, POLL_WAIT_MS, true);
      return;
    }

    this.resolveRefreshWaiters(gen);

    if (res.error.code === "worker_unavailable") {
      this.enterTerminalPhase("worker_unavailable", res.error.message);
      return;
    }
    if (res.error.code === "version_mismatch") {
      this.enterTerminalPhase("version_mismatch", res.error.message);
      return;
    }

    // Transient error: keep previous snapshot and back off 1s -> 2s -> 5s -> 10s (5.2).
    this.consecutiveFailures++;
    if (this.consecutiveFailures >= RETRY_NOTICE_THRESHOLD) {
      this.emit();
    }
    const delay = BACKOFF_DELAYS_MS[Math.min(this.backoffIndex, BACKOFF_DELAYS_MS.length - 1)];
    this.backoffIndex++;
    this.clearPollTimer();
    this.pollTimer = this.clock.setTimeout(() => {
      this.pollTimer = null;
      if (gen === this.generation && !this.stopped && !this.bridge.isTornDown) {
        this.scheduleNextPoll(gen, POLL_WAIT_MS, true);
      }
    }, delay);
  }

  private handleVisibilityChange(): void {
    if (this.stopped || this.bridge.isTornDown || this.phase !== "ready" || !this.token) return;
    if (this.isHidden()) {
      this.clearPollTimer();
      this.pausedForHidden = true;
      return;
    }
    // Became visible again: immediately poll with wait_ms: 0, then resume long polling (5.2).
    if (this.pausedForHidden || (!this.pollInFlight && this.pollTimer === null)) {
      this.pausedForHidden = false;
      this.clearPollTimer();
      this.generation++;
      if (this.pendingRefreshGen !== null) {
        this.pendingRefreshGen = this.generation;
      }
      void this.runPoll(this.generation, 0, true);
    }
    this.maybeCheckHooks(true);
  }

  private maybeCheckHooks(fromVisibility: boolean): void {
    if (!isNoContentSnapshot(this.snapshot) || this.hooksCheckInFlight) return;
    const now = this.clock.now();
    if (!fromVisibility) {
      if (this.hooksCheckedForEmpty) return;
    } else if (this.hooksCheckedForEmpty && now - this.lastHooksCheckMs < HOOKS_RECHECK_MS) {
      return;
    }
    this.hooksCheckedForEmpty = true;
    this.lastHooksCheckMs = now;
    this.hooksCheckInFlight = true;
    void this.api.health({ hooks: true }).then((res) => {
      this.hooksCheckInFlight = false;
      if (this.stopped || !isNoContentSnapshot(this.snapshot)) return;
      if (res.ok && res.hooks) {
        this.hooksHealth = res.hooks;
        this.emit();
      }
    });
  }
}
