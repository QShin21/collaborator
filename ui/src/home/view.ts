import { captureFocus, clearChildren, copyPlainText, diagDot, el, restoreFocus, setButtonBusy, showConfirmModal } from "../dom";
import type { Bridge } from "../bridge";
import type { SupervisorSettings } from "../types";
import { HomeController, type HomeControllerState } from "./controller";
import {
  buildDiagnosticsVM,
  buildRecentThreadsVM,
  buildSupervisorCardVM,
  canAdvanceSetupStep1,
  chosenSupervisorsForStep2,
  INTENSITY_OPTIONS,
  TAB_LABELS,
  visibleTabs,
  WILL_NOT_READ_ITEMS,
  WILL_NOT_SEND_ITEMS,
  WILL_SEND_ITEMS,
  type HomeTab,
} from "./viewmodel";

export interface HomeViewOptions {
  container: HTMLElement;
  bridge: Bridge;
  standalone: boolean;
  initialTab?: HomeTab;
  initialScrollTarget?: "budget" | "supervisors" | null;
}

export class HomeView {
  readonly controller: HomeController;
  private readonly container: HTMLElement;
  private readonly bridge: Bridge;
  private readonly standalone: boolean;

  private priceTableOpen = false;
  private addingDirMode: "none" | "setup" | "settings" = "none";
  private dirDraft = "";
  private copiedFeedback = false;
  private copiedTimer: ReturnType<typeof setTimeout> | null = null;
  private manualCopyText: string | null = null;
  private readonly busyKeys = new Set<string>();

  constructor(options: HomeViewOptions) {
    this.container = options.container;
    this.bridge = options.bridge;
    this.standalone = options.standalone;
    this.controller = new HomeController({
      bridge: options.bridge,
      standalone: options.standalone,
      initialTab: options.initialTab,
      initialScrollTarget: options.initialScrollTarget,
      onChange: (state) => this.render(state),
    });
  }

  start(opts?: { initialTab?: HomeTab; scrollTarget?: "budget" | "supervisors" | null }): Promise<void> {
    return this.controller.start(opts);
  }

  destroy(): void {
    this.controller.stop();
    if (this.copiedTimer !== null) {
      clearTimeout(this.copiedTimer);
      this.copiedTimer = null;
    }
  }

  private render(state: HomeControllerState): void {
    const savedFocus = captureFocus(this.container);
    const scrollParent = this.container.closest(".overlay-body") ?? document.scrollingElement;
    const savedScroll = scrollParent ? scrollParent.scrollTop : 0;

    clearChildren(this.container);
    const root = el("div", { className: this.standalone ? "home-root home-standalone" : "home-root home-embedded" });

    if (state.loading) {
      root.appendChild(this.renderSkeleton());
      this.container.appendChild(root);
      return;
    }

    const tabs = visibleTabs(state.setupComplete, state.allowDiagnosticsBeforeSetup);
    root.appendChild(this.renderHeader(tabs, state.activeTab, state.savedToastVisible));

    if (state.loadError && state.activeTab !== "diagnostics") {
      root.appendChild(
        el(
          "div",
          { className: "empty-state-block" },
          el("p", { className: "empty-state-text", text: state.loadError }),
          el(
            "div",
            { className: "action-row" },
            el("button", {
              type: "button",
              className: "btn btn-primary",
              text: "重试",
              onClick: () => void this.controller.loadHomeOverview(state.activeTab),
            }),
            el("button", {
              type: "button",
              className: "btn",
              text: "打开诊断",
              onClick: () => this.controller.setTab("diagnostics"),
            }),
          ),
        ),
      );
      this.container.appendChild(root);
      return;
    }

    const body = el("div", { className: "home-body" });
    if (state.activeTab === "setup") {
      body.appendChild(this.renderSetupTab(state));
    } else if (state.activeTab === "settings") {
      body.appendChild(this.renderSettingsTab(state));
    } else if (state.activeTab === "threads") {
      body.appendChild(this.renderThreadsTab(state));
    } else {
      body.appendChild(this.renderDiagnosticsTab(state));
    }
    root.appendChild(body);
    this.container.appendChild(root);

    const anchor = this.controller.consumeScrollTarget();
    if (anchor) {
      const targetEl = root.querySelector<HTMLElement>(`[data-anchor="${anchor}"]`);
      if (targetEl) {
        targetEl.scrollIntoView({ block: "start", behavior: "auto" });
      }
    } else if (scrollParent) {
      scrollParent.scrollTop = savedScroll;
    }
    restoreFocus(this.container, savedFocus);
  }

  private renderSkeleton(): HTMLElement {
    return el(
      "div",
      { className: "skeleton-stack", ariaLabel: "正在加载" },
      el("div", { className: "skeleton-bar w-45" }),
      el("div", { className: "skeleton-bar w-100" }),
      el("div", { className: "skeleton-bar w-80" }),
      el("div", { className: "skeleton-bar w-65" }),
    );
  }

