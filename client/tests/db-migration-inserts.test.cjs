const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const script = path.resolve(__dirname, "../../scripts/check-db-migration-inserts.mjs");
const repoRoot = path.resolve(__dirname, "../..");
const guide = "List columns explicitly after upgrading to latest (INSERT INTO table(col1,col2) VALUES(...)). Never assume the current migration is last.";

function runCheck(t, source) {
  const cwd = mkdtempSync(path.resolve(__dirname, "../../troupe-db-inserts-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  mkdirSync(path.join(cwd, "crates/trp/src"), { recursive: true });
  writeFileSync(path.join(cwd, "crates/trp/src/db.rs"), source);
  return spawnSync(process.execPath, [script], { cwd, encoding: "utf8" });
}

test("current repository db.rs passes the migration insert check", () => {
  const result = spawnSync(process.execPath, [script], { cwd: repoRoot, encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
});

test("rejects implicit-column INSERT after migrate in db tests", t => {
  const result = runCheck(t, [
    "fn prod() {",
    '    db.execute("INSERT OR REPLACE INTO config_index VALUES(?1,?2,?3)", []);',
    "}",
    "#[cfg(test)]",
    "mod tests {",
    "    #[test]",
    "    fn upgrade_adds_held_manager_launch_prompts_and_keeps_permission_cards() {",
    '        db.execute("INSERT INTO manager_permission_cards VALUES(\'session:s\',\'t1\',0)", []);',
    "        migrate(&mut db, before as i64).unwrap();",
    '        db.execute("INSERT INTO manager_launch_prompts(session,kind,text,options) VALUES(\'s\',\'k\',\'t\',\'[]\')", []);',
    '        db.execute("INSERT INTO manager_launch_fallbacks VALUES(\'session:s\',\'broken\')", []);',
    "    }",
    "}",
    "",
  ].join("\n"));
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /crates\/trp\/src\/db\.rs:11 \(upgrade_adds_held_manager_launch_prompts_and_keeps_permission_cards\)/);
  assert.match(result.stderr, /INSERT INTO manager_launch_fallbacks VALUES/);
  assert.doesNotMatch(result.stderr, /manager_permission_cards/);
  assert.doesNotMatch(result.stderr, /config_index/);
  assert.ok(result.stderr.includes(guide), result.stderr);
});

test("rejects implicit-column INSERT after Store::open including raw multiline batch and OR REPLACE", t => {
  const result = runCheck(t, [
    "#[cfg(test)]",
    "mod tests {",
    "    #[test]",
    "    fn upgrade_with_store_open() {",
    '        db.execute("INSERT INTO old_table VALUES(1)", []);',
    "        let store = Store::open(dir.path()).unwrap();",
    "        store.db.execute_batch(",
    '            r#"INSERT INTO ok_table(a, b) VALUES(1, 2);',
    "               INSERT OR REPLACE INTO bad_one VALUES(3, 4);",
    '               INSERT INTO bad_two',
    '               SELECT 5, 6;"#,',
    "        ).unwrap();",
    "    }",
    "}",
    "",
  ].join("\n"));
  assert.equal(result.status, 1, result.stderr);
  assert.match(result.stderr, /crates\/trp\/src\/db\.rs:9 \(upgrade_with_store_open\): INSERT OR REPLACE INTO bad_one VALUES/);
  assert.match(result.stderr, /crates\/trp\/src\/db\.rs:10 \(upgrade_with_store_open\): INSERT INTO bad_two SELECT/);
  assert.doesNotMatch(result.stderr, /old_table/);
  assert.doesNotMatch(result.stderr, /ok_table/);
  assert.ok(result.stderr.includes(guide), result.stderr);
});

test("allows explicit columns, spaced column lists, DEFAULT VALUES, and pre-upgrade INSERTs", t => {
  const result = runCheck(t, [
    "#[cfg(test)]",
    "mod tests {",
    "    #[test]",
    "    fn valid_upgrade() {",
    '        db.execute("INSERT INTO legacy VALUES(1, 2)", []);',
    "        migrate(&mut db, 1).unwrap();",
    '        db.execute("INSERT INTO t1(a, b) VALUES(1, 2)", []);',
    '        db.execute("INSERT INTO t2 (a, b) VALUES(1, 2)", []);',
    '        db.execute("INSERT OR IGNORE INTO t3\n            (a, b)\n            VALUES(1, 2)", []);',
    '        db.execute("INSERT INTO t4 DEFAULT VALUES", []);',
    "    }",
    "}",
    "",
  ].join("\n"));
  assert.equal(result.status, 0, result.stderr);
});
