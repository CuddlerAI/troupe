"""Report fixture directories and processes left by this test run."""

import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "crates/testkit"))
from fixture_paths import FIXTURE_PREFIX, FIXTURE_ROOT, fixture_directory

README_REF = "See crates/testkit/README.md."


def process_start(proc):
    fields = (proc / "stat").read_bytes().rsplit(b") ", 1)[1].split()
    ppid, start_ticks = int(fields[1]), int(fields[19])
    with open("/proc/stat", "rb") as system_stat:
        boot = next(int(line.split()[1]) for line in system_stat if line.startswith(b"btime "))
    started = boot + start_ticks // os.sysconf("SC_CLK_TCK")
    return ppid, datetime.fromtimestamp(started, timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def load_manifest_roots(configured):
    if not configured:
        raise SystemExit(
            "TP_HC_FIXTURE_MANIFEST (or --manifest) is required unless --count-only is set. "
            f"Pass a fixture manifest directory from a test run, or pass --count-only. {README_REF}"
        )
    manifest = Path(configured)
    try:
        if not manifest.is_dir():
            raise SystemExit(
                f"Fixture manifest directory is missing or not a directory: {manifest}. "
                f"Pass a valid manifest directory via TP_HC_FIXTURE_MANIFEST or --manifest. {README_REF}"
            )
        entries = sorted(manifest.iterdir())
    except OSError as error:
        raise SystemExit(
            f"Cannot read fixture manifest directory {manifest}: {error}. "
            f"Pass a readable manifest directory via TP_HC_FIXTURE_MANIFEST or --manifest. {README_REF}"
        ) from error

    roots = {}
    for entry in entries:
        try:
            if not entry.is_file():
                raise SystemExit(
                    f"Fixture manifest entry is not a file: {entry}. "
                    f"Manifest directory must contain only fixture path records. {README_REF}"
                )
            value, _, creator = entry.read_text().strip().partition("\n")
        except OSError as error:
            raise SystemExit(
                f"Cannot read fixture manifest entry {entry}: {error}. {README_REF}"
            ) from error
        root = Path(value)
        if not value or fixture_directory(root) != root:
            raise SystemExit(
                f"Invalid fixture path {value!r} in manifest entry {entry}. "
                f"Expected {FIXTURE_ROOT / FIXTURE_PREFIX}* under the same TP_HC_FIXTURE_ROOT as the test run. {README_REF}"
            )
        roots[root] = creator or "unknown"
    return roots


def read_argv(proc):
    try:
        raw = (proc / "cmdline").read_bytes().removesuffix(b"\0")
    except (FileNotFoundError, ProcessLookupError, PermissionError, OSError):
        return None
    return raw.split(b"\0") if raw else []


def format_argv(argv):
    if not argv:
        return "[]"
    return json.dumps([os.fsdecode(arg) for arg in argv])


def scan_processes(proc_root, uid, self_pid, roots, count_only):
    cores = 0
    leaks = []
    unreadable = 0
    for proc in proc_root.iterdir():
        if not proc.name.isdigit() or proc.name == str(self_pid):
            continue
        try:
            if proc.stat().st_uid != uid:
                continue
        except (FileNotFoundError, ProcessLookupError, PermissionError, OSError):
            continue
        try:
            entries = (proc / "environ").read_bytes().split(b"\0")
        except (FileNotFoundError, ProcessLookupError):
            continue
        except PermissionError:
            unreadable += 1
            continue
        env = dict(item.split(b"=", 1) for item in entries if b"=" in item)
        try:
            exe = Path(os.readlink(proc / "exe").removesuffix(" (deleted)")).name
        except (FileNotFoundError, ProcessLookupError, PermissionError, OSError):
            exe = None
        argv = None
        if exe == "herdr-core":
            argv = read_argv(proc)
            if argv is not None and argv[1:2] == [b"serve"]:
                cores += 1
        home = os.fsdecode(env.get(b"HOME", b""))
        if count_only:
            continue
        root = fixture_directory(Path(home))
        if root not in roots:
            continue
        if argv is None:
            argv = read_argv(proc)
        try:
            cwd = os.readlink(proc / "cwd")
        except (FileNotFoundError, ProcessLookupError, PermissionError, OSError):
            cwd = "unknown"
        try:
            ppid, started = process_start(proc)
        except (FileNotFoundError, ProcessLookupError, PermissionError, IndexError, ValueError, OSError):
            ppid, started = "unknown", "unknown"
        session = os.fsdecode(env.get(b"HC_SESSION", b""))
        creator = os.fsdecode(env.get(b"TP_HC_FIXTURE_CREATOR", b"")) or roots[root]
        core_pid = os.fsdecode(env.get(b"TP_HC_CORE_PID", b"unknown"))
        leaks.append(
            f"PID={proc.name} HOME={home} cwd={cwd} HC_SESSION={session} creator={creator} "
            f"core.pid={core_pid} PPID={ppid} started_at={started} argv={format_argv(argv)}"
        )
    return cores, leaks, unreadable


def main(argv=None, proc_root=Path("/proc"), uid=None, self_pid=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--count-only", action="store_true")
    parser.add_argument("--manifest")
    args = parser.parse_args(argv)
    uid = os.getuid() if uid is None else uid
    self_pid = os.getpid() if self_pid is None else self_pid
    if args.count_only:
        roots = {}
        leaked_directories = []
    else:
        configured = args.manifest if args.manifest is not None else os.environ.get("TP_HC_FIXTURE_MANIFEST")
        roots = load_manifest_roots(configured)
        leaked_directories = sorted(root for root in roots if root.exists())

    cores, leak_lines, unreadable = scan_processes(proc_root, uid, self_pid, roots, args.count_only)
    for line in leak_lines:
        print(line)
    print(f"herdr-core serve: total={cores}")
    if not args.count_only:
        for root in leaked_directories:
            print(f"fixture directory left: {root} creator={roots[root]}")
        print(f"fixture process leaks: {len(leak_lines)}")
    print(f"unreadable process environments: {unreadable}")
    if not args.count_only and (leaked_directories or leak_lines):
        raise SystemExit(
            f"Found {len(leaked_directories)} leftover fixture directories and {len(leak_lines)} leftover fixture processes. "
            "Verify each PID against /proc/<pid>/exe, cwd, HOME, and HC_SESSION before stopping it, "
            "remove the leftover fixture directory and any matching hc-shutdown-*.service, "
            f"and ensure the test closes its HcSession and child processes. {README_REF}"
        )


if __name__ == "__main__":
    main()
