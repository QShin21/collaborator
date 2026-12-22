import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { Bridge } from "../src/bridge";
import { HomeController } from "../src/home/controller";
import {
  buildDiagnosticsVM,
  buildPriceOverrides,
  buildSupervisorCardVM,
  canAdvanceSetupStep1,
  sortModelsForSelect,
  visibleTabs,
} from "../src/home/viewmodel";
import type {
  HealthData,
  HomeOverviewData,
  ModelsData,
  SettingsReadData,
  SettingsUpdateData,
  ToolResult,
} from "../src/types";
import { FakeClock, FakeHostChannel, flushMicrotasks, loadFixture, type RpcMessage } from "./helpers";

function setupHomeHarness() {
  const channel = new FakeHostChannel();
  const clock = new FakeClock(1_797_445_351_922);
  const bridge = new Bridge({
    appName: "collaborator-home",
    appVersion: "0.1.0",
    win: channel.win,
    clock,
  });

  const toolCalls: Array<{ id: number; name: string; args: Record<string, unknown> }> = [];
  let toolHandler: ((name: string, args: Record<string, unknown>, id: number) => void) | null = null;

  channel.onPageMessage = (msg: RpcMessage) => {
    if (msg.method === "ui/initialize" && msg.id !== undefined) {
      channel.sendFromHost({ jsonrpc: "2.0", id: msg.id, result: { protocolVersion: "2026-01-26" } });
      return;
    }
    if (msg.method === "tools/call" && typeof msg.id === "number") {
      const name = String(msg.params?.name ?? "");
      const args = (msg.params?.arguments ?? {}) as Record<string, unknown>;
      toolCalls.push({ id: msg.id, name, args });
      if (toolHandler) toolHandler(name, args, msg.id);
    }
  };

  const replyTool = (id: number, structuredContent: unknown) => {
    channel.sendFromHost({ jsonrpc: "2.0", id, result: { structuredContent } });
  };

  const controller = new HomeController({
    bridge,
    clock,
    standalone: true,
    onChange: () => {},
  });

  return {
    channel,
    clock,
    bridge,
    controller,
    toolCalls,
    replyTool,
    setToolHandler(fn: (name: string, args: Record<string, unknown>, id: number) => void) {
      toolHandler = fn;
    },
  };
}

