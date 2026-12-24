#!/usr/bin/env python3.11
"""Scripted claude, codex and agy terminal doubles. See ../README.md."""
import argparse
import base64
import json
import os
from datetime import datetime, timezone
from pathlib import Path
import re
import select
import subprocess
import sys
import termios
import time
import tomllib
import tty
from uuid import uuid4

APPS = {"claude": "claude-code", "codex": "codex", "agy": "antigravity"}


def osc(payload):
    os.write(1, b"\x1b]7501;" + payload.encode() + b"\x1b\\")


def probe():
    if not os.isatty(0):
        return False
    original = termios.tcgetattr(0)
    try:
        tty.setraw(0)
        osc("?")
        deadline = time.monotonic() + 1
        reply = b""
        while select.select([0], [], [], max(0, deadline - time.monotonic()))[0]:
            chunk = os.read(0, 4096)
            if not chunk:
                break
            reply += chunk
            if re.search(rb"\x1b\]7501;\?:states=[^\x07\x1b]+(?:\x07|\x1b\\)", reply):
                return True
        return False
    finally:
        termios.tcsetattr(0, termios.TCSANOW, original)


def report(cli, step):
    fields = ["state=" + step["state"], "app=" + APPS[cli]]
    for key in ("id", "kind"):
        if key in step:
            fields.append(key + "=" + step[key])
    for key in ("msg", "title"):
        if key in step:
            fields.append(key + "=" + base64.b64encode(step[key].encode()).decode())
    osc(":".join(fields))


def write_capture(name, text):
    path = Path.home() / name
    partial = path.with_name(f"{path.name}.{os.getpid()}.partial")
    partial.write_text(text)
    os.replace(partial, path)


def transcript_path(cli, session):
    home = Path.home()
    if cli == "claude":
        project = re.sub(r"[^a-zA-Z0-9]", "-", str(Path.cwd()))
        return home / ".claude/projects" / project / (session + ".jsonl")
    if cli == "codex":
        date = time.gmtime()
        folder = home / ".codex/sessions" / time.strftime("%Y/%m/%d", date)
        return folder / (time.strftime("rollout-%Y-%m-%dT%H-%M-%S-", date) + session + ".jsonl")
    return home / ".gemini/antigravity-cli/brain" / session / ".system_generated/logs/transcript_full.jsonl"


def hook_entries(cli, event, options):
    if cli == "claude":
        if not options.settings:
            return []
        return json.loads(Path(options.settings).read_text()).get("hooks", {}).get(event, [])
    if cli == "codex":
        for override in reversed(options.config):
            if override.partition("=")[0].strip() == "hooks." + event:
                return tomllib.loads(override)["hooks"][event]
        return []
    entries = []
    for path in (Path.home() / ".gemini/config/hooks.json", Path(".agents/hooks.json")):
        if path.exists():
            for block in json.loads(path.read_text()).values():
                entries.extend(block.get(event, []))
    return entries


def call_hook(cli, event, options, session, transcript, overrides):
    path = Path(__file__).resolve().parent / "hooks" / (cli + ".json")
    sample = json.loads(path.read_text())[event]
    fields = {"@session": session, "@transcript": str(transcript), "@cwd": str(Path.cwd()),
              "@scratch": str(Path.home() / "scratch"), "@artifacts": str(transcript.parents[2]),
              "@agent_transcript": str(transcript.parent / "subagents/agent-fixture.jsonl")}

    def resolve(value):
        if isinstance(value, list):
            return [resolve(item) for item in value]
        if isinstance(value, dict):
            return {key: resolve(item) for key, item in value.items()}
        return fields.get(value, value)

    data = resolve(sample)
    if options.model:
        for key in ("model", "modelName"):
            if key in data:
                data[key] = options.model
    data.update(overrides)
    match_value = (data.get("tool_name") or data.get("toolCall", {}).get("name")
                   or data.get("notification_type") or data.get("source") or "")
    for entry in hook_entries(cli, event, options):
        matcher = entry.get("matcher")
        if matcher and matcher != "*" and not re.search(matcher, match_value):
            continue
        for hook in entry.get("hooks", [entry]):
            if hook["type"] == "command":
                try:
                    subprocess.run(["/bin/sh", "-c", hook["command"]], input=json.dumps(data) + "\n",
                                   text=True, check=True, timeout=hook.get("timeout"))
                except subprocess.TimeoutExpired:
                    pass



