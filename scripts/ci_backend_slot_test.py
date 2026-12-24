import fcntl
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

from scripts import ci_backend_slot


SCRIPTS_DIR = Path(__file__).resolve().parent
SLOT_SCRIPT = SCRIPTS_DIR / "ci_backend_slot.py"
RUN_CHECK_SCRIPT = SCRIPTS_DIR / "run-check.sh"


def wait_until(predicate, timeout=5.0, message="condition timed out"):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.02)
    raise AssertionError(message)


def stop_proc(proc):
    try:
        if proc.poll() is None:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            proc.wait(timeout=5)
    finally:
        for stream in (proc.stdout, proc.stderr):
            if stream is not None:
                stream.close()


def cleanup_recorded_pids(root):
    for marker in list(root.glob("*.acquired")):
        try:
            pid = int(marker.read_text().strip())
        except (OSError, ValueError):
            continue
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass


class BackendSlotTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.addCleanup(cleanup_recorded_pids, self.root)
        self.lock_dir = self.root / "locks"
        self.env = {
            key: value
            for key, value in os.environ.items()
            if key
            not in (
                "CI_BACKEND_SLOTS",
                "CI_LOCK_DIR",
                "CI_SKIP_BACKEND",
                "CI_SKIP_HC",
                "CHECK_LOG_DIR",
                "CI_SLOT_KILL_GRACE",
            )
        }
        self.env["CI_LOCK_DIR"] = str(self.lock_dir)

    def make_holder(self):
        script = self.root / "holder.py"
        script.write_text(
            "import os, signal, sys, time\n"
            "from pathlib import Path\n"
            "tag = sys.argv[1]\n"
            "root = Path(sys.argv[2])\n"
            "mode = sys.argv[3] if len(sys.argv) > 3 else 'normal'\n"
            "def on_sig(sig, frame):\n"
            "    (root / f'{tag}.sig').write_text(str(sig))\n"
            "    sys.exit(128 + sig)\n"
            "if mode == 'ignore_term':\n"
            "    signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
            "    signal.signal(signal.SIGINT, signal.SIG_IGN)\n"
            "    if not os.fork():\n"
            "        os.setsid()\n"
            "        signal.signal(signal.SIGTERM, signal.SIG_IGN)\n"
            "        signal.signal(signal.SIGINT, signal.SIG_IGN)\n"
            "        child_tmp = root / f'{tag}.child.tmp'\n"
            "        child_tmp.write_text(str(os.getpid()))\n"
            "        child_tmp.rename(root / f'{tag}.child.acquired')\n"
            "        deadline = time.monotonic() + 30.0\n"
            "        while time.monotonic() < deadline and not (root / f'{tag}.release').exists():\n"
            "            time.sleep(0.02)\n"
            "        sys.exit(0)\n"
            "else:\n"
            "    signal.signal(signal.SIGTERM, on_sig)\n"
            "    signal.signal(signal.SIGINT, on_sig)\n"
            "tmp = root / f'{tag}.tmp'\n"
            "tmp.write_text(str(os.getpid()))\n"
            "tmp.rename(root / f'{tag}.acquired')\n"
            "release = root / f'{tag}.release'\n"
            "deadline = time.monotonic() + 30.0\n"
            "while time.monotonic() < deadline and not release.exists():\n"
            "    time.sleep(0.02)\n"
        )
        return script

    def hold_slot_fd(self, index):
        self.lock_dir.mkdir(parents=True, exist_ok=True)
        path = self.lock_dir / f"troupe-ci-backend-slot-{index}.lock"
        fd = os.open(path, os.O_CREAT | os.O_RDWR, 0o644)
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return fd

    def test_unset_slots_runs_command_directly_without_lock_files(self):
        ok = subprocess.run(
            [sys.executable, str(SLOT_SCRIPT), "--", sys.executable, "-c", "print('direct-ok')"],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=5,
        )
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertIn("direct-ok", ok.stdout)
        self.assertFalse(self.lock_dir.exists())

        fail = subprocess.run(
            [sys.executable, str(SLOT_SCRIPT), "--", sys.executable, "-c", "import sys; sys.exit(17)"],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=5,
        )
        self.assertEqual(fail.returncode, 17)

    def test_invalid_slots_and_poll_interval_values_fail_explicitly(self):
        marker = self.root / "should-not-run"
        for bad in ("0", "-2", "abc", "", "1.5"):
            with self.subTest(kind="slots", bad=bad):
                res = subprocess.run(
                    [
                        sys.executable,
                        str(SLOT_SCRIPT),
                        "--",
                        sys.executable,
                        "-c",
                        f"from pathlib import Path; Path({str(marker)!r}).touch()",
                    ],
                    env=dict(self.env, CI_BACKEND_SLOTS=bad),
                    capture_output=True,
                    text=True,
                    timeout=5,
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("CI_BACKEND_SLOTS", res.stderr)
                self.assertFalse(marker.exists())

        for bad_poll in ("0", "-0.1", "nan", "inf", "-inf", "abc"):
            with self.subTest(kind="poll_interval", bad=bad_poll):
                res = subprocess.run(
                    [
                        sys.executable,
                        str(SLOT_SCRIPT),
                        "--poll-interval",
                        bad_poll,
                        "--",
                        sys.executable,
                        "-c",
                        f"from pathlib import Path; Path({str(marker)!r}).touch()",
                    ],
                    env=dict(self.env, CI_BACKEND_SLOTS="1"),
                    capture_output=True,
                    text=True,
                    timeout=5,
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn("--poll-interval", res.stderr)
                self.assertFalse(marker.exists())

    def test_two_slots_allow_two_concurrent_and_block_third_until_release(self):
        holder = self.make_holder()
        env = dict(self.env, CI_BACKEND_SLOTS="2")
        procs = []
        try:
            for tag in ("p1", "p2"):
                procs.append(
                    subprocess.Popen(
                        [sys.executable, str(SLOT_SCRIPT), "--", sys.executable, str(holder), tag, str(self.root)],
                        env=env,
                        start_new_session=True,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                )
            wait_until(
                lambda: (self.root / "p1.acquired").exists() and (self.root / "p2.acquired").exists(),
                message="first two workers must acquire two slots concurrently",
            )

            p3 = subprocess.Popen(
                [sys.executable, str(SLOT_SCRIPT), "--", sys.executable, str(holder), "p3", str(self.root)],
                env=env,
                start_new_session=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            procs.append(p3)
            wait_line = p3.stdout.readline()
            self.assertIn("waiting for backend slot", wait_line)
            time.sleep(0.15)
            self.assertFalse((self.root / "p3.acquired").exists(), "third worker must block when 2 slots are full")

            (self.root / "p1.release").touch()
            wait_until(
                lambda: (self.root / "p3.acquired").exists(),
                message="third worker must acquire freed slot after first exits",
            )

            (self.root / "p2.release").touch()
            (self.root / "p3.release").touch()
            outputs = [proc.communicate(timeout=5) for proc in procs]
            for proc, (out, err) in zip(procs, outputs):
                self.assertEqual(proc.returncode, 0, out + err)
            p1_out, p2_out, p3_rest = (out for out, _ in outputs)
            p3_out = wait_line + p3_rest
            self.assertIn("acquired backend slot", p1_out)
            self.assertIn("acquired backend slot", p2_out)
            self.assertIn("waiting for backend slot", p3_out)
            self.assertIn("acquired backend slot", p3_out)
            self.assertIn("wait=", p3_out)
        finally:
            for proc in procs:
                stop_proc(proc)

    def test_signal_while_waiting_cancels_promptly_and_never_runs_command(self):
        fd = self.hold_slot_fd(0)
        self.addCleanup(os.close, fd)
        marker = self.root / "ran"
        for sig in (signal.SIGINT, signal.SIGTERM):
            with self.subTest(sig=sig):
                proc = subprocess.Popen(
                    [
                        sys.executable,
                        str(SLOT_SCRIPT),
                        "--",
                        sys.executable,
                        "-c",
                        f"from pathlib import Path; Path({str(marker)!r}).touch()",
                    ],
                    env=dict(self.env, CI_BACKEND_SLOTS="1"),
                    start_new_session=True,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT,
                    text=True,
                )
                try:
                    wait_line = proc.stdout.readline()
                    self.assertIn("waiting for backend slot", wait_line)
                    self.assertIsNone(proc.poll())
                    self.assertFalse(marker.exists())
                    started = time.monotonic()
                    proc.send_signal(sig)
                    out, _ = proc.communicate(timeout=2)
                    self.assertLess(time.monotonic() - started, 1.5)
                    self.assertEqual(proc.returncode, 128 + sig, wait_line + out)
                    self.assertFalse(marker.exists())
                finally:
                    stop_proc(proc)

    def test_signal_and_sigkill_while_holding_release_slot_and_leave_no_orphan_child(self):
        holder = self.make_holder()
        env = dict(self.env, CI_BACKEND_SLOTS="1")
        for sig in (signal.SIGTERM, signal.SIGKILL):
            with self.subTest(sig=sig):
                tag = f"hold-{int(sig)}"
                proc = subprocess.Popen(
                    [sys.executable, str(SLOT_SCRIPT), "--", sys.executable, str(holder), tag, str(self.root)],
                    env=env,
                    start_new_session=True,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT,
                    text=True,
                )
                try:
                    wait_until(lambda: (self.root / f"{tag}.acquired").exists(), message="holder did not acquire slot")
                    child_pid = (self.root / f"{tag}.acquired").read_text().strip()
                    proc.send_signal(sig)
                    proc.wait(timeout=5)
                    if sig == signal.SIGTERM:
                        self.assertEqual(proc.returncode, 128 + sig)
                        self.assertEqual((self.root / f"{tag}.sig").read_text(), str(int(sig)))
                        self.assertFalse(
                            (Path("/proc") / child_pid).exists(),
                            "ci_backend_slot.py released the slot before child exited; reap children before closing lock FD",
                        )
                    else:
                        wait_until(
                            lambda: not (Path("/proc") / child_pid).exists(),
                            timeout=2.0,
                            message=(
                                f"ci_backend_slot.py left orphan child pid {child_pid} alive after SIGKILL; "
                                "set PR_SET_PDEATHSIG on Linux when spawning the child process"
                            ),
                        )
                    next_run = subprocess.run(
                        [sys.executable, str(SLOT_SCRIPT), "--", sys.executable, "-c", "print('reacquired')"],
                        env=env,
                        capture_output=True,
                        text=True,
                        timeout=3,
                    )
                    self.assertEqual(next_run.returncode, 0, next_run.stderr)
                    self.assertIn("reacquired", next_run.stdout)
                finally:
                    stop_proc(proc)

    def test_outer_slot_reaps_adopted_grandchild_zombies_while_child_still_running(self):
        holder = self.make_holder()
        outer_locks = self.root / "outer-locks"
        inner_locks = self.root / "inner-locks"
        driver = self.root / "nested_driver.py"
        driver.write_text(
            "import os, signal, subprocess, sys, time\n"
            "from pathlib import Path\n"
            "root = Path(sys.argv[1])\n"
            "slot_script = sys.argv[2]\n"
            "holder = sys.argv[3]\n"
            "inner_locks = sys.argv[4]\n"
            "env = dict(os.environ, CI_BACKEND_SLOTS='1', CI_LOCK_DIR=inner_locks)\n"
            "inner = subprocess.Popen(\n"
            "    [sys.executable, slot_script, '--', sys.executable, holder, 'nested', str(root)],\n"
            "    env=env,\n"
            "    start_new_session=True,\n"
            ")\n"
            "acquired = root / 'nested.acquired'\n"
            "deadline = time.monotonic() + 5.0\n"
            "while not acquired.exists() and time.monotonic() < deadline:\n"
            "    time.sleep(0.02)\n"
            "assert acquired.exists(), 'inner holder did not acquire slot'\n"
            "inner.send_signal(signal.SIGKILL)\n"
            "inner.wait(timeout=5)\n"
            "(root / 'inner_killed').touch()\n"
            "release = root / 'outer_release'\n"
            "until = time.monotonic() + 15.0\n"
            "while not release.exists() and time.monotonic() < until:\n"
            "    time.sleep(0.02)\n"
        )
        outer = subprocess.Popen(
            [
                sys.executable,
                str(SLOT_SCRIPT),
                "--",
                sys.executable,
                str(driver),
                str(self.root),
                str(SLOT_SCRIPT),
                str(holder),
                str(inner_locks),
            ],
            env=dict(self.env, CI_BACKEND_SLOTS="1", CI_LOCK_DIR=str(outer_locks)),
            start_new_session=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        try:
            wait_until(
                lambda: (self.root / "inner_killed").exists() and (self.root / "nested.acquired").exists(),
                timeout=5.0,
                message="nested driver did not kill inner slot runner",
            )
            grandchild_pid = (self.root / "nested.acquired").read_text().strip()
            proc_dir = Path("/proc") / grandchild_pid
            try:
                wait_until(
                    lambda: not proc_dir.exists(),
                    timeout=2.0,
                    message="adopted grandchild stayed in /proc",
                )
            except AssertionError:
                status_line = "unknown"
                try:
                    for line in (proc_dir / "status").read_text(encoding="utf-8").splitlines():
                        if line.startswith(("State:", "PPid:")):
                            status_line = line if status_line == "unknown" else f"{status_line}, {line}"
                except OSError:
                    pass
                self.fail(
                    f"Outer ci_backend_slot.py enabled PR_SET_CHILD_SUBREAPER but left adopted grandchild pid "
                    f"{grandchild_pid} unreaped while running ({status_line}); drain exited children with "
                    "os.waitpid(-1, os.WNOHANG) inside SlotRunner.run_child."
                )
            self.assertIsNone(outer.poll(), "outer slot runner should still be alive when grandchild is reaped")
            (self.root / "outer_release").touch()
            out, _ = outer.communicate(timeout=5)
            self.assertEqual(outer.returncode, 0, out)
        finally:
            (self.root / "outer_release").touch()
            stop_proc(outer)

    def test_outer_slot_clears_slot_env_for_child_preventing_nested_self_deadlock(self):
        nested = subprocess.run(
            [
                sys.executable,
                str(SLOT_SCRIPT),
                "--",
                sys.executable,
                str(SLOT_SCRIPT),
                "--",
                sys.executable,
                "-c",
                "import os; assert 'CI_BACKEND_SLOTS' not in os.environ and 'CI_LOCK_DIR' not in os.environ; print('nested-ok')",
            ],
            env=dict(self.env, CI_BACKEND_SLOTS="1", CI_SLOT_KILL_GRACE="1"),
            capture_output=True,
            text=True,
            timeout=3,
        )
        self.assertEqual(nested.returncode, 0, nested.stdout + nested.stderr)
        self.assertIn("nested-ok", nested.stdout)

    def test_term_escalates_and_reaps_term_ignoring_child_and_detached_grandchild_before_releasing_slot(self):
        holder = self.make_holder()
        env = dict(self.env, CI_BACKEND_SLOTS="1", CI_SLOT_KILL_GRACE="0.3")
        tag = "stubborn"
        proc = subprocess.Popen(
            [
                sys.executable,
                str(SLOT_SCRIPT),
                "--",
                sys.executable,
                str(holder),
                tag,
                str(self.root),
                "ignore_term",
            ],
            env=env,
            start_new_session=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        try:
            wait_until(
                lambda: (self.root / f"{tag}.acquired").exists() and (self.root / f"{tag}.child.acquired").exists(),
                message="stubborn holder and detached grandchild did not start",
            )
            child_pid = (self.root / f"{tag}.acquired").read_text().strip()
            grandchild_pid = (self.root / f"{tag}.child.acquired").read_text().strip()
            proc.send_signal(signal.SIGTERM)
            out, _ = proc.communicate(timeout=4)
            self.assertEqual(proc.returncode, 128 + signal.SIGTERM, out)
            for label, pid in (("child", child_pid), ("detached grandchild", grandchild_pid)):
                self.assertFalse(
                    (Path("/proc") / pid).exists(),
                    f"ci_backend_slot.py released the slot while {label} pid {pid} was still alive; "
                    "enable PR_SET_CHILD_SUBREAPER, escalate to SIGKILL after the grace window, and reap descendants before closing lock FD",
                )
            next_run = subprocess.run(
                [sys.executable, str(SLOT_SCRIPT), "--", sys.executable, "-c", "print('reacquired')"],
                env=env,
                capture_output=True,
                text=True,
                timeout=3,
            )
            self.assertEqual(next_run.returncode, 0, next_run.stderr)
            self.assertIn("reacquired", next_run.stdout)
        finally:
            stop_proc(proc)

    def test_acquire_signal_during_post_lock_metadata_write_closes_lock_fd(self):
        for target_name in ("os.ftruncate", "os.write"):
            with self.subTest(target=target_name):
                runner = ci_backend_slot.SlotRunner()
                lock_dir = self.root / f"post-lock-{target_name.replace('.', '-')}"
                real_fn = getattr(os, target_name.split(".")[1])

                def trigger_signal(*args, **kwargs):
                    runner.handle_signal(signal.SIGTERM, None)
                    return real_fn(*args, **kwargs)

                with patch(target_name, side_effect=trigger_signal):
                    with self.assertRaises(ci_backend_slot.SignalCancel) as raised:
                        runner.acquire(1, lock_dir, 0.05)
                self.assertEqual(raised.exception.signum, signal.SIGTERM)
                lock_path = lock_dir / "troupe-ci-backend-slot-0.lock"
                fd = os.open(lock_path, os.O_CREAT | os.O_RDWR, 0o644)
                try:
                    try:
                        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    except OSError as error:
                        self.fail(
                            f"Lock FD leaked after SIGTERM during {target_name} ({error}); "
                            "keep self.waiting False outside time.sleep and close fd inside try/except BaseException"
                        )
                finally:
                    os.close(fd)

    def setup_fake_run_check_repo(self, *, frontend_sleep=0.0):
        work = self.root / f"repo-{time.monotonic_ns()}"
        logs = work / "logs"
        scripts_dir = work / "scripts"
        logs.mkdir(parents=True)
        scripts_dir.mkdir(parents=True)
        (scripts_dir / "run-check.sh").symlink_to(RUN_CHECK_SCRIPT)
        (scripts_dir / "check-hc-leaks.py").write_text(
            "import sys\n"
            "from pathlib import Path\n"
            "if '--count-only' in sys.argv:\n"
            "    Path('counted').touch()\n"
            "else:\n"
            "    Path('leaks-checked').touch()\n"
        )
        fake_make = work / "fake-make"
        fake_make.write_text(
            "#!/usr/bin/env bash\n"
            "set -eu\n"
            "target=$1\n"
            "touch \"$target.started\"\n"
            f"if [[ $target == check-repo-static && {frontend_sleep} != 0.0 ]]; then sleep {frontend_sleep}; fi\n"
            "touch \"$target.done\"\n"
            "echo \"$target ok\"\n"
        )
        fake_make.chmod(0o755)
        return work, logs, fake_make

    def test_run_check_ci_frontend_runs_unblocked_while_backend_waits_for_slot(self):
        work, logs, fake_make = self.setup_fake_run_check_repo()
        fd = self.hold_slot_fd(0)
        closed = False
        try:
            proc = subprocess.Popen(
                ["bash", "scripts/run-check.sh", "check-ci", str(fake_make)],
                cwd=work,
                env=dict(
                    self.env,
                    TMPDIR=str(work),
                    CHECK_LOG_DIR=str(logs),
                    TP_HC_FIXTURE_ROOT=str(work),
                    CI_BACKEND_SLOTS="1",
                ),
                start_new_session=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
            )
            try:
                wait_until(
                    lambda: (work / "layout-check-built.done").exists(),
                    timeout=5.0,
                    message="frontend lane must finish without waiting for busy backend slot",
                )
                wait_until(
                    lambda: (logs / "check-backend.log").exists()
                    and "waiting for backend slot" in (logs / "check-backend.log").read_text(),
                    timeout=5.0,
                    message="backend lane must enter slot wait while slot is held",
                )
                self.assertFalse((work / "check-backend.started").exists(), "backend must stay blocked while slot held")
                os.close(fd)
                closed = True
                out, _ = proc.communicate(timeout=5)
                self.assertEqual(proc.returncode, 0, out)
                self.assertTrue((work / "check-backend.done").exists())
                self.assertTrue((work / "check-hc.done").exists())
                self.assertTrue((work / "leaks-checked").exists())
                self.assertIn("waiting for backend slot", out)
            finally:
                stop_proc(proc)
        finally:
            if not closed:
                os.close(fd)

    def test_run_check_ci_skip_modes_respect_slot_rules(self):
        fd = self.hold_slot_fd(0)
        closed = False
        try:
            work_fe, logs_fe, make_fe = self.setup_fake_run_check_repo()
            fe_only = subprocess.run(
                ["bash", "scripts/run-check.sh", "check-ci", str(make_fe)],
                cwd=work_fe,
                env=dict(
                    self.env,
                    TMPDIR=str(work_fe),
                    CHECK_LOG_DIR=str(logs_fe),
                    TP_HC_FIXTURE_ROOT=str(work_fe),
                    CI_BACKEND_SLOTS="1",
                    CI_SKIP_BACKEND="1",
                    CI_SKIP_HC="1",
                ),
                capture_output=True,
                text=True,
                timeout=5,
            )
            self.assertEqual(fe_only.returncode, 0, fe_only.stdout + fe_only.stderr)
            self.assertTrue((work_fe / "layout-check-built.done").exists())
            self.assertTrue((work_fe / "leaks-checked").exists())
            self.assertFalse((work_fe / "check-backend.started").exists())
            self.assertFalse((work_fe / "check-hc.started").exists())

            work_hc, logs_hc, make_hc = self.setup_fake_run_check_repo()
            hc_proc = subprocess.Popen(
                ["bash", "scripts/run-check.sh", "check-ci", str(make_hc)],
                cwd=work_hc,
                env=dict(
                    self.env,
                    TMPDIR=str(work_hc),
                    CHECK_LOG_DIR=str(logs_hc),
                    TP_HC_FIXTURE_ROOT=str(work_hc),
                    CI_BACKEND_SLOTS="1",
                    CI_SKIP_BACKEND="1",
                    CI_SKIP_HC="0",
                ),
                start_new_session=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
            )
            try:
                wait_until(
                    lambda: (work_hc / "layout-check-built.done").exists(),
                    timeout=5.0,
                    message="frontend must finish before check-hc waits on slot",
                )
                wait_until(
                    lambda: (logs_hc / "check-hc.log").exists()
                    and "waiting for backend slot" in (logs_hc / "check-hc.log").read_text(),
                    timeout=5.0,
                    message="check-hc must enter slot wait while slot is held",
                )
                self.assertFalse((work_hc / "check-backend.started").exists())
                self.assertFalse((work_hc / "check-hc.started").exists())
                os.close(fd)
                closed = True
                out, _ = hc_proc.communicate(timeout=5)
                self.assertEqual(hc_proc.returncode, 0, out)
                self.assertFalse((work_hc / "check-backend.started").exists())
                self.assertTrue((work_hc / "check-hc.done").exists())
                self.assertTrue((work_hc / "leaks-checked").exists())
            finally:
                stop_proc(hc_proc)
        finally:
            if not closed:
                os.close(fd)

    def test_run_check_ci_signal_while_backend_waits_for_slot_cancels_cleanly(self):
        work, logs, fake_make = self.setup_fake_run_check_repo(frontend_sleep=5.0)
        fd = self.hold_slot_fd(0)
        self.addCleanup(os.close, fd)
        proc = subprocess.Popen(
            ["bash", "scripts/run-check.sh", "check-ci", str(fake_make)],
            cwd=work,
            env=dict(
                self.env,
                TMPDIR=str(work),
                CHECK_LOG_DIR=str(logs),
                TP_HC_FIXTURE_ROOT=str(work),
                CI_BACKEND_SLOTS="1",
            ),
            start_new_session=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        try:
            wait_until(lambda: (work / "check-repo-static.started").exists(), message="frontend did not start")
            wait_until(
                lambda: (logs / "check-backend.log").exists()
                and "waiting for backend slot" in (logs / "check-backend.log").read_text(),
                timeout=5.0,
                message="backend lane did not enter slot wait before SIGTERM",
            )
            started = time.monotonic()
            proc.send_signal(signal.SIGTERM)
            out, _ = proc.communicate(timeout=3)
            self.assertLess(time.monotonic() - started, 2.0)
            self.assertEqual(proc.returncode, 143, out)
            self.assertFalse((work / "check-backend.started").exists())
            self.assertTrue((work / "leaks-checked").exists())
        finally:
            stop_proc(proc)


if __name__ == "__main__":
    unittest.main()
