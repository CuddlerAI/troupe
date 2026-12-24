import ctypes
import errno
import fcntl
import math
import os
from pathlib import Path
import signal
import subprocess
import sys
import time


DEFAULT_POLL_INTERVAL = 0.05
DEFAULT_KILL_GRACE_SECONDS = 5.0
SLOT_ENV_VARS = frozenset({"CI_BACKEND_SLOTS", "CI_LOCK_DIR", "CI_SLOT_KILL_GRACE"})


class SignalCancel(BaseException):
    def __init__(self, signum):
        super().__init__(signum)
        self.signum = signum


def safe_log(message, stream=None):
    target = sys.stdout if stream is None else stream
    try:
        print(message, file=target, flush=True)
    except BrokenPipeError:
        pass


def parse_slots(raw):
    text = "" if raw is None else str(raw).strip()
    if not (text.isascii() and text.isdecimal()) or int(text) < 1:
        raise ValueError(f"CI_BACKEND_SLOTS must be a positive integer, got {raw!r}.")
    return int(text)


def parse_positive_float(raw, name):
    try:
        value = float(raw)
    except (TypeError, ValueError) as error:
        raise ValueError(f"{name} must be a positive finite number, got {raw!r}.") from error
    if not math.isfinite(value) or value <= 0:
        raise ValueError(f"{name} must be a positive finite number, got {raw!r}.")
    return value


def parse_args(argv, env):
    slots_present = "CI_BACKEND_SLOTS" in env
    slots_raw = env.get("CI_BACKEND_SLOTS")
    lock_dir_raw = env.get("CI_LOCK_DIR")
    poll_interval = DEFAULT_POLL_INTERVAL
    grace_seconds = (
        parse_positive_float(env["CI_SLOT_KILL_GRACE"], "CI_SLOT_KILL_GRACE")
        if "CI_SLOT_KILL_GRACE" in env
        else DEFAULT_KILL_GRACE_SECONDS
    )
    idx = 0
    while idx < len(argv):
        arg = argv[idx]
        if arg == "--":
            idx += 1
            break
        if arg == "--slots":
            idx += 1
            if idx >= len(argv):
                raise ValueError("--slots requires a value.")
            slots_present = True
            slots_raw = argv[idx]
        elif arg == "--lock-dir":
            idx += 1
            if idx >= len(argv):
                raise ValueError("--lock-dir requires a value.")
            lock_dir_raw = argv[idx]
        elif arg == "--poll-interval":
            idx += 1
            if idx >= len(argv):
                raise ValueError("--poll-interval requires a value.")
            poll_interval = parse_positive_float(argv[idx], "--poll-interval")
        elif arg == "--grace-seconds":
            idx += 1
            if idx >= len(argv):
                raise ValueError("--grace-seconds requires a value.")
            grace_seconds = parse_positive_float(argv[idx], "--grace-seconds")
        else:
            break
        idx += 1
    command = argv[idx:]
    if not command:
        raise ValueError(
            "Usage: ci_backend_slot.py [--slots N] [--lock-dir DIR] [--poll-interval S] [--grace-seconds S] -- <command...>"
        )
    slots = parse_slots(slots_raw) if slots_present else None
    lock_dir = Path(lock_dir_raw) if lock_dir_raw else Path.home() / ".cache"
    return slots, lock_dir, poll_interval, grace_seconds, command


def enable_child_subreaper():
    if sys.platform != "linux":
        return
    pr_set_child_subreaper = 36
    if ctypes.CDLL(None, use_errno=True).prctl(pr_set_child_subreaper, 1, 0, 0, 0):
        safe_log(
            f"[ci-slot] Cannot set PR_SET_CHILD_SUBREAPER: {os.strerror(ctypes.get_errno())}",
            sys.stderr,
        )


def make_child_preexec(parent_pid):
    if sys.platform != "linux":
        return None

    def prepare_child():
        pr_set_pdeathsig = 1
        ctypes.CDLL(None, use_errno=True).prctl(pr_set_pdeathsig, int(signal.SIGTERM), 0, 0, 0)
        if os.getppid() != parent_pid:
            os._exit(128 + int(signal.SIGTERM))

    return prepare_child


def signal_linux_children(signum):
    if sys.platform != "linux":
        return
    try:
        entries = Path("/proc/thread-self/children").read_text(encoding="ascii").split()
    except OSError:
        return
    for entry in entries:
        try:
            os.kill(int(entry), signum)
        except (ProcessLookupError, PermissionError, ValueError):
            pass


