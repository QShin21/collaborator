import {
  applyButtonLockState,
  clampText,
  clearChildren,
  el,
  fieldError,
  FocusKeeper,
  measureClamps,
  seatMark,
  showConfirmModal,
  statusGlyph,
  svgEl,
  verdictMark,
  type WorkStatus,
} from "../dom";
import { formatElapsed, seatName } from "../format";
import { HomeView } from "../home/view";
import type { HomeTab } from "../home/viewmodel";
import { BusyLock, RenderScheduler, shouldClearAskDraft } from "../render-guard";
import type { ReviewDetailData } from "../types";
import type { PanelController, PanelControllerState } from "./controller";
import { bullets, facts, gptLine, listBlock, remembered, seatLine, seatText, staleTag } from "./parts";
import { ReviewStore } from "./review-cache";
import { renderReviewDetailPane } from "./review-detail";
import { renderTrail } from "./trail";
import {
  buildPanelViewModel,
  formatReviewRow,
  type AdviceItemVM,
  type DecisionCardVM,
  type GoalAcceptanceVM,
  type GoalSectionVM,
  type OverlayTarget,
  type PanelNoticeVM,
  type PanelViewModel,
  type PlanPointVM,
  type ReviewRowVM,
  type ReworkGroupVM,
} from "./viewmodel";

type PanelVM = Extract<PanelViewModel, { kind: "panel" }>;
type DrawerKey = "plans" | "reviews" | "ask" | "usage";

/**
 * One filled button on the page at a time, on the thing to do now. Of those that would be filled,
 * by focus key, this is the one that stays so.
 */
export function leadingButton(keys: string[]): string | undefined {
  for (const kind of ["goal:save", "dec:send:", "pause:resume", "dec:choose:"]) {
    const key = keys.find((k) => k.startsWith(kind));
    if (key) return key;
  }
  return keys[0];
}

/** Where the focus goes when the control that had it is gone: to what says how that turned out. */
export function focusAfter(key: string): string | null {
  const [group, action, ...rest] = key.split(":");
  const id = rest.join(":");
  if (group === "dec") {
    // Not on to the button that sends: a key held down a moment too long would press it.
    const goesOn = ["choose", "back", "resend", "reopen", "expand"].includes(action);
    return `dec:${goesOn ? "question" : "decided"}:${id}`;
  }
  if (group === "advice" || group === "rework") return `${group}:preview:${id}`;
  if (key === "goal:save" || key === "goal:cancel") return "goal:edit-btn";
  if (key === "ask:submit") return "ask:input";
  if (group === "review") return `review:row:${id}`;
  if (key === "fullpage:action") return "top:menu-btn";
  if (key === "pause:resume" || group === "menu") return "top:menu-btn";
  return null;
}

export class PanelRenderer {
  private readonly panelHost: HTMLElement;
  private readonly overlayHost: HTMLElement;
  private readonly controller: PanelController;
  private readonly scheduler: RenderScheduler;
  private readonly busy = new BusyLock();
  private readonly focus: FocusKeeper;
  private readonly reviewStore = new ReviewStore();

  private lastState: PanelControllerState | null = null;
  private elapsedTimer: ReturnType<typeof setInterval> | null = null;
  private widthObserver: ResizeObserver | null = null;

  // UI state preserved across snapshot re-renders (5.2, 7.4).
  private reasonExpanded = false;
  private trailTurn: number | null = null;
  private trailUsed = false;
  private menuOpen = false;
  private conveneBanner: { text: string; isError: boolean; roundId?: number } | null = null;
  private conveneBannerTimer: ReturnType<typeof setTimeout> | null = null;
  private pauseBackfillChecked = false;
  private readonly actionErrors = new Map<string, string>();

  private expandedPendingId: number | null = null;
  private readonly decisionSelections = new Map<number, number>();
  private readonly decisionPreviews = new Map<number, { choice: number; text: string }>();
  private readonly expandedDecidedIds = new Set<number>();
  /** What was settled here since the last turn stays where it was, so that the outcome is seen. */
  private readonly settledHere = new Set<number>();
  private settledTurn: number | null = null;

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