  private renderHeader(tabs: HomeTab[], activeTab: HomeTab, savedToastVisible: boolean): HTMLElement {
    const tabList = el("div", { className: "home-tabs", role: "tablist" });
    tabs.forEach((tab, idx) => {
      const isSelected = tab === activeTab;
      tabList.appendChild(
        el("button", {
          type: "button",
          role: "tab",
          className: isSelected ? "home-tab is-active" : "home-tab",
          text: TAB_LABELS[tab],
          tabIndex: isSelected ? 0 : -1,
          attrs: {
            "aria-selected": String(isSelected),
            "data-focus-key": `tab:${tab}`,
          },
          onClick: () => this.controller.setTab(tab),
          onKeyDown: (e) => {
            if (e.key === "ArrowRight" || e.key === "ArrowLeft") {
              e.preventDefault();
              const nextIdx = e.key === "ArrowRight" ? (idx + 1) % tabs.length : (idx - 1 + tabs.length) % tabs.length;
              const nextTab = tabs[nextIdx];
              this.controller.setTab(nextTab);
              const btn = this.container.querySelector<HTMLElement>(`[data-focus-key="tab:${nextTab}"]`);
              btn?.focus();
            }
          },
        }),
      );
    });

    const toast = el("span", {
      className: savedToastVisible ? "saved-toast is-visible" : "saved-toast",
      text: savedToastVisible ? "已保存" : "",
      ariaLive: "polite",
    });

    return el("div", { className: "home-header" }, tabList, toast);
  }

  // ---- Supervisor Cards (9.1 & 9.5) ---------------------------------------------------------

  private renderSupervisorCards(
    supervisors: SupervisorSettings[],
    state: HomeControllerState,
  ): HTMLElement {
    const list = el("div", { className: "supervisor-list" });
    for (const sup of supervisors) {
      const runtime = state.seatModels[sup.seat];
      const vm = buildSupervisorCardVM(sup, runtime, state.seatCardErrors[sup.seat] ?? null);

      const card = el(
        "div",
        { className: "card supervisor-card" },
        el(
          "div",
          { className: "supervisor-head" },
          el("div", { className: "supervisor-title", text: vm.title }),
          el("div", {
            className: vm.statusIsError ? "supervisor-status is-error" : "supervisor-status",
            text: vm.statusText,
          }),
        ),
        vm.hostLine ? el("div", { className: "supervisor-host muted-text", text: vm.hostLine }) : null,
      );

      if (vm.showOpenKeyButton) {
        const btn = el("button", {
          type: "button",
          className: "btn",
          text: "打开密钥设置窗口",
          onClick: () => void this.runBusyButton(`open-key-${sup.seat}`, btn, () => this.controller.openKeyWindow()),
        });
        card.appendChild(el("div", { className: "action-row" }, btn));
      }

      if (vm.showRetryButtons) {
        const retryBtn = el("button", {
          type: "button",
          className: "btn",
          text: "重新测试",
          onClick: () =>
            void this.runBusyButton(`retry-seat-${sup.seat}`, retryBtn, () =>
              this.controller.probeSeatModels(sup.seat, { force: true, autoRecommend: true }),
            ),
        });
        const editBtn = el("button", {
          type: "button",
          className: "btn",
          text: "修改设置",
          onClick: () => void this.runBusyButton(`edit-seat-${sup.seat}`, editBtn, () => this.controller.openKeyWindow()),
        });
        card.appendChild(el("div", { className: "action-row" }, retryBtn, editBtn));
      }

      if (vm.showModelSelects) {
        card.appendChild(this.renderModelSelect(sup.seat, "fast_model", "快速模型（每轮检查用）", vm.fastModel, vm.modelOptions, vm.modelsLoading));
        card.appendChild(this.renderModelSelect(sup.seat, "strong_model", "强模型（关键节点细看用）", vm.strongModel, vm.modelOptions, vm.modelsLoading));
      }

      if (vm.needsConsent) {
        const isCollapsed = Boolean(state.collapsedConsentSeats[sup.seat]);
        if (isCollapsed) {
          card.appendChild(
            el(
              "div",
              { className: "action-row" },
              el("button", {
                type: "button",
                className: "link-btn",
                text: "展开确认发送范围",
                onClick: () => this.controller.toggleConsentCollapsed(sup.seat, false),
              }),
            ),
          );
        } else {
          const agreeBtn = el("button", {
            type: "button",
            className: "btn btn-primary",
            text: "同意发送到新地址",
            onClick: () =>
              void this.runBusyButton(`consent-${sup.seat}`, agreeBtn, () => this.controller.consentSeat(sup.seat)),
          });
          const skipBtn = el("button", {
            type: "button",
            className: "btn",
            text: "暂不启用",
            onClick: () => this.controller.toggleConsentCollapsed(sup.seat, true),
          });
          card.appendChild(
            el(
              "div",
              { className: "consent-box" },
              el("p", { className: "consent-note", text: "确认之前不会向这个地址发送任何对话。" }),
              el("div", { className: "consent-hosts" }, el("div", { text: `原地址：${vm.oldHostText}` }), el("div", { text: `新地址：${vm.newHostText}` })),
              el("div", { className: "consent-list-title", text: "会发送" }),
              el(
                "ul",
                { className: "bullet-list" },
                ...WILL_SEND_ITEMS.map((item) => el("li", { text: item })),
              ),
              el("div", { className: "action-row" }, agreeBtn, skipBtn),
            ),
          );
        }
      }

      if (vm.cardError) {
        card.appendChild(el("div", { className: "field-error", text: vm.cardError }));
      }
      list.appendChild(card);
    }
    return list;
  }

