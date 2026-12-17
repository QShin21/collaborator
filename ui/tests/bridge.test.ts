import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { BRIDGE_UNAVAILABLE_MESSAGE, Bridge } from "../src/bridge";
import { FakeClock, FakeHostChannel, flushMicrotasks } from "./helpers";

describe("Bridge (10.1)", () => {
  it("completes handshake, sends initialized, and parses capabilities/context", async () => {
    const channel = new FakeHostChannel();
    const clock = new FakeClock();
    const bridge = new Bridge({
      appName: "collaborator-panel",
      appVersion: "0.1.0",
      win: channel.win,
      clock,
    });

    channel.onPageMessage = (msg) => {
      if (msg.method === "ui/initialize") {
        channel.sendFromHost({
          jsonrpc: "2.0",
          id: msg.id,
          result: {
            protocolVersion: "2026-01-26",
            hostCapabilities: { experimental: { "openai/message": true } },
            hostContext: { theme: "dark", styles: { variables: { "--color-text-primary": "#fff" } } },
          },
        });
      }
    };

    const res = await bridge.initialize();
    assert.equal(res.protocolVersion, "2026-01-26");
    assert.equal(bridge.supportsDraft, true);
    assert.equal(bridge.getContext().theme, "dark");
    assert.equal(channel.sentToHost.length, 2);
    assert.equal(channel.sentToHost[0].method, "ui/initialize");
    assert.equal(channel.sentToHost[1].method, "ui/notifications/initialized");
    assert.equal(channel.sentToHost[1].id, undefined);
    bridge.dispose();
  });

  it("continues after handshake timeout (3s) and still sends initialized", async () => {
    const channel = new FakeHostChannel();
    const clock = new FakeClock();
    const bridge = new Bridge({
      appName: "collaborator-home",
      appVersion: "0.1.0",
      win: channel.win,
      clock,
    });

    const initPromise = bridge.initialize();
    await clock.tick(3000);
    const res = await initPromise;

    assert.deepEqual(res, {});
    assert.equal(bridge.supportsDraft, false);
    assert.equal(channel.sentToHost.length, 2);
    assert.equal(channel.sentToHost[0].method, "ui/initialize");
    assert.equal(channel.sentToHost[1].method, "ui/notifications/initialized");
    bridge.dispose();
  });

  it("continues after handshake error and still sends initialized", async () => {
    const channel = new FakeHostChannel();
    const clock = new FakeClock();
    const bridge = new Bridge({
      appName: "collaborator-panel",
      appVersion: "0.1.0",
      win: channel.win,
      clock,
    });

    channel.onPageMessage = (msg) => {
      if (msg.method === "ui/initialize") {
        channel.sendFromHost({
          jsonrpc: "2.0",
          id: msg.id,
          error: { code: -32603, message: "boom" },
        });
      }
    };

    const res = await bridge.initialize();
    assert.deepEqual(res, {});
    assert.equal(channel.sentToHost[1].method, "ui/notifications/initialized");
    bridge.dispose();
  });

  it("ignores messages whose event.source is not window.parent", async () => {
    const channel = new FakeHostChannel();
    const clock = new FakeClock();
    const bridge = new Bridge({
      appName: "collaborator-panel",
      appVersion: "0.1.0",
      win: channel.win,
      clock,
    });

    let gotResult = false;
    bridge.onToolResult(() => {
      gotResult = true;
    });

    const callPromise = bridge.callTool("home", {});
    const reqId = channel.sentToHost[0].id;

    // Spoofed source must be ignored.
    channel.sendFromHost(
      { jsonrpc: "2.0", id: reqId, result: { structuredContent: { ok: true, spoofed: true } } },
      { other: true },
    );
    channel.sendFromHost(
      { jsonrpc: "2.0", method: "ui/notifications/tool-result", params: { structuredContent: { ok: true } } },
      { other: true },
    );
    await flushMicrotasks();
    assert.equal(gotResult, false);

    // Real parent response resolves it.
    channel.sendFromHost({
      jsonrpc: "2.0",
      id: reqId,
      result: { structuredContent: { ok: true, real: true } },
    });
    const res = await callPromise;
    assert.equal(res.ok, true);
    if (res.ok) {
      assert.equal((res as Record<string, unknown>).real, true);
    }
    bridge.dispose();
  });

  it("matches concurrent responses by request id and enforces per-tool timeouts", async () => {
    const channel = new FakeHostChannel();
    const clock = new FakeClock();
    const bridge = new Bridge({
      appName: "collaborator-panel",
      appVersion: "0.1.0",
      win: channel.win,
      clock,
    });

    const p1 = bridge.callTool("pause", { token: "t", paused: true });
    const p2 = bridge.callTool("snapshot", { token: "t", wait_ms: 10_000 });
    const p3 = bridge.callTool("models", { seat: 1 });

    const id1 = channel.sentToHost[0].id;
    const id2 = channel.sentToHost[1].id;
    const id3 = channel.sentToHost[2].id;
    assert.equal(id1, 1);
    assert.equal(id2, 2);
    assert.equal(id3, 3);

    // Resolve id2 out of order.
    channel.sendFromHost({
      jsonrpc: "2.0",
      id: id2,
      result: { structuredContent: { ok: true, unchanged: true, version: 5 } },
    });
    const r2 = await p2;
    assert.equal(r2.ok, true);

    // id1 times out at 30s, while id3 (models) stays alive until 45s.
    await clock.tick(30_000);
    const r1 = await p1;
    assert.equal(r1.ok, false);
    if (!r1.ok) {
      assert.equal(r1.error.code, "timeout");
      assert.equal(r1.error.message, BRIDGE_UNAVAILABLE_MESSAGE);
    }

    await clock.tick(14_000);
    channel.sendFromHost({
      jsonrpc: "2.0",
      id: id3,
      result: { structuredContent: { ok: true, seat: 1, models: [] } },
    });
    const r3 = await p3;
    assert.equal(r3.ok, true);
    bridge.dispose();
  });

  it("handles ui/resource-teardown with {} and unknown host requests with -32601", async () => {
    const channel = new FakeHostChannel();
    const clock = new FakeClock();
    const bridge = new Bridge({
      appName: "collaborator-panel",
      appVersion: "0.1.0",
      win: channel.win,
      clock,
    });

    let tornDownReason: string | undefined;
    bridge.onTeardown((reason) => {
      tornDownReason = reason;
    });

    channel.sendFromHost({ jsonrpc: "2.0", id: "req-unknown", method: "host/unknown", params: {} });
    assert.equal(channel.sentToHost.length, 1);
    assert.equal(channel.sentToHost[0].id, "req-unknown");
    assert.equal(channel.sentToHost[0].error?.code, -32601);

    channel.sendFromHost({ jsonrpc: "2.0", id: 99, method: "ui/resource-teardown", params: { reason: "closing" } });
    assert.equal(tornDownReason, "closing");
    assert.equal(bridge.isTornDown, true);
    assert.equal(channel.sentToHost[1].id, 99);
    assert.deepEqual(channel.sentToHost[1].result, {});
    bridge.dispose();
  });

  it("merges host-context-changed notifications without losing prior fields", () => {
    const channel = new FakeHostChannel();
    const clock = new FakeClock();
    const bridge = new Bridge({
      appName: "collaborator-panel",
      appVersion: "0.1.0",
      win: channel.win,
      clock,
    });

    const updates: string[] = [];
    bridge.onHostContextChanged((ctx) => {
      updates.push(String(ctx.theme ?? ""));
    });

    channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/host-context-changed",
      params: {
        theme: "light",
        locale: "zh-CN",
        styles: { variables: { "--color-text-primary": "#111", "--font-sans": "Inter" } },
      },
    });
    channel.sendFromHost({
      jsonrpc: "2.0",
      method: "ui/notifications/host-context-changed",
      params: {
        theme: "dark",
        styles: { variables: { "--color-text-primary": "#eee" } },
      },
    });

    const ctx = bridge.getContext();
    assert.equal(ctx.theme, "dark");
    assert.equal(ctx.locale, "zh-CN");
    assert.equal(ctx.styles?.variables?.["--color-text-primary"], "#eee");
    assert.equal(ctx.styles?.variables?.["--font-sans"], "Inter");
    assert.deepEqual(updates, ["light", "dark"]);
    bridge.dispose();
  });
});
