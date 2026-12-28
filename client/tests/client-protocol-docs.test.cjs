const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const path = require("node:path");
const test = require("node:test");

test("conversation protocol documents progress, timing, followups and full reports", () => {
  const doc = readFileSync(path.resolve(__dirname, "../../protocol/client.md"), "utf8");
  const row = kind => doc.split("\n").find(line => line.includes("| `" + kind + "` |")) ?? "";
  assert.match(row("progress"), /stepId/, "Describe the progress step and when it is emitted");
  assert.match(row("subagent"), /followup_task/, "Document how a followup is dispatched");
  assert.match(row("subagentResult"), /durationMs/, "Document optional subagent timing");
  assert.match(row("subagentResult"), /truncated` false/, "Document full reports separately from command output");
  assert.match(doc, /replyDurationMs/, "Document optional reply timing");
  assert.match(doc, /Working for.*Worked for/, "Document the transition when a formal reply arrives");
});

test("conversation protocol states how late hooks and interleaved tool results are ordered", () => {
  const doc = readFileSync(path.resolve(__dirname, "../../protocol/client.md"), "utf8");
  assert.match(doc, /per path.*sequence order/i, "Describe deferred Codex callbacks and their ordering");
  assert.match(doc, /interacted.*single completion/i, "Explain concurrent followups in a single agent run");
  assert.match(doc, /GENERIC.*tool call order/i, "Explain which agy tool receives each result");
  assert.match(doc, /permission card.*one summary/i, "Explain how a permission card affects elapsed time");
});

test("client protocol documentation covers each new method and event kind and preserves existing coverage", t => {
  const cwd = mkdtempSync(path.join(tmpdir(), "troupe-client-protocol-docs-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("GIT_")));
  env.CONTRACT_BASE = "integration";
  const git = (...args) => execFileSync("git", args, { cwd, env, encoding: "utf8" }).trim();
  mkdirSync(path.join(cwd, "protocol"));
  const writeDoc = text => writeFileSync(path.join(cwd, "protocol/client.md"), text);
  const writeApi = (names, kinds) => writeFileSync(path.join(cwd, "protocol/openrpc.json"), JSON.stringify({
    methods: names.map(name => ({ name })),
    components: { schemas: { Event: { oneOf: kinds.map(kind => ({ properties: { kind: { enum: [kind] } } })) } } },
  }));
  const check = (...missing) => {
    const script = path.resolve(__dirname, "../../scripts/check-client-protocol-docs.mjs");
    const result = spawnSync(process.execPath, [script], { cwd, env, encoding: "utf8" });
    assert.equal(result.status, missing.length ? 1 : 0, result.stderr);
    assert.deepEqual([...result.stderr.matchAll(/Missing (\S+) in/g)].map(match => match[1]).sort(), missing.sort());
  };
  const table = "| kind | Payload |\n|---|---|\n| domainChanged | Resource changed. |\n";
  const baseDoc = "`events.resume` Subscribe.\n\n" + table;
  const names = ["events.resume", "agent.prompt"];
  git("init", "-qb", "integration");
  writeDoc(baseDoc);
  writeApi(names, ["domainChanged"]);
  git("add", "protocol");
  assert.equal(git("branch", "--show-current"), "integration");
  git("-c", "user.name=test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "commit", "-qm", "base");
  check();
  delete env.CONTRACT_BASE;
  check();

  writeApi([...names, "board.read", "board.readChunk", "project.update", "session.delete"], ["domainChanged", "boardChanged"]);
  const operations = "create/get/list/update/delete methods for resources `project`.`session` Documented separately.";
  const otherTable = "\n| mode | Client action |\n|---|---|\n| boardChanged | Unrelated row. |\n";
  writeDoc(baseDoc + otherTable + operations);
  check("board.read", "board.readChunk", "session.delete", "boardChanged");
  git("update-ref", "refs/remotes/origin/main", "HEAD");
  check("board.read", "board.readChunk", "session.delete", "boardChanged");

  const boardDoc = "`board.read/readChunk` Read the board.\n`session.delete` Delete the Session.\n";
  const eventRow = "| boardChanged | Board watermark and summary. |\n";
  writeDoc(baseDoc + eventRow + otherTable + operations + "\n" + boardDoc);
  check();
  writeDoc(table + eventRow + operations + "\n" + boardDoc);
  check("events.resume");
});
