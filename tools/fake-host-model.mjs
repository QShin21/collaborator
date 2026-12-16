// A stand-in for the model behind the ChatGPT desktop app, for tests.
//
// It speaks just enough of the OpenAI Responses API (server-sent events) for `codex` to run
// whole turns against it without a network or an account. What it answers is decided by the
// last user message:
//
//   SLOW<ms>     answer after <ms> milliseconds (to interrupt a turn, or to read it mid-flight)
//   RUN_TOOL     first ask for one harmless shell command, then answer
//   SPAWN_AGENT  first ask the host to start a sub-agent, then answer
//   EMPTY_REPLY  end the turn without saying anything
//   otherwise    a fixed sentence with a running number
//
// A script file (FAKE_SCRIPT, JSON: {"<text contained in the user message>": "<reply>"})
// overrides the fixed sentence.
//
// Environment: FAKE_PORT (0 = any), FAKE_PORTFILE (the chosen port is written there),
// FAKE_LOG (one JSON line per request: which tools the host offered, what the input held),
// FAKE_DUMP_DIR (every request body is written there as req-<n>.json).
import http from 'node:http';
import fs from 'node:fs';

const LOG = process.env.FAKE_LOG;
const PORTFILE = process.env.FAKE_PORTFILE;
const SCRIPT = process.env.FAKE_SCRIPT;
const DUMP_DIR = process.env.FAKE_DUMP_DIR;
const log = (o) => LOG && fs.appendFileSync(LOG, JSON.stringify({ t: Date.now(), ...o }) + '\n');
const script = () => { try { return JSON.parse(fs.readFileSync(SCRIPT, 'utf8')); } catch { return {}; } };
const textOf = (item) => (Array.isArray(item?.content) ? item.content.map((c) => c.text || '').join('') : typeof item?.content === 'string' ? item.content : '');

let n = 0;
function sse(res, events) {
  res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
  for (const e of events) res.write(`event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`);
  res.end();
}

http.createServer((req, res) => {
  let body = '';
  req.on('data', (c) => (body += c));
  req.on('end', () => {
    if (req.method === 'GET') {
      res.writeHead(200, { 'content-type': 'application/json' });
      return res.end(JSON.stringify({ object: 'list', data: [{ id: 'fake-gpt', object: 'model' }] }));
    }
    let request = {};
    try { request = JSON.parse(body); } catch { /* answered below like any other request */ }
    n += 1;
    const id = `resp_${n}`;
    const input = Array.isArray(request.input) ? request.input : [];
    const last = input[input.length - 1] || {};
    const users = input.filter((i) => i.type === 'message' && i.role === 'user');
    const lastUser = textOf(users[users.length - 1]);
    const whole = JSON.stringify(request);
    if (DUMP_DIR) {
      fs.mkdirSync(DUMP_DIR, { recursive: true });
      fs.writeFileSync(`${DUMP_DIR}/req-${n}.json`, JSON.stringify(request, null, 1));
    }
    log({
      n,
      lastUser: lastUser.slice(0, 200),
      toolNames: (request.tools || []).map((t) => t.name || t.type),
      developerTexts: input.filter((i) => i.type === 'message' && i.role === 'developer').map((i) => textOf(i).slice(0, 400)),
      mentionsCollaboratorTool: /"name":"(observe|snapshot|collaborator_thread|collaborator_home)"/.test(whole),
    });
    const done = (item) => sse(res, [
      { type: 'response.created', response: { id } },
      { type: 'response.output_item.done', item },
      { type: 'response.completed', response: { id, usage: { input_tokens: 10, input_tokens_details: null, output_tokens: 5, output_tokens_details: null, total_tokens: 15 } } },
    ]);
    const message = (text) => ({ type: 'message', role: 'assistant', id: `msg_${n}`, content: [{ type: 'output_text', text }] });
    const afterTool = /_output$/.test(last.type || '');

    if (!afterTool && /EMPTY_REPLY/.test(lastUser)) {
      return sse(res, [
        { type: 'response.created', response: { id } },
        { type: 'response.completed', response: { id, usage: { input_tokens: 10, input_tokens_details: null, output_tokens: 0, output_tokens_details: null, total_tokens: 10 } } },
      ]);
    }

    const slow = /SLOW(\d+)/.exec(lastUser);
    if (slow && !afterTool) return setTimeout(() => done(message(`慢回复完成。SLOWDONE-${n}`)), Number(slow[1]));

    if (!afterTool && /RUN_TOOL/.test(lastUser)) {
      const shell = (request.tools || []).find((t) => /^(shell|exec_command|shell_command|local_shell)$/.test(t.name || t.type || ''));
      const name = shell?.name || 'shell';
      const args = name === 'exec_command' ? { cmd: 'echo tool-ok' } : name === 'shell_command' ? { command: 'echo tool-ok' } : { command: ['bash', '-lc', 'echo tool-ok'] };
      return done({ type: 'function_call', id: `fc_${n}`, call_id: `call_${n}`, name, arguments: JSON.stringify(args) });
    }

    if (!afterTool && /SPAWN_AGENT/.test(lastUser)) {
      const args = { message: '子代理任务：用一句话回答' };
      return done({ type: 'function_call', id: `fc_${n}`, call_id: `call_${n}`, namespace: 'multi_agent_v1', name: 'spawn_agent', arguments: JSON.stringify(args) });
    }

    const scripted = Object.entries(script()).find(([needle]) => lastUser.includes(needle));
    done(message(scripted ? scripted[1] : afterTool ? `命令跑完了。DONE-${n}` : `这是假模型的回复。REPLY-${n}`));
  });
}).listen(Number(process.env.FAKE_PORT || 0), '127.0.0.1', function () {
  if (PORTFILE) fs.writeFileSync(PORTFILE, String(this.address().port));
  log({ listening: this.address().port });
});
