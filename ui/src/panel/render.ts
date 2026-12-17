import {
  applyButtonLockState,
  captureFocus,
  clearChildren,
  el,
  restoreFocus,
  scheduleClampCheck,
  showConfirmModal,
  statusGlyph,
  verdictDot,
} from "../dom";
import { formatElapsed, seatName } from "../format";
import { HomeView } from "../home/view";
import type { HomeTab } from "../home/viewmodel";
import { BusyLock, RenderScheduler, shouldClearAskDraft } from "../render-guard";
import type { ReviewDetailData } from "../types";
import type { PanelController, PanelControllerState } from "./controller";
import { ReviewStore } from "./review-cache";
import { renderReviewDetailPane } from "./review-detail";
import {
  buildPanelViewModel,
  formatReviewRow,
  type AdviceItemVM,
  type DecisionCardVM,
  type OverlayTarget,
  type PanelViewModel,
  type PlanPointVM,
  type ReviewRowVM,
  type ReworkGroupVM,
} from "./viewmodel";

export class PanelRenderer {
  private readonly panelHost: HTMLElement;
  private readonly overlayHost: HTMLElement;
  private readonly controller: PanelController;
  private readonly scheduler: RenderScheduler;
  private readonly busy = new BusyLock();
  private readonly reviewStore = new ReviewStore();

  private lastState: PanelControllerState | null = null;
  private elapsedTimer: ReturnType<typeof setInterval> | null = null;

  // UI state preserved across snapshot re-renders (5.2, 7.4).
  private reasonExpanded = false;
  private menuOpen = false;
  private conveneBanner: { text: string; isError: boolean; roundId?: number } | null = null;
  private conveneBannerTimer: ReturnType<typeof setTimeout> | null = null;
  private pauseBackfillChecked = false;
  private readonly actionErrors = new Map<string, string>();

  private expandedPendingId: number | null = null;
  private readonly decisionSelections = new Map<number, number>();
  private readonly decisionPreviews = new Map<number, { choice: number; text: string }>();
  private readonly expandedDecidedIds = new Set<number>();

  private goalExpanded = false;
  private constraintsExpanded = false;
  private acceptanceExpanded = false;
  private readonly acceptanceEvidenceOpen = new Set<string>();
  private goalHistoryExpanded = false;
  private goalEditing = false;
  private goalDraft = { text: "", constraints: "", acceptance: "" };

  private progressExpanded = false;

  private readonly advicePreviewOpen = new Set<number>();
  private readonly reworkPreviewOpen = new Set<string>();
  private readonly reworkPreviewCache = new Map<string, string>();

  private readonly openSections = {
    plans: false,
    reviews: false,
    ask: false,
    usage: false,
  };

  private readonly openPlanPoints = new Set<number>();
  private readonly openPlanOriginals = new Set<string>();
  private readonly compareDetailCache = new Map<number, ReviewDetailData>();
  private readonly compareDetailLoading = new Set<number>();
  private readonly compareDetailErrors = new Map<number, string>();
  private lastCompareRound: number | null = null;

  private askDraft = "";
  private lastRestoredAskRoundId: number | null = null;
  private askOriginalsOpen = false;

  private overlayOpen = false;
  private overlayView: HomeView | null = null;
  private overlayReturnFocusKey: string | null = null;
  private overlaySavedScroll = 0;

  private readonly boundDocClick: (e: MouseEvent) => void;
  private readonly boundDocKeyDown: (e: KeyboardEvent) => void;
  private readonly boundVisibility: () => void;
  private readonly boundCompStart: () => void;
  private readonly boundCompEnd: () => void;

  constructor(root: HTMLElement, controller: PanelController) {
    this.controller = controller;
    clearChildren(root);
    this.panelHost = el("div", { className: "panel-host" });
    this.overlayHost = el("div", { className: "panel-overlay", attrs: { hidden: "" } });
    root.appendChild(this.panelHost);
    root.appendChild(this.overlayHost);

    this.scheduler = new RenderScheduler(() => this.renderNow());

    this.boundCompStart = () => this.scheduler.beginComposition();
    this.boundCompEnd = () => this.scheduler.endComposition();
    this.panelHost.addEventListener("compositionstart", this.boundCompStart);
    this.panelHost.addEventListener("compositionend", this.boundCompEnd);

    this.boundDocClick = (e: MouseEvent) => {
      if (!this.menuOpen) return;
      const target = e.target as Node | null;
      const menuWrap = this.panelHost.querySelector(".menu-wrap");
      if (menuWrap && target && !menuWrap.contains(target)) {
        this.menuOpen = false;
        this.rerender();
      }
    };
    this.boundDocKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      if (e.key === "Escape") {
        if (this.menuOpen) {
          e.preventDefault();
          this.menuOpen = false;
          this.rerender();
          this.panelHost.querySelector<HTMLElement>('[data-focus-key="top:menu-btn"]')?.focus();
        } else if (this.overlayOpen && !document.querySelector(".modal-backdrop")) {
          e.preventDefault();
          this.closeOverlay();
        }
      }
    };
    this.boundVisibility = () => this.syncElapsedTimer();

