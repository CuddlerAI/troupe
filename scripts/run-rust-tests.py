import ctypes
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass


MAX_TEST_THREADS = 24
DEFAULT_TEST_RETRIES = 0
DEFAULT_RETRY_MAX_CASES = 5
MAX_RETRY_THREADS = 2
CARGO_TEST = ["cargo", "test", "--workspace", "--locked", "--features", "trp/test-support"]
FAILED_RESULT_RE = re.compile(r"^test result:\s+FAILED\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;")
OK_RESULT_RE = re.compile(r"^test result:\s+ok\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;")


def parse_int_env(env, name, default, minimum):
    if name not in env:
        return default
    raw = env[name]
    text = raw.strip()
    if not (text.isascii() and text.isdecimal()) or int(text) < minimum:
        kind = "positive" if minimum == 1 else "non-negative"
        raise ValueError(f"{name} must be a {kind} integer, got {raw!r}.")
    return int(text)


def max_test_threads(env=None):
    return parse_int_env(os.environ if env is None else env, "RUST_TEST_MAX_THREADS", MAX_TEST_THREADS, 1)


def test_retries(env=None):
    return parse_int_env(os.environ if env is None else env, "RUST_TEST_RETRIES", DEFAULT_TEST_RETRIES, 0)


def retry_max_cases(env=None):
    return parse_int_env(
        os.environ if env is None else env,
        "RUST_TEST_RETRY_MAX_CASES",
        DEFAULT_RETRY_MAX_CASES,
        1,
    )


def parse_failed_result(text):
    lines = text.splitlines()
    result_idx = None
    reported_passed = 0
    reported_failed = 0
    for idx, line in enumerate(lines):
        match = FAILED_RESULT_RE.match(line.strip())
        if match:
            result_idx = idx
            reported_passed = int(match.group(1))
            reported_failed = int(match.group(2))
    if result_idx is None or reported_failed < 1:
        return [], 0
    cursor = result_idx - 1
    while cursor >= 0 and not lines[cursor].strip():
        cursor -= 1
    cases = []
    while cursor >= 0:
        line = lines[cursor]
        if line.rstrip() == "failures:":
            cases.reverse()
            if len(cases) != reported_failed or len(set(cases)) != len(cases):
                return [], 0
            return cases, reported_passed + reported_failed
        if not line.startswith("    "):
            return [], 0
        name = line[4:]
        if not name or any(ch.isspace() for ch in name) or name.startswith("----"):
            return [], 0
        cases.append(name)
        cursor -= 1
    return [], 0


def parse_failed_cases(text):
    return parse_failed_result(text)[0]


def retry_all_passed(text, expected_count):
    passed = None
    failed = None
    for line in text.splitlines():
        match = OK_RESULT_RE.match(line.strip())
        if match:
            passed = int(match.group(1))
            failed = int(match.group(2))
    return passed == expected_count and failed == 0


@dataclass(frozen=True)
class Test:
    package: str
    kind: str
    name: str
    cwd: Path
    executable: Path

    @property
    def label(self):
        return f"{self.package}/{self.kind}/{self.name}"


def discover(metadata, messages):
    packages = {p["id"]: p for p in metadata["packages"] if p["id"] in metadata["workspace_members"]}
    expected = {
        (package["id"], target["kind"][0], target["name"])
        for package in packages.values()
        for target in package["targets"]
        if target["test"]
    }
    tests = []
    for msg in messages:
        if msg["reason"] != "compiler-artifact" or not msg["profile"]["test"] or not msg["executable"]:
            continue
        target = msg["target"]
        key = msg["package_id"], target["kind"][0], target["name"]
        if key not in expected:
            raise ValueError(f"Unexpected or duplicate Rust test artifact {key}. Check Cargo test targets.")
        expected.remove(key)
        package = packages[msg["package_id"]]
        tests.append(
            Test(
                package["name"],
                key[1],
                key[2],
                Path(package["manifest_path"]).parent,
                Path(msg["executable"]),
            )
        )
    if expected:
        raise ValueError(f"Missing Rust test artifacts {sorted(expected)}. Check Cargo features and targets.")
    return tests


def lanes(tests):
    groups = {"session": [], "unit": [], "other": []}
    for test in sorted(tests, key=lambda t: (t.label != "trp/test/desktop", t.label)):
        name = {"trp/test/session": "session", "trp/bin/trp": "unit"}.get(test.label, "other")
        groups[name].append(test)
    if not all(groups.values()):
        raise ValueError("Check the trp binary, session and other Cargo targets before scheduling tests.")
    return groups


