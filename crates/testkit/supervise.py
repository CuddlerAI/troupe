"""Own one Linux fixture's process tree, including hc's detached PTY holders."""
import ctypes
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time

from fixture_paths import fixture_directory


def reap_descendants():
    children = Path("/proc/thread-self/children")
    while True:
        try:
            ended, _ = os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            return
        if ended:
            continue
        for pid in children.read_text().split():
            try:
                os.kill(int(pid), signal.SIGKILL)
            except ProcessLookupError:
                pass
        time.sleep(0.01)


def stop_shutdown_guard(root, runtime=None):
    runtime = runtime or Path("/run/user") / str(os.getuid())
    if not (runtime / "systemd/private").exists():
        return
    state = root / "state/herdr-core" / os.environ["HC_SESSION"]
    digest = 0xcbf29ce484222325
    for byte in os.fsencode(state):
        digest = ((digest ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    unit = f"hc-shutdown-{digest:016x}.service"
    env = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
    host_path = os.pathsep.join(p for p in os.get_exec_path() if not Path(p).is_relative_to(root))
    systemctl = shutil.which("systemctl", path=host_path)
    if systemctl is None:
        raise RuntimeError("systemd is running but systemctl is not available in PATH")
    ctl = [systemctl, "--user"]
    show = subprocess.run([*ctl, "show", "-p", "LoadState", "-p", "ExecStart", unit],
                          env=env, cwd=runtime, capture_output=True, text=True)
    fields = dict(line.split("=", 1) for line in show.stdout.splitlines() if "=" in line)
    if fields.get("LoadState") == "not-found":
        return
    show.check_returncode()
    command = fields.get("ExecStart", "")
    if not command.startswith("{ path=/bin/sh ; argv[]=/bin/sh -c : ;") or command.count("argv[]=") != 1:
        raise RuntimeError(f"unexpected ExecStart for {unit}")
    subprocess.run([*ctl, "stop", unit], env=env, cwd=runtime, check=True)


def remove_tree(root):
    try:
        shutil.rmtree(root)
    except PermissionError:
        def allow_directory(path, parent_fd=None):
            try:
                fd = os.open(path, os.O_PATH | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent_fd)
            except NotADirectoryError:
                return
            try:
                os.chmod(f"/proc/self/fd/{fd}", 0o700)
            finally:
                os.close(fd)

        allow_directory(root)
        for _, subdirs, _, directory in os.fwalk(root):
            for name in subdirs:
                allow_directory(name, directory)
        shutil.rmtree(root)


def finish_fixture(root, runtime=None):
    reap_descendants()
    try:
        stop_shutdown_guard(root, runtime)
    finally:
        remove_tree(root)


def main():
    root = Path.cwd()
    if fixture_directory(root) != root or root != Path.home():
        raise ValueError("expected a private fixture HOME")
    pr_set_child_subreaper = 36
    if ctypes.CDLL(None, use_errno=True).prctl(pr_set_child_subreaper, 1, 0, 0, 0):
        raise OSError(ctypes.get_errno(), "setting PR_SET_CHILD_SUBREAPER")
    try:
        if len(sys.argv) > 1:
            binary = shutil.which("herdr-core")
            if binary is None:
                raise RuntimeError("herdr-core not found on PATH")
            bindir = root / "bin"
            bindir.mkdir(exist_ok=True)
            (bindir / "herdr-core").symlink_to(Path(binary).resolve())
            env = dict(os.environ, PATH=str(bindir), TROUPE_DATA_DIR=str(root / "data"),
                       TROUPE_CONFIG_DIR=str(root / "config/troupe"))
            del env["HC_SESSION"], env["HC_SOCKET"]
            subprocess.Popen([sys.argv[1], "control"], env=env,
                             stdin=subprocess.DEVNULL, start_new_session=True)
        else:
            core = subprocess.Popen(["/bin/sh", "-c", 'export TP_HC_CORE_PID=$$; exec hc serve'],
                                    stdin=subprocess.DEVNULL, start_new_session=True)
            Path("core.pid.tmp").write_text(str(core.pid))
            Path("core.pid.tmp").replace("core.pid")
        sys.stdin.buffer.read()
    finally:
        finish_fixture(root)


if __name__ == "__main__":
    main()
