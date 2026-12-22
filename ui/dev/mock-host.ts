import { clearChildren, el } from "../src/dom";
import type { HomeOverviewData, PanelSnapshot, ReviewDetailData, SettingsPatch, SettingsView } from "../src/types";

interface DevDataPayload {
  appVersion: string;
  pages: { panel: string; home: string };
  fixtures: Record<string, unknown>;
}

declare global {
  interface Window {
    __COLLAB_DEV_DATA__: DevDataPayload;
  }
}

interface LogEntry {
  seq: number;
  method: string;
  summary: string;
  detail: string;
  kind: "message" | "tool" | "other";
}

const HOME_SCENARIOS = [
  "home.overview",
  "home.overview-new",
  "home.overview-needs-models",
  "home.settings-needs-consent",
  "home.settings-shared-key",
] as const;

const ERROR_SCENARIOS = [
  { id: "error:worker_unavailable", label: "出错：后台没运行 (worker_unavailable)" },
  { id: "error:bad_token", label: "出错：认不出对话 (bad_token)" },
  { id: "error:version_mismatch", label: "出错：版本不一致 (version_mismatch)" },
] as const;

function hostVariables(theme: "light" | "dark"): Record<string, string> {
  if (theme === "dark") {
    return {
      "--color-background-primary": "#1c1d20",
      "--color-background-secondary": "#25272b",
      "--color-background-tertiary": "#2f3238",
      "--color-text-primary": "#eceef2",
      "--color-text-secondary": "#a8adb8",
      "--color-text-tertiary": "#8b919d",
      "--color-border-primary": "#3c4048",
      "--color-border-secondary": "#2e3138",
      "--color-ring-primary": "#60a5fa",
    };
  }
  return {
    "--color-background-primary": "#ffffff",
    "--color-background-secondary": "#f7f7f8",
    "--color-background-tertiary": "#ededf0",
    "--color-text-primary": "#171717",
    "--color-text-secondary": "#59595e",
    "--color-text-tertiary": "#6e6e73",
    "--color-border-primary": "#d8d8df",
    "--color-border-secondary": "#e8e8ee",
    "--color-ring-primary": "#2563eb",
  };
}

function clone<T>(v: T): T {
  return JSON.parse(JSON.stringify(v)) as T;
}

