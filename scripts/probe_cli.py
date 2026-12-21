import argparse
import base64
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile
import sys
import time

from probe_contract import PROMPT, PROMPT_MARKERS, missing_fields, sanitize_hook, sanitize_screen, sanitize_transcript


ROOT = Path(__file__).resolve().parents[1]
EVENTS = ("SessionStart", "Stop")
CLIS = ("claude", "codex", "agy")
READ_LIMIT = 8 * 1024 * 1024


class ProbeError(Exception):
    pass


def invocation(cli, executable, capture, workspace, logins):
    home = Path.home()
    for destination, contents in logins.items():
        path = home / destination
        path.parent.mkdir(parents=True, exist_ok=True)
        with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as stream:
            stream.write(base64.b64decode(contents, validate=True))
    hooks = {}
    for event in ((*EVENTS, "StopFailure") if cli == "claude" else EVENTS):
        target = shlex.quote(str(capture / event))
        command = f"cat > {target}.partial && mv {target}.partial {target}"
        hook = {"type": "command", "command": command, "timeout": 3}
        hooks[event] = [hook] if cli == "agy" else [{"hooks": [hook]}]
    if cli == "claude":
        (home / ".claude.json").write_text(json.dumps({
            "hasCompletedOnboarding": True, "theme": "dark",
            "projects": {str(workspace): {"hasTrustDialogAccepted": True}},
        }))
        return [
            executable, "--tools", "", "--strict-mcp-config", "--setting-sources", "",
            "--settings", json.dumps({"hooks": hooks}),
        ]
    if cli == "agy":
        directory = workspace / ".agents"
        directory.mkdir()
        (directory / "hooks.json").write_text(json.dumps({"troupe": hooks}))
        onboarding = home / ".gemini/antigravity-cli/cache/onboarding.json"
        onboarding.parent.mkdir(parents=True, exist_ok=True)
        onboarding.write_text(json.dumps({"consumerOnboardingComplete": True, "onboardingComplete": True}))
        return [executable, "--settings", json.dumps({"trustedWorkspaces": [str(workspace)]})]
    directory = home / ".codex"
    directory.mkdir(exist_ok=True)
    (directory / "config.toml").write_text(
        f'[projects.{json.dumps(str(workspace))}]\ntrust_level="trusted"\n')
    args = [executable, "--no-daemon", "--sandbox", "read-only", "--ask-for-approval", "never",
            "--dangerously-bypass-hook-trust", "-c", "check_for_update_on_startup=false"]
    for event in EVENTS:
        command = json.dumps(hooks[event][0]["hooks"][0]["command"])
        args.extend(["-c", f'hooks.{event}=[{{hooks=[{{type="command",command={command},timeout=3}}]}}]'])
    return args


def hc(*args):
    result = subprocess.run(["hc", *args], capture_output=True, timeout=10)
    if result.returncode:
        raise ProbeError(f"FAIL private herdr-core {args[0]} failed")
    return result.stdout.decode(errors="replace")


def run_turn(cli, args, capture, workspace):
    markers = PROMPT_MARKERS[cli]
    hc("run", "--bg", "--name", cli, "--cwd", str(workspace), "--", sys.executable,
       str(Path(__file__).resolve()), "--launch", *args)
    deadline = time.monotonic() + 90
    screen = None
    try:
        while time.monotonic() < deadline:
            if (capture / "StopFailure").is_file():
                reason = json.loads(read_sample(capture / "StopFailure")).get("error")
                known = reason if reason in ("authentication_failed", "rate_limit", "billing_error",
                                              "overloaded", "api_error", "max_output_tokens") else "API failure"
                raise ProbeError(f"UNAVAILABLE Claude StopFailure ({known}); check account and service")
            if screen is not None and (capture / "Stop").is_file():
                return screen
            if screen is None:
                frame = hc("read", cli)
                if any(line.startswith(markers) for line in frame.splitlines()):
                    screen = frame
                    hc("send", cli, PROMPT)
            time.sleep(0.2)
        if screen is None:
            raise ProbeError("UNAVAILABLE no input prompt in 90s; check CLI login and onboarding")
        raise ProbeError("FAIL missing Stop after the prompt; check hook configuration and CLI service")
    finally:
        primary = sys.exception()
        try:
            hc("kill", cli)
        except (ProbeError, OSError, subprocess.TimeoutExpired):
            message = "FAIL could not clean up the probe terminal"
            if primary is None:
                raise ProbeError(message) from None
            print(f"{cli} {message}", flush=True)