describe("Global page viewmodel and flows (10.7)", () => {
  it("shows only 开始 tab for home.overview-new and all 4 tabs once setup_complete is true", () => {
    const newHome = loadFixture<HomeOverviewData>("home.overview-new");
    assert.deepEqual(visibleTabs(Boolean(newHome.setup_complete)), ["setup"]);
    assert.equal(canAdvanceSetupStep1(newHome.settings), false);

    const readyHome = loadFixture<HomeOverviewData>("home.overview");
    assert.deepEqual(visibleTabs(Boolean(readyHome.setup_complete)), ["setup", "settings", "threads", "diagnostics"]);
    assert.equal(canAdvanceSetupStep1(readyHome.settings), true);
  });

  it("auto-calls models and saves recommended fast/strong models on home.overview-needs-models", async () => {
    const h = setupHomeHarness();
    const overview = loadFixture<HomeOverviewData>("home.overview-needs-models");
    const listed = loadFixture<ModelsData>("models.listed");
    const chosen = loadFixture<SettingsUpdateData>("settings-update.models-chosen");

    h.setToolHandler((name, args, id) => {
      if (name === "models") {
        assert.equal(args.seat, 1);
        h.replyTool(id, listed);
      } else if (name === "settings_update") {
        h.replyTool(id, chosen);
      }
    });

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: overview },
    });
    await flushMicrotasks(20);

    const modelsCall = h.toolCalls.find((c) => c.name === "models");
    assert.ok(modelsCall, "expected automatic models call");
    const updateCall = h.toolCalls.find((c) => c.name === "settings_update");
    assert.ok(updateCall, "expected automatic settings_update saving recommended models");
    const patch = updateCall.args.patch as { supervisors?: Array<{ seat: number; fast_model?: string; strong_model?: string }> };
    assert.equal(patch.supervisors?.[0].seat, 1);
    assert.equal(patch.supervisors?.[0].fast_model, "claude-haiku-5-5");
    assert.equal(patch.supervisors?.[0].strong_model, "claude-opus-5-5");
    assert.equal(canAdvanceSetupStep1(h.controller.getState().settings), true);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("shows old host and new host for home.settings-needs-consent", () => {
    const data = loadFixture<SettingsReadData>("home.settings-needs-consent");
    const seat2 = data.settings?.supervisors?.find((s) => s.seat === 2);
    assert.ok(seat2);
    const vm = buildSupervisorCardVM(seat2, undefined, null);
    assert.equal(vm.needsConsent, true);
    assert.equal(vm.statusText, "等待确认发送范围");
    assert.equal(vm.oldHostText, "（新增的监督方）");
    assert.equal(vm.newHostText, "llm.example.com");
    assert.ok(vm.hostLine.includes("（自定义地址）"));

    // Also test changed host (non-null consented_host).
    const changed = { ...seat2, consented_host: "old.example.com" };
    const vmChanged = buildSupervisorCardVM(changed, undefined, null);
    assert.equal(vmChanged.oldHostText, "old.example.com");
    assert.equal(vmChanged.newHostText, "llm.example.com");
  });

  it("shows error message and retains previous model value when settings-update.refused occurs", async () => {
    const h = setupHomeHarness();
    const overview = loadFixture<HomeOverviewData>("home.overview");
    const refused = loadFixture<ToolResult<SettingsUpdateData>>("settings-update.refused");

    h.setToolHandler((name, _args, id) => {
      if (name === "settings_update") {
        h.replyTool(id, refused);
      }
    });

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: overview },
    });
    await flushMicrotasks();

    const originalStrong = h.controller.getState().settings?.supervisors?.[1]?.strong_model;
    assert.equal(originalStrong, "gemini-4-carbon");

    const ok = await h.controller.saveSupervisorModel(2, "strong_model", "claude-opus-5-5");
    assert.equal(ok, false);
    assert.equal(
      h.controller.getState().seatCardErrors[2],
      "两个监督方选择了相同的模型。请选择不同的模型，或只保留一位监督方。",
    );
    // Original model remains unchanged so UI control reverts cleanly.
    assert.equal(h.controller.getState().settings?.supervisors?.[1]?.strong_model, originalStrong);

    h.controller.stop();
    h.bridge.dispose();
  });

  it("renders all 6 diagnostic rows and statuses for home.health-deep and worker_unavailable", () => {
    const deep = loadFixture<ToolResult<HealthData>>("home.health-deep");
    const vm = buildDiagnosticsVM(deep, false, "zh-CN", "Asia/Shanghai");
    assert.equal(vm.loading, false);
    assert.equal(vm.rows.length, 6);

    assert.equal(vm.rows[0].label, "插件");
    assert.equal(vm.rows[0].level, "ok");
    assert.equal(vm.rows[0].text, "已安装，版本 0.1.0");

    assert.equal(vm.rows[1].label, "钩子");
    assert.equal(vm.rows[1].level, "todo");
    assert.equal(vm.rows[1].text, "还有 2 个钩子等待审阅");

    assert.equal(vm.rows[2].label, "后台进程");
    assert.equal(vm.rows[2].level, "ok");
    assert.ok(vm.rows[2].text.startsWith("运行中，已运行 "));

    assert.equal(vm.rows[3].label, "读取对话历史");
    assert.equal(vm.rows[3].level, "ok");
    assert.equal(vm.rows[3].text, "正常");

    assert.equal(vm.rows[4].label, "模型连接");
    assert.equal(vm.rows[4].level, "error");
    assert.ok(vm.rows[4].text.includes("Claude：已连接，获取到 12 个模型"));
    assert.ok(vm.rows[4].text.includes("Gemini：连接失败：密钥无效"));

    assert.equal(vm.rows[5].label, "预算");
    assert.equal(vm.rows[5].level, "ok");
    assert.equal(vm.rows[5].text, "今天约 $0.18");

    assert.ok(vm.copyText.includes("数据目录："));
    assert.ok(vm.copyText.includes("等待处理的事件：0"));
    assert.ok(vm.copyText.includes("宿主版本：未知"));

    // worker_unavailable case
    const downVm = buildDiagnosticsVM(
      { ok: false, error: { code: "worker_unavailable", message: "down" } },
      false,
    );
    assert.equal(downVm.rows[2].text, "没有运行");
    assert.equal(downVm.rows[2].level, "error");
    assert.equal(downVm.rows[0].text, "—");
    assert.equal(downVm.rows[1].text, "—");
    assert.equal(downVm.lastEventLine, "最近一次收到对话事件：未知");
  });

  it("does not call it fine when the host lists no hooks at all", () => {
    const none = structuredClone(loadFixture<HealthData>("home.health-deep"));
    none.hooks = { ...none.hooks, ok: true, total: 0, trusted: 0 } as never;
    const row = buildDiagnosticsVM(none as never, false).rows[1];
    assert.deepEqual([row.level, row.text], ["error", "没有找到 Collaborator 的钩子"]);
  });

  it("sorts deprecated models last with label and updates price overrides cleanly", () => {
    const sorted = sortModelsForSelect([
      { id: "old-1", display_name: "Old One", deprecated: true },
      { id: "new-1", display_name: "New One", deprecated: false },
      { id: "no-name", display_name: "", deprecated: false },
    ]);
    assert.deepEqual(sorted, [
      { id: "new-1", label: "New One", deprecated: false },
      { id: "no-name", label: "no-name", deprecated: false },
      { id: "old-1", label: "Old One（即将下线）", deprecated: true },
    ]);

    const p1 = buildPriceOverrides([], "deepseek-chat", 1.2, 3.4);
    assert.deepEqual(p1, [{ model: "deepseek-chat", input_per_mtok: 1.2, output_per_mtok: 3.4 }]);
    const p2 = buildPriceOverrides(p1, "deepseek-chat", 2.0, 4.0);
    assert.deepEqual(p2, [{ model: "deepseek-chat", input_per_mtok: 2.0, output_per_mtok: 4.0 }]);
  });

  it("polls settings_read every 2s on setup step 1 and submits wizard step 3 with exact patch", async () => {
    const h = setupHomeHarness();
    const overviewNew = loadFixture<HomeOverviewData>("home.overview-new");
    const overviewNeeds = loadFixture<HomeOverviewData>("home.overview-needs-models");
    const listed = loadFixture<ModelsData>("models.listed");
    const chosen = loadFixture<SettingsUpdateData>("settings-update.models-chosen");
    const agreed = loadFixture<SettingsUpdateData>("settings-update.agreed");
    const healthDeep = loadFixture<HealthData>("home.health-deep");

    let pollCount = 0;
    h.setToolHandler((name, _args, id) => {
      if (name === "settings_read") {
        pollCount++;
        h.replyTool(id, { ok: true, settings: overviewNeeds.settings });
      } else if (name === "models") {
        h.replyTool(id, listed);
      } else if (name === "settings_update") {
        const patch = _args.patch as Record<string, unknown>;
        if (patch.consent) {
          h.replyTool(id, agreed);
        } else {
          h.replyTool(id, chosen);
        }
      } else if (name === "health") {
        h.replyTool(id, healthDeep);
      }
    });

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: overviewNew },
    });
    await flushMicrotasks();

    // After 2 seconds, settings_read runs and picks up supervisor 1, triggering models + recommended save.
    await h.clock.tick(2000);
    await flushMicrotasks(20);
    assert.ok(pollCount >= 1);
    assert.equal(canAdvanceSetupStep1(h.controller.getState().settings), true);

    // Advance to step 3 and submit wizard.
    h.controller.setSetupStep(2);
    h.controller.updateSetupDraft({ includeExisting: false, excludedDirs: ["D:\\secret"], consentChecked: true });
    h.controller.setSetupStep(3);
    h.controller.updateSetupDraft({ intensity: "standard", dailyBudget: "3", autoRelay: true, autoGate: false });
    const ok = await h.controller.submitSetupStep3();
    await flushMicrotasks(10);

    assert.equal(ok, true);
    assert.equal(h.controller.getState().setupStep, 4);
    assert.equal(h.controller.getState().setupComplete, true);
    const consentUpdate = h.toolCalls.find(
      (c) => c.name === "settings_update" && Boolean((c.args.patch as Record<string, unknown>)?.consent),
    );
    assert.ok(consentUpdate);
    assert.deepEqual(consentUpdate.args.patch, {
      consent: { agree: true, include_existing_threads: false },
      excluded_dirs: ["D:\\secret"],
      intensity: "standard",
      daily_budget_usd: "3",
      auto_relay: true,
      auto_gate: false,
    });
    assert.ok(h.toolCalls.some((c) => c.name === "health" && c.args.hooks === true));

    h.controller.stop();
    h.bridge.dispose();
  });

  it("retains original values and reports 没保存上 errors when saving settings fails (10.7)", async () => {
    const h = setupHomeHarness();
    const overview = loadFixture<HomeOverviewData>("home.overview");
    const badValue = loadFixture<ToolResult<SettingsUpdateData>>("settings-update.bad-value");

    h.setToolHandler((name, args, id) => {
      if (name === "settings_update") {
        const patch = args.patch as Record<string, unknown>;
        if ("daily_budget_usd" in patch) {
          h.replyTool(id, badValue);
        } else {
          h.replyTool(id, { ok: false, error: { code: "internal", message: "写入配置文件失败" } });
        }
      }
    });

    await h.controller.start();
    h.channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/tool-result",
      params: { structuredContent: overview },
    });
    await flushMicrotasks();

    const origBudget = h.controller.getState().settings?.daily_budget_usd;
    const origIntensity = h.controller.getState().settings?.intensity;
    const origAutostart = h.controller.getState().settings?.autostart;

    // 1. Bad daily_budget_usd value: fails with 没保存上 prefix and keeps original budget.
    const budgetOk = await h.controller.saveSetting("daily_budget_usd", { daily_budget_usd: "-5" });
    assert.equal(budgetOk, false);
    assert.ok(h.controller.getState().fieldErrors["daily_budget_usd"]?.startsWith("没保存上："));
    assert.equal(h.controller.getState().settings?.daily_budget_usd, origBudget);

    // 2. Failed intensity save: keeps original intensity.
    const intensityOk = await h.controller.saveSetting("intensity", { intensity: "deep" });
    assert.equal(intensityOk, false);
    assert.equal(h.controller.getState().fieldErrors["intensity"], "没保存上：写入配置文件失败");
    assert.equal(h.controller.getState().settings?.intensity, origIntensity);

    // 3. Failed autostart toggle: keeps original autostart.
    const autostartOk = await h.controller.saveSetting("autostart", { autostart: !origAutostart });
    assert.equal(autostartOk, false);
    assert.equal(h.controller.getState().fieldErrors["autostart"], "没保存上：写入配置文件失败");
    assert.equal(h.controller.getState().settings?.autostart, origAutostart);

    // 4. Blank price cell: rejected locally without calling settings_update, keeps original prices.
    const callsBeforePrice = h.toolCalls.length;
    const priceOk = await h.controller.savePriceRow("claude-opus-5-5", "", "25");
    assert.equal(priceOk, false);
    assert.equal(h.toolCalls.length, callsBeforePrice);
    assert.equal(
      h.controller.getState().fieldErrors["price:claude-opus-5-5"],
      "没保存上：价格要填大于或等于 0 的数字",
    );

    h.controller.stop();
    h.bridge.dispose();
  });
});