function bootPreview(): void {
  const data = window.__COLLAB_DEV_DATA__;
  const root = document.getElementById("preview-app") ?? document.body;

  const panelFixtures = Object.keys(data.fixtures)
    .filter((k) => k.startsWith("panel."))
    .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));

  let pageKind: "panel" | "home" = "panel";
  let panelScenario = panelFixtures.includes("panel.drift-reviewed") ? "panel.drift-reviewed" : panelFixtures[0];
  let homeScenario: string = HOME_SCENARIOS[0];
  let theme: "light" | "dark" = "light";
  let panelWidth: 360 | 420 | 480 | 820 = 420;
  let supportsDraft = true;
  let failNext = false;
  let reportedSize = "";

  let activeSnapshot: PanelSnapshot | null = null;
  let activeHomeOverview: HomeOverviewData | null = null;
  let activeSettings: SettingsView | null = null;
  let pollTimers: ReturnType<typeof setTimeout>[] = [];
  let iframeEl: HTMLIFrameElement | null = null;
  let logListEl: HTMLElement | null = null;
  let frameMetaSizeEl: HTMLElement | null = null;
  let failNextCheckbox: HTMLInputElement | null = null;
  let logSeq = 1;
  const logs: LogEntry[] = [];

  function resetScenarioState(): void {
    clearPollTimers();
    if (panelScenario.startsWith("panel.")) {
      activeSnapshot = clone(data.fixtures[panelScenario] as PanelSnapshot);
    } else {
      activeSnapshot = null;
    }

    const baseOverview = clone(data.fixtures["home.overview"] as HomeOverviewData);
    if (homeScenario === "home.settings-needs-consent" || homeScenario === "home.settings-shared-key") {
      const settingsWrap = clone(data.fixtures[homeScenario] as { settings: SettingsView });
      activeSettings = settingsWrap.settings;
      activeHomeOverview = {
        ...baseOverview,
        setup_complete: Boolean(activeSettings.setup_complete),
        settings: clone(activeSettings),
      };
    } else {
      const ov = clone(data.fixtures[homeScenario] as HomeOverviewData);
      activeHomeOverview = ov;
      activeSettings = ov.settings ? clone(ov.settings) : clone(baseOverview.settings!);
    }
  }

  function clearPollTimers(): void {
    for (const t of pollTimers) clearTimeout(t);
    pollTimers = [];
  }

  function appendLog(method: string, summary: string, payload: unknown, kind: LogEntry["kind"]): void {
    const entry: LogEntry = {
      seq: logSeq++,
      method,
      summary,
      detail: payload !== undefined ? JSON.stringify(payload, null, 2) : "",
      kind,
    };
    logs.unshift(entry);
    if (logs.length > 200) logs.pop();
    renderLogList();
  }

  function renderLogList(): void {
    if (!logListEl) return;
    clearChildren(logListEl);
    for (const item of logs) {
      logListEl.appendChild(
        el(
          "div",
          { className: `log-entry is-${item.kind}` },
          el(
            "div",
            { className: "log-entry-head" },
            el("span", { text: `#${item.seq} ${item.method}` }),
            el("span", { text: item.summary }),
          ),
          item.detail ? el("pre", { className: "log-entry-body", text: item.detail }) : null,
        ),
      );
    }
  }

  function postToFrame(msg: Record<string, unknown>): void {
    iframeEl?.contentWindow?.postMessage(msg, "*");
  }

  function errorResultForPanelScenario(): Record<string, unknown> | null {
    if (panelScenario === "error:worker_unavailable") {
      return { ok: false, error: { code: "worker_unavailable", message: "Collaborator 的后台进程没有运行。" } };
    }
    if (panelScenario === "error:bad_token") {
      return clone(data.fixtures["error.bad-token"] as Record<string, unknown>);
    }
    if (panelScenario === "error:version_mismatch") {
      return {
        ok: false,
        error: {
          code: "version_mismatch",
          message: "Collaborator 后台（0.1.0）和插件（0.2.0）版本不一致，请重新安装后重试。",
        },
      };
    }
    return null;
  }

  function pickReviewDetail(roundId: number): ReviewDetailData {
    const snap = activeSnapshot;
    const roundRow = snap?.reviews?.items?.find((r) => r.id === roundId);
    let key = "review-detail.review";
    if (roundRow?.kind === "review" && roundRow.superseded) {
      key = "review-detail.edited";
    } else if (roundRow?.status === "synthesis_failed") {
      key = "review-detail.side-by-side";
    } else if (roundRow?.kind === "compare" || snap?.plans?.compare_round === roundId) {
      key = "review-detail.compare";
    } else if (roundRow?.kind === "proposal" || snap?.plans?.proposal_round === roundId) {
      key = "review-detail.proposal";
    } else if (roundRow?.kind === "relay" || snap?.advice?.last_relay?.round_id === roundId) {
      key = "review-detail.relay";
    } else if (roundRow?.kind === "gate") {
      key = "review-detail.gate";
    }
    const detail = clone(data.fixtures[key] as ReviewDetailData);
    if (detail.round) {
      detail.round.id = roundId;
    }
    return detail;
  }

  function applySettingsPatch(patch: SettingsPatch): Record<string, unknown> {
    if (!activeSettings) return { ok: false, error: { code: "internal", message: "没有设置数据" } };
    const next = clone(activeSettings);

    if (patch.daily_budget_usd !== undefined) {
      if (patch.daily_budget_usd === null || patch.daily_budget_usd === "") {
        next.daily_budget_usd = null;
      } else {
        const n = Number(patch.daily_budget_usd);
        if (!Number.isFinite(n) || n < 0) {
          return clone(data.fixtures["settings-update.bad-value"] as Record<string, unknown>);
        }
        next.daily_budget_usd = n === 0 ? null : n;
      }
    }
    if (patch.thread_budget_usd !== undefined) {
      if (patch.thread_budget_usd === null || patch.thread_budget_usd === "") {
        next.thread_budget_usd = null;
      } else {
        const n = Number(patch.thread_budget_usd);
        if (!Number.isFinite(n) || n < 0) {
          return clone(data.fixtures["settings-update.bad-value"] as Record<string, unknown>);
        }
        next.thread_budget_usd = n === 0 ? null : n;
      }
    }
    if (patch.retention_days !== undefined) {
      if (!Number.isInteger(patch.retention_days) || patch.retention_days < 1 || patch.retention_days > 3650) {
        return { ok: false, error: { code: "bad_params", message: "保留天数要填 1 到 3650 之间的整数" } };
      }
      next.retention_days = patch.retention_days;
    }
    if (patch.intensity !== undefined) next.intensity = patch.intensity;
    if (patch.auto_relay !== undefined) next.auto_relay = patch.auto_relay;
    if (patch.auto_gate !== undefined) next.auto_gate = patch.auto_gate;
    if (patch.notify_every_relay !== undefined) next.notify_every_relay = patch.notify_every_relay;
    if (patch.autostart !== undefined) next.autostart = patch.autostart;
    if (patch.excluded_dirs !== undefined) next.excluded_dirs = [...patch.excluded_dirs];
    if (patch.prices !== undefined) {
      next.prices = clone(patch.prices);
      for (const override of patch.prices) {
        const row = next.price_table?.find((r) => r.model === override.model);
        if (row) {
          row.input_per_mtok = override.input_per_mtok;
          row.output_per_mtok = override.output_per_mtok;
        }
      }
    }
    if (patch.supervisors && Array.isArray(next.supervisors)) {
      for (const entry of patch.supervisors) {
        const sup = next.supervisors.find((s) => s.seat === entry.seat);
        if (sup) {
          if (entry.fast_model !== undefined) sup.fast_model = entry.fast_model;
          if (entry.strong_model !== undefined) sup.strong_model = entry.strong_model;
          if (sup.fast_model && sup.strong_model && sup.state === "needs_models") {
            sup.state = next.consent?.agreed ? "ready" : "models_chosen";
          }
        }
      }
      if (next.supervisors.length === 2) {
        const [a, b] = next.supervisors;
        const sameService = b.shares_seat1_connection || (a.kind === b.kind && a.base_url === b.base_url);
        if (sameService && a.strong_model && a.strong_model === b.strong_model) {
          return clone(data.fixtures["settings-update.refused"] as Record<string, unknown>);
        }
      }
    }
    if (patch.consent?.agree) {
      next.consent = {
        agreed: true,
        agreed_at_ms: Date.now(),
        include_existing_threads: Boolean(patch.consent.include_existing_threads),
      };
      next.setup_complete = true;
      for (const s of next.supervisors ?? []) {
        s.consented_host = s.host ?? null;
        if (s.fast_model && s.strong_model) s.state = "ready";
      }
    }
    if (patch.consent_seat !== undefined) {
      const sup = next.supervisors?.find((s) => s.seat === patch.consent_seat);
      if (sup) {
        sup.consented_host = sup.host ?? null;
        sup.state = "ready";
      }
    }

    activeSettings = next;
    if (activeHomeOverview) {
      activeHomeOverview.settings = clone(next);
      activeHomeOverview.setup_complete = Boolean(next.setup_complete);
    }
    return { ok: true, settings: clone(next), saved: true };
  }

  function consumeFailNext(): boolean {
    if (!failNext) return false;
    failNext = false;
    if (failNextCheckbox) failNextCheckbox.checked = false;
    return true;
  }

  function handleToolCall(id: number, name: string, args: Record<string, unknown>): void {
    const reply = (sc: unknown): void => {
      postToFrame({ jsonrpc: "2.0", id, result: { structuredContent: sc } });
    };

    if (consumeFailNext()) {
      if (name === "models") {
        reply(clone(data.fixtures["models.refused"]));
      } else if (name === "settings_update") {
        reply(clone(data.fixtures["settings-update.refused"]));
      } else if (name === "convene") {
        reply(clone(data.fixtures["convene.refused"]));
      } else {
        reply({ ok: false, error: { code: "busy", message: "模拟失败：刚才的操作被模拟宿主拒绝。" } });
      }
      return;
    }

    switch (name) {
      case "collaborator_thread": {
        const err = errorResultForPanelScenario();
        if (err) {
          reply(err);
          return;
        }
        reply({ ok: true, token: "dev-preview-token", snapshot: clone(activeSnapshot) });
        return;
      }

      case "snapshot": {
        const err = errorResultForPanelScenario();
        if (err) {
          reply(err);
          return;
        }
        if (!activeSnapshot) {
          reply({ ok: false, error: { code: "no_thread", message: "没能确认这个面板对应哪条对话，所以不显示任何内容。" } });
          return;
        }
        const waitMs = typeof args.wait_ms === "number" ? args.wait_ms : 0;
        const knownVersion = typeof args.known_version === "number" ? args.known_version : undefined;
        if (waitMs > 0 && knownVersion !== undefined && knownVersion === activeSnapshot.version) {
          const timer = setTimeout(() => {
            reply({ ok: true, unchanged: true, version: activeSnapshot?.version ?? knownVersion });
          }, Math.min(waitMs, 8000));
          pollTimers.push(timer);
          return;
        }
        reply({ ok: true, snapshot: clone(activeSnapshot) });
        return;
      }

      case "review_detail": {
        if (typeof args.round_id === "number") {
          reply(pickReviewDetail(args.round_id));
        } else {
          reply(clone(data.fixtures["review-detail.list"]));
        }
        return;
      }

      case "decide": {
        const how = String(args.how ?? "");
        const decId = Number(args.id);
        const choice = typeof args.choice === "number" ? args.choice : undefined;
        const previewFixture = clone(data.fixtures["decide.preview"] as { text: string; status: string; ok: true });
        if (how === "preview") {
          reply(previewFixture);
          return;
        }
        if (activeSnapshot?.decisions) {
          const d = activeSnapshot.decisions.find((item) => item.id === decId);
          if (d) {
            if (how === "send") d.status = "sent";
            else if (how === "draft") d.status = "drafted";
            else if (how === "record") d.status = "recorded";
            else if (how === "self") d.status = "self";
            else if (how === "reopen") d.status = "pending";
            if (choice !== undefined) d.chosen = choice;
            activeSnapshot.version = (activeSnapshot.version ?? 1) + 1;
          }
        }
        if (how === "draft") {
          reply(clone(data.fixtures["decide.draft"]));
        } else {
          reply({ ok: true, status: how === "reopen" ? "pending" : how === "send" ? "sent" : how === "record" ? "recorded" : "self", text: previewFixture.text });
        }
        return;
      }

      case "deliver": {
        const how = String(args.how ?? "preview");
        const prev = clone(data.fixtures["deliver.preview"] as { text: string; state: string | null; ok: true });
        const nextState = how === "send" ? "sent" : how === "draft" ? "drafted" : null;
        if (nextState && activeSnapshot?.advice) {
          if (typeof args.advice_id === "number") {
            const item = activeSnapshot.advice.items?.find((a) => a.id === args.advice_id);
            if (item) item.state = nextState;
          } else if (typeof args.round_id === "number") {
            for (const rw of activeSnapshot.advice.rework ?? []) {
              if (rw.round_id === args.round_id) rw.state = nextState;
            }
          }
          activeSnapshot.version = (activeSnapshot.version ?? 1) + 1;
        }
        reply({ ...prev, state: nextState });
        return;
      }

      case "edit_goal": {
        if (!String(args.goal ?? "").trim() && !activeSnapshot?.goal) {
          reply({ ok: false, error: { code: "bad_params", message: "目标不能空着" } });
          return;
        }
        if (activeSnapshot) {
          const nextVer = (activeSnapshot.goal_version ?? 0) + 1;
          const cons = Array.isArray(args.constraints) ? args.constraints.map((c) => ({ text: String(c), user_confirmed: true })) : [];
          const acc = Array.isArray(args.acceptance)
            ? args.acceptance.map((a, idx) => ({ id: `A${idx + 1}`, text: String(a), status: "unmet", evidence: "", user_confirmed: true }))
            : [];
          activeSnapshot.goal = {
            text: String(args.goal ?? ""),
            version: nextVer,
            user_confirmed: true,
            source_turn: 1,
            constraints: cons,
            acceptance: acc,
            changed_turn: activeSnapshot.goal ? 2 : null,
            history: activeSnapshot.goal ? [{ text: activeSnapshot.goal.text ?? "", version: activeSnapshot.goal.version ?? 1, replaced_turn: 2 }] : [],
          };
          activeSnapshot.goal_version = nextVer;
          activeSnapshot.version = (activeSnapshot.version ?? 1) + 1;
        }
        reply(clone(data.fixtures["edit-goal.saved"]));
        return;
      }

      case "ask": {
        if (activeSnapshot) {
          activeSnapshot.ask = {
            round_id: 99,
            question: String(args.question ?? ""),
            status: "running",
            busy: true,
            note: "正在问 Claude、Gemini…",
            asked: null,
            created_ms: Date.now(),
          };
          activeSnapshot.version = (activeSnapshot.version ?? 1) + 1;
        }
        reply(clone(data.fixtures["ask.accepted"]));
        return;
      }

      case "convene": {
        if (activeSnapshot?.held_back) {
          reply(clone(data.fixtures["convene.refused"]));
          return;
        }
        if (args.what === "recheck") {
          reply({ ok: true });
          return;
        }
        if (args.what === "resynthesize") {
          const rid = typeof args.round_id === "number" ? args.round_id : null;
          if (rid !== null && activeSnapshot?.reviews?.items) {
            const row = activeSnapshot.reviews.items.find((r) => r.id === rid);
            if (row && row.status === "synthesis_failed") {
              row.status = "done";
              row.summary = "偏离目标 · 已重新综合两家意见";
              row.finished_ms = Date.now();
              activeSnapshot.version = (activeSnapshot.version ?? 1) + 1;
            }
          }
          reply({ ok: true, round_id: args.round_id });
          return;
        }
        reply(clone(data.fixtures["convene.started"]));
        return;
      }

      case "pause": {
        const paused = Boolean(args.paused);
        if (activeSnapshot) {
          activeSnapshot.paused = paused;
          activeSnapshot.scope = paused ? "paused" : "ready";
          activeSnapshot.scope_note = paused
            ? "监督已暂停。暂停期间的消息不会发送给监督方，恢复后也不会自动补发。"
            : "";
          if (activeSnapshot.top?.status) {
            activeSnapshot.top.status.code = paused ? "paused" : "checked";
            activeSnapshot.top.status.text = paused ? "已暂停" : "第 2 轮已检查 02:22";
          }
          activeSnapshot.version = (activeSnapshot.version ?? 1) + 1;
        }
        reply({ ok: true, paused });
        return;
      }

      case "supervise": {
        if (activeSnapshot) {
          activeSnapshot.scope = "ready";
          activeSnapshot.scope_note = "";
          activeSnapshot.version = (activeSnapshot.version ?? 1) + 1;
        }
        reply(clone(data.fixtures["supervise.started"]));
        return;
      }

      case "clear_data": {
        if (args.scope === "thread" && activeSnapshot) {
          activeSnapshot = clone(data.fixtures["panel.cleared"] as PanelSnapshot);
        } else if (args.scope === "all" && activeHomeOverview) {
          activeHomeOverview.threads = [];
        }
        reply({ ok: true, cleared: String(args.scope ?? "thread") });
        return;
      }

      case "collaborator_home":
      case "home": {
        reply(clone(activeHomeOverview));
        return;
      }

      case "settings_read": {
        reply({ ok: true, settings: clone(activeSettings) });
        return;
      }

      case "settings_update": {
        const patch = (args.patch ?? {}) as SettingsPatch;
        reply(applySettingsPatch(patch));
        return;
      }

      case "models": {
        const listed = clone(data.fixtures["models.listed"] as Record<string, unknown>);
        listed.seat = typeof args.seat === "number" ? args.seat : 1;
        reply(listed);
        return;
      }

      case "health": {
        if (panelScenario === "error:worker_unavailable" && pageKind === "panel") {
          reply({ ok: false, error: { code: "worker_unavailable", message: "Collaborator 的后台进程没有运行。" } });
          return;
        }
        if (panelScenario === "error:version_mismatch" && pageKind === "panel") {
          reply({
            ok: false,
            error: { code: "version_mismatch", message: "Collaborator 后台（0.1.0）和插件（0.2.0）版本不一致。" },
          });
          return;
        }
        const deep = Boolean(args.deep || args.hooks || args.connections);
        reply(clone(data.fixtures[deep ? "home.health-deep" : "home.health"]));
        return;
      }

      case "open_settings": {
        reply({ ok: true, opened: true });
        return;
      }

      default:
        reply({ ok: false, error: { code: "unknown", message: `未知工具：${name}` } });
    }
  }

  window.addEventListener("message", (event) => {
    if (!iframeEl || event.source !== iframeEl.contentWindow) return;
    const msg = event.data as {
      jsonrpc?: string;
      id?: number;
      method?: string;
      params?: Record<string, unknown>;
    };
    if (!msg || msg.jsonrpc !== "2.0" || !msg.method) return;

    if (msg.method === "ui/initialize" && typeof msg.id === "number") {
      appendLog(msg.method, String(msg.params?.appInfo ? (msg.params.appInfo as { name?: string }).name : ""), msg.params, "other");
      postToFrame({
        jsonrpc: "2.0",
        id: msg.id,
        result: {
          protocolVersion: "2026-01-26",
          hostInfo: { name: "collaborator-preview-host", version: data.appVersion },
          hostCapabilities: supportsDraft ? { experimental: { "openai/message": true } } : {},
          hostContext: {
            theme,
            locale: "zh-CN",
            styles: { variables: hostVariables(theme) },
          },
        },
      });
      return;
    }

    if (msg.method === "ui/notifications/initialized") {
      appendLog(msg.method, "", undefined, "other");
      // Push initial tool-result just like the real host.
      const structuredContent =
        pageKind === "panel"
          ? errorResultForPanelScenario() ?? { ok: true, token: "dev-preview-token", snapshot: clone(activeSnapshot) }
          : clone(activeHomeOverview);
      postToFrame({
        jsonrpc: "2.0",
        method: "ui/notifications/tool-result",
        params: { structuredContent },
      });
      return;
    }

    if (msg.method === "ui/notifications/size-changed") {
      const w = msg.params?.width;
      const h = msg.params?.height;
      reportedSize = `${w} × ${h}px`;
      if (frameMetaSizeEl) frameMetaSizeEl.textContent = `上报尺寸：${reportedSize}`;
      appendLog(msg.method, reportedSize, msg.params, "other");
      return;
    }

    if (msg.method === "ui/message" && typeof msg.id === "number") {
      const meta = msg.params?._meta as { "openai/message"?: { send?: boolean } } | undefined;
      const mode = meta?.["openai/message"] ? (meta["openai/message"].send ? "立即发给 GPT" : "加入草稿") : "标准发送(无_meta)";
      appendLog("ui/message", mode, msg.params, "message");
      if (consumeFailNext()) {
        postToFrame({ jsonrpc: "2.0", id: msg.id, result: { isError: true } });
      } else {
        postToFrame({ jsonrpc: "2.0", id: msg.id, result: {} });
      }
      return;
    }

    if (msg.method === "tools/call" && typeof msg.id === "number") {
      const toolName = String(msg.params?.name ?? "");
      const toolArgs = (msg.params?.arguments ?? {}) as Record<string, unknown>;
      appendLog("tools/call", toolName, toolArgs, "tool");
      handleToolCall(msg.id, toolName, toolArgs);
    }
  });

  function mountIframe(): void {
    resetScenarioState();
    reportedSize = "";
    renderShell();
  }

  function sendThemeUpdate(): void {
    const stage = root.querySelector(".dev-stage");
    if (stage) stage.classList.toggle("is-dark", theme === "dark");
    postToFrame({
      jsonrpc: "2.0",
      method: "ui/notifications/host-context-changed",
      params: {
        theme,
        styles: { variables: hostVariables(theme) },
      },
    });
  }

  function renderShell(): void {
    clearChildren(root);

    const pageSelect = el(
      "select",
      {
        className: "dev-select",
        onChange: () => {
          pageKind = pageSelect.value === "home" ? "home" : "panel";
          if (pageKind === "home" && panelWidth < 480) panelWidth = 820;
          if (pageKind === "panel" && panelWidth > 480) panelWidth = 420;
          mountIframe();
        },
      },
      el("option", { value: "panel", text: "线程面板 (panel.html)" }),
      el("option", { value: "home", text: "全局页 (home.html)" }),
    );
    pageSelect.value = pageKind;

    const scenarioSelect = el("select", {
      className: "dev-select",
      onChange: () => {
        if (pageKind === "panel") panelScenario = scenarioSelect.value;
        else homeScenario = scenarioSelect.value;
        mountIframe();
      },
    });
    if (pageKind === "panel") {
      for (const name of panelFixtures) {
        scenarioSelect.appendChild(el("option", { value: name, text: name }));
      }
      for (const err of ERROR_SCENARIOS) {
        scenarioSelect.appendChild(el("option", { value: err.id, text: err.label }));
      }
      scenarioSelect.value = panelScenario;
    } else {
      for (const name of HOME_SCENARIOS) {
        scenarioSelect.appendChild(el("option", { value: name, text: name }));
      }
      scenarioSelect.value = homeScenario;
    }

    const widthOptions: Array<360 | 420 | 480 | 820> = pageKind === "panel" ? [360, 420, 480] : [360, 480, 820];
    const widthButtons = widthOptions.map((w) =>
      el("button", {
        type: "button",
        className: panelWidth === w ? "dev-btn is-active" : "dev-btn",
        text: `${w}px`,
        onClick: () => {
          panelWidth = w;
          const shell = root.querySelector<HTMLElement>(".dev-frame-shell");
          const frame = root.querySelector<HTMLElement>(".dev-iframe");
          if (shell) shell.style.width = `${w}px`;
          if (frame) frame.style.width = `${w}px`;
          widthButtons.forEach((b, idx) => b.classList.toggle("is-active", widthOptions[idx] === w));
        },
      }),
    );

    const lightBtn = el("button", {
      type: "button",
      className: theme === "light" ? "dev-btn is-active" : "dev-btn",
      text: "浅色",
      onClick: () => {
        theme = "light";
        lightBtn.classList.add("is-active");
        darkBtn.classList.remove("is-active");
        sendThemeUpdate();
      },
    });
    const darkBtn = el("button", {
      type: "button",
      className: theme === "dark" ? "dev-btn is-active" : "dev-btn",
      text: "深色",
      onClick: () => {
        theme = "dark";
        darkBtn.classList.add("is-active");
        lightBtn.classList.remove("is-active");
        sendThemeUpdate();
      },
    });

    const draftCheck = el("input", {
      type: "checkbox",
      checked: supportsDraft,
      onChange: () => {
        supportsDraft = draftCheck.checked;
        mountIframe();
      },
    });

    failNextCheckbox = el("input", {
      type: "checkbox",
      checked: failNext,
      onChange: () => {
        failNext = Boolean(failNextCheckbox?.checked);
      },
    });

    const toolbar = el(
      "div",
      { className: "dev-toolbar" },
      el("div", { className: "dev-group" }, el("span", { className: "dev-label", text: "页面" }), pageSelect),
      el("div", { className: "dev-group" }, el("span", { className: "dev-label", text: "场景" }), scenarioSelect),
      el("div", { className: "dev-group" }, el("span", { className: "dev-label", text: "主题" }), lightBtn, darkBtn),
      el("div", { className: "dev-group" }, el("span", { className: "dev-label", text: "宽度" }), ...widthButtons),
      el("label", { className: "dev-check" }, draftCheck, el("span", { text: "支持加入草稿" })),
      el("label", { className: "dev-check" }, failNextCheckbox, el("span", { text: "下次调用失败" })),
      el("button", { type: "button", className: "dev-btn", text: "重新加载", onClick: () => mountIframe() }),
    );

    frameMetaSizeEl = el("span", { text: reportedSize ? `上报尺寸：${reportedSize}` : "等待上报尺寸" });
    iframeEl = el("iframe", {
      className: "dev-iframe",
      title: "Collaborator Preview",
    });
    iframeEl.style.width = `${panelWidth}px`;
    iframeEl.setAttribute("sandbox", "allow-scripts");
    iframeEl.srcdoc = pageKind === "panel" ? data.pages.panel : data.pages.home;

    const frameShell = el(
      "div",
      { className: "dev-frame-shell" },
      el(
        "div",
        { className: "dev-frame-meta" },
        el("span", { text: `${pageKind === "panel" ? panelScenario : homeScenario} (${panelWidth}px)` }),
        frameMetaSizeEl,
      ),
      iframeEl,
    );
    frameShell.style.width = `${panelWidth}px`;

    const stage = el("div", { className: theme === "dark" ? "dev-stage is-dark" : "dev-stage" }, frameShell);

    logListEl = el("div", { className: "dev-log-list" });
    const logPane = el(
      "aside",
      { className: "dev-log-pane" },
      el(
        "div",
        { className: "dev-log-head" },
        el("span", { text: "消息日志（页面 → 宿主）" }),
        el("button", {
          type: "button",
          className: "dev-btn",
          text: "清空",
          onClick: () => {
            logs.length = 0;
            renderLogList();
          },
        }),
      ),
      logListEl,
    );
    renderLogList();

    root.appendChild(el("div", { className: "dev-shell" }, toolbar, el("div", { className: "dev-workspace" }, stage, logPane)));
  }

  mountIframe();
}

bootPreview();
