// The host-integration gate.
//
// Installs Collaborator into a throwaway codex configuration directory, drives a real
// `codex app-server` with a stand-in model, and checks that what the host does reaches
// Collaborator's worker intact: every kind of hook, the right thread for each event, the panel
// tools, the queue that covers a worker that is not running, and removal.
//
//   node tests/host/gate.mjs [--bin <dir with the built programs>] [--codex <path>]
//                            [--dir <empty working directory>] [--keep]
//
// Nothing outside the working directory is touched; the user's own codex configuration is
// never read or written.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { DatabaseSync } from 'node:sqlite';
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
const root = path.resolve(arg('--dir', fs.mkdtempSync(path.join(os.tmpdir(), 'collaborator-gate-'))));
const keep = process.argv.includes('--keep');

const dirs = { home: path.join(root, 'codex-home'), data: path.join(root, 'data'), programs: path.join(root, 'programs'), work: path.join(root, 'work'), logs: path.join(root, 'logs') };
for (const d of [dirs.work, dirs.logs]) fs.mkdirSync(d, { recursive: true });

const results = [];
const observations = {};
function check(name, ok, detail) {
  results.push({ name, ok: !!ok });
  console.log(`${ok ? '  通过' : '  失败'}  ${name}${!ok && detail !== undefined ? `\n        ${JSON.stringify(detail)}` : ''}`);
}
const section = (title) => console.log(`\n${title}`);

const cli = path.join(binDir, exe('collaborator'));
const installed = path.join(dirs.programs, exe('collaborator'));
const common = ['--data-dir', dirs.data, '--program-dir', dirs.programs, '--codex', codex, '--codex-home', dirs.home];
const db = () => new DatabaseSync(path.join(dirs.data, 'collaborator.db'), { readOnly: true });
function events(threadId) {
  const d = db();
  try {
    return d.prepare('SELECT name, turn_id, delivery, detail, received_ms FROM event WHERE thread_id = ? ORDER BY id').all(threadId).map((r) => ({ ...r, detail: JSON.parse(r.detail) }));
  } finally {
    d.close();
  }
}
const names = (list) => list.map((e) => e.name).join(' ');
// The parent of a sub-agent. When the sub-agent is done just as the parent's turn ends, the host puts
// the result into that turn, the assistant goes on, and the turn stops a second time.
const onlyOwnTurn = (list, turnId) => /^UserPromptSubmit Stop( Stop)*$/.test(names(list)) && list.every((e) => e.turn_id === turnId);
function threadIds() {
  const d = db();
  try {
    return d.prepare('SELECT thread_id FROM thread ORDER BY first_seen_ms').all().map((r) => r.thread_id);
  } finally {
    d.close();
  }
}
function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}
async function until(pred, timeout = 8000) {
  const end = Date.now() + timeout;
  while (Date.now() < end) {
    try { if (await pred()) return true; } catch { /* the database may not exist yet */ }
    await sleep(100);
  }
  return false;
}
const hookRuns = (notes) => notes.filter((n) => n.method === 'hook/completed').map((n) => ({ event: n.params.run.eventName, handler: n.params.run.handlerType, status: n.params.run.status, entries: n.params.run.entries }));
const tool = async (server, threadId, name, args = {}) => {
  const r = await server.req('mcpServer/tool/call', { threadId, server: 'collaborator', tool: name, arguments: args });
  return r.result?.structuredContent ?? { transportError: r.error ?? r.result };
};
const threadOptions = { cwd: dirs.work, approvalPolicy: 'never', sandbox: 'read-only' };