  private renderModelSelect(
    seat: number,
    field: "fast_model" | "strong_model",
    label: string,
    currentValue: string,
    options: Array<{ id: string; label: string }>,
    loading: boolean,
  ): HTMLElement {
    const select = el("select", {
      className: "select-input",
      attrs: { "data-focus-key": `model:${seat}:${field}` },
      onFocus: () => void this.controller.ensureSeatModelsForDropdown(seat),
      onClick: () => void this.controller.ensureSeatModelsForDropdown(seat),
      onChange: async () => {
        const nextVal = select.value;
        select.disabled = true;
        const ok = await this.controller.saveSupervisorModel(seat, field, nextVal);
        if (!ok && select.isConnected) {
          select.value = currentValue;
          select.disabled = false;
        }
      },
    });

    if (!currentValue) {
      select.appendChild(el("option", { value: "", text: loading ? "正在加载模型列表…" : "请选择模型" }));
    }
    for (const opt of options) {
      const optionEl = el("option", { value: opt.id, text: opt.label });
      if (opt.id === currentValue) optionEl.selected = true;
      select.appendChild(optionEl);
    }
    select.value = currentValue;

    return el("label", { className: "field-block" }, el("span", { className: "field-label", text: label }), select);
  }

  // ---- Setup Wizard (9.2) -------------------------------------------------------------------

  private renderSetupTab(state: HomeControllerState): HTMLElement {
    if (state.setupStep === 4) {
      return this.renderSetupDone(state);
    }
    if (state.setupStep === 2) {
      return this.renderSetupStep2(state);
    }
    if (state.setupStep === 3) {
      return this.renderSetupStep3(state);
    }
    return this.renderSetupStep1(state);
  }

  private renderSetupStep1(state: HomeControllerState): HTMLElement {
    const supervisors = Array.isArray(state.settings?.supervisors) ? state.settings.supervisors : [];
    const canNext = canAdvanceSetupStep1(state.settings);
    const keyBtn = el("button", {
      type: "button",
      className: "btn btn-primary",
      text: "打开密钥设置窗口",
      onClick: () => void this.runBusyButton("setup-open-key", keyBtn, () => this.controller.openKeyWindow()),
    });

    return el(
      "div",
      { className: "wizard-step" },
      el("h2", { className: "section-heading", text: "第 1 步 选谁来监督" }),
      el("p", {
        className: "body-text",
        text: "Collaborator 会请外部模型检查你和 GPT 的对话。配一家或两家都可以：两家能互相印证，一家更省钱。密钥由你自己提供，费用由对应的服务商向你收取。",
      }),
      el("p", {
        className: "body-text",
        text: "点击下方按钮会打开 Collaborator 的 Windows 密钥设置窗口。密钥保存在 Windows 凭据管理器中，无需在聊天里输入。保存后请回到这里继续。",
      }),
      el("div", { className: "action-row" }, keyBtn),
      state.openKeyError ? el("div", { className: "field-error", text: state.openKeyError }) : null,
      supervisors.length > 0 ? this.renderSupervisorCards(supervisors, state) : null,
      el(
        "div",
        { className: "wizard-footer" },
        el("button", {
          type: "button",
          className: "btn btn-primary",
          text: "下一步",
          disabled: !canNext,
          onClick: () => this.controller.setSetupStep(2),
        }),
      ),
    );
  }

