import argparse
from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import sys


FRONTEND_HC_FILES = frozenset(
    {
        "client/src/hc-link.ts",
        "client/src/hc-frames.ts",
        "client/src/hc-session.ts",
        "client/src/process-pipe.ts",
        "client/src/stdio.ts",
        "client/src/terminal-input.ts",
        "client/src/terminal-pool.ts",
        "client/src/terminal-tiers.ts",
        "client/src/terminal-feed.ts",
        "client/src/pane-streams.ts",
        "client/src/pane-route.ts",
        "client/src/pane-ipc.ts",
        "client/src/relay.ts",
        "client/src/machine-main.ts",
        "client/src/read-terminal.ts",
        "client/src/control-profiles.ts",
        "client/src/machine-api.ts",
        "client/src/login-error.ts",
        "client/src/main.ts",
        "client/src/preload.ts",
        "client/src/control-client.ts",
    }
)

FALSY_VALUES = frozenset({"", "0", "false", "no", "off"})


@dataclass(frozen=True)
class ScopeResult:
    scope: str
    run_backend: bool
    run_hc: bool
    changed_count: int
    reason: str
    triggers: tuple[str, ...] = ()

    @property
    def skip_backend(self):
        return not self.run_backend

    @property
    def skip_hc(self):
        return not self.run_hc

    def to_dict(self):
        return {
            "scope": self.scope,
            "run_backend": int(self.run_backend),
            "run_hc": int(self.run_hc),
            "skip_backend": int(self.skip_backend),
            "skip_hc": int(self.skip_hc),
            "changed_count": self.changed_count,
            "reason": self.reason,
            "triggers": list(self.triggers),
        }


def is_truthy(value):
    if value is None:
        return False
    return str(value).strip().lower() not in FALSY_VALUES


def normalize_path(raw):
    path = raw.strip()
    while path.startswith("./"):
        path = path[2:]
    return path


def classify_path(raw):
    path = normalize_path(raw)
    if not path or path.startswith("/") or "\\" in path or ".." in path.split("/"):
        return "full"
    if path in FRONTEND_HC_FILES or path.startswith("client/tests/hc/"):
        return "frontend-hc"
    if path.startswith("client/package") and path.endswith(".json") and "/" not in path[len("client/") :]:
        return "frontend-hc"
    if path.startswith("client/src/generated/"):
        return "full"
    if (
        path.startswith("client/src/")
        or path.startswith("client/tests/")
        or path.startswith("client/assets/")
        or path == "client/index.html"
        or (path.startswith("client/") and path.endswith(".md"))
    ):
        return "frontend-only"
    if path.startswith("docs/"):
        return "frontend-only"
    if "/" not in path and path.endswith(".md"):
        return "frontend-only"
    return "full"


def classify(files, *, force_full=False, labels=(), diff_error=None):
    cleaned = [normalize_path(item) for item in (files or ()) if item and item.strip()]
    count = len(cleaned)
    if force_full:
        return ScopeResult("full", True, True, count, "full CI forced via flag or CI_FORCE_FULL")
    normalized_labels = {label.strip().lower() for label in (labels or ()) if label and label.strip()}
    if "ci:full" in normalized_labels:
        return ScopeResult("full", True, True, count, "PR label ci:full requested full CI")
    if diff_error:
        return ScopeResult("full", True, True, count, f"conservative fallback: {diff_error}")
    if not cleaned:
        return ScopeResult("full", True, True, 0, "conservative fallback: no changed files detected")

    full_triggers = []
    hc_triggers = []
    for path in cleaned:
        kind = classify_path(path)
        if kind == "full":
            full_triggers.append(path)
        elif kind == "frontend-hc":
            hc_triggers.append(path)

    if full_triggers:
        sample = ", ".join(full_triggers[:3])
        extra = f" (+{len(full_triggers) - 3} more)" if len(full_triggers) > 3 else ""
        return ScopeResult(
            "full",
            True,
            True,
            count,
            f"touched non-frontend path: {sample}{extra}",
            tuple(full_triggers),
        )
    if hc_triggers:
        sample = ", ".join(hc_triggers[:3])
        extra = f" (+{len(hc_triggers) - 3} more)" if len(hc_triggers) > 3 else ""
        return ScopeResult(
            "frontend-hc",
            False,
            True,
            count,
            f"touched client hc/transport path: {sample}{extra}",
            tuple(hc_triggers),
        )
    return ScopeResult(
        "frontend-only",
        False,
        False,
        count,
        f"all {count} changed file(s) matched frontend-only whitelist",
    )


def default_base_ref(repo_root=None, env=None):
    source = os.environ if env is None else env
    for key in ("CI_BASE_REF", "CONTRACT_BASE"):
        value = source.get(key)
        if value and value.strip():
            return value.strip()
    root = Path(repo_root) if repo_root else Path(__file__).resolve().parents[1]
    rules_path = root / "scripts" / "oss-exclude.json"
    if rules_path.is_file():
        try:
            data = json.loads(rules_path.read_text(encoding="utf-8"))
            base_ref = data.get("baseRef")
            if isinstance(base_ref, str) and base_ref.strip():
                return base_ref.strip()
        except (OSError, ValueError):
            pass
    return "origin/main"