def read_sample(path):
    if not path.is_file() or path.stat().st_size > READ_LIMIT:
        raise ProbeError("FAIL expected a regular capture file of at most 8 MiB")
    with path.open("rb") as stream:
        data = stream.read(READ_LIMIT + 1)
    if len(data) > READ_LIMIT:
        raise ProbeError("FAIL capture exceeded 8 MiB")
    return data


def read_hooks(fake, capture, workspace, require_complete):
    hooks = []
    for event in EVENTS:
        path = capture / event
        if not path.exists():
            if not require_complete:
                continue
            raise ProbeError(f"FAIL missing {event} callback; check CLI hook configuration")
        payload = json.loads(read_sample(path))
        if not isinstance(payload, dict):
            raise ProbeError(f"FAIL {event} callback must be a JSON object")
        missing = missing_fields(fake[event], payload)
        if missing:
            raise ProbeError(f"FAIL {event} missing fixture fields {', '.join(missing)}")
        if payload.get("hookEventName", payload.get("hook_event_name")) != event:
            raise ProbeError(f"FAIL {event} callback carried a different event name")
        if payload.get("cwd") != str(workspace):
            raise ProbeError(f"FAIL {event} callback did not originate in probe workspace")
        hooks.append(payload)
    return hooks


def transcript(cli, hooks):
    path_key = "transcriptPath" if cli == "agy" else "transcript_path"
    session_key = "conversationId" if cli == "agy" else "session_id"
    session_id = hooks[0][session_key]
    path = hooks[0][path_key]
    if not (isinstance(session_id, str) and session_id and isinstance(path, str)
            and hooks[1][session_key] == session_id and hooks[1][path_key] == path
            and Path(path).is_absolute() and session_id in path and path.endswith(".jsonl")
            and Path(path).resolve().is_relative_to(Path.home())):
        raise ProbeError("FAIL hooks did not identify one session transcript")
    records = [json.loads(line) for line in read_sample(Path(path)).splitlines() if line.strip()]
    if not all(isinstance(record, dict) for record in records):
        raise ProbeError("FAIL transcript contained a non-object record")
    return records


def verify(binary, cli, sample):
    result = subprocess.run(
        [binary, cli],
        cwd=ROOT, input=json.dumps(sample).encode(), capture_output=True, timeout=10,
    )
    if result.returncode:
        area = "screen" if b"screen" in result.stderr else "transcript"
        if b"hook" in result.stderr or b"Stop" in result.stderr or b"session start" in result.stderr:
            area = "hook"
        raise ProbeError(f"FAIL trp rejected the real {area} shape; inspect the corresponding parser")
    return json.loads(result.stdout)


def probe(cli, config):
    executable = config["executable"]
    with tempfile.TemporaryDirectory(prefix="probe-", dir=Path.home()) as private:
        capture = Path(private)
        workspace = capture / "workspace"
        workspace.mkdir()
        fake = json.loads((ROOT / f"crates/testkit/fakes/hooks/{cli}.json").read_bytes())
        try:
            args = invocation(cli, executable, capture, workspace, config["logins"])
            screen = run_turn(cli, args, capture, workspace)
        except ProbeError as failure:
            try:
                observed = read_hooks(fake, capture, workspace, False)
                detail = f"{len(observed)}/2 callbacks verified"
            except ProbeError as callback_error:
                detail = str(callback_error)
            except (OSError, ValueError, RecursionError):
                detail = "callback capture is unreadable or malformed"
            raise ProbeError(f"{failure}; {detail}") from None
        hooks = read_hooks(fake, capture, workspace, True)
        records = transcript(cli, hooks)
        dialogue_indices = verify(config["binary"], cli, {"screen": screen, "hooks": hooks, "transcript": records})
        if config["export"]:
            sample = {
                "screen": sanitize_screen(cli, screen),
                "hooks": [sanitize_hook(hook, fake[event]) for event, hook in zip(EVENTS, hooks)],
                "transcript": sanitize_transcript(cli, records, dialogue_indices),
            }
            verify(config["binary"], cli, sample)
            directory = ROOT / "crates/trp/tests/fixtures" / cli
            directory.mkdir(exist_ok=True)
            with tempfile.NamedTemporaryFile(dir=directory, mode="w", delete=False) as staged:
                path = Path(staged.name)
                try:
                    json.dump(sample, staged, indent=2, ensure_ascii=False)
                    staged.write("\n")
                    staged.flush()
                    path.chmod(0o644)
                    path.replace(directory / "probe-turn.json")
                finally:
                    path.unlink(missing_ok=True)
        print(f"{cli} PASS ready screen, SessionStart/Stop fields, user and assistant parsed"
              + ("; samples exported" if config["export"] else ""))


