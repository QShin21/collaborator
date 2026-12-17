import type { HostCapabilities, HostContext, InitializeResult, ToolResult } from "./types";

export const BRIDGE_UNAVAILABLE_MESSAGE = "没能连上 Collaborator，请稍后再试。";
const INIT_TIMEOUT_MS = 3000;
const DEFAULT_REQUEST_TIMEOUT_MS = 30_000;
const SLOW_TOOL_TIMEOUT_MS = 45_000;

export interface MessageEventLike {
  source: unknown;
  data: unknown;
}

export interface ParentTargetLike {
  postMessage(message: unknown, targetOrigin: string): void;
}

export interface WindowLike {
  parent: ParentTargetLike | null;
  addEventListener(type: "message", listener: (event: MessageEventLike) => void): void;
  removeEventListener(type: "message", listener: (event: MessageEventLike) => void): void;
  requestAnimationFrame?(cb: () => void): number;
  cancelAnimationFrame?(id: number): void;
}

export interface ClockLike {
  now(): number;
  setTimeout(fn: () => void, ms: number): unknown;
  clearTimeout(id: unknown): void;
  setInterval(fn: () => void, ms: number): unknown;
  clearInterval(id: unknown): void;
}

export const systemClock: ClockLike = {
  now: () => Date.now(),
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (id) => globalThis.clearTimeout(id as ReturnType<typeof setTimeout>),
  setInterval: (fn, ms) => globalThis.setInterval(fn, ms),
  clearInterval: (id) => globalThis.clearInterval(id as ReturnType<typeof setInterval>),
};

export class BridgeError extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (err: BridgeError) => void;
  timer: unknown;
}

function isPlainObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

export function mergeHostContext(current: HostContext, patch: HostContext | null | undefined): HostContext {
  if (!patch || typeof patch !== "object" || Array.isArray(patch)) return current;
  const mergedVars =
    current.styles?.variables || patch.styles?.variables
      ? { ...(current.styles?.variables ?? {}), ...(patch.styles?.variables ?? {}) }
      : undefined;
  const mergedDims =
    current.containerDimensions || patch.containerDimensions
      ? { ...(current.containerDimensions ?? {}), ...(patch.containerDimensions ?? {}) }
      : undefined;
  const mergedInsets =
    current.safeAreaInsets || patch.safeAreaInsets
      ? { ...(current.safeAreaInsets ?? {}), ...(patch.safeAreaInsets ?? {}) }
      : undefined;

  return {
    ...current,
    ...patch,
    ...(mergedVars ? { styles: { ...(current.styles ?? {}), ...(patch.styles ?? {}), variables: mergedVars } } : {}),
    ...(mergedDims ? { containerDimensions: mergedDims } : {}),
    ...(mergedInsets ? { safeAreaInsets: mergedInsets } : {}),
  };
}

export function timeoutForTool(name: string, args: Record<string, unknown>): number {
  if (name === "snapshot") {
    const waitMs = typeof args.wait_ms === "number" && Number.isFinite(args.wait_ms) && args.wait_ms > 0 ? args.wait_ms : 0;
    return waitMs + 10_000;
  }
  if (name === "models" || name === "health") {
    return SLOW_TOOL_TIMEOUT_MS;
  }
  return DEFAULT_REQUEST_TIMEOUT_MS;
}

export interface BridgeOptions {
  appName: "collaborator-panel" | "collaborator-home";
  appVersion: string;
  win?: WindowLike;
  clock?: ClockLike;
}

export class Bridge {
  private readonly appName: string;
  private readonly appVersion: string;
  private readonly win: WindowLike;
  private readonly clock: ClockLike;
  private nextId = 1;
  private readonly pending = new Map<number, PendingRequest>();
  private hostCapabilities: HostCapabilities = {};
  private hostContext: HostContext = {};
  private tornDown = false;

