import { Api, normalizeStructuredResult } from "../api";
import { systemClock, type Bridge, type ClockLike } from "../bridge";
import type { VisibilitySource } from "../panel/controller";
import type {
  HealthData,
  HomeOverviewData,
  HooksHealth,
  PriceOverride,
  RecentThread,
  SettingsPatch,
  SettingsView,
  SupervisorSettings,
  ToolResult,
} from "../types";
import {
  buildPriceOverrides,
  connectionKeyOf,
  defaultTab,
  formatSaveError,
  type HomeTab,
  type SeatModelsState,
} from "./viewmodel";

export const SETTINGS_POLL_MS = 2000;
export const HOME_OPEN_FALLBACK_MS = 1500;
export const SAVED_TOAST_MS = 1500;

export interface HomeControllerState {
  loading: boolean;
  loadError: string | null;
  setupComplete: boolean;
  settings: SettingsView | null;
  threads: RecentThread[];
  nowMs: number;
  activeTab: HomeTab;
  setupStep: 1 | 2 | 3 | 4;
  setupIncludeExisting: boolean;
  setupExcludedDirs: string[];
  setupConsentChecked: boolean;
  setupIntensity: string;
  setupDailyBudget: string;
  setupAutoRelay: boolean;
  setupAutoGate: boolean;
  setupStep3Error: string | null;
  setupHooksHealth: HooksHealth | null;
  setupHooksLoading: boolean;
  seatModels: Record<number, SeatModelsState>;
  seatCardErrors: Record<number, string>;
  collapsedConsentSeats: Record<number, boolean>;
  fieldErrors: Record<string, string>;
  savedToastVisible: boolean;
  openKeyError: string | null;
  diagnosticsLoading: boolean;
  diagnosticsResult: ToolResult<HealthData> | null;
  threadsLoading: boolean;
  scrollTarget: "budget" | "supervisors" | null;
  allowDiagnosticsBeforeSetup: boolean;
}

export interface HomeControllerOptions {
  bridge: Bridge;
  api?: Api;
  clock?: ClockLike;
  visibility?: VisibilitySource;
  standalone: boolean;
  initialTab?: HomeTab;
  initialScrollTarget?: "budget" | "supervisors" | null;
  onChange: (state: HomeControllerState) => void;
}

export class HomeController {
  readonly bridge: Bridge;
  readonly api: Api;
  private readonly clock: ClockLike;
  private readonly visibility: VisibilitySource | null;
  private readonly standalone: boolean;
  private readonly onChange: (state: HomeControllerState) => void;

  private state: HomeControllerState;
  private stopped = false;
  private fallbackTimer: unknown = null;
  private pollTimer: unknown = null;
  private toastTimer: unknown = null;
  private pollInFlight = false;
  private unsubToolResult: (() => void) | null = null;
  private unsubToolCancelled: (() => void) | null = null;
  private unsubTeardown: (() => void) | null = null;
  private readonly boundVisibility: () => void;

  constructor(options: HomeControllerOptions) {
    this.bridge = options.bridge;
    this.api = options.api ?? new Api(options.bridge);
    this.clock = options.clock ?? systemClock;
    this.visibility =
      options.visibility ??
      (typeof document !== "undefined" ? (document as unknown as VisibilitySource) : null);
    this.standalone = options.standalone;
    this.onChange = options.onChange;
    this.boundVisibility = () => this.syncSettingsPolling();

    this.state = {
      loading: true,
      loadError: null,
      setupComplete: false,
      settings: null,
      threads: [],
      nowMs: this.clock.now(),
      activeTab: options.initialTab ?? "setup",
      setupStep: 1,
      setupIncludeExisting: false,
      setupExcludedDirs: [],
      setupConsentChecked: false,
      setupIntensity: "standard",
      setupDailyBudget: "",
      setupAutoRelay: true,
      setupAutoGate: false,
      setupStep3Error: null,
      setupHooksHealth: null,
      setupHooksLoading: false,
      seatModels: {},
      seatCardErrors: {},
      collapsedConsentSeats: {},
      fieldErrors: {},
      savedToastVisible: false,
      openKeyError: null,
      diagnosticsLoading: false,
      diagnosticsResult: null,
      threadsLoading: false,
      scrollTarget: options.initialScrollTarget ?? null,
      allowDiagnosticsBeforeSetup: options.initialTab === "diagnostics",
    };
  }