def fixture_main():
    os.umask(0o077)
    if (os.environ.get("TP_HC_CORE_PID") is None or
            os.environ.get("HC_SOCKET") != str(Path.home() / "core.sock")):
        raise ProbeError("FAIL launch through with-hc to isolate the real CLI probe")
    config = json.load(sys.stdin)
    (Path.home() / "network.json").write_text(json.dumps(config["network"]))
    cli = config["cli"]
    try:
        probe(cli, config)
    except ProbeError as error:
        print(f"{cli} {error}", flush=True)
        return 1
    except (OSError, ValueError, RecursionError, subprocess.TimeoutExpired):
        print(f"{cli} FAIL could not read the capture or run an isolated command", flush=True)
        return 1
    return 0


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--export", action="store_true", help="write sanitized samples to the CLI fixture directory")
    parser.add_argument("--cli", choices=CLIS, help="probe just this CLI")
    args = parser.parse_args()
    cli_names = [args.cli] if args.cli else CLIS
    build = subprocess.run(["cargo", "build", "--locked", "-q", "-p", "trp", "--example", "probe_cli",
                            "--message-format=json"], cwd=ROOT, capture_output=True)
    if build.returncode:
        raise ProbeError("FAIL build the trp probe_cli example to diagnose the verifier")
    binary = next(obj["executable"] for line in build.stdout.splitlines()
                  if (obj := json.loads(line)).get("executable") and obj["target"]["name"] == "probe_cli")
    home = Path.home()
    login_files = {
        "claude": {".claude/.credentials.json": Path(os.environ.get("CLAUDE_CONFIG_DIR", home / ".claude")) / ".credentials.json"},
        "codex": {".codex/auth.json": Path(os.environ.get("CODEX_HOME", home / ".codex")) / "auth.json"},
        "agy": {".gemini/antigravity-cli/antigravity-oauth-token": home / ".gemini/antigravity-cli/antigravity-oauth-token"},
    }
    network = {k: v for k, v in os.environ.items() if k.lower() in (
        "http_proxy", "https_proxy", "all_proxy", "no_proxy")}
    failed = False
    for cli in cli_names:
        executable = shutil.which(cli)
        if not executable:
            print(f"{cli} SKIP executable missing")
            continue
        try:
            logins = {key: base64.b64encode(path.read_bytes()).decode("ascii")
                      for key, path in login_files[cli].items() if path.is_file()}
        except OSError:
            print(f"{cli} UNAVAILABLE could not read the login file")
            failed = True
            continue
        config = {"cli": cli, "binary": binary, "export": args.export, "executable": executable,
                  "logins": logins, "network": network}
        fixture = subprocess.run(
            ["cargo", "run", "--locked", "-q", "-p", "troupe-testkit", "--bin", "with-hc", "--",
             sys.executable, str(Path(__file__).resolve()), "--fixture"],
            cwd=ROOT, input=json.dumps(config).encode(), capture_output=True,
        )
        print(fixture.stdout.decode(errors="replace"), end="", flush=True)
        if fixture.returncode:
            if not fixture.stdout or any(line.startswith(b"with-hc:") for line in fixture.stderr.splitlines()):
                print(f"{cli} FAIL with-hc fixture setup or cleanup failed", flush=True)
            failed = True
    return int(failed)


if __name__ == "__main__":
    try:
        if sys.argv[1:2] == ["--launch"]:
            os.environ.update(json.loads((Path.home() / "network.json").read_bytes()))
            os.environ.update(DISABLE_AUTOUPDATER="1", AGY_CLI_DISABLE_AUTO_UPDATE="true",
                              TROUPE_DATA_DIR=str(Path.home() / "data"), TROUPE_CONFIG_DIR=str(Path.home() / "config/troupe"))
            os.execv(sys.argv[2], sys.argv[2:])
        if sys.argv[1:] == ["--fixture"]:
            raise SystemExit(fixture_main())
        raise SystemExit(main())
    except ProbeError as error:
        print(str(error))
        raise SystemExit(1) from None