def thread_plan(cpu_count, max_threads=MAX_TEST_THREADS):
    capacity = min(cpu_count, max_threads)
    if capacity == 1:
        return [{"unit": 1}, {"session": 1}, {"other": 1}]
    other = max(1, capacity // 6)
    return [{"unit": min(capacity, 16)}, {"session": capacity - other, "other": other}]


def numa_cores(allowed, count, nodes=Path("/sys/devices/system/node")):
    eligible = []
    for node in sorted(nodes.glob("node[0-9]*")):
        cores = {}
        for cpu in sorted(allowed):
            siblings = node / f"cpu{cpu}/topology/thread_siblings_list"
            try:
                key = siblings.read_text().strip()
            except OSError:
                continue
            cores.setdefault(key, cpu)
        if len(cores) >= count:
            eligible.append(list(cores.values()))
    if not eligible:
        return set()
    name = os.getenv("RUNNER_NAME")
    seed = os.getpid()
    if name:
        suffix = name.rsplit("-", 1)[-1]
        seed = int(suffix) - 1 if suffix.isdecimal() else sum(os.fsencode(name))
    slot, node = divmod(seed, len(eligible))
    cores = eligible[node]
    offset = slot % (len(cores) // count) * count
    return set(cores[offset : offset + count])


def pin(cpus):
    try:
        os.sched_setaffinity(0, cpus)
    except OSError:
        pass


def elapsed(start):
    return f"{time.monotonic() - start:.2f}s"


class Runner:
    def __init__(self, max_threads=None, retries=None, retry_max_cases_limit=None):
        self.allowed = (
            os.sched_getaffinity(0) if hasattr(os, "sched_getaffinity") else range(os.cpu_count() or 1)
        )
        self.max_threads = max_test_threads() if max_threads is None else max_threads
        self.retries = test_retries() if retries is None else retries
        self.retry_max_cases = retry_max_cases() if retry_max_cases_limit is None else retry_max_cases_limit
        self.cancelled = None
        self.children = {}

    def interrupt(self, signum, frame):
        if self.cancelled != signal.SIGTERM:
            self.cancelled = signum

    def start(self, command, **kwargs):
        child = subprocess.Popen(command, start_new_session=True, **kwargs)
        self.children[child.pid] = child
        return child

    def stop(self):
        if not self.children:
            return
        if sys.platform == "linux":
            pr_set_child_subreaper = 36
            if ctypes.CDLL(None, use_errno=True).prctl(pr_set_child_subreaper, 1, 0, 0, 0):
                print("Cannot set PR_SET_CHILD_SUBREAPER:", os.strerror(ctypes.get_errno()), file=sys.stderr)
        sent = None
        deadline = 0
        while True:
            now = time.monotonic()
            requested = self.cancelled or signal.SIGTERM
            if sent is None or (sent == signal.SIGINT and requested == signal.SIGTERM) or now >= deadline:
                if sent == signal.SIGINT:
                    requested = signal.SIGTERM
                elif sent in (signal.SIGTERM, signal.SIGKILL):
                    requested = signal.SIGKILL
                for pid in self.children:
                    try:
                        os.killpg(pid, requested)
                    except ProcessLookupError:
                        pass
                if requested == signal.SIGKILL and sys.platform == "linux":
                    for pid in Path("/proc/thread-self/children").read_text().split():
                        try:
                            os.kill(int(pid), requested)
                        except ProcessLookupError:
                            pass
                sent, deadline = requested, now + 2
            try:
                pid, status = os.waitpid(-1, os.WNOHANG)
            except ChildProcessError:
                self.children.clear()
                return
            if pid in self.children:
                self.children[pid].returncode = os.waitstatus_to_exitcode(status)
            if not pid:
                time.sleep(0.025)

    def cargo(self, args, stdout=None):
        if self.cancelled:
            raise InterruptedError
        print("[rust]", *args, flush=True)
        threads = min(len(self.allowed), self.max_threads)
        child = self.start(args, stdout=stdout, env=dict(os.environ, RUST_TEST_THREADS=str(threads)))
        while child.poll() is None:
            if self.cancelled:
                raise InterruptedError
            time.sleep(0.05)
        del self.children[child.pid]
        if child.returncode:
            raise subprocess.CalledProcessError(child.returncode, args)

    def compile(self):
        with tempfile.TemporaryFile() as meta, tempfile.TemporaryFile() as build:
            self.cargo(["cargo", "metadata", "--locked", "--no-deps", "--format-version=1"], meta)
            self.cargo([*CARGO_TEST, "--no-run", "--message-format=json-render-diagnostics"], build)
            meta.seek(0)
            build.seek(0)
            return discover(json.load(meta), map(json.loads, build))

    def execute(self, tests):
        groups = lanes(tests)
        phases = thread_plan(len(self.allowed), self.max_threads)
        cores = numa_cores(self.allowed, phases[0]["unit"])
        failed = []
        start = time.monotonic()
        for limits in phases:
            if self.cancelled:
                break
            groups_in_phase = {name: groups[name] for name in limits}
            failed.extend(self.run_phase(groups_in_phase, limits, cores))
        print(f"[rust] tests {elapsed(start)} targets={len(tests)} failed={failed}", flush=True)
        return bool(failed)

    def launch_target(self, test, threads, cpus, extra_args=()):
        output = tempfile.TemporaryFile()
        try:
            child = self.start(
                [test.executable, *extra_args],
                cwd=test.cwd,
                stdout=output,
                stderr=subprocess.STDOUT,
                env=dict(os.environ, RUST_TEST_THREADS=str(threads)),
                preexec_fn=(lambda: pin(cpus)) if cpus else None,
            )
        except OSError as error:
            output.close()
            print(f"[rust] cannot start {test.label}: {error}", file=sys.stderr)
            return None, None
        return child, output

    def start_retry(self, name, test, limits, cores, attempt, cases):
        retry_threads = min(limits[name], MAX_RETRY_THREADS)
        cpus = cores if name == "unit" else set()
        print(
            f"[rust] {name} retry {attempt}/{self.retries} {test.label} "
            f"threads={retry_threads} cases={','.join(cases)}",
            flush=True,
        )
        retry_child, retry_output = self.launch_target(test, retry_threads, cpus, ("--exact", *cases))
        if retry_child is None:
            return None
        return test, retry_child, retry_output, time.monotonic(), attempt, cases

    def run_phase(self, groups, limits, cores):
        running = {}
        failed = []
        start = time.monotonic()
        try:
            while groups and not self.cancelled:
                for name in list(groups):
                    if self.cancelled:
                        break
                    if name in running:
                        test, child, output, since, attempt, retry_cases = running[name]
                        if child.poll() is None:
                            continue
                        del self.children[child.pid]
                        output.seek(0)
                        raw = output.read()
                        output.close()
                        sys.stdout.buffer.write(raw)
                        sys.stdout.buffer.flush()
                        del running[name]
                        text = raw.decode("utf-8", errors="replace")
                        if attempt == 0:
                            print(
                                f"[rust] {name} {test.label} {elapsed(since)} exit={child.returncode}",
                                flush=True,
                            )
                            if child.returncode:
                                if self.retries > 0 and not self.cancelled:
                                    cases = parse_failed_cases(text)
                                    if 1 <= len(cases) <= self.retry_max_cases:
                                        retry_state = self.start_retry(name, test, limits, cores, 1, cases)
                                        if retry_state is None:
                                            failed.append(test.label)
                                        else:
                                            running[name] = retry_state
                                            continue
                                    else:
                                        if len(cases) > self.retry_max_cases:
                                            print(
                                                f"[rust] {name} skip retry {test.label} "
                                                f"failed_cases={len(cases)} max={self.retry_max_cases}",
                                                flush=True,
                                            )
                                        else:
                                            print(
                                                f"[rust] {name} skip retry {test.label} no parsed failure cases",
                                                flush=True,
                                            )
                                        failed.append(test.label)
                                else:
                                    failed.append(test.label)
                        else:
                            if child.returncode == 0 and retry_all_passed(text, len(retry_cases)):
                                print(
                                    f"[rust] flaky retry passed {test.label} "
                                    f"attempt={attempt}/{self.retries} {elapsed(since)} "
                                    f"cases={','.join(retry_cases)}",
                                    flush=True,
                                )
                            else:
                                print(
                                    f"[rust] {name} retry {attempt}/{self.retries} failed {test.label} "
                                    f"{elapsed(since)} status={child.returncode}",
                                    flush=True,
                                )
                                next_cases = []
                                executed = 0
                                if attempt < self.retries and not self.cancelled:
                                    next_cases, executed = parse_failed_result(text)
                                if (
                                    executed == len(retry_cases)
                                    and 1 <= len(next_cases) <= self.retry_max_cases
                                ):
                                    retry_state = self.start_retry(
                                        name, test, limits, cores, attempt + 1, next_cases
                                    )
                                    if retry_state is None:
                                        failed.append(test.label)
                                    else:
                                        running[name] = retry_state
                                        continue
                                else:
                                    if attempt < self.retries and next_cases and executed != len(retry_cases):
                                        print(
                                            f"[rust] {name} stop retry {test.label} "
                                            f"executed={executed} expected={len(retry_cases)}",
                                            flush=True,
                                        )
                                    failed.append(test.label)
                    if not groups[name]:
                        print(f"[rust] lane {name} {elapsed(start)}", flush=True)
                        del groups[name]
                        continue
                    test = groups[name].pop(0)
                    cpus = cores if name == "unit" else set()
                    threads = limits[name]
                    print(
                        f"[rust] {name} start {test.label} threads={threads} cpus={sorted(cpus)}", flush=True
                    )
                    child, output = self.launch_target(test, threads, cpus)
                    if child is None:
                        failed.append(test.label)
                        continue
                    running[name] = test, child, output, time.monotonic(), 0, None
                time.sleep(0.05)
        finally:
            self.stop()
            for item in running.values():
                item[2].close()
        return failed


def main():
    start = time.monotonic()
    runner = None
    failed = True
    try:
        runner = Runner()
        for sig in (signal.SIGINT, signal.SIGTERM):
            signal.signal(sig, runner.interrupt)
        failed = runner.execute(runner.compile())
        runner.cargo([*CARGO_TEST, "--doc"])
    except InterruptedError:
        pass
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f"[rust] {error}", file=sys.stderr)
        failed = True
    finally:
        if runner is not None:
            runner.stop()
    print(f"[rust] total {elapsed(start)}", flush=True)
    return 128 + runner.cancelled if runner is not None and runner.cancelled else int(failed)


if __name__ == "__main__":
    sys.exit(main())
