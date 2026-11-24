import safety  # noqa: F401 — no live credentials or sessions

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from uuid import uuid4

from banxing import companion, companion_panel
from banxing.config import Settings


LAUNCHER = (Path(__file__).resolve().parents[1] / "packaging" / "chatgpt" / "marketplace"
            / "plugins" / "banxing" / "panel.py")


class PanelTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.folder = Path(temporary.name)
        self.settings = Settings(folder=self.folder, environ={"BANXING_PROVIDER": "mock"})
        self.selected = str(uuid4())
        self.watch_folder = self.folder / "chatgpt" / self.selected
        self.panel = companion_panel.Panel(LAUNCHER)
        configured = patch.object(companion_panel, "Settings", return_value=self.settings)
        configured.start()
        self.addCleanup(configured.stop)
        task = patch.object(companion_panel, "lookup_task", return_value=companion_panel.Task("合成任务", True))
        task.start()
        self.addCleanup(task.stop)

    def call(self, name, args=None, selected=None):
        result = self.panel.request("tools/call", {"name": name, "arguments": args or {},
                                    "_meta": {"threadId": selected or self.selected}})
        return result["_meta"]["banxing"]

    def test_entrypoints_load_without_a_prompt_and_mutations_are_app_only(self):
        tools = self.panel.request("tools/list", {})["tools"]
        anchors = {row["name"]: row["_meta"]["openai/ui"]["entrypoints"][0]["type"]
                   for row in tools if "openai/ui" in row["_meta"]}
        self.assertEqual(anchors, {"open_settings": "global", "open_watch": "thread"})
        self.assertTrue(all(row["_meta"]["ui"]["visibility"] == ["app"] for row in tools))
        self.assertIn('data-view="thread"', self.panel.resource("ui://banxing/watch")["contents"][0]["text"])

    def test_view_cannot_enroll_another_task_or_start_from_global_settings(self):
        data = self.call("open_watch")
        start = {"token": data["token"], "route": data["model"]["route"], "first": 1}
        self.assertIn("error", self.call("start_watch", start, selected=str(uuid4())))
        settings = self.call("open_settings")
        start["token"] = settings["token"]
        self.assertIn("error", self.call("start_watch", start))
        self.assertFalse(companion.permission_path(self.watch_folder).exists())

    def test_click_enrolls_current_task_and_arms_its_next_stop(self):
        panel = self.call("open_watch")
        started = self.call("start_watch", {"token": panel["token"], "route": panel["model"]["route"], "first": 3})
        self.assertEqual(started["task"]["first"], 3)
        self.assertEqual(started["task"]["status"], "waiting")
        self.assertFalse(companion.read_permission(self.watch_folder)["skip_first_stop"])
        self.assertEqual(self.call("end_watch", {"token": panel["token"]})["task"]["status"], "off")
        self.assertFalse(companion.vault.path(self.watch_folder).exists())

    def test_stale_model_route_cannot_grant_conversation_access(self):
        panel = self.call("open_watch")
        event = {"token": panel["token"], "route": "previous-model", "first": 1}
        self.assertIn("error", self.call("start_watch", event))
        self.assertFalse(companion.permission_path(self.watch_folder).exists())

    def test_model_key_stays_out_of_tool_results_and_the_editor_command(self):
        self.settings = Settings(folder=self.folder, environ={
            "BANXING_PROVIDER": "openai", "BANXING_MODEL": "synthetic",
            "BANXING_API_KEY": "synthetic-secret", "BANXING_BASE_URL": "https://test.invalid/v1",
        })
        with patch.object(companion_panel, "Settings", return_value=self.settings):
            data = self.call("open_settings")
            self.assertNotIn("synthetic-secret", json.dumps(data))
            self.assertEqual(data["model"]["origin"], "https://test.invalid")
        with patch.object(companion_panel.subprocess, "Popen") as launch:
            self.call("edit_model", {"token": data["token"]})
            self.assertNotIn("synthetic-secret", repr(launch.call_args))
            self.assertIn("--model-settings", launch.call_args.args[0])


if __name__ == "__main__":
    unittest.main()