  getState(): HomeControllerState {
    return this.state;
  }

  async start(opts?: { initialTab?: HomeTab; scrollTarget?: "budget" | "supervisors" | null }): Promise<void> {
    this.stopped = false;
    if (opts?.initialTab) {
      this.state.activeTab = opts.initialTab;
      if (opts.initialTab === "diagnostics") {
        this.state.allowDiagnosticsBeforeSetup = true;
      }
    }
    if (opts?.scrollTarget !== undefined) {
      this.state.scrollTarget = opts.scrollTarget;
    }
    this.emit();

    if (this.visibility) {
      this.visibility.addEventListener("visibilitychange", this.boundVisibility);
    }

    if (this.standalone) {
      let received = false;
      this.unsubToolResult = this.bridge.onToolResult((sc) => {
        received = true;
        this.clearFallbackTimer();
        this.applyOverviewResult(normalizeStructuredResult<HomeOverviewData>(sc), opts?.initialTab);
      });
      this.unsubToolCancelled = this.bridge.onToolCancelled(() => {
        if (!received) {
          this.clearFallbackTimer();
          void this.loadHomeOverview(opts?.initialTab);
        }
      });
      this.unsubTeardown = this.bridge.onTeardown(() => {
        this.stop();
      });

      await this.bridge.initialize();
      if (this.stopped || this.bridge.isTornDown) return;

      if (!received) {
        this.fallbackTimer = this.clock.setTimeout(() => {
          this.fallbackTimer = null;
          if (!this.stopped && !received) {
            void this.loadHomeOverview(opts?.initialTab);
          }
        }, HOME_OPEN_FALLBACK_MS);
      }
    } else {
      await this.loadHomeOverview(opts?.initialTab);
    }
  }

