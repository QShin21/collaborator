// Records what a real `codex app-server` answers, as fixtures for the `collab-codex` crate.
//
// It runs a short scripted conversation against the stand-in model (plain turns, a turn with a
// shell command, an interrupted turn, a fork, a sub-agent, a compaction) and saves the
// app-server's answers and the rollout files it wrote. Paths are rewritten to /tmp/gate and
// long instruction texts are replaced by a marker, so the fixtures hold nothing of the machine
// they were made on and none of the host's prompts.
//
//   node tests/host/fixtures.mjs [--bin <dir>] [--codex <path>] [--out <dir>] [--dir <work dir>] [--keep]
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { run, sleep, startAppServer, startFakeModel, writeCodexHome } from './harness.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(here, '..', '..');
const arg = (name, fallback) => {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : fallback;
};
const exe = (stem) => (process.platform === 'win32' ? `${stem}.exe` : stem);
const binDir = path.resolve(arg('--bin', path.join(repo, 'target', 'debug')));
const codex = arg('--codex', process.env.CODEX_BIN || '/usr/lib/chatgpt/resources/codex');
const root = path.resolve(arg('--dir', fs.mkdtempSync(path.join(os.tmpdir(), 'collaborator-fixtures-'))));
const out = path.resolve(arg('--out', path.join(repo, 'crates', 'codex', 'tests', 'fixtures')));
const keep = process.argv.includes('--keep');
const dirs = { home: path.join(root, 'codex-home'), data: path.join(root, 'data'), programs: path.join(root, 'programs'), work: path.join(root, 'work'), logs: path.join(root, 'logs') };
for (const d of [dirs.work, dirs.logs, out]) fs.mkdirSync(d, { recursive: true });

// Everything that identifies this machine or this run's directory is rewritten.
// Long texts are the host's own instructions to its model; the fixtures keep only their place.
const MAX_TEXT = 400;
function scrub(value) {
  if (typeof value === 'string') {
    const text = value.split(root).join('/tmp/gate').split(os.homedir()).join('/home/user');
    return text.length > MAX_TEXT ? `<trimmed ${text.length} chars>` : text;
  }
  if (Array.isArray(value)) return value.map(scrub);
  if (value && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, scrub(v)]));
  return value;
}
const save = (name, value) => fs.writeFileSync(path.join(out, name), `${JSON.stringify(scrub(value), null, 1)}\n`);
const notes = {};

const model = await startFakeModel(dirs.logs, path.join(repo, 'tools'));
writeCodexHome(dirs.home, model.port);
const cli = path.join(binDir, exe('collaborator'));
const common = ['--data-dir', dirs.data, '--program-dir', dirs.programs, '--codex', codex, '--codex-home', dirs.home];
const installed = run(cli, ['install', ...common]);
if (installed.status !== 0) throw new Error(`install failed: ${installed.stdout}${installed.stderr}`);

const a = startAppServer(codex, dirs.home, dirs.logs, 'a');
save('initialize.json', await a.init());
await a.trustHooksInTestHome(dirs.work);
save('hooks-list.json', await a.req('hooks/list', { cwds: [dirs.work] }));
const options = { cwd: dirs.work, approvalPolicy: 'never', sandbox: 'read-only' };

// The main thread: plain, with a command, interrupted, plain.
const M = (await a.req('thread/start', options)).result.thread;
await a.turn(M.id, '第一轮：把导入改成支持断点续传');
const toolTurn = await a.turn(M.id, '第二轮：RUN_TOOL 跑一下测试');
notes.toolTurnStatus = toolTurn.status;
const slow = await a.req('turn/start', { threadId: M.id, input: [{ type: 'text', text: '第三轮：SLOW20000 这一轮会被打断' }] });
await sleep(1200);
await a.req('turn/interrupt', { threadId: M.id, turnId: slow.result.turn.id });
await a.waitFor((m) => m.method === 'turn/completed' && m.params?.turn?.id === slow.result.turn.id, 15000);
await a.turn(M.id, '第四轮：继续，先把失败的测试修好');

// Everything below is read by a second process, the way Collaborator's worker reads.
const r = startAppServer(codex, dirs.home, dirs.logs, 'reader');
await r.init();
const full = { threadId: M.id, itemsView: 'full', sortDirection: 'asc' };
save('thread-read.json', await r.req('thread/read', { threadId: M.id }));
save('thread-read-with-turns.json', await r.req('thread/read', { threadId: M.id, includeTurns: true }));
save('turns-full.json', await r.req('thread/turns/list', { ...full, limit: 50 }));
save('turns-summary.json', await r.req('thread/turns/list', { threadId: M.id, sortDirection: 'asc', limit: 50 }));
const page1 = await r.req('thread/turns/list', { ...full, limit: 2 });
save('turns-page-1.json', page1);
save('turns-page-2.json', await r.req('thread/turns/list', { ...full, limit: 2, cursor: page1.result?.nextCursor }));
save('items-list.json', await r.req('thread/items/list', { threadId: M.id, sortDirection: 'asc', limit: 100 }));
save('thread-read-unknown.json', await r.req('thread/read', { threadId: '00000000-0000-7000-8000-000000000000' }));
save('turns-unknown.json', await r.req('thread/turns/list', { threadId: '00000000-0000-7000-8000-000000000000', itemsView: 'full' }));
save('turns-bad-id.json', await r.req('thread/turns/list', { threadId: 'not-a-thread-id', itemsView: 'full' }));

