import {
  captureFocus,
  clearChildren,
  el,
  restoreFocus,
  scheduleClampCheck,
  setButtonBusy,
  showConfirmModal,
  statusGlyph,
  verdictDot,
} from "../dom";
import { formatElapsed, seatName } from "../format";
import { HomeView } from "../home/view";
import type { HomeTab } from "../home/viewmodel";
import type { ReviewDetailData, RoundSummary } from "../types";
import type { PanelController, PanelControllerState } from "./controller";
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
  private readonly root: HTMLElement;
  private readonly panelHost: HTMLElement;
  private readonly overlayHost: HTMLElement;
  private readonly controller: PanelController;

  private lastState: PanelControllerState | null = null;
  private elapsedTimer: ReturnType<typeof setInterval> | null = null;

  // UI state preserved across snapshot re-renders (5.2, 7.4).
  private reasonExpanded = false;
  private menuOpen = false;
  private conveneBanner: { text: string; isError: boolean; roundId?: number } | null = null;
  private conveneBannerTimer: ReturnType<typeof setTimeout> | null = null;
  private pauseBackfillChecked = false;
  private readonly actionErrors = new Map<string, string>();
  private readonly busyKeys = new Set<string>();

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

  private extraReviews: RoundSummary[] = [];
  private extraReviewsMore: boolean | null = null;
  private tempTopRound: RoundSummary | null = null;
  private readonly openReviewIds = new Set<number>();
  private readonly reviewDetailCache = new Map<number, ReviewDetailData>();
  private readonly reviewDetailLoading = new Set<number>();
  private readonly reviewDetailErrors = new Map<number, string>();
  private readonly openReviewSubdetails = new Set<string>();
  private pendingScrollToRoundId: number | null = null;

  private askDraft = "";
  private lastRestoredAskRoundId: number | null = null;
  private askOriginalsOpen = false;

  private overlayOpen = false;
  private overlayView: HomeView | null = null;
  private overlayReturnFocus: HTMLElement | null = null;

  private readonly boundDocClick: (e: MouseEvent) => void;
  private readonly boundDocKeyDown: (e: KeyboardEvent) => void;
  private readonly boundVisibility: () => void;

  constructor(root: HTMLElement, controller: PanelController) {
    this.root = root;
    this.controller = controller;
    clearChildren(root);
    this.panelHost = el("div", { className: "panel-host" });
    this.overlayHost = el("div", { className: "panel-overlay", attrs: { hidden: "" } });
    root.appendChild(this.panelHost);
    root.appendChild(this.overlayHost);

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

    // Auto-dismiss manual convene notice once the new snapshot contains that round (7.2).
    if (this.conveneBanner?.roundId && state.snapshot?.reviews?.items) {
      if (state.snapshot.reviews.items.some((r) => r.id === this.conveneBanner?.roundId)) {
        this.clearConveneBanner();
      }
    }

    // Re-fetch any currently expanded review detail whose status is still running (7.11).
    if (state.phase === "ready" && state.snapshot && this.openReviewIds.size > 0) {
      const items = state.snapshot.reviews?.items ?? [];
      for (const roundId of this.openReviewIds) {
        const row = items.find((r) => r.id === roundId);
        const cached = this.reviewDetailCache.get(roundId);
        const isRunning = row?.status === "running" || cached?.round?.status === "running";
        if (isRunning && !this.reviewDetailLoading.has(roundId)) {
          void this.fetchReviewDetail(roundId, true);
        }
      }
    }

    // Restore failed ask question into empty input once per round_id (7.12).
    const ask = state.snapshot?.ask;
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

    // Reset extra review list if records were cleared.
    if ((state.snapshot?.reviews?.count ?? 0) === 0 && this.extraReviews.length > 0) {
      this.extraReviews = [];
      this.extraReviewsMore = null;
      this.tempTopRound = null;
    }

    this.rerender();
  }

  rerender(): void {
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

    const savedFocus = captureFocus(this.panelHost);
    const savedScroll = document.scrollingElement ? document.scrollingElement.scrollTop : 0;

    clearChildren(this.panelHost);
    this.panelHost.appendChild(this.renderViewModel(vm));

    if (this.pendingScrollToRoundId !== null) {
      const targetId = this.pendingScrollToRoundId;
      this.pendingScrollToRoundId = null;
      const targetRow = this.panelHost.querySelector<HTMLElement>(`[data-round-id="${targetId}"]`);
      if (targetRow) {
        targetRow.scrollIntoView({ block: "nearest", behavior: "auto" });
      }
    } else if (document.scrollingElement) {
      document.scrollingElement.scrollTop = savedScroll;
    }

    restoreFocus(this.panelHost, savedFocus);
    this.syncElapsedTimer();
  }

  destroy(): void {
    this.stopElapsedTimer();
    this.clearConveneBanner();
    this.closeOverlayInternal(false);
    document.removeEventListener("click", this.boundDocClick);
    document.removeEventListener("keydown", this.boundDocKeyDown);
    document.removeEventListener("visibilitychange", this.boundVisibility);
  }

  // ---- Overlay (7.14) -----------------------------------------------------------------------

  openOverlay(target: OverlayTarget): void {
    this.menuOpen = false;
    this.overlayReturnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    this.overlayOpen = true;
    this.overlayHost.removeAttribute("hidden");
    this.panelHost.setAttribute("aria-hidden", "true");
    clearChildren(this.overlayHost);

    const backBtn = el("button", {
      type: "button",
      className: "overlay-back-btn",
      text: "‹ 返回",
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
    this.panelHost.removeAttribute("aria-hidden");
    if (this.overlayReturnFocus && this.overlayReturnFocus.isConnected) {
      this.overlayReturnFocus.focus();
    }
    this.overlayReturnFocus = null;
    if (refresh) {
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
        const btn = el("button", {
          type: "button",
          className: "btn btn-primary",
          text: act.label,
          onClick: async () => {
            if (act.type === "open_overlay") {
              this.openOverlay(act.overlayTarget ?? "settings");
            } else if (act.type === "start_worker") {
              await this.runBusy("start_worker", btn, () => this.controller.retryStartWorker());
            } else if (act.type === "supervise") {
              this.actionErrors.delete("supervise");
              const res = await this.runBusy("supervise", btn, () =>
                this.controller.withToken((token) => this.controller.api.supervise(token), { mutates: true }),
              );
              if (res && !res.ok) {
                this.actionErrors.set("supervise", res.error.message);
                this.rerender();
              }
            } else if (act.type === "reload") {
              await this.runBusy("reload", btn, () => this.controller.reload());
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
    for (const banner of vm.banners) {
      panel.appendChild(
        el(
          "div",
          { className: "yellow-banner" },
          el("span", { className: "yellow-banner-text", text: banner.text }),
          el("button", {
            type: "button",
            className: "btn btn-sm banner-action-btn",
            text: banner.actionLabel,
            onClick: () => this.openOverlay(banner.overlayTarget),
          }),
        ),
      );
    }

    // Top 3 lines + notices (7.2)
    panel.appendChild(this.renderTop(vm));

    // Pause bar (7.1)
    if (vm.pauseBar) {
      panel.appendChild(this.renderPauseBar(vm.pauseBar.note));
    }

    // Decisions (7.3)
    if (vm.decisions.visible) {
      panel.appendChild(this.renderDecisions(vm));
    }

    // 5 fixed sections (7.4 - 7.8)
    panel.appendChild(this.renderGoal(vm));
    panel.appendChild(this.renderProgress(vm));
    panel.appendChild(this.renderActivity(vm));
    panel.appendChild(this.renderDirection(vm));
    panel.appendChild(this.renderAdvice(vm));

    // 4 collapsible sections (7.9 - 7.13)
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
          const retryBtn = el("button", {
            type: "button",
            className: "btn btn-sm",
            text: "重试检查",
            onClick: async () => {
              this.actionErrors.delete("recheck");
              const res = await this.runBusy("recheck", retryBtn, () =>
                this.controller.withToken((token) => this.controller.api.convene(token, { what: "recheck" }), {
                  mutates: true,
                }),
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
          actions.appendChild(
            el("button", {
              type: "button",
              className: "btn btn-sm",
              text: "打开诊断",
              onClick: () => this.openOverlay("diagnostics"),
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
      attrs: { "data-focus-key": "top:menu-btn" },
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

    const menuItems: Array<{ label: string; danger?: boolean; action: () => void | Promise<void> }> = [
      {
        label: "立即评审",
        action: async () => {
          this.menuOpen = false;
          this.actionErrors.delete("menu");
          this.rerender();
          const res = await this.controller.withToken((token) => this.controller.api.convene(token, {}), {
            mutates: true,
          });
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
        label: paused ? "恢复监督" : "暂停这条对话的监督",
        action: async () => {
          this.menuOpen = false;
          this.actionErrors.delete("menu");
          this.rerender();
          const res = await this.controller.withToken(
            (token) => this.controller.api.pause(token, !paused, false),
            { mutates: true },
          );
          if (!res.ok) {
            this.actionErrors.set("menu", res.error.message);
            this.rerender();
          }
        },
      },
      {
        label: "打开设置",
        action: () => {
          this.menuOpen = false;
          this.openOverlay("settings");
        },
      },
      {
        label: "清除这条对话的记录",
        danger: true,
        action: async () => {
          this.menuOpen = false;
          this.rerender();
          const res = await showConfirmModal({
            message:
              "将删除这条对话的评审记录、任务状态和已记录的决定，删除后无法恢复。对话本身不受影响，监督照常继续。",
            confirmLabel: "确认清除",
            cancelLabel: "取消",
            danger: true,
          });
          if (!res.confirmed) return;
          this.actionErrors.delete("menu");
          const clearRes = await this.controller.withToken(
            (token) => this.controller.api.clearData("thread", token),
            { mutates: true },
          );
          if (!clearRes.ok) {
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
    const resumeBtn = el("button", {
      type: "button",
      className: "btn btn-primary btn-sm",
      text: "恢复监督",
      onClick: async () => {
        this.actionErrors.delete("pause");
        const res = await this.runBusy("pause-resume", resumeBtn, () =>
          this.controller.withToken((token) => this.controller.api.pause(token, false, this.pauseBackfillChecked), {
            mutates: true,
          }),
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
      attrs: { "data-focus-key": "pause:backfill" },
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
          attrs: { "data-focus-key": `dec:expand:${card.id}` },
          onClick: () => {
            this.expandedPendingId = card.id;
            this.rerender();
          },
        },
        el("span", { className: "decision-collapsed-q", text: card.question }),
        card.stale ? el("span", { className: "tag", text: "基于之前的目标" }) : null,
      );
    }

    const preview = this.decisionPreviews.get(card.id);
    if (preview && card.kind !== "goal_change") {
      return this.renderDecisionPreviewCard(card, preview.choice, preview.text);
    }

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
        disabled: card.stale,
        attrs: { "data-focus-key": `dec:opt:${card.id}:${opt.index}` },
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
      const chooseBtn = el("button", {
        type: "button",
        className: "btn btn-primary btn-sm",
        text: "选定",
        disabled: selected === null || selected === undefined,
        onClick: async () => {
          if (selected === null || selected === undefined) return;
          this.actionErrors.delete(`dec:${card.id}`);
          if (card.kind === "goal_change") {
            const res = await this.runBusy(`dec:${card.id}`, chooseBtn, () =>
              this.controller.withToken(
                (token) => this.controller.api.decide(token, { id: card.id, how: "record", choice: selected }),
                { mutates: true },
              ),
            );
            if (res && !res.ok) {
              this.actionErrors.set(`dec:${card.id}`, res.error.message);
              this.rerender();
            }
          } else {
            const res = await this.runBusy(`dec-preview:${card.id}`, chooseBtn, () =>
              this.controller.withToken((token) =>
                this.controller.api.decide(token, { id: card.id, how: "preview", choice: selected }),
              ),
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
          onClick: () => void this.openReviewDetail(card.roundId!),
        }),
      );
    }
    if (!card.stale && card.kind !== "goal_change") {
      const selfBtn = el("button", {
        type: "button",
        className: "link-btn",
        text: "这件事我自己处理",
        onClick: async () => {
          this.actionErrors.delete(`dec:${card.id}`);
          const res = await this.runBusy(`dec-self:${card.id}`, selfBtn, () =>
            this.controller.withToken((token) => this.controller.api.decide(token, { id: card.id, how: "self" }), {
              mutates: true,
            }),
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
    const supportsDraft = this.controller.bridge.supportsDraft;
    const sendBtn = el("button", {
      type: "button",
      className: "btn btn-primary btn-sm",
      text: "立即发给 GPT",
      onClick: async () => {
        this.actionErrors.delete(`dec:${card.id}`);
        const outcome = await this.runBusy(`dec-send:${card.id}`, sendBtn, () =>
          this.controller.sendAndCommit(text, true, (token) =>
            this.controller.api.decide(token, { id: card.id, how: "send", choice }),
          ),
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
      ? el("button", {
          type: "button",
          className: "btn btn-sm",
          text: "加入草稿",
          onClick: async () => {
            this.actionErrors.delete(`dec:${card.id}`);
            const outcome = await this.runBusy(`dec-draft:${card.id}`, draftBtn!, () =>
              this.controller.sendAndCommit(text, false, (token) =>
                this.controller.api.decide(token, { id: card.id, how: "draft", choice }),
              ),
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

    const recordBtn = el("button", {
      type: "button",
      className: "btn btn-sm",
      text: "仅记录，不自动发送",
      onClick: async () => {
        this.actionErrors.delete(`dec:${card.id}`);
        const res = await this.runBusy(`dec-record:${card.id}`, recordBtn, () =>
          this.controller.withToken(
            (token) => this.controller.api.decide(token, { id: card.id, how: "record", choice }),
            { mutates: true },
          ),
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

    const backLink = el("button", {
      type: "button",
      className: "link-btn",
      text: "返回",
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
    const preview = this.decisionPreviews.get(card.id);
    if (preview && card.canSendRecorded) {
      return this.renderDecisionPreviewCard(card, preview.choice, preview.text);
    }

    const isExpanded = this.expandedDecidedIds.has(card.id);
    const wrap = el("div", { className: "decision-decided-wrap" });

    const summaryBtn = el("button", {
      type: "button",
      className: card.followWarning ? "decision-decided-row is-warn" : "decision-decided-row",
      ariaExpanded: String(isExpanded),
      attrs: { "data-focus-key": `dec:decided:${card.id}` },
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
    if (card.canSendRecorded || card.canReopenRecorded) {
      const links = el("div", { className: "inline-links" });
      if (card.canSendRecorded) {
        const sendLink = el("button", {
          type: "button",
          className: "link-btn",
          text: "发送",
          onClick: async () => {
            this.actionErrors.delete(`dec:${card.id}`);
            const choice = card.chosen ?? 0;
            const res = await this.runBusy(`dec-resend:${card.id}`, sendLink, () =>
              this.controller.withToken((token) =>
                this.controller.api.decide(token, { id: card.id, how: "preview", choice }),
              ),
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
        const reopenLink = el("button", {
          type: "button",
          className: "link-btn",
          text: "修改决定",
          onClick: async () => {
            this.actionErrors.delete(`dec:${card.id}`);
            const res = await this.runBusy(`dec-reopen:${card.id}`, reopenLink, () =>
              this.controller.withToken((token) => this.controller.api.decide(token, { id: card.id, how: "reopen" }), {
                mutates: true,
              }),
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
        attrs: { "data-focus-key": "goal:edit-text" },
        onInput: () => {
          this.goalDraft.text = textInput.value;
        },
      });
      const consInput = el("textarea", {
        className: "textarea-input",
        rows: 2,
        value: this.goalDraft.constraints,
        attrs: { "data-focus-key": "goal:edit-constraints" },
        onInput: () => {
          this.goalDraft.constraints = consInput.value;
        },
      });
      const accInput = el("textarea", {
        className: "textarea-input",
        rows: 3,
        value: this.goalDraft.acceptance,
        attrs: { "data-focus-key": "goal:edit-acceptance" },
        onInput: () => {
          this.goalDraft.acceptance = accInput.value;
        },
      });

      const saveBtn = el("button", {
        type: "button",
        className: "btn btn-primary btn-sm",
        text: "保存",
        onClick: async () => {
          this.actionErrors.delete("goal_edit");
          const splitLines = (raw: string): string[] =>
            raw
              .split(/\r?\n/)
              .map((line) => line.trim())
              .filter((line) => line.length > 0);
          const res = await this.runBusy("goal-save", saveBtn, () =>
            this.controller.withToken(
              (token) =>
                this.controller.api.editGoal(token, {
                  goal: this.goalDraft.text.trim(),
                  constraints: splitLines(this.goalDraft.constraints),
                  acceptance: splitLines(this.goalDraft.acceptance),
                }),
              { mutates: true },
            ),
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

      const cancelBtn = el("button", {
        type: "button",
        className: "btn btn-sm",
        text: "取消",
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

    // Goal text (max 3 lines with expand)
    const goalTextEl = el("div", { className: "goal-text", text: g.text });
    const goalToggle = el("button", {
      type: "button",
      className: "link-btn clamp-toggle",
      text: this.goalExpanded ? "收起" : "展开",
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

    // Constraints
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
            onClick: () => {
              this.constraintsExpanded = true;
              this.rerender();
            },
          }),
        );
      }
      section.appendChild(line);
    }

    // Acceptance
    if (g.acceptance.length > 0) {
      const listToShow = this.acceptanceExpanded ? g.acceptance : g.acceptanceCollapsedList;
      const accWrap = el("div", { className: "goal-acceptance" });
      accWrap.appendChild(el("span", { className: "meta-prefix", text: "验收：" }));
      const accList = el("div", { className: "acceptance-list" });
      for (const item of listToShow) {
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
      }
      if (!this.acceptanceExpanded && g.acceptanceOverflowTotal !== null) {
        accList.appendChild(
          el("button", {
            type: "button",
            className: "link-btn",
            text: `查看全部 ${g.acceptanceOverflowTotal} 条验收条件`,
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

    // Goal changed history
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
            onClick: () => void this.openReviewDetail(relay.roundId),
          }),
        ),
      );
    }

    return section;
  }

  private renderAdviceItem(item: AdviceItemVM): HTMLElement {
    const errKey = `advice:${item.id}`;
    const err = this.actionErrors.get(errKey);
    const previewOpen = this.advicePreviewOpen.has(item.id);

    const actions = el("div", { className: "action-row" });
    if (item.stateText) {
      actions.appendChild(el("span", { className: "advice-state muted-text", text: item.stateText }));
    }
    if (item.showSend) {
      const sendBtn = el("button", {
        type: "button",
        className: "btn btn-primary btn-sm",
        text: "立即发给 GPT",
        onClick: async () => {
          this.actionErrors.delete(errKey);
          const outcome = await this.runBusy(`advice-send:${item.id}`, sendBtn, () =>
            this.controller.sendAndCommit(item.preview, true, (token) =>
              this.controller.api.deliver(token, { advice_id: item.id, how: "send" }),
            ),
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
      const draftBtn = el("button", {
        type: "button",
        className: "btn btn-sm",
        text: "加入草稿",
        onClick: async () => {
          this.actionErrors.delete(errKey);
          const outcome = await this.runBusy(`advice-draft:${item.id}`, draftBtn, () =>
            this.controller.sendAndCommit(item.preview, false, (token) =>
              this.controller.api.deliver(token, { advice_id: item.id, how: "draft" }),
            ),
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

    const doSendRework = async (send: boolean, btn: HTMLButtonElement): Promise<void> => {
      this.actionErrors.delete(errKey);
      await this.runBusy(`rework-${send ? "send" : "draft"}:${group.key}`, btn, async () => {
        const text = await fetchPreviewText();
        if (!text) return;
        const outcome = await this.controller.sendAndCommit(text, send, (token) =>
          group.roundId !== null
            ? this.controller.api.deliver(token, { round_id: group.roundId, how: send ? "send" : "draft" })
            : this.controller.api.deliver(token, { advice_id: group.firstAdviceId, how: send ? "send" : "draft" }),
        );
        if (!outcome.ok) {
          this.actionErrors.set(errKey, outcome.message);
          this.rerender();
        }
      });
    };

    const actions = el("div", { className: "action-row" });
    if (group.stateText) {
      actions.appendChild(el("span", { className: "advice-state muted-text", text: group.stateText }));
    }
    if (group.showSend) {
      const sendBtn = el("button", {
        type: "button",
        className: "btn btn-primary btn-sm",
        text: "立即发给 GPT",
        onClick: () => void doSendRework(true, sendBtn),
      });
      actions.appendChild(sendBtn);
    }
    if (group.showDraft) {
      const draftBtn = el("button", {
        type: "button",
        className: "btn btn-sm",
        text: "加入草稿",
        onClick: () => void doSendRework(false, draftBtn),
      });
      actions.appendChild(draftBtn);
    }
    const togglePreviewBtn = el("button", {
      type: "button",
      className: "link-btn",
      text: "查看发送全文",
      ariaExpanded: String(previewOpen),
      onClick: async () => {
        if (previewOpen) {
          this.reworkPreviewOpen.delete(group.key);
          this.rerender();
          return;
        }
        this.actionErrors.delete(errKey);
        const text = await this.runBusy(`rework-prev:${group.key}`, togglePreviewBtn, fetchPreviewText);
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

  // ---- Collapsible: Plans (7.9) -------------------------------------------------------------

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
        if (!cached && this.compareDetailLoading.has(compareRound)) {
          detailBox.appendChild(el("div", { className: "muted-text", text: "正在加载各家主张…" }));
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
    this.rerender();
    const res = await this.controller.withToken((token) => this.controller.api.reviewDetail(token, roundId));
    this.compareDetailLoading.delete(roundId);
    if (res.ok) {
      this.compareDetailCache.set(roundId, res);
    }
    this.rerender();
  }

  // ---- Collapsible: Reviews (7.10 & 7.11) ---------------------------------------------------

  private renderReviews(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const r = vm.reviews;
    const ctx = this.controller.bridge.getContext();
    const nowMs = this.controller.getNowMs();
    const body = el("div", { className: "collapsible-body" });

    // Merge snapshot items + loaded older pages + optional temporary deep-linked record at top.
    const rows: ReviewRowVM[] = [];
    const seen = new Set<number>();

    if (this.tempTopRound && !r.items.some((item) => item.id === this.tempTopRound!.id)) {
      rows.push(formatReviewRow(this.tempTopRound, nowMs, ctx.locale, ctx.timeZone));
      seen.add(this.tempTopRound.id);
    }
    for (const item of r.items) {
      if (!seen.has(item.id)) {
        rows.push(item);
        seen.add(item.id);
      }
    }
    for (const extra of this.extraReviews) {
      if (!seen.has(extra.id)) {
        rows.push(formatReviewRow(extra, nowMs, ctx.locale, ctx.timeZone));
        seen.add(extra.id);
      }
    }

    if (rows.length === 0) {
      body.appendChild(el("div", { className: "muted-text", text: r.emptyText || "还没有评审记录" }));
    } else {
      const list = el("div", { className: "review-list" });
      for (const row of rows) {
        list.appendChild(this.renderReviewRow(row));
      }
      body.appendChild(list);

      const loadedFromStore = rows.length - (this.tempTopRound && !r.items.some((i) => i.id === this.tempTopRound!.id) ? 1 : 0);
      const showMore = this.extraReviewsMore !== null ? this.extraReviewsMore : r.count > loadedFromStore;
      if (showMore) {
        const lastId = rows[rows.length - 1].id;
        const moreBtn = el("button", {
          type: "button",
          className: "link-btn load-more-btn",
          text: "加载更早的",
          onClick: async () => {
            const res = await this.runBusy("reviews-more", moreBtn, () =>
              this.controller.withToken((token) => this.controller.api.reviewList(token, lastId)),
            );
            if (res && res.ok) {
              const items = Array.isArray(res.items) ? res.items : [];
              this.extraReviews = [...this.extraReviews, ...items];
              this.extraReviewsMore = Boolean(res.more);
              this.rerender();
            }
          },
        });
        body.appendChild(moreBtn);
      }
    }

    return this.renderCollapsibleSection("reviews", r.title, body);
  }

  private renderReviewRow(row: ReviewRowVM): HTMLElement {
    const isOpen = this.openReviewIds.has(row.id);
    const wrap = el("div", { className: "review-row-wrap", attrs: { "data-round-id": String(row.id) } });

    wrap.appendChild(
      el(
        "button",
        {
          type: "button",
          className: "review-row-btn",
          ariaExpanded: String(isOpen),
          attrs: { "data-focus-key": `review:row:${row.id}` },
          onClick: () => {
            if (isOpen) {
              this.openReviewIds.delete(row.id);
              // Do not keep running details cached once collapsed (7.11).
              if (this.reviewDetailCache.get(row.id)?.round?.status === "running") {
                this.reviewDetailCache.delete(row.id);
              }
              this.rerender();
            } else {
              this.openReviewIds.add(row.id);
              const cached = this.reviewDetailCache.get(row.id);
              if (!cached || cached.round?.status === "running" || row.status === "running") {
                void this.fetchReviewDetail(row.id, true);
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
      const resynthErrKey = `resynth:${row.id}`;
      wrap.appendChild(
        renderReviewDetailPane({
          roundId: row.id,
          loading: this.reviewDetailLoading.has(row.id),
          error: this.reviewDetailErrors.get(row.id) ?? null,
          data: this.reviewDetailCache.get(row.id),
          openSubdetails: this.openReviewSubdetails,
          resynthError: this.actionErrors.get(resynthErrKey) ?? null,
          onResynthesize: async (rid, btn) => {
            this.actionErrors.delete(resynthErrKey);
            const res = await this.runBusy(resynthErrKey, btn, () =>
              this.controller.withToken(
                (token) => this.controller.api.convene(token, { what: "resynthesize", round_id: rid }),
                { mutates: true },
              ),
            );
            if (res && !res.ok) {
              this.actionErrors.set(resynthErrKey, res.error.message);
              this.rerender();
            }
          },
        }),
      );
    }
    return wrap;
  }

  async openReviewDetail(roundId: number): Promise<void> {
    this.openSections.reviews = true;
    this.openReviewIds.add(roundId);
    this.pendingScrollToRoundId = roundId;
    await this.fetchReviewDetail(roundId, true);
  }

  private async fetchReviewDetail(roundId: number, force = false): Promise<void> {
    if (!force && this.reviewDetailCache.has(roundId)) {
      this.rerender();
      return;
    }
    if (this.reviewDetailLoading.has(roundId)) return;
    this.reviewDetailLoading.add(roundId);
    this.reviewDetailErrors.delete(roundId);
    this.rerender();

    const res = await this.controller.withToken((token) => this.controller.api.reviewDetail(token, roundId));
    this.reviewDetailLoading.delete(roundId);
    if (!res.ok) {
      this.reviewDetailErrors.set(roundId, res.error.message);
      this.rerender();
      return;
    }
    this.reviewDetailCache.set(roundId, res);

    // If this round is not in the current list, show it temporarily at the top (7.11).
    const snapshotItems = this.lastState?.snapshot?.reviews?.items ?? [];
    const inList =
      snapshotItems.some((r) => r.id === roundId) || this.extraReviews.some((r) => r.id === roundId);
    if (!inList && res.round) {
      this.tempTopRound = res.round;
    }
    this.rerender();
  }

  // ---- Collapsible: Ask (7.12) --------------------------------------------------------------

  private renderAsk(vm: Extract<PanelViewModel, { kind: "panel" }>): HTMLElement {
    const a = vm.ask;
    const body = el("div", { className: "collapsible-body" });

    if (a.busy && a.question) {
      body.appendChild(el("div", { className: "ask-pending-q", text: a.question }));
    }

    const textarea = el("textarea", {
      className: "textarea-input",
      rows: 2,
      maxLength: 2000,
      placeholder: a.placeholder,
      value: this.askDraft,
      attrs: { "data-focus-key": "ask:input" },
      onInput: () => {
        this.askDraft = textarea.value;
        askBtn.disabled = a.busy || this.askDraft.trim().length === 0;
      },
    });

    const askBtn = el("button", {
      type: "button",
      className: "btn btn-primary btn-sm",
      text: "提问",
      disabled: a.busy || this.askDraft.trim().length === 0,
      onClick: async () => {
        const question = this.askDraft.trim();
        if (!question) return;
        this.actionErrors.delete("ask");
        const res = await this.runBusy("ask-submit", askBtn, () =>
          this.controller.withToken((token) => this.controller.api.ask(token, question), { mutates: true }),
        );
        if (!res) return;
        if (res.ok) {
          this.askDraft = "";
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
            el("summary", { text: "各家原话" }),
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
        attrs: { "data-focus-key": `section:${key}` },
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
    const hasLive = this.panelHost.querySelector(".live-elapsed") !== null;
    if (hidden || !hasLive) {
      this.stopElapsedTimer();
      return;
    }
    if (this.elapsedTimer !== null) return;
    this.elapsedTimer = setInterval(() => {
      if (document.visibilityState === "hidden") {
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

  private async runBusy<T>(key: string, btn: HTMLButtonElement, fn: () => Promise<T>): Promise<T | undefined> {
    if (this.busyKeys.has(key)) return undefined;
    this.busyKeys.add(key);
    setButtonBusy(btn, true);
    try {
      return await fn();
    } finally {
      this.busyKeys.delete(key);
      if (btn.isConnected) setButtonBusy(btn, false);
    }
  }
}
