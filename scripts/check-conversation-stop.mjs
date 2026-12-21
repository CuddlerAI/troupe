import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const astGrep = fileURLToPath(import.meta.resolve("@ast-grep/cli/ast-grep"));
const manager = "crates/trp/src/control/manager_transcript.rs";
const assignment = `
  kind: assignment_expression
  has:
    field: left
    pattern: $SESSION.conversation_state
  all:
    - has:
        field: right
        any:
          - matches: stopped
          - kind: parenthesized_expression
            has:
              matches: stopped
              stopBy:
                not:
                  kind: parenthesized_expression
`;
const stopped = `
  stopped:
    any:
      - pattern: Stopped
      - kind: scoped_identifier
        has:
          field: name
          pattern: Stopped
`;
const rules = `
id: direct-stop
language: Rust
ignores: [${manager}]
utils: ${stopped}
rule: ${assignment}
---
id: direct-stop-in-manager
language: Rust
files: [${manager}]
utils: ${stopped}
rule: ${assignment}
  not:
    inside:
      kind: function_item
      has:
        field: name
        pattern: stop_conversation
      inside:
        kind: source_file
      stopBy:
        kind: function_item
`;
const matches = JSON.parse(execFileSync(astGrep, ["scan", "--inline-rules", rules, "--json=compact", "crates"], { encoding: "utf8" }));
for (const match of matches) {
  console.error(`${match.file}:${match.range.start.line + 1} Do not set conversation_state to Stopped directly. Instead call manager_transcript::stop_conversation to clear reply_started_at and settle running commands.`);
  process.exitCode = 1;
}
