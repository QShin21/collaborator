"""Local MCP Apps entrypoints for Banxing's settings and per-task controls."""
from __future__ import annotations

import argparse
import hashlib
import json
import secrets
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

from . import companion
from .config import Settings
from .context import appserver, rollout
from .textutil import clip, redact
from .ui import strings
from .watch import vault

MIME = "text/html;profile=mcp-app"
ENTRIES = {"open_settings": ("global", "ui://banxing/settings"),
           "open_watch": ("thread", "ui://banxing/watch")}
CAPABILITIES = {"tools": {}, "resources": {}}
PROTOCOL = "2025-11-25"


def tool(name, title, fields=None, *, reads=True, deletes=False):
    schema = {"type": "object", "properties": fields or {}, "required": list(fields or {}),
              "additionalProperties": False}
    ui = {"visibility": ["app"]}
    metadata = {"ui": ui}
    if name in ENTRIES:
        scope, uri = ENTRIES[name]
        ui["resourceUri"] = uri
        metadata["openai/ui"] = {"entrypoints": [{"type": scope}]}
    return {"name": name, "title": title, "description": title, "inputSchema": schema,
            "annotations": {"readOnlyHint": reads, "destructiveHint": deletes}, "_meta": metadata}


TOKEN = {"token": {"type": "string"}}
TOOLS = [
    tool("open_settings", "伴行"),
    tool("open_watch", "伴行"),
    tool("panel_state", "读取伴行状态", {**TOKEN, "modelOnly": {"type": "boolean"}}),
    tool("edit_model", "打开本机模型设置", TOKEN, reads=False),
    tool("start_watch", "开启当前任务旁听",
         {**TOKEN, "first": {"type": "integer", "minimum": 1}, "route": {"type": "string"}},
         reads=False),
    tool("end_watch", "结束旁听并清除本机任务账本", TOKEN, reads=False, deletes=True),
]


@dataclass
class Task:
    title: str
    hook_ready: bool


def lookup_task(settings, selected):
    """Check only metadata through the public App Server. Never hydrate user messages."""
    command = appserver.find_command(settings.get("codex_command") or "")
    if not selected or not command:
        return None
    server = appserver.AppServer(command, timeout=4.0)
    try:
        result = server.request("thread/read", {"threadId": selected, "includeTurns": False})
        thread = result.get("thread")
        if (not isinstance(thread, dict) or thread.get("id") != selected or thread.get("ephemeral")
                or not isinstance(thread.get("path"), str) or not thread["path"]):
            return None
        rollout.session_path(thread["path"], selected)
        cwd = thread.get("cwd") or str(Path.cwd())
        try:
            result = server.request("hooks/list", {"cwds": [cwd]})
            hook_ready = any(hook.get("pluginId") == "banxing@banxing-local" and hook.get("enabled")
                             and hook.get("eventName") == "stop"
                             and hook.get("trustStatus") in {"managed", "trusted"}
                             for row in result.get("data", []) for hook in row.get("hooks", []))
        except appserver.AppServerError:
            hook_ready = False
        title = redact(clip(str(thread.get("name") or "当前任务"), 96))[0]
        return Task(title, hook_ready)
    except (OSError, ValueError, appserver.AppServerError):
        return None
    finally:
        server.close()


def route_id(config):
    encoded = json.dumps(companion.pinned_model(config), sort_keys=True).encode("utf-8")
    return hashlib.sha256(encoded).hexdigest()


def reply(data, *, error=False):
    # Panel details, ledger and tokens go only to the component.
    answer = "伴行操作未完成。" if error else "伴行面板已响应。"
    return {"content": [{"type": "text", "text": answer}],
            "_meta": {"banxing": data}, **({"isError": True} if error else {})}


