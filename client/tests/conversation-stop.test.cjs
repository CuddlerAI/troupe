const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const path = require("node:path");
const test = require("node:test");

const script = path.resolve(__dirname, "../../scripts/check-conversation-stop.mjs");

function check(t, files) {
  const cwd = mkdtempSync(path.join(tmpdir(), "troupe-conversation-stop-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const dir = path.join(cwd, "crates/trp/src/control");
  mkdirSync(dir, { recursive: true });
  for (const [name, source] of Object.entries(files)) {
    writeFileSync(path.join(dir, name), source);
  }
  return spawnSync(process.execPath, [script], { cwd, encoding: "utf8" });
}

test("only the module-level manager helper may assign Stopped", t => {
  const result = check(t, {
    "manager_transcript.rs": `fn stop_conversation() {
      if active { session.conversation_state = ConversationState::Stopped; }
      fn nested() { session.conversation_state = Stopped; }
    }
    fn shutdown() { store.session.conversation_state = crate::domain::ConversationState::Stopped; }
    mod tests {
      fn stop_conversation() { session.conversation_state = (ConversationState::Stopped); }
    }`,
    "archive.rs": `fn stop_conversation() {
      session.conversation_state =
        Stopped;
    }`,
  });
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /manager_transcript\.rs:3 /);
  assert.match(result.stderr, /manager_transcript\.rs:5 /);
  assert.match(result.stderr, /manager_transcript\.rs:7 /);
  assert.match(result.stderr, /archive\.rs:2 /);
  assert.doesNotMatch(result.stderr, /manager_transcript\.rs:2 /);
  assert.match(result.stderr, /call manager_transcript::stop_conversation/);
});

test("allows initial state, comparisons, other fields and calls to stop_conversation", t => {
  const result = check(t, {
    "manager_transcript.rs": "fn stop_conversation() { session.conversation_state = ConversationState::Stopped; }",
    "sessions.rs": `fn finish() {
      let session = Session { conversation_state: ConversationState::Stopped };
      let stopped = session.conversation_state == ConversationState::Stopped;
      session.other_state = Stopped;
      session.conversation_state = ConversationState::Ready;
      let message = "session.conversation_state = ConversationState::Stopped";
      manager_transcript::stop_conversation(tx, &mut session)?;
    }`,
  });
  assert.equal(result.status, 0, result.stderr);
});