  private readonly toolResultListeners = new Set<(structuredContent: unknown) => void>();
  private readonly toolCancelledListeners = new Set<(reason?: string) => void>();
  private readonly hostContextListeners = new Set<(ctx: HostContext) => void>();
  private readonly teardownListeners = new Set<(reason?: string) => void>();

  // Buffer early notifications that arrive between initialize() and controller mount.
  private bufferedToolResult: { has: boolean; value: unknown } = { has: false, value: undefined };
  private bufferedToolCancelled: { has: boolean; reason?: string } = { has: false };

  private resizeObserver: ResizeObserver | null = null;
  private resizeRafId: number | null = null;
  private lastSize: { width: number; height: number } | null = null;

  private readonly boundOnMessage: (event: MessageEventLike) => void;

  constructor(options: BridgeOptions) {
    this.appName = options.appName;
    this.appVersion = options.appVersion;
    this.win = options.win ?? (window as unknown as WindowLike);
    this.clock = options.clock ?? systemClock;
    this.boundOnMessage = (event) => this.handleMessage(event);
    this.win.addEventListener("message", this.boundOnMessage);
  }

  get supportsDraft(): boolean {
    const exp = this.hostCapabilities.experimental;
    return Boolean(exp && exp["openai/message"]);
  }

  getContext(): HostContext {
    return this.hostContext;
  }

  get isTornDown(): boolean {
    return this.tornDown;
  }

  onToolResult(fn: (structuredContent: unknown) => void): () => void {
    this.toolResultListeners.add(fn);
    if (this.bufferedToolResult.has) {
      const value = this.bufferedToolResult.value;
      this.bufferedToolResult = { has: false, value: undefined };
      fn(value);
    }
    return () => this.toolResultListeners.delete(fn);
  }

  onToolCancelled(fn: (reason?: string) => void): () => void {
    this.toolCancelledListeners.add(fn);
    if (this.bufferedToolCancelled.has) {
      const reason = this.bufferedToolCancelled.reason;
      this.bufferedToolCancelled = { has: false };
      fn(reason);
    }
    return () => this.toolCancelledListeners.delete(fn);
  }

  onHostContextChanged(fn: (ctx: HostContext) => void): () => void {
    this.hostContextListeners.add(fn);
    return () => this.hostContextListeners.delete(fn);
  }

  onTeardown(fn: (reason?: string) => void): () => void {
    this.teardownListeners.add(fn);
    return () => this.teardownListeners.delete(fn);
  }

  async initialize(): Promise<InitializeResult> {
    let result: InitializeResult = {};
    try {
      const raw = await this.request(
        "ui/initialize",
        {
          protocolVersion: "2026-01-26",
          appInfo: { name: this.appName, version: this.appVersion },
          appCapabilities: { availableDisplayModes: ["inline", "fullscreen"] },
        },
        INIT_TIMEOUT_MS,
      );
      if (isPlainObject(raw)) {
        result = raw as InitializeResult;
        if (isPlainObject(result.hostCapabilities)) {
          this.hostCapabilities = result.hostCapabilities;
        }
        if (isPlainObject(result.hostContext)) {
          this.hostContext = mergeHostContext(this.hostContext, result.hostContext);
          for (const listener of this.hostContextListeners) {
            listener(this.hostContext);
          }
        }
      }
    } catch {
      // Handshake failure or timeout must never stall the page (4.2.4).
      result = {};
    }
    this.notify("ui/notifications/initialized");
    return result;
  }

