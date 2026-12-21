import os
from pathlib import Path
import stat
import tempfile
import unittest
from unittest.mock import patch
import sys

sys.path.insert(0, str(Path(__file__).parent))
from supervise import finish_fixture, remove_tree, stop_shutdown_guard


class SuperviseTest(unittest.TestCase):
    def test_remove_tree_retries_after_permission_error(self):
        with tempfile.TemporaryDirectory(dir=Path.home()) as parent:
            root = Path(parent) / "fixture"
            locked = root / "locked" / "nested"
            locked.mkdir(parents=True)
            (locked / "file").write_text("fixture")
            (root / "locked").chmod(0)
            remove_tree(root)
            self.assertFalse(root.exists())

    def test_cleanup_preserves_linked_files_outside_the_fixture(self):
        with tempfile.TemporaryDirectory(dir=Path.home()) as parent:
            root = Path(parent) / "fixture"
            root.mkdir()
            outside = Path(parent) / "outside"
            outside.touch(mode=0o600)
            (root / "ref").symlink_to(outside)
            (root / "other-ref").hardlink_to(outside)
            outside_dir = Path(parent) / "outside-dir"
            outside_dir.mkdir()
            outside_dir.chmod(0o750)
            (root / "dir-ref").symlink_to(outside_dir)
            root.chmod(0o555)
            remove_tree(root)
            self.assertFalse(root.exists())
            self.assertEqual(stat.S_IMODE(outside.stat().st_mode), 0o600)
            self.assertEqual(stat.S_IMODE(outside_dir.stat().st_mode), 0o750)

    def test_shutdown_guard_uses_systemctl_from_path(self):
        with tempfile.TemporaryDirectory(dir=Path.home()) as parent:
            root = Path(parent) / "fixture"
            runtime = root / "runtime"
            fake_bin = root / "bin"
            log = root / "systemctl.log"
            (runtime / "systemd/private").mkdir(parents=True)
            fake_bin.mkdir()
            fake = fake_bin / "systemctl"
            fake.write_text(
                "#!/bin/sh\n"
                f"echo \"$*\" >> '{log}'\n"
                "case \"$2\" in\n"
                "  show) printf '%s\\n' 'LoadState=loaded' 'ExecStart={ path=/bin/sh ; argv[]=/bin/sh -c : ; }' ;;\n"
                "  stop) ;;\n"
                "esac\n"
            )
            fake.chmod(stat.S_IRWXU)
            with patch.dict(os.environ, {"PATH": str(fake_bin), "HC_SESSION": "tp-test"}):
                stop_shutdown_guard(Path("/fixture"), runtime=runtime)
            unit = "hc-shutdown-99f97eabc52057f9.service"
            self.assertEqual(log.read_text().splitlines(), [
                f"--user show -p LoadState -p ExecStart {unit}",
                f"--user stop {unit}",
            ])

    def test_shutdown_finishes_before_removing_fixture_home(self):
        with tempfile.TemporaryDirectory(dir=Path.home()) as parent:
            root = Path(parent) / "fixture"
            runtime = Path(parent) / "runtime"
            (runtime / "systemd/private").mkdir(parents=True)
            fixture_bin = root / "bin"
            fixture_bin.mkdir(parents=True)
            shadow = fixture_bin / "systemctl"
            shadow.write_text("#!/bin/sh\nexit 1\n")
            shadow.chmod(stat.S_IRWXU)
            systemctl = Path(parent) / "systemctl"
            systemctl.write_text(
                "#!/bin/sh\n"
                "case \"$2\" in\n"
                "  show) echo LoadState=loaded; echo 'ExecStart={ path=/bin/sh ; argv[]=/bin/sh -c : ; }' ;;\n"
                "  stop) /bin/mkdir -p -- \"$HOME\" && : > \"$XDG_RUNTIME_DIR/stopped\" ;;\n"
                "esac\n"
            )
            systemctl.chmod(stat.S_IRWXU)
            with patch.dict(os.environ, {"HOME": str(root), "HC_SESSION": "tp-test",
                                         "PATH": os.pathsep.join([str(fixture_bin), parent])}):
                finish_fixture(root, runtime)
            self.assertTrue((runtime / "stopped").is_file())
            self.assertFalse(root.exists())

    def test_shutdown_guard_reports_missing_systemctl(self):
        with tempfile.TemporaryDirectory(dir=Path.home()) as parent:
            root = Path(parent) / "fixture"
            runtime = root / "runtime"
            (runtime / "systemd/private").mkdir(parents=True)
            with patch.dict(os.environ, {"PATH": str(root / "empty"), "HC_SESSION": "tp-test"}):
                with self.assertRaisesRegex(RuntimeError, "systemctl is not available"):
                    stop_shutdown_guard(root, runtime=runtime)


if __name__ == "__main__":
    unittest.main()