class Panel:
    def __init__(self, launcher):
        self.launcher = launcher
        self.editor = None
        self.views = {}
        self.resources = [{"uri": uri, "name": "伴行", "mimeType": MIME}
                          for _, uri in ENTRIES.values()]
        self.template = launcher.with_name("panel.html").read_text(encoding="utf-8")
        manifest = launcher.parent / ".codex-plugin" / "plugin.json"
        self.info = {"name": "banxing-panel", "title": "伴行",
                     "version": json.loads(manifest.read_text(encoding="utf-8"))["version"]}

    def resource(self, uri):
        for scope, found in ENTRIES.values():
            if uri == found:
                return {"contents": [{"uri": uri, "name": "伴行", "mimeType": MIME,
                                      "text": self.template.replace("__BANXING_VIEW__", scope),
                                      "_meta": {"ui": {"csp": {"connectDomains": [], "resourceDomains": []}},
                                                "openai/ui": {"availableDisplayModes": ["inline", "fullscreen"]}}}]}
        raise ValueError("找不到伴行面板。")

    def state(self, settings, scope, selected, token, task=None):
        config = settings.model_config()
        exit_code = self.editor.poll() if self.editor is not None else 0
        data = {"token": token, "scope": scope,
                "model": {"provider": config.provider, "name": config.model_name,
                          "origin": config.origin, "ready": config.ready,
                          "locked": settings.env_locked, "route": route_id(config)},
                "editorOpen": exit_code is None, "editorFailed": exit_code not in (None, 0)}
        if task:
            data["task"] = {"title": task.title, "hookReady": task.hook_ready, **companion.watch_status(
                settings.folder / "chatgpt" / selected, include_ledger=True)}
        return data

    def open_editor(self):
        if self.editor is None or self.editor.poll() is not None:
            self.editor = subprocess.Popen(
                [sys.executable, "-B", "-X", "utf8", str(self.launcher), "--model-settings"],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                creationflags=subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0)

    def call(self, request):
        name = request.get("name")
        args = request.get("arguments") or {}
        if not isinstance(args, dict):
            raise ValueError("伴行无法读取这次操作。")
        meta = request.get("_meta")
        selected = companion.thread_id(meta.get("threadId")) if isinstance(meta, dict) else ""
        settings = Settings()
        strings.set_language(settings.get("language"))
        if name in ENTRIES:
            scope, _ = ENTRIES[name]
            token = secrets.token_urlsafe(24)
            # Bound the number of open views if the host keeps the process around.
            if len(self.views) >= 64:
                self.views.pop(next(iter(self.views)))
            self.views[token] = (scope, selected)
            task = lookup_task(settings, selected) if scope == "thread" else None
            return reply(self.state(settings, scope, selected, token, task))

        token = args.get("token")
        view = self.views.get(token) if isinstance(token, str) else None
        if not view or view[1] != selected:
            raise ValueError("这个面板已失效。请刷新后重试。")
        scope = view[0]
        if name == "edit_model":
            self.open_editor()
            return reply({"editorOpen": True})

        model_only = name == "panel_state" and args.get("modelOnly") is True
        task = lookup_task(settings, selected) if scope == "thread" and not model_only else None
        if name == "panel_state":
            return reply(self.state(settings, scope, selected, token, task))
        if not task:
            raise ValueError("请在要旁听的本机 Codex 任务中打开伴行面板。")

        folder = settings.folder / "chatgpt" / selected
        if name == "start_watch":
            first = args.get("first")
            if type(first) is not int or first < 1:
                raise ValueError("请选择有效的起始轮次。")
            config = settings.model_config()
            if args.get("route") != route_id(config) or not config.ready:
                raise ValueError("旁听模型已变化，请刷新并核对发送地址。")
            consent = argparse.Namespace(offline=config.provider == "mock", agree=config.origin,
                                         model=config.model_name, from_turn=first, keep_ledger=True)
            companion.configure(settings, folder, selected, consent, skip_first_stop=False)
        elif name == "end_watch":
            companion.end(folder)
        else:
            raise ValueError("这个操作在伴行中不可用。")
        return reply(self.state(settings, scope, selected, token, task))

    def request(self, method, params):
        if method == "initialize":
            return {"protocolVersion": PROTOCOL, "serverInfo": self.info, "capabilities": CAPABILITIES}
        if method == "ping":
            return {}
        if method == "tools/list":
            return {"tools": TOOLS}
        if method == "resources/list":
            return {"resources": self.resources}
        if method == "resources/templates/list":
            return {"resourceTemplates": []}
        if method == "resources/read":
            return self.resource(params.get("uri"))
        if method == "tools/call":
            try:
                return self.call(params)
            except ValueError as error:
                return reply({"error": str(error)}, error=True)
            except (OSError, vault.VaultError):
                return reply({"error": "本机数据暂时无法操作，请等当前轮结束后再试。"}, error=True)
        raise KeyError(method)


def model_settings():
    from .ui.app import PetApp

    settings = Settings()
    strings.set_language(settings.get("language"))
    if sys.platform == "win32":
        from . import winshell
        winshell.enable_dpi_awareness()
    app = PetApp(settings, store=None, use_tray=False, model_only=True)
    try:
        window = app.open_model(lambda **fields: Settings(folder=settings.folder).save_model(**fields))
        app.root.wait_window(window)
    finally:
        app.destroy()


def run(launcher, argv):
    if argv == ["--model-settings"]:
        model_settings()
        return
    panel = Panel(launcher)
    for line in sys.stdin:
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if not isinstance(message, dict) or "id" not in message:
            continue
        response = {"jsonrpc": "2.0", "id": message["id"]}
        try:
            response["result"] = panel.request(message.get("method"), message.get("params") or {})
        except KeyError:
            response["error"] = {"code": -32601, "message": "Method not found"}
        except (TypeError, ValueError, AttributeError):
            response["error"] = {"code": -32602, "message": "Invalid parameters"}
        print(json.dumps(response, ensure_ascii=False), flush=True)