def diff_changed_files(base, head="HEAD", cwd=None):
    if not base or not head or base.startswith("-") or head.startswith("-"):
        return None, f"invalid git ref: {base}...{head}"
    try:
        completed = subprocess.run(
            ["git", "diff", "--no-renames", "--name-only", "-z", f"{base}...{head}", "--"],
            cwd=cwd,
            capture_output=True,
            text=False,
            check=False,
        )
    except OSError as error:
        return None, f"git diff failed: {error}"
    if completed.returncode != 0:
        detail = completed.stderr.decode("utf-8", errors="replace").strip() or f"exit {completed.returncode}"
        return None, f"git diff failed ({base}...{head}): {detail}"
    raw_items = completed.stdout.decode("utf-8", errors="replace").split("\0")
    return [item for item in raw_items if item], None


def collect_labels(cli_labels, labels_json, env):
    labels = list(cli_labels or ())
    env_labels = env.get("CI_PR_LABELS", "")
    for line in env_labels.splitlines():
        for part in line.split(","):
            if part.strip():
                labels.append(part.strip())
    raw_json = labels_json if labels_json is not None else env.get("CI_PR_LABELS_JSON")
    if raw_json is not None and raw_json.strip():
        try:
            parsed = json.loads(raw_json)
        except ValueError as error:
            return None, f"invalid PR labels JSON: {error}"
        if parsed is None:
            return labels, None
        if not isinstance(parsed, list) or not all(isinstance(item, str) for item in parsed):
            return None, "invalid PR labels JSON: expected list of strings"
        labels.extend(parsed)
    return labels, None


def sanitize_single_line(text):
    return " ".join(str(text).splitlines()).strip()


def escape_markdown_cell(text):
    return sanitize_single_line(text).replace("|", "\\|")


def write_github_output(path, result):
    data = result.to_dict()
    lines = [
        f"scope={data['scope']}",
        f"run_backend={data['run_backend']}",
        f"run_hc={data['run_hc']}",
        f"skip_backend={data['skip_backend']}",
        f"skip_hc={data['skip_hc']}",
        f"changed_count={data['changed_count']}",
        f"reason={sanitize_single_line(data['reason'])}",
    ]
    with open(path, "a", encoding="utf-8") as out:
        out.write("\n".join(lines) + "\n")


def write_github_summary(path, result):
    backend_state = "run" if result.run_backend else "skip"
    hc_state = "run" if result.run_hc else "skip"
    lines = [
        "### CI Scope",
        "",
        "| Field | Value |",
        "| --- | --- |",
        f"| Scope | `{result.scope}` |",
        f"| Changed files | `{result.changed_count}` |",
        f"| Backend (`check-backend`) | `{backend_state}` |",
        f"| HC integration (`check-hc`) | `{hc_state}` |",
        f"| Reason | {escape_markdown_cell(result.reason)} |",
    ]
    if result.triggers:
        lines.append("")
        lines.append("Trigger files (up to 10):")
        for item in result.triggers[:10]:
            lines.append(f"- `{sanitize_single_line(item)}`")
    with open(path, "a", encoding="utf-8") as out:
        out.write("\n".join(lines) + "\n\n")


def main(argv=None):
    parser = argparse.ArgumentParser(description="Determine CI execution scope from changed file paths.")
    parser.add_argument("files", nargs="*", help="Explicit changed paths instead of running git diff.")
    parser.add_argument("--base", default=None, help="Git base ref for diff.")
    parser.add_argument("--head", default="HEAD", help="Git head ref for diff.")
    parser.add_argument("--files-from-stdin", action="store_true", help="Read changed file paths from stdin.")
    parser.add_argument("--force-full", action="store_true", help="Force full CI scope.")
    parser.add_argument("--label", action="append", default=[], help="PR label name (repeatable).")
    parser.add_argument("--labels-json", default=None, help="JSON array of PR label names.")
    parser.add_argument("--github-output", default=None, help="Append outputs to a GitHub Actions output file.")
    parser.add_argument("--github-summary", default=None, help="Append markdown summary to a GitHub step summary file.")
    parser.add_argument("--json", action="store_true", dest="as_json", help="Print JSON output.")
    args = parser.parse_args(argv)

    env = os.environ
    force_full = args.force_full or is_truthy(env.get("CI_FORCE_FULL"))
    labels, label_error = collect_labels(args.label, args.labels_json, env)

    files = []
    diff_error = label_error
    if args.files_from_stdin:
        files = [line for line in sys.stdin.read().splitlines() if line.strip()]
    elif args.files:
        files = list(args.files)
    else:
        base = args.base or default_base_ref(env=env)
        diff_files, git_error = diff_changed_files(base, args.head)
        if git_error and not diff_error:
            diff_error = git_error
        if diff_files is not None:
            files = diff_files

    result = classify(files, force_full=force_full, labels=labels or (), diff_error=diff_error)
    if args.github_output:
        write_github_output(args.github_output, result)
    if args.github_summary:
        write_github_summary(args.github_summary, result)

    if args.as_json:
        print(json.dumps(result.to_dict(), sort_keys=True))
    else:
        data = result.to_dict()
        for key in ("scope", "run_backend", "run_hc", "skip_backend", "skip_hc", "changed_count", "reason"):
            print(f"{key}={data[key]}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