  private readonly openSections: Record<DrawerKey, boolean> = {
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
  private readonly openAskFolds = new Set<string>();

  /** How far down the page was once the review just asked for had been brought up. */
  private openedAt: number | null = null;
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

    this.focus = new FocusKeeper(this.panelHost, focusAfter);
    this.scheduler = new RenderScheduler(() => this.renderNow());
    if (typeof ResizeObserver === "function") {
      // A frame later: what it shows or hides changes the height that is being observed, and doing
      // that right here is an error to the browser.
      this.widthObserver = new ResizeObserver(() => requestAnimationFrame(() => measureClamps(this.panelHost)));
      this.widthObserver.observe(this.panelHost);
    }

    this.boundCompStart = () => this.scheduler.beginComposition();
    this.boundCompEnd = () => this.scheduler.endComposition();
    this.panelHost.addEventListener("compositionstart", this.boundCompStart);
    this.panelHost.addEventListener("compositionend", this.boundCompEnd);
    this.scheduler.watchPresses(this.panelHost);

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

    const turn = snap?.top?.turn ?? null;
    if (snap && turn !== this.settledTurn) {
      this.settledTurn = turn;
      this.settledHere.clear();
    }

    // The tick counts for this pause only.
    if (snap && snap.scope !== "paused") this.pauseBackfillChecked = false;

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
      supportsDraft: this.controller.bridge.supportsDraft,
    });

    if (!this.overlayOpen) this.focus.capture();
    const savedScroll = !this.overlayOpen && document.scrollingElement ? document.scrollingElement.scrollTop : 0;

    clearChildren(this.panelHost);
    this.panelHost.appendChild(this.renderViewModel(vm));
    measureClamps(this.panelHost);

    if (!this.overlayOpen) {
      let opened: HTMLElement | null = null;
      const targetId = this.reviewStore.getPendingScrollRoundId();
      if (targetId !== null) {
        const targetRow = this.panelHost.querySelector<HTMLElement>(`[data-round-id="${targetId}"]`);
        if (targetRow) {
          // Only clear pending scroll target once the target row actually exists in DOM (#11).
          // Again once its details are there: until then the page is too short to bring it up. Not
          // if the reader has scrolled on since, and the focus goes along only the first time.
          const loading = this.reviewStore.isLoading(targetId);
          if (!loading) this.reviewStore.clearPendingScrollRoundId();
          const page = document.scrollingElement;
          if (page && this.openedAt !== null && this.openedAt !== savedScroll) page.scrollTop = savedScroll;
          else targetRow.scrollIntoView({ block: "start" });
          if (this.openedAt === null && document.hasFocus()) opened = targetRow.querySelector<HTMLElement>(".row-btn");
          this.openedAt = loading && page ? (this.openedAt ?? page.scrollTop) : null;
        }
      } else if (document.scrollingElement) {
        document.scrollingElement.scrollTop = savedScroll;
      }
      this.scheduler.withProgrammaticFocus(() => {
        this.focus.restore(this.busy.isAnyLocked);
        opened?.focus({ preventScroll: true });
      });
    }

    this.syncElapsedTimer();
  }

  destroy(): void {
    this.stopElapsedTimer();
    this.widthObserver?.disconnect();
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
        { className: "standalone" },
        el("h1", { className: "verdict", text: vm.title }),
        vm.message ? el("p", { className: "standalone-text", text: vm.message }) : null,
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
          card.appendChild(el("p", { className: "muted-text", text: vm.subnote }));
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
    vm.banners.forEach((banner, idx) => {
      panel.appendChild(
        el(
          "div",
          { className: "banner" },
          el("p", { text: banner.text }),
          el("button", {
            type: "button",
            className: "btn btn-sm",
            text: banner.actionLabel,
            focusKey: `banner:${idx}`,
            onClick: () => this.openOverlay(banner.overlayTarget, `banner:${idx}`),
          }),
        ),
      );
    });

    // What the reader wants to know, in the order they want it: is the direction right, is there
    // something for me to settle, what comes next. Then the record to check it against.
    const calls = vm.decisions.items.some((d) => d.isPending || this.settledHere.has(d.id));
    const views = this.renderViews(vm, calls);
    panel.appendChild(this.renderCourse(vm, calls ? null : views));
    if (vm.pauseBar) panel.appendChild(this.renderPauseBar(vm.pauseBar.note));
    if (calls) {
      panel.appendChild(this.renderDecisions(vm));
      if (views) panel.appendChild(el("section", { className: "views-apart" }, views));
    }
    const advice = this.renderAdvice(vm);
    if (advice) panel.appendChild(advice);
    if (vm.decisions.visible && !calls) panel.appendChild(this.renderDecisions(vm));
    panel.appendChild(this.renderLedger(vm));
    panel.appendChild(this.renderDrawers(vm));

    // Settled here, over what was actually drawn: which buttons there are depends on what is open.
    const keyOf = (btn: Element): string => btn.getAttribute("data-focus-key") ?? "";
    const filled = [...panel.querySelectorAll(".btn-primary")];
    const lead = leadingButton(filled.map(keyOf));
    for (const btn of filled) {
      if (keyOf(btn) !== lead) btn.classList.replace("btn-primary", "btn-tint");
    }
    return panel;
  }

  private renderFullSkeleton(): HTMLElement {
    const bars = (...widths: number[]): HTMLElement[] =>
      widths.map((w) => el("div", { className: `skeleton-bar w-${w}` }));
    return el(
      "div",
      { className: "panel-root", ariaLabel: "正在加载" },
      el("div", { className: "course skeleton-stack" }, ...bars(45, 90, 70)),
      el("div", { className: "next skeleton-stack" }, ...bars(35, 85, 60)),
      el("div", { className: "ledger skeleton-stack" }, ...bars(80, 65, 75)),
    );
  }

  // ---- Top Section (7.2) --------------------------------------------------------------------

  private renderCourse(vm: PanelVM, views: HTMLElement | null): HTMLElement {
    const { top } = vm;
    const wrap = el("header", { className: `course course-${top.verdict ?? "none"}` });
    // A single turn is a point, not a course, and the verdict below already says where it lies.
    if (top.trail.length > 1) {
      wrap.appendChild(
        renderTrail({
          points: top.trail,
          selected: this.trailTurn,
          mentionPicking: !this.trailUsed,
          onSelect: (turn) => {
            this.trailTurn = turn;
            this.trailUsed = true;
            this.rerender();
          },
        }),
      );
    }

    wrap.appendChild(
      el(
        "div",
        { className: "verdict-row" },
        el("h1", { className: "verdict", text: top.label }),
        this.renderMenu(top.paused),
      ),
    );

    if (top.basis || top.statusText) {
      wrap.appendChild(
        el(
          "div",
          { className: "verdict-basis" },
          top.basis ? el("span", { text: top.basis }) : null,
          top.statusText
            ? el("span", { className: top.statusWarning ? "status-warning" : undefined, text: top.statusText })
            : null,
        ),
      );
    }

    if (top.reason) {
      const reasonEl = el("p", { className: "verdict-reason", text: top.reason });
      const toggleBtn = el("button", {
        type: "button",
        className: "text-btn",
        focusKey: "top:reason-toggle",
        onClick: () => {
          this.reasonExpanded = !this.reasonExpanded;
          this.rerender();
        },
      });
      clampText(reasonEl, toggleBtn, this.reasonExpanded);
      wrap.appendChild(el("div", { className: "clamped" }, reasonEl, toggleBtn));
    }

    if (this.conveneBanner) {
      wrap.appendChild(
        el("div", {
          className: this.conveneBanner.isError ? "notice notice-error" : "notice",
          role: "status",
          text: this.conveneBanner.text,
        }),
      );
    }
    for (const notice of top.notices) wrap.appendChild(this.renderNotice(notice));
    if (vm.activity.gate) wrap.appendChild(this.renderActivityLine(vm, "notice"));

    const menuErr = fieldError(this.actionErrors.get("menu"));
    if (menuErr) wrap.appendChild(menuErr);

    // Until a reviewer has said something, their names stand here: these get to read the conversation.
    const named = views || this.hasViews(vm) || top.supervisors.length === 0;
    if (views) wrap.appendChild(views);
    if (!named) {
      wrap.appendChild(
        el(
          "div",
          { className: "views-idle" },
          ...top.supervisors.map((s) => el("span", { className: "seat-inline" }, seatMark(s), s.name)),
        ),
      );
    }
    return wrap;
  }

  private renderNotice(notice: PanelNoticeVM): HTMLElement {
    const warns = notice.kind === "check_failed" || notice.kind === "connection" || notice.kind === "hooks";
    const strip = el(
      "div",
      { className: warns ? "notice notice-warn" : "notice" },
      el("p", { text: notice.text }),
    );
    if (!notice.canRetryCheck && !notice.canOpenDiagnostics) return strip;

    const actions = el("div", { className: "action-row" });
    if (notice.canRetryCheck) {
      actions.appendChild(
        this.lockedButton("recheck", "retry", {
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
        }),
      );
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
    const err = fieldError(this.actionErrors.get("recheck"));
    if (err) strip.appendChild(err);
    return strip;
  }

  private hasViews(vm: PanelVM): boolean {
    return vm.direction.notes.length > 0 || vm.direction.failed.length > 0;
  }

  /**
   * What each reviewer makes of the turn (7.7): right under the verdict that stands, or in a section
   * of its own when something for the user to settle comes in between.
   */
  private renderViews(vm: PanelVM, apart: boolean): HTMLElement | null {
    const d = vm.direction;
    const { top } = vm;
    if (!this.hasViews(vm)) return null;

    const views = el("div", { className: "views" });
    const heading = d.differsText ?? (apart ? (d.notes.length + d.failed.length > 1 ? "两家各自的判断" : "监督方的判断") : null);
    if (heading) {
      const roundId = d.differsRoundId;
      views.appendChild(
        el(
          "div",
          { className: "views-head" },
          el("h2", { className: apart ? "section-title" : undefined, text: heading }),
          roundId !== null
            ? el("button", {
                type: "button",
                className: "text-btn",
                text: "查看评审",
                focusKey: "direction:review",
                onClick: () => void this.openReviewDetail(roundId),
              })
            : null,
        ),
      );
    }
    const stale = staleTag(d.stale);
    if (stale) views.appendChild(stale);
    for (const note of d.notes) {
      views.appendChild(
        seatLine(
          note,
          el("span", { className: "seat-verdict" }, verdictMark(note.verdict), note.label),
          // The verdict above already says it in the same words when it is this reviewer's own.
          note.reason && note.reason !== top.reason ? el("div", { className: "seat-line-text", text: note.reason }) : null,
        ),
      );
    }
    for (const failure of d.failed) {
      views.appendChild(seatLine(failure, el("span", { className: "seat-verdict muted-text", text: failure.text })));
    }
    // A reviewer that failed has a line of its own above, which says as much.
    if (d.partialNote && d.failed.length === 0) views.appendChild(el("p", { className: "muted-text", text: d.partialNote }));
    const part = heading ? "h3" : "h2";
    if (d.blocking.length > 0) {
      views.appendChild(el(part, { className: "views-title", text: "这一轮还不能算完" }));
      views.appendChild(bullets(d.blocking));
    }
    if (d.concerns.length > 0) {
      views.appendChild(el(part, { className: "views-title", text: "只有一家提出的问题" }));
      for (const concern of d.concerns) views.appendChild(seatText(concern));
    }
    return views;
  }

  private renderMenu(paused: boolean): HTMLElement {
    const triggerBtn = el("button", {
      type: "button",
      className: "icon-btn menu-trigger",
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

    triggerBtn.appendChild(
      svgEl(
        "svg",
        { viewBox: "0 0 16 16", "aria-hidden": "true" },
        ...["3", "8", "13"].map((cx) => svgEl("circle", { cx, cy: "8", r: "1.4", fill: "currentColor" })),
      ),
    );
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
      className: "btn btn-primary",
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
      { className: "call" },
      el("p", { text: note }),
      el("label", { className: "check-row" }, checkbox, el("span", { text: "同时检查暂停期间的对话" })),
      el("div", { className: "action-row" }, resumeBtn),
      fieldError(err),
    );
  }

  // ---- Decisions Section (7.3) --------------------------------------------------------------

  private renderDecisions(vm: PanelVM): HTMLElement {
    const waiting = vm.decisions.pendingCount;
    const section = el(
      "section",
      { className: waiting > 0 ? "call" : "is-settled" },
      el(
        "h2",
        { className: "section-title" },
        waiting > 0 ? "需要你决定" : "你的决定",
        waiting > 1 ? el("span", { className: "count", text: String(waiting) }) : null,
      ),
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
          className: "decision-later",
          ariaExpanded: "false",
          focusKey: `dec:expand:${card.id}`,
          onClick: () => {
            this.expandedPendingId = card.id;
            this.rerender();
          },
        },
        el("span", { text: card.question }),
        staleTag(card.stale),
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

    const optionsList = el("div", { className: "choices", role: "radiogroup", ariaLabel: card.question });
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
          { className: selected === opt.index ? "choice is-chosen" : "choice" },
          radio,
          el(
            "div",
            { className: "choice-body" },
            el(
              "div",
              { className: "choice-label" },
              opt.label,
              opt.isRecommended ? el("span", { className: "tag tag-pick", text: "推荐" }) : null,
            ),
            opt.cost ? el("div", { className: "choice-note", text: `代价：${opt.cost}` }) : null,
          ),
        ),
      );
    }

    const actions = el("div", { className: "action-row" });
    if (!card.stale) {
      const chooseBtn = this.lockedButton(lockGroup, "choose", {
        type: "button",
        className: "btn btn-primary",
        text: "选定",
        focusKey: `dec:choose:${card.id}`,
        disabled: selected === null || selected === undefined,
        onClick: async () => {
          if (selected === null || selected === undefined) return;
          this.actionErrors.delete(`dec:${card.id}`);
          if (card.kind === "goal_change") {
            this.settledHere.add(card.id);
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

    if (card.roundId !== null) {
      actions.appendChild(
        el("button", {
          type: "button",
          className: "text-btn",
          text: card.viewOriginalsLabel,
          focusKey: `dec:orig:${card.id}`,
          onClick: () => void this.openReviewDetail(card.roundId!),
        }),
      );
    }
    if (!card.stale && card.kind !== "goal_change") {
      const selfBtn = this.lockedButton(lockGroup, "self", {
        type: "button",
        className: "text-btn",
        text: "这件事我自己处理",
        focusKey: `dec:self:${card.id}`,
        onClick: async () => {
          this.settledHere.add(card.id);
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
      actions.appendChild(selfBtn);
    }

    const err = this.actionErrors.get(`dec:${card.id}`);
    return el(
      "div",
      { className: "decision" },
      this.decisionHeading(card, card.question),
      staleTag(card.stale),
      optionsList,
      card.whyLine ? el("p", { className: "decision-why", text: card.whyLine }) : null,
      actions,
      fieldError(err),
    );
  }

  /** Takes the focus when the control that had it has done its work, so that the new content is read out. */
  /** Brings a decision that is open again to the reader: it has moved up to the others that wait. */
  private showDecision(id: number): void {
    this.expandedPendingId = id;
    this.rerender();
    const question = this.panelHost.querySelector<HTMLElement>(`[data-focus-key="dec:question:${id}"]`);
    // The keeper has put it there already, unless the reader went on to something else meanwhile.
    if (document.activeElement !== question) return;
    question?.closest("section")?.scrollIntoView({ block: "start" });
  }

  private decisionHeading(card: DecisionCardVM, text: string): HTMLElement {
    return el("h3", { className: "decision-question", text, tabIndex: -1, focusKey: `dec:question:${card.id}` });
  }

  private renderDecisionPreviewCard(card: DecisionCardVM, choice: number, text: string): HTMLElement {
    const lockGroup = `decision:${card.id}`;
    const supportsDraft = this.controller.bridge.supportsDraft;

    const sendBtn = this.lockedButton(lockGroup, "send", {
      type: "button",
      className: "btn btn-primary",
      text: "立即发给 GPT",
      focusKey: `dec:send:${card.id}`,
      onClick: async () => {
        if (card.isPending) this.settledHere.add(card.id);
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
          className: "btn",
          text: "加入草稿",
          focusKey: `dec:draft:${card.id}`,
          onClick: async () => {
            if (card.isPending) this.settledHere.add(card.id);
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
      className: "btn",
      text: "仅记录，不自动发送",
      focusKey: `dec:record:${card.id}`,
      onClick: async () => {
        if (card.isPending) this.settledHere.add(card.id);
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
      className: "text-btn",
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
      { className: "decision" },
      this.decisionHeading(card, "将要发给 GPT 的话"),
      el("pre", { className: "preview-box", text }),
      el("div", { className: "action-row" }, sendBtn, draftBtn, recordBtn, backLink),
      fieldError(err),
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
    const wrap = el("div", { className: "settled" });
    wrap.appendChild(
      el(
        "button",
        {
          type: "button",
          className: "settled-btn",
          ariaExpanded: String(isExpanded),
          focusKey: `dec:decided:${card.id}`,
          onClick: () => {
            if (isExpanded) this.expandedDecidedIds.delete(card.id);
            else this.expandedDecidedIds.add(card.id);
            this.rerender();
          },
        },
        el("span", { className: "settled-choice", text: card.decidedText }),
        card.outcomeText
          ? el("span", { className: card.followWarning ? "status-warning" : "muted-text", text: card.outcomeText })
          : null,
        staleTag(card.stale),
      ),
    );
    if (!card.stale && (card.canSendRecorded || card.canReopenRecorded)) {
      const links = el("div", { className: "action-row" });
      if (card.canSendRecorded) {
        const sendLink = this.lockedButton(lockGroup, "resend", {
          type: "button",
          className: "btn btn-sm",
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
          className: "text-btn",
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
            } else if (res) {
              this.showDecision(card.id);
            }
          },
        });
        links.appendChild(reopenLink);
      }
      wrap.appendChild(links);
    }

    if (isExpanded) {
      wrap.appendChild(
        el(
          "div",
          { className: "settled-detail" },
          el("p", { text: card.question }),
          el(
            "ul",
            { className: "bullet-list" },
            ...card.options.map((opt) =>
              el(
                "li",
                null,
                opt.label,
                card.chosen === opt.index ? el("span", { className: "tag", text: "已选" }) : null,
                opt.cost ? el("div", { className: "choice-note", text: `代价：${opt.cost}` }) : null,
              ),
            ),
          ),
        ),
      );
    }

    const err = fieldError(this.actionErrors.get(`dec:${card.id}`));
    if (err) wrap.appendChild(err);
    return wrap;
  }

  // ---- Ledger: the goal and how far it has come (7.4 to 7.7) --------------------------------

  private renderLedger(vm: PanelVM): HTMLElement {
    const ledger = el("section", { className: "ledger", ariaLabel: "目标和进展" });
    const g = vm.goal;
    if (!this.goalEditing && g.emptyText && g.emptyText === vm.activity.emptyText) {
      // Nothing has begun: one line says it, not one for each row.
      ledger.appendChild(el("p", { className: "ledger-empty", text: g.emptyText }));
      return ledger;
    }

    this.renderGoal(g).forEach((row) => ledger.appendChild(row));
    if (vm.direction.missing.length > 0) {
      ledger.appendChild(this.ledgerRow("离目标还差", bullets(vm.direction.missing)));
    }
    ledger.appendChild(this.renderProgress(vm));
    const activity = this.renderActivity(vm);
    if (activity) ledger.appendChild(activity);
    return ledger;
  }

  private ledgerRow(title: string | HTMLElement, ...body: Array<HTMLElement | null>): HTMLElement {
    return el(
      "div",
      { className: "ledger-row" },
      typeof title === "string" ? el("h2", { className: "ledger-title", text: title }) : title,
      el("div", { className: "ledger-body" }, ...body),
    );
  }

  /** One thing to be done, with how far it has come. */
  private workItem(item: {
    status: WorkStatus;
    statusLabel: string;
    text: string;
    userConfirmed?: boolean;
    evidence?: string;
  }): HTMLElement {
    return el(
      "div",
      { className: "work" },
      statusGlyph(item.status, item.statusLabel),
      el(
        "div",
        { className: "work-body" },
        el("div", null, item.text, item.userConfirmed ? el("span", { className: "tag", text: "你确认过" }) : null),
        el(
          "div",
          { className: item.status === "claimed" ? "work-status is-claimed" : "work-status" },
          // The mark in front has said it already to those who hear the page.
          el("span", { text: item.statusLabel, ariaHidden: "true" }),
          item.evidence ? el("span", { className: "work-reason", text: `：${item.evidence}` }) : null,
        ),
      ),
    );
  }

  // ---- Current Goal (7.4) -------------------------------------------------------------------

  private renderGoal(g: GoalSectionVM): HTMLElement[] {
    if (this.goalEditing) {
      const textInput = el("textarea", {
        className: "textarea-input",
        rows: 3,
        value: this.goalDraft.text,
        focusKey: "goal:edit-text",
        onInput: () => {
          this.goalDraft.text = textInput.value;
        },
      });
      const consInput = el("textarea", {
        className: "textarea-input",
        rows: 3,
        value: this.goalDraft.constraints,
        focusKey: "goal:edit-constraints",
        onInput: () => {
          this.goalDraft.constraints = consInput.value;
        },
      });
      const accInput = el("textarea", {
        className: "textarea-input",
        rows: 4,
        value: this.goalDraft.acceptance,
        focusKey: "goal:edit-acceptance",
        onInput: () => {
          this.goalDraft.acceptance = accInput.value;
        },
      });

      const saveBtn = this.lockedButton("goal-edit", "save", {
        type: "button",
        className: "btn btn-primary",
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
        className: "btn",
        text: "取消",
        focusKey: "goal:cancel",
        onClick: () => {
          this.goalEditing = false;
          this.actionErrors.delete("goal_edit");
          this.rerender();
        },
      });

      const err = this.actionErrors.get("goal_edit");
      return [
        el(
          "div",
          { className: "goal-editor" },
          el("label", { className: "field" }, el("span", { className: "field-label", text: "目标" }), textInput),
          el(
            "label",
            { className: "field" },
            el("span", { className: "field-label", text: "约束（每行一条）" }),
            consInput,
          ),
          el(
            "label",
            { className: "field" },
            el("span", { className: "field-label", text: "验收条件（每行一条）" }),
            accInput,
          ),
          el("div", { className: "action-row" }, saveBtn, cancelBtn),
          fieldError(err),
        ),
      ];
    }

    const editBtn = g.canEdit
      ? el("button", {
          type: "button",
          className: "text-btn",
          text: g.text ? "编辑" : "填写目标",
          ariaLabel: g.text ? "编辑当前目标" : undefined,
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
      : null;

    const heading = el("div", null, el("h2", { className: "ledger-title", text: "当前目标" }), editBtn);
    if (g.skeleton) return [this.ledgerRow(heading, this.renderMiniSkeleton())];
    if (g.emptyText) return [this.ledgerRow(heading, el("p", { className: "muted-text", text: g.emptyText }))];

    const goalTextEl = el("p", { className: "goal-text", text: g.text });
    const goalToggle = el("button", {
      type: "button",
      className: "text-btn",
      focusKey: "goal:toggle",
      onClick: () => {
        this.goalExpanded = !this.goalExpanded;
        this.rerender();
      },
    });
    clampText(goalTextEl, goalToggle, this.goalExpanded);
    const rows = [
      this.ledgerRow(
        heading,
        goalTextEl,
        el(
          "div",
          { className: "goal-tools" },
          goalToggle,
          g.userConfirmed ? el("span", { className: "tag", text: "你确认过" }) : null,
        ),
        ...this.renderGoalHistory(g),
      ),
    ];

    if (g.constraints.length > 0) {
      const visible = this.constraintsExpanded ? g.constraints : g.constraints.slice(0, 3);
      rows.push(
        this.ledgerRow(
          "约束",
          el(
            "ul",
            { className: "bullet-list" },
            ...visible.map((c) =>
              el("li", null, c.text, c.userConfirmed ? el("span", { className: "tag", text: "你确认过" }) : null),
            ),
          ),
          g.constraintsOverflowCount > 0
            ? el("button", {
                type: "button",
                className: "text-btn",
                text: this.constraintsExpanded ? "收起" : `还有 ${g.constraintsOverflowCount} 条`,
                focusKey: "goal:cons-more",
                onClick: () => {
                  this.constraintsExpanded = !this.constraintsExpanded;
                  this.rerender();
                },
              })
            : null,
        ),
      );
    }

    if (g.acceptance.length > 0) {
      const visible = this.acceptanceExpanded ? g.acceptance : g.acceptanceCollapsedList;
      rows.push(
        this.ledgerRow(
          "验收",
          el("div", { className: "work-list" }, ...visible.map((item, idx) => this.renderAcceptance(item, idx))),
          g.acceptanceOverflowTotal !== null
            ? el("button", {
                type: "button",
                className: "text-btn",
                text: this.acceptanceExpanded ? "收起" : `查看全部 ${g.acceptanceOverflowTotal} 条验收条件`,
                focusKey: "goal:acc-more",
                onClick: () => {
                  this.acceptanceExpanded = !this.acceptanceExpanded;
                  this.rerender();
                },
              })
            : null,
        ),
      );
    }
    return rows;
  }

  private renderAcceptance(item: GoalAcceptanceVM, idx: number): HTMLElement {
    const { evidence, ...known } = item;
    if (!evidence) return this.workItem(known);
    const key = `${item.id}:${item.text}`;
    const isOpen = this.acceptanceEvidenceOpen.has(key);
    return el(
      "div",
      null,
      el(
        "button",
        {
          type: "button",
          className: "work-btn",
          title: evidence,
          ariaExpanded: String(isOpen),
          focusKey: `goal:acc:${item.id}:${idx}`,
          onClick: () => {
            if (isOpen) this.acceptanceEvidenceOpen.delete(key);
            else this.acceptanceEvidenceOpen.add(key);
            this.rerender();
          },
        },
        this.workItem(known),
      ),
      isOpen ? el("div", { className: "work-evidence", text: evidence }) : null,
    );
  }

  private renderGoalHistory(g: GoalSectionVM): Array<HTMLElement | null> {
    if (g.changedTurn === null) return [];
    return [
      el(
        "div",
        { className: "goal-changed" },
        el("span", { text: `目标在第 ${g.changedTurn} 轮改过` }),
        el("button", {
          type: "button",
          className: "text-btn",
          text: this.goalHistoryExpanded ? "收起变化" : "查看变化",
          focusKey: "goal:history-toggle",
          onClick: () => {
            this.goalHistoryExpanded = !this.goalHistoryExpanded;
            this.rerender();
          },
        }),
      ),
      this.goalHistoryExpanded && g.history.length > 0
        ? el(
            "ul",
            { className: "bullet-list goal-history" },
            ...g.history.map((h) =>
              el("li", null, el("div", { className: "muted-text", text: `第 ${h.replacedTurn} 轮之前` }), h.text),
            ),
          )
        : null,
    ];
  }

  // ---- Progress (7.5) -----------------------------------------------------------------------

  private renderProgress(vm: PanelVM): HTMLElement {
    const p = vm.progress;
    if (p.skeleton) return this.ledgerRow("完成情况", this.renderMiniSkeleton());
    if (p.emptyText) return this.ledgerRow("完成情况", el("p", { className: "muted-text", text: p.emptyText }));

    const visible = this.progressExpanded ? p.items : p.items.slice(0, 5);
    return this.ledgerRow(
      "完成情况",
      el(
        "div",
        { className: "work-list" },
        ...visible.map((item) => this.workItem({ ...item, text: item.title })),
      ),
      p.overflowCount > 0
        ? el("button", {
            type: "button",
            className: "text-btn",
            text: this.progressExpanded ? "收起" : `更早的 ${p.overflowCount} 项`,
            focusKey: "progress:more",
            onClick: () => {
              this.progressExpanded = !this.progressExpanded;
              this.rerender();
            },
          })
        : null,
    );
  }

  // ---- Activity (7.6) -----------------------------------------------------------------------

  private renderActivityLine(vm: PanelVM, className: string): HTMLElement {
    const a = vm.activity;
    return el(
      "div",
      { className: a.idle ? `${className} muted-text` : className },
      a.sinceMs !== null ? `${a.text}，` : a.text,
      a.sinceMs !== null
        ? el("span", {
            className: "live-elapsed",
            text: a.elapsedText,
            attrs: { "data-since-ms": String(a.sinceMs) },
          })
        : null,
    );
  }

  private renderActivity(vm: PanelVM): HTMLElement | null {
    const a = vm.activity;
    if (a.skeleton) return this.ledgerRow("正在进行", this.renderMiniSkeleton());
    if (a.emptyText) return this.ledgerRow("正在进行", el("p", { className: "muted-text", text: a.emptyText }));
    // What the gate is doing stands at the top, next to the verdict it is waiting for.
    if (a.gate && a.phases.length === 0 && !a.notStartedText) return null;
    return this.ledgerRow(
      "正在进行",
      a.gate ? null : this.renderActivityLine(vm, a.idle ? "activity" : "activity is-live"),
      a.phases.length > 0 ? bullets(a.phases, "bullet-list phases") : null,
      a.notStartedText ? el("p", { className: "muted-text", text: a.notStartedText }) : null,
    );
  }

  // ---- Advice Section (7.8) -----------------------------------------------------------------

  private renderAdvice(vm: PanelVM): HTMLElement | null {
    const a = vm.advice;
    // Before anything has begun the ledger says so; here it would only be said twice.
    const emptyText = a.emptyText === vm.goal.emptyText ? null : a.emptyText;
    const isEmpty = !a.skeleton && a.items.length === 0 && a.reworkGroups.length === 0;
    if (isEmpty && !emptyText && !a.lastRelay) return null;
    const section = el("section", { className: "next" });
    if (a.skeleton) {
      section.appendChild(this.renderMiniSkeleton());
      return section;
    }

    if (emptyText) section.appendChild(el("p", { className: "next-quiet", text: emptyText }));
    if (a.items.length > 0) {
      section.appendChild(el("h2", { className: "section-title", text: "建议下一步" }));
      section.appendChild(el("ol", { className: "advice-list" }, ...a.items.map((item) => this.renderAdviceItem(item))));
    }
    if (a.reworkGroups.length > 0) {
      section.appendChild(el("h2", { className: "section-title", text: "必须先处理，才能算做完" }));
      for (const group of a.reworkGroups) section.appendChild(this.renderReworkGroup(group));
    }

    if (a.lastRelay) {
      const relay = a.lastRelay;
      section.appendChild(
        el(
          "div",
          { className: "last-relay" },
          el("span", { text: relay.turn !== null ? `第 ${relay.turn} 轮${relay.text}` : relay.text }),
          el("button", {
            type: "button",
            className: "text-btn",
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
      actions.appendChild(el("span", { className: "state-text", text: item.stateText }));
    }
    if (item.showSend) {
      const sendBtn = this.lockedButton(lockGroup, "send", {
        type: "button",
        className: "btn btn-primary",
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
        className: "btn",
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
        className: "text-btn",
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
      "li",
      { className: "advice" },
      el(
        "div",
        { className: "advice-text" },
        item.text,
        staleTag(item.stale),
      ),
      facts(["做到的标准", item.doneWhen], ["依据", item.basis]),
      item.source
        ? el("div", { className: "advice-source" }, ...item.seats.map((seat) => seatMark(seat)), item.source)
        : null,
      actions,
      fieldError(err),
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
      actions.appendChild(el("span", { className: "state-text", text: group.stateText }));
    }
    if (group.showSend) {
      actions.appendChild(
        this.lockedButton(lockGroup, "send", {
          type: "button",
          className: "btn btn-primary",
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
          className: "btn",
          text: "加入草稿",
          focusKey: `rework:draft:${group.key}`,
          onClick: () => void doSendRework(false, "draft"),
        }),
      );
    }
    const togglePreviewBtn = this.lockedButton(`rework-prev:${group.key}`, "prev", {
      type: "button",
      className: "text-btn",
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
      { className: "rework" },
      staleTag(group.stale),
      bullets(group.texts),
      actions,
      fieldError(err),
      previewOpen && cachedText ? el("pre", { className: "preview-box", text: cachedText }) : null,
    );
  }

  // ---- Drawers: what is there to look up (7.9, 7.10, 7.12, 7.13) ----------------------------

  private renderDrawers(vm: PanelVM): HTMLElement {
    const drawers: Array<{ key: DrawerKey; title: string; count?: number; busy?: boolean; body: () => HTMLElement }> = [
      { key: "plans", title: "方案对比", busy: vm.plans.busy, body: () => this.renderPlans(vm) },
      { key: "reviews", title: "评审记录", count: vm.reviews.count, busy: vm.reviews.busy, body: () => this.renderReviews(vm) },
      { key: "ask", title: "问评审团", busy: vm.ask.busy, body: () => this.renderAsk(vm) },
      { key: "usage", title: "用量", body: () => this.renderUsage(vm) },
    ];
    const bar = el("div", { className: "drawer-bar" });
    const wrap = el("section", { className: "drawers", ariaLabel: "更多" }, bar);
    for (const drawer of drawers) {
      const isOpen = this.openSections[drawer.key];
      bar.appendChild(
        el(
          "button",
          {
            type: "button",
            className: "drawer-btn",
            ariaExpanded: String(isOpen),
            focusKey: `section:${drawer.key}`,
            onClick: () => {
              this.openSections[drawer.key] = !isOpen;
              this.rerender();
              this.panelHost.querySelector(`[data-drawer="${drawer.key}"]`)?.scrollIntoView({ block: "nearest" });
            },
          },
          drawer.title,
          drawer.count ? el("span", { className: "count", text: String(drawer.count) }) : null,
          drawer.busy ? el("span", { className: "spinner", role: "img", ariaLabel: "进行中" }) : null,
        ),
      );
      if (isOpen) {
        const body = drawer.body();
        body.classList.add("drawer");
        body.dataset.drawer = drawer.key;
        body.insertBefore(el("h2", { className: "section-title", text: drawer.title }), body.firstChild);
        wrap.appendChild(body);
      }
    }
    return wrap;
  }

  // ---- Plans (7.9) --------------------------------------------------------------------------

  private renderPlans(vm: PanelVM): HTMLElement {
    const p = vm.plans;
    const body = el("div", null);
    const say = (text: string, className?: string): void => {
      if (text) body.appendChild(el("p", { className, text }));
    };
    const link = (text: string, focusKey: string, roundId: number | null): void => {
      if (roundId === null) return;
      body.appendChild(
        el(
          "div",
          { className: "action-row" },
          el("button", { type: "button", className: "btn", text, focusKey, onClick: () => void this.openReviewDetail(roundId) }),
        ),
      );
    };
    switch (p.state) {
      case "planning":
        say("各监督方正在各自出方案…", "muted-text");
        break;
      case "proposed":
        say(p.summary);
        say("GPT 提出自己的方案后，会在这里逐条对比。", "muted-text");
        link("查看各家方案", "plans:proposal", p.proposalRound);
        break;
      case "comparing":
        say(p.summary);
        say("正在对比 GPT 的方案…", "muted-text");
        break;
      case "failed":
        say(p.failedText ?? "", "status-warning");
        break;
      case "compared":
        p.points.forEach((pt, idx) => body.appendChild(this.renderPlanPoint(pt, idx, p.compareRound, vm.supervisors)));
        link("查看完整对比", "plans:compare", p.compareRound);
        break;
      default:
        say(p.emptyText ?? "", "muted-text");
    }
    return body;
  }

  private renderPlanPoint(
    pt: PlanPointVM,
    idx: number,
    compareRound: number | null,
    supervisors: Array<{ seat: number; name: string }>,
  ): HTMLElement {
    const isOpen = this.openPlanPoints.has(idx);
    const wrap = el(
      "div",
      { className: "row" },
      el(
        "button",
        {
          type: "button",
          className: "row-btn",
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
        el("span", { className: "row-title", text: pt.question }),
        el(
          "span",
          { className: "row-note" },
          el("span", { className: "muted-text", text: `${pt.recommendationLabel}：` }),
          pt.recommendation,
        ),
      ),
    );
    if (!isOpen) return wrap;

    const detail = el("div", { className: "row-detail" });
    if (pt.reason) detail.appendChild(el("p", { className: "muted-text", text: pt.reason }));
    detail.appendChild(gptLine(pt.gpt));
    wrap.appendChild(detail);
    if (compareRound === null) return wrap;

    const cached = this.compareDetailCache.get(compareRound);
    const compareErr = this.compareDetailErrors.get(compareRound);
    if (!cached && this.compareDetailLoading.has(compareRound)) {
      detail.appendChild(el("p", { className: "muted-text", text: "正在加载各家主张…" }));
    } else if (!cached && compareErr) {
      detail.appendChild(el("div", { className: "field-error", text: compareErr }));
      detail.appendChild(
        el(
          "div",
          { className: "action-row" },
          el("button", {
            type: "button",
            className: "btn btn-sm",
            text: "重试",
            focusKey: `plans:retry:${compareRound}:${idx}`,
            onClick: () => void this.fetchCompareDetail(compareRound),
          }),
        ),
      );
    } else if (cached?.round?.detail?.compared?.entries) {
      const idSet = new Set(pt.pointIds);
      const sups = cached.supervisors ?? supervisors;
      for (const entry of cached.round.detail.compared.entries.filter((e) => idSet.has(e.id))) {
        const origKey = `${compareRound}:${idx}:${entry.id}`;
        const origOpen = this.openPlanOriginals.has(origKey);
        const hasMore = Boolean(entry.point?.why || entry.point?.alternatives);
        detail.appendChild(
          seatLine(
            { seat: entry.seat, name: seatName(sups, entry.seat) },
            hasMore
              ? el("button", {
                  type: "button",
                  className: "text-btn",
                  text: origOpen ? "收起原文" : "原文",
                  ariaExpanded: String(origOpen),
                  focusKey: `plans:orig:${origKey}`,
                  onClick: () => {
                    if (origOpen) this.openPlanOriginals.delete(origKey);
                    else this.openPlanOriginals.add(origKey);
                    this.rerender();
                  },
                })
              : null,
            el("div", { className: "seat-line-text", text: entry.point?.choice ?? "" }),
            origOpen ? facts(["理由", entry.point?.why ?? ""], ["其他做法", entry.point?.alternatives ?? ""]) : null,
          ),
        );
      }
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

  // ---- Reviews (7.10, 7.11 & Rework #8, #10, #11, #13, #15) ---------------------------------

  private renderReviews(vm: PanelVM): HTMLElement {
    const r = vm.reviews;
    const ctx = this.controller.bridge.getContext();
    const nowMs = this.controller.getNowMs();
    const body = el("div", null);

    const snapshotItems = Array.isArray(this.lastState?.snapshot?.reviews?.items)
      ? this.lastState!.snapshot!.reviews!.items!
      : [];
    const display = this.reviewStore.getDisplayRounds(snapshotItems);
    const rows: ReviewRowVM[] = display.rows.map((item) => formatReviewRow(item, nowMs, ctx.locale, ctx.timeZone));

    if (rows.length === 0 && display.placeholderRoundId === null) {
      body.appendChild(el("p", { className: "muted-text", text: r.emptyText || "还没有评审记录" }));
    } else {
      const list = el("div", null);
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
          className: "btn",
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
        body.appendChild(el("div", { className: "action-row" }, moreBtn));
        const moreErr = fieldError(this.actionErrors.get("reviews-more"));
        if (moreErr) body.appendChild(moreErr);
      }
    }

    return body;
  }

  private renderTempPlaceholderRow(roundId: number): HTMLElement {
    const wrap = el("div", { className: "row", attrs: { "data-round-id": String(roundId) } });
    wrap.appendChild(
      el(
        "button",
        {
          type: "button",
          className: "row-btn",
          ariaExpanded: "true",
          focusKey: `review:row:${roundId}`,
          onClick: () => {
            this.reviewStore.closeRow(roundId);
            this.rerender();
          },
        },
        el("span", { className: "row-title", text: "记录详情" }),
      ),
    );
    wrap.appendChild(this.buildDetailPane(roundId, false));
    return wrap;
  }

  private renderReviewRow(row: ReviewRowVM): HTMLElement {
    const isOpen = this.reviewStore.isOpen(row.id);
    const wrap = el("div", { className: "row", attrs: { "data-round-id": String(row.id) } });

    wrap.appendChild(
      el(
        "button",
        {
          type: "button",
          className: "row-btn",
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
          "span",
          { className: "row-title" },
          row.title,
          row.timeText ? el("span", { className: "row-time", text: row.timeText }) : null,
          row.superseded ? el("span", { className: "tag", text: "消息已改写" }) : null,
        ),
        // What is shown below once it has loaded says this in full.
        isOpen && this.reviewStore.getDetail(row.id)
          ? null
          : el("span", { className: row.status === "failed" ? "row-note status-warning" : "row-note", text: row.summaryText }),
      ),
    );

    if (isOpen) {
      wrap.appendChild(this.buildDetailPane(row.id, row.superseded));
    }
    return wrap;
  }

  private buildDetailPane(roundId: number, superseded: boolean): HTMLElement {
    const resynthGroup = `resynth:${roundId}`;
    return renderReviewDetailPane({
      roundId,
      loading: this.reviewStore.isLoading(roundId),
      error: this.reviewStore.getError(roundId),
      data: this.reviewStore.getDetail(roundId),
      superseded,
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
    this.openedAt = null;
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

  // ---- Ask (7.12 & Rework #15, #20) ---------------------------------------------------------

  private renderAsk(vm: PanelVM): HTMLElement {
    const a = vm.ask;
    const body = el("div", null);

    if (a.busy && a.question) {
      body.appendChild(el("p", { className: "ask-question", text: a.question }));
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
      className: "btn",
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

    const askErr = fieldError(this.actionErrors.get("ask"));
    if (askErr) body.appendChild(askErr);
    if (a.busy && a.note) {
      body.appendChild(el("p", { className: "muted-text", role: "status", text: a.note }));
    } else if (a.status === "failed" && a.note) {
      body.appendChild(el("div", { className: "field-error", text: a.note }));
    }

    if (a.askedQuestion && (a.mergedAnswer || a.answers.length > 0 || a.failed.length > 0)) {
      const answers = a.answers.map((ans) =>
        seatLine(
          ans,
          el("div", { className: "seat-line-text", text: ans.answer }),
          ans.caveats.length > 0 ? bullets(ans.caveats, "bullet-list muted-text") : null,
        ),
      );
      body.appendChild(
        el(
          "div",
          { className: "ask-result" },
          el("p", { className: "ask-question", text: a.askedQuestion }),
          a.mergedAnswer ? el("p", { className: "ask-answer", text: a.mergedAnswer }) : null,
          a.mergedAnswer ? listBlock("两家的不同", a.mergedDifferences) : null,
          a.mergedAnswer ? listBlock("要留意", a.mergedCaveats) : null,
          ...(a.collapseAnswers
            ? [
                remembered(
                  this.openAskFolds,
                  "originals",
                  { focusKey: "ask:originals", children: ["各家原话"] },
                  ...answers,
                ),
              ]
            : answers),
          ...a.failed.map((failure) => seatText(failure)),
        ),
      );
    }
    return body;
  }

  // ---- Usage (7.13) -------------------------------------------------------------------------

  private renderUsage(vm: PanelVM): HTMLElement {
    const u = vm.usage;
    return el(
      "div",
      null,
      ...u.meters.map((m) => {
        const gauge = m.used === null ? null : el("div", { className: m.used >= 1 ? "gauge is-full" : "gauge" });
        gauge?.style.setProperty("--used", String(m.used));
        return el(
          "div",
          { className: "meter" },
          el("span", { text: m.label }),
          el("span", { className: "meter-value" }, m.spent, el("span", { className: "muted-text", text: m.cap === null ? "，没有设上限" : ` / ${m.cap}` })),
          gauge,
        );
      }),
      u.seats.length > 0
        ? el(
            "div",
            { className: "usage-seats" },
            ...u.seats.map((s) =>
              el(
                "div",
                { className: "usage-seat" },
                el("span", { className: "seat-inline" }, seatMark(s), s.name),
                el("span", { text: s.tokens }),
                el("span", { text: s.cost }),
              ),
            ),
          )
        : null,
      el("p", { className: "muted-text", text: u.footnote }),
    );
  }

  // ---- Shared Helpers -----------------------------------------------------------------------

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
        if (Number.isFinite(since)) node.textContent = formatElapsed(nowMs - since);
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
