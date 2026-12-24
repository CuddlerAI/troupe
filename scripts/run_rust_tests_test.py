import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

from scripts import ci_fixture


SCRIPT = Path(__file__).with_name("run-rust-tests.py").resolve()
spec = importlib.util.spec_from_file_location("run_rust_tests", SCRIPT)
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)

CARGO = """#!/usr/bin/env python3.11
from pathlib import Path
import sys, os
with open("commands","a") as out:
    print(*sys.argv[1:],file=out)
if sys.argv[1]=="metadata":
    print(Path("metadata").read_text())
elif "--no-run" in sys.argv:
    print(Path("artifacts").read_text())
elif "--doc" in sys.argv:
    Path("doc").write_text(os.environ["RUST_TEST_THREADS"])
else:
    sys.exit(5)
"""

HARNESS = """#!/usr/bin/env python3.11
import os, signal, sys, time
from pathlib import Path
root = Path(os.environ["CASE"])
name = Path(sys.argv[0]).name
assert Path.cwd() == root / ("crate-tool" if name=="tool" else "crate-trp")
if name != "unit":
    assert (root/"unit.done").exists(), "finish unit before starting integration tests"
with open(root / (name + ".calls"), "a") as out:
    out.write(os.environ["RUST_TEST_THREADS"] + " " + " ".join(sys.argv[1:]) + "\\n")
is_retry = "--exact" in sys.argv[1:]
if is_retry and os.environ.get("HOLD_ON_RETRY"):
    mode = os.environ["HOLD_ON_RETRY"]
    def finish(sig, frame):
        (root / (name + ".stopped")).write_text(str(sig))
        sys.exit(0)
    signal.signal(signal.SIGTERM, finish)
    signal.signal(signal.SIGINT, finish)
    if not os.fork():
        name += ".child"
        if mode == "detached":
            os.setsid()
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
    marker = root / (name + ".tmp")
    marker.write_text(str(os.getpid()))
    marker.rename(root / (name + ".pid"))
    time.sleep(10)
    sys.exit(7)
if is_retry:
    cases = [arg for arg in sys.argv[1:] if arg != "--exact"]
    attempt_num = len((root / (name + ".calls")).read_text().splitlines()) - 1
    outcome = os.environ.get(f"RETRY_OUTCOME_{attempt_num}", os.environ.get("RETRY_OUTCOME", "pass"))
    if outcome == "pass":
        print(f"running {len(cases)} tests")
        for case in cases:
            print(f"test {case} ... ok")
        print(f"test result: ok. {len(cases)} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s")
        sys.exit(0)
    if outcome == "zero_ran":
        print("running 0 tests")
        print("test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s")
        sys.exit(0)
    if outcome == "partial_narrow":
        passed_cases = cases[:-1]
        failed_cases = cases[-1:]
        print(f"running {len(cases)} tests")
        for case in passed_cases:
            print(f"test {case} ... ok")
        for case in failed_cases:
            print(f"test {case} ... FAILED")
        print("\\nfailures:")
        for case in failed_cases:
            print(f"    {case}")
        print(
            f"\\ntest result: FAILED. {len(passed_cases)} passed; {len(failed_cases)} failed; "
            "0 ignored; 0 measured; 0 filtered out; finished in 0.01s"
        )
        sys.exit(101)
    if outcome == "partial_missing":
        failed_cases = cases[:1]
        print("running 1 test")
        print(f"test {failed_cases[0]} ... FAILED")
        print("\\nfailures:")
        print(f"    {failed_cases[0]}")
        print("\\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s")
        sys.exit(101)
    print(f"running {len(cases)} tests")
    for case in cases:
        print(f"test {case} ... FAILED")
    print("\\nfailures:\\n")
    for case in cases:
        print(f"    {case}")
    print(f"\\ntest result: FAILED. 0 passed; {len(cases)} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s")
    sys.exit(101)
if os.environ.get("HOLD") and (name == "unit" if os.environ["HOLD"] == "interrupt" else name != "unit"):
    if os.environ["HOLD"] == "escalate":
        signal.signal(signal.SIGINT,signal.SIG_IGN)
    def finish(sig,frame):
        (root / (name+".stopped")).write_text(str(sig))
        sys.exit(0)
    signal.signal(signal.SIGTERM,finish)
    if os.environ["HOLD"] != "escalate":
        signal.signal(signal.SIGINT,finish)
    if not os.fork():
        name += ".child"
        if os.environ["HOLD"] == "detached":
            os.setsid()
            signal.signal(signal.SIGTERM,signal.SIG_IGN)
    marker = root / (name+".tmp")
    marker.write_text(str(os.getpid()))
    marker.rename(root / (name+".pid"))
    time.sleep(10)
    sys.exit(7)
(root / (name+".start")).write_text(os.environ["RUST_TEST_THREADS"])
until = time.monotonic()+3
if name in ("session","desktop") and len(os.sched_getaffinity(0)) > 1 and not os.environ.get("NO_OVERLAP"):
    while not all((root/(t+".start")).exists() for t in ("session","desktop")):
        assert time.monotonic()<until, "overlap session and desktop after unit"
        time.sleep(.01)
if name not in ("session","unit","desktop"):
    assert (root/"desktop.done").exists()
assert not (root/"doc").exists()
(root/(name+".done")).touch()
if name == os.environ.get("FAIL_TARGET"):
    if os.environ.get("FAIL_MODE") == "crash":
        print("running 3 tests")
        print("fatal runtime error: aborted", file=sys.stderr)
        sys.exit(101)
    cases = [item for item in os.environ.get("FAIL_CASES", "").split(",") if item]
    print(f"running {len(cases) + 1} tests")
    print("test baseline_pass ... ok")
    for case in cases:
        print(f"test {case} ... FAILED")
    print("\\nfailures:\\n")
    for case in cases:
        print(f"---- {case} stdout ----")
        print("failures:")
        print("    fake_nested_case")
    print("\\nfailures:")
    for case in cases:
        print(f"    {case}")
    print(f"\\ntest result: FAILED. 1 passed; {len(cases)} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s")
    sys.exit(101)
if name==os.environ.get("FAIL"):
    print("first failure line")
    print("last failure line",file=sys.stderr)
    sys.exit(23)
"""


class SchedulerTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        clean_env = {
            key: value
            for key, value in os.environ.items()
            if key
            not in (
                "RUST_TEST_MAX_THREADS",
                "RUST_TEST_RETRIES",
                "RUST_TEST_RETRY_MAX_CASES",
                "CI_BACKEND_SLOTS",
                "CI_LOCK_DIR",
                "CI_SKIP_BACKEND",
                "CI_SKIP_HC",
            )
        }
        self.env = dict(clean_env, CASE=temp.name, PATH=temp.name + os.pathsep + clean_env["PATH"])
        self.executable("cargo", CARGO)
        self.metadata = {"workspace_members": ["trp", "tool"], "packages": []}
        self.artifacts = [{"reason": "build-script-executed"}]
        for package, targets in [
            (
                "trp",
                [
                    ("example", "probe_cli"),
                    ("test", "session"),
                    ("lib", "trp"),
                    ("bin", "trp"),
                    ("test", "desktop"),
                ],
            ),
            ("tool", [("bin", "tool")]),
        ]:
            directory = self.root / ("crate-" + package)
            directory.mkdir()
            record = {
                "id": package,
                "name": package,
                "manifest_path": str(directory / "Cargo.toml"),
                "targets": [],
            }
            self.metadata["packages"].append(record)
            for kind, name in targets:
                target = {"name": name, "kind": [kind], "test": True}
                record["targets"].append(target)
                label = {"lib": "library", "bin": "unit"}.get(kind, name) if package == "trp" else "tool"
                path = self.executable(label, HARNESS)
                self.artifacts.append(
                    {
                        "reason": "compiler-artifact",
                        "profile": {"test": True},
                        "package_id": package,
                        "target": target,
                        "executable": str(path),
                    }
                )
        self.artifacts.append({"reason": "compiler-artifact", "profile": {"test": False}})
        (self.root / "metadata").write_text(json.dumps(self.metadata))
        (self.root / "artifacts").write_text("\n".join(map(json.dumps, self.artifacts)))

    def executable(self, name, script):
        path = self.root / name
        path.write_text(script)
        path.chmod(0o700)
        return path

    def test_discovery_covers_library_binary_example_and_rejects_missing_or_duplicate(self):
        tests = runner.discover(self.metadata, self.artifacts)
        self.assertEqual(len(tests), 6)
        other = runner.lanes(tests)["other"]
        self.assertEqual(
            [t.label for t in other],
            ["trp/test/desktop", "tool/bin/tool", "trp/example/probe_cli", "trp/lib/trp"],
        )
        with self.assertRaisesRegex(ValueError, "Missing"):
            runner.discover(self.metadata, self.artifacts[2:])
        with self.assertRaisesRegex(ValueError, "duplicate"):
            runner.discover(self.metadata, self.artifacts + [self.artifacts[1]])

    def test_numa_uses_distinct_allowed_cores_on_one_node_or_falls_back(self):
        for node, cpu, siblings in [(0, 0, "0,2"), (0, 2, "0,2"), (1, 1, "1,3"), (1, 4, "4,6")]:
            path = self.root / f"node{node}/cpu{cpu}/topology/thread_siblings_list"
            path.parent.mkdir(parents=True)
            path.write_text(siblings)
        self.assertEqual(runner.numa_cores({0, 1, 2}, 2, self.root), set())
        self.assertEqual(runner.numa_cores({0, 1, 2, 4}, 2, self.root), {1, 4})

    def test_each_runner_stays_within_24_threads_and_available_cpus(self):
        for count in range(1, 129):
            phases = runner.thread_plan(count)
            self.assertEqual(phases[0], {"unit": min(count, 16)})
            for phase in phases:
                self.assertGreater(min(phase.values()), 0)
                self.assertLessEqual(sum(phase.values()), min(count, 24), "Reduce concurrent Rust threads")
            self.assertEqual([lane for phase in phases for lane in phase], ["unit", "session", "other"])
            if count >= 24:
                self.assertEqual(phases[1:], [{"session": 20, "other": 4}])

    def test_numa_distributes_runners_and_local_processes_across_allowed_nodes(self):
        for cpu in range(8):
            path = self.root / f"node{cpu // 4}/cpu{cpu}/topology/thread_siblings_list"
            path.parent.mkdir(parents=True)
            path.write_text(str(cpu))
        for local in (True, False):
            selected = []
            for index in range(1, 5):
                name = "" if local else f"gpu-box-01-runner-{index}"
                with (
                    patch.dict(os.environ, RUNNER_NAME=name),
                    patch("os.getpid", return_value=index if local else 1),
                ):
                    selected.append(runner.numa_cores(set(range(8)), 2, self.root))
            self.assertEqual(set.union(*selected), set(range(8)), "Spread unit workers over both NUMA nodes")
            for cpus in selected:
                self.assertEqual(len({cpu // 4 for cpu in cpus}), 1)

    def test_staged_lanes_compile_once_and_run_doc_even_after_failure(self):
        result = subprocess.run(
            [sys.executable, SCRIPT],
            env=dict(self.env, FAIL="desktop"),
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=12,
        )
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("first failure line", result.stdout)
        self.assertIn("last failure line", result.stdout)
        self.assertIn("exit=23", result.stdout)
        for lane in ("session", "unit", "other"):
            self.assertIn(f"lane {lane} ", result.stdout)
        commands = (self.root / "commands").read_text()
        self.assertEqual(commands.count("--no-run"), 1)
        self.assertEqual(commands.count("--doc"), 1)
        available = len(os.sched_getaffinity(0))
        self.assertEqual(int((self.root / "doc").read_text()), min(available, 24))
        active = {}
        for line in result.stdout.splitlines():
            if not line.startswith("[rust] "):
                continue
            fields = line.split()
            if fields[2] == "start":
                active[fields[1]] = int(fields[4].split("=")[1])
                self.assertLessEqual(sum(active.values()), min(available, 24), line)
            elif "exit=" in line:
                del active[fields[1]]
        self.assertEqual(active, {})
        limits = {k: v for phase in runner.thread_plan(available) for k, v in phase.items()}
        for name in ("unit", "session", "desktop", "library", "probe_cli", "tool"):
            limit = limits.get(name, limits["other"])
            self.assertTrue((self.root / (name + ".done")).exists(), name)
            self.assertEqual(int((self.root / (name + ".start")).read_text()), limit)

    def test_interrupt_and_escalation_reap_children_and_grandchildren(self):
        for mode in ("interrupt", "escalate"):
            with self.subTest(mode=mode):
                self.check_signal(mode)

    def test_term_reaps_detached_grandchildren_that_ignore_signals(self):
        self.check_signal("detached")

    def test_check_ci_escalates_and_audits_after_stopping_integration_tests(self):
        (self.root / "scripts").symlink_to(SCRIPT.parent)
        (self.root / "Makefile").write_text(
            "check-backend:\n\texec python3.11 scripts/run-rust-tests.py\n"
            "check-repo-static check-client-build check-client-test layout-check-built:\n\t@true\n"
        )
        self.env.update(CHECK_LOG_DIR=str(self.root), TP_HC_FIXTURE_ROOT=str(self.root))
        self.check_signal("escalate", ["bash", "scripts/run-check.sh", "check-ci", "make"])
        self.assertIn("fixture process leaks: 0", (self.root / "leaks.log").read_text())

    def test_check_ci_escalates_with_backend_slots_and_releases_lock(self):
        (self.root / "scripts").symlink_to(SCRIPT.parent)
        (self.root / "Makefile").write_text(
            "check-backend:\n\texec python3.11 scripts/run-rust-tests.py\n"
            "check-repo-static check-client-build check-client-test layout-check-built:\n\t@true\n"
        )
        lock_dir = self.root / "slot-locks"
        self.env.update(
            CHECK_LOG_DIR=str(self.root),
            TP_HC_FIXTURE_ROOT=str(self.root),
            CI_BACKEND_SLOTS="1",
            CI_LOCK_DIR=str(lock_dir),
        )
        self.check_signal("escalate", ["bash", "scripts/run-check.sh", "check-ci", "make"])
        self.assertIn("fixture process leaks: 0", (self.root / "leaks.log").read_text())
        reacquire = subprocess.run(
            [sys.executable, str(SCRIPT.with_name("ci_backend_slot.py")), "--", sys.executable, "-c", "print('free')"],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=3,
        )
        self.assertEqual(reacquire.returncode, 0, reacquire.stderr)
        self.assertIn("free", reacquire.stdout)

    def test_max_threads_override_caps_thread_plan_binaries_and_doc(self):
        self.assertEqual(runner.thread_plan(128, 12), [{"unit": 12}, {"session": 10, "other": 2}])
        self.assertEqual(runner.thread_plan(128, 1), [{"unit": 1}, {"session": 1}, {"other": 1}])
        available = len(os.sched_getaffinity(0))
        cap = min(available, 4)
        result = subprocess.run(
            [sys.executable, SCRIPT],
            env=dict(self.env, RUST_TEST_MAX_THREADS=str(cap), NO_OVERLAP="1"),
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=12,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(int((self.root / "doc").read_text()), cap)
        expected_limits = {k: v for phase in runner.thread_plan(available, cap) for k, v in phase.items()}
        for name in ("unit", "session", "desktop", "library", "probe_cli", "tool"):
            limit = expected_limits.get(name, expected_limits["other"])
            self.assertEqual(int((self.root / (name + ".start")).read_text()), limit)

    def test_invalid_env_configuration_fails_explicitly_before_cargo(self):
        bad_cases = [
            ("RUST_TEST_MAX_THREADS", "0"),
            ("RUST_TEST_MAX_THREADS", "-2"),
            ("RUST_TEST_MAX_THREADS", "abc"),
            ("RUST_TEST_MAX_THREADS", ""),
            ("RUST_TEST_RETRIES", "-1"),
            ("RUST_TEST_RETRIES", "abc"),
            ("RUST_TEST_RETRIES", ""),
            ("RUST_TEST_RETRY_MAX_CASES", "0"),
            ("RUST_TEST_RETRY_MAX_CASES", "-1"),
            ("RUST_TEST_RETRY_MAX_CASES", "abc"),
            ("RUST_TEST_RETRY_MAX_CASES", ""),
        ]
        for key, bad in bad_cases:
            with self.subTest(key=key, bad=bad):
                res = subprocess.run(
                    [sys.executable, SCRIPT],
                    env=dict(self.env, **{key: bad}),
                    cwd=self.root,
                    capture_output=True,
                    text=True,
                    timeout=5,
                )
                self.assertEqual(res.returncode, 1)
                self.assertIn(key, res.stderr)
                self.assertFalse((self.root / "commands").exists())

    def test_parse_failed_cases_extracts_exact_summary_and_rejects_ambiguous_output(self):
        standard = (
            "running 3 tests\n"
            "test ok_case ... ok\n"
            "test alpha::one ... FAILED\n"
            "test beta::two - should panic ... FAILED\n\n"
            "failures:\n\n"
            "---- alpha::one stdout ----\n"
            "failures:\n"
            "    not_a_real_failure\n\n"
            "failures:\n"
            "    alpha::one\n"
            "    beta::two\n\n"
            "test result: FAILED. 1 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.12s\n"
        )
        self.assertEqual(runner.parse_failed_cases(standard), ["alpha::one", "beta::two"])

        crashed = "running 3 tests\nfailures:\n    alpha::one\nSegmentation fault\n"
        self.assertEqual(runner.parse_failed_cases(crashed), [])

        mismatched = (
            "failures:\n"
            "    alpha::one\n\n"
            "test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
        )
        self.assertEqual(runner.parse_failed_cases(mismatched), [])

        passing = "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
        self.assertEqual(runner.parse_failed_cases(passing), [])

    def test_direct_pass_with_retries_enabled_does_not_retry(self):
        result = subprocess.run(
            [sys.executable, SCRIPT],
            env=dict(self.env, RUST_TEST_RETRIES="1"),
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=12,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn("flaky retry", result.stdout)
        for name in ("unit", "session", "desktop", "library", "probe_cli", "tool"):
            calls = (self.root / (name + ".calls")).read_text().splitlines()
            self.assertEqual(len(calls), 1, name)

    def test_flaky_retry_passes_for_up_to_max_cases_with_exact_and_capped_threads(self):
        result = subprocess.run(
            [sys.executable, SCRIPT],
            env=dict(
                self.env,
                RUST_TEST_RETRIES="1",
                FAIL_TARGET="session",
                FAIL_CASES="alpha::case_one,beta::case_two",
                RETRY_OUTCOME="pass",
            ),
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=12,
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("[rust] flaky retry passed trp/test/session", result.stdout)
        self.assertIn("alpha::case_one", result.stdout)
        self.assertIn("beta::case_two", result.stdout)
        calls = (self.root / "session.calls").read_text().splitlines()
        self.assertEqual(len(calls), 2, calls)
        retry_parts = calls[1].split()
        self.assertLessEqual(int(retry_parts[0]), 2)
        self.assertEqual(retry_parts[1:], ["--exact", "alpha::case_one", "beta::case_two"])

    def reset_markers(self):
        for pattern in ("*.done", "*.start", "*.calls", "*.pid", "*.stopped", "doc", "commands"):
            for path in self.root.glob(pattern):
                path.unlink()

    def test_flaky_retry_still_failing_or_zero_matched_fails_run(self):
        for outcome in ("fail", "zero_ran"):
            with self.subTest(outcome=outcome):
                self.reset_markers()
                result = subprocess.run(
                    [sys.executable, SCRIPT],
                    env=dict(
                        self.env,
                        RUST_TEST_RETRIES="1",
                        FAIL_TARGET="session",
                        FAIL_CASES="alpha::case_one",
                        RETRY_OUTCOME=outcome,
                    ),
                    cwd=self.root,
                    capture_output=True,
                    text=True,
                    timeout=12,
                )
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertNotIn("flaky retry passed", result.stdout)
                self.assertIn("failed=['trp/test/session']", result.stdout)
                calls = (self.root / "session.calls").read_text().splitlines()
                self.assertEqual(len(calls), 2, calls)

    def test_multi_round_retry_narrows_cases_and_rejects_partial_execution_count(self):
        self.reset_markers()
        passed = subprocess.run(
            [sys.executable, SCRIPT],
            env=dict(
                self.env,
                RUST_TEST_RETRIES="2",
                FAIL_TARGET="session",
                FAIL_CASES="alpha::case_one,beta::case_two",
                RETRY_OUTCOME_1="partial_narrow",
                RETRY_OUTCOME_2="pass",
            ),
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=12,
        )
        self.assertEqual(passed.returncode, 0, passed.stdout + passed.stderr)
        self.assertIn("[rust] flaky retry passed trp/test/session attempt=2/2", passed.stdout)
        calls = (self.root / "session.calls").read_text().splitlines()
        self.assertEqual(len(calls), 3, calls)
        self.assertEqual(calls[1].split()[1:], ["--exact", "alpha::case_one", "beta::case_two"])
        self.assertEqual(calls[2].split()[1:], ["--exact", "beta::case_two"])

        self.reset_markers()
        missing = subprocess.run(
            [sys.executable, SCRIPT],
            env=dict(
                self.env,
                RUST_TEST_RETRIES="2",
                FAIL_TARGET="session",
                FAIL_CASES="alpha::case_one,beta::case_two",
                RETRY_OUTCOME_1="partial_missing",
                RETRY_OUTCOME_2="pass",
            ),
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=12,
        )
        self.assertEqual(missing.returncode, 1, missing.stdout + missing.stderr)
        self.assertNotIn("flaky retry passed", missing.stdout)
        calls = (self.root / "session.calls").read_text().splitlines()
        self.assertEqual(
            len(calls),
            2,
            f"Multi-round retry must stop when passed + failed != len(retry_cases), got calls={calls}",
        )

    def test_retry_skipped_when_failed_cases_exceed_max_or_unparseable(self):
        six_cases = ",".join(f"case_{i}" for i in range(6))
        for label, extra in [
            ("default-max-5", {"FAIL_CASES": six_cases}),
            ("custom-max-2", {"FAIL_CASES": "a,b,c", "RUST_TEST_RETRY_MAX_CASES": "2"}),
            ("unparseable-crash", {"FAIL_MODE": "crash"}),
        ]:
            with self.subTest(label=label):
                self.reset_markers()
                result = subprocess.run(
                    [sys.executable, SCRIPT],
                    env=dict(self.env, RUST_TEST_RETRIES="1", FAIL_TARGET="session", **extra),
                    cwd=self.root,
                    capture_output=True,
                    text=True,
                    timeout=12,
                )
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                calls = (self.root / "session.calls").read_text().splitlines()
                self.assertEqual(len(calls), 1, calls)

    def test_signal_during_retry_reaps_children_and_grandchildren(self):
        for mode, sig in [("interrupt", signal.SIGINT), ("detached", signal.SIGTERM)]:
            with self.subTest(mode=mode):
                self.reset_markers()
                with subprocess.Popen(
                    [sys.executable, SCRIPT],
                    env=dict(
                        self.env,
                        RUST_TEST_RETRIES="1",
                        FAIL_TARGET="session",
                        FAIL_CASES="alpha::case_one",
                        HOLD_ON_RETRY=mode,
                    ),
                    cwd=self.root,
                    start_new_session=True,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT,
                    text=True,
                ) as proc:
                    try:
                        until = time.monotonic() + 5
                        while len(list(self.root.glob("*.pid"))) < 2:
                            self.assertIsNone(proc.poll())
                            self.assertLess(time.monotonic(), until)
                            time.sleep(0.02)
                        proc.send_signal(sig)
                        output = proc.communicate(timeout=5)[0]
                        self.assertEqual(proc.returncode, 128 + sig, output)
                        for marker in self.root.glob("*.pid"):
                            self.assertFalse((Path("/proc") / marker.read_text()).exists(), marker)
                            if mode == "detached" and marker.name.endswith(".child.pid"):
                                self.assertFalse(marker.with_suffix(".stopped").exists())
                            else:
                                self.assertEqual(marker.with_suffix(".stopped").read_text(), str(sig))
                            marker.unlink()
                        self.assertFalse((self.root / "doc").exists())
                    finally:
                        if proc.poll() is None:
                            proc.terminate()

    def check_signal(self, mode, command=None):
        with subprocess.Popen(
            command or [sys.executable, SCRIPT],
            env=dict(self.env, HOLD=mode),
            cwd=self.root,
            start_new_session=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        ) as proc:
            try:
                until = time.monotonic() + 5
                processes = 1 if mode == "interrupt" or len(os.sched_getaffinity(0)) == 1 else 2
                while len(list(self.root.glob("*.pid"))) < 2 * processes:
                    self.assertIsNone(proc.poll())
                    self.assertLess(time.monotonic(), until)
                    time.sleep(0.02)
                expected = signal.SIGTERM if mode == "detached" else signal.SIGINT
                proc.send_signal(expected)
                if mode == "escalate":
                    with self.assertRaises(subprocess.TimeoutExpired):
                        proc.wait(0.2)
                    proc.send_signal(signal.SIGTERM)
                    expected = signal.SIGTERM
                output = proc.communicate(timeout=5)[0]
                self.assertEqual(proc.returncode, 128 + expected, output)
                for marker in self.root.glob("*.pid"):
                    self.assertFalse((Path("/proc") / marker.read_text()).exists(), marker)
                    if mode == "detached" and marker.name.endswith(".child.pid"):
                        self.assertFalse(marker.with_suffix(".stopped").exists())
                    else:
                        self.assertEqual(marker.with_suffix(".stopped").read_text(), str(expected))
                    marker.unlink()
                self.assertFalse((self.root / "doc").exists())
            finally:
                if proc.poll() is None:
                    proc.terminate()


class FixtureProbeTest(unittest.TestCase):
    def test_root_must_have_space_and_support_execution_and_sockets(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with patch("shutil.disk_usage") as space:
                space.return_value.free = 0
                with self.assertRaises(OSError):
                    ci_fixture.probe(root)
                space.return_value.free = 8 * 1024**3
                ci_fixture.probe(root)
                with patch("subprocess.run", side_effect=PermissionError), self.assertRaises(OSError):
                    ci_fixture.probe(root)
                with patch("socket.socket.bind", side_effect=OSError), self.assertRaises(OSError):
                    ci_fixture.probe(root)
                self.assertEqual(list(root.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