  private renderSetupStep2(state: HomeControllerState): HTMLElement {
    const targets = chosenSupervisorsForStep2(state.settings);
    const excludeBlock = this.renderExcludedDirsEditor(
      state.setupExcludedDirs,
      "setup",
      (nextDirs) => this.controller.updateSetupDraft({ excludedDirs: nextDirs }),
      async (dir) => {
        this.controller.updateSetupDraft({
          excludedDirs: state.setupExcludedDirs.filter((d) => d !== dir),
        });
      },
    );

    return el(
      "div",
      { className: "wizard-step" },
      el("h2", { className: "section-heading", text: "第 2 步 确认哪些内容会发出去" }),
      el("p", { className: "body-text", text: "开启后，下面这些内容会发送到你配置的服务地址。" }),
      el("h3", { className: "sub-heading", text: "会发送" }),
      el("ul", { className: "bullet-list" }, ...WILL_SEND_ITEMS.map((item) => el("li", { text: item }))),
      el("h3", { className: "sub-heading", text: "不会主动读取并发送" }),
      el("ul", { className: "bullet-list" }, ...WILL_NOT_READ_ITEMS.map((item) => el("li", { text: item }))),
      el("h3", { className: "sub-heading", text: "不会发送" }),
      el("ul", { className: "bullet-list" }, ...WILL_NOT_SEND_ITEMS.map((item) => el("li", { text: item }))),
      el("p", {
        className: "notice-strip",
        text: "聊天和命令输出中可能含有敏感信息。自动隐藏无法保证识别所有敏感内容。",
      }),
      targets.length > 0
        ? el(
            "div",
            { className: "field-block" },
            el("div", { className: "sub-heading", text: "发往" }),
            el(
              "ul",
              { className: "bullet-list" },
              ...targets.map((t) => el("li", { text: `${t.name}：${t.host}` })),
            ),
          )
        : null,
      el(
        "label",
        { className: "checkbox-row" },
        el("input", {
          type: "checkbox",
          checked: state.setupIncludeExisting,
          attrs: { "data-focus-key": "setup:include-existing" },
          onChange: (e) =>
            this.controller.updateSetupDraft({ includeExisting: (e.target as HTMLInputElement).checked }),
        }),
        el("span", { text: "对已经存在的对话也进行监督（会把它们之前的内容发出去）" }),
      ),
      el(
        "div",
        { className: "field-block" },
        el("div", { className: "sub-heading", text: "排除项目（可选）" }),
        excludeBlock,
        el("p", { className: "muted-text", text: "这些目录下的对话不会被读取，也不会发送。" }),
      ),
      el(
        "label",
        { className: "checkbox-row consent-agree-row" },
        el("input", {
          type: "checkbox",
          checked: state.setupConsentChecked,
          attrs: { "data-focus-key": "setup:consent" },
          onChange: (e) =>
            this.controller.updateSetupDraft({ consentChecked: (e.target as HTMLInputElement).checked }),
        }),
        el("span", { text: "我已了解以上内容，同意发送" }),
      ),
      el(
        "div",
        { className: "wizard-footer" },
        el("button", {
          type: "button",
          className: "btn",
          text: "上一步",
          onClick: () => this.controller.setSetupStep(1),
        }),
        el("button", {
          type: "button",
          className: "btn btn-primary",
          text: "下一步",
          disabled: !state.setupConsentChecked,
          onClick: () => this.controller.setSetupStep(3),
        }),
      ),
    );
  }

  private renderSetupStep3(state: HomeControllerState): HTMLElement {
    const saveBtn = el("button", {
      type: "button",
      className: "btn btn-primary",
      text: "保存并开启监督",
      onClick: () => void this.runBusyButton("setup-submit", saveBtn, () => this.controller.submitSetupStep3()),
    });

    return el(
      "div",
      { className: "wizard-step" },
      el("h2", { className: "section-heading", text: "第 3 步 看多细、花多少、怎么带回" }),
      el(
        "div",
        { className: "field-block" },
        el("div", { className: "sub-heading", text: "监督强度" }),
        el(
          "div",
          { className: "radio-group" },
          ...INTENSITY_OPTIONS.map((opt) =>
            el(
              "label",
              { className: "radio-card" },
              el("input", {
                type: "radio",
                name: "setup-intensity",
                value: opt.value,
                checked: state.setupIntensity === opt.value,
                attrs: { "data-focus-key": `setup:intensity:${opt.value}` },
                onChange: () => this.controller.updateSetupDraft({ intensity: opt.value }),
              }),
              el(
                "div",
                { className: "radio-body" },
                el("div", { className: "radio-title", text: opt.label }),
                el("div", { className: "muted-text", text: opt.description }),
              ),
            ),
          ),
        ),
      ),
      el(
        "label",
        { className: "field-block" },
        el("span", { className: "sub-heading", text: "每日预算" }),
        el("input", {
          type: "text",
          className: "text-input narrow-input",
          value: state.setupDailyBudget,
          placeholder: "不限",
          attrs: { "data-focus-key": "setup:daily-budget", inputmode: "decimal" },
          onInput: (e) => this.controller.updateSetupDraft({ dailyBudget: (e.target as HTMLInputElement).value }),
        }),
        el("span", { className: "muted-text", text: "单位是美元，按各家公开价格估算，和实际账单会有出入。不填表示不限。" }),
      ),
      el(
        "div",
        { className: "field-block" },
        el("div", { className: "sub-heading", text: "把结论带回 GPT" }),
        this.renderToggleRow(
          "自动转达",
          "你发送下一条消息时，Collaborator 会自动把尚未处理的评审意见附给 GPT。你可以在面板里查看转达内容。",
          state.setupAutoRelay,
          "setup:auto-relay",
          (checked) => this.controller.updateSetupDraft({ autoRelay: checked }),
        ),
        this.renderToggleRow(
          "自动把关",
          "发现明确违反要求或未达到验收条件时，让 GPT 继续处理。开启后，每轮结束时可能需要等待评审，并额外消耗 GPT 额度。每个用户回合最多自动返工一次。",
          state.setupAutoGate,
          "setup:auto-gate",
          (checked) => this.controller.updateSetupDraft({ autoGate: checked }),
        ),
      ),
      state.setupStep3Error ? el("div", { className: "field-error", text: state.setupStep3Error }) : null,
      el(
        "div",
        { className: "wizard-footer" },
        el("button", {
          type: "button",
          className: "btn",
          text: "上一步",
          onClick: () => this.controller.setSetupStep(2),
        }),
        saveBtn,
      ),
    );
  }

