import contextlib
import io
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import probe_cli as probe


class ProbeCliTest(unittest.TestCase):
    def test_run_turn_sends_prompt_on_codex_fast_input(self):
        with tempfile.TemporaryDirectory() as temp:
            capture = Path(temp)

            def hc(action, *args):
                if action == "read":
                    return "» "
                if action == "send":
                    self.assertEqual(args, ("codex", probe.PROMPT))
                    (capture / "Stop").touch()

            with patch.object(probe, "hc", side_effect=hc), patch.object(probe, "time") as clock:
                clock.monotonic.side_effect = (0, 1, 2, 91)
                self.assertEqual(probe.run_turn("codex", [], capture, capture / "workspace"), "» ")

    def test_each_fixture_refreshes_only_its_private_login_copy(self):
        names = {".claude/.credentials.json": "claude", ".codex/auth.json": "codex",
                 ".gemini/antigravity-cli/antigravity-oauth-token": "agy"}
        invoked = []
        with tempfile.TemporaryDirectory() as temp:
            host = Path(temp)
            for name, cli in names.items():
                (host / name).parent.mkdir(parents=True)
                (host / name).write_bytes(cli.encode())

            def command(argv, **options):
                if argv[1] == "build":
                    artifact = {"executable": "verifier", "target": {"name": "probe_cli"}}
                    return subprocess.CompletedProcess(argv, 0, json.dumps(artifact).encode(), b"")
                self.assertIn("with-hc", argv)
                config = json.loads(options["input"])
                self.assertNotIn(str(host), str(config))
                cli = config["cli"]
                invoked.append(cli)
                with tempfile.TemporaryDirectory(dir=host) as fixture, patch.dict(os.environ, HOME=fixture):
                    workspace = Path(fixture) / "workspace"
                    workspace.mkdir()
                    probe.invocation(cli, cli, Path(fixture), workspace, config["logins"])
                    for name, owner in names.items():
                        destination = Path(fixture) / name
                        if owner != cli:
                            self.assertFalse(destination.exists())
                            continue
                        self.assertTrue(stat.S_ISREG(destination.lstat().st_mode))
                        self.assertEqual(stat.S_IMODE(destination.stat().st_mode), 0o600)
                        self.assertEqual(destination.read_bytes(), cli.encode())
                        destination.write_bytes(b"refreshed")
                        self.assertEqual((host / name).read_bytes(), cli.encode())
                self.assertFalse(Path(fixture).exists())
                return subprocess.CompletedProcess(argv, 0, b"", b"")

            with patch.dict(os.environ, {"HOME": temp}, clear=True), patch.object(sys, "argv", ["probe"]), \
                    patch.object(probe.shutil, "which", side_effect=lambda name: name), \
                    patch.object(probe.subprocess, "run", side_effect=command):
                self.assertEqual(probe.main(), 0)
            self.assertEqual(invoked, list(probe.CLIS))

    def test_incomplete_callback_and_cleanup_report_keep_stop_failure(self):
        with tempfile.TemporaryDirectory() as temp, patch.dict(os.environ, HOME=temp):
            def hc(action, *args):
                if action == "run":
                    capture = Path(args[args.index("--cwd") + 1]).parent
                    (capture / "StopFailure").write_text('{"error":"rate_limit"}')
                    (capture / "SessionStart").write_text("{")
                elif action == "kill":
                    raise probe.ProbeError("not found")
                return ""

            config = {"executable": "claude", "logins": {}, "export": False}
            output = io.StringIO()
            with patch.object(probe, "hc", side_effect=hc), contextlib.redirect_stdout(output), \
                    self.assertRaises(probe.ProbeError) as caught:
                probe.probe("claude", config)
            self.assertIn("StopFailure (rate_limit)", str(caught.exception))
            self.assertIn("callback capture is unreadable or malformed", str(caught.exception))
            self.assertIn("could not clean up the probe terminal", output.getvalue())

    def test_only_verified_sanitized_export_is_published_as_regular_text(self):
        with tempfile.TemporaryDirectory() as temp, patch.dict(os.environ, HOME=temp):
            root = Path(temp)
            fake_path = Path("crates/testkit/fakes/hooks/claude.json")
            (root / fake_path).parent.mkdir(parents=True)
            (root / fake_path).write_bytes((probe.ROOT / fake_path).read_bytes())
            directory = root / "crates/trp/tests/fixtures/claude"
            directory.mkdir(parents=True)
            destination = directory / "probe-turn.json"
            destination.write_text("previous")
            hooks = [{"hook_event_name": event, "cwd": "PRIVATE"} for event in probe.EVENTS]
            turn = [{"type": "user", "message": {"content": probe.PROMPT}},
                    {"type": "assistant", "message": {"content": "PROBE_OK"}}]
            config = {"executable": "claude", "binary": "verifier", "logins": {}, "export": True}
            with patch.object(probe, "ROOT", root), patch.object(probe, "invocation"), \
                    patch.object(probe, "run_turn", return_value="PRIVATE\n❯"), \
                    patch.object(probe, "read_hooks", return_value=hooks), \
                    patch.object(probe, "transcript", return_value=turn), \
                    patch.object(probe, "verify") as verify, contextlib.redirect_stdout(io.StringIO()):
                verify.side_effect = [[0, 1], probe.ProbeError("FAIL invalid exported turn")]
                with self.assertRaises(probe.ProbeError):
                    probe.probe("claude", config)
                self.assertEqual(destination.read_text(), "previous")
                verify.side_effect = [[0, 1], [0, 1]]
                probe.probe("claude", config)
            self.assertEqual(stat.S_IMODE(destination.stat().st_mode), 0o644)
            self.assertNotIn("PRIVATE", destination.read_text())
            self.assertEqual(json.loads(destination.read_text())["hooks"][0]["cwd"], "redacted")