    document.addEventListener("click", this.boundDocClick);
    document.addEventListener("keydown", this.boundDocKeyDown);
    document.addEventListener("visibilitychange", this.boundVisibility);
    this.syncElapsedTimer();
  }

  update(state: PanelControllerState): void {
    this.lastState = state;
    const snap = state.snapshot;

    // Auto-dismiss manual convene notice once the new snapshot contains that round (7.2).
    if (this.conveneBanner?.roundId && snap?.reviews?.items) {
      if (snap.reviews.items.some((r) => r.id === this.conveneBanner?.roundId)) {
        this.clearConveneBanner();
      }
    }

    // Rework #9: discard any preview whose decision became stale or disappeared.
    if (this.decisionPreviews.size > 0 && snap) {
      const liveMap = new Map((snap.decisions ?? []).map((d) => [d.id, d]));
      for (const id of [...this.decisionPreviews.keys()]) {
        const d = liveMap.get(id);
        if (!d || d.stale || (d.status !== "pending" && d.status !== "recorded")) {
          this.decisionPreviews.delete(id);
        }
      }
    }

    // Rework #8, #10, #15: sync review list & invalidate changed details.
    if (state.phase === "ready" && snap) {
      const reviewCount = typeof snap.reviews?.count === "number" ? snap.reviews.count : 0;
      const reviewItems = Array.isArray(snap.reviews?.items) ? snap.reviews.items : [];
      if (reviewCount === 0) {
        this.compareDetailCache.clear();
        this.compareDetailErrors.clear();
        this.reworkPreviewCache.clear();
      }
      const toRefetch = this.reviewStore.syncWithSnapshot(reviewCount, reviewItems);
      for (const roundId of toRefetch) {
        this.compareDetailCache.delete(roundId);
        void this.fetchReviewDetail(roundId);
      }

      // Rework #12: if a plan decision point is open and compare_round changed (or was invalidated), refetch compare detail.
      const nextCompareRound = typeof snap.plans?.compare_round === "number" ? snap.plans.compare_round : null;
      if (nextCompareRound !== this.lastCompareRound) {
        this.lastCompareRound = nextCompareRound;
        if (nextCompareRound !== null && this.openPlanPoints.size > 0 && !this.compareDetailCache.has(nextCompareRound)) {
          void this.fetchCompareDetail(nextCompareRound);
        }
      } else if (
        nextCompareRound !== null &&
        this.openPlanPoints.size > 0 &&
        !this.compareDetailCache.has(nextCompareRound) &&
        !this.compareDetailLoading.has(nextCompareRound) &&
        !this.compareDetailErrors.has(nextCompareRound)
      ) {
        void this.fetchCompareDetail(nextCompareRound);
      }
    }

    // Restore failed ask question into empty input once per round_id (7.12).
    const ask = snap?.ask;
    if (
      ask &&
      ask.status === "failed" &&
      ask.question &&
      typeof ask.round_id === "number" &&
      this.lastRestoredAskRoundId !== ask.round_id
    ) {
      if (this.askDraft.trim() === "") {
        this.askDraft = ask.question;
      }
      this.lastRestoredAskRoundId = ask.round_id;
    }

    this.rerender();
  }

  rerender(): void {
    this.scheduler.requestRender();
  }

  private renderNow(): void {
    if (!this.lastState) return;
    const state = this.lastState;
    const ctx = this.controller.bridge.getContext();
    const vm = buildPanelViewModel({
      phase: state.phase,
      errorMessage: state.errorMessage,
      snapshot: state.snapshot,
      hooksHealth: state.hooksHealth,
      showRetryNotice: state.showRetryNotice,
      nowMs: this.controller.getNowMs(),
      locale: ctx.locale,
      timeZone: ctx.timeZone,
      supportsDraft: this.controller.bridge.supportsDraft,
    });

    const savedFocus = this.overlayOpen ? null : captureFocus(this.panelHost);
    const savedScroll = !this.overlayOpen && document.scrollingElement ? document.scrollingElement.scrollTop : 0;

    clearChildren(this.panelHost);
    this.panelHost.appendChild(this.renderViewModel(vm));

    if (!this.overlayOpen) {
      const targetId = this.reviewStore.getPendingScrollRoundId();
      if (targetId !== null) {
        const targetRow = this.panelHost.querySelector<HTMLElement>(`[data-round-id="${targetId}"]`);
        if (targetRow) {
          // Only clear pending scroll target once the target row actually exists in DOM (#11).
          this.reviewStore.clearPendingScrollRoundId();
          targetRow.scrollIntoView({ block: "nearest", behavior: "auto" });
        }
      } else if (document.scrollingElement) {
        document.scrollingElement.scrollTop = savedScroll;
      }
      restoreFocus(this.panelHost, savedFocus, (fn) => this.scheduler.withProgrammaticFocus(fn));
    }

    this.syncElapsedTimer();
  }

  destroy(): void {
    this.stopElapsedTimer();
    this.clearConveneBanner();
    this.closeOverlayInternal(false);
    this.panelHost.removeEventListener("compositionstart", this.boundCompStart);
    this.panelHost.removeEventListener("compositionend", this.boundCompEnd);
    document.removeEventListener("click", this.boundDocClick);
    document.removeEventListener("keydown", this.boundDocKeyDown);
    document.removeEventListener("visibilitychange", this.boundVisibility);
  }

  // ---- Overlay (7.14 & Rework #17) ----------------------------------------------------------

  openOverlay(target: OverlayTarget, returnFocusKey?: string | null): void {
    const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    this.overlayReturnFocusKey = returnFocusKey ?? active?.getAttribute("data-focus-key") ?? null;
    this.overlaySavedScroll = document.scrollingElement ? document.scrollingElement.scrollTop : 0;
    this.menuOpen = false;
    this.overlayOpen = true;

    // Hide panel host completely so normal-flow overlay determines iframe height and Tab stays inside overlay (#17).
    this.panelHost.setAttribute("hidden", "");
    this.overlayHost.removeAttribute("hidden");
    clearChildren(this.overlayHost);

    const backBtn = el("button", {
      type: "button",
      className: "overlay-back-btn",
      text: "‹ 返回",
      focusKey: "overlay:back",
      onClick: () => this.closeOverlay(),
    });
    const header = el(
      "div",
      { className: "overlay-header" },
      backBtn,
      el("span", { className: "overlay-title", text: "Collaborator 设置" }),
    );
    const body = el("div", { className: "overlay-body" });
    this.overlayHost.appendChild(header);
    this.overlayHost.appendChild(body);

    const setupComplete = Boolean(this.lastState?.snapshot?.setup_complete);
    let initialTab: HomeTab = "settings";
    let scrollTarget: "budget" | "supervisors" | null = null;
    if (target === "diagnostics") {
      initialTab = "diagnostics";
    } else if (target === "setup") {
      initialTab = setupComplete ? "settings" : "setup";
    } else if (target === "budget") {
      initialTab = "settings";
      scrollTarget = "budget";
    } else if (target === "supervisors") {
      initialTab = "settings";
      scrollTarget = "supervisors";
    }

    if (this.overlayView) {
      this.overlayView.destroy();
    }
    this.overlayView = new HomeView({
      container: body,
      bridge: this.controller.bridge,
      standalone: false,
      initialTab,
      initialScrollTarget: scrollTarget,
    });
    void this.overlayView.start({ initialTab, scrollTarget });
    if (document.scrollingElement) {
      document.scrollingElement.scrollTop = 0;
    }
    backBtn.focus();
  }

  closeOverlay(): void {
    this.closeOverlayInternal(true);
  }

  private closeOverlayInternal(refresh: boolean): void {
    if (!this.overlayOpen) return;
    this.overlayOpen = false;
    if (this.overlayView) {
      this.overlayView.destroy();
      this.overlayView = null;
    }
    clearChildren(this.overlayHost);
    this.overlayHost.setAttribute("hidden", "");
    this.panelHost.removeAttribute("hidden");

    if (document.scrollingElement) {
      document.scrollingElement.scrollTop = this.overlaySavedScroll;
    }
    if (this.overlayReturnFocusKey) {
      const target = this.panelHost.querySelector<HTMLElement>(
        `[data-focus-key="${CSS.escape(this.overlayReturnFocusKey)}"]`,
      );
      target?.focus({ preventScroll: true });
    }
    this.overlayReturnFocusKey = null;

    if (refresh) {
      this.rerender();
      if (this.lastState?.phase === "ready") {
        this.controller.refreshNow();
      } else {
        void this.controller.reload();
      }
    }
  }

  // ---- Top-level ViewModel Rendering --------------------------------------------------------

  private renderViewModel(vm: PanelViewModel): HTMLElement {
    if (vm.kind === "skeleton") {
      return this.renderFullSkeleton();
    }
    if (vm.kind === "fullpage_message") {
      const box = el("div", { className: "panel-root" });
      const card = el(
        "div",
        { className: "empty-state-block" },
        el("p", { className: "empty-state-text", text: vm.message }),
      );
      if (vm.action) {
        const act = vm.action;
        const lockGroup = `fullpage:${act.type}`;
        const btn = this.lockedButton(lockGroup, "act", {
          type: "button",
          className: "btn btn-primary",
          text: act.label,
          focusKey: "fullpage:action",
          onClick: async () => {
            if (act.type === "open_overlay") {
              this.openOverlay(act.overlayTarget ?? "settings", "fullpage:action");
            } else if (act.type === "start_worker") {
              await this.runLocked(lockGroup, "act", () => this.controller.retryStartWorker(), false);
            } else if (act.type === "supervise") {
              this.actionErrors.delete("supervise");
              const res = await this.runLocked(
                lockGroup,
                "act",
                () => this.controller.withToken((token) => this.controller.api.supervise(token), { mutates: true }),
                true,
              );
              if (res && !res.ok) {
                this.actionErrors.set("supervise", res.error.message);
                this.rerender();
              }
            } else if (act.type === "reload") {
              await this.runLocked(lockGroup, "act", () => this.controller.reload(), false);
            }
          },
        });
        card.appendChild(el("div", { className: "action-row" }, btn));
        if (vm.subnote) {
          card.appendChild(el("div", { className: "muted-text subnote", text: vm.subnote }));
        }
        const err = this.actionErrors.get("supervise");
        if (act.type === "supervise" && err) {
          card.appendChild(el("div", { className: "field-error", text: err }));
        }
      }
      box.appendChild(card);
      return box;
    }

    const panel = el("div", { className: "panel-root" });

    // Yellow banners (7.2)
    vm.banners.forEach((banner, idx) => {
      panel.appendChild(
        el(
          "div",
          { className: "yellow-banner" },
          el("span", { className: "yellow-banner-text", text: banner.text }),
          el("button", {
            type: "button",
            className: "btn btn-sm banner-action-btn",
            text: banner.actionLabel,
            focusKey: `banner:${idx}`,
            onClick: () => this.openOverlay(banner.overlayTarget, `banner:${idx}`),
          }),
        ),
      );
    });

    panel.appendChild(this.renderTop(vm));
    if (vm.pauseBar) panel.appendChild(this.renderPauseBar(vm.pauseBar.note));
    if (vm.decisions.visible) panel.appendChild(this.renderDecisions(vm));

    panel.appendChild(this.renderGoal(vm));
    panel.appendChild(this.renderProgress(vm));
    panel.appendChild(this.renderActivity(vm));
    panel.appendChild(this.renderDirection(vm));
    panel.appendChild(this.renderAdvice(vm));

    panel.appendChild(this.renderPlans(vm));
    panel.appendChild(this.renderReviews(vm));
    panel.appendChild(this.renderAsk(vm));
    panel.appendChild(this.renderUsage(vm));

    return panel;
  }

  private renderFullSkeleton(): HTMLElement {
    const skelBlock = (): HTMLElement =>
      el(
        "div",
        { className: "panel-section" },
        el("div", { className: "skeleton-bar w-35" }),
        el("div", { className: "skeleton-bar w-90" }),
        el("div", { className: "skeleton-bar w-65" }),
      );
    return el(
      "div",
      { className: "panel-root", ariaLabel: "正在加载" },
      el(
        "div",
        { className: "panel-top" },
        el("div", { className: "skeleton-bar w-55" }),
        el("div", { className: "skeleton-bar w-90" }),
        el("div", { className: "skeleton-bar w-70" }),
      ),
      skelBlock(),
      skelBlock(),
      skelBlock(),
      skelBlock(),
      skelBlock(),
    );
  }

  // ---- Top Section (7.2) --------------------------------------------------------------------

  private renderTop(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const { top } = vm;
    const verdictTitle = el(
      "span",
      { className: "top-verdict-title" },
      el("span", { className: "top-verdict-label", text: top.label }),
      top.differsSuffix ? el("span", { className: "top-verdict-suffix", text: "（两家看法不同）" }) : null,
      top.turnText ? el("span", { className: "top-turn muted-text", text: ` · ${top.turnText}` }) : null,
    );
    const line1Text = el("div", { className: "top-verdict-row" }, verdictDot(top.verdict), verdictTitle);

    const menuWrap = this.renderMenu(top.paused);
    const line1 = el("div", { className: "top-line1" }, line1Text, menuWrap);

    let line2: HTMLElement | null = null;
    if (top.reason) {
      const reasonEl = el("div", { className: "top-reason", text: top.reason });
      const toggleBtn = el("button", {
        type: "button",
        className: "link-btn clamp-toggle",
        text: this.reasonExpanded ? "收起" : "展开",
        focusKey: "top:reason-toggle",
        onClick: () => {
          this.reasonExpanded = !this.reasonExpanded;
          this.rerender();
        },
      });
      scheduleClampCheck(reasonEl, toggleBtn, this.reasonExpanded);
      line2 = el("div", { className: "top-reason-wrap" }, reasonEl, toggleBtn);
    }

    const line3 = el("div", { className: "top-line3 muted-text" });
    if (top.supervisorsLine) {
      line3.appendChild(el("span", { text: top.supervisorsLine }));
    }
    if (top.statusText) {
      if (top.supervisorsLine) {
        line3.appendChild(el("span", { text: " · " }));
      }
      line3.appendChild(
        el("span", {
          className: top.statusWarning ? "status-warning" : "",
          text: top.statusText,
        }),
      );
    }

    const wrap = el("header", { className: "panel-top" }, line1, line2, line3);

    if (this.conveneBanner) {
      wrap.appendChild(
        el("div", {
          className: this.conveneBanner.isError ? "notice-strip notice-error" : "notice-strip",
          text: this.conveneBanner.text,
        }),
      );
    }

    for (const notice of top.notices) {
      const strip = el("div", {
        className:
          notice.kind === "check_failed" || notice.kind === "connection" || notice.kind === "hooks"
            ? "notice-strip notice-warn"
            : "notice-strip",
      });
      strip.appendChild(el("div", { text: notice.text }));
      if (notice.secondaryText) {
        strip.appendChild(el("div", { className: "muted-text", text: notice.secondaryText }));
      }
      if (notice.canRetryCheck || notice.canOpenDiagnostics) {
        const actions = el("div", { className: "action-row" });
        if (notice.canRetryCheck) {
          const retryBtn = this.lockedButton("recheck", "retry", {
            type: "button",
            className: "btn btn-sm",
            text: "重试检查",
            focusKey: `notice:recheck:${notice.kind}`,
            onClick: async () => {
              this.actionErrors.delete("recheck");
              const res = await this.runLocked(
                "recheck",
                "retry",
                () =>
                  this.controller.withToken((token) => this.controller.api.convene(token, { what: "recheck" }), {
                    mutates: true,
                  }),
                true,
              );
              if (res && !res.ok) {
                this.actionErrors.set("recheck", res.error.message);
                this.rerender();
              }
            },
          });
          actions.appendChild(retryBtn);
        }
        if (notice.canOpenDiagnostics) {
          const diagKey = `notice:diag:${notice.kind}`;
          actions.appendChild(
            el("button", {
              type: "button",
              className: "btn btn-sm",
              text: "打开诊断",
              focusKey: diagKey,
              onClick: () => this.openOverlay("diagnostics", diagKey),
            }),
          );
        }
        strip.appendChild(actions);
        const err = this.actionErrors.get("recheck");
        if (err) {
          strip.appendChild(el("div", { className: "field-error", text: err }));
        }
      }
      wrap.appendChild(strip);
    }

    const menuErr = this.actionErrors.get("menu");
    if (menuErr) {
      wrap.appendChild(el("div", { className: "field-error", text: menuErr }));
    }

    return wrap;
  }

  private renderMenu(paused: boolean): HTMLElement {
    const triggerBtn = el("button", {
      type: "button",
      className: "icon-btn menu-trigger",
      text: "⋯",
      ariaLabel: "更多操作",
      ariaHaspopup: "menu",
      ariaExpanded: String(this.menuOpen),
      focusKey: "top:menu-btn",
      onClick: (e) => {
        e.stopPropagation();
        this.menuOpen = !this.menuOpen;
        this.rerender();
        if (this.menuOpen) {
          this.panelHost.querySelector<HTMLElement>(".menu-item")?.focus();
        }
      },
      onKeyDown: (e) => {
        if (e.key === "ArrowDown" && !this.menuOpen) {
          e.preventDefault();
          this.menuOpen = true;
          this.rerender();
          this.panelHost.querySelector<HTMLElement>(".menu-item")?.focus();
        }
      },
    });

    const wrap = el("div", { className: "menu-wrap" }, triggerBtn);
    if (!this.menuOpen) return wrap;

    const menuItems: Array<{
      key: string;
      lockGroup?: string;
      label: string;
      danger?: boolean;
      action: () => void | Promise<void>;
    }> = [
      {
        key: "menu:convene",
        lockGroup: "menu:convene",
        label: "立即评审",
        action: async () => {
          this.menuOpen = false;
          this.actionErrors.delete("menu");
          this.rerender();
          const res = await this.runLocked(
            "menu:convene",
            "convene",
            () => this.controller.withToken((token) => this.controller.api.convene(token, {}), { mutates: true }),
            true,
          );
          if (!res) return;
          if (res.ok) {
            this.showConveneBanner(
              res.message || "评审已开始。你可以继续聊天，结果会显示在这里。",
              false,
              res.round_id,
            );
          } else {
            this.showConveneBanner(res.error.message, true);
          }
        },
      },
      {
        key: "menu:pause",
        lockGroup: "menu:pause",
        label: paused ? "恢复监督" : "暂停这条对话的监督",
        action: async () => {
          this.menuOpen = false;
          this.actionErrors.delete("menu");
          this.rerender();
          const res = await this.runLocked(
            "menu:pause",
            "pause",
            () =>
              this.controller.withToken((token) => this.controller.api.pause(token, !paused, false), {
                mutates: true,
              }),
            true,
          );
          if (res && !res.ok) {
            this.actionErrors.set("menu", res.error.message);
            this.rerender();
          }
        },
      },
      {
        key: "menu:settings",
        label: "打开设置",
        action: () => {
          this.menuOpen = false;
          this.openOverlay("settings", "top:menu-btn");
        },
      },
      {
        key: "menu:clear",
        lockGroup: "menu:clear",
        label: "清除这条对话的记录",
        danger: true,
        action: async () => {
          this.menuOpen = false;
          this.rerender();
          const anchorTrigger = this.panelHost.querySelector<HTMLElement>('[data-focus-key="top:menu-btn"]');
          const res = await showConfirmModal({
            message:
              "将删除这条对话的评审记录、任务状态和已记录的决定，删除后无法恢复。对话本身不受影响，监督照常继续。",
            confirmLabel: "确认清除",
            cancelLabel: "取消",
            danger: true,
            triggerEl: anchorTrigger,
            returnFocusKey: "top:menu-btn",
          });
          if (!res.confirmed) return;
          this.actionErrors.delete("menu");
          const clearRes = await this.runLocked(
            "menu:clear",
            "clear",
            () => this.controller.withToken((token) => this.controller.api.clearData("thread", token), { mutates: true }),
            true,
          );
          if (clearRes && !clearRes.ok) {
            this.actionErrors.set("menu", clearRes.error.message);
            this.rerender();
          }
        },
      },
    ];

    const popup = el("div", { className: "menu-popup", role: "menu" });
    menuItems.forEach((item, idx) => {
      const btn = el("button", {
        type: "button",
        role: "menuitem",
        className: item.danger ? "menu-item is-danger" : "menu-item",
        text: item.label,
        focusKey: item.key,
        disabled: item.lockGroup ? this.busy.isLocked(item.lockGroup) : false,
        onClick: (e) => {
          e.stopPropagation();
          void item.action();
        },
        onKeyDown: (e) => {
          const all = Array.from(popup.querySelectorAll<HTMLElement>(".menu-item"));
          if (e.key === "ArrowDown") {
            e.preventDefault();
            all[(idx + 1) % all.length]?.focus();
          } else if (e.key === "ArrowUp") {
            e.preventDefault();
            all[(idx - 1 + all.length) % all.length]?.focus();
          } else if (e.key === "Home") {
            e.preventDefault();
            all[0]?.focus();
          } else if (e.key === "End") {
            e.preventDefault();
            all[all.length - 1]?.focus();
          } else if (e.key === "Tab") {
            this.menuOpen = false;
            this.rerender();
          }
        },
      });
      popup.appendChild(btn);
    });
    wrap.appendChild(popup);
    return wrap;
  }

  private renderPauseBar(note: string): HTMLElement {
    const resumeBtn = this.lockedButton("pause-resume", "resume", {
      type: "button",
      className: "btn btn-primary btn-sm",
      text: "恢复监督",
      focusKey: "pause:resume",
      onClick: async () => {
        this.actionErrors.delete("pause");
        const res = await this.runLocked(
          "pause-resume",
          "resume",
          () =>
            this.controller.withToken((token) => this.controller.api.pause(token, false, this.pauseBackfillChecked), {
              mutates: true,
            }),
          true,
        );
        if (res && !res.ok) {
          this.actionErrors.set("pause", res.error.message);
          this.rerender();
        }
      },
    });
    const checkbox = el("input", {
      type: "checkbox",
      checked: this.pauseBackfillChecked,
      focusKey: "pause:backfill",
      onChange: () => {
        this.pauseBackfillChecked = checkbox.checked;
      },
    });
    const err = this.actionErrors.get("pause");
    return el(
      "div",
      { className: "pause-bar" },
      el("div", { className: "body-text", text: note }),
      el(
        "div",
        { className: "pause-actions" },
        resumeBtn,
        el("label", { className: "checkbox-row" }, checkbox, el("span", { text: "同时检查暂停期间的对话" })),
      ),
      err ? el("div", { className: "field-error", text: err }) : null,
    );
  }

  // ---- Decisions Section (7.3) --------------------------------------------------------------

  private renderDecisions(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const section = el(
      "section",
      { className: "panel-section decisions-section" },
      el("h2", { className: "section-title", text: vm.decisions.title }),
    );

    const pendingItems = vm.decisions.items.filter((d) => d.isPending);
    if (pendingItems.length > 0) {
      if (this.expandedPendingId === null || !pendingItems.some((d) => d.id === this.expandedPendingId)) {
        this.expandedPendingId = pendingItems[0].id;
      }
    } else {
      this.expandedPendingId = null;
    }

    for (const card of vm.decisions.items) {
      if (card.isPending) {
        section.appendChild(this.renderPendingDecision(card));
      } else {
        section.appendChild(this.renderDecidedDecision(card));
      }
    }
    return section;
  }

  private renderPendingDecision(card: DecisionCardVM): HTMLElement {
    const isExpanded = this.expandedPendingId === card.id;
    if (!isExpanded) {
      return el(
        "button",
        {
          type: "button",
          className: "decision-collapsed-btn",
          ariaExpanded: "false",
          focusKey: `dec:expand:${card.id}`,
          onClick: () => {
            this.expandedPendingId = card.id;
            this.rerender();
          },
        },
        el("span", { className: "decision-collapsed-q", text: card.question }),
        card.stale ? el("span", { className: "tag", text: "基于之前的目标" }) : null,
      );
    }

    // Rework #9: stale check happens BEFORE preview rendering and drops any cached preview.
    if (card.stale) {
      this.decisionPreviews.delete(card.id);
    } else {
      const preview = this.decisionPreviews.get(card.id);
      if (preview && card.kind !== "goal_change") {
        return this.renderDecisionPreviewCard(card, preview.choice, preview.text);
      }
    }

    const lockGroup = `decision:${card.id}`;
    const selected = this.decisionSelections.has(card.id)
      ? (this.decisionSelections.get(card.id) ?? null)
      : card.recommended;

    const optionsList = el("div", { className: "decision-options" });
    for (const opt of card.options) {
      const radio = el("input", {
        type: "radio",
        name: `decision-${card.id}`,
        value: String(opt.index),
        checked: selected === opt.index,
        disabled: card.stale || this.busy.isLocked(lockGroup),
        focusKey: `dec:opt:${card.id}:${opt.index}`,
        onChange: () => {
          this.decisionSelections.set(card.id, opt.index);
          this.rerender();
        },
      });
      optionsList.appendChild(
        el(
          "label",
          { className: "decision-option" },
          radio,
          el(
            "div",
            { className: "decision-option-body" },
            el(
              "div",
              { className: "decision-option-head" },
              el("span", { className: "decision-option-label", text: opt.label }),
              opt.isRecommended ? el("span", { className: "tag tag-rec", text: "推荐" }) : null,
            ),
            opt.cost ? el("div", { className: "muted-text decision-cost", text: `代价：${opt.cost}` }) : null,
          ),
        ),
      );
    }

    const actions = el("div", { className: "decision-actions" });
    if (!card.stale) {
      const chooseBtn = this.lockedButton(lockGroup, "choose", {
        type: "button",
        className: "btn btn-primary btn-sm",
        text: "选定",
        focusKey: `dec:choose:${card.id}`,
        disabled: selected === null || selected === undefined,
        onClick: async () => {
          if (selected === null || selected === undefined) return;
          this.actionErrors.delete(`dec:${card.id}`);
          if (card.kind === "goal_change") {
            const res = await this.runLocked(
              lockGroup,
              "choose",
              () =>
                this.controller.withToken(
                  (token) => this.controller.api.decide(token, { id: card.id, how: "record", choice: selected }),
                  { mutates: true },
                ),
              true,
            );
            if (res && !res.ok) {
              this.actionErrors.set(`dec:${card.id}`, res.error.message);
              this.rerender();
            }
          } else {
            const res = await this.runLocked(
              lockGroup,
              "choose",
              () =>
                this.controller.withToken((token) =>
                  this.controller.api.decide(token, { id: card.id, how: "preview", choice: selected }),
                ),
              false,
            );
            if (res && res.ok) {
              this.decisionPreviews.set(card.id, { choice: selected, text: res.text ?? "" });
              this.rerender();
            } else if (res && !res.ok) {
              this.actionErrors.set(`dec:${card.id}`, res.error.message);
              this.rerender();
            }
          }
        },
      });
      actions.appendChild(chooseBtn);
    }

    const secondaryLinks = el("div", { className: "decision-links" });
    if (card.roundId !== null) {
      secondaryLinks.appendChild(
        el("button", {
          type: "button",
          className: "link-btn",
          text: card.viewOriginalsLabel,
          focusKey: `dec:orig:${card.id}`,
          onClick: () => void this.openReviewDetail(card.roundId!),
        }),
      );
    }
    if (!card.stale && card.kind !== "goal_change") {
      const selfBtn = this.lockedButton(lockGroup, "self", {
        type: "button",
        className: "link-btn",
        text: "这件事我自己处理",
        focusKey: `dec:self:${card.id}`,
        onClick: async () => {
          this.actionErrors.delete(`dec:${card.id}`);
          const res = await this.runLocked(
            lockGroup,
            "self",
            () =>
              this.controller.withToken((token) => this.controller.api.decide(token, { id: card.id, how: "self" }), {
                mutates: true,
              }),
            true,
          );
          if (res && !res.ok) {
            this.actionErrors.set(`dec:${card.id}`, res.error.message);
            this.rerender();
          }
        },
      });
      secondaryLinks.appendChild(selfBtn);
    }
    if (secondaryLinks.childNodes.length > 0) {
      actions.appendChild(secondaryLinks);
    }

    const err = this.actionErrors.get(`dec:${card.id}`);
    return el(
      "div",
      { className: "card decision-card" },
      el(
        "div",
        { className: "decision-head" },
        el("div", { className: "decision-question", text: card.question }),
        card.stale ? el("span", { className: "tag", text: "基于之前的目标" }) : null,
      ),
      optionsList,
      card.whyLine ? el("div", { className: "decision-why muted-text", text: card.whyLine }) : null,
      actions,
      err ? el("div", { className: "field-error", text: err }) : null,
    );
  }

  private renderDecisionPreviewCard(card: DecisionCardVM, choice: number, text: string): HTMLElement {
    const lockGroup = `decision:${card.id}`;
    const supportsDraft = this.controller.bridge.supportsDraft;

    const sendBtn = this.lockedButton(lockGroup, "send", {
      type: "button",
      className: "btn btn-primary btn-sm",
      text: "立即发给 GPT",
      focusKey: `dec:send:${card.id}`,
      onClick: async () => {
        this.actionErrors.delete(`dec:${card.id}`);
        const outcome = await this.runLocked(
          lockGroup,
          "send",
          () =>
            this.controller.sendAndCommit(text, true, (token) =>
              this.controller.api.decide(token, { id: card.id, how: "send", choice }),
            ),
          true,
        );
        if (!outcome) return;
        if (outcome.ok) {
          this.decisionPreviews.delete(card.id);
          this.rerender();
        } else {
          this.actionErrors.set(`dec:${card.id}`, outcome.message);
          this.rerender();
        }
      },
    });

    const draftBtn = supportsDraft
      ? this.lockedButton(lockGroup, "draft", {
          type: "button",
          className: "btn btn-sm",
          text: "加入草稿",
          focusKey: `dec:draft:${card.id}`,
          onClick: async () => {
            this.actionErrors.delete(`dec:${card.id}`);
            const outcome = await this.runLocked(
              lockGroup,
              "draft",
              () =>
                this.controller.sendAndCommit(text, false, (token) =>
                  this.controller.api.decide(token, { id: card.id, how: "draft", choice }),
                ),
              true,
            );
            if (!outcome) return;
            if (outcome.ok) {
              this.decisionPreviews.delete(card.id);
              this.rerender();
            } else {
              this.actionErrors.set(`dec:${card.id}`, outcome.message);
              this.rerender();
            }
          },
        })
      : null;

    const recordBtn = this.lockedButton(lockGroup, "record", {
      type: "button",
      className: "btn btn-sm",
      text: "仅记录，不自动发送",
      focusKey: `dec:record:${card.id}`,
      onClick: async () => {
        this.actionErrors.delete(`dec:${card.id}`);
        const res = await this.runLocked(
          lockGroup,
          "record",
          () =>
            this.controller.withToken(
              (token) => this.controller.api.decide(token, { id: card.id, how: "record", choice }),
              { mutates: true },
            ),
          true,
        );
        if (!res) return;
        if (res.ok) {
          this.decisionPreviews.delete(card.id);
          this.rerender();
        } else {
          this.actionErrors.set(`dec:${card.id}`, res.error.message);
          this.rerender();
        }
      },
    });

    const backLink = this.lockedButton(lockGroup, "back", {
      type: "button",
      className: "link-btn",
      text: "返回",
      focusKey: `dec:back:${card.id}`,
      onClick: () => {
        this.decisionPreviews.delete(card.id);
        this.actionErrors.delete(`dec:${card.id}`);
        this.rerender();
      },
    });

    const err = this.actionErrors.get(`dec:${card.id}`);
    return el(
      "div",
      { className: "card decision-card" },
      el("div", { className: "decision-preview-title", text: "将要发给 GPT 的话" }),
      el("pre", { className: "preview-box", text }),
      el("div", { className: "action-row" }, sendBtn, draftBtn, recordBtn, backLink),
      err ? el("div", { className: "field-error", text: err }) : null,
    );
  }

  private renderDecidedDecision(card: DecisionCardVM): HTMLElement {
    if (card.stale) {
      this.decisionPreviews.delete(card.id);
    } else {
      const preview = this.decisionPreviews.get(card.id);
      if (preview && card.canSendRecorded) {
        return this.renderDecisionPreviewCard(card, preview.choice, preview.text);
      }
    }

    const lockGroup = `decision:${card.id}`;
    const isExpanded = this.expandedDecidedIds.has(card.id);
    const wrap = el("div", { className: "decision-decided-wrap" });

    const summaryBtn = el("button", {
      type: "button",
      className: card.followWarning ? "decision-decided-row is-warn" : "decision-decided-row",
      ariaExpanded: String(isExpanded),
      focusKey: `dec:decided:${card.id}`,
      onClick: () => {
        if (isExpanded) this.expandedDecidedIds.delete(card.id);
        else this.expandedDecidedIds.add(card.id);
        this.rerender();
      },
    });
    summaryBtn.appendChild(el("span", { text: card.summaryLine }));
    if (card.stale) {
      summaryBtn.appendChild(el("span", { className: "tag", text: "基于之前的目标" }));
    }

    const rowContainer = el("div", { className: "decision-decided-head" }, summaryBtn);
    if (!card.stale && (card.canSendRecorded || card.canReopenRecorded)) {
      const links = el("div", { className: "inline-links" });
      if (card.canSendRecorded) {
        const sendLink = this.lockedButton(lockGroup, "resend", {
          type: "button",
          className: "link-btn",
          text: "发送",
          focusKey: `dec:resend:${card.id}`,
          onClick: async () => {
            this.actionErrors.delete(`dec:${card.id}`);
            const choice = card.chosen ?? 0;
            const res = await this.runLocked(
              lockGroup,
              "resend",
              () =>
                this.controller.withToken((token) =>
                  this.controller.api.decide(token, { id: card.id, how: "preview", choice }),
                ),
              false,
            );
            if (res && res.ok) {
              this.decisionPreviews.set(card.id, { choice, text: res.text ?? "" });
              this.rerender();
            } else if (res && !res.ok) {
              this.actionErrors.set(`dec:${card.id}`, res.error.message);
              this.rerender();
            }
          },
        });
        links.appendChild(sendLink);
      }
      if (card.canReopenRecorded) {
        const reopenLink = this.lockedButton(lockGroup, "reopen", {
          type: "button",
          className: "link-btn",
          text: "修改决定",
          focusKey: `dec:reopen:${card.id}`,
          onClick: async () => {
            this.actionErrors.delete(`dec:${card.id}`);
            const res = await this.runLocked(
              lockGroup,
              "reopen",
              () =>
                this.controller.withToken((token) => this.controller.api.decide(token, { id: card.id, how: "reopen" }), {
                  mutates: true,
                }),
              true,
            );
            if (res && !res.ok) {
              this.actionErrors.set(`dec:${card.id}`, res.error.message);
              this.rerender();
            }
          },
        });
        links.appendChild(reopenLink);
      }
      rowContainer.appendChild(links);
    }
    wrap.appendChild(rowContainer);

    if (isExpanded) {
      const detail = el(
        "div",
        { className: "decision-decided-detail muted-text" },
        el("div", { className: "decision-question-sm", text: card.question }),
        el(
          "ul",
          { className: "bullet-list" },
          ...card.options.map((opt) =>
            el("li", {
              text: `${opt.label}${card.chosen === opt.index ? "（已选）" : ""}${opt.cost ? ` · 代价：${opt.cost}` : ""}`,
            }),
          ),
        ),
      );
      wrap.appendChild(detail);
    }

    const err = this.actionErrors.get(`dec:${card.id}`);
    if (err) {
      wrap.appendChild(el("div", { className: "field-error", text: err }));
    }
    return wrap;
  }

  // ---- Current Goal Section (7.4) -----------------------------------------------------------

  private renderGoal(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const g = vm.goal;
    const header = el(
      "div",
      { className: "section-header" },
      el("h2", { className: "section-title", text: "当前目标" }),
      g.canEdit && !this.goalEditing
        ? el("button", {
            type: "button",
            className: "link-btn",
            text: "改",
            focusKey: "goal:edit-btn",
            onClick: () => {
              this.goalEditing = true;
              this.actionErrors.delete("goal_edit");
              this.goalDraft = {
                text: g.text,
                constraints: g.constraints.map((c) => c.text).join("\n"),
                acceptance: g.acceptance.map((a) => a.text).join("\n"),
              };
              this.rerender();
              this.panelHost.querySelector<HTMLElement>('[data-focus-key="goal:edit-text"]')?.focus();
            },
          })
        : null,
    );

    const section = el("section", { className: "panel-section" }, header);

    if (this.goalEditing) {
      const textInput = el("textarea", {
        className: "textarea-input",
        rows: 2,
        value: this.goalDraft.text,
        focusKey: "goal:edit-text",
        onInput: () => {
          this.goalDraft.text = textInput.value;
        },
      });
      const consInput = el("textarea", {
        className: "textarea-input",
        rows: 2,
        value: this.goalDraft.constraints,
        focusKey: "goal:edit-constraints",
        onInput: () => {
          this.goalDraft.constraints = consInput.value;
        },
      });
      const accInput = el("textarea", {
        className: "textarea-input",
        rows: 3,
        value: this.goalDraft.acceptance,
        focusKey: "goal:edit-acceptance",
        onInput: () => {
          this.goalDraft.acceptance = accInput.value;
        },
      });

      const saveBtn = this.lockedButton("goal-edit", "save", {
        type: "button",
        className: "btn btn-primary btn-sm",
        text: "保存",
        focusKey: "goal:save",
        onClick: async () => {
          this.actionErrors.delete("goal_edit");
          const splitLines = (raw: string): string[] =>
            raw
              .split(/\r?\n/)
              .map((line) => line.trim())
              .filter((line) => line.length > 0);
          const res = await this.runLocked(
            "goal-edit",
            "save",
            () =>
              this.controller.withToken(
                (token) =>
                  this.controller.api.editGoal(token, {
                    goal: this.goalDraft.text.trim(),
                    constraints: splitLines(this.goalDraft.constraints),
                    acceptance: splitLines(this.goalDraft.acceptance),
                  }),
                { mutates: true },
              ),
            true,
          );
          if (!res) return;
          if (res.ok) {
            this.goalEditing = false;
            this.rerender();
          } else {
            this.actionErrors.set("goal_edit", res.error.message);
            this.rerender();
          }
        },
      });

      const cancelBtn = this.lockedButton("goal-edit", "cancel", {
        type: "button",
        className: "btn btn-sm",
        text: "取消",
        focusKey: "goal:cancel",
        onClick: () => {
          this.goalEditing = false;
          this.actionErrors.delete("goal_edit");
          this.rerender();
        },
      });

      const err = this.actionErrors.get("goal_edit");
      section.appendChild(
        el(
          "div",
          { className: "goal-editor" },
          el("label", { className: "field-block" }, el("span", { className: "field-label", text: "目标" }), textInput),
          el(
            "label",
            { className: "field-block" },
            el("span", { className: "field-label", text: "约束（每行一条）" }),
            consInput,
          ),
          el(
            "label",
            { className: "field-block" },
            el("span", { className: "field-label", text: "验收条件（每行一条）" }),
            accInput,
          ),
          el("div", { className: "action-row" }, saveBtn, cancelBtn),
          err ? el("div", { className: "field-error", text: err }) : null,
        ),
      );
      return section;
    }

    if (g.skeleton) {
      section.appendChild(this.renderMiniSkeleton());
      return section;
    }
    if (g.emptyText) {
      section.appendChild(el("div", { className: "muted-text", text: g.emptyText }));
      return section;
    }

    const goalTextEl = el("div", { className: "goal-text", text: g.text });
    const goalToggle = el("button", {
      type: "button",
      className: "link-btn clamp-toggle",
      text: this.goalExpanded ? "收起" : "展开",
      focusKey: "goal:toggle",
      onClick: () => {
        this.goalExpanded = !this.goalExpanded;
        this.rerender();
      },
    });
    scheduleClampCheck(goalTextEl, goalToggle, this.goalExpanded);
    section.appendChild(
      el(
        "div",
        { className: "goal-text-wrap" },
        goalTextEl,
        g.userConfirmed ? el("span", { className: "tag", text: "你确认过" }) : null,
        goalToggle,
      ),
    );

    if (g.constraints.length > 0) {
      const visible = this.constraintsExpanded ? g.constraints : g.constraints.slice(0, 3);
      const line = el("div", { className: "goal-meta-line" }, el("span", { className: "meta-prefix", text: "约束：" }));
      visible.forEach((c, idx) => {
        if (idx > 0) line.appendChild(document.createTextNode(" · "));
        line.appendChild(document.createTextNode(c.text));
        if (c.userConfirmed) {
          line.appendChild(el("span", { className: "tag tag-inline", text: "你确认过" }));
        }
      });
      if (!this.constraintsExpanded && g.constraintsOverflowCount > 0) {
        line.appendChild(document.createTextNode(" · "));
        line.appendChild(
          el("button", {
            type: "button",
            className: "link-btn",
            text: `还有 ${g.constraintsOverflowCount} 条`,
            focusKey: "goal:cons-more",
            onClick: () => {
              this.constraintsExpanded = true;
              this.rerender();
            },
          }),
        );
      }
      section.appendChild(line);
    }

    if (g.acceptance.length > 0) {
      const listToShow = this.acceptanceExpanded ? g.acceptance : g.acceptanceCollapsedList;
      const accWrap = el("div", { className: "goal-acceptance" });
      accWrap.appendChild(el("span", { className: "meta-prefix", text: "验收：" }));
      const accList = el("div", { className: "acceptance-list" });
      listToShow.forEach((item, idx) => {
        const key = `${item.id}:${item.text}`;
        const hasEvidence = item.evidence.length > 0;
        const isEvidenceOpen = this.acceptanceEvidenceOpen.has(key);
        const itemRow = el("div", { className: "acceptance-item" });

        if (hasEvidence) {
          const btn = el(
            "button",
            {
              type: "button",
              className: "acceptance-btn",
              title: item.evidence,
              ariaExpanded: String(isEvidenceOpen),
              focusKey: `goal:acc:${item.id}:${idx}`,
              onClick: () => {
                if (isEvidenceOpen) this.acceptanceEvidenceOpen.delete(key);
                else this.acceptanceEvidenceOpen.add(key);
                this.rerender();
              },
            },
            statusGlyph(item.status, item.statusLabel),
            el("span", { className: "acceptance-text", text: item.text }),
            item.userConfirmed ? el("span", { className: "tag", text: "你确认过" }) : null,
          );
          itemRow.appendChild(btn);
          if (isEvidenceOpen) {
            itemRow.appendChild(el("div", { className: "muted-text acceptance-evidence", text: item.evidence }));
          }
        } else {
          itemRow.appendChild(
            el(
              "div",
              { className: "acceptance-static" },
              statusGlyph(item.status, item.statusLabel),
              el("span", { className: "acceptance-text", text: item.text }),
              item.userConfirmed ? el("span", { className: "tag", text: "你确认过" }) : null,
            ),
          );
        }
        accList.appendChild(itemRow);
      });
      if (!this.acceptanceExpanded && g.acceptanceOverflowTotal !== null) {
        accList.appendChild(
          el("button", {
            type: "button",
            className: "link-btn",
            text: `查看全部 ${g.acceptanceOverflowTotal} 条验收条件`,
            focusKey: "goal:acc-more",
            onClick: () => {
              this.acceptanceExpanded = true;
              this.rerender();
            },
          }),
        );
      }
      accWrap.appendChild(accList);
      section.appendChild(accWrap);
    }

    if (g.changedTurn !== null) {
      section.appendChild(
        el(
          "div",
          { className: "goal-changed-line muted-text" },
          el("span", { text: `目标在第 ${g.changedTurn} 轮改过 · ` }),
          el("button", {
            type: "button",
            className: "link-btn",
            text: this.goalHistoryExpanded ? "收起变化" : "查看变化",
            focusKey: "goal:history-toggle",
            onClick: () => {
              this.goalHistoryExpanded = !this.goalHistoryExpanded;
              this.rerender();
            },
          }),
        ),
      );
      if (this.goalHistoryExpanded && g.history.length > 0) {
        section.appendChild(
          el(
            "ul",
            { className: "bullet-list goal-history-list muted-text" },
            ...g.history.map((h) => el("li", { text: `第 ${h.replacedTurn} 轮之前：${h.text}` })),
          ),
        );
      }
    }

    return section;
  }

  // ---- Progress Section (7.5) ---------------------------------------------------------------

  private renderProgress(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const p = vm.progress;
    const section = el(
      "section",
      { className: "panel-section" },
      el("h2", { className: "section-title", text: "完成情况" }),
    );
    if (p.skeleton) {
      section.appendChild(this.renderMiniSkeleton());
      return section;
    }
    if (p.emptyText) {
      section.appendChild(el("div", { className: "muted-text", text: p.emptyText }));
      return section;
    }

    const visible = this.progressExpanded ? p.items : p.items.slice(0, 5);
    const list = el("div", { className: "progress-list" });
    for (const item of visible) {
      list.appendChild(
        el(
          "div",
          { className: "progress-item" },
          el(
            "div",
            { className: "progress-main" },
            statusGlyph(item.status, item.statusLabel),
            el("span", { className: "progress-title", text: `${item.title} · ${item.statusLabel}` }),
          ),
          item.evidence ? el("div", { className: "progress-evidence muted-text", text: item.evidence }) : null,
        ),
      );
    }
    if (!this.progressExpanded && p.overflowCount > 0) {
      list.appendChild(
        el("button", {
          type: "button",
          className: "link-btn",
          text: `更早的 ${p.overflowCount} 项`,
          focusKey: "progress:more",
          onClick: () => {
            this.progressExpanded = true;
            this.rerender();
          },
        }),
      );
    }
    section.appendChild(list);
    return section;
  }

  // ---- Activity Section (7.6) ---------------------------------------------------------------

  private renderActivity(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const a = vm.activity;
    const section = el(
      "section",
      { className: "panel-section" },
      el("h2", { className: "section-title", text: "正在进行" }),
    );
    if (a.skeleton) {
      section.appendChild(this.renderMiniSkeleton());
      return section;
    }
    if (a.emptyText) {
      section.appendChild(el("div", { className: "muted-text", text: a.emptyText }));
      return section;
    }

    if (a.liveSinceMs !== null) {
      section.appendChild(
        el("div", {
          className: "activity-primary live-elapsed",
          text: a.primaryText,
          attrs: {
            "data-since-ms": String(a.liveSinceMs),
            "data-prefix": a.livePrefix,
          },
        }),
      );
    } else {
      section.appendChild(
        el("div", {
          className: a.primaryText === "等你的下一条消息" ? "muted-text" : "activity-primary",
          text: a.primaryText,
        }),
      );
    }

    if (a.phases.length > 0) {
      const list = el("div", { className: "phase-list" });
      for (const phase of a.phases) {
        list.appendChild(
          el(
            "div",
            { className: "phase-row" },
            el("span", { className: "phase-dot", ariaHidden: "true" }),
            el("span", { text: phase }),
          ),
        );
      }
      section.appendChild(list);
    }

    if (a.notStartedText) {
      section.appendChild(el("div", { className: "muted-text phase-remaining", text: a.notStartedText }));
    }
    return section;
  }

  // ---- Direction Section (7.7) --------------------------------------------------------------

  private renderDirection(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const d = vm.direction;
    const header = el(
      "div",
      { className: "section-header" },
      el("h2", { className: "section-title", text: "方向判断" }),
      d.stale ? el("span", { className: "tag", text: "基于之前的目标" }) : null,
    );
    const section = el("section", { className: "panel-section" }, header);

    if (d.skeleton) {
      section.appendChild(this.renderMiniSkeleton());
      return section;
    }
    if (d.emptyText) {
      section.appendChild(el("div", { className: "muted-text", text: d.emptyText }));
      return section;
    }

    for (const line of d.notes) {
      section.appendChild(el("div", { className: "direction-line", text: line }));
    }
    for (const line of d.failed) {
      section.appendChild(el("div", { className: "direction-line muted-text", text: line }));
    }
    if (d.partialNote) {
      section.appendChild(el("div", { className: "direction-note muted-text", text: d.partialNote }));
    }
    if (d.differsText) {
      if (d.differsRoundId !== null) {
        section.appendChild(
          el(
            "div",
            { className: "direction-differs" },
            el("span", { text: `${d.differsText} · ` }),
            el("button", {
              type: "button",
              className: "link-btn",
              text: "查看评审",
              focusKey: "direction:review",
              onClick: () => void this.openReviewDetail(d.differsRoundId!),
            }),
          ),
        );
      } else {
        section.appendChild(el("div", { className: "direction-differs muted-text", text: d.differsText }));
      }
    }

    if (d.concerns.length > 0) {
      section.appendChild(el("div", { className: "sub-label", text: "只有一家提出的问题" }));
      section.appendChild(el("ul", { className: "bullet-list" }, ...d.concerns.map((c) => el("li", { text: c }))));
    }
    if (d.blocking.length > 0) {
      section.appendChild(el("div", { className: "sub-label", text: "这一轮还不能算完" }));
      section.appendChild(el("ul", { className: "bullet-list" }, ...d.blocking.map((b) => el("li", { text: b }))));
    }
    if (d.missing.length > 0) {
      section.appendChild(el("div", { className: "sub-label", text: "离目标还差" }));
      section.appendChild(el("ul", { className: "bullet-list" }, ...d.missing.map((m) => el("li", { text: m }))));
    }

    return section;
  }

  // ---- Advice Section (7.8) -----------------------------------------------------------------

  private renderAdvice(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const a = vm.advice;
    const section = el(
      "section",
      { className: "panel-section" },
      el("h2", { className: "section-title", text: "建议下一步" }),
    );

    if (a.skeleton) {
      section.appendChild(this.renderMiniSkeleton());
      return section;
    }

    if (a.emptyText) {
      section.appendChild(el("div", { className: "muted-text", text: a.emptyText }));
    } else {
      for (const item of a.items) {
        section.appendChild(this.renderAdviceItem(item));
      }

      if (a.reworkGroups.length > 0) {
        section.appendChild(el("div", { className: "sub-label rework-heading", text: "处理完之前还不能算做完" }));
        for (const group of a.reworkGroups) {
          section.appendChild(this.renderReworkGroup(group));
        }
      }
    }

    if (a.lastRelay) {
      const relay = a.lastRelay;
      section.appendChild(
        el(
          "div",
          { className: "last-relay muted-text" },
          el("span", { text: `${relay.text} · ` }),
          el("button", {
            type: "button",
            className: "link-btn",
            text: "查看",
            focusKey: "advice:last-relay",
            onClick: () => void this.openReviewDetail(relay.roundId),
          }),
        ),
      );
    }

    return section;
  }

  private renderAdviceItem(item: AdviceItemVM): HTMLElement {
    const lockGroup = `advice:${item.id}`;
    const errKey = `advice:${item.id}`;
    const err = this.actionErrors.get(errKey);
    const previewOpen = this.advicePreviewOpen.has(item.id);

    const actions = el("div", { className: "action-row" });
    if (item.stateText) {
      actions.appendChild(el("span", { className: "advice-state muted-text", text: item.stateText }));
    }
    if (item.showSend) {
      const sendBtn = this.lockedButton(lockGroup, "send", {
        type: "button",
        className: "btn btn-primary btn-sm",
        text: "立即发给 GPT",
        focusKey: `advice:send:${item.id}`,
        onClick: async () => {
          this.actionErrors.delete(errKey);
          const outcome = await this.runLocked(
            lockGroup,
            "send",
            () =>
              this.controller.sendAndCommit(item.preview, true, (token) =>
                this.controller.api.deliver(token, { advice_id: item.id, how: "send" }),
              ),
            true,
          );
          if (outcome && !outcome.ok) {
            this.actionErrors.set(errKey, outcome.message);
            this.rerender();
          }
        },
      });
      actions.appendChild(sendBtn);
    }
    if (item.showDraft) {
      const draftBtn = this.lockedButton(lockGroup, "draft", {
        type: "button",
        className: "btn btn-sm",
        text: "加入草稿",
        focusKey: `advice:draft:${item.id}`,
        onClick: async () => {
          this.actionErrors.delete(errKey);
          const outcome = await this.runLocked(
            lockGroup,
            "draft",
            () =>
              this.controller.sendAndCommit(item.preview, false, (token) =>
                this.controller.api.deliver(token, { advice_id: item.id, how: "draft" }),
              ),
            true,
          );
          if (outcome && !outcome.ok) {
            this.actionErrors.set(errKey, outcome.message);
            this.rerender();
          }
        },
      });
      actions.appendChild(draftBtn);
    }
    actions.appendChild(
      el("button", {
        type: "button",
        className: "link-btn",
        text: "查看发送全文",
        ariaExpanded: String(previewOpen),
        focusKey: `advice:preview:${item.id}`,
        onClick: () => {
          if (previewOpen) this.advicePreviewOpen.delete(item.id);
          else this.advicePreviewOpen.add(item.id);
          this.rerender();
        },
      }),
    );

    return el(
      "div",
      { className: "advice-item" },
      el(
        "div",
        { className: "advice-head" },
        el("span", { className: "advice-text", text: `${item.number}. ${item.text}` }),
        item.stale ? el("span", { className: "tag", text: "基于之前的目标" }) : null,
      ),
      item.doneWhen ? el("div", { className: "advice-meta", text: `做到的标准：${item.doneWhen}` }) : null,
      item.basis ? el("div", { className: "advice-meta", text: `依据：${item.basis}` }) : null,
      item.source ? el("div", { className: "advice-source muted-text", text: item.source }) : null,
      actions,
      err ? el("div", { className: "field-error", text: err }) : null,
      previewOpen ? el("pre", { className: "preview-box", text: item.preview }) : null,
    );
  }

  private renderReworkGroup(group: ReworkGroupVM): HTMLElement {
    const lockGroup = `rework:${group.key}`;
    const errKey = `rework:${group.key}`;
    const err = this.actionErrors.get(errKey);
    const previewOpen = this.reworkPreviewOpen.has(group.key);
    const cachedText = this.reworkPreviewCache.get(group.key);

    const fetchPreviewText = async (): Promise<string | null> => {
      const existing = this.reworkPreviewCache.get(group.key);
      if (existing) return existing;
      const res = await this.controller.withToken((token) =>
        group.roundId !== null
          ? this.controller.api.deliver(token, { round_id: group.roundId, how: "preview" })
          : this.controller.api.deliver(token, { advice_id: group.firstAdviceId, how: "preview" }),
      );
      if (!res.ok) {
        this.actionErrors.set(errKey, res.error.message);
        this.rerender();
        return null;
      }
      const text = res.text ?? "";
      this.reworkPreviewCache.set(group.key, text);
      return text;
    };

    const doSendRework = async (send: boolean, buttonKey: string): Promise<void> => {
      this.actionErrors.delete(errKey);
      const outcome = await this.runLocked(
        lockGroup,
        buttonKey,
        async () => {
          const text = await fetchPreviewText();
          if (!text) return null;
          return this.controller.sendAndCommit(text, send, (token) =>
            group.roundId !== null
              ? this.controller.api.deliver(token, { round_id: group.roundId, how: send ? "send" : "draft" })
              : this.controller.api.deliver(token, { advice_id: group.firstAdviceId, how: send ? "send" : "draft" }),
          );
        },
        true,
      );
      if (outcome && !outcome.ok) {
        this.actionErrors.set(errKey, outcome.message);
        this.rerender();
      }
    };

    const actions = el("div", { className: "action-row" });
    if (group.stateText) {
      actions.appendChild(el("span", { className: "advice-state muted-text", text: group.stateText }));
    }
    if (group.showSend) {
      actions.appendChild(
        this.lockedButton(lockGroup, "send", {
          type: "button",
          className: "btn btn-primary btn-sm",
          text: "立即发给 GPT",
          focusKey: `rework:send:${group.key}`,
          onClick: () => void doSendRework(true, "send"),
        }),
      );
    }
    if (group.showDraft) {
      actions.appendChild(
        this.lockedButton(lockGroup, "draft", {
          type: "button",
          className: "btn btn-sm",
          text: "加入草稿",
          focusKey: `rework:draft:${group.key}`,
          onClick: () => void doSendRework(false, "draft"),
        }),
      );
    }
    const togglePreviewBtn = this.lockedButton(`rework-prev:${group.key}`, "prev", {
      type: "button",
      className: "link-btn",
      text: "查看发送全文",
      ariaExpanded: String(previewOpen),
      focusKey: `rework:preview:${group.key}`,
      onClick: async () => {
        if (previewOpen) {
          this.reworkPreviewOpen.delete(group.key);
          this.rerender();
          return;
        }
        this.actionErrors.delete(errKey);
        const text = await this.runLocked(`rework-prev:${group.key}`, "prev", fetchPreviewText, false);
        if (text) {
          this.reworkPreviewOpen.add(group.key);
          this.rerender();
        }
      },
    });
    actions.appendChild(togglePreviewBtn);

    return el(
      "div",
      { className: "rework-group" },
      group.stale ? el("div", { className: "rework-stale" }, el("span", { className: "tag", text: "基于之前的目标" })) : null,
      el("ul", { className: "bullet-list" }, ...group.texts.map((t) => el("li", { text: t }))),
      actions,
      err ? el("div", { className: "field-error", text: err }) : null,
      previewOpen && cachedText ? el("pre", { className: "preview-box", text: cachedText }) : null,
    );
  }

  // ---- Collapsible: Plans (7.9 & Rework #12, #13) -------------------------------------------

  private renderPlans(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const p = vm.plans;
    const body = el("div", { className: "collapsible-body" });

    if (p.state === "none" && p.emptyText) {
      body.appendChild(el("div", { className: "muted-text", text: p.emptyText }));
    } else if (p.state === "planning") {
      body.appendChild(el("div", { className: "muted-text", text: "各监督方正在各自出方案…" }));
    } else if (p.state === "proposed") {
      if (p.summary) body.appendChild(el("div", { text: p.summary }));
      body.appendChild(el("div", { className: "muted-text", text: "GPT 提出自己的方案后，会在这里逐条对比。" }));
      if (p.proposalRound !== null) {
        body.appendChild(
          el("button", {
            type: "button",
            className: "link-btn",
            text: "查看各家方案",
            focusKey: "plans:proposal",
            onClick: () => void this.openReviewDetail(p.proposalRound!),
          }),
        );
      }
    } else if (p.state === "comparing") {
      if (p.summary) body.appendChild(el("div", { text: p.summary }));
      body.appendChild(el("div", { className: "muted-text", text: "正在对比 GPT 的方案…" }));
    } else if (p.state === "failed" && p.failedText) {
      body.appendChild(el("div", { className: "status-warning", text: p.failedText }));
    } else if (p.state === "compared") {
      p.points.forEach((pt, idx) => {
        body.appendChild(this.renderPlanPoint(pt, idx, p.compareRound, vm.supervisors));
      });
      if (p.compareRound !== null) {
        body.appendChild(
          el(
            "div",
            { className: "action-row" },
            el("button", {
              type: "button",
              className: "link-btn",
              text: "查看完整对比",
              focusKey: "plans:compare",
              onClick: () => void this.openReviewDetail(p.compareRound!),
            }),
          ),
        );
      }
    }

    return this.renderCollapsibleSection("plans", p.title, body);
  }

  private renderPlanPoint(
    pt: PlanPointVM,
    idx: number,
    compareRound: number | null,
    supervisors: Array<{ seat: number; name: string }>,
  ): HTMLElement {
    const isOpen = this.openPlanPoints.has(idx);
    const wrap = el("div", { className: "plan-point" });
    wrap.appendChild(
      el(
        "button",
        {
          type: "button",
          className: "plan-point-btn",
          ariaExpanded: String(isOpen),
          focusKey: `plans:pt:${idx}`,
          onClick: () => {
            if (isOpen) {
              this.openPlanPoints.delete(idx);
            } else {
              this.openPlanPoints.add(idx);
              if (compareRound !== null && !this.compareDetailCache.has(compareRound)) {
                void this.fetchCompareDetail(compareRound);
              }
            }
            this.rerender();
          },
        },
        el("div", { className: "plan-point-q", text: pt.question }),
        el("div", { className: "muted-text", text: `${pt.recommendationLabel}：${pt.recommendation}` }),
      ),
    );

    if (isOpen) {
      const detailBox = el("div", { className: "plan-point-detail" });
      if (pt.reason) {
        detailBox.appendChild(el("div", { className: "muted-text", text: pt.reason }));
      }
      detailBox.appendChild(el("div", { text: `GPT：${pt.gpt}` }));

      if (compareRound !== null) {
        const cached = this.compareDetailCache.get(compareRound);
        const compareErr = this.compareDetailErrors.get(compareRound);
        if (!cached && this.compareDetailLoading.has(compareRound)) {
          detailBox.appendChild(el("div", { className: "muted-text", text: "正在加载各家主张…" }));
        } else if (!cached && compareErr) {
          detailBox.appendChild(el("div", { className: "field-error", text: compareErr }));
          detailBox.appendChild(
            el("button", {
              type: "button",
              className: "link-btn",
              text: "重试",
              focusKey: `plans:retry:${compareRound}:${idx}`,
              onClick: () => void this.fetchCompareDetail(compareRound),
            }),
          );
        } else if (cached?.round?.detail?.compared?.entries) {
          const idSet = new Set(pt.pointIds);
          const entries = cached.round.detail.compared.entries.filter((e) => idSet.has(e.id));
          const sups = cached.supervisors ?? supervisors;
          for (const entry of entries) {
            const origKey = `${compareRound}:${idx}:${entry.id}`;
            const origOpen = this.openPlanOriginals.has(origKey);
            const name = seatName(sups, entry.seat);
            const row = el(
              "div",
              { className: "plan-seat-row" },
              el("span", { text: `${name}：${entry.point?.choice ?? ""}` }),
              entry.point?.why || entry.point?.alternatives
                ? el("button", {
                    type: "button",
                    className: "link-btn",
                    text: "原文",
                    ariaExpanded: String(origOpen),
                    focusKey: `plans:orig:${origKey}`,
                    onClick: () => {
                      if (origOpen) this.openPlanOriginals.delete(origKey);
                      else this.openPlanOriginals.add(origKey);
                      this.rerender();
                    },
                  })
                : null,
            );
            detailBox.appendChild(row);
            if (origOpen) {
              const origBox = el("div", { className: "plan-original muted-text" });
              if (entry.point?.why) origBox.appendChild(el("div", { text: entry.point.why }));
              if (entry.point?.alternatives) {
                origBox.appendChild(el("div", { text: `考虑过的其他做法：${entry.point.alternatives}` }));
              }
              detailBox.appendChild(origBox);
            }
          }
        }
      }
      wrap.appendChild(detailBox);
    }
    return wrap;
  }

  private async fetchCompareDetail(roundId: number): Promise<void> {
    if (this.compareDetailLoading.has(roundId)) return;
    this.compareDetailLoading.add(roundId);
    this.compareDetailErrors.delete(roundId);
    this.rerender();
    const res = await this.controller.withToken((token) => this.controller.api.reviewDetail(token, roundId));
    this.compareDetailLoading.delete(roundId);
    if (res.ok) {
      this.compareDetailCache.set(roundId, res);
    } else {
      this.compareDetailErrors.set(roundId, res.error.message);
    }
    this.rerender();
  }

  // ---- Collapsible: Reviews (7.10, 7.11 & Rework #8, #10, #11, #13, #15) --------------------

  private renderReviews(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const r = vm.reviews;
    const ctx = this.controller.bridge.getContext();
    const nowMs = this.controller.getNowMs();
    const body = el("div", { className: "collapsible-body" });

    const snapshotItems = Array.isArray(this.lastState?.snapshot?.reviews?.items)
      ? this.lastState!.snapshot!.reviews!.items!
      : [];
    const display = this.reviewStore.getDisplayRounds(snapshotItems);
    const rows: ReviewRowVM[] = display.rows.map((item) => formatReviewRow(item, nowMs, ctx.locale, ctx.timeZone));

    if (rows.length === 0 && display.placeholderRoundId === null) {
      body.appendChild(el("div", { className: "muted-text", text: r.emptyText || "还没有评审记录" }));
    } else {
      const list = el("div", { className: "review-list" });
      // Out-of-list deep-link placeholder while loading or if detail fetch failed (#11).
      if (display.placeholderRoundId !== null) {
        const pid = display.placeholderRoundId;
        list.appendChild(this.renderTempPlaceholderRow(pid));
      }
      for (const row of rows) {
        list.appendChild(this.renderReviewRow(row));
      }
      body.appendChild(list);

      if (display.hasMore && display.lastStoreId !== null) {
        const beforeId = display.lastStoreId;
        const moreBtn = this.lockedButton("reviews-more", "more", {
          type: "button",
          className: "link-btn load-more-btn",
          text: "加载更早的",
          focusKey: "review:more",
          onClick: async () => {
            this.actionErrors.delete("reviews-more");
            const res = await this.runLocked(
              "reviews-more",
              "more",
              () => this.controller.withToken((token) => this.controller.api.reviewList(token, beforeId)),
              false,
            );
            if (!res) return;
            if (res.ok) {
              const items = Array.isArray(res.items) ? res.items : [];
              this.reviewStore.appendOlderPage(items, Boolean(res.more));
              this.rerender();
            } else {
              this.actionErrors.set("reviews-more", res.error.message);
              this.rerender();
            }
          },
        });
        body.appendChild(moreBtn);
        const moreErr = this.actionErrors.get("reviews-more");
        if (moreErr) {
          body.appendChild(el("div", { className: "field-error", text: moreErr }));
        }
      }
    }

    return this.renderCollapsibleSection("reviews", r.title, body);
  }

  private renderTempPlaceholderRow(roundId: number): HTMLElement {
    const wrap = el("div", { className: "review-row-wrap", attrs: { "data-round-id": String(roundId) } });
    wrap.appendChild(
      el(
        "button",
        {
          type: "button",
          className: "review-row-btn",
          ariaExpanded: "true",
          focusKey: `review:row:${roundId}`,
          onClick: () => {
            this.reviewStore.closeRow(roundId);
            this.rerender();
          },
        },
        el("div", { className: "review-row-meta" }, el("span", { className: "review-trigger", text: "记录详情" })),
      ),
    );
    wrap.appendChild(this.buildDetailPane(roundId));
    return wrap;
  }

  private renderReviewRow(row: ReviewRowVM): HTMLElement {
    const isOpen = this.reviewStore.isOpen(row.id);
    const wrap = el("div", { className: "review-row-wrap", attrs: { "data-round-id": String(row.id) } });

    wrap.appendChild(
      el(
        "button",
        {
          type: "button",
          className: "review-row-btn",
          ariaExpanded: String(isOpen),
          focusKey: `review:row:${row.id}`,
          onClick: () => {
            if (isOpen) {
              this.reviewStore.closeRow(row.id);
              this.rerender();
            } else {
              const needsFetch = this.reviewStore.openRow(row.id, true);
              if (needsFetch || row.status === "running") {
                void this.fetchReviewDetail(row.id);
              } else {
                this.rerender();
              }
            }
          },
        },
        el(
          "div",
          { className: "review-row-meta" },
          row.timeText ? el("span", { className: "muted-text", text: row.timeText }) : null,
          el("span", { className: "review-trigger", text: row.triggerLabel }),
        ),
        el("div", { className: "review-row-summary", text: row.summaryText }),
      ),
    );

    if (isOpen) {
      wrap.appendChild(this.buildDetailPane(row.id));
    }
    return wrap;
  }

  private buildDetailPane(roundId: number): HTMLElement {
    const resynthGroup = `resynth:${roundId}`;
    return renderReviewDetailPane({
      roundId,
      loading: this.reviewStore.isLoading(roundId),
      error: this.reviewStore.getError(roundId),
      data: this.reviewStore.getDetail(roundId),
      openSubdetails: this.reviewStore.getOpenSubdetails(),
      resynthError: this.actionErrors.get(resynthGroup) ?? null,
      resynthLocked: this.busy.isLocked(resynthGroup),
      resynthBusy: this.busy.isActiveButton(resynthGroup, "resynth"),
      onResynthesize: async (rid) => {
        this.actionErrors.delete(resynthGroup);
        const res = await this.runLocked(
          resynthGroup,
          "resynth",
          () =>
            this.controller.withToken(
              (token) => this.controller.api.convene(token, { what: "resynthesize", round_id: rid }),
              { mutates: true },
            ),
          true,
        );
        if (res && !res.ok) {
          this.actionErrors.set(resynthGroup, res.error.message);
          this.rerender();
        }
      },
      onRetryLoad: (rid) => {
        void this.fetchReviewDetail(rid);
      },
    });
  }

  async openReviewDetail(roundId: number): Promise<void> {
    this.openSections.reviews = true;
    const snapshotItems = Array.isArray(this.lastState?.snapshot?.reviews?.items)
      ? this.lastState!.snapshot!.reviews!.items!
      : [];
    const inList = this.reviewStore.hasInRegularList(roundId, snapshotItems);
    const needsFetch = this.reviewStore.openRow(roundId, inList);
    this.reviewStore.setPendingScrollRoundId(roundId);
    if (needsFetch) {
      await this.fetchReviewDetail(roundId);
    } else {
      this.rerender();
    }
  }

  private async fetchReviewDetail(roundId: number): Promise<void> {
    if (this.reviewStore.isLoading(roundId)) return;
    this.reviewStore.beginFetch(roundId);
    this.rerender();

    const res = await this.controller.withToken((token) => this.controller.api.reviewDetail(token, roundId));
    if (!res.ok) {
      this.reviewStore.finishFetchError(roundId, res.error.message);
      this.rerender();
      return;
    }

    const snapshotItems = Array.isArray(this.lastState?.snapshot?.reviews?.items)
      ? this.lastState!.snapshot!.reviews!.items!
      : [];
    const inRegularList = this.reviewStore.hasInRegularList(roundId, snapshotItems);
    this.reviewStore.finishFetchSuccess(roundId, res, inRegularList);
    // Keep scroll target active if this was an out-of-list record that just loaded (#11).
    if (!inRegularList && this.reviewStore.isOpen(roundId)) {
      this.reviewStore.setPendingScrollRoundId(roundId);
    }
    this.rerender();
  }

  // ---- Collapsible: Ask (7.12 & Rework #15, #20) --------------------------------------------

  private renderAsk(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const a = vm.ask;
    const body = el("div", { className: "collapsible-body" });

    if (a.busy && a.question) {
      body.appendChild(el("div", { className: "ask-pending-q", text: a.question }));
    }

    const askLocked = this.busy.isLocked("ask-submit");
    const textarea = el("textarea", {
      className: "textarea-input",
      rows: 2,
      maxLength: 2000,
      placeholder: a.placeholder,
      ariaLabel: "向评审团提问",
      value: this.askDraft,
      focusKey: "ask:input",
      onInput: () => {
        this.askDraft = textarea.value;
        askBtn.disabled = a.busy || askLocked || this.askDraft.trim().length === 0;
      },
    });

    const askBtn = this.lockedButton("ask-submit", "submit", {
      type: "button",
      className: "btn btn-primary btn-sm",
      text: "提问",
      focusKey: "ask:submit",
      disabled: a.busy || this.askDraft.trim().length === 0,
      onClick: async () => {
        const question = this.askDraft.trim();
        if (!question) return;
        this.actionErrors.delete("ask");
        const res = await this.runLocked(
          "ask-submit",
          "submit",
          () => this.controller.withToken((token) => this.controller.api.ask(token, question), { mutates: true }),
          true,
        );
        if (!res) return;
        if (res.ok) {
          // Only clear draft if the user did not start typing a new question while waiting (#15).
          if (shouldClearAskDraft(this.askDraft, question)) {
            this.askDraft = "";
          }
          this.rerender();
        } else {
          this.actionErrors.set("ask", res.error.message);
          this.rerender();
        }
      },
    });

    body.appendChild(textarea);
    body.appendChild(el("div", { className: "action-row" }, askBtn));

    const askErr = this.actionErrors.get("ask");
    if (askErr) {
      body.appendChild(el("div", { className: "field-error", text: askErr }));
    }
    if (a.busy && a.note) {
      body.appendChild(el("div", { className: "muted-text ask-note", text: a.note }));
    } else if (a.status === "failed" && a.note) {
      body.appendChild(el("div", { className: "field-error ask-note", text: a.note }));
    }

    if (a.askedQuestion && (a.mergedAnswer || a.answers.length > 0 || a.failed.length > 0)) {
      const answerBox = el("div", { className: "ask-result" });
      answerBox.appendChild(el("div", { className: "ask-result-q", text: a.askedQuestion }));

      if (a.mergedAnswer) {
        answerBox.appendChild(el("div", { className: "ask-merged-answer", text: a.mergedAnswer }));
        if (a.mergedDifferences.length > 0) {
          answerBox.appendChild(el("div", { className: "sub-label-sm", text: "两家的不同" }));
          answerBox.appendChild(
            el("ul", { className: "bullet-list" }, ...a.mergedDifferences.map((d) => el("li", { text: d }))),
          );
        }
        if (a.mergedCaveats.length > 0) {
          answerBox.appendChild(el("div", { className: "sub-label-sm", text: "要留意" }));
          answerBox.appendChild(
            el("ul", { className: "bullet-list" }, ...a.mergedCaveats.map((c) => el("li", { text: c }))),
          );
        }
      }

      if (a.answers.length > 0) {
        const renderAnswersList = (): HTMLElement =>
          el(
            "div",
            { className: "ask-answers-list" },
            ...a.answers.map((ans) =>
              el(
                "div",
                { className: "ask-seat-answer" },
                el("div", { className: "ask-seat-name", text: ans.name }),
                el("div", { text: ans.answer }),
                ans.caveats.length > 0
                  ? el("ul", { className: "bullet-list muted-text" }, ...ans.caveats.map((c) => el("li", { text: c })))
                  : null,
              ),
            ),
          );

        if (a.collapseAnswers) {
          const det = el(
            "details",
            { className: "sub-details" },
            el("summary", { text: "各家原话", focusKey: "ask:originals" }),
            renderAnswersList(),
          );
          det.open = this.askOriginalsOpen;
          det.addEventListener("toggle", () => {
            this.askOriginalsOpen = det.open;
          });
          answerBox.appendChild(det);
        } else {
          answerBox.appendChild(renderAnswersList());
        }
      }

      for (const failLine of a.failed) {
        answerBox.appendChild(el("div", { className: "muted-text", text: failLine }));
      }
      body.appendChild(answerBox);
    }

    return this.renderCollapsibleSection("ask", a.title, body);
  }

  // ---- Collapsible: Usage (7.13) ------------------------------------------------------------

  private renderUsage(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const u = vm.usage;
    const body = el(
      "div",
      { className: "collapsible-body" },
      el("div", { className: "usage-summary", text: u.summaryLine }),
      u.seatsLine ? el("div", { className: "usage-seats muted-text", text: u.seatsLine }) : null,
      el("div", { className: "usage-footnote muted-text", text: u.footnote }),
    );
    return this.renderCollapsibleSection("usage", "用量", body);
  }

  // ---- Shared Helpers -----------------------------------------------------------------------

  private renderCollapsibleSection(
    key: keyof PanelRenderer["openSections"],
    title: string,
    body: HTMLElement,
  ): HTMLElement {
    const det = el(
      "details",
      { className: "panel-collapsible" },
      el("summary", {
        className: "collapsible-summary",
        text: title,
        focusKey: `section:${key}`,
      }),
      body,
    );
    det.open = this.openSections[key];
    det.addEventListener("toggle", () => {
      this.openSections[key] = det.open;
    });
    return det;
  }

  private renderMiniSkeleton(): HTMLElement {
    return el(
      "div",
      { className: "skeleton-stack" },
      el("div", { className: "skeleton-bar w-85" }),
      el("div", { className: "skeleton-bar w-60" }),
    );
  }

  private showConveneBanner(text: string, isError: boolean, roundId?: number): void {
    this.clearConveneBanner();
    this.conveneBanner = { text, isError, roundId };
    this.rerender();
    this.conveneBannerTimer = setTimeout(() => {
      this.conveneBannerTimer = null;
      this.conveneBanner = null;
      this.rerender();
    }, 6000);
  }

  private clearConveneBanner(): void {
    if (this.conveneBannerTimer !== null) {
      clearTimeout(this.conveneBannerTimer);
      this.conveneBannerTimer = null;
    }
    this.conveneBanner = null;
  }

  private syncElapsedTimer(): void {
    const hidden = typeof document !== "undefined" && document.visibilityState === "hidden";
    const hasLive = !this.overlayOpen && this.panelHost.querySelector(".live-elapsed") !== null;
    if (hidden || !hasLive) {
      this.stopElapsedTimer();
      return;
    }
    if (this.elapsedTimer !== null) return;
    this.elapsedTimer = setInterval(() => {
      if (document.visibilityState === "hidden" || this.overlayOpen) {
        this.stopElapsedTimer();
        return;
      }
      const nowMs = this.controller.getNowMs();
      const nodes = this.panelHost.querySelectorAll<HTMLElement>(".live-elapsed");
      if (nodes.length === 0) {
        this.stopElapsedTimer();
        return;
      }
      for (const node of nodes) {
        const since = Number(node.getAttribute("data-since-ms"));
        const prefix = node.getAttribute("data-prefix") ?? "";
        if (Number.isFinite(since)) {
          node.textContent = `${prefix} · ${formatElapsed(nowMs - since)}`;
        }
      }
    }, 1000);
  }

  private stopElapsedTimer(): void {
    if (this.elapsedTimer !== null) {
      clearInterval(this.elapsedTimer);
      this.elapsedTimer = null;
    }
  }

  private lockedButton(
    lockGroup: string,
    buttonKey: string,
    props: Parameters<typeof el<"button">>[1],
  ): HTMLButtonElement {
    const btn = el("button", props);
    applyButtonLockState(btn, this.busy.isLocked(lockGroup), this.busy.isActiveButton(lockGroup, buttonKey));
    return btn;
  }

  private async runLocked<T>(
    group: string,
    buttonKey: string,
    fn: () => Promise<T>,
    waitForRefresh: boolean,
  ): Promise<T | undefined> {
    if (!this.busy.tryAcquire(group, buttonKey)) return undefined;
    this.rerender();
    try {
      const result = await fn();
      const succeeded =
        result !== null &&
        result !== undefined &&
        (typeof result !== "object" || !("ok" in (result as Record<string, unknown>)) || Boolean((result as { ok?: unknown }).ok));
      if (waitForRefresh && succeeded) {
        await this.controller.whenRefreshed();
      }
      return result;
    } finally {
      this.busy.release(group);
      this.rerender();
    }
  }
}