  private renderSetupDone(state: HomeControllerState): HTMLElement {
    const hooksBlock = el("div", { className: "done-hooks" });
    if (state.setupHooksLoading) {
      hooksBlock.appendChild(el("p", { className: "muted-text", text: "正在检查钩子状态…" }));
    } else if (state.setupHooksHealth) {
      const h = state.setupHooksHealth;
      if (h.ok) {
        const total = h.total ?? 0;
        const trusted = h.trusted ?? 0;
        if (trusted >= total) {
          hooksBlock.appendChild(el("p", { className: "body-text", text: `钩子已信任 ${trusted}/${total}` }));
        } else {
          hooksBlock.appendChild(
            el(
              "div",
              { className: "notice-strip" },
              el("div", { text: `还有 ${total - trusted} 个钩子等待审阅` }),
              el("div", {
                text: "在 ChatGPT 里点击输入框附近的“Review hooks”，或打开“设置 > Hooks”，逐个查看并信任。",
              }),
            ),
          );
        }
      } else if (h.reason) {
        hooksBlock.appendChild(el("p", { className: "muted-text", text: h.reason }));
      }
    }

    return el(
      "div",
      { className: "wizard-step" },
      el("h2", { className: "section-heading", text: "设置已完成。" }),
      hooksBlock,
      el("p", {
        className: "body-text",
        text: "请打开一条在本机运行的对话，在对话里打开 Collaborator 面板。由云端协调的对话暂不支持。",
      }),
      el("p", {
        className: "body-text",
        text: "Collaborator 会随 Windows 登录在后台启动，可以在“设置”里关掉。",
      }),
      el(
        "div",
        { className: "action-row" },
        el("button", {
          type: "button",
          className: "link-btn",
          text: "重新走一遍首次设置",
          onClick: () => this.controller.restartSetupWizard(),
        }),
      ),
    );
  }

  // ---- Settings Tab (9.3) -------------------------------------------------------------------

