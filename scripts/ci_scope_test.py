import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

from scripts import ci_scope


REPO_ROOT = Path(__file__).resolve().parents[1]
SCRIPT = Path(__file__).with_name("ci_scope.py").resolve()
RUNTIME_IMPORT_RE = re.compile(
    r"""^\s*(?:import|export)\s+(?!type\b)(?:(?P<clause>[^'"]*?)\s+from\s+)?['"](?P<spec>\.[^'"]+)['"]""",
    re.MULTILINE,
)
DYNAMIC_IMPORT_RE = re.compile(r"""(?:import|require)\s*\(\s*['"](?P<spec>\.[^'"]+)['"]\s*\)""")


def is_type_only_clause(clause):
    if not clause:
        return False
    stripped = clause.strip()
    if not (stripped.startswith("{") and stripped.endswith("}")):
        return False
    inner = stripped[1:-1].strip()
    if not inner:
        return False
    specifiers = [part.strip() for part in inner.split(",") if part.strip()]
    return bool(specifiers) and all(spec.startswith("type ") for spec in specifiers)


def resolve_ts_import(base_file, spec):
    target = (base_file.parent / spec).resolve()
    for candidate in (
        target,
        target.with_suffix(".ts"),
        target.with_suffix(".tsx"),
        target.with_suffix(".js"),
        target.with_suffix(".mjs"),
        target / "index.ts",
        target / "index.tsx",
    ):
        if candidate.is_file():
            return candidate
    return None


def collect_hc_runtime_src_closure(repo_root):
    hc_dir = repo_root / "client" / "tests" / "hc"
    visited = set()
    queue = sorted(hc_dir.glob("*.ts"))
    while queue:
        current = queue.pop(0).resolve()
        if current in visited:
            continue
        visited.add(current)
        text = current.read_text(encoding="utf-8")
        specs = []
        for match in RUNTIME_IMPORT_RE.finditer(text):
            if is_type_only_clause(match.group("clause")):
                continue
            specs.append(match.group("spec"))
        for match in DYNAMIC_IMPORT_RE.finditer(text):
            specs.append(match.group("spec"))
        for spec in specs:
            resolved = resolve_ts_import(current, spec)
            if resolved and resolved not in visited:
                queue.append(resolved)
    resolved_root = repo_root.resolve()
    return sorted(
        path.relative_to(resolved_root).as_posix()
        for path in visited
        if path.relative_to(resolved_root).as_posix().startswith("client/src/")
    )


