// Minimal Node built-in declarations for tests (no @types/node in offline environment).

declare module "node:test" {
  export interface TestContext {
    test(name: string, fn: (t: TestContext) => void | Promise<void>): Promise<void>;
  }
  export function describe(name: string, fn: () => void | Promise<void>): void;
  export function it(name: string, fn: (t: TestContext) => void | Promise<void>): void;
  export function test(name: string, fn: (t: TestContext) => void | Promise<void>): void;
}

declare module "node:assert/strict" {
  export function ok(value: unknown, message?: string): asserts value;
  export function equal<T>(actual: unknown, expected: T, message?: string): asserts actual is T;
  export function notEqual(actual: unknown, expected: unknown, message?: string): void;
  export function deepEqual<T>(actual: unknown, expected: T, message?: string): asserts actual is T;
  export function match(str: string, regexp: RegExp, message?: string): void;
  export function doesNotMatch(str: string, regexp: RegExp, message?: string): void;
  export function throws(fn: () => unknown, error?: RegExp | ((err: unknown) => boolean), message?: string): void;
  export function doesNotThrow(fn: () => unknown, message?: string): void;
  export function rejects(block: Promise<unknown> | (() => Promise<unknown>), error?: RegExp | ((err: unknown) => boolean), message?: string): Promise<void>;
  export function fail(message?: string): never;
}

declare module "node:fs" {
  export function readFileSync(path: string, encoding: "utf8"): string;
  export function readFileSync(path: string): Uint8Array;
  export function readdirSync(path: string): string[];
  export function existsSync(path: string): boolean;
  export function statSync(path: string): { size: number; isFile(): boolean };
}

declare module "node:path" {
  export function resolve(...paths: string[]): string;
  export function join(...paths: string[]): string;
  export function dirname(path: string): string;
  export function basename(path: string, suffix?: string): string;
}

declare module "node:url" {
  export function fileURLToPath(url: string | URL): string;
}