  private renderSettingsTab(state: HomeControllerState): HTMLElement {
    const s = state.settings;
    if (!s) {
      return el("p", { className: "muted-text", text: "暂无设置数据。" });
    }
    const supervisors = Array.isArray(s.supervisors) ? s.supervisors : [];
    const excludedDirs = Array.isArray(s.excluded_dirs) ? s.excluded_dirs : [];
    const priceTable = Array.isArray(s.price_table) ? s.price_table : [];

    const manageKeyBtn = el("button", {
      type: "button",
      className: "btn",
      text: "管理 API 密钥",
      onClick: () => void this.runBusyButton("settings-open-key", manageKeyBtn, () => this.controller.openKeyWindow()),
    });

    const clearAllBtn = el("button", {
      type: "button",
      className: "btn btn-danger",
      text: "清除全部监督记录",
      onClick: async () => {
        const res = await showConfirmModal({
          message:
            "将删除所有对话的评审记录、任务状态和已记录的决定，删除后无法恢复。ChatGPT 中的原始对话不受影响。设置和 API 密钥会保留，监督照常继续。",
          confirmLabel: "确认清除全部记录",
          cancelLabel: "取消",
          danger: true,
        });
        if (!res.confirmed) return;
        await this.runBusyButton("clear-all", clearAllBtn, () => this.controller.clearAllRecords());
      },
    });

    const priceDetails = el(
      "details",
      { className: "price-details" },
      el("summary", { className: "link-summary", text: "调整估算用的价格" }),
    );
    priceDetails.open = this.priceTableOpen;
    priceDetails.addEventListener("toggle", () => {
      this.priceTableOpen = priceDetails.open;
    });
    if (priceTable.length === 0) {
      priceDetails.appendChild(el("p", { className: "muted-text", text: "选定监督模型后会在这里列出估算价格。" }));
    } else {
      const tableWrap = el("div", { className: "price-table" });
      tableWrap.appendChild(
        el(
          "div",
          { className: "price-row price-head" },
          el("span", { text: "模型" }),
          el("span", { text: "输入价（美元/百万 token）" }),
          el("span", { text: "输出价（美元/百万 token）" }),
        ),
      );
      for (const row of priceTable) {
        const inInput = el("input", {
          type: "text",
          className: "text-input price-input",
          value: String(row.input_per_mtok),
          ariaLabel: `${row.model} 输入价`,
          attrs: { "data-focus-key": `price:${row.model}:in`, inputmode: "decimal" },
        });
        const outInput = el("input", {
          type: "text",
          className: "text-input price-input",
          value: String(row.output_per_mtok),
          ariaLabel: `${row.model} 输出价`,
          attrs: { "data-focus-key": `price:${row.model}:out`, inputmode: "decimal" },
        });
        const commitRow = async (): Promise<void> => {
          if (inInput.value === String(row.input_per_mtok) && outInput.value === String(row.output_per_mtok)) return;
          const ok = await this.controller.savePriceRow(row.model, inInput.value, outInput.value);
          if (!ok && inInput.isConnected && outInput.isConnected) {
            inInput.value = String(row.input_per_mtok);
            outInput.value = String(row.output_per_mtok);
          }
        };
        const onKey = (e: KeyboardEvent): void => {
          if (e.key === "Enter") {
            e.preventDefault();
            void commitRow();
          }
        };
        inInput.addEventListener("blur", () => void commitRow());
        outInput.addEventListener("blur", () => void commitRow());
        inInput.addEventListener("keydown", onKey);
        outInput.addEventListener("keydown", onKey);

        const rowBox = el(
          "div",
          { className: "price-item" },
          el(
            "div",
            { className: "price-row" },
            el("span", { className: "price-model", text: row.model }),
            inInput,
            outInput,
          ),
          row.known === false && row.note ? el("div", { className: "muted-text price-note", text: row.note }) : null,
          state.fieldErrors[`price:${row.model}`]
            ? el("div", { className: "field-error", text: state.fieldErrors[`price:${row.model}`] })
            : null,
        );
        tableWrap.appendChild(rowBox);
      }
      priceDetails.appendChild(tableWrap);
    }

    return el(
      "div",
      { className: "settings-stack" },
      // 1. 监督方
      el(
        "section",
        { className: "settings-group", attrs: { "data-anchor": "supervisors" } },
        el("h2", { className: "section-heading", text: "监督方" }),
        supervisors.length > 0
          ? this.renderSupervisorCards(supervisors, state)
          : el("p", { className: "muted-text", text: "还没有配置监督方。" }),
        el("div", { className: "action-row" }, manageKeyBtn),
        state.openKeyError ? el("div", { className: "field-error", text: state.openKeyError }) : null,
      ),

      // 2. 监督强度
      el(
        "section",
        { className: "settings-group" },
        el("h2", { className: "section-heading", text: "监督强度" }),
        el(
          "div",
          { className: "radio-group" },
          ...INTENSITY_OPTIONS.map((opt) =>
            el(
              "label",
              { className: "radio-card" },
              el("input", {
                type: "radio",
                name: "settings-intensity",
                value: opt.value,
                checked: s.intensity === opt.value,
                attrs: { "data-focus-key": `settings:intensity:${opt.value}` },
                onChange: async (e) => {
                  const ok = await this.controller.saveSetting("intensity", { intensity: opt.value });
                  if (!ok) {
                    (e.target as HTMLInputElement).checked = s.intensity === opt.value;
                  }
                },
              }),
              el(
                "div",
                { className: "radio-body" },
                el("div", { className: "radio-title", text: opt.label }),
                el("div", { className: "muted-text", text: opt.description }),
              ),
            ),
          ),
        ),
        state.fieldErrors["intensity"] ? el("div", { className: "field-error", text: state.fieldErrors["intensity"] }) : null,
      ),

      // 3. 把结论带回 GPT
      el(
        "section",
        { className: "settings-group" },
        el("h2", { className: "section-heading", text: "把结论带回 GPT" }),
        this.renderToggleRow(
          "自动转达",
          "你发送下一条消息时，Collaborator 会自动把尚未处理的评审意见附给 GPT。你可以在面板里查看转达内容。",
          Boolean(s.auto_relay),
          "settings:auto-relay",
          async (checked, input) => {
            const ok = await this.controller.saveSetting("auto_relay", { auto_relay: checked });
            if (!ok) input.checked = Boolean(s.auto_relay);
          },
          state.fieldErrors["auto_relay"],
        ),
        this.renderToggleRow(
          "自动把关",
          "发现明确违反要求或未达到验收条件时，让 GPT 继续处理。开启后，每轮结束时可能需要等待评审，并额外消耗 GPT 额度。每个用户回合最多自动返工一次。",
          Boolean(s.auto_gate),
          "settings:auto-gate",
          async (checked, input) => {
            const ok = await this.controller.saveSetting("auto_gate", { auto_gate: checked });
            if (!ok) input.checked = Boolean(s.auto_gate);
          },
          state.fieldErrors["auto_gate"],
        ),
        this.renderToggleRow(
          "每次自动转达都在聊天中提醒",
          "关闭时，只在一条对话里第一次转达时提醒，之后的转达在面板里查看。",
          Boolean(s.notify_every_relay),
          "settings:notify-every-relay",
          async (checked, input) => {
            const ok = await this.controller.saveSetting("notify_every_relay", { notify_every_relay: checked });
            if (!ok) input.checked = Boolean(s.notify_every_relay);
          },
          state.fieldErrors["notify_every_relay"],
        ),
      ),

      // 4. 预算
      el(
        "section",
        { className: "settings-group", attrs: { "data-anchor": "budget" } },
        el("h2", { className: "section-heading", text: "预算" }),
        this.renderDeferredTextInput(
          "每日上限",
          s.daily_budget_usd != null ? String(s.daily_budget_usd) : "",
          "不限（美元）",
          "settings:daily-budget",
          async (raw) => {
            const val = raw.trim() === "" ? null : raw.trim();
            return this.controller.saveSetting("daily_budget_usd", { daily_budget_usd: val });
          },
          state.fieldErrors["daily_budget_usd"],
        ),
        this.renderDeferredTextInput(
          "每条对话上限",
          s.thread_budget_usd != null ? String(s.thread_budget_usd) : "",
          "不限（美元）",
          "settings:thread-budget",
          async (raw) => {
            const val = raw.trim() === "" ? null : raw.trim();
            return this.controller.saveSetting("thread_budget_usd", { thread_budget_usd: val });
          },
          state.fieldErrors["thread_budget_usd"],
        ),
        el("p", {
          className: "muted-text",
          text: "达到上限后，自动检查和手动评审都会停下，调高上限后继续。本机仍会记录进展。",
        }),
        priceDetails,
      ),

      // 5. 不监督的项目
      el(
        "section",
        { className: "settings-group" },
        el("h2", { className: "section-heading", text: "不监督的项目" }),
        this.renderExcludedDirsEditor(
          excludedDirs,
          "settings",
          async (nextDirs) => {
            await this.controller.saveSetting("excluded_dirs", { excluded_dirs: nextDirs });
          },
          async (dir) => {
            const res = await showConfirmModal({
              message: "之后这个目录下的对话会被监督。之前的内容默认不会补发。",
              checkboxLabel: "同时检查之前的对话",
              checkboxDefault: false,
              confirmLabel: "移除",
              cancelLabel: "取消",
            });
            if (!res.confirmed) return;
            await this.controller.saveSetting("excluded_dirs", {
              excluded_dirs: excludedDirs.filter((d) => d !== dir),
              backfill_excluded: res.checked,
            });
          },
        ),
        state.fieldErrors["excluded_dirs"]
          ? el("div", { className: "field-error", text: state.fieldErrors["excluded_dirs"] })
          : null,
      ),

      // 6. 数据
      el(
        "section",
        { className: "settings-group" },
        el("h2", { className: "section-heading", text: "数据" }),
        this.renderDeferredTextInput(
          "保留天数",
          String(s.retention_days ?? 30),
          "30",
          "settings:retention-days",
          async (raw) => {
            const parsed = Number(raw.trim());
            const val = Number.isInteger(parsed) ? parsed : -1;
            return this.controller.saveSetting("retention_days", { retention_days: val });
          },
          state.fieldErrors["retention_days"],
        ),
        el("div", { className: "action-row" }, clearAllBtn),
        state.fieldErrors["clear_all"] ? el("div", { className: "field-error", text: state.fieldErrors["clear_all"] }) : null,
      ),

      // 7. 后台运行
      el(
        "section",
        { className: "settings-group" },
        el("h2", { className: "section-heading", text: "后台运行" }),
        this.renderToggleRow(
          "随 Windows 登录启动",
          "",
          Boolean(s.autostart),
          "settings:autostart",
          async (checked, input) => {
            const ok = await this.controller.saveSetting("autostart", { autostart: checked });
            if (!ok) input.checked = Boolean(s.autostart);
          },
          state.fieldErrors["autostart"],
        ),
      ),
    );
  }

