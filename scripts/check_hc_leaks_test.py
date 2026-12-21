import contextlib
import importlib.util
import io
from itertools import product
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import patch

REPO_ROOT = Path(__file__).resolve().parents[1]
SCRIPT_PATH = REPO_ROOT / "scripts/check-hc-leaks.py"
sys.path.insert(0, str(REPO_ROOT / "crates/testkit"))
from fixture_paths import FIXTURE_PREFIX, FIXTURE_ROOT


def load_module():
    spec = importlib.util.spec_from_file_location("check_hc_leaks", SCRIPT_PATH)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def write_fake_proc(proc_root, pid, env_vars=None, argv=None, exe_target=None, cwd_target=None):
    proc = proc_root / str(pid)
    proc.mkdir()
    if env_vars is not None:
        encoded = b"\0".join(
            f"{key}={value}".encode() for key, value in env_vars.items()
        ) + (b"\0" if env_vars else b"")
        (proc / "environ").write_bytes(encoded)
    if argv is not None:
        encoded_argv = b"\0".join(arg.encode() for arg in argv) + (b"\0" if argv else b"")
        (proc / "cmdline").write_bytes(encoded_argv)
    if exe_target is not None:
        (proc / "exe").symlink_to(exe_target)
    if cwd_target is not None:
        (proc / "cwd").symlink_to(cwd_target)
    return proc


def run_script(args, env_overrides=None, clear_manifest=True):
    env = dict(os.environ)
    if clear_manifest:
        env.pop("TP_HC_FIXTURE_MANIFEST", None)
    if env_overrides:
        env.update(env_overrides)
    return subprocess.run(
        [sys.executable, str(SCRIPT_PATH), *args],
        env=env,
        capture_output=True,
        text=True,
    )