const model = await startFakeModel(dirs.logs, path.join(repo, 'tools'));
writeCodexHome(dirs.home, model.port);
let a; let reader; let a2; let b;
try {
  // ------------------------------------------------------------------------------------------
  section('一、安装');
  check('构建产物齐全', fs.existsSync(cli) && fs.existsSync(path.join(binDir, exe('collaboratorw'))), { binDir });
  const version = run(codex, ['--version']).stdout.trim().split(/\s+/).pop();
  let r = run(cli, ['install', ...common]);
  fs.writeFileSync(path.join(dirs.logs, 'install.out'), r.stdout + r.stderr);
  check('安装命令成功', r.status === 0, r.stdout + r.stderr);
  const expected = [`[1/4] 复制程序到 ${dirs.programs} ... 完成`, `[2/4] 查找 ChatGPT 桌面应用自带的 codex ... 找到 ${version}`, '[3/4] 注册插件来源并安装插件 ... 完成', '[4/4] 检查安装结果 ... 通过', '程序已安装，监督尚未开启。', '2. 【必做】审阅并信任 Collaborator 的 5 个钩子。'];
  check('安装输出和设计稿一致', expected.every((line) => r.stdout.includes(line)), expected.filter((line) => !r.stdout.includes(line)));
  check('程序、插件和安装记录都在', [installed, path.join(dirs.programs, exe('collaboratorw')), path.join(dirs.data, 'install.json'), path.join(dirs.data, 'marketplace', 'plugins', 'collaborator', 'bin', exe('collaborator'))].every((f) => fs.existsSync(f)));
  const listing = JSON.parse(run(codex, ['plugin', 'list', '--json'], { CODEX_HOME: dirs.home }).stdout.replace(/^[^{]*/, ''));
  const entry = (listing.installed || []).find((p) => p.pluginId === 'collaborator@collaborator-local');
  check('宿主列出了插件，已启用', entry?.installed && entry?.enabled, listing);
  observations.pluginEntry = entry;
  r = run(installed, ['install', ...common]);
  check('从已安装的位置重复安装不报错', r.status === 0 && r.stdout.includes('[4/4] 检查安装结果 ... 通过'), r.stdout + r.stderr);

  // ------------------------------------------------------------------------------------------
  section('二、钩子登记与信任');
  a = startAppServer(codex, dirs.home, dirs.logs, 'a');
  const init = await a.init();
  check('app-server 启动', !!init.result, init.error);
  const trust = await a.trustHooksInTestHome(dirs.work);
  const mine = (list) => list.filter((h) => (h.sourcePath || '').includes('collaborator'));
  check('宿主认出 5 个钩子，都是 MCP 工具钩子', mine(trust.before).length === 5 && mine(trust.before).every((h) => h.handlerType === 'mcpTool'), trust.before.map((h) => `${h.eventName} ${h.handlerType} ${h.trustStatus}`));
  check('审阅之前都不是已信任', mine(trust.before).every((h) => h.trustStatus !== 'trusted'), trust.before.map((h) => h.trustStatus));
  check('审阅之后 5 个都已信任', mine(trust.after).length === 5 && mine(trust.after).every((h) => h.trustStatus === 'trusted'), trust.after.map((h) => `${h.eventName} ${h.trustStatus}`));
  observations.hookKeys = mine(trust.after).map((h) => ({ event: h.eventName, key: h.key, timeoutSec: h.timeoutSec, source: h.source }));
  const servers = await a.req('mcpServerStatus/list', {});
  const mcp = (servers.result?.data || []).find((s) => s.name === 'collaborator');
  check('宿主启动了 Collaborator 的 MCP 服务', !!mcp, servers.result ?? servers.error);
  observations.mcpServerTools = mcp ? Object.keys(mcp.tools || {}) : null;

  // ------------------------------------------------------------------------------------------
  section('三、钩子到达后台，线程不串');
  const A = (await a.req('thread/start', threadOptions)).result.thread;
  const a1 = await a.turn(A.id, '你好，这是 A 线程第一轮');
  check('A 线程第一轮正常结束', a1.status === 'completed', a1);
  const runsA1 = hookRuns(a1.notes);
  check('宿主报告三个钩子都执行成功', ['sessionStart', 'userPromptSubmit', 'stop'].every((e) => runsA1.some((h) => h.event === e && h.status === 'completed')), runsA1);
  check('钩子没有给用户留下任何提示（未配置时保持安静）', runsA1.every((h) => (h.entries || []).length === 0), runsA1);
  await until(() => events(A.id).length >= 3);
  let ea = events(A.id);
  check('后台记下了 SessionStart、UserPromptSubmit、Stop', names(ea) === 'SessionStart UserPromptSubmit Stop', names(ea));
  // The very first event finds no worker running: it is queued, the worker is started, and
  // the event is taken in from the queue.
  check('第一个事件拉起了后台并补录，后台起来之后经 MCP 工具钩子直接送到', ea[0].delivery === 'queue' && ea.at(-1).delivery === 'mcp_tool', ea.map((e) => e.delivery));
  check('轮次标识和宿主的一致', ea[1].turn_id === a1.turnId && ea[2].turn_id === a1.turnId, { host: a1.turnId, got: ea.map((e) => e.turn_id) });
  check('用户输入和助手最后一条消息都带到了', ea[1].detail.prompt === '你好，这是 A 线程第一轮' && /REPLY-\d+/.test(ea[2].detail.last_assistant_message || ''), ea.map((e) => e.detail));
  check('SessionStart 带了来源、目录和记录文件位置', ea[0].detail.source === 'startup' && ea[0].detail.cwd === dirs.work && !!ea[0].detail.transcript_path, ea[0].detail);

  const B = (await a.req('thread/start', threadOptions)).result.thread;
  // Two threads at once, served by the one MCP server process.
  const [a2turn, b1] = await Promise.all([a.turn(A.id, 'A 线程第二轮 SLOW600'), a.turn(B.id, 'B 线程第一轮 SLOW300')]);
  check('两条线程同时进行，都正常结束', a2turn.status === 'completed' && b1.status === 'completed', { a: a2turn.status, b: b1.status });
  await until(() => events(A.id).length >= 5 && events(B.id).length >= 3);
  ea = events(A.id);
  const eb = events(B.id);
  check('A 线程的事件只属于 A', names(ea) === 'SessionStart UserPromptSubmit Stop UserPromptSubmit Stop' && ea[3].turn_id === a2turn.turnId && ea[3].detail.prompt.startsWith('A 线程第二轮'), names(ea));
  check('B 线程的事件只属于 B', names(eb) === 'SessionStart UserPromptSubmit Stop' && eb[1].turn_id === b1.turnId && eb[1].detail.prompt.startsWith('B 线程第一轮'), names(eb));

  // A turn that ends without a final message: the Stop hook has nothing to put into its
  // `last_assistant_message` template, and must still arrive.
  const silent = await a.turn(B.id, 'EMPTY_REPLY 这一轮模型什么都不说');
  await until(() => events(B.id).length >= 5);
  const silentStop = events(B.id).filter((e) => e.turn_id === silent.turnId && e.name === 'Stop')[0];
  check('模型什么都没说的一轮，Stop 照样送到', silent.status === 'completed' && !!silentStop && hookRuns(silent.notes).every((h) => h.status === 'completed'), { status: silent.status, runs: hookRuns(silent.notes), got: names(events(B.id)) });
  observations.silentStopDetail = silentStop?.detail;

  const fork = await a.req('thread/fork', { threadId: A.id });
  const C = fork.result?.thread;
  check('从 A 分叉出 C', !!C && C.id !== A.id, fork.error);
  if (C) {
    const c1 = await a.turn(C.id, 'C 是从 A 分叉出来的');
    await until(() => events(C.id).length >= 3);
    const ec = events(C.id);
    check('分叉线程的事件记在自己名下', c1.status === 'completed' && names(ec) === 'SessionStart UserPromptSubmit Stop' && events(A.id).length === 5, { c: names(ec), a: events(A.id).length });
    observations.forkSessionStart = ec[0]?.detail;
    observations.forkedFromId = C.forkedFromId;
  }

  // ------------------------------------------------------------------------------------------
  section('四、打断');
  const started = await a.req('turn/start', { threadId: B.id, input: [{ type: 'text', text: 'SLOW20000 这一轮会被打断' }] });
  const slowTurn = started.result?.turn?.id;
  await sleep(1500);
  await a.req('turn/interrupt', { threadId: B.id, turnId: slowTurn });
  const interrupted = await a.waitFor((m) => m.method === 'turn/completed' && m.params?.turn?.id === slowTurn, 15000);
  check('这一轮以"已打断"结束', interrupted?.params?.turn?.status === 'interrupted', interrupted?.params?.turn?.status);
  await until(() => events(B.id).some((e) => e.name === 'Interrupt'));
  const interrupt = events(B.id).find((e) => e.name === 'Interrupt');
  check('后台收到 Interrupt，轮次标识正确', interrupt?.turn_id === slowTurn, events(B.id).map((e) => `${e.name}:${e.turn_id}`));

  // ------------------------------------------------------------------------------------------
  section('五、子代理不采集');
  const S = (await a.req('thread/start', threadOptions)).result.thread;
  const s1 = await a.turn(S.id, '请 SPAWN_AGENT 分头去查');
  await sleep(1500); // the sub-agent runs on after its parent's turn
  const parentTurns = await a.req('thread/turns/list', { threadId: S.id, itemsView: 'full', sortDirection: 'asc' });
  const spawned = (parentTurns.result?.data || []).flatMap((t) => t.items || []).find((i) => i.type === 'collabAgentToolCall')?.receiverThreadIds?.[0];
  check('这一轮里模型确实起了一个子代理', s1.status === 'completed' && !!spawned, parentTurns.error ?? s1.status);
  check('宿主对子代理线程也触发了钩子', a.notes.some((n) => n.method === 'hook/completed' && n.params?.threadId === spawned), spawned);
  await until(() => events(S.id).length >= 3);
  const own = events(S.id);
  check('父线程只有自己的事件', onlyOwnTurn(own.slice(1), s1.turnId) && own[0].name === 'SessionStart', { turn: s1.turnId, got: own.map((e) => `${e.name}:${e.turn_id}`) });
  check('子代理线程没有被登记，也没有任何事件', !threadIds().includes(spawned) && events(spawned ?? 'none').length === 0 && threadIds().length === 4, threadIds());

  // ------------------------------------------------------------------------------------------
  section('六、面板工具');
  const opened = await tool(a, A.id, 'collaborator_thread');
  check('打开面板：拿到令牌和这条线程的快照', opened.ok === true && typeof opened.token === 'string' && opened.snapshot?.known === true, opened);
  const snap = await tool(a, A.id, 'snapshot', { token: opened.token });
  check('带令牌取快照', snap.ok === true && !!snap.snapshot, snap);
  const noToken = await tool(a, A.id, 'snapshot', {});
  check('不带令牌：拒绝，不给内容', noToken.ok === false && noToken.error?.code === 'bad_token' && !('snapshot' in noToken), noToken);
  const wrongThread = await tool(a, B.id, 'snapshot', { token: opened.token });
  check('拿 A 的令牌在 B 线程里用：拒绝', wrongThread.ok === false && wrongThread.error?.code === 'thread_mismatch' && !('snapshot' in wrongThread), wrongThread);
  const forged = await tool(a, A.id, 'snapshot', { token: `${opened.token.slice(0, -4)}0000` });
  check('伪造的令牌：拒绝', forged.ok === false && forged.error?.code === 'bad_token', forged);
  const health = await tool(a, A.id, 'health');
  check('诊断信息可取', health.ok === true && health.pid > 0 && health.database?.threads === 4, health);
  observations.hostFacts = health.host;
  check('后台知道宿主的 codex 在哪', health.host?.codex_path === fs.realpathSync(codex) || health.host?.codex_path === codex, health.host);
  const resources = await a.req('mcpServer/resource/read', { threadId: A.id, server: 'collaborator', uri: `ui://collaborator/panel-${entry?.version}.html` });
  check('面板页面可读', (resources.result?.contents?.[0]?.text || '').includes('<'), resources.error ?? Object.keys(resources.result || {}));

  // ------------------------------------------------------------------------------------------
  section('七、另一个进程读对话历史');
  reader = startAppServer(codex, dirs.home, dirs.logs, 'reader');
  const t0 = Date.now();
  await reader.init();
  observations.readerStartMs = Date.now() - t0;
  const readTurns = async () => {
    const t = Date.now();
    const res = await reader.req('thread/turns/list', { threadId: A.id, itemsView: 'full', sortDirection: 'asc', limit: 50 });
    const turns = res.result?.data || [];
    const last = turns[turns.length - 1];
    return { ms: Date.now() - t, count: turns.length, lastStatus: last?.status, lastItems: (last?.items || []).map((i) => `${i.type}:${(i.text ?? i.content?.[0]?.text ?? '').slice(0, 24)}`), error: res.error };
  };
  const before = events(A.id).length;
  const a3 = a.turn(A.id, 'A 线程第三轮 SLOW2500');
  await sleep(1200);
  const mid = await readTurns();
  check('一轮进行中：读到了这一轮的用户消息', mid.count === 3 && mid.lastItems.some((i) => i.startsWith('userMessage:A 线程第三轮')), mid);
  observations.readMidTurn = mid;
  const stopStarted = await a.waitFor((m) => m.method === 'hook/started' && m.params?.run?.eventName === 'stop' && m.params?.threadId === A.id && a.notes.indexOf(m) > 0 && m.params?.turnId !== a2turn.turnId && m.params?.turnId !== a1.turnId, 20000);
  const atStop = await readTurns();
  observations.readAtStopHook = { sawStopHookStart: !!stopStarted, ...atStop };
  const a3done = await a3;
  const afterStop = await readTurns();
  observations.readRightAfterTurn = afterStop;
  await sleep(600);
  const settled = await readTurns();
  check('一轮结束后：读到了助手的回复', settled.lastItems.some((i) => i.startsWith('agentMessage:慢回复完成')), settled);
  observations.readSettled = settled;
  check('读历史不会触发钩子', a3done.status === 'completed' && events(A.id).length === before + 2, { before, after: events(A.id).length });
  await reader.close();
  reader = null;

  // ------------------------------------------------------------------------------------------
  section('八、后台进程不在时不丢事件');
  const pidBefore = health.pid;
  process.kill(pidBefore, 'SIGKILL'); // the worker this test's own install started
  await sleep(300);
  const countBefore = events(A.id).length;
  const a4 = await a.turn(A.id, 'A 线程第四轮，后台刚被杀掉');
  check('后台不在时对话照常进行', a4.status === 'completed' && hookRuns(a4.notes).every((h) => h.status === 'completed'), hookRuns(a4.notes));
  await until(() => events(A.id).length >= countBefore + 2);
  const tail = events(A.id).slice(countBefore);
  check('这一轮的两个事件一个不少，顺序没乱', names(tail) === 'UserPromptSubmit Stop' && tail.every((e) => e.turn_id === a4.turnId), tail.map((e) => `${e.name}:${e.delivery}`));
  check('至少一个事件是从待处理队列补录的', tail.some((e) => e.delivery === 'queue'), tail.map((e) => e.delivery));
  const healthAfter = await tool(a, A.id, 'health');
  check('后台被自动拉起，换了进程，数据还在', healthAfter.ok === true && healthAfter.pid !== pidBefore && healthAfter.database?.threads === 4 && healthAfter.pending_events === 0, healthAfter);
  const reopened = await tool(a, A.id, 'snapshot', { token: opened.token });
  check('重启前签发的面板令牌仍然有效', reopened.ok === true, reopened);

  // ------------------------------------------------------------------------------------------
  section('九、压缩');
  const compact = await a.req('thread/compact/start', { threadId: A.id });
  observations.compactRequest = compact.error ?? 'accepted';
  if (!compact.error) {
    const compacted = await until(() => events(A.id).some((e) => e.name === 'PostCompact'), 15000);
    check('压缩之后后台收到 PostCompact', compacted, names(events(A.id)));
    observations.postCompact = events(A.id).find((e) => e.name === 'PostCompact');
  } else {
    console.log(`  跳过  这个版本的宿主没有接受压缩请求：${JSON.stringify(compact.error)}`);
  }

  // ------------------------------------------------------------------------------------------
  section('十、应用重启后恢复线程');
  await a.close();
  a = null;
  a2 = startAppServer(codex, dirs.home, dirs.logs, 'a2');
  await a2.init();
  const resumed = await a2.req('thread/resume', { threadId: A.id });
  check('恢复 A 线程', resumed.result?.thread?.id === A.id, resumed.error);
  const countResume = events(A.id).length;
  const a5 = await a2.turn(A.id, '重启之后 A 线程接着聊');
  await until(() => events(A.id).length >= countResume + 3);
  const afterResume = events(A.id).slice(countResume);
  check('恢复后的事件仍记在 A 名下，来源是 resume', a5.status === 'completed' && names(afterResume) === 'SessionStart UserPromptSubmit Stop' && afterResume[0].detail.source === 'resume', afterResume.map((e) => `${e.name}:${e.detail.source ?? ''}`));
  check('钩子信任跨重启保留', hookRuns(a5.notes).length >= 3, hookRuns(a5.notes));

  // ------------------------------------------------------------------------------------------
  section('十一、GPT 看不到 Collaborator 的工具');
  const seen = model.requests();
  check('发给模型的请求里没有 Collaborator 的任何工具', seen.length > 0 && seen.every((q) => !q.mentionsCollaboratorTool), seen.filter((q) => q.mentionsCollaboratorTool).map((q) => q.toolNames));
  check('未配置时没有往对话里加任何内容', seen.every((q) => !(q.developerTexts || []).some((t) => t.includes('Collaborator'))), seen.flatMap((q) => q.developerTexts || []).filter((t) => t.includes('Collaborator')));
  await a2.close();
  a2 = null;

  // ------------------------------------------------------------------------------------------
  section('十二、退路：命令钩子');
  r = run(installed, ['install', ...common, '--hooks', 'command']);
  check('切到命令钩子：安装成功', r.status === 0, r.stdout + r.stderr);
  b = startAppServer(codex, dirs.home, dirs.logs, 'b');
  await b.init();
  const trustB = await b.trustHooksInTestHome(dirs.work);
  check('钩子内容变了，宿主要求重新审阅', mine(trustB.before).length === 5 && mine(trustB.before).every((h) => h.handlerType === 'command' && h.trustStatus !== 'trusted'), trustB.before.map((h) => `${h.eventName} ${h.handlerType} ${h.trustStatus}`));
  const D = (await b.req('thread/start', threadOptions)).result.thread;
  const d1 = await b.turn(D.id, '命令钩子下的第一轮');
  await until(() => events(D.id).length >= 3);
  const ed = events(D.id);
  check('命令钩子同样把三个事件送到后台', d1.status === 'completed' && names(ed) === 'SessionStart UserPromptSubmit Stop' && ed.slice(1).every((e) => e.delivery === 'command'), { events: ed.map((e) => `${e.name}:${e.delivery}`), runs: hookRuns(d1.notes) });
  check('命令钩子带的内容一样完整', ed[1]?.detail.prompt === '命令钩子下的第一轮' && ed[1]?.turn_id === d1.turnId && /REPLY-\d+/.test(ed[2]?.detail.last_assistant_message || ''), ed.map((e) => e.detail));
  // Over command hooks a sub-agent's event carries its parent's session id.
  const countThreads = threadIds().length;
  const d2 = await b.turn(D.id, '命令钩子下 SPAWN_AGENT 分头去查');
  await sleep(1500);
  await until(() => events(D.id).length >= 5);
  const tailD = events(D.id).slice(3);
  check('命令钩子下，子代理的事件没有混进父线程', d2.status === 'completed' && onlyOwnTurn(tailD, d2.turnId) && threadIds().length === countThreads, { turn: d2.turnId, tail: tailD.map((e) => `${e.name}:${e.turn_id}`), threads: threadIds().length, countThreads });
  await b.close();
  b = null;

  // ------------------------------------------------------------------------------------------
  section('十三、卸载');
  r = run(installed, ['uninstall', ...common, '--yes']);
  fs.writeFileSync(path.join(dirs.logs, 'uninstall.out'), r.stdout + r.stderr);
  check('卸载成功', r.status === 0, r.stdout + r.stderr);
  const expectedOut = ['[1/3] 停止后台进程并取消随登录启动 ... 完成', '[2/3] 移除插件 ... 完成', '[3/3] 删除程序文件和已保存的密钥 ... 完成', `已卸载。本机数据保留在 ${dirs.data}，`];
  check('卸载输出和设计稿一致', expectedOut.every((line) => r.stdout.includes(line)), expectedOut.filter((line) => !r.stdout.includes(line)));
  const after = JSON.parse(run(codex, ['plugin', 'list', '--json'], { CODEX_HOME: dirs.home }).stdout.replace(/^[^{]*/, ''));
  check('宿主里不再有这个插件', !(after.installed || []).some((p) => p.name === 'collaborator'), after);
  check('程序文件删了，本机数据留着', !fs.existsSync(dirs.programs) && fs.existsSync(path.join(dirs.data, 'collaborator.db')) && !fs.existsSync(path.join(dirs.data, 'marketplace')));
  check('后台进程已停', !alive(healthAfter.pid), healthAfter.pid);
  r = run(cli, ['install', ...common]);
  const purge = run(installed, ['uninstall', ...common, '--purge', '--yes']);
  check('--purge 连本机数据一起删除', r.status === 0 && purge.status === 0 && !fs.existsSync(dirs.data) && purge.stdout.includes('已卸载，本机数据已全部删除。'), purge.stdout + purge.stderr);
} catch (error) {
  check('测试脚本自身没有出错', false, String(error?.stack || error));
} finally {
  for (const server of [a, reader, a2, b]) if (server) await server.close();
  model.stop();
}

fs.writeFileSync(path.join(dirs.logs, 'observations.json'), JSON.stringify(observations, null, 1));
const failed = results.filter((x) => !x.ok);
console.log(`\n共 ${results.length} 项检查，通过 ${results.length - failed.length} 项，失败 ${failed.length} 项。`);
console.log(`观察记录：${path.join(dirs.logs, 'observations.json')}`);
if (!keep && failed.length === 0) fs.rmSync(root, { recursive: true, force: true });
else console.log(`现场保留在：${root}`);
process.exit(failed.length ? 1 : 0);
