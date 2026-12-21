const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const path = require("node:path");
const test = require("node:test");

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