  private renderToggleRow(
    label: string,
    description: string,
    checked: boolean,
    focusKey: string,
    onToggle: (checked: boolean, input: HTMLInputElement) => void | Promise<void>,
    error?: string,
  ): HTMLElement {
    const input = el("input", {
      type: "checkbox",
      checked,
      attrs: { "data-focus-key": focusKey },
      onChange: () => void onToggle(input.checked, input),
    });
    return el(
      "div",
      { className: "toggle-block" },
      el(
        "label",
        { className: "checkbox-row" },
        input,
        el(
          "div",
          { className: "toggle-copy" },
          el("div", { className: "toggle-title", text: label }),
          description ? el("div", { className: "muted-text", text: description }) : null,
        ),
      ),
      error ? el("div", { className: "field-error", text: error }) : null,
    );
  }

  private renderDeferredTextInput(
    label: string,
    initialValue: string,
    placeholder: string,
    focusKey: string,
    onCommit: (value: string) => Promise<boolean>,
    error?: string,
  ): HTMLElement {
    const input = el("input", {
      type: "text",
      className: "text-input narrow-input",
      value: initialValue,
      placeholder,
      attrs: { "data-focus-key": focusKey, inputmode: "decimal" },
    });
    const commit = async (): Promise<void> => {
      if (input.value.trim() === initialValue.trim()) return;
      const ok = await onCommit(input.value);
      if (!ok && input.isConnected) {
        input.value = initialValue;
      }
    };
    input.addEventListener("blur", () => void commit());
    input.addEventListener("keydown", (e) => {
      if (e.key === "Enter") {
        e.preventDefault();
        void commit();
      }
    });
    return el(
      "div",
      { className: "field-block" },
      el("label", { className: "inline-field" }, el("span", { className: "field-label", text: label }), input),
      error ? el("div", { className: "field-error", text: error }) : null,
    );
  }