  async callTool<T extends object = Record<string, unknown>>(
    name: string,
    args: Record<string, unknown> = {},
  ): Promise<ToolResult<T>> {
    const timeoutMs = timeoutForTool(name, args);
    let raw: unknown;
    try {
      raw = await this.request("tools/call", { name, arguments: args }, timeoutMs);
    } catch (err) {
      const code = err instanceof BridgeError ? err.code : "bridge";
      return {
        ok: false,
        error: { code: code === "timeout" ? "timeout" : "bridge", message: BRIDGE_UNAVAILABLE_MESSAGE },
      };
    }

    if (!isPlainObject(raw)) {
      return { ok: false, error: { code: "bad_result", message: BRIDGE_UNAVAILABLE_MESSAGE } };
    }
    const sc = raw.structuredContent;
    if (!isPlainObject(sc) || typeof sc.ok !== "boolean") {
      return { ok: false, error: { code: "bad_result", message: BRIDGE_UNAVAILABLE_MESSAGE } };
    }
    if (sc.ok === false) {
      const errObj = isPlainObject(sc.error) ? sc.error : {};
      const code = typeof errObj.code === "string" && errObj.code ? errObj.code : "unknown";
      const message =
        typeof errObj.message === "string" && errObj.message ? errObj.message : BRIDGE_UNAVAILABLE_MESSAGE;
      return { ok: false, error: { code, message } };
    }
    return sc as { ok: true } & T;
  }

  async sendMessage(text: string, send: boolean): Promise<boolean> {
    const params: Record<string, unknown> = {
      role: "user",
      content: [{ type: "text", text }],
    };
    if (this.supportsDraft) {
      params._meta = { "openai/message": { target: "active", send } };
    }
    try {
      const raw = await this.request("ui/message", params, DEFAULT_REQUEST_TIMEOUT_MS);
      if (isPlainObject(raw) && raw.isError) {
        return false;
      }
      return true;
    } catch {
      return false;
    }
  }

  observeResize(element: Element): void {
    if (typeof ResizeObserver === "undefined" || this.tornDown) return;
    this.stopResizeObserver();
    const report = (): void => {
      this.resizeRafId = null;
      if (this.tornDown) return;
      const rect = element.getBoundingClientRect();
      const body = typeof document !== "undefined" ? document.body : null;
      const width = Math.ceil(rect.width);
      const height = Math.ceil(body ? body.scrollHeight : (element as HTMLElement).scrollHeight || rect.height);
      if (width <= 0 && height <= 0) return;
      if (this.lastSize && this.lastSize.width === width && this.lastSize.height === height) return;
      this.lastSize = { width, height };
      this.notify("ui/notifications/size-changed", { width, height });
    };
    const schedule = (): void => {
      if (this.resizeRafId !== null || this.tornDown) return;
      if (this.win.requestAnimationFrame) {
        this.resizeRafId = this.win.requestAnimationFrame(report);
      } else {
        report();
      }
    };
    this.resizeObserver = new ResizeObserver(schedule);
    this.resizeObserver.observe(element);
    if (typeof document !== "undefined" && document.body && document.body !== element) {
      this.resizeObserver.observe(document.body);
    }
    schedule();
  }

  dispose(): void {
    this.stopResizeObserver();
    this.win.removeEventListener("message", this.boundOnMessage);
    for (const [id, req] of this.pending) {
      this.clock.clearTimeout(req.timer);
      req.reject(new BridgeError("bridge", BRIDGE_UNAVAILABLE_MESSAGE));
      this.pending.delete(id);
    }
  }

  private stopResizeObserver(): void {
    if (this.resizeObserver) {
      this.resizeObserver.disconnect();
      this.resizeObserver = null;
    }
    if (this.resizeRafId !== null && this.win.cancelAnimationFrame) {
      this.win.cancelAnimationFrame(this.resizeRafId);
      this.resizeRafId = null;
    }
  }

  private post(message: Record<string, unknown>): void {
    if (!this.win.parent) {
      throw new BridgeError("bridge", BRIDGE_UNAVAILABLE_MESSAGE);
    }
    this.win.parent.postMessage(message, "*");
  }

  private notify(method: string, params?: Record<string, unknown>): void {
    if (!this.win.parent) return;
    const msg: Record<string, unknown> = { jsonrpc: "2.0", method };
    if (params !== undefined) {
      msg.params = params;
    }
    try {
      this.win.parent.postMessage(msg, "*");
    } catch {
      // Ignore postMessage failure on detached frames.
    }
  }

