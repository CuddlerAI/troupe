# CLI recordings

| Sample | Source | Behavior preserved |
| --- | --- | --- |
| `claude/permission-request.json`, `codex/stop.json`, `agy/pre-tool-use.json` | First stdin record for each event in interactive `hooks.jsonl` captures | Claude permission requests, Codex turn completion and agy camelCase tool calls |
| `codex/two-turns.jsonl`, `agy/wrapped-turns.jsonl` | Codex rollout ordinals 11, 14, 21 and 24 and agy steps 8–11 from two turns | Message order, content types and user request wrappers |
| `codex/parent-rollout.jsonl`, `codex/child-rollout.jsonl` | Local Manager and child rollout headers and two dispatches to the same agent. Timestamps shifted by a common offset | Shared session ID, distinct thread IDs, spawn and followup order, receipt shapes, activity durations and final reports |
| `claude/denied-before-execution.jsonl`, `claude/permission-screen.txt` | Transcript and approval screen for a denied Claude tool call | Rejection before execution and choices while awaiting approval |
| `claude/idle-screen.txt` | Claude waiting for input after startup | Ready input border, prompt and whitespace |
| `agy/orchestrator-screen.txt`, `codex/model-echo-screen.txt` | agy and Codex screens after successive model changes | Echoes from two switches, agy orchestrator model name and status bar |
| `*/probe-turn.json` | Local `make probe-cli PROBE_ARGS=--export` | Input line, SessionStart, Stop and a full exchange replayed by `cargo test -p trp --example probe_cli` |

Screen samples include the relevant lines. JSON excerpts preserve original field names, nesting and parser signals. Paths, identifiers, commands and conversation text have been replaced. The adjacent `codex_question/` and `codex_esc/` directories preserve question frame sequences and interruption records with English prompts.