  stop(): void {
    this.stopped = true;
    this.clearFallbackTimer();
    this.clearPollTimer();
    this.clearToastTimer();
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

  consumeScrollTarget(): "budget" | "supervisors" | null {
    const t = this.state.scrollTarget;
    this.state.scrollTarget = null;
    return t;
  }

  setTab(tab: HomeTab, scrollTarget: "budget" | "supervisors" | null = null): void {
    this.state.activeTab = tab;
    this.state.scrollTarget = scrollTarget;
    if (tab === "setup" && this.state.setupComplete && this.state.setupStep !== 4) {
      // Setup tab shows completion page once setup_complete is true (9).
      this.state.setupStep = 4;
      void this.loadSetupHooks();
    }
    this.emit();
    this.syncSettingsPolling();
    if (tab === "threads") {
      void this.refreshThreads();
    } else if (tab === "diagnostics") {
      void this.loadDiagnostics();
    } else if (tab === "settings" || tab === "setup") {
      this.autoProbeNeedsModels();
    }
  }

  restartSetupWizard(): void {
    this.state.setupStep = 1;
    this.state.setupConsentChecked = false;
    this.state.setupStep3Error = null;
    this.emit();
    this.syncSettingsPolling();
    this.autoProbeNeedsModels();
  }

  setSetupStep(step: 1 | 2 | 3): void {
    this.state.setupStep = step;
    this.state.setupStep3Error = null;
    this.emit();
    this.syncSettingsPolling();
    if (step === 1) {
      this.autoProbeNeedsModels();
    }
  }

  updateSetupDraft(patch: {
    includeExisting?: boolean;
    excludedDirs?: string[];
    consentChecked?: boolean;
    intensity?: string;
    dailyBudget?: string;
    autoRelay?: boolean;
    autoGate?: boolean;
  }): void {
    if (patch.includeExisting !== undefined) this.state.setupIncludeExisting = patch.includeExisting;
    if (patch.excludedDirs !== undefined) this.state.setupExcludedDirs = patch.excludedDirs;
    if (patch.consentChecked !== undefined) this.state.setupConsentChecked = patch.consentChecked;
    if (patch.intensity !== undefined) this.state.setupIntensity = patch.intensity;
    if (patch.dailyBudget !== undefined) this.state.setupDailyBudget = patch.dailyBudget;
    if (patch.autoRelay !== undefined) this.state.setupAutoRelay = patch.autoRelay;
    if (patch.autoGate !== undefined) this.state.setupAutoGate = patch.autoGate;
    this.emit();
  }

  async submitSetupStep3(): Promise<boolean> {
    this.state.setupStep3Error = null;
    this.emit();
    const budgetRaw = this.state.setupDailyBudget.trim();
    const patch: SettingsPatch = {
      consent: {
        agree: true,
        include_existing_threads: this.state.setupIncludeExisting,
      },
      excluded_dirs: [...this.state.setupExcludedDirs],
      intensity: this.state.setupIntensity,
      daily_budget_usd: budgetRaw === "" ? null : budgetRaw,
      auto_relay: this.state.setupAutoRelay,
      auto_gate: this.state.setupAutoGate,
    };

    const res = await this.api.settingsUpdate(patch);
    if (this.stopped) return false;
    if (!res.ok) {
      this.state.setupStep3Error = formatSaveError(res.error.message);
      this.emit();
      return false;
    }
    if (res.settings) {
      this.adoptSettings(res.settings);
    }
    this.state.setupStep = 4;
    this.emit();
    this.syncSettingsPolling();
    void this.loadSetupHooks();
    return true;
  }

  async openKeyWindow(): Promise<boolean> {
    this.state.openKeyError = null;
    this.emit();
    const res = await this.api.openSettings();
    if (this.stopped) return false;
    if (!res.ok) {
      this.state.openKeyError = res.error.message;
      this.emit();
      return false;
    }
    return true;
  }

  async probeSeatModels(seat: number, opts: { force?: boolean; autoRecommend?: boolean } = {}): Promise<void> {
    const sup = this.findSupervisor(seat);
    if (!sup) return;
    const key = connectionKeyOf(sup);
    const existing = this.state.seatModels[seat];
    if (!opts.force && existing && existing.connectionKey === key && (existing.phase === "testing" || existing.phase === "loaded")) {
      return;
    }

    const prevAttempted = existing?.connectionKey === key ? existing.autoRecommendAttempted : false;
    this.state.seatModels[seat] = {
      connectionKey: key,
      phase: "testing",
      statusText: "正在测试…",
      models: existing?.connectionKey === key ? existing.models : [],
      recommended: existing?.connectionKey === key ? existing.recommended : null,
      errorText: null,
      autoRecommendAttempted: prevAttempted,
    };
    this.emit();

    const res = await this.api.models(seat);
    if (this.stopped) return;
    const currentSup = this.findSupervisor(seat);
    if (!currentSup || connectionKeyOf(currentSup) !== key) return;

    if (!res.ok) {
      this.state.seatModels[seat] = {
        connectionKey: key,
        phase: "error",
        statusText: res.error.message,
        models: [],
        recommended: null,
        errorText: res.error.message,
        autoRecommendAttempted: prevAttempted,
      };
      this.emit();
      return;
    }

    const models = Array.isArray(res.models) ? res.models : [];
    const recommended = res.recommended ?? null;
    this.state.seatModels[seat] = {
      connectionKey: key,
      phase: "loaded",
      statusText: res.status || `已连接，获取到 ${models.length} 个模型`,
      models,
      recommended,
      errorText: null,
      autoRecommendAttempted: prevAttempted,
    };
    this.emit();

    // Auto-select recommended fast/strong models once when state is needs_models (9.1).
    if (opts.autoRecommend && currentSup.state === "needs_models" && !prevAttempted && recommended) {
      const nextFast = !currentSup.fast_model && recommended.fast ? recommended.fast : undefined;
      const nextStrong = !currentSup.strong_model && recommended.strong ? recommended.strong : undefined;
      if (nextFast || nextStrong) {
        this.state.seatModels[seat].autoRecommendAttempted = true;
        const entry: { seat: number; fast_model?: string; strong_model?: string } = { seat };
        if (nextFast) entry.fast_model = nextFast;
        if (nextStrong) entry.strong_model = nextStrong;
        const saveRes = await this.api.settingsUpdate({ supervisors: [entry] });
        if (this.stopped) return;
        if (saveRes.ok && saveRes.settings) {
          delete this.state.seatCardErrors[seat];
          this.adoptSettings(saveRes.settings);
          this.emit();
        } else if (!saveRes.ok) {
          this.state.seatCardErrors[seat] = saveRes.error.message;
          this.emit();
        }
      }
    }
  }

  async ensureSeatModelsForDropdown(seat: number): Promise<void> {
    await this.probeSeatModels(seat, { force: false, autoRecommend: false });
  }

  async saveSupervisorModel(
    seat: number,
    field: "fast_model" | "strong_model",
    modelId: string,
  ): Promise<boolean> {
    delete this.state.seatCardErrors[seat];
    this.emit();
    const entry: { seat: number; fast_model?: string | null; strong_model?: string | null } = {
      seat,
      [field]: modelId || null,
    };
    const res = await this.api.settingsUpdate({ supervisors: [entry] });
    if (this.stopped) return false;
    if (!res.ok) {
      this.state.seatCardErrors[seat] = res.error.message;
      this.emit();
      return false;
    }
    if (res.settings) {
      this.adoptSettings(res.settings);
    }
    if (res.saved && this.state.activeTab === "settings") {
      this.showSavedToast();
    }
    this.emit();
    return true;
  }

  async consentSeat(seat: number): Promise<boolean> {
    delete this.state.seatCardErrors[seat];
    this.emit();
    const res = await this.api.settingsUpdate({ consent_seat: seat });
    if (this.stopped) return false;
    if (!res.ok) {
      this.state.seatCardErrors[seat] = formatSaveError(res.error.message);
      this.emit();
      return false;
    }
    delete this.state.collapsedConsentSeats[seat];
    if (res.settings) {
      this.adoptSettings(res.settings);
    }
    if (res.saved) {
      this.showSavedToast();
    }
    this.emit();
    return true;
  }

  toggleConsentCollapsed(seat: number, collapsed: boolean): void {
    this.state.collapsedConsentSeats[seat] = collapsed;
    this.emit();
  }

  async saveSetting(fieldKey: string, patch: SettingsPatch): Promise<boolean> {
    delete this.state.fieldErrors[fieldKey];
    this.emit();
    const res = await this.api.settingsUpdate(patch);
    if (this.stopped) return false;
    if (!res.ok) {
      this.state.fieldErrors[fieldKey] = formatSaveError(res.error.message);
      this.emit();
      return false;
    }
    if (res.settings) {
      this.adoptSettings(res.settings);
    }
    if (res.saved) {
      this.showSavedToast();
    }
    this.emit();
    return true;
  }

  async savePriceRow(model: string, inputStr: string, outputStr: string): Promise<boolean> {
    const inputVal = Number(inputStr.trim());
    const outputVal = Number(outputStr.trim());
    if (!Number.isFinite(inputVal) || inputVal < 0 || !Number.isFinite(outputVal) || outputVal < 0) {
      this.state.fieldErrors[`price:${model}`] = "没保存上：价格要填大于或等于 0 的数字";
      this.emit();
      return false;
    }
    const existing: PriceOverride[] = Array.isArray(this.state.settings?.prices) ? this.state.settings.prices : [];
    const nextPrices = buildPriceOverrides(existing, model, inputVal, outputVal);
    return this.saveSetting(`price:${model}`, { prices: nextPrices });
  }

  async clearAllRecords(): Promise<boolean> {
    delete this.state.fieldErrors["clear_all"];
    this.emit();
    const res = await this.api.clearData("all");
    if (this.stopped) return false;
    if (!res.ok) {
      this.state.fieldErrors["clear_all"] = res.error.message;
      this.emit();
      return false;
    }
    this.state.threads = [];
    this.showSavedToast();
    this.emit();
    return true;
  }

  async refreshThreads(): Promise<void> {
    this.state.threadsLoading = true;
    this.emit();
    const res = await this.api.home();
    if (this.stopped) return;
    this.state.threadsLoading = false;
    if (res.ok) {
      if (typeof res.now_ms === "number") this.state.nowMs = res.now_ms;
      this.state.threads = Array.isArray(res.threads) ? res.threads : [];
      if (res.settings) this.adoptSettings(res.settings);
    }
    this.emit();
  }

  async loadDiagnostics(): Promise<void> {
    this.state.diagnosticsLoading = true;
    this.emit();
    const res = await this.api.health({ deep: true });
    if (this.stopped) return;
    this.state.diagnosticsLoading = false;
    this.state.diagnosticsResult = res;
    this.emit();
  }

  async loadSetupHooks(): Promise<void> {
    this.state.setupHooksLoading = true;
    this.emit();
    const res = await this.api.health({ hooks: true });
    if (this.stopped) return;
    this.state.setupHooksLoading = false;
    if (res.ok && res.hooks) {
      this.state.setupHooksHealth = res.hooks;
    } else if (!res.ok) {
      this.state.setupHooksHealth = { ok: false, reason: res.error.message };
    }
    this.emit();
  }

  async loadHomeOverview(preferredTab?: HomeTab): Promise<void> {
    this.state.loading = true;
    this.state.loadError = null;
    this.emit();
    const res = await this.api.home();
    if (this.stopped) return;
    this.applyOverviewResult(res, preferredTab);
  }

  private applyOverviewResult(res: ToolResult<HomeOverviewData>, preferredTab?: HomeTab): void {
    this.state.loading = false;
    if (!res.ok) {
      this.state.loadError = res.error.message;
      if (preferredTab === "diagnostics" || this.state.activeTab === "diagnostics") {
        this.state.activeTab = "diagnostics";
        this.state.allowDiagnosticsBeforeSetup = true;
        this.emit();
        void this.loadDiagnostics();
        return;
      }
      this.emit();
      return;
    }

    this.state.loadError = null;
    if (typeof res.now_ms === "number") this.state.nowMs = res.now_ms;
    this.state.threads = Array.isArray(res.threads) ? res.threads : [];
    const settings = res.settings ?? null;
    const setupComplete = Boolean(res.setup_complete ?? settings?.setup_complete);
    this.state.setupComplete = setupComplete;
    if (settings) {
      this.adoptSettings(settings);
      // Seed wizard step 3 defaults from current settings.
      this.state.setupIntensity = settings.intensity || "standard";
      this.state.setupAutoRelay = settings.auto_relay ?? true;
      this.state.setupAutoGate = settings.auto_gate ?? false;
      this.state.setupDailyBudget =
        typeof settings.daily_budget_usd === "number" ? String(settings.daily_budget_usd) : "";
      this.state.setupExcludedDirs = Array.isArray(settings.excluded_dirs) ? [...settings.excluded_dirs] : [];
      this.state.setupIncludeExisting = Boolean(settings.consent?.include_existing_threads);
    }

    if (preferredTab) {
      if (!setupComplete && preferredTab !== "diagnostics") {
        this.state.activeTab = "setup";
      } else {
        this.state.activeTab = preferredTab;
      }
    } else {
      this.state.activeTab = defaultTab(setupComplete);
    }

    if (this.state.activeTab === "setup" && setupComplete) {
      this.state.setupStep = 4;
      void this.loadSetupHooks();
    } else if (this.state.activeTab === "diagnostics") {
      void this.loadDiagnostics();
    }

    this.emit();
    this.syncSettingsPolling();
    if (this.state.activeTab === "setup" || this.state.activeTab === "settings") {
      this.autoProbeNeedsModels();
    }
  }

  private adoptSettings(settings: SettingsView): void {
    this.state.settings = settings;
    this.state.setupComplete = Boolean(settings.setup_complete);
    // Invalidate cached model lists when a supervisor's connection changes.
    const activeSeats = new Set<number>();
    for (const s of settings.supervisors ?? []) {
      activeSeats.add(s.seat);
      const prev = this.state.seatModels[s.seat];
      if (prev && prev.connectionKey !== connectionKeyOf(s)) {
        delete this.state.seatModels[s.seat];
      }
    }
    for (const seatKey of Object.keys(this.state.seatModels)) {
      const seat = Number(seatKey);
      if (!activeSeats.has(seat)) {
        delete this.state.seatModels[seat];
      }
    }
  }

  private findSupervisor(seat: number): SupervisorSettings | null {
    const list = this.state.settings?.supervisors ?? [];
    return list.find((s) => s.seat === seat) ?? null;
  }

  private autoProbeNeedsModels(): void {
    const list = this.state.settings?.supervisors ?? [];
    for (const s of list) {
      if (s.state === "needs_models") {
        const existing = this.state.seatModels[s.seat];
        const key = connectionKeyOf(s);
        if (!existing || existing.connectionKey !== key || existing.phase === "idle") {
          void this.probeSeatModels(s.seat, { force: false, autoRecommend: true });
        }
      }
    }
  }

  private shouldPollSettings(): boolean {
    if (this.stopped || this.bridge.isTornDown) return false;
    if (this.visibility && this.visibility.visibilityState === "hidden") return false;
    if (this.state.activeTab === "settings") return true;
    if (this.state.activeTab === "setup" && this.state.setupStep === 1) return true;
    return false;
  }

  private syncSettingsPolling(): void {
    if (!this.shouldPollSettings()) {
      this.clearPollTimer();
      return;
    }
    if (this.pollTimer !== null) return;
    this.pollTimer = this.clock.setInterval(() => {
      if (!this.shouldPollSettings()) {
        this.clearPollTimer();
        return;
      }
      if (this.pollInFlight) return;
      this.pollInFlight = true;
      void this.api.settingsRead().then((res) => {
        this.pollInFlight = false;
        if (this.stopped || !res.ok || !res.settings) return;
        const prevSig = JSON.stringify(this.state.settings?.supervisors ?? []);
        const nextSig = JSON.stringify(res.settings.supervisors ?? []);
        const setupChanged = Boolean(this.state.settings?.setup_complete) !== Boolean(res.settings.setup_complete);
        if (prevSig !== nextSig || setupChanged) {
          this.adoptSettings(res.settings);
          this.emit();
          this.autoProbeNeedsModels();
        }
      });
    }, SETTINGS_POLL_MS);
  }

  private showSavedToast(): void {
    this.clearToastTimer();
    this.state.savedToastVisible = true;
    this.toastTimer = this.clock.setTimeout(() => {
      this.toastTimer = null;
      this.state.savedToastVisible = false;
      this.emit();
    }, SAVED_TOAST_MS);
  }

  private clearFallbackTimer(): void {
    if (this.fallbackTimer !== null) {
      this.clock.clearTimeout(this.fallbackTimer);
      this.fallbackTimer = null;
    }
  }

  private clearPollTimer(): void {
    if (this.pollTimer !== null) {
      this.clock.clearInterval(this.pollTimer);
      this.pollTimer = null;
    }
  }

  private clearToastTimer(): void {
    if (this.toastTimer !== null) {
      this.clock.clearTimeout(this.toastTimer);
      this.toastTimer = null;
    }
  }

  private emit(): void {
    this.onChange({ ...this.state });
  }
}