  private renderExcludedDirsEditor(
    dirs: string[],
    mode: "setup" | "settings",
    onAdd: (nextDirs: string[]) => void | Promise<void>,
    onRemove: (dir: string) => Promise<void>,
  ): HTMLElement {
    const box = el("div", { className: "excluded-dirs" });
    if (dirs.length > 0) {
      const list = el("ul", { className: "dir-list" });
      for (const dir of dirs) {
        list.appendChild(
          el(
            "li",
            { className: "dir-row" },
            el("span", { className: "dir-path", text: dir }),
            el("button", {
              type: "button",
              className: "link-btn",
              text: "移除",
              onClick: () => void onRemove(dir),
            }),
          ),
        );
      }
      box.appendChild(list);
    }

    if (this.addingDirMode === mode) {
      const input = el("input", {
        type: "text",
        className: "text-input",
        value: this.dirDraft,
        placeholder: "例如 D:\\work\\secret",
        attrs: { "data-focus-key": `add-dir:${mode}` },
        onInput: () => {
          this.dirDraft = input.value;
        },
        onKeyDown: (e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            submitDir();
          } else if (e.key === "Escape") {
            this.addingDirMode = "none";
            this.dirDraft = "";
            this.render(this.controller.getState());
          }
        },
      });
      const submitDir = (): void => {
        const trimmed = input.value.trim();
        if (!trimmed) return;
        const next = dirs.includes(trimmed) ? dirs : [...dirs, trimmed];
        this.addingDirMode = "none";
        this.dirDraft = "";
        void onAdd(next);
      };
      box.appendChild(
        el(
          "div",
          { className: "dir-add-row" },
          input,
          el("button", { type: "button", className: "btn btn-primary", text: "添加", onClick: submitDir }),
          el("button", {
            type: "button",
            className: "btn",
            text: "取消",
            onClick: () => {
              this.addingDirMode = "none";
              this.dirDraft = "";
              this.render(this.controller.getState());
            },
          }),
        ),
      );
    } else {
      box.appendChild(
        el(
          "div",
          { className: "action-row" },
          el("button", {
            type: "button",
            className: "btn",
            text: "添加目录",
            onClick: () => {
              this.addingDirMode = mode;
              this.dirDraft = "";
              this.render(this.controller.getState());
              const inp = this.container.querySelector<HTMLInputElement>(`[data-focus-key="add-dir:${mode}"]`);
              inp?.focus();
            },
          }),
        ),
      );
    }
    return box;
  }

  // ---- Recent Conversations Tab (9.6) -------------------------------------------------------

  private renderThreadsTab(state: HomeControllerState): HTMLElement {
    const ctx = this.bridge.getContext();
    const vm = buildRecentThreadsVM(state.threads, state.nowMs, ctx.locale, ctx.timeZone);
    if (vm.emptyText) {
      return el("p", { className: "muted-text", text: vm.emptyText });
    }
    const list = el("div", { className: "thread-list" });
    for (const item of vm.items) {
      list.appendChild(
        el(
          "div",
          { className: "thread-row" },
          el("div", { className: "thread-title", text: item.title }),
          el(
            "div",
            { className: "thread-meta muted-text" },
            el("span", { text: item.verdictLabel }),
            item.paused ? el("span", { className: "tag", text: "已暂停" }) : null,
            item.timeText ? el("span", { text: ` · ${item.timeText}` }) : null,
            el("span", { text: ` · ${item.costText}` }),
          ),
        ),
      );
    }
    return list;
  }

  // ---- Diagnostics Tab (9.6) ----------------------------------------------------------------

  private renderDiagnosticsTab(state: HomeControllerState): HTMLElement {
    const ctx = this.bridge.getContext();
    const vm = buildDiagnosticsVM(state.diagnosticsResult, state.diagnosticsLoading, ctx.locale, ctx.timeZone);

    const rowsEl = el("div", { className: "diag-list" });
    for (const row of vm.rows) {
      const levelLabel = row.level === "ok" ? "正常" : row.level === "error" ? "有问题" : "未知";
      rowsEl.appendChild(
        el(
          "div",
          { className: "diag-row" },
          diagDot(row.level, levelLabel),
          el("span", { className: "diag-label", text: row.label }),
          el("span", { className: row.level === "error" ? "diag-value is-error" : "diag-value", text: row.text }),
        ),
      );
    }

    const recheckBtn = el("button", {
      type: "button",
      className: "btn",
      text: "重新检查",
      disabled: vm.loading,
      onClick: () => {
        this.manualCopyText = null;
        void this.controller.loadDiagnostics();
      },
    });
    if (vm.loading) setButtonBusy(recheckBtn, true);

    const copyBtn = el("button", {
      type: "button",
      className: "btn",
      text: this.copiedFeedback ? "已复制" : "复制诊断信息",
      disabled: vm.loading || !vm.copyText,
      onClick: async () => {
        const ok = await copyPlainText(vm.copyText);
        if (ok) {
          this.manualCopyText = null;
          this.copiedFeedback = true;
          this.render(this.controller.getState());
          if (this.copiedTimer !== null) clearTimeout(this.copiedTimer);
          this.copiedTimer = setTimeout(() => {
            this.copiedTimer = null;
            this.copiedFeedback = false;
            this.render(this.controller.getState());
          }, 2000);
        } else {
          this.manualCopyText = vm.copyText;
          this.render(this.controller.getState());
        }
      },
    });

    return el(
      "div",
      { className: "diag-stack" },
      rowsEl,
      el("p", { className: "muted-text diag-last-event", text: vm.lastEventLine }),
      el("div", { className: "action-row" }, copyBtn, recheckBtn),
      this.manualCopyText
        ? el(
            "div",
            { className: "field-block" },
            el("div", { className: "muted-text", text: "请手动复制" }),
            el("textarea", {
              className: "textarea-input mono-text",
              rows: 8,
              readOnly: true,
              value: this.manualCopyText,
            }),
          )
        : null,
    );
  }

  private async runBusyButton<T>(key: string, btn: HTMLButtonElement, fn: () => Promise<T>): Promise<T | undefined> {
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
