from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "crates/testkit"))
from fixture_paths import FIXTURE_PREFIX


def probe(root):
    if shutil.disk_usage(root).free < 4 * 1024**3:
        raise OSError("less than 4 GiB available")
    with tempfile.TemporaryDirectory(dir=root, prefix=FIXTURE_PREFIX) as tmp:
        command = Path(tmp) / "probe"
        command.write_text("#!/bin/sh\nexit 0\n")
        command.chmod(0o700)
        subprocess.run([command], check=True)
        with socket.socket(socket.AF_UNIX) as sock:
            sock.bind(str(Path(tmp) / "core.holder.00000000.sock"))


if __name__ == "__main__":
    try:
        probe(Path(sys.argv[1]))
    except (OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"Cannot use /dev/shm for hc fixtures ({error}), using the default fixture root")