// A turn in flight, seen from the second process.
const flying = a.turn(M.id, '第五轮：SLOW3000 再跑一遍完整测试');
await sleep(1200);
save('turns-in-flight.json', await r.req('thread/turns/list', { ...full, limit: 50 }));
save('thread-read-in-flight.json', await r.req('thread/read', { threadId: M.id }));
await flying;

// A fork.
const F = (await a.req('thread/fork', { threadId: M.id })).result.thread;
await a.turn(F.id, '分叉后的第一轮：换一个思路');
save('fork-thread-read.json', await r.req('thread/read', { threadId: F.id }));
save('fork-turns-full.json', await r.req('thread/turns/list', { threadId: F.id, itemsView: 'full', sortDirection: 'asc', limit: 50 }));

// A sub-agent started by the model.
const P = (await a.req('thread/start', options)).result.thread;
const before = a.notes.length;
const spawn = await a.turn(P.id, '请 SPAWN_AGENT 分头去查');
await sleep(1500);
const startedThreads = a.notes.slice(before).filter((n) => n.method === 'thread/started').map((n) => n.params.thread);
notes.spawnTurnStatus = spawn.status;
notes.threadsStartedDuringSpawn = startedThreads.map((t) => ({ parentThreadId: t.parentThreadId, source: t.source, agentNickname: !!t.agentNickname }));
notes.hooksDuringSpawn = a.notes.slice(before).filter((n) => n.method === 'hook/completed').map((n) => ({ event: n.params.run.eventName, thread: n.params.threadId === P.id ? 'parent' : 'other', status: n.params.run.status }));
await a.turn(P.id, 'EMPTY_REPLY 这一轮模型什么都不说');
const parentTurns = await r.req('thread/turns/list', { threadId: P.id, itemsView: 'full', sortDirection: 'asc', limit: 50 });
save('parent-turns-full.json', parentTurns);
// The host announces no new thread for a sub-agent; the parent's own history names it.
const spawnItem = (parentTurns.result?.data || []).flatMap((t) => t.items || []).find((i) => i.type === 'collabAgentToolCall');
const child = spawnItem?.receiverThreadIds?.[0] ? { id: spawnItem.receiverThreadIds[0] } : null;
if (child) {
  save('subagent-thread-read.json', await r.req('thread/read', { threadId: child.id }));
  save('subagent-turns-full.json', await r.req('thread/turns/list', { threadId: child.id, itemsView: 'full', sortDirection: 'asc', limit: 50 }));
}
save('thread-list.json', await r.req('thread/list', { limit: 20 }));

// A compaction.
const compact = await a.req('thread/compact/start', { threadId: M.id });
notes.compact = compact.error ?? 'accepted';
await sleep(2500);
save('turns-after-compaction.json', await r.req('thread/turns/list', { ...full, limit: 50 }));

// What Collaborator's own database saw, to tell which threads sent hook events.
await sleep(500);
try {
  const { DatabaseSync } = await import('node:sqlite');
  const d = new DatabaseSync(path.join(dirs.data, 'collaborator.db'), { readOnly: true });
  const rows = d.prepare('SELECT thread_id, name FROM event ORDER BY id').all();
  d.close();
  const label = (id) => (id === M.id ? 'main' : id === F.id ? 'fork' : id === P.id ? 'parent' : child && id === child.id ? 'subagent' : 'other');
  notes.hookEventsByThread = rows.reduce((acc, row) => ({ ...acc, [label(row.thread_id)]: [...(acc[label(row.thread_id)] || []), row.name] }), {});
} catch (error) {
  notes.hookEventsByThread = String(error);
}

await r.close();
await a.close();
model.stop();

// The rollout files, line by line, with the same rewriting.
const rollouts = [];
const walk = (dir) => {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full);
    else if (entry.name.endsWith('.jsonl')) rollouts.push(full);
  }
};
walk(path.join(dirs.home, 'sessions'));
const named = { [M.id]: 'main', [F.id]: 'fork', [P.id]: 'parent', ...(child ? { [child.id]: 'subagent' } : {}) };
for (const file of rollouts) {
  const id = Object.keys(named).find((key) => file.includes(key));
  if (!id) continue;
  const lines = fs.readFileSync(file, 'utf8').split('\n').filter(Boolean).map((line) => JSON.stringify(scrub(JSON.parse(line))));
  fs.writeFileSync(path.join(out, `rollout-${named[id]}.jsonl`), `${lines.join('\n')}\n`);
}
notes.ids = { main: M.id, fork: F.id, parent: P.id, subagent: child?.id ?? null };
notes.codexVersion = run(codex, ['--version']).stdout.trim().split(/\s+/).pop();
save('NOTES.json', notes);
run(path.join(dirs.programs, exe('collaborator')), ['uninstall', ...common, '--purge', '--yes']);
if (!keep) fs.rmSync(root, { recursive: true, force: true });
console.log(JSON.stringify(scrub(notes), null, 1));
console.log(`fixtures written to ${out}`);
process.exit(0);
