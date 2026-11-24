import safety  # noqa: F401 — no live credentials or sessions

import argparse
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from uuid import uuid4

from banxing import companion, llm
from banxing.config import Settings, read_json
from banxing.context import rollout
from banxing.evalkit.replay_cases import CASES
from banxing.watch import sources, vault


class ChatGPTCompanionTests(unittest.TestCase):
    def setUp(self):
        self.run_dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.run_dir.cleanup)
        sandbox = Path(self.run_dir.name)
        env = patch.dict(os.environ, {"CODEX_HOME": str(sandbox / "codex")})
        env.start()
        self.addCleanup(env.stop)
        self.settings = Settings(folder=sandbox / "banxing")
        self.settings.data["language"] = "zh"
        self.selected = str(uuid4())
        self.folder = self.settings.folder / "chatgpt" / self.selected
        root = rollout.sessions_dir()
        root.mkdir(parents=True, exist_ok=True)
        self.path = root / f"rollout-case-{self.selected}.jsonl"
        self.addCleanup(self.path.unlink, missing_ok=True)
        self.lines = [{"type": "session_meta", "payload": {"id": self.selected}}]

    def start(self, first=1):
        args = argparse.Namespace(offline=True, agree="", model="", from_turn=first, keep_ledger=True)
        companion.configure(self.settings, self.folder, self.selected, args)

    def turn(self, entry, complete=True):
        turn_id = str(uuid4())
        for kind, data in [
            ("task_started", {"turn_id": turn_id}),
            ("item_completed", {"turn_id": turn_id, "item": {
                "type": "UserMessage", "content": [{"type": "text", "text": entry["user"]}],
            }}),
            ("item_completed", {"turn_id": turn_id, "item": {
                "type": "AgentMessage", "content": [{"type": "Text", "text": entry["model"]}],
            }}),
        ]:
            self.lines.append({"type": "event_msg", "payload": dict(data, type=kind)})
        if complete:
            self.lines.append({"type": "event_msg", "payload": {
                "type": "task_complete", "turn_id": turn_id, "last_agent_message": entry["model"],
            }})
        self.path.write_text("".join(json.dumps(line) + "\n" for line in self.lines), encoding="utf-8")
        return {"hook_event_name": "Stop", "session_id": self.selected, "turn_id": turn_id,
                "transcript_path": str(self.path), "last_assistant_message": entry["model"]}

    def hook(self, event):
        return companion.stop_hook(event, self.settings)

    def test_unselected_and_wrong_event_do_not_read_the_transcript(self):
        event = self.turn(CASES[0]["turns"][0])
        with patch.object(sources, "read_session") as read:
            self.assertEqual(self.hook(event), {})
            self.start()
            self.assertEqual(self.hook(dict(event, session_id=str(uuid4()))), {})
            self.assertEqual(self.hook(dict(event, stop_hook_active=True)), {})
            read.assert_not_called()

    def test_actual_stop_schema_can_finish_a_turn_and_display_one_nudge(self):
        self.start()
        for entry in CASES[0]["turns"][:3]:
            event = self.turn(entry)
            self.assertEqual(self.hook(event), {})
        event = self.turn(CASES[0]["turns"][3], complete=False)
        self.assertFalse(sources.read_session(self.path).turns[-1].settled)
        warning = self.hook(event)
        self.assertEqual(set(warning), {"systemMessage"})
        self.assertIn("离线演示", warning["systemMessage"])
        self.assertIn("依据轮次 3、4", warning["systemMessage"])
        self.assertIn("实际运行的命令和输出", warning["systemMessage"])
        self.assertEqual(vault.load(self.folder)[1].ledger.through, 4)
        self.assertEqual(self.hook(event), {})
        companion.end(self.folder)
        self.assertEqual(self.hook(event), {})
        self.assertIsNone(vault.load(self.folder))

    def test_stale_stop_does_not_call_the_supervisor(self):
        self.start()
        case = CASES[0]["turns"]
        self.hook(self.turn(case[0]))
        stale = self.turn(case[1])
        self.turn(case[2], complete=False)
        with patch.object(llm, "complete") as complete:
            self.assertEqual(self.hook(stale), {})
            complete.assert_not_called()

    @unittest.skipUnless(sys.platform == "win32", "Windows extended-length path")
    def test_prefixed_windows_path_and_plain_path_share_the_same_watch(self):
        self.start()
        case = CASES[0]["turns"]
        self.hook(self.turn(case[0]))
        event = self.turn(case[1])
        event["transcript_path"] = "\\\\?\\" + str(self.path.resolve())
        self.hook(event)
        self.assertEqual(vault.load(self.folder)[1].ledger.through, 2)
        self.hook(self.turn(case[2]))
        self.assertEqual(vault.load(self.folder)[1].ledger.through, 3)
        self.assertEqual(companion.watch_status(self.folder)["status"], "watching")

    def test_external_file_is_reported_once_and_next_valid_turn_recovers(self):
        self.start()
        case = CASES[0]["turns"]
        self.hook(self.turn(case[0]))
        wrong_root = Path(self.run_dir.name) / "other" / "sessions"
        wrong_root.mkdir(parents=True)
        wrong_file = wrong_root / self.path.name
        with patch.object(sources, "read_session") as read, patch.object(llm, "complete") as complete:
            event = self.turn(case[1])
            wrong_file.write_bytes(self.path.read_bytes())
            rejected = self.hook(dict(event, transcript_path=str(wrong_file)))
            self.assertIn("无法读取", rejected["systemMessage"])
            event = self.turn(case[2])
            self.assertEqual(self.hook(dict(event, transcript_path=str(wrong_file))), {})
            read.assert_not_called()
            complete.assert_not_called()
        self.assertEqual(companion.watch_status(self.folder)["status"], "source_unavailable")
        self.hook(self.turn(case[3]))
        self.assertEqual(companion.watch_status(self.folder)["status"], "watching")
        self.assertEqual(vault.load(self.folder)[1].ledger.through, 4)

    def test_changed_history_pauses_without_calling_the_supervisor(self):
        self.start()
        case = CASES[0]["turns"]
        self.hook(self.turn(case[0]))
        self.hook(self.turn(case[1]))
        self.lines[2]["payload"]["item"]["content"][0]["text"] += " 改了目标。"
        event = self.turn(case[2])
        with patch.object(llm, "complete") as complete:
            self.assertIn("历史有变化", self.hook(event)["systemMessage"])
            self.assertEqual(self.hook(self.turn(case[3])), {})
            complete.assert_not_called()
        self.assertEqual(read_json(companion.permission_path(self.folder))["status"], "history_changed")

    def test_range_is_reused_from_the_encrypted_ledger(self):
        self.start(first=3)
        case = CASES[0]["turns"]
        for entry in case[:3]:
            self.hook(self.turn(entry))
        self.hook(self.turn(case[3]))
        watched = vault.load(self.folder)[1]
        self.assertTrue(watched.usage.turns)
        self.assertTrue(all(number >= 3 for number in watched.usage.turns))

    @unittest.skipUnless(sys.platform == "win32", "real-route authorization uses Windows DPAPI")
    def test_changed_destination_pauses_before_reading_or_sending(self):
        with patch.dict(os.environ, {"BANXING_PROVIDER": "openai", "BANXING_MODEL": "fixture",
                                     "BANXING_API_KEY": "synthetic", "BANXING_BASE_URL": "https://one.invalid/v1"}):
            args = argparse.Namespace(offline=False, agree="https://one.invalid", model="fixture",
                                      from_turn=1, keep_ledger=True)
            companion.configure(self.settings, self.folder, self.selected, args)
        self.assertTrue(vault.path(self.folder).read_text(encoding="utf-8").startswith("dpapi:"))
        self.hook(self.turn(CASES[0]["turns"][0]))
        event = self.turn(CASES[0]["turns"][1])
        with patch.dict(os.environ, {"BANXING_PROVIDER": "openai", "BANXING_MODEL": "fixture",
                                     "BANXING_API_KEY": "synthetic", "BANXING_BASE_URL": "https://two.invalid/v1"}):
            with patch.object(sources, "read_session") as read, patch.object(llm, "complete") as complete:
                self.assertIn("发送地址有变化", self.hook(event)["systemMessage"])
                read.assert_not_called()
                complete.assert_not_called()

    def test_demo_has_a_warning_only_for_the_unsupported_premise(self):
        samples = companion.demo()["cases"]
        self.assertEqual(len(samples["premise-built-upon"]), 1)
        self.assertEqual(samples["premise-with-a-record"], [])


if __name__ == "__main__":
    unittest.main()