class CheckHcLeaksTest(unittest.TestCase):
    def setUp(self):
        FIXTURE_ROOT.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.mod = load_module()

    def test_fixture_root_override_finds_directories_and_detached_processes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "fixtures"
            fixture = root / f"{FIXTURE_PREFIX}owned"
            fixture.mkdir(parents=True)
            manifest = Path(tmp) / "manifest"
            manifest.mkdir()
            record = manifest / "one"
            record.write_text(f"{fixture}\nowner")
            env = {"TP_HC_FIXTURE_ROOT": str(root), "TP_HC_FIXTURE_MANIFEST": str(manifest)}
            result = run_script([], env)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(f"fixture directory left: {fixture} creator=owner", result.stdout)

            fixture.rmdir()
            with subprocess.Popen(["sleep", "30"], env={"HOME": str(fixture / "nested")}) as child:
                try:
                    result = run_script([], env)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(f"PID={child.pid} ", result.stdout)
                    self.assertIn("fixture process leaks: 1", result.stdout)
                finally:
                    child.terminate()
            clean = run_script([], env)
            self.assertEqual(clean.returncode, 0, clean.stderr)
            self.assertIn("fixture process leaks: 0", clean.stdout)

    def test_fixture_root_override_rejects_default_root_unless_empty(self):
        with tempfile.TemporaryDirectory() as tmp:
            manifest = Path(tmp) / "manifest"
            manifest.mkdir()
            (manifest / "one").write_text(f"/tmp/{FIXTURE_PREFIX}{Path(tmp).name}")
            args = ["--manifest", str(manifest)]
            rejected = run_script(args, {"TP_HC_FIXTURE_ROOT": tmp})
            self.assertNotEqual(rejected.returncode, 0)
            self.assertIn("Invalid fixture path", rejected.stderr)
            fallback = run_script(args, {"TP_HC_FIXTURE_ROOT": ""})
            self.assertEqual(fallback.returncode, 0, fallback.stderr)

    def test_scan_catches_troupe_session_core_started_in_fixture(self):
        with tempfile.TemporaryDirectory() as tmp:
            proc = Path(tmp)
            fixture = FIXTURE_ROOT / (FIXTURE_PREFIX + proc.name)
            write_fake_proc(proc, 123, env_vars={"HOME": str(fixture), "HC_SESSION": "troupe"},
                            argv=["hc", "serve"], exe_target="/usr/bin/herdr-core", cwd_target="/")
            cores, leaks, _ = self.mod.scan_processes(proc, os.getuid(), 999999, {fixture: "test"}, False)
            self.assertEqual(cores, 1)
            self.assertEqual(len(leaks), 1)
            self.assertIn("cwd=/ HC_SESSION=troupe ", leaks[0])
            self.assertIn('argv=["hc", "serve"]', leaks[0])

    def test_count_only_ignores_active_manifest_and_exits_zero(self):
        with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory(
            dir=FIXTURE_ROOT, prefix=FIXTURE_PREFIX
        ) as active_fixture:
            tmp_path = Path(tmp)
            manifest = tmp_path / "manifest"
            manifest.mkdir()
            (manifest / "active").write_text(active_fixture)

            fake_proc = tmp_path / "proc"
            fake_proc.mkdir()
            write_fake_proc(
                fake_proc,
                1001,
                env_vars={"HOME": active_fixture, "HC_SESSION": "tp-active"},
                argv=["hc", "serve"],
                exe_target="/usr/bin/herdr-core",
                cwd_target=active_fixture,
            )

            buf = io.StringIO()
            with patch.dict(os.environ, {"TP_HC_FIXTURE_MANIFEST": str(manifest)}):
                with contextlib.redirect_stdout(buf):
                    self.mod.main(
                        ["--count-only"],
                        proc_root=fake_proc,
                        uid=os.getuid(),
                        self_pid=999999,
                    )
            output = buf.getvalue()
            self.assertIn("herdr-core serve: total=1", output)
            self.assertIn("unreadable process environments: 0", output)
            self.assertNotIn("fixture directory left:", output)
            self.assertNotIn("fixture process leaks:", output)

            proc = run_script(["--count-only"], {"TP_HC_FIXTURE_MANIFEST": str(manifest)})
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertNotIn("fixture directory left:", proc.stdout)
            self.assertNotIn("fixture process leaks:", proc.stdout)

            missing = run_script(["--count-only"], {"TP_HC_FIXTURE_MANIFEST": str(tmp_path / "absent")})
            self.assertEqual(missing.returncode, 0, missing.stderr)

    def test_missing_or_unreadable_manifest_fails_closed(self):
        no_manifest = run_script([])
        self.assertNotEqual(no_manifest.returncode, 0)
        self.assertIn("crates/testkit/README.md", no_manifest.stderr)
        self.assertNotIn("fixture process leaks: 0", no_manifest.stdout)

        empty_env = run_script([], {"TP_HC_FIXTURE_MANIFEST": ""})
        self.assertNotEqual(empty_env.returncode, 0)
        self.assertIn("crates/testkit/README.md", empty_env.stderr)

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)

            absent = run_script([], {"TP_HC_FIXTURE_MANIFEST": str(tmp_path / "does-not-exist")})
            self.assertNotEqual(absent.returncode, 0)
            self.assertIn("missing or not a directory", absent.stderr)

            regular = tmp_path / "manifest-file"
            regular.write_text("/tmp/tp-fixture-abc\n")
            not_dir = run_script([], {"TP_HC_FIXTURE_MANIFEST": str(regular)})
            self.assertNotEqual(not_dir.returncode, 0)
            self.assertIn("missing or not a directory", not_dir.stderr)

            locked_dir = tmp_path / "locked-manifest"
            locked_dir.mkdir()
            locked_dir.chmod(0)
            try:
                unreadable_dir = run_script([], {"TP_HC_FIXTURE_MANIFEST": str(locked_dir)})
                self.assertNotEqual(unreadable_dir.returncode, 0)
                self.assertIn("Cannot read fixture manifest directory", unreadable_dir.stderr)
            finally:
                locked_dir.chmod(0o700)

            bad_entry_dir = tmp_path / "bad-entry-manifest"
            bad_entry_dir.mkdir()
            locked_entry = bad_entry_dir / "entry"
            locked_entry.write_text(str(FIXTURE_ROOT / f"{FIXTURE_PREFIX}locked"))
            locked_entry.chmod(0)
            try:
                unreadable_entry = run_script([], {"TP_HC_FIXTURE_MANIFEST": str(bad_entry_dir)})
                self.assertNotEqual(unreadable_entry.returncode, 0)
                self.assertIn("Cannot read fixture manifest entry", unreadable_entry.stderr)
            finally:
                locked_entry.chmod(0o600)

            invalid_dir = tmp_path / "invalid-manifest"
            invalid_dir.mkdir()
            (invalid_dir / "bad").write_text("/tmp/not-a-fixture")
            invalid = run_script([], {"TP_HC_FIXTURE_MANIFEST": str(invalid_dir)})
            self.assertNotEqual(invalid.returncode, 0)
            self.assertIn("Invalid fixture path", invalid.stderr)

            empty_dir = tmp_path / "empty-manifest"
            empty_dir.mkdir()
            ok_env = run_script([], {"TP_HC_FIXTURE_MANIFEST": str(empty_dir)})
            self.assertEqual(ok_env.returncode, 0, ok_env.stderr)
            self.assertIn("fixture process leaks: 0", ok_env.stdout)

            ok_flag = run_script(["--manifest", str(empty_dir)])
            self.assertEqual(ok_flag.returncode, 0, ok_flag.stderr)
            self.assertIn("fixture process leaks: 0", ok_flag.stdout)

    def test_uid_filter_and_unreadable_environ_counting(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            fixture = FIXTURE_ROOT / f"{FIXTURE_PREFIX}uid-test-nonexistent"
            manifest = tmp_path / "manifest"
            manifest.mkdir()
            (manifest / "one").write_text(str(fixture))

            fake_proc = tmp_path / "proc"
            fake_proc.mkdir()
            own_unreadable = write_fake_proc(fake_proc, 1001, env_vars={"HOME": "/home/me"})
            other_unreadable = write_fake_proc(fake_proc, 1002, env_vars={"HOME": "/home/other"})
            other_matching = write_fake_proc(
                fake_proc,
                1003,
                env_vars={"HOME": str(fixture)},
                argv=["sleep", "30"],
            )
            own_core = write_fake_proc(
                fake_proc,
                1004,
                env_vars={"HOME": "/home/me"},
                argv=["hc", "serve"],
                exe_target="/usr/bin/herdr-core",
            )
            (own_unreadable / "environ").chmod(0)
            (other_unreadable / "environ").chmod(0)

            my_uid = os.getuid()
            other_paths = {other_unreadable, other_matching}
            real_stat = Path.stat

            def fake_stat(path_self, *args, **kwargs):
                result = real_stat(path_self, *args, **kwargs)
                if path_self in other_paths:
                    return SimpleNamespace(st_uid=my_uid + 1, st_mode=result.st_mode)
                return result

            buf = io.StringIO()
            try:
                with patch.object(Path, "stat", fake_stat):
                    with contextlib.redirect_stdout(buf):
                        self.mod.main(
                            ["--manifest", str(manifest)],
                            proc_root=fake_proc,
                            uid=my_uid,
                            self_pid=999999,
                        )
            finally:
                (own_unreadable / "environ").chmod(0o600)
                (other_unreadable / "environ").chmod(0o600)

            output = buf.getvalue()
            self.assertIn("herdr-core serve: total=1", output)
            self.assertIn("fixture process leaks: 0", output)
            self.assertIn("unreadable process environments: 1", output)
            self.assertNotIn(str(own_core.name), output)

    def test_unreadable_or_missing_exe_still_matches_by_home(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            fixture = FIXTURE_ROOT / f"{FIXTURE_PREFIX}exe-test-nonexistent"
            manifest = tmp_path / "manifest"
            manifest.mkdir()
            creator = "fixture_test::missing_exe@tests/session.rs:23:4"
            (manifest / "one").write_text(f"{fixture}\n{creator}")

            fake_proc = tmp_path / "proc"
            fake_proc.mkdir()
            write_fake_proc(
                fake_proc,
                2001,
                env_vars={
                    "HOME": str(fixture),
                    "HC_SESSION": "tp-missing-exe",
                    "TP_HC_FIXTURE_CREATOR": "missing_exe_case",
                    "TP_HC_CORE_PID": "42",
                },
                argv=["mystery", "--flag"],
                exe_target=None,
                cwd_target="/",
            )
            perm_proc = write_fake_proc(
                fake_proc,
                2002,
                env_vars={
                    "HOME": str(fixture / "nested"),
                    "HC_SESSION": "tp-perm-exe",
                    "TP_HC_CORE_PID": "43",
                },
                argv=["secret", "run"],
                exe_target="/usr/bin/secret",
                cwd_target="/",
            )
            write_fake_proc(
                fake_proc,
                2003,
                env_vars={"HOME": f"{fixture}2"},
                argv=["sibling"],
                exe_target="/bin/sh",
                cwd_target="/",
            )

            real_readlink = os.readlink
            blocked = {perm_proc / "exe", perm_proc / "cwd"}

            def fake_readlink(path):
                if Path(path) in blocked:
                    raise PermissionError("permission denied")
                return real_readlink(path)

            buf = io.StringIO()
            with patch.object(os, "readlink", fake_readlink):
                with contextlib.redirect_stdout(buf):
                    with self.assertRaises(SystemExit) as exited:
                        self.mod.main(
                            ["--manifest", str(manifest)],
                            proc_root=fake_proc,
                            uid=os.getuid(),
                            self_pid=999999,
                        )

            output = buf.getvalue()
            message = str(exited.exception)
            self.assertIn("PID=2001 ", output)
            self.assertIn('argv=["mystery", "--flag"]', output)
            self.assertIn("cwd=/ ", output)
            self.assertIn("creator=missing_exe_case core.pid=42", output)
            self.assertIn("PID=2002 ", output)
            self.assertIn('argv=["secret", "run"]', output)
            self.assertIn("cwd=unknown ", output)
            self.assertIn(f"creator={creator} core.pid=43", output)
            self.assertNotIn("PID=2003 ", output)
            self.assertIn("fixture process leaks: 2", output)
            self.assertIn("unreadable process environments: 0", output)
            self.assertIn("crates/testkit/README.md", message)
            self.assertIn("Verify each PID", message)
            self.assertIn("hc-shutdown-", message)

    def test_leftover_directory_failure_includes_readme_and_cleanup_guidance(self):
        with tempfile.TemporaryDirectory() as tmp, tempfile.TemporaryDirectory(
            dir=FIXTURE_ROOT, prefix=FIXTURE_PREFIX
        ) as leftover:
            tmp_path = Path(tmp)
            manifest = tmp_path / "manifest"
            manifest.mkdir()
            creator = "pane_answer::keys_hc_refuses@tests/session.rs:12:3"
            (manifest / "leftover").write_text(f"{leftover}\n{creator}")
            fake_proc = tmp_path / "proc"
            fake_proc.mkdir()

            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                with self.assertRaises(SystemExit) as exited:
                    self.mod.main(
                        ["--manifest", str(manifest)],
                        proc_root=fake_proc,
                        uid=os.getuid(),
                        self_pid=999999,
                    )

            output = buf.getvalue()
            message = str(exited.exception)
            self.assertIn(f"fixture directory left: {leftover} creator={creator}", output)
            self.assertIn("fixture process leaks: 0", output)
            self.assertIn("crates/testkit/README.md", message)
            self.assertIn("1 leftover fixture directories", message)

    def test_ci_audits_before_cleaning_only_the_owned_root(self):
        with tempfile.TemporaryDirectory() as tmp:
            parent = Path(tmp)
            foreign = parent / "tp.other"
            foreign.mkdir()
            (foreign / "keep").touch()
            stub = parent / "make"
            stub.write_text("""#!/bin/bash
set -eu
if [[ $1 == check-backend ]]; then
  test "$TP_HC_FIXTURE_ROOT" = "$TMPDIR/tp.owned"
  dir="$TP_HC_FIXTURE_ROOT/tp-fixture-sample"
  mkdir "$dir"
  echo "$dir" > "$TP_HC_FIXTURE_MANIFEST/record"
fi
""")
            stub.chmod(stat.S_IRWXU)
            mktemp = parent / "mktemp"
            mktemp.write_text("""#!/bin/bash
set -eu
if [[ $2 == /dev/shm/* ]]; then
  mkdir "$TMPDIR/tp.owned"
  echo "$TMPDIR/tp.owned"
else
  exec /usr/bin/mktemp "$@"
fi
""")
            mktemp.chmod(stat.S_IRWXU)
            env = dict(os.environ, TMPDIR=tmp, TP_HC_FIXTURE_ROOT="", CHECK_LOG_DIR=tmp,
                       PATH=tmp+os.pathsep+os.environ["PATH"])
            result = subprocess.run(["bash", "scripts/run-check.sh", "check-ci", str(stub)],
                                    env=env, cwd=REPO_ROOT, capture_output=True, text=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("fixture directory left:", result.stdout, result.stderr)
            self.assertEqual((parent / "owned-fixture-root").read_text().strip(), str(parent / "tp.owned"))
            self.assertFalse((parent / "tp.owned").exists())
            self.assertTrue((foreign / "keep").exists())

    def test_check_ci_exports_manifest_before_arming_exit_and_always_cleans_up(self):
        script = (REPO_ROOT / "scripts/run-check.sh").read_text()
        self.assertLess(script.rindex("export TP_HC_FIXTURE_MANIFEST="), script.index("trap 'finish"), "In run-check.sh, export TP_HC_FIXTURE_MANIFEST in the main flow before registering the EXIT trap")

    def test_killed_check_only_cleans_its_registered_root(self):
        with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
            logs = Path(tmp)
            roots = []
            for _ in range(2):
                created = subprocess.run(["mktemp", "-d", "/dev/shm/tp.XXXXXXXX"], capture_output=True, text=True)
                if created.returncode:
                    self.skipTest("Cannot create an isolated /dev/shm directory")
                root = Path(created.stdout.strip())
                roots.append(root)
                stack.callback(lambda path=root: path.rmdir() if path.exists() else None)
            owned, foreign = roots
            stub = logs / "make"
            stub.write_text("""#!/bin/bash
if [[ $1 == check-backend ]]; then
  kill -KILL "$TEST_CHECK_PID"
fi
""")
            stub.chmod(stat.S_IRWXU)
            mktemp = logs / "mktemp"
            mktemp.write_text("""#!/bin/bash
if [[ $2 == /dev/shm/* ]]; then
  echo "$TEST_ROOT"
else
  exec /usr/bin/mktemp "$@"
fi
""")
            mktemp.chmod(stat.S_IRWXU)
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ["PATH"], TMPDIR=tmp,
                       CHECK_LOG_DIR=tmp, TP_HC_FIXTURE_ROOT="", TEST_ROOT=str(owned))

            def run(*args):
                return subprocess.run(args, env=env, cwd=REPO_ROOT, capture_output=True, text=True, timeout=10)

            result = run("bash", "-c", 'export TEST_CHECK_PID=$$; exec bash scripts/run-check.sh check-ci make')
            self.assertEqual(result.returncode, -signal.SIGKILL, result.stderr)
            record = logs / "owned-fixture-root"
            self.assertTrue(record.is_file(), "Record the CI-owned root as soon as mktemp succeeds")
            self.assertEqual(record.read_text().strip(), str(owned))
            for path in [str(foreign), str(owned) + "/../" + foreign.name, tmp]:
                record.write_text(path + "\n")
                run("bash", "scripts/run-check.sh", "cleanup-ci").check_returncode()
                self.assertTrue(foreign.is_dir())
                self.assertTrue(owned.is_dir())
            record.write_text(str(owned) + "\n")
            result = run("bash", "scripts/run-check.sh", "cleanup-ci")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("fixture process leaks: 0", result.stdout)
            self.assertFalse(owned.exists())
            self.assertTrue(foreign.is_dir())
            self.assertEqual(list(logs.glob("troupe-check.*")), [])
            run("bash", "scripts/run-check.sh", "cleanup-ci").check_returncode()

    def test_check_ci_forwards_signals_and_waits_before_removing_manifest(self):
        for sig, via_make in product((signal.SIGINT, signal.SIGTERM), (False, True)):
            with self.subTest(signal=sig.name, via_make=via_make):
                self._check_ci_signal(sig, via_make)

    def test_check_ci_escalates_sigint_to_sigterm(self):
        for via_make in (False, True):
            with self.subTest(via_make=via_make):
                self._check_ci_signal(signal.SIGTERM, via_make, escalate=True)

    def _check_ci_signal(self, sig, via_make, escalate=False):
        fix = (
            "In scripts/run-check.sh, cancel() must keep TERM enabled while handling INT, "
            "forward TERM to both process groups and wait before removing the manifest."
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            stub = root / "make"
            stub.write_text("""#!/usr/bin/env python3.11
import os, signal, sys, time
from pathlib import Path

manifest = Path(os.environ["TP_HC_FIXTURE_MANIFEST"])
marker = manifest.parent / sys.argv[1]

def stop(signum, frame):
    time.sleep(0.1)
    if manifest.is_dir():
        marker.write_text(signal.Signals(signum).name)
    sys.exit(1)

signal.signal(signal.SIGINT, signal.SIG_IGN if os.environ["IGNORE_INT"] == "1" else stop)
signal.signal(signal.SIGTERM, stop)
marker.touch()
time.sleep(3)
sys.exit(1)
""")
            stub.chmod(stat.S_IRWXU)
            markers = [root / stage for stage in ("check-backend", "check-repo-static")]
            command = ["make", "check-ci", f"MAKE={stub}"] if via_make else [
                "bash", "scripts/run-check.sh", "check-ci", str(stub)
            ]
            with subprocess.Popen(
                command,
                cwd=REPO_ROOT,
                env={**os.environ, "TMPDIR": tmp, "CHECK_LOG_DIR": tmp, "IGNORE_INT": str(int(escalate))},
                start_new_session=True,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            ) as proc:
                try:
                    deadline = time.monotonic() + 5
                    while not all(marker.exists() for marker in markers):
                        self.assertIsNone(proc.poll())
                        self.assertLess(time.monotonic(), deadline)
                        time.sleep(0.02)

                    def send(request):
                        if via_make:
                            os.killpg(proc.pid, request)
                        else:
                            proc.send_signal(request)

                    if escalate:
                        send(signal.SIGINT)
                        with self.assertRaises(subprocess.TimeoutExpired, msg=fix):
                            proc.wait(timeout=0.2)
                    send(sig)
                    try:
                        status = proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        self.fail(fix)
                    self.assertNotEqual(status, 0, fix)
                    if not via_make:
                        self.assertEqual(status, 128 + sig, fix)
                    for marker in markers:
                        self.assertEqual(marker.read_text(), sig.name, fix)
                    self.assertFalse((root / "check-client-build").exists())
                    self.assertIn("fixture process leaks: 0", (root / "leaks.log").read_text(), fix)
                    self.assertEqual(list(root.glob("troupe-check.*")), [], fix)
                finally:
                    if proc.poll() is None:
                        proc.kill()

    def test_makefile_check_cleans_manifest_on_sigterm_and_sigint(self):
        for sig in (signal.SIGTERM, signal.SIGINT):
            with self.subTest(signal=sig.name), tempfile.TemporaryDirectory() as tmp:
                tmp_path = Path(tmp)
                marker = tmp_path / "manifest.path"
                stub_make = tmp_path / "fake-make.sh"
                stub_make.write_text(
                    "#!/bin/sh\n"
                    f"printf '%s\\n' \"$TP_HC_FIXTURE_MANIFEST\" > '{marker}.tmp'\n"
                    f"mv '{marker}.tmp' '{marker}'\n"
                    "exec sleep 30\n"
                )
                stub_make.chmod(stat.S_IRWXU)

                env = dict(os.environ)
                for key in ("MAKEFLAGS", "MAKELEVEL", "MFLAGS", "TP_HC_FIXTURE_MANIFEST"):
                    env.pop(key, None)
                env["TMPDIR"] = str(tmp_path)

                proc = subprocess.Popen(
                    ["make", "-C", str(REPO_ROOT), "check", f"MAKE={stub_make}"],
                    env=env,
                    start_new_session=True,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                try:
                    deadline = time.monotonic() + 10
                    while not marker.exists():
                        if proc.poll() is not None:
                            self.fail(f"make exited early: {proc.communicate()}")
                        self.assertLess(time.monotonic(), deadline, "timed out waiting for manifest")
                        time.sleep(0.05)

                    manifest_path = Path(marker.read_text().strip())
                    self.assertTrue(manifest_path.is_dir(), f"missing manifest dir {manifest_path}")
                    self.assertEqual(manifest_path.parent, tmp_path)

                    os.killpg(proc.pid, sig)
                    proc.communicate(timeout=5)
                finally:
                    if proc.poll() is None:
                        os.killpg(proc.pid, signal.SIGKILL)
                        proc.wait()

                self.assertNotEqual(proc.returncode, 0)
                self.assertFalse(
                    manifest_path.exists(),
                    f"manifest directory leaked on {sig.name}: {manifest_path}",
                )
                self.assertEqual(list(tmp_path.glob("troupe-check.*")), [])


if __name__ == "__main__":
    unittest.main()
