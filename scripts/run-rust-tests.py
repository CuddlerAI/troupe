import ctypes
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass


MAX_TEST_THREADS = 24
CARGO_TEST = ["cargo", "test", "--workspace", "--locked", "--features", "trp/test-support"]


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


def thread_plan(cpu_count):
    capacity = min(cpu_count, MAX_TEST_THREADS)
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
    def __init__(self):
        self.allowed = (
            os.sched_getaffinity(0) if hasattr(os, "sched_getaffinity") else range(os.cpu_count() or 1)
        )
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
        threads = min(len(self.allowed), MAX_TEST_THREADS)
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
        phases = thread_plan(len(self.allowed))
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
                        test, child, output, since = running[name]
                        if child.poll() is None:
                            continue
                        del self.children[child.pid]
                        output.seek(0)
                        shutil.copyfileobj(output, sys.stdout.buffer)
                        output.close()
                        del running[name]
                        if child.returncode:
                            failed.append(test.label)
                        print(
                            f"[rust] {name} {test.label} {elapsed(since)} exit={child.returncode}", flush=True
                        )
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
                    output = tempfile.TemporaryFile()
                    try:
                        child = self.start(
                            [test.executable],
                            cwd=test.cwd,
                            stdout=output,
                            stderr=subprocess.STDOUT,
                            env=dict(os.environ, RUST_TEST_THREADS=str(threads)),
                            preexec_fn=(lambda: pin(cpus)) if cpus else None,
                        )
                    except OSError as error:
                        output.close()
                        failed.append(test.label)
                        print(f"[rust] cannot start {test.label}: {error}", file=sys.stderr)
                        continue
                    running[name] = test, child, output, time.monotonic()
                time.sleep(0.05)
        finally:
            self.stop()
            for test, child, output, since in running.values():
                output.close()
        return failed


def main():
    runner = Runner()
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, runner.interrupt)
    start = time.monotonic()
    failed = True
    try:
        failed = runner.execute(runner.compile())
        runner.cargo([*CARGO_TEST, "--doc"])
    except InterruptedError:
        pass
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print(f"[rust] {error}", file=sys.stderr)
        failed = True
    finally:
        runner.stop()
    print(f"[rust] total {elapsed(start)}", flush=True)
    return 128 + runner.cancelled if runner.cancelled else int(failed)


if __name__ == "__main__":
    sys.exit(main())
