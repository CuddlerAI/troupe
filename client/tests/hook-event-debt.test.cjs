const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const script = path.resolve(__dirname, "../../scripts/check-hook-events.mjs");

function cleanEnv(extra = {}) {
  const env = Object.fromEntries(
    Object.entries(process.env).filter(([name]) => !name.startsWith("GIT_") && name !== "CONTRACT_BASE"),
  );
  return { ...env, ...extra };
}

function setupRepo(t, initialFiles) {
  const cwd = mkdtempSync(path.resolve(__dirname, "../../troupe-hook-event-debt-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const env = cleanEnv();
  const git = (...args) =>
    execFileSync(
      "git",
      ["-c", "user.name=test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", ...args],
      { cwd, env },
    );
  const write = (file, text) => {
    mkdirSync(path.dirname(path.join(cwd, file)), { recursive: true });
    writeFileSync(path.join(cwd, file), text);
  };
  const debt = map => write("scripts/hook-event-debt.json", JSON.stringify(map));
  const check = (expected, snippets = [], extraEnv = {}) => {
    const result = spawnSync(process.execPath, [script], {
      cwd,
      env: cleanEnv(extraEnv),
      encoding: "utf8",
    });
    assert.equal(result.status, expected, result.stderr);
    for (const snippet of snippets) {
      assert.ok(result.stderr.includes(snippet), `missing ${snippet} in:\n${result.stderr}`);
    }
    return result;
  };

  git("init", "-q", "-b", "feature");
  mkdirSync(path.join(cwd, "crates/trp/src/control"), { recursive: true });
  mkdirSync(path.join(cwd, "scripts"), { recursive: true });
  for (const [file, text] of Object.entries(initialFiles)) {
    write(file, text);
    git("add", file);
  }
  git("commit", "-qm", "base");
  git("update-ref", "refs/remotes/origin/main", "HEAD");
  return { cwd, git, write, debt, check };
}

const baseSource = [
  "fn existing(body: &Value) {",
  '    if body["hook_event_name"] != "StopFailure" {}',
  '    if body["hook_event_name"] == "SessionStart" || body["hookEventName"] == "SessionStart" {}',
  '    if matches!(body["hook_event_name"].as_str().or(body["hookEventName"].as_str()), Some("Stop")) {}',
  '    if crate::hook::event_name(body) == Some("SessionStart") {}',
  '    if body["hook_event_name"] == "Stop" {}',
  '    if !matches!(body["hook_event_name"].as_str(), Some("StopFailure" | "Stop")) {}',
  "}",
  "#[cfg(test)]",
  "mod tests {",
  "    fn ignored_in_tests(body: &Value) {",
  '        let _ = body["hook_event_name"] == "SessionStart";',
  "    }",
  "}",
  "",
].join("\n");

test("hook event check blocks direct cross-CLI hook_event_name reads and enforces monotonic debt", t => {
  const file = "crates/trp/src/control/sample.rs";
  const { cwd, git, write, debt, check } = setupRepo(t, { [file]: baseSource });
  debt({ [file]: 2 });
  check(0);

  const withExtra = baseSource.replace(
    "}\n#[cfg(test)]",
    '    if body["hook_event_name"] == "SessionStart" {}\n}\n#[cfg(test)]',
  );
  write(file, withExtra);
  check(1, [
    `${file}:8 Matching SessionStart directly via hook_event_name misses agy hookEventName. Use hook::event_name(body) or handle both hook_event_name and hookEventName`,
  ]);
  debt({ [file]: 3 });
  check(1, [`${file}  actual 3  debt 3  base limit 2`]);

  const paidDown = baseSource.replace('    if body["hook_event_name"] == "Stop" {}\n', "");
  write(file, paidDown);
  debt({ [file]: 2 });
  check(1, [`${file}  actual 1  debt 2  base limit 2`]);
  debt({ [file]: 1 });
  check(0);

  const fresh = "crates/trp/src/control/fresh.rs";
  write(fresh, 'fn f(body: &Value) { match body["hook_event_name"].as_str() { Some("PostToolUse") => {} _ => {} } }\n');
  check(1, [`${fresh}:1 Matching PostToolUse directly via hook_event_name`]);

  write(fresh, 'fn f(body: &Value) { if let Some("PreToolUse") = body["hook_event_name"].as_str() {} }\n');
  check(1, [`${fresh}:1 Matching PreToolUse directly via hook_event_name`]);

  write(fresh, 'fn f(body: &Value) { let ev = body.get("hook_event_name").and_then(Value::as_str); if ev == Some("SessionStart") {} }\n');
  check(1, [`${fresh}:1 Matching SessionStart directly via hook_event_name`]);

  write(fresh, 'fn f(body: &Value) { if body.pointer("/hook_event_name").and_then(Value::as_str) == Some("Stop") {} }\n');
  check(1, [`${fresh}:1 Matching Stop directly via hook_event_name`]);

  write(fresh, 'fn f(body: &Value) { if body["hook_event_name"] == "SessionStart" && body["hookEventName"] == "SessionStart" {} }\n');
  check(1, [`${fresh}:1 Matching SessionStart directly via hook_event_name`]);

  write(fresh, '#[cfg(feature = "my_test_flag")]\nfn f(body: &Value) { if body["hook_event_name"] == "Stop" {} }\n');
  check(1, [`${fresh}:2 Matching Stop directly via hook_event_name`]);

  write(fresh, 'fn f(body: &Value) { if body["hook_event_name"] != "Stop" && body["hookEventName"] != "Stop" {} }\n');
  check(0);

  write(
    fresh,
    'fn f(body: &Value) { if matches!(body["hook_event_name"].as_str(), Some("Stop")) || matches!(body["hookEventName"].as_str(), Some("Stop")) {} }\n',
  );
  check(0);

  write(
    fresh,
    'fn f(body: &Value) { if !matches!(body["hook_event_name"].as_str(), Some("Stop")) && !matches!(body["hookEventName"].as_str(), Some("Stop")) {} }\n',
  );
  check(0);

  write(fresh, 'fn f(body: &Value) { match body["hook_event_name"].as_str() { Some("SubagentStart") => { let _ = "SessionStart"; } _ => {} } }\n');
  check(0);
  rmSync(path.join(cwd, fresh));

  write(file, baseSource);
  debt({ [file]: 2 });
  const renamed = "crates/trp/src/control/renamed.rs";
  git("mv", file, renamed);
  check(1, [renamed]);
  debt({ [renamed]: 2 });
  check(0);

  write(renamed, baseSource.replace("}\n#[cfg(test)]", '    if body["hook_event_name"] == "Stop" {}\n}\n#[cfg(test)]'));
  debt({ [renamed]: 3 });
  check(1, [`${renamed}  actual 3  debt 3`]);
});

test("hook event check honors CONTRACT_BASE override, reports missing base, and stays isolated from caller CONTRACT_BASE", t => {
  const file = "crates/trp/src/control/sample.rs";
  const { git, debt, check } = setupRepo(t, { [file]: baseSource });
  debt({ [file]: 2 });

  check(0);

  git("branch", "custom-base");
  check(0, [], { CONTRACT_BASE: "custom-base" });

  check(
    1,
    ["Cannot find base branch origin/gone", "git fetch origin", "CONTRACT_BASE"],
    { CONTRACT_BASE: "origin/gone" },
  );
});

test("a branch behind origin/main passes without a rebase", t => {
  const file = "crates/trp/src/control/sample.rs";
  const { git, write, debt, check } = setupRepo(t, { [file]: baseSource });

  git("checkout", "-q", "-b", "integration-head");
  const paidOnIntegration = baseSource.replace('    if body["hook_event_name"] == "Stop" {}\n', "");
  write(file, paidOnIntegration);
  git("add", file);
  git("commit", "-qm", "integration moved ahead");
  git("update-ref", "refs/remotes/origin/main", "HEAD");

  git("checkout", "-q", "feature");
  debt({ [file]: 2 });
  check(0);

  const untouched = "crates/trp/src/control/feature_only.rs";
  write(untouched, 'fn ok(body: &Value) { if crate::hook::event_name(body) == Some("SessionStart") {} }\n');
  git("add", untouched);
  git("commit", "-qm", "feature commit");
  check(0);
});

test("without a debt file every production cross-CLI event must use both spellings", t => {
  const file = "crates/trp/src/control/quota.rs";
  const { write, check } = setupRepo(t, {
    [file]: 'fn stopped(body: &Value) -> bool { crate::hook::event_name(body) == Some("Stop") }\n',
  });
  check(0);
  write(file, 'fn stopped(body: &Value) -> bool { body["hook_event_name"] == "Stop" }\n');
  check(1, [file + ":1", "hook::event_name(body)"]);
});

test("a single commit without remotes still rejects new raw hook events", t => {
  const file = "crates/trp/src/control/sample.rs";
  const { git, write, check } = setupRepo(t, { [file]: "" });
  git("update-ref", "-d", "refs/remotes/origin/main");
  check(0);
  write(file, baseSource);
  check(1, [file]);
});
