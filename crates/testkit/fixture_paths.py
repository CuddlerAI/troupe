import os
from pathlib import Path


def _setting(name):
    path = Path(__file__).with_name("fixture-paths.env")
    for line in path.read_text().splitlines():
        key, separator, value = line.partition("=")
        if separator and key == name:
            return value
    raise RuntimeError(f"missing {name} in {path}")


FIXTURE_ROOT = Path(os.environ.get("TP_HC_FIXTURE_ROOT") or _setting("FIXTURE_ROOT"))
if not FIXTURE_ROOT.is_absolute():
    raise ValueError("TP_HC_FIXTURE_ROOT must be an absolute directory path")
FIXTURE_ROOT = FIXTURE_ROOT.resolve()
FIXTURE_PREFIX = _setting("FIXTURE_PREFIX")


def fixture_directory(path):
    if path.is_relative_to(FIXTURE_ROOT):
        parts = path.relative_to(FIXTURE_ROOT).parts
        if parts and parts[0].startswith(FIXTURE_PREFIX):
            return FIXTURE_ROOT / parts[0]
    return None