class SlotRunner:
    def __init__(self, grace_seconds=DEFAULT_KILL_GRACE_SECONDS):
        self.grace_seconds = grace_seconds
        self.cancelled = None
        self.waiting = False

    def handle_signal(self, signum, frame):
        if self.cancelled != signal.SIGTERM:
            self.cancelled = signum
        if self.waiting:
            raise SignalCancel(signum)

    def acquire(self, slots, lock_dir, poll_interval):
        lock_dir.mkdir(parents=True, exist_ok=True)
        started = time.monotonic()
        notified_wait = False
        while True:
            if self.cancelled:
                raise SignalCancel(self.cancelled)
            for idx in range(slots):
                if self.cancelled:
                    raise SignalCancel(self.cancelled)
                lock_path = lock_dir / f"troupe-ci-backend-slot-{idx}.lock"
                fd = None
                try:
                    fd = os.open(lock_path, os.O_CREAT | os.O_RDWR, 0o644)
                    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                    try:
                        os.ftruncate(fd, 0)
                        os.write(fd, f"pid={os.getpid()}\n".encode("ascii"))
                    except OSError:
                        pass
                    if self.cancelled:
                        raise SignalCancel(self.cancelled)
                except OSError as error:
                    if fd is not None:
                        os.close(fd)
                        fd = None
                    if error.errno in (errno.EACCES, errno.EAGAIN):
                        continue
                    raise
                except BaseException:
                    if fd is not None:
                        os.close(fd)
                    raise
                return idx, fd, lock_path, time.monotonic() - started
            if not notified_wait:
                safe_log(f"[ci-slot] waiting for backend slot (slots={slots} dir={lock_dir})")
                notified_wait = True
            if self.cancelled:
                raise SignalCancel(self.cancelled)
            self.waiting = True
            try:
                if self.cancelled:
                    raise SignalCancel(self.cancelled)
                time.sleep(poll_interval)
            finally:
                self.waiting = False
            if self.cancelled:
                raise SignalCancel(self.cancelled)

    def reap_descendants(self, child):
        sent = None
        deadline = 0.0
        while True:
            now = time.monotonic()
            requested = self.cancelled or signal.SIGTERM
            if sent is None or (sent == signal.SIGINT and requested == signal.SIGTERM) or now >= deadline:
                if sent == signal.SIGINT and requested == signal.SIGINT:
                    requested = signal.SIGTERM
                elif sent in (signal.SIGTERM, signal.SIGKILL):
                    requested = signal.SIGKILL
                try:
                    os.killpg(child.pid, requested)
                except ProcessLookupError:
                    pass
                signal_linux_children(requested)
                sent = requested
                step = min(self.grace_seconds, 0.25) if requested == signal.SIGKILL else self.grace_seconds
                deadline = now + step
            try:
                pid, status = os.waitpid(-1, os.WNOHANG)
            except ChildProcessError:
                if child.poll() is None:
                    child.returncode = -(int(sent) if sent else int(signal.SIGTERM))
                return
            if pid == child.pid:
                child.returncode = os.waitstatus_to_exitcode(status)
            if not pid:
                time.sleep(0.025)

    def drain_exited_children(self, child):
        while True:
            try:
                pid, status = os.waitpid(-1, os.WNOHANG)
            except ChildProcessError:
                return
            if not pid:
                return
            if pid == child.pid:
                child.returncode = os.waitstatus_to_exitcode(status)

    def run_child(self, command):
        if self.cancelled:
            return 128 + self.cancelled
        enable_child_subreaper()
        child_env = {key: value for key, value in os.environ.items() if key not in SLOT_ENV_VARS}
        child = subprocess.Popen(
            command,
            env=child_env,
            start_new_session=True,
            preexec_fn=make_child_preexec(os.getpid()),
        )
        while True:
            if self.cancelled:
                self.reap_descendants(child)
                return 128 + self.cancelled
            self.drain_exited_children(child)
            if child.returncode is not None:
                break
            time.sleep(0.025)
        self.drain_exited_children(child)
        returncode = child.returncode
        if returncode < 0:
            return 128 + (-returncode)
        return returncode

    def execute(self, slots, lock_dir, poll_interval, command):
        if slots is None:
            return self.run_child(command)
        started_wait = time.monotonic()
        fd = None
        slot = None
        acquired_at = None
        try:
            slot, fd, lock_path, waited = self.acquire(slots, lock_dir, poll_interval)
            acquired_at = time.monotonic()
            if self.cancelled:
                safe_log(f"[ci-slot] cancelled while waiting for backend slot after {waited:.2f}s")
                return 128 + self.cancelled
            safe_log(f"[ci-slot] acquired backend slot {slot}/{slots} wait={waited:.2f}s lock={lock_path}")
            return self.run_child(command)
        except SignalCancel as cancel:
            safe_log(
                f"[ci-slot] cancelled while waiting for backend slot after {time.monotonic() - started_wait:.2f}s"
            )
            return 128 + cancel.signum
        finally:
            if fd is not None:
                os.close(fd)
                if slot is not None and acquired_at is not None:
                    safe_log(
                        f"[ci-slot] released backend slot {slot}/{slots} held={time.monotonic() - acquired_at:.2f}s"
                    )


def main(argv=None):
    try:
        slots, lock_dir, poll_interval, grace_seconds, command = parse_args(
            sys.argv[1:] if argv is None else argv,
            os.environ,
        )
    except ValueError as error:
        safe_log(f"[ci-slot] {error}", sys.stderr)
        return 2
    runner = SlotRunner(grace_seconds=grace_seconds)
    for sig in (signal.SIGINT, signal.SIGTERM):
        signal.signal(sig, runner.handle_signal)
    try:
        return runner.execute(slots, lock_dir, poll_interval, command)
    except OSError as error:
        safe_log(f"[ci-slot] {error}", sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
