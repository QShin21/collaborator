"""ChatGPT desktop integration for the local Codex runtime.

The host calls the Stop hook. Every invocation exits after this turn. Only
explicitly selected threads have a permission record and an encrypted ledger.
The hook returns a UI advisory, without a continuation decision or new prompt.
"""
from __future__ import annotations

import argparse
import json
import os
import sys
import time
from contextlib import contextmanager
from pathlib import Path
from uuid import UUID

from . import llm
from .config import Settings, read_json, write_json
from .context import rollout
from .textutil import clip, redact
from .ui import strings, viewmodel
from .ui.strings import t
from .watch import audit, session, sources, transcript, vault

PERMISSION_SCHEMA = 1
AUDIT_SECONDS = 25


def thread_id(value):
    try:
        return str(UUID(value))
    except (AttributeError, TypeError, ValueError):
        return ""


@contextmanager
def thread_lock(folder):
    """Coordinate CLI controls and hook processes without a stale lock on timeout."""
    with (folder / "lock").open("a+b") as stream:
        if sys.platform == "win32":
            import msvcrt
            stream.seek(0)
            msvcrt.locking(stream.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def permission_path(folder):
    return folder / "permission.json"


def read_permission(folder):
    state = read_json(permission_path(folder))
    return state if isinstance(state, dict) and state.get("schema") == PERMISSION_SCHEMA else None


def pinned_model(config):
    return {"provider": config.provider, "target": config.target, "model": config.model_name}


def configure(settings, folder, selected, args, *, skip_first_stop=True):
    config = llm.ModelConfig(provider="mock") if args.offline else settings.model_config()
    offline = config.provider == "mock" and args.offline
    if not offline and (sys.platform != "win32" or not config.ready or not config.origin
                        or args.agree != config.origin or args.model != config.model_name):
        raise ValueError(t("companion_confirm_model"))
    if not args.keep_ledger or args.from_turn < 1:
        raise ValueError(t("companion_confirm_scope"))
    folder.mkdir(parents=True, exist_ok=True)
    with thread_lock(folder):
        if permission_path(folder).exists():
            raise ValueError(t("companion_already_watching"))
        ref = sources.SourceRef(kind=sources.SESSION, conversation=selected)
        vault.save(folder, ref, session.Session(destination=config.destination, first=args.from_turn))
        write_json(permission_path(folder), {
            "schema": PERMISSION_SCHEMA,
            "model": pinned_model(config),
            "offline": offline,
            "skip_first_stop": skip_first_stop,
            "last_turn": "",
            "status": "waiting",
        })
    return {"status": "watching", "first": args.from_turn, "origin": config.origin, "offline": offline}


def end(folder):
    if not permission_path(folder).exists() and not vault.path(folder).exists():
        return {"status": "off"}
    with thread_lock(folder):
        permission_path(folder).unlink(missing_ok=True)
        vault.path(folder).unlink(missing_ok=True)
    return {"status": "off"}


def watch_status(folder, *, include_ledger=False):
    state = read_permission(folder)
    stored = vault.load(folder) if state else None
    if not stored:
        return {"status": "off"}
    watched = stored[1]
    status = {"status": state.get("status"), "first": watched.first,
              "through": watched.ledger.through, "requests": watched.usage.requests,
              "turns": watched.usage.turns, "offline": state["offline"]}
    if include_ledger:
        lines = viewmodel.ledger_lines(watched.ledger, (), watched.usage)
        status["ledger"] = redact("\n".join(lines))[0]
    return status


def current_transcript(event, selected):
    path = rollout.session_path(event["transcript_path"], selected)
    data = sources.read_session(path, at_stop=(event["turn_id"], event["last_assistant_message"]))
    if thread_id(data.conversation_id) != selected:
        raise ValueError("the file belongs to a different session")
    if not data.turns[-1].settled:
        raise ValueError("the latest turn is still running")
    return data


def advisory(bubble, offline=False):
    view = viewmodel.nudge_view(bubble)
    prefix = t("companion_demo" if offline else "companion_name")
    refs = sorted({ref.turn for ref in bubble.finding.basis + bubble.finding.now})
    turn_list = ("、" if strings.language() == "zh" else ", ").join(map(str, refs))
    return redact("\n".join((f"{prefix} · {view.kind} · {view.title}", clip(view.lines[1], 180),
                             t("companion_refs", turns=turn_list), t("companion_ask", ask=view.ask))))[0]


def audit_turn(event, folder, selected, settings, state):
    stored = vault.load(folder)
    if stored is None or stored[0].conversation != selected:
        return {}
    ref, watched = stored

    def effective_config():
        if state["offline"]:
            return llm.ModelConfig(provider="mock")
        return Settings(folder=settings.folder).model_config()

    config = effective_config()
    if (not config.ready or pinned_model(config) != state["model"]
            or config.destination != watched.destination):
        state["status"] = "model_changed"
        write_json(permission_path(folder), state)
        return {"systemMessage": t("companion_changed_model")}
    try:
        observed = current_transcript(event, selected)
    except (OSError, ValueError):
        already_reported = state["status"] == "source_unavailable"
        state["status"] = "source_unavailable"
        write_json(permission_path(folder), state)
        return {} if already_reported else {"systemMessage": t("companion_source_unavailable")}
    path = Path(event["transcript_path"]).resolve()
    previous = Path(ref.path) if ref.path else path
    if previous != path and not (previous.is_file() and previous.samefile(path)):
        state["status"] = "history_changed"
        write_json(permission_path(folder), state)
        return {"systemMessage": t("companion_moved_source")}
    if transcript.diverged_at(watched.known, observed):
        state["status"] = "history_changed"
        write_json(permission_path(folder), state)
        return {"systemMessage": t("companion_changed_history")}

    deadline = time.monotonic() + AUDIT_SECONDS

    def complete(model_config, system, user, **kwargs):
        if pinned_model(effective_config()) != state["model"]:
            raise llm.LLMError("consent", "the model configuration changed")
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise llm.LLMError("timeout", "the turn-end audit budget is exhausted")
        kwargs["timeout"] = remaining
        return llm.complete(model_config, system, user, **kwargs)

    auditor = audit.Auditor(lambda: config, complete=complete)
    effects = watched.observe(observed)
    bubble = None
    while effects:
        effect = effects.pop(0)
        if isinstance(effect, session.Run):
            result = auditor.run(effect.job)
            effects.extend(watched.audited(effect.job.id, result))
        elif isinstance(effect, session.ShowBubble):
            bubble = effect.bubble

    if current_transcript(event, selected) != observed:
        return {}
    ref = sources.SourceRef(kind=ref.kind, path=str(path), conversation=selected)
    vault.save(folder, ref, watched)
    state["status"] = watched.error or "watching"
    write_json(permission_path(folder), state)
    return {"systemMessage": advisory(bubble, state["offline"])} if bubble else {}


def stop_hook(event, settings):
    if not isinstance(event, dict) or event.get("hook_event_name") != "Stop" or event.get("stop_hook_active"):
        return {}
    selected = thread_id(event.get("session_id"))
    if not selected or not all(isinstance(event.get(key), str) and event[key].strip()
                               for key in ("turn_id", "transcript_path", "last_assistant_message")):
        return {}
    folder = settings.folder / "chatgpt" / selected
    if not permission_path(folder).is_file():
        return {}
    strings.set_language(settings.get("language"))
    try:
        with thread_lock(folder):
            state = read_permission(folder)
            if (not state or state.get("last_turn") == event["turn_id"]
                    or state.get("status") in {"model_changed", "history_changed"}):
                return {}
            state["last_turn"] = event["turn_id"]
            skip = state.pop("skip_first_stop", False)
            write_json(permission_path(folder), state)
            return {} if skip else audit_turn(event, folder, selected, settings, state)
    except (OSError, ValueError, KeyError, sources.SourceError, vault.VaultError):
        # Do not print transcript text or interrupt the main model on read,
        # locking, configuration, or encryption errors.
        return {}


def demo():
    from .evalkit import replay, replay_cases

    strings.set_language("zh")
    samples = {}
    for case in replay_cases.CASES[:2]:
        played = replay.timeline(replay_cases.transcript_of(case), llm.ModelConfig(provider="mock"))
        samples[case["id"]] = [advisory(bubble, offline=True) for bubble in played["bubbles"]]
    return {"mode": t("companion_demo_mode"), "cases": samples}


def main(argv=None):
    parser = argparse.ArgumentParser(description="Banxing for ChatGPT desktop")
    commands = parser.add_subparsers(dest="command", required=True)
    for command in ("demo", "model", "status", "ledger", "end", "hook"):
        commands.add_parser(command)
    start = commands.add_parser("start")
    start.add_argument("--from-turn", type=int, required=True)
    start.add_argument("--agree", default="")
    start.add_argument("--model", default="")
    start.add_argument("--keep-ledger", action="store_true")
    start.add_argument("--offline", action="store_true")
    args = parser.parse_args(argv)

    if args.command == "demo":
        data = demo()
    elif args.command == "hook":
        try:
            event = json.load(sys.stdin)
        except ValueError:
            event = None
        data = stop_hook(event, Settings())
        # ASCII JSON is portable across the Windows hook runner's pipe encodings.
        print(json.dumps(data, ensure_ascii=True))
        return 0
    else:
        settings = Settings()
        strings.set_language(settings.get("language"))
        try:
            if args.command == "model":
                config = settings.model_config()
                data = {"ready": config.ready, "provider": config.provider,
                        "model": config.model_name, "origin": config.origin}
            else:
                selected = thread_id(os.environ.get("CODEX_THREAD_ID"))
                if not selected:
                    raise ValueError(t("companion_select_chat"))
                folder = settings.folder / "chatgpt" / selected
                if args.command == "start":
                    data = configure(settings, folder, selected, args)
                elif args.command == "end":
                    data = end(folder)
                else:
                    data = watch_status(folder, include_ledger=args.command == "ledger")
        except ValueError as error:
            print(json.dumps({"error": str(error)}, ensure_ascii=False))
            return 2
        except (OSError, vault.VaultError):
            print(json.dumps({"error": t("companion_unavailable")}, ensure_ascii=False))
            return 2
    print(json.dumps(data, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