  request(method: string, params: Record<string, unknown>, timeoutMs = DEFAULT_REQUEST_TIMEOUT_MS): Promise<unknown> {
    if (this.tornDown) {
      return Promise.reject(new BridgeError("bridge", BRIDGE_UNAVAILABLE_MESSAGE));
    }
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = this.clock.setTimeout(() => {
        if (!this.pending.delete(id)) return;
        reject(new BridgeError("timeout", BRIDGE_UNAVAILABLE_MESSAGE));
      }, timeoutMs);

      this.pending.set(id, { resolve, reject, timer });
      try {
        this.post({ jsonrpc: "2.0", id, method, params });
      } catch (err) {
        this.pending.delete(id);
        this.clock.clearTimeout(timer);
        reject(err instanceof BridgeError ? err : new BridgeError("bridge", BRIDGE_UNAVAILABLE_MESSAGE));
      }
    });
  }

  private handleMessage(event: MessageEventLike): void {
    // Only accept messages sent directly by the embedding host window (4.1).
    if (!this.win.parent || event.source !== this.win.parent) return;
    const data = event.data;
    if (!isPlainObject(data) || data.jsonrpc !== "2.0") return;

    const hasId = data.id !== undefined && data.id !== null;
    const method = typeof data.method === "string" ? data.method : null;

    if (method !== null) {
      if (hasId) {
        this.handleHostRequest(data.id as string | number, method, data.params);
      } else {
        this.handleHostNotification(method, data.params);
      }
      return;
    }

    if (hasId && typeof data.id === "number") {
      const pending = this.pending.get(data.id);
      if (!pending) return;
      this.pending.delete(data.id);
      this.clock.clearTimeout(pending.timer);

      if (isPlainObject(data.error)) {
        const msg = typeof data.error.message === "string" ? data.error.message : BRIDGE_UNAVAILABLE_MESSAGE;
        pending.reject(new BridgeError("bridge", msg));
      } else {
        pending.resolve(data.result);
      }
    }
  }

  private handleHostRequest(id: string | number, method: string, params: unknown): void {
    if (method === "ui/resource-teardown") {
      this.tornDown = true;
      this.stopResizeObserver();
      const reason = isPlainObject(params) && typeof params.reason === "string" ? params.reason : undefined;
      for (const listener of this.teardownListeners) {
        try {
          listener(reason);
        } catch {
          // Teardown reply must still be delivered.
        }
      }
      try {
        this.post({ jsonrpc: "2.0", id, result: {} });
      } catch {
        // Ignore if host already closed the channel.
      }
      return;
    }

    try {
      this.post({
        jsonrpc: "2.0",
        id,
        error: { code: -32601, message: "Method not found" },
      });
    } catch {
      // Ignore if host already closed the channel.
    }
  }

  private handleHostNotification(method: string, params: unknown): void {
    switch (method) {
      case "ui/notifications/tool-input":
      case "ui/notifications/tool-input-partial":
        return;

      case "ui/notifications/tool-result": {
        const sc = isPlainObject(params) ? params.structuredContent : undefined;
        if (this.toolResultListeners.size === 0) {
          this.bufferedToolResult = { has: true, value: sc };
        } else {
          for (const listener of this.toolResultListeners) {
            listener(sc);
          }
        }
        return;
      }

      case "ui/notifications/tool-cancelled": {
        const reason = isPlainObject(params) && typeof params.reason === "string" ? params.reason : undefined;
        if (this.toolCancelledListeners.size === 0) {
          this.bufferedToolCancelled = { has: true, reason };
        } else {
          for (const listener of this.toolCancelledListeners) {
            listener(reason);
          }
        }
        return;
      }

      case "ui/notifications/host-context-changed": {
        if (isPlainObject(params)) {
          this.hostContext = mergeHostContext(this.hostContext, params as HostContext);
          for (const listener of this.hostContextListeners) {
            listener(this.hostContext);
          }
        }
        return;
      }

      default:
        return;
    }
  }
}