def message_record(cli, session, index, role, text, previous):
    timestamp = datetime.now(timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")
    user = role == "user"
    if cli == "claude":
        content = text if user else [{"type": "text", "text": text}]
        message = {"role": role, "content": content}
        if not user:
            message.update(type="message", id="msg_" + uuid4().hex, model="claude-sonnet-5-5")
        return {"type": role, "sessionId": session, "timestamp": timestamp, "uuid": str(uuid4()),
                "parentUuid": previous, "cwd": str(Path.cwd()), "message": message}
    if cli == "codex":
        content = [{"type": "input_text" if user else "output_text", "text": text}]
        return {"timestamp": timestamp, "ordinal": index, "type": "response_item",
                "payload": {"type": "message", "role": role, "content": content}}
    return {"step_index": index, "created_at": timestamp, "status": "DONE",
            "type": "USER_INPUT" if user else "PLANNER_RESPONSE",
            "source": "USER_EXPLICIT" if user else "MODEL",
            "content": (f"<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\n"
                        f"The current local time is: {timestamp}.\n</ADDITIONAL_METADATA>") if user else text}


def record_probe(cli, script):
    target = script.get("record_probes")
    if not target:
        return
    entry = {
        "cli": cli,
        "argv": sys.argv[1:],
        "env": {
            "DISABLE_AUTOUPDATER": os.getenv("DISABLE_AUTOUPDATER"),
            "AGY_CLI_DISABLE_AUTO_UPDATE": os.getenv("AGY_CLI_DISABLE_AUTO_UPDATE"),
        },
    }
    with (Path.home() / target).open("a", encoding="utf-8") as output:
        print(json.dumps(entry), file=output)


def main():
    cli = Path(sys.argv[0]).name
    if cli == "agy" and sys.argv[1:3] in (["mcp", "add"], ["mcp", "remove"]):
        if os.getenv("AGY_CLI_DISABLE_AUTO_UPDATE") != "true":
            print("missing AGY_CLI_DISABLE_AUTO_UPDATE=true", file=sys.stderr)
            return 1
        with (Path.home() / "agy-mcp-add.jsonl").open("a") as output:
            print(json.dumps(sys.argv[1:]), file=output)
        return 0
    parser = argparse.ArgumentParser(add_help=False, allow_abbrev=False)
    parser.add_argument("--settings")
    parser.add_argument("-c", "--config", action="append", default=[])
    parser.add_argument("-m", "--model")
    options, rest = parser.parse_known_args()
    probe_args = rest if cli == "codex" and not options.settings and not options.model else sys.argv[1:]
    script_path = Path(os.environ.get("TROUPE_FAKE_SCRIPT", Path.home() / (cli + ".json")))
    script = json.loads(script_path.read_text())
    if probe_args == ["--version"]:
        record_probe(cli, script)
        print(script["version"])
        return 0
    status = script.get("logged_in", False)
    if cli == "claude" and probe_args == ["auth", "status"]:
        record_probe(cli, script)
        print(json.dumps({"loggedIn": status}))
        return 0 if status else 1
    if cli == "codex" and probe_args == ["login", "status"]:
        record_probe(cli, script)
        print("Logged in" if status else "Not logged in", file=sys.stderr)
        return 0 if status else 1
    if cli == "agy" and probe_args == ["models"]:
        record_probe(cli, script)
        print("model" if status else "not authenticated")
        return 0 if status else 1
    if "only_model" in script and options.model != script["only_model"]:
        script = {"steps": [{"wait_input": True}]}
    session = str(uuid4())
    transcript = transcript_path(cli, session)
    mode = os.environ.get("AGY_CLI_OSC7501") if cli == "agy" else None
    enabled = cli == "codex" or mode == "on" or (mode != "off" and probe())
    index, previous = 0, None
    if script.get("resume_transcript"):
        flag = "--resume" if cli == "claude" else "resume"
        session = rest[rest.index(flag) + 1]
        if cli == "claude":
            transcript = transcript_path(cli, session)
        else:
            transcript = next((Path.home() / ".codex/sessions").rglob(f"*-{session}.jsonl"))
        lines = transcript.read_text().splitlines()
        index, previous = len(lines), json.loads(lines[-1]).get("uuid")
    for step in script["steps"]:
        if "state" in step:
            if enabled:
                report(cli, step)
        elif "user" in step or "assistant" in step or "user_from_input" in step:
            role = "assistant" if "assistant" in step else "user"
            text = (Path.home() / step["user_from_input"]).read_text().rstrip("\n") if "user_from_input" in step else step[role]
            if "paste_id" in step:
                paste_id = step["paste_id"]
                text = f'\n\n<pasted_content id="{paste_id}">\n{text}\n</pasted_content id="{paste_id}">\n'
            record = message_record(cli, session, index, role, text, previous)
            transcript.parent.mkdir(parents=True, exist_ok=True)
            with transcript.open("a", encoding="utf-8") as output:
                print(json.dumps(record, ensure_ascii=False), file=output)
            previous = record.get("uuid")
            index += 1
        elif "record" in step or "raw" in step:
            if "record" in step:
                record = step["record"]
                if cli == "claude":
                    record = {"uuid": str(uuid4()), "sessionId": session, **record}
                line = json.dumps(record, ensure_ascii=False) + "\n"
            else:
                line = step["raw"]
            transcript.parent.mkdir(parents=True, exist_ok=True)
            with transcript.open("a", encoding="utf-8") as output:
                output.write(line)
        elif "hook" in step:
            event = step["hook"]
            call_hook(cli, event, options, session, transcript, step.get("fields", {}))
        elif "question" in step or "request_user_input" in step:
            question = step.get("question", step.get("request_user_input"))
            if isinstance(question, dict):
                options_list = question.get("options", [])
                question = question.get("question", question.get("title", ""))
            else:
                options_list = step.get("options", [])
            if step.get("collapsed"):
                print(f"\n? {question}\n", flush=True)
                for option in options_list:
                    print(f"  • {option}", flush=True)
                print("\nQueued follow-up inputs\n\n? 1 question\n  shift+← to answer", flush=True)
            else:
                print(f"\n? {question}\n", flush=True)
                for option in options_list:
                    print(f"  • {option}", flush=True)
                print("\n  enter submit   ^] skip   shift+→ main prompt", flush=True)
        elif "screen" in step:
            print("\x1b[2J\x1b[H" + step["screen"], end="", flush=True)
        elif "run" in step:
            subprocess.run(step["run"], check=True)
        elif "await_file" in step:
            path = Path.home() / step["await_file"]
            while not path.exists():
                time.sleep(.02)
        elif "capture_input" in step:
            text = sys.stdin.readline()
            while step.get("through") and step["through"] not in text:
                line = sys.stdin.readline()
                if not line:
                    break
                text += line
            if "capture_hex" in step:
                write_capture(step["capture_hex"], text.encode().hex())
            if "require_hex" in step:
                expected = bytes.fromhex(step["require_hex"])
                if expected not in text.encode():
                    raise ValueError(
                        f"input did not contain required key sequence {step['require_hex']}: {text.encode().hex()}"
                    )
            if "snapshot" in step:
                marker = step["snapshot"]["marker"]
                word = next((word for word in text.split() if marker in word), None)
                source = Path(word.lstrip("\"'([").rstrip(".,;:!?\"'()[]")) if word else None
                write_capture(step["snapshot"]["to"], source.read_text(errors="replace") if source and source.is_file() else "")
            write_capture(step["capture_input"], text)
            if step.get("clear_screen"):
                print("\x1b[2J\x1b[H", end="", flush=True)
            if "screen_after" in step:
                print(step["screen_after"], end="", flush=True)
        elif "capture_launch" in step:
            names = ["TROUPE_PANE", "TROUPE_SESSION", "TROUPE_LAUNCHED", "DISABLE_AUTOUPDATER",
                     "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD", "CLAUDECODE", "CODEX_THREAD_ID", "HERDR_LEAK", "ORCA_LEAK",
                     "AGY_CLI_OSC7501", "AGY_CLI_DISABLE_AUTO_UPDATE", "TROUPE_AGY_GLOBAL_HOOKS"]
            data = {"argv": sys.argv[1:], "cwd": os.getcwd(),
                    "env": {name: os.getenv(name) for name in names},
                    "hasToken": bool(os.getenv("TROUPE_TOKEN"))}
            if "env_matches" in step:
                data["envMatches"] = all(os.getenv(k) == v for k, v in step["env_matches"].items())
            if cli == "agy" and Path(".agents/AGENTS.md").is_file():
                data["instructions"] = Path(".agents/AGENTS.md").read_text()
            write_capture(step["capture_launch"], json.dumps(data))
        elif step.get("wait_input"):
            if not sys.stdin.readline():
                raise EOFError("script expected a line of terminal input")
        else:
            raise ValueError(f"unknown script step: {step}")
    return script.get("exit_code", 0)


if __name__ == "__main__":
    sys.exit(main())
