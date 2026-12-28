"""Alter only the two timing boundaries in the doc acceptance tests."""
import asyncio
import base64
import json
import os
from pathlib import Path
import sys
import time

source, target, mode = sys.argv[1:4]
trace = Path(source + ".trace")
conflicts = 0
terminal_runs = 0
killed_terminal = None
race_done = None
stop_listed = None
role_terminals = set()


def replace_text(path, text):
    partial = path.with_name(f"{path.name}.{os.getpid()}.partial")
    partial.write_text(text)
    os.replace(partial, path)


async def wait_for_release(suffix=".release"):
    release = trace.with_suffix(suffix)
    while not release.exists():
        await asyncio.sleep(.005)


def manager_step(method, params, argv):
    if method == "file.write" and params["path"].endswith(("/manager/role.md", "/manager/settings.json")):
        return Path(params["path"]).name
    if method == "machine.exec" and len(argv) > 1 and argv[0] == "trp" and argv[1] in ("agy-config", "agy-register", "claude-trust"):
        return argv[1]
    if method == "terminal.run":
        return method


async def handle(reader, writer):
    global conflicts, terminal_runs, killed_terminal, race_done, stop_listed
    status_watch = False
    is_killer = False
    cancelled_launch = False
    rejected_input = None
    checked_auth = None
    upstream, core = await asyncio.open_unix_connection(target, limit=2**22)
    try:
        while request := await reader.readline():
            rpc = json.loads(request)
            method, params = rpc["method"], rpc["params"]
            if mode == "disconnect-first-project-kill" and method in ("terminal.kill", "terminal.rm"):
                arm = trace.with_suffix(".arm")
                if arm.exists() and params["terminal"] in arm.read_text().splitlines():
                    disconnect = method == "terminal.kill" and not trace.exists()
                    with trace.open("a") as events:
                        print(method, params["terminal"], file=events)
                    if disconnect:
                        return
            argv = params.get("argv", [])
            if argv[:2] == ["sh", "-c"] and argv[3:5] == ["sh", "trp"]:
                argv = argv[4:]
            if mode == "trace-results" and method in ("machine.exec", "file.write"):
                paths = argv if method == "machine.exec" else [params["path"]]
                if any("panes/rd/" in arg for arg in paths):
                    with trace.open("a") as events:
                        print(method, params.get("on") or "local", paths[0], file=events)
            if mode == "hold-notice-receipt" and method == "machine.exec" and argv[1:2] == ["send-manager-notice"]:
                params["env"].setdefault("TROUPE_HC_SESSION", "tp-stale-notice")
                params["env"].setdefault("HC_SESSION", "tp-stale-core")
                request = json.dumps(rpc).encode() + b"\n"
            if method == "doc.get" and params.get("name") == "trp.health":
                status_watch = True
            if mode in ("checking-screen-read", "checking-screen-race") and method == "terminal.read" and not trace.with_suffix(".read-ok").exists():
                replace_text(trace.with_suffix(".read-failed"), params["terminal"])
                error = dict(code=-32000, message="unavailable", data=dict(kind="unavailable"))
                writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                await writer.drain()
                continue
            if mode == "checking-screen-race" and method == "terminal.list" and set(params.get("labels", {})) == {"troupe-pane"} and killed_terminal:
                if stop_listed is not None:
                    stop_listed.set()
                await asyncio.sleep(.5)
            if mode == "checking-screen-race" and method == "terminal.kill":
                is_killer = True
                core.write(request)
                await core.drain()
                response = await upstream.readline()
                if not response:
                    return
                killed_terminal = params["terminal"]
                if race_done is None:
                    race_done = asyncio.Event()
                if stop_listed is None:
                    stop_listed = asyncio.Event()
                race_done.clear()
                stop_listed.clear()
                try:
                    await asyncio.wait_for(race_done.wait(), timeout=3.5)
                except asyncio.TimeoutError:
                    pass
                writer.write(response)
                await writer.drain()
                continue
            attachment_part = method == "file.write" and ".upload/" in params.get("path", "")
            if mode == "fail-attachment-part" and attachment_part and params["path"].endswith("/1"):
                replace_text(trace, params["path"])
                error = dict(code=-32000, message="file.write failed", data=dict(kind="unavailable"))
                writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                await writer.drain()
                continue
            if mode == "hold-queue-attachment-cleanup" and method == "machine.exec":
                arm = trace.with_suffix(".arm")
                if arm.exists() and set(arm.read_text().splitlines()).intersection(argv):
                    replace_text(trace, "cleanup pending")
                    await wait_for_release()
            if mode == "hold-attachment-part" and attachment_part and trace.with_suffix(".arm").exists() and not trace.exists():
                replace_text(trace, params["path"])
                await wait_for_release()
            if mode == "hold-session-directory" and method == "machine.exec" and argv[:2] == ["sh", "-c"]:
                if "/troupe/runs/" in argv[2] and "mkdir -p" in argv[2] and not trace.exists():
                    replace_text(trace, params.get("on") or "local")
                    await wait_for_release()
            hold_request = hold_reply = False
            if mode.startswith("cancelled-"):
                step = manager_step(method, params, argv)
                if step and trace.exists():
                    with trace.with_suffix(".late").open("a") as late:
                        print(step, file=late)
                elif (mode, step) in (("cancelled-claude-settings", "settings.json"), ("cancelled-agy-role", "role.md")):
                    cancelled_launch = hold_request = True
                    replace_text(trace, step)
                    await asyncio.wait_for(wait_for_release(), timeout=15)
                elif (mode, step) in (("cancelled-claude-role", "role.md"), ("cancelled-agy-config", "agy-config")):
                    cancelled_launch = hold_reply = True
            if mode == "hold-manager-start" and method == "terminal.run" and not trace.exists():
                replace_text(trace, params["labels"]["troupe-session"])
                await asyncio.wait_for(wait_for_release(), timeout=15)
                if trace.with_suffix(".reject").exists():
                    error = dict(code=-32000, message="Manager launch rejected", data=dict(kind="unavailable"))
                    writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                    await writer.drain()
                    continue
            remote_mount = False
            if mode == "hold-remote-start" and method == "machine.exec" and params.get("on"):
                if argv[:3] == ["trp", "repository-sync", "session-checkout"]:
                    replace_text(trace.with_suffix(".checkout"), argv[4])
                    await asyncio.wait_for(wait_for_release(".checkout-release"), timeout=25)
                if argv[:2] == ["sh", "-c"] and "mount=$1 cli=$2" in argv[2] and argv[4].endswith("/manager/troupe"):
                    remote_mount = True
                    replace_text(trace.with_suffix(".mount"), argv[4])
                    await asyncio.wait_for(wait_for_release(), timeout=15)
            if mode == "hold-manager-probe" and trace.with_suffix(".arm").exists():
                if argv[:2] == ["test", "-f"] and argv[-1].endswith("/task.md"):
                    replace_text(trace, argv[-1])
                if argv[:2] == ["trp", "probe-directory"] and not trace.with_suffix(".release").exists():
                    if not trace.exists():
                        replace_text(trace, argv[2])
                    await wait_for_release()
                    return
            if mode == "trace-manager-start" and method == "machine.exec":
                with trace.open("a") as events:
                    if argv[:2] == ["sh", "-c"]:
                        if "base=$1 upload=$2" in argv[2]:
                            print("apply", file=events)
                        if "mount=$1 cli=$2" in argv[2]:
                            print("mount", file=events)
                    elif argv[:1] == ["trp"] and argv[1] in ("agy-config", "agy-prepare"):
                        print(argv[1], argv[-1], file=events)
                    elif argv[:2] in (["test", "-f"], ["trp", "archive-files"]) and argv[-1].endswith("/task.md"):
                        print("task", file=events)
                    elif argv[:2] == ["mkdir", "-p"] and argv[-1].endswith("/manager/troupe"):
                        print("mkdir", file=events)
            if mode == "hold-role-preparation" and method == "machine.exec" and argv[:2] == ["trp", "check-reviewer-directory"]:
                replace_text(trace.with_suffix(".preparing"), "preparing")
                await wait_for_release()
            if mode == "hold-role-skill-upload" and method == "file.write" and params.get("on") and "/uploads/skills." in params.get("path", ""):
                replace_text(trace, params["path"])
                await wait_for_release()
            if mode == "hold-role-skill-mount" and method == "machine.exec" and params.get("on") and argv[5:6] == ["claude"] and "/panes/" in argv[4]:
                replace_text(trace, argv[4])
                await wait_for_release()
            if mode == "fail-first-input" and method == "machine.exec" and trace.with_suffix(".arm").exists():
                if argv[:2] == ["test", "-f"] and argv[-1].endswith("/task.md"):
                    replace_text(trace.with_suffix(".preparing"), argv[-1])
                    await wait_for_release()
            if mode == "hold-exit-screen" and method == "terminal.read" and params.get("source") == "screen" and trace.with_suffix(".arm").exists():
                replace_text(trace, params["terminal"])
                await wait_for_release()
            if mode == "missing-during-cleanup" and method == "terminal.list" and params.get("labels", {}).get("troupe-pane") and trace.with_suffix(".stop").exists():
                await wait_for_release()
            if method == "terminal.kill" and ((mode == "hold-first-stop" and not trace.exists()) or mode in ("fail-first-input", "missing-during-cleanup")):
                if mode == "hold-first-stop":
                    replace_text(trace, "stop acknowledged while process stays live")
                else:
                    replace_text(trace.with_suffix(".stop"), params["terminal"])
                writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], result={})).encode() + b"\n")
                await writer.drain()
                continue
            if mode == "slow-stop" and method == "terminal.kill":
                replace_text(trace, "stop held")
                await asyncio.sleep(3)
            if mode == "slow-get-armed" and method == "terminal.get" and trace.with_suffix(".arm").exists():
                await asyncio.sleep(2)
            held_run = mode == "late-role-run" and method == "terminal.run" and "troupe-pane" in params.get("labels", {})
            if held_run:
                replace_text(trace.with_suffix(".pending"), "run requested")
                await wait_for_release()
                end = time.monotonic() + 1
                while not trace.with_suffix(".scanned").exists() and time.monotonic() < end:
                    await asyncio.sleep(.01)
            if mode == "hold-attachment-send-check" and method == "terminal.get" and trace.with_suffix(".arm").exists():
                replace_text(trace, "held before attachment claim")
                await wait_for_release()
            if mode == "uncertain-attachment-send" and method == "terminal.send":
                writer.close()
                return
            if mode == "hold-role-send" and method == "terminal.send" and trace.with_suffix(".arm").exists() and not trace.exists():
                replace_text(trace, params["terminal"])
                await asyncio.wait_for(wait_for_release(), timeout=45)
            if mode == "retry-input" and method in ("terminal.send", "terminal.get"):
                arm = trace.with_suffix(".arm")
                if method == "terminal.get" and rejected_input:
                    if trace.with_suffix(".checked").exists():
                        replace_text(trace.with_suffix(".polled-again"), params["terminal"])
                    replace_text(trace.with_suffix(".checked"), params["terminal"])
                    if trace.with_suffix(".hold").exists():
                        await asyncio.wait_for(wait_for_release(), timeout=10)
                if method == "terminal.send" and arm.exists():
                    if rejected_input:
                        replace_text(trace.with_suffix(".retried"), params["terminal"])
                    if not trace.with_suffix(".release").exists():
                        kind = arm.read_text()
                        rejected_input = params["terminal"]
                        replace_text(trace, rejected_input)
                        if kind == "blocked":
                            with trace.with_suffix(".refusals").open("a") as refusals:
                                print(rejected_input, file=refusals)
                        error = dict(code=-32000, message=kind, data=dict(kind=kind))
                        if kind == "unsettled":
                            error["message"] = f"{rejected_input} is still starting: its output has not settled"
                            error["data"] = dict(kind="unavailable", hint="nothing was typed; retry after startup")
                        writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                        await writer.drain()
                        continue
            if mode == "hold-manager-handoff":
                if method == "file.write" and "/handoff-manager-" in params["path"]:
                    replace_text(trace, params["path"])
                    await asyncio.wait_for(wait_for_release(), timeout=10)
                if method == "terminal.send" and "Manager" in params.get("text", ""):
                    replace_text(trace.with_suffix(".sending"), params["terminal"])
                    await asyncio.wait_for(wait_for_release(".send-ok"), timeout=10)
            if method == "terminal.send" and (
                (mode == "reject-first-send" and not trace.exists())
                or (mode == "hold-manager-handoff" and trace.with_suffix(".reject").exists())
            ):
                replace_text(trace, params["terminal"])
                error = dict(code=-32000, message="terminal blocked", data=dict(kind="blocked"))
                writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                await writer.drain()
                continue
            if mode == "relocate-start" and method == "terminal.run" and params.get("on"):
                replace_text(trace.with_suffix(".rejected"), params["labels"]["troupe-session"])
                error = dict(code=-32000, message="Manager launch rejected", data=dict(kind="unavailable"))
                writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                await writer.drain()
                continue
            if (mode == "reject-switch-stop" and method == "terminal.kill" and not trace.with_suffix(".release").exists()) or (
                mode == "reject-switch-route" and method == "server.status" and trace.with_suffix(".arm").exists()
            ):
                error = dict(code=-32000, message="switch rejected", data=dict(kind="unavailable"))
                writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                await writer.drain()
                continue
            if mode == "reject-role-run" and method == "terminal.run" and "troupe-pane" in params.get("labels", {}):
                error = dict(code=-32000, message="role launch rejected", data=dict(kind="unavailable"))
                writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                await writer.drain()
                continue
            if mode == "slow-relaunch" and method == "terminal.run":
                terminal_runs += 1
                if terminal_runs >= 2:
                    await asyncio.sleep(6)
            if mode == "silent-status" and method == "server.status":
                await wait_for_release()
            if mode == "slow-status" and method == "server.status":
                await asyncio.sleep(6)
            if mode == "lost-prepare-status" and method == "terminal.get" and not trace.exists():
                replace_text(trace, "one status query unavailable")
                error = dict(code=-32000, message="unavailable", data=dict(kind="unavailable"))
                writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                await writer.drain()
                continue
            if mode == "hold-subscribe" and method == "events.subscribe":
                replace_text(trace, "subscription paused")
                await wait_for_release()
            if mode == "slow-body" and method == "machine.exec":
                await asyncio.sleep(2.8)
            if mode == "conflicts" and method == "doc.set" and conflicts < 3:
                conflicts += 1
                await asyncio.sleep(.16)
                error = dict(code=-32000, message="conflict", data=dict(kind="conflict"))
                writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                await writer.drain()
                continue
            if mode == "early" and method == "events.subscribe":
                name = params["docs"][0]
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline:
                    probe = dict(jsonrpc="2.0", id=99, method="doc.get", params=dict(name=name))
                    core.write(json.dumps(probe).encode() + b"\n")
                    await core.drain()
                    if json.loads(await upstream.readline())["result"]["version"] > 0:
                        replace_text(trace, "reply preceded subscription")
                        break
                    await asyncio.sleep(.005)
            if (
                mode == "hold-role-status-subscribe"
                and status_watch
                and method == "events.subscribe"
                and params.get("terminal") in role_terminals
                and not trace.with_suffix(".release").exists()
            ):
                replace_text(trace, params["terminal"])
                error = dict(code=-32000, message="unavailable", data=dict(kind="unavailable"))
                writer.write(json.dumps(dict(jsonrpc="2.0", id=rpc["id"], error=error)).encode() + b"\n")
                await writer.drain()
                continue
            wait_at_timeout = (mode == "model-wait-timeout" and method == "terminal.wait"
                               and params.get("output") and not trace.exists())
            if wait_at_timeout:
                params["timeout"] = .01
                request = json.dumps(rpc).encode() + b"\n"
            core.write(request)
            await core.drain()
            response = await upstream.readline()
            if wait_at_timeout and json.loads(response)["result"]["reason"] == "timeout":
                replace_text(trace, "between model waits")
                await wait_for_release()
            if not response:
                return
            if (mode == "relocate-start" and method == "machine.exec" and argv[:2] == ["sh", "-c"]
                    and "/troupe/runs/" in argv[2] and "mkdir -p" in argv[2]):
                remote = params.get("on")
                gate = trace.with_suffix(".target") if remote else trace
                if not gate.exists():
                    replace_text(gate, remote or "local")
                    await asyncio.wait_for(wait_for_release(".target-release" if remote else ".release"), timeout=10)
            if (mode == "hold-first-custom" and method == "machine.exec"
                    and argv[:2] == ["trp", "project-collect"] and argv[3:4] == ["--custom"]
                    and not trace.exists()):
                replace_text(trace, "custom collection response held")
                if await reader.read(1) == b"":
                    replace_text(trace.with_suffix(".cancelled"), "cancelled")
                return
            if mode == "draft-inventory" and method == "terminal.list" and "troupe-session" in params.get("labels", {}) and trace.exists():
                reply = json.loads(response)
                reply["result"]["machines"] = json.loads(trace.read_text())
                response = json.dumps(reply).encode() + b"\n"
            if mode == "late-role-run" and method == "terminal.list" and set(params.get("labels", {})) == {"troupe-pane"}:
                replace_text(trace.with_suffix(".scanned"), "cleanup listed terminals")
            if mode == "hold-manager-start" and method == "terminal.run":
                replace_text(trace.with_suffix(".launched"), json.loads(response)["result"]["address"])
            if mode == "hold-manager-start" and method == "terminal.get":
                reply = json.loads(response)
                row = reply.get("result", {})
                if (row.get("status") or {}).get("kind") == "auth":
                    if trace.with_suffix(".hold-auth").exists():
                        await asyncio.wait_for(wait_for_release(".auth-release"), timeout=8)
                    if trace.with_suffix(".race").exists() and not trace.with_suffix(".blocked").exists():
                        row["status"] = {"state": "idle"}
                        response = json.dumps(reply).encode() + b"\n"
                    else:
                        checked_auth = params["terminal"]
            if mode == "hold-manager-start" and method == "terminal.send":
                if checked_auth:
                    replace_text(trace.with_suffix(".retried"), params["terminal"])
                if json.loads(response).get("error", {}).get("data", {}).get("kind") == "blocked":
                    checked_auth = params["terminal"]
                    replace_text(trace.with_suffix(".blocked"), params["terminal"])
                    race = trace.with_suffix(".race")
                    if race.exists() and race.read_text() == "clear":
                        await asyncio.wait_for(wait_for_release(".idle"), timeout=8)
            if hold_request or hold_reply:
                result = json.loads(response)["result"]
                if step == "agy-config":
                    assert result["code"] == 0
            if hold_reply:
                replace_text(trace, step)
                await asyncio.wait_for(wait_for_release(), timeout=15)
            if (mode == "cancelled-claude-role" and method == "machine.exec" and argv[:3] == ["rm", "-rf", "--"]
                    and "/troupe/runs/" in argv[3] and not trace.with_suffix(".removed").exists()):
                assert json.loads(response)["result"]["code"] == 0
                replace_text(trace.with_suffix(".removed"), argv[3])
                await asyncio.wait_for(wait_for_release(".commit"), timeout=4)
            if remote_mount:
                replace_text(trace.with_suffix(".mounted"), argv[4])
            if mode == "hold-manager-reply" and method == "terminal.run":
                replace_text(trace, json.loads(response)["result"]["address"])
                await asyncio.wait_for(reader.read(1), timeout=15)
                return
            if mode == "hold-manager-start" and method == "terminal.kill":
                replace_text(trace.with_suffix(".killed"), params["terminal"])
            if held_run:
                replace_text(trace, json.loads(response)["result"]["address"])
            if mode == "late-codex-trust" and method == "machine.exec" and argv[:2] == ["trp", "codex-prepare"]:
                entry = json.loads(base64.b64decode(json.loads(response)["result"]["stdout"]))
                if entry["owned"]:
                    replace_text(trace, entry["path"])
                    await wait_for_release()
            if mode == "hold-notice-receipt" and method == "terminal.send" and params.get("text", "").startswith("<hc>"):
                replace_text(trace, params["terminal"])
                await wait_for_release()
            if mode == "lose-role-run-reply" and method == "terminal.run" and "troupe-pane" in params.get("labels", {}) and not trace.exists():
                terminal = json.loads(response)["result"]["address"]
                replace_text(trace, terminal)
                response = json.dumps(dict(jsonrpc="2.0", id=rpc["id"],
                    error=dict(code=-32000, message="unavailable", data=dict(kind="unavailable")))).encode() + b"\n"
            if ((mode in ("fail-first-input", "missing-during-cleanup") and method == "terminal.send")
                or (mode == "lose-first-answer-ack" and method == "terminal.keys")) and not trace.exists():
                replace_text(trace, params["terminal"])
                response = json.dumps(dict(jsonrpc="2.0", id=rpc["id"],
                    error=dict(code=-32000, message="unavailable", data=dict(kind="unavailable")))).encode() + b"\n"
            if mode == "observe-unsettled-input" and method == "terminal.send":
                error = json.loads(response).get("error", {})
                if error.get("data", {}).get("hint", "").startswith("nothing was typed;"):
                    replace_text(trace, params["terminal"])
            if (mode, method) in (("hold-input-ack", "terminal.send"), ("hold-answer-ack", "terminal.keys")):
                replace_text(trace, params["terminal"])
                await wait_for_release()
            if mode == "hold-launch-get" and method == "terminal.get":
                row = json.loads(response).get("result", {})
                if row.get("state") == "live" and "troupe-pane" in row.get("labels", {}):
                    replace_text(trace, row["address"])
                    await wait_for_release()
            released_finished_launch = None
            if mode == "hold-finished-launch-get" and not status_watch and method == "terminal.get" and not trace.exists():
                row = json.loads(response).get("result", {})
                if row.get("state") == "finished" and "troupe-pane" in row.get("labels", {}):
                    replace_text(trace, row["address"])
                    await wait_for_release()
                    released_finished_launch = row["address"]
            if mode == "ordered-crash-exits" and method == "terminal.get":
                row = json.loads(response).get("result", {})
                if row.get("state") == "finished" and "troupe-pane" in row.get("labels", {}):
                    consumed = trace.with_suffix(".consumed")
                    while not consumed.exists():
                        await asyncio.sleep(.005)
            if mode == "unavailable" and method == "doc.set" and params["name"].endswith(".r"):
                assert "result" in json.loads(response)
                if not trace.exists():
                    replace_text(trace, "lost acknowledgement")
                    response = json.dumps(dict(jsonrpc="2.0", id=rpc["id"],
                        error=dict(code=-32000, message="unavailable", data=dict(kind="unavailable")))).encode() + b"\n"
            if mode == "trace-results" and method == "machine.exec":
                truncate = trace.with_suffix(".truncate")
                if truncate.exists() and truncate.read_text() in argv:
                    answer = json.loads(response)
                    answer["result"]["truncated"] = True
                    response = json.dumps(answer).encode() + b"\n"
            if mode == "truncated-once" and method == "machine.exec" and argv[:2] == ["trp", "transcript"] and not trace.exists():
                answer = json.loads(response)
                stdout = base64.b64decode(answer["result"]["stdout"])
                answer["result"]["stdout"] = base64.b64encode(stdout[:len(stdout) // 2]).decode()
                answer["result"]["truncated"] = True
                response = json.dumps(answer).encode() + b"\n"
                replace_text(trace, "one transcript read truncated")
            if mode == "delay-stop-event" and method == "terminal.get":
                row = json.loads(response).get("result", {})
                if row.get("state") == "live" and "troupe-pane" in row.get("labels", {}):
                    replace_text(trace, row["address"])
            if mode == "slow-run" and method == "terminal.run":
                await wait_for_release()
                replace_text(trace, "SessionStart handled before terminal.run reply")
            if mode == "hold-role-status-subscribe" and method == "terminal.run" and "troupe-pane" in params.get("labels", {}):
                address = json.loads(response).get("result", {}).get("address")
                if address:
                    role_terminals.add(address)
            if mode == "hold-role-run" and method == "terminal.run" and "troupe-pane" in params.get("labels", {}):
                replace_text(trace, json.loads(response)["result"]["address"])
                await wait_for_release()
            if mode == "slow-role-run" and method == "terminal.run" and "troupe-pane" in params.get("labels", {}):
                await wait_for_release()
                replace_text(trace, "SessionStart handled before role terminal.run reply")
            if mode == "observe-finished-replay" and method == "events.subscribe" and status_watch:
                snapshot = json.loads(response)
                for row in snapshot.get("result", {}).get("terminals", []):
                    if row.get("state") != "finished" or "troupe-pane" not in row["labels"]:
                        continue
                    ended = dict(jsonrpc="2.0", method="event", params=dict(type="finished", data=row.copy()))
                    row.update(state="live", reported=True, status=dict(state="idle"), records=[])
                    writer.write(json.dumps(snapshot).encode() + b"\n" + json.dumps(ended).encode() + b"\n")
                    await writer.drain()
                    await reader.read()
                    replace_text(trace, row["address"])
                    return
            writer.write(response)
            await writer.drain()
            if hold_request or hold_reply:
                replace_text(trace.with_suffix(".replied"), step)
            if released_finished_launch is not None:
                replace_text(trace.with_suffix(".released"), released_finished_launch)
            if mode == "checking-screen-race" and method == "terminal.get" and not status_watch and not is_killer and killed_terminal and params.get("terminal") == killed_terminal:
                if json.loads(response).get("result", {}).get("state") == "finished":
                    replace_text(trace, killed_terminal)
                    if stop_listed is not None:
                        try:
                            await asyncio.wait_for(stop_listed.wait(), timeout=.15)
                        except asyncio.TimeoutError:
                            pass
                    if race_done is not None:
                        race_done.set()
            if mode == "trace-screen-reads" and method == "terminal.read" and params.get("source") == "screen":
                with trace.open("a") as out:
                    out.write(params["terminal"] + "\n")
            if mode == "missing-during-cleanup" and status_watch and method == "terminal.get":
                if json.loads(response).get("error", {}).get("data", {}).get("kind") == "not_found":
                    await reader.read()
                    replace_text(trace.with_suffix(".missing"), params["terminal"])
                    return
            if method == "events.subscribe":
                observe_exit = status_watch and mode in ("hold-exit-screen", "hold-input-ack", "hold-role-send", "hold-launch-get", "ordered-crash-exits", "checking-screen-read")
                if observe_exit:
                    rows = json.loads(response).get("result", {}).get("terminals", [])
                    for row in rows:
                        if row.get("state") == "finished" and "troupe-pane" in row["labels"]:
                            await reader.read()
                            replace_text(trace.with_suffix(".consumed"), row["address"])
                            return
                while line := await upstream.readline():
                    if mode == "delay-stop-event" and trace.exists() and params.get("terminal") == trace.read_text():
                        await asyncio.sleep(1.5)
                    if mode == "ordered-crash-exits" and status_watch and trace.with_suffix(".consumed").exists() and json.loads(line).get("params", {}).get("type") == "finished":
                        await wait_for_release()
                    writer.write(line)
                    await writer.drain()
                    if observe_exit:
                        if json.loads(line).get("params", {}).get("type") == "finished":
                            await reader.read()
                            replace_text(trace.with_suffix(".consumed"), params["terminal"])
                            return
                return
    finally:
        if checked_auth:
            replace_text(trace.with_suffix(".auth-checked"), checked_auth)
        if rejected_input:
            replace_text(trace.with_suffix(".closed"), rejected_input)
        if cancelled_launch:
            replace_text(trace.with_suffix(".finished"), "closed")
        core.close()
        writer.close()


async def main():
    server = await asyncio.start_unix_server(handle, source, limit=2**22)
    async with server:
        await server.serve_forever()


asyncio.run(main())
