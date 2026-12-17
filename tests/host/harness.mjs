// Drives a real `codex app-server` over its stdio JSON-RPC, inside a throwaway configuration
// directory, so the host side of Collaborator can be tested without the desktop app's window.
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Start the stand-in model; resolves with { port, stop, requests() }. */
export async function startFakeModel(dir, toolsDir, extraEnv = {}) {
  const portFile = path.join(dir, 'fake-model.port');
  const logFile = path.join(dir, 'fake-model.log');
  fs.rmSync(portFile, { force: true });
  fs.writeFileSync(logFile, '');
  const child = spawn(process.execPath, [path.join(toolsDir, 'fake-host-model.mjs')], {
    env: { ...process.env, FAKE_PORT: '0', FAKE_PORTFILE: portFile, FAKE_LOG: logFile, ...extraEnv },
    stdio: 'ignore',
  });
  for (let i = 0; i < 100 && !fs.existsSync(portFile); i++) await sleep(50);
  const port = Number(fs.readFileSync(portFile, 'utf8'));
  const requests = () => fs.readFileSync(logFile, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l)).filter((e) => e.n);
  return { port, requests, stop: () => child.kill() };
}

/** A configuration directory whose only model provider is the stand-in. */
export function writeCodexHome(home, port) {
  fs.mkdirSync(home, { recursive: true });
  fs.writeFileSync(path.join(home, 'config.toml'), [
    'model = "fake-gpt"',
    'model_provider = "fake"',
    'approval_policy = "never"',
    'sandbox_mode = "read-only"',
    '',
    '[model_providers.fake]',
    'name = "Fake"',
    `base_url = "http://127.0.0.1:${port}/v1"`,
    'wire_api = "responses"',
    '',
  ].join('\n'));
}

/** Run a program to completion; returns { status, stdout, stderr }. */
export function run(program, args, env = {}) {
  const r = spawnSync(program, args, { env: { ...process.env, ...env }, encoding: 'utf8' });
  return { status: r.status, stdout: r.stdout || '', stderr: r.stderr || '' };
}

export function startAppServer(codex, home, logDir, tag) {
  const child = spawn(codex, ['app-server'], { env: { ...process.env, CODEX_HOME: home }, stdio: ['pipe', 'pipe', 'pipe'] });
  child.stderr.pipe(fs.createWriteStream(path.join(logDir, `app-server-${tag}.err`)));
  const notes = [];
  const pending = new Map();
  const waiters = [];
  let nextId = 1;
  readline.createInterface({ input: child.stdout }).on('line', (line) => {
    let m;
    try { m = JSON.parse(line); } catch { return; }
    if (m.id !== undefined && (m.result !== undefined || m.error !== undefined) && pending.has(m.id)) {
      const resolve = pending.get(m.id);
      pending.delete(m.id);
      return resolve(m);
    }
    if (m.method && m.id !== undefined) {
      // A request from the server to its client (an approval, an elicitation): decline.
      child.stdin.write(JSON.stringify({ id: m.id, error: { code: -32601, message: 'not supported by the test harness' } }) + '\n');
      return;
    }
    notes.push(m);
    for (const w of [...waiters]) {
      if (w.pred(m)) {
        waiters.splice(waiters.indexOf(w), 1);
        w.resolve(m);
      }
    }
  });
  const req = (method, params, timeout = 30000) => new Promise((resolve) => {
    const id = nextId++;
    pending.set(id, resolve);
    child.stdin.write(JSON.stringify({ method, id, params }) + '\n');
    setTimeout(() => {
      if (pending.has(id)) {
        pending.delete(id);
        resolve({ error: { message: `timeout waiting for ${method}` } });
      }
    }, timeout);
  });
  const notify = (method, params) => child.stdin.write(JSON.stringify({ method, params }) + '\n');
  const waitFor = (pred, timeout = 30000) => new Promise((resolve) => {
    const hit = notes.find(pred);
    if (hit) return resolve(hit);
    const w = { pred, resolve };
    waiters.push(w);
    setTimeout(() => {
      const i = waiters.indexOf(w);
      if (i >= 0) {
        waiters.splice(i, 1);
        resolve(null);
      }
    }, timeout);
  });
  const init = async () => {
    const r = await req('initialize', { clientInfo: { name: 'collaborator_tests', title: 'Collaborator tests', version: '0.0.0' }, capabilities: { experimentalApi: true } });
    notify('initialized', {});
    return r;
  };
  /** Start a turn and wait until it is over. */
  const turn = async (threadId, text, timeout = 40000) => {
    const before = notes.length;
    const started = Date.now();
    const r = await req('turn/start', { threadId, input: [{ type: 'text', text }] });
    const turnId = r.result?.turn?.id;
    const done = await waitFor((m) => m.method === 'turn/completed' && m.params?.turn?.id === turnId, timeout);
    return { turnId, error: r.error, status: done?.params?.turn?.status ?? null, notes: notes.slice(before), ms: Date.now() - started };
  };
  /**
   * Mark the hooks of this throwaway configuration as reviewed, the way a user does in the
   * app's hook review screen. Only ever used on a test directory created by these tests.
   */
  const trustHooksInTestHome = async (cwd) => {
    const list = async () => (await req('hooks/list', { cwds: [cwd] })).result?.data?.[0]?.hooks || [];
    const before = await list();
    const edits = before
      .filter((h) => h.trustStatus !== 'trusted' && h.trustStatus !== 'managed')
      .map((h) => ({ keyPath: `hooks.state.${JSON.stringify(h.key)}.trusted_hash`, value: h.currentHash, mergeStrategy: 'upsert' }));
    if (edits.length) await req('config/batchWrite', { edits, reloadUserConfig: true });
    return { before, after: await list() };
  };
  const close = async () => {
    child.stdin.end();
    await Promise.race([new Promise((r) => child.on('exit', r)), sleep(6000)]);
    if (child.exitCode === null) child.kill();
  };
  return { child, req, notify, waitFor, init, turn, trustHooksInTestHome, close, notes };
}
