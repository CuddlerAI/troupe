# Backend test fixtures

Fixtures default to `/tmp` as configured in `fixture-paths.env`. Set `TP_HC_FIXTURE_ROOT` to a short absolute path such as `/dev/shm/tp-check` to override it. An empty value uses the default. Startup creates missing parent directories and checks the Unix socket path length for hc holders. Use the same root for tests and leak checks. A memory-backed mount must allow execution of generated scripts.

`make check-ci` uses a fresh short directory on `/dev/shm` when the mount supports writes, script execution and Unix socket binding and has at least 4 GiB free. Otherwise it uses `/tmp`. Rust and client hc tests share a run manifest. Success, failure and cancellation all trigger an audit followed by cleanup of the run's private directory. After a forced stop, CI's `always()` step verifies the recorded directory path, device number and inode before auditing and cleaning against the same manifest. A nonempty caller-provided root is preserved. Run `make check-python` for scheduling, cancellation and leak-check regressions.

On Linux, install the hc version in the repository's `HC_VERSION`, procps for `pgrep` and Python 3.11 for the fake CLI's standard-library Codex TOML parser. Run `make check` at the repository root for the full suite or `cargo test -p troupe-testkit` for fixtures alone.

## Rust tests

Call `HcSession::start()?` once per test. `session.command(program)` sets an isolated environment with `session.root()` as both the working directory and HOME. Use `session.hc()` to inspect hc. For cross-Machine checks, start a second fixture, hold the return value of `local.add_remote("worker", &remote)?` and run local hc commands with `--on worker`. Dropping the handle disconnects the remote. `session.close()?` reports cleanup errors. Failed assertions also trigger cleanup.

Fixture hc clients connect to a running private socket. Status queries fail if the core exits. Use `HcSession::start()` to create a fresh session. Each fixture has an independent Linux subreaper. If the core crashes or a holder hangs, the subreaper uses kernel-reported child PIDs to terminate and reap its own process tree.

Fixtures set both `HC_SESSION` and `TROUPE_HC_SESSION` so the control plane and hc clients share the fixture socket. If a test process or process group is killed, the subreaper in a separate process group detects the closed pipe, reaps children by PID and removes the directory.

## Leak checks

`make check` prints counts of `herdr-core serve` processes before and after tests. The run records each fixture root in a private manifest and sets child `HOME` and `TMPDIR` to that root. A remaining directory or a process owned by the current user with HOME pointing there fails the check. The report includes directory, PID, working directory, session, fixture creator, original `core.pid`, current parent PID, UTC start time and arguments. Matching by HOME also finds processes that escaped the subreaper. Processes with unreadable `/proc/<pid>/environ` are skipped and counted.

To repeat the audit run `TP_HC_FIXTURE_MANIFEST=<manifest-directory> python3.11 scripts/check-hc-leaks.py` or pass `--manifest <manifest-directory>`. An unspecified, missing or unreadable manifest fails the audit. Use `--count-only` for process counts alone.

If the subreaper itself was killed, read `core.pid` in your own fixture directory (see `fixture-paths.env` for the root and prefix). Verify `/proc/<pid>/exe`, `cwd`, HOME and HC_SESSION against your fixture before stopping that PID and removing its directory, including state and socket. Stop a corresponding `hc-shutdown-*.service` only after confirming it belongs to your fixture and its ExecStart is `/bin/sh -c :`.

## Other tests and probes

Run isolated non-Rust tests, verification scripts, review reproductions and ad hoc probes with `cargo run --locked -q -p troupe-testkit --bin with-hc -- [--remote name]... program [args]...`. Each `--remote` launches another session and registers it under the supplied name. The default creator includes the program name. Use `TP_HC_FIXTURE_CREATOR` to identify a test group sharing the fixture.

Before starting a control plane in a script launched by `with-hc`, run `export TROUPE_DATA_DIR="$HOME/data" TROUPE_CONFIG_DIR="$HOME/config/troupe"`.

`with-hc` runs the program in the fixture environment, preserves the caller's working directory, cleans up on exit and returns the program's exit code. `TP_HC_CORE_PID` identifies the local core. `TP_HC_REMOTES` contains a JSON array with `name`, `session`, `pid` and `socket` for each remote. See the repository `Makefile` for client terminal tests and benchmarks.

## Fake CLIs

Write a scenario to `claude.json`, `codex.json` or `agy.json` under the fixture HOME or set `TROUPE_FAKE_SCRIPT` at launch. The fixture places the three matching executables first on PATH. This scenario pauses for permission. Inspect the child record with `hc get` and advance with `hc keys <address> enter`.

```json
{
  "steps": [
    {"hook": "SessionStart"},
    {"user": "Run checks"},
    {"state": "working"},
    {"state": "blocked", "kind": "permission", "id": "worker", "msg": "Continue?"},
    {"wait_input": true},
    {"state": "clear", "id": "worker"},
    {"assistant": "Check passed"},
    {"state": "done"}
  ],
  "exit_code": 0
}
```

Claude and agy send an OSC 7501 probe and wait for the hc capability reply before reporting status. Codex can report immediately. Add `wait_input` before exit to observe the final status because hc clears state on exit.

A `hook` step reads Claude's `--settings` file, Codex's `-c hooks.<event>=…` or agy's `.agents/hooks.json` and sends the sample to the configured command's stdin. A configured `timeout` skips the hook on expiry and continues the scenario. In `{"hook": "Stop", "fields": {"last_assistant_message": "…"}}`, fields replace matching keys or add missing ones. `fakes/hooks/` contains one interactive recording per CLI and event. Claude StopFailure uses the example from the Claude Code hooks documentation. Paths and session IDs are filled at runtime. User input, commands and replies have been replaced.

Conversation steps append Claude messages, Codex rollouts or agy steps to the hook-reported path, one line at a time. agy wraps input in `<USER_REQUEST>` followed by `<ADDITIONAL_METADATA>`. Use `{"record": {…}}` for tool calls, results, thinking and compaction. Claude fills in a missing `uuid` and supplies the current `sessionId`. Codex and agy write the object unchanged. `{"raw": "…"}` appends text without adding a newline to simulate a partial write.

With `{"capture_input": "input", "snapshot": {"marker": "/handoff-", "to": "snap"}}` the same process reads the first word containing the marker, strips trailing sentence punctuation while preserving extensions such as `.md` and copies that file to `to` under HOME before recording the input. A missing source produces an empty snapshot. This verifies that the file was ready at delivery. OSC fields, hooks and transcript formats follow interactive CLI recordings. See `tests/fixture.rs` for complete arguments and assertions.