class ClassifyScopeTest(unittest.TestCase):
    def test_frontend_only_paths_skip_backend_and_hc(self):
        cases = [
            ["client/src/markdown.tsx"],
            ["client/src/style.css", "client/src/modal-dialog.tsx"],
            ["client/tests/markdown.test.tsx", "client/tests/layout/flow-layout.ts"],
            ["client/assets/favicon.svg", "client/index.html"],
            ["client/README.md"],
            ["docs/guide.md", "docs/architecture/overview.svg"],
            ["README.md", "README.zh-CN.md", "GLOSSARY.md", "CONTRIBUTING.md"],
            ["./client/src/renderer.tsx", "docs/notes.md"],
        ]
        for files in cases:
            with self.subTest(files=files):
                result = ci_scope.classify(files)
                self.assertEqual(result.scope, "frontend-only")
                self.assertFalse(result.run_backend)
                self.assertFalse(result.run_hc)
                self.assertTrue(result.skip_backend)
                self.assertTrue(result.skip_hc)
                self.assertEqual(result.changed_count, len(files))

    def test_frontend_hc_paths_skip_backend_but_run_hc(self):
        hc_paths = [
            "client/tests/hc/pool.test.ts",
            "client/tests/hc/fixture.ts",
            "client/package.json",
            "client/package-lock.json",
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
        ]
        for path in hc_paths:
            with self.subTest(path=path):
                result = ci_scope.classify([path, "client/src/style.css", "README.md"])
                self.assertEqual(result.scope, "frontend-hc")
                self.assertFalse(result.run_backend)
                self.assertTrue(result.run_hc)
                self.assertTrue(result.skip_backend)
                self.assertFalse(result.skip_hc)
                self.assertIn(path, result.triggers)

    def test_hc_test_runtime_import_closure_is_covered_by_scope_rules(self):
        closure = collect_hc_runtime_src_closure(REPO_ROOT)
        self.assertTrue(closure, "Expected client/tests/hc/*.ts to import runtime client/src modules.")
        missing = [path for path in closure if ci_scope.classify_path(path) not in ("frontend-hc", "full")]
        self.assertEqual(
            missing,
            [],
            "client/tests/hc runtime dependencies missing from FRONTEND_HC_FILES in scripts/ci_scope.py: "
            + ", ".join(missing)
            + ". Add these paths to FRONTEND_HC_FILES so edits to them still trigger check-hc.",
        )

    def test_non_whitelist_paths_trigger_full(self):
        full_paths = [
            "crates/trp/src/main.rs",
            "crates/trp/defaults/roles/rd.md",
            "crates/testkit/src/lib.rs",
            "Cargo.toml",
            "Cargo.lock",
            "protocol/openrpc.json",
            "protocol/client.md",
            "scripts/run-check.sh",
            "scripts/ci_scope.py",
            "Makefile",
            ".github/workflows/release-trp.yml",
            "HC_VERSION",
            "package.json",
            "package-lock.json",
            "client/src/generated/contract.ts",
            "client/tsconfig.json",
            "client/.oxlintrc.json",
            "rust-toolchain.toml",
            "unknown-top-level.txt",
            "../outside.ts",
            "/etc/passwd",
        ]
        for path in full_paths:
            with self.subTest(path=path):
                result = ci_scope.classify(["client/src/style.css", path])
                self.assertEqual(result.scope, "full")
                self.assertTrue(result.run_backend)
                self.assertTrue(result.run_hc)
                self.assertFalse(result.skip_backend)
                self.assertFalse(result.skip_hc)

    def test_empty_force_full_label_and_diff_error_fall_back_to_full(self):
        empty = ci_scope.classify([])
        self.assertEqual(empty.scope, "full")
        self.assertIn("no changed files", empty.reason)

        forced = ci_scope.classify(["client/src/style.css"], force_full=True)
        self.assertEqual(forced.scope, "full")
        self.assertIn("forced", forced.reason)

        labeled = ci_scope.classify(["client/src/style.css"], labels=["ui", "CI:Full"])
        self.assertEqual(labeled.scope, "full")
        self.assertIn("ci:full", labeled.reason)

        errored = ci_scope.classify(["client/src/style.css"], diff_error="missing base ref")
        self.assertEqual(errored.scope, "full")
        self.assertIn("missing base ref", errored.reason)

    def test_summary_escapes_table_pipes_and_sanitizes_multiline_triggers(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary_path = Path(tmp) / "summary.md"
            result = ci_scope.ScopeResult(
                scope="full",
                run_backend=True,
                run_hc=True,
                changed_count=1,
                reason="reason with | pipe\nand newline",
                triggers=("bad\nfile|name.txt",),
            )
            ci_scope.write_github_summary(summary_path, result)
            content = summary_path.read_text(encoding="utf-8")
            self.assertIn(r"| Reason | reason with \| pipe and newline |", content)
            self.assertIn("- `bad file|name.txt`", content)


class ScopeCliTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.env = {
            key: value
            for key, value in os.environ.items()
            if key not in ("CI_FORCE_FULL", "CI_PR_LABELS", "CI_PR_LABELS_JSON", "CI_BASE_REF", "CONTRACT_BASE")
            and not key.startswith("GIT_")
        }

    def run_cli(self, *args, stdin=None, env=None, cwd=None):
        merged = dict(self.env)
        if env:
            merged.update(env)
        return subprocess.run(
            [sys.executable, str(SCRIPT), *args],
            input=stdin,
            env=merged,
            cwd=cwd or self.root,
            capture_output=True,
            text=True,
            timeout=10,
        )

    def init_repo(self):
        def git(*args):
            return subprocess.run(
                [
                    "git",
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    *args,
                ],
                cwd=self.root,
                env=self.env,
                check=True,
                capture_output=True,
                text=True,
            )

        git("init", "-q", "-b", "main")
        for rel, body in [
            ("README.md", "init\n"),
            ("client/src/style.css", "body {}\n"),
            ("client/src/hc-link.ts", "export const v = 1;\n"),
            ("crates/trp/src/lib.rs", "pub fn x() -> u32 { 1 }\n"),
        ]:
            target = self.root / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(body)
        git("add", ".")
        git("commit", "-qm", "base")
        git("checkout", "-qb", "feature")
        return git

    def test_cli_stdin_outputs_github_output_and_summary(self):
        gh_out = self.root / "github_output.txt"
        gh_summary = self.root / "github_summary.md"
        result = self.run_cli(
            "--files-from-stdin",
            "--github-output",
            str(gh_out),
            "--github-summary",
            str(gh_summary),
            "--json",
            stdin="client/src/style.css\ndocs/guide.md\n",
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        payload = json.loads(result.stdout)
        self.assertEqual(payload["scope"], "frontend-only")
        self.assertEqual(payload["run_backend"], 0)
        self.assertEqual(payload["run_hc"], 0)
        self.assertEqual(payload["skip_backend"], 1)
        self.assertEqual(payload["skip_hc"], 1)
        self.assertEqual(payload["changed_count"], 2)

        kv = dict(line.split("=", 1) for line in gh_out.read_text().splitlines() if "=" in line)
        self.assertEqual(kv["scope"], "frontend-only")
        self.assertEqual(kv["run_backend"], "0")
        self.assertEqual(kv["run_hc"], "0")
        self.assertEqual(kv["skip_backend"], "1")
        self.assertEqual(kv["skip_hc"], "1")
        self.assertEqual(kv["changed_count"], "2")

        summary = gh_summary.read_text()
        self.assertIn("frontend-only", summary)
        self.assertIn("2", summary)

    def test_cli_env_force_full_and_pr_labels_json(self):
        forced = self.run_cli("--json", "client/src/style.css", env={"CI_FORCE_FULL": "1"})
        self.assertEqual(forced.returncode, 0, forced.stderr)
        self.assertEqual(json.loads(forced.stdout)["scope"], "full")

        labeled = self.run_cli(
            "--json",
            "client/src/style.css",
            env={"CI_PR_LABELS_JSON": json.dumps(["enhancement", "ci:full"])},
        )
        self.assertEqual(labeled.returncode, 0, labeled.stderr)
        self.assertEqual(json.loads(labeled.stdout)["scope"], "full")

        corrupt = self.run_cli(
            "--json",
            "client/src/style.css",
            env={"CI_PR_LABELS_JSON": "{not-json"},
        )
        self.assertEqual(corrupt.returncode, 0, corrupt.stderr)
        self.assertEqual(json.loads(corrupt.stdout)["scope"], "full")

    def test_cli_git_diff_handles_frontend_hc_renames_and_missing_or_dash_ref(self):
        git = self.init_repo()

        (self.root / "client/src/style.css").write_text("body { color: red; }\n")
        git("add", "client/src/style.css")
        git("commit", "-qm", "style")
        res = self.run_cli("--base", "main", "--json")
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(json.loads(res.stdout)["scope"], "frontend-only")

        (self.root / "client/src/hc-link.ts").write_text("export const v = 2;\n")
        git("add", "client/src/hc-link.ts")
        git("commit", "-qm", "hc")
        res = self.run_cli("--base", "main", "--json")
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(json.loads(res.stdout)["scope"], "frontend-hc")

        git("checkout", "-qb", "rename-from-rust", "main")
        (self.root / "docs").mkdir()
        git("mv", "crates/trp/src/lib.rs", "docs/moved.md")
        git("commit", "-qm", "rename rust file into docs")
        res = self.run_cli("--base", "main", "--json")
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertEqual(json.loads(res.stdout)["scope"], "full")

        missing = self.run_cli("--base", "refs/heads/does-not-exist", "--json")
        self.assertEqual(missing.returncode, 0, missing.stderr)
        payload = json.loads(missing.stdout)
        self.assertEqual(payload["scope"], "full")
        self.assertEqual(payload["run_backend"], 1)
        self.assertEqual(payload["run_hc"], 1)

        dash_ref = self.run_cli("--base=--output=bad", "--json")
        self.assertEqual(dash_ref.returncode, 0, dash_ref.stderr)
        dash_payload = json.loads(dash_ref.stdout)
        self.assertEqual(dash_payload["scope"], "full")
        self.assertIn("invalid git ref", dash_payload["reason"])
        self.assertFalse((self.root / "bad").exists())


if __name__ == "__main__":
    unittest.main()
