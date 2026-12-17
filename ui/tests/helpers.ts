import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { ClockLike, MessageEventLike, ParentTargetLike, WindowLike } from "../src/bridge";

const testsDir = path.dirname(fileURLToPath(import.meta.url));
// When bundled into ui/.cache/tests/, go up two levels to ui/.
export const uiRoot = path.resolve(testsDir, "../..");
export const fixturesDir = path.join(uiRoot, "fixtures");

export function loadFixture<T = unknown>(name: string): T {
  const file = name.endsWith(".json") ? name : `${name}.json`;
  return JSON.parse(fs.readFileSync(path.join(fixturesDir, file), "utf8")) as T;
}

export function listFixtures(prefix: string): string[] {
  return fs
    .readdirSync(fixturesDir)
    .filter((f) => f.startsWith(prefix) && f.endsWith(".json"))
    .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))
    .map((f) => f.slice(0, -5));
}

interface ScheduledTask {
  id: number;
  at: number;
  intervalMs: number | null;
  fn: () => void;
  cleared: boolean;
}

export class FakeClock implements ClockLike {
  private currentMs: number;
  private nextId = 1;
  private readonly tasks: ScheduledTask[] = [];

  constructor(startMs = 1_700_000_000_000) {
    this.currentMs = startMs;
  }

  now(): number {
    return this.currentMs;
  }

  setTimeout(fn: () => void, ms: number): number {
    const id = this.nextId++;
    this.tasks.push({ id, at: this.currentMs + Math.max(0, ms), intervalMs: null, fn, cleared: false });
    return id;
  }

  clearTimeout(id: unknown): void {
    const task = this.tasks.find((t) => t.id === id);
    if (task) task.cleared = true;
  }

  setInterval(fn: () => void, ms: number): number {
    const id = this.nextId++;
    const step = Math.max(1, ms);
    this.tasks.push({ id, at: this.currentMs + step, intervalMs: step, fn, cleared: false });
    return id;
  }

  clearInterval(id: unknown): void {
    this.clearTimeout(id);
  }

  async tick(ms: number): Promise<void> {
    const target = this.currentMs + ms;
    while (true) {
      await flushMicrotasks();
      let next: ScheduledTask | null = null;
      for (const task of this.tasks) {
        if (task.cleared) continue;
        if (task.at <= target && (!next || task.at < next.at || (task.at === next.at && task.id < next.id))) {
          next = task;
        }
      }
      if (!next) break;
      this.currentMs = next.at;
      if (next.intervalMs !== null) {
        next.at += next.intervalMs;
      } else {
        next.cleared = true;
      }
      next.fn();
      await flushMicrotasks();
    }
    this.currentMs = target;
    await flushMicrotasks();
  }
}

export async function flushMicrotasks(rounds = 8): Promise<void> {
  for (let i = 0; i < rounds; i++) {
    await Promise.resolve();
  }
}

export interface RpcMessage {
  jsonrpc: "2.0";
  id?: number | string;
  method?: string;
  params?: Record<string, unknown>;
  result?: unknown;
  error?: { code: number; message: string };
}

export class FakeHostChannel {
  readonly sentToHost: RpcMessage[] = [];
  private readonly listeners = new Set<(event: MessageEventLike) => void>();
  readonly parent: ParentTargetLike;
  readonly win: WindowLike;
  onPageMessage: ((msg: RpcMessage) => void) | null = null;

  constructor() {
    this.parent = {
      postMessage: (message: unknown) => {
        const msg = message as RpcMessage;
        this.sentToHost.push(msg);
        if (this.onPageMessage) this.onPageMessage(msg);
      },
    };
    this.win = {
      parent: this.parent,
      addEventListener: (_type, listener) => {
        this.listeners.add(listener);
      },
      removeEventListener: (_type, listener) => {
        this.listeners.delete(listener);
      },
    };
  }

  sendFromHost(data: unknown, source: unknown = this.parent): void {
    const event: MessageEventLike = { source, data };
    for (const listener of [...this.listeners]) {
      listener(event);
    }
  }
}
