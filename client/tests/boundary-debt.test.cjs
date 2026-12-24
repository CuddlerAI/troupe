const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const { mkdirSync, mkdtempSync, rmSync, writeFileSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const { pathToFileURL } = require("node:url");

const checker = path.resolve(__dirname, "../../scripts/check-boundaries.mjs");
const parsers = "crates/trp/src/cli_parsers";
const existing = parsers + "/parser.rs";
const debtFile = "scripts/boundary-debt.json";
const sqlImport = "use rusqlite::Connection;";
const cleanEnv = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  !key.startsWith("GIT_") && !key.startsWith("BOUNDARY_") && key !== "CONTRACT_BASE"
));

function repository(t, files = {}) {
  const cwd = mkdtempSync(path.resolve(__dirname, "../../troupe-boundary-debt-"));
  t.after(() => rmSync(cwd, { recursive: true, force: true }));
  const git = (...args) => execFileSync("git", [
    "-c", "user.name=test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", ...args,
  ], { cwd, env: cleanEnv, encoding: "utf8" }).trim();
  const write = (file, source) => {
    const target = path.join(cwd, file);
    mkdirSync(path.dirname(target), { recursive: true });
    writeFileSync(target, source);
  };
  function check(expected, snippets = [], extraEnv = {}, args = [checker]) {
    const result = spawnSync(process.execPath, args, { cwd, env: { ...cleanEnv, ...extraEnv }, encoding: "utf8" });
    assert.equal(result.status, expected, result.stderr);
    for (const snippet of snippets) assert.ok(result.stderr.includes(snippet), `missing ${snippet} in:\n${result.stderr}`);
    return result.stderr;
  }

  git("init", "-q", "-b", "feature");
  for (const [file, source] of Object.entries(files)) write(file, source);
  git("add", ".");
  git("commit", "--allow-empty", "-qm", "base");
  git("update-ref", "refs/remotes/origin/main", "HEAD");
  return { git, write, check };
}

test("an untracked Rust parser reports each production dependency and async function at its line", t => {
  const { write, check } = repository(t);
  const file = parsers + "/nested/new.rs";
  const cases = [
    sqlImport,
    "use ::rusqlite::Connection as Db;",
    "fn parse(_: &rusqlite::Connection) {}",
    "use rusqlite as db;",
    "use tokio as rt;",
    "extern crate rusqlite;",
    "extern crate tokio as runtime;",
    "fn connection() { rusqlite::Connection::open_in_memory(); }",
    "fn task() { tokio::task::yield_now(); }",
    'fn version() -> String { format!("{}", rusqlite::version()) }',
    "fn handle() { dbg!(tokio::runtime::Handle::current()); }",
    "use crate::{foo::{a, b}, hc::connect};",
    "use super::hc::connect;",
    "fn connect() { super::super::hc::open(); }",
    "use crate::control::Peer;",
    "fn bounded() { Peer::bounded(); }",
    "use peer::Session;",
    "pub async unsafe fn unsafe_task() {}",
    "trait Source { async fn read(&self); }",
    "#[cfg(not(test))] async fn production() {}",
    "#[cfg(any(test, unix))] async fn also_in_production() {}",
    "#[cfg(all(not(test), unix))] async fn unix_production() {}",
  ];
  write(file, cases.join("\n"));
  const stderr = check(1, cases.map((_, i) => `${file}:${i + 1} `));
  assert.match(stderr, /outside cli_parsers|orchestration layer/);
});

test("synchronous parsers, test-only items and paths outside the parser directory pass", t => {
  const { write, check } = repository(t);
  write(existing, [
    'fn parse() -> &\'static str { "async fn rusqlite::Connection crate::hc::Peer" }',
    "fn other(peer: u8) -> u8 { peer }",
    'fn tokens() -> String { format!("{}", stringify!(rusqlite::version())) }',
    "#[cfg(all(test, unix))] async fn unix_test() {}",
    "#[cfg(all(unix, test))] async fn another_unix_test() {}",
    "#[cfg(test)]",
    "use rusqlite as fixture;",
    "#[cfg(test)]",
    "mod tests { use tokio::task; async fn check() {} }",
    "#[cfg(test)]",
    "async fn test_helper() {}",
  ].join("\n"));
  write("crates/trp/src/cli_parsers_backup/new.rs", sqlImport);
  check(0);
});

test("existing debt can shrink and cannot be increased by editing the recorded counts", t => {
  const { write, check } = repository(t, {
    [existing]: sqlImport,
    [debtFile]: JSON.stringify({ [existing]: 1 }),
  });
  check(0);
  write(existing, sqlImport + "\nuse tokio::task;");
  write(debtFile, JSON.stringify({ [existing]: 2 }));
  check(1, [existing, "actual 2", "debt 2", "base limit 1"]);

  write(existing, "fn parse() {}");
  write(debtFile, JSON.stringify({ [existing]: 1 }));
  check(1, [existing, "actual 0", "debt 1"]);
  write(debtFile, "{}");
  check(0);
});

test("deleted files cannot keep debt and exact renames can carry the existing debt once", t => {
  const { git, write, check } = repository(t, {
    [existing]: sqlImport,
    [debtFile]: JSON.stringify({ [existing]: 1 }),
  });
  const renamed = parsers + "/renamed.rs";
  git("mv", existing, renamed);
  check(1, [existing, renamed]);
  write(debtFile, JSON.stringify({ [renamed]: 1 }));
  check(0);
  git("rm", "-f", renamed);
  check(1, [renamed, "actual 0", "debt 1"]);
  write(debtFile, "{}");
  check(0);
});

test("the checker honors CONTRACT_BASE and explains missing or unrelated base refs", t => {
  const { git, check } = repository(t);
  git("branch", "valid-base");
  git("update-ref", "-d", "refs/remotes/origin/main");
  check(0, [], { CONTRACT_BASE: "valid-base" });
  check(1, ["origin/missing", "CONTRACT_BASE"], { CONTRACT_BASE: "origin/missing" });
  const unrelated = git("commit-tree", "HEAD^{tree}", "-m", "unrelated");
  git("branch", "other-history", unrelated);
  check(1, ["other-history", "common history", "CONTRACT_BASE"], { CONTRACT_BASE: "other-history" });
});

test("a TypeScript rule with a brace glob and no debt file checks .ts and .tsx only in scope", t => {
  const { write, check } = repository(t);
  const rules = [{
    id: "react",
    scope: "client/src/**/*.{ts,tsx}",
    language: ["TypeScript", "Tsx"],
    checks: [{ id: "effect", rule: { pattern: "useEffect($$$ARGS)" }, fix: "subscribe explicitly" }],
  }];
  write("client/src/store.ts", "useEffect(load);");
  write("client/src/views/Pane.tsx", "const view = <Pane />;\nuseEffect(load);");
  write("client/src/skip.js", "useEffect(load);");
  write("client/tests/outside.ts", "useEffect(load);");
  const run = [
    "const { checkBoundaries } = await import(process.argv[1]);",
    "const errors = checkBoundaries(JSON.parse(process.argv[2]));",
    "for (const error of errors) console.error(error);",
    "process.exitCode = errors.length ? 1 : 0;",
  ].join("\n");
  const stderr = check(1, ["client/src/store.ts:1", "client/src/views/Pane.tsx:2", "subscribe explicitly"], {},
    ["--input-type=module", "-e", run, pathToFileURL(checker).href, JSON.stringify(rules)]);
  assert.doesNotMatch(stderr, /skip\.js|outside\.ts/);
});

test("the client rule reports bare and React useEffect calls in new source files", t => {
  const { write, check } = repository(t);
  const store = "client/src/store.ts";
  const view = "client/src/views/Pane.tsx";
  write(store, 'const name = "useEffect(load)";\nuseEffect(load, []);');
  write(view, "const pane = <Pane />;\nReact.useEffect(() => {\n  refresh();\n}, []);");
  write("client/src/other.tsx", "const hook = React.useEffect;\nother.useEffect(load);");
  write("client/tests/view.tsx", "useEffect(load);");
  const stderr = check(1, [store + ":2", view + ":2", "during render", "event callbacks", "useSyncExternalStore", "Zustand"]);
  assert.doesNotMatch(stderr, /store\.ts:1|other\.tsx|tests\/view\.tsx/);
});

test("useEffect debt may shrink per file but increasing the recorded count cannot authorize a call", t => {
  const file = "client/src/views/workspace.tsx";
  const effects = "useEffect(load);\nReact.useEffect(save, []);";
  const debt = "scripts/use-effect-debt.json";
  const { check, write } = repository(t, {
    [file]: effects,
    [debt]: JSON.stringify({ [file]: 2 }),
  });
  check(0);
  write(file, effects + "\nuseEffect(refresh);");
  check(1, [file + ":3", "actual 3", "debt 2", "base limit 2"]);
  write(debt, JSON.stringify({ [file]: 3 }));
  check(1, [file + ":3", "debt 3", "base limit 2"]);
  write(file, "useEffect(load);");
  write(debt, JSON.stringify({ [file]: 1 }));
  check(0);
  write(file, "const value = derive();");
  const staleDebt = check(1, ["actual 0", "debt 1", debt]);
  assert.doesNotMatch(staleDebt, /base limit 0/);
  write(debt, "{}");
  check(0);
});

test("multi-profile cliOrder array writes must use buildCliOrder", t => {
  const { write, check } = repository(t);
  const file = "client/src/views/team.tsx";
  const violations = [
    "const config = { cliOrder: [model, ...member.cliOrder.slice(1).filter(id => id !== model)] };",
    "const cliOrder: Order = ([primary, fallback] as const);",
    "cliOrder = [...order];",
    "member.cliOrder = [primary, backup, last];",
    "member['cliOrder'] ??= [primary, backup];",
    "const config2 = { 'cliOrder': available ? [primary, backup] : existing };",
    "const config3 = { ['cliOrder']: [primary, backup] };",
    "class Draft { cliOrder = [primary, backup]; }",
    "function save(cliOrder = [primary, backup]) {}",
    "const levels: TeamRole['cliOrder'] = [...order];",
    "function send(levels: TeamRole['cliOrder'] = [primary, backup]) {}",
    "levels = [primary, backup] as TeamRole['cliOrder'];",
    "submit([primary, backup] satisfies TeamRole['cliOrder']);",
  ];
  write(file, violations.join("\n"));
  check(1, [...violations.map((_, i) => `${file}:${i + 1} `), "model-spec.tsx", "buildCliOrder", "stale Profiles", "5 entries"]);
});

test("single-profile drafts, reads, type declarations and buildCliOrder arguments are allowed", t => {
  const { write, check } = repository(t);
  write("client/src/models.ts", [
    "const draft = { cliOrder: [primary,], title: [primary, backup] };",
    "const cliOrder = buildCliOrder(primary, [backup, last], new Set(ids));",
    "member.cliOrder = draft.cliOrder;",
    "const candidates = [...member.cliOrder, fallback];",
    "const order = { cliOrder: buildCliOrder(primary, [...member.cliOrder], ids) };",
    "const data = { cliOrder: [pick(primary, backup)] };",
    "type Config = { cliOrder: [ProfileId, ...ProfileId[]] };",
    "const levels: TeamRole['cliOrder'] = buildCliOrder(primary, [backup, last], ids);",
    "const names: TeamRole['other'] = [a, b];",
    "const text = \"cliOrder: [primary, backup]\";",
  ].join("\n"));
  write("client/tests/order.ts", "const cliOrder = [primary, backup];");
  check(0);
});

test("existing cliOrder array debt can shrink but cannot be raised", t => {
  const file = "client/src/import.ts";
  const debt = "scripts/cli-order-debt.json";
  const rawOrder = "const binding = { cliOrder: [primary, ...order] };";
  const { write, check } = repository(t, { [file]: rawOrder, [debt]: JSON.stringify({ [file]: 1 }) });
  check(0);
  write(file, rawOrder + "\nconst cliOrder = [primary, backup];");
  write(debt, JSON.stringify({ [file]: 2 }));
  check(1, [file, "debt 2", "base limit 1", "buildCliOrder"]);
  write(file, "const binding = { cliOrder: buildCliOrder(primary, order, ids) };");
  write(debt, "{}");
  check(0);
});

const testTypeDebt = "scripts/test-type-escape-debt.json";
const explicitAny = "[client-test-types/explicit-any]";
const doubleCast = "[client-test-types/as-unknown-as]";

test("client test types report each explicit any and double assertion in new and untracked TS and TSX files", t => {
  const { git, write, check } = repository(t);
  const snippets = [];
  function fixture(file, cases) {
    write(file, cases.map(([source]) => source).join("\n"));
    cases.forEach(([, rule], i) => snippets.push(`${file}:${i + 1} ${rule}`));
  }
  fixture("client/tests/new.ts", [
    ["const value: any = input;", explicitAny],
    ["const cast = input as any;", explicitAny],
    ["const angle = <any>input;", explicitAny],
    ["type Items = Array<any>;", explicitAny],
    ["type Dictionary = Record<string, any>;", explicitAny],
    ["type Queue = any[];", explicitAny],
    ["type Result = Promise<any>;", explicitAny],
    ["type Producer = () => any;", explicitAny],
    ["const direct = input as unknown as T;", doubleCast],
    ["const outer = <T>(input as unknown);", doubleCast],
    ["const inner = (<unknown>input) as T;", doubleCast],
    ["const both = <T><unknown>input;", doubleCast],
  ]);
  fixture("client/tests/layout/new.tsx", [
    ["const view = <Pane value={input as any} />;", explicitAny],
    ["const child = <Pane value={(input as unknown) as T} />;", doubleCast],
    ["const nested = ((input as unknown)) as T;", doubleCast],
  ]);
  fixture("client/tests/staged.tsx", [["const element = <View value={input as unknown as T} />;", doubleCast]]);
  fixture("client/tests/helpers/staged.ts", [["function accept(input: any) {}", explicitAny]]);
  check(1, snippets);
  git("add", "client/tests/staged.tsx", "client/tests/helpers/staged.ts");
  check(1, [...snippets,
    explicitAny + " Avoid new explicit any in tests. Use a minimal interface, explicit type or narrowed unknown.",
    doubleCast + " Avoid new as unknown as casts in tests. Narrow production inputs to a minimal interface or type fixtures explicitly.",
  ]);
});

for (const [wrapper, shared, angle] of [
  ["await", "(await p as unknown) as T", "<T>(await p as unknown)"],
  ["non-null", "(x as unknown)! as T", "(<unknown>x)! as T"],
  ["satisfies", "x as unknown satisfies unknown as T", "<T>(x as unknown satisfies unknown)"],
]) {
  test(`client test types reject double assertions through ${wrapper} in TS and TSX`, t => {
    const { write, check } = repository(t);
    const ts = "client/tests/wrapped.ts";
    const tsx = "client/tests/layout/wrapped.tsx";
    const start = "export async function cast<T>(x: unknown, p: Promise<string>) {";
    write(ts, [start, shared + ";", angle + ";", "}"].join("\n"));
    write(tsx, [start, shared + ";", "}"].join("\n"));
    check(1, [ts + ":2 " + doubleCast, ts + ":3 " + doubleCast, tsx + ":2 " + doubleCast]);
  });
}

test("client test types allow single assertions and assertions confined to an awaited argument", t => {
  const { write, check } = repository(t);
  const source = [
    "declare function read(value: unknown): Promise<string>;",
    "export async function safe<T, Foo>(x: unknown, p: Promise<string>) {",
    "  await p as unknown;",
    "  (await p) as string;",
    "  (await read(p as unknown)) as T;",
    "  (await (p as Promise<unknown>)) as string;",
    "  (x as Foo | null)! as Foo;",
    "  (x satisfies unknown) as string;",
    "}",
  ].join("\n");
  write("client/tests/safe.ts", source);
  write("client/tests/layout/safe.tsx", source);
  check(0);
});

test("client test types allow identifiers, text, single assertions and unrelated assertions in arguments", t => {
  const { write, check } = repository(t);
  write("client/tests/valid.ts", [
    "const any = 1;",
    "const obj = { any: 1 };",
    "const member = obj.any;",
    "const fixture: unknown = input;",
    "const singleton = input as unknown;",
    "const element = input as HTMLElement;",
    "const angle = <unknown>input;",
    "const result = read(input as unknown) as HTMLElement;",
    "const wrapped = <HTMLElement>read(<unknown>input);",
    "const nested = input as Array<unknown> as HTMLElement;",
    "const grouped = (input as unknown || other) as HTMLElement;",
    "const literal = 'const item: any = input as unknown as T';",
    "// const item = input as any;",
    "/* const value = (input as unknown) as T; */",
  ].join("\n"));
  write("client/tests/layout/valid.tsx", 'const view = <Pane any={obj.any} title="x as unknown as T" />;');
  for (const file of ["client/src/other.ts", "client/tests/other.js", "client/tests/other.cjs", "client/tests_backup/other.tsx"]) {
    write(file, "const escaped: any = input as unknown as T;");
  }
  check(0);
});

test("client test type debt must follow reductions and cannot be raised for existing or new files", t => {
  const file = "client/tests/fixture.ts";
  const first = "const item: any = input;";
  const second = "const element = value as unknown as HTMLElement;";
  const { write, check } = repository(t, {
    [file]: first,
    [testTypeDebt]: JSON.stringify({ [file]: 1 }),
  });
  check(0);
  write(file, first + "\n" + second);
  check(1, [file + ":2 " + doubleCast, "actual 2", "debt 1"]);
  write(testTypeDebt, JSON.stringify({ [file]: 2 }));
  check(1, [file + ":2 " + doubleCast, "debt 2", "base limit 1"]);
  write(file, "const item: unknown = input;");
  write(testTypeDebt, JSON.stringify({ [file]: 1 }));
  check(1, [file, "actual 0", "debt 1", testTypeDebt]);
  write(testTypeDebt, "{}");
  check(0);
  const fresh = "client/tests/new.tsx";
  write(fresh, first);
  write(testTypeDebt, JSON.stringify({ [fresh]: 1 }));
  check(1, [fresh + ":1 " + explicitAny, "debt 1", "base limit 0"]);
});

const legacyTest = "client/tests/legacy.ts";
const retainedLines = Array.from({ length: 14 }, (_, i) => `export const fixture${i} = ${i};`);
const legacySource = ["const old: any = input;", ...retainedLines, "const next: unknown = value;"].join("\n");
const shiftedSource = legacySource.replace("old: any", "old: unknown").replace("next: unknown", "next: any");

test("client test type allowances stay in the same hunk and rule even when the file total is unchanged", t => {
  const { write, check } = repository(t, {
    [legacyTest]: legacySource,
    [testTypeDebt]: JSON.stringify({ [legacyTest]: 1 }),
  });
  write(legacyTest, legacySource.replace("old: any", "renamed: any"));
  check(0);
  write(legacyTest, legacySource.replace("old: any = input", "old = input as unknown as T"));
  check(1, [legacyTest + ":1 " + doubleCast]);
  write(legacyTest, shiftedSource);
  check(1, [`${legacyTest}:${retainedLines.length + 2} ${explicitAny}`, "cannot offset", "Remove new violations", `lower the recorded count for ${legacyTest} in ${testTypeDebt}`]);
});

test("client test types report the changed line that completes a multiline double assertion", t => {
  const file = "client/tests/element.ts";
  const original = "const element = (\n  input as unknown\n);";
  const { write, check } = repository(t, { [file]: original });
  write(file, original.replace(");", ") as HTMLElement;"));
  check(1, [file + ":3 " + doubleCast]);
});

test("client test types distinguish edits inside an old assertion from a deletion creating a new one", t => {
  const file = "client/tests/layout/wrapped.ts";
  const source = [
    "const old = read(",
    "  input,",
    ") as unknown as Element;",
    "const next = (input as unknown",
    "  | string",
    ") as Element;",
  ].join("\n");
  const { write, check } = repository(t, {
    [file]: source,
    [testTypeDebt]: JSON.stringify({ [file]: 1 }),
  });
  write(file, source.replace("  input,", "  input,\n  options,"));
  check(0);
  write(file, source.replace(") as unknown as Element;", ");").replace("  | string\n", ""));
  check(1, [file + ":5 " + doubleCast]);
});

test("client test type debt follows renames with edits but cannot move between hunks after a rename", t => {
  const { git, write, check } = repository(t, {
    [legacyTest]: legacySource,
    [testTypeDebt]: JSON.stringify({ [legacyTest]: 1 }),
  });
  const renamed = "client/tests/renamed.ts";
  git("mv", legacyTest, renamed);
  check(1, [legacyTest, renamed]);
  write(testTypeDebt, JSON.stringify({ [renamed]: 1 }));
  check(0);
  write(renamed, legacySource.replace("fixture0 = 0", "fixture0 = 42"));
  assert.match(git("diff", "--find-renames", "--name-status", "HEAD", "--", "client/tests"), /^R(?!100)\d+\s/);
  check(0);
  write(renamed, legacySource + "\nconst extra = value as unknown as Element;");
  write(testTypeDebt, JSON.stringify({ [renamed]: 2 }));
  check(1, [`${renamed}:${retainedLines.length + 3} ${doubleCast}`, "base limit 1"]);
  write(testTypeDebt, JSON.stringify({ [renamed]: 1 }));
  write(renamed, shiftedSource);
  assert.match(git("diff", "--find-renames", "--name-status", "HEAD", "--", "client/tests"), /^R(?!100)\d+\s/);
  check(1, [`${renamed}:${retainedLines.length + 2} ${explicitAny}`]);
});

test("client test type debt cannot be reused by an untracked copy at the original path after a rename", t => {
  const { git, write, check } = repository(t, {
    [legacyTest]: legacySource,
    [testTypeDebt]: JSON.stringify({ [legacyTest]: 1 }),
  });
  const renamed = "client/tests/renamed.ts";
  git("mv", legacyTest, renamed);
  write(legacyTest, legacySource);
  write(testTypeDebt, JSON.stringify({ [legacyTest]: 1, [renamed]: 1 }));
  check(1, [legacyTest + ":1 " + explicitAny, "base limit 0"]);
});

test("useLayoutEffect cannot hide a new store lifecycle or increase the layout allowance", t => {
  const file = "client/src/view.tsx";
  const debt = "scripts/use-effect-debt.json";
  const original = "useLayoutEffect(() => box.focus(), []);";
  const { check, write } = repository(t, { [file]: original, [debt]: JSON.stringify({ [file]: 1 }) });
  check(0);
  write(file, original + "\nReact.useLayoutEffect(() => store.open());");
  write(debt, JSON.stringify({ [file]: 2 }));
  check(1, [file + ":2", "base limit 1",
    "Do not use useLayoutEffect in place of useEffect for asynchronous requests or non-DOM effects. Use useSyncExternalStore to subscribe to external stores or use event callbacks"]);
  write(file, original + "\nuseLayoutEffect(() => store.open());");
  check(1, [file + ":2"]);
});

test("a single commit without remotes still rejects new parser dependencies", t => {
  const { git, check, write } = repository(t);
  git("update-ref", "-d", "refs/remotes/origin/main");
  check(0);
  write(existing, sqlImport);
  check(1, [existing]);
});

test("control plane keeps the LocalSet responsive during remote I/O", t => {
  const { write, check } = repository(t);
  const file = "crates/trp/src/control/nested/write.rs";
  write(file, [
    "fn save() { std::thread::scope(|s| s.spawn(write).join()); }",
    "fn wait() { runtime.block_on(write()); }",
    "fn wait_local() { futures::executor::block_on(write()); }",
  ].join("\n"));
  write("crates/trp/src/control.rs", "fn dispatch() { thread::scope(run); }");
  check(1, [
    file + ":1 [control-async/blocking-wait]",
    file + ":2 [control-async/blocking-wait]",
    file + ":3 [control-async/blocking-wait]",
    "control.rs:1 [control-async/blocking-wait]",
    "await remote I/O",
  ]);
  write(file, [
    "async fn save() { write().await; }",
    "#[cfg(test)]",
    "mod tests { fn drive() { runtime.block_on(write()); } }",
  ].join("\n"));
  write("crates/trp/src/control.rs", 'const NOTE: &str = "std::thread::scope(run)";');
  write("crates/trp/src/main.rs", "fn main() { runtime.block_on(serve()); }");
  check(0);
});

const happyDomDebt = "scripts/happy-dom-query-debt.json";
const queryNullRule = "[happy-dom-query/query-selector-null]";

test("happy-dom query rule rejects direct querySelector null or undefined assertions in client/tests/*.{ts,tsx}", t => {
  const { write, check } = repository(t);
  const badTsx = [
    'assert.equal(view.querySelector(".a"), null);',
    'assert.strictEqual(view.querySelector(".a"), null);',
    'assert.notEqual(view.querySelector(".a"), null);',
    'assert.notStrictEqual(view.querySelector(".a"), null);',
    'assert.equal(view.querySelector(".a"), undefined);',
    'assert.strictEqual(view.querySelector(".a"), undefined);',
    'assert.notEqual(view.querySelector(".a"), undefined);',
    'assert.notStrictEqual(view.querySelector(".a"), undefined);',
    'assert.equal(null, view.querySelector(".a"));',
    'assert.strictEqual(undefined, view.querySelector(".a"));',
    'assert.notEqual(null, view.querySelector(".a"));',
    'assert.notStrictEqual(undefined, view.querySelector(".a"), "must exist");',
    'assert.equal(view?.querySelector(".a"), null);',
    'assert.equal(view.querySelector?.(".a"), undefined);',
    'assert.equal(view.querySelector<HTMLButtonElement>("button"), null);',
    'assert.equal((view.querySelector(".a")), (null));',
    'assert.equal(view.querySelector(".a")!, null);',
    'assert.equal(view.querySelector(".a") as Element | null, null);',
    'assert.equal(view.querySelector(".a") satisfies Element | null, null as Element | null);',
    'assert.strict.equal(document.body.querySelector(".a"), null);',
    'assert.equal(find(view, "article").querySelector(".a"), null, "hidden");',
  ];
  const badTs = [
    'assert.equal(<Element | null>view.querySelector(".a"), null);',
    'assert.equal(null, <Element | null>view.querySelector(".a"));',
    "assert.equal(\n  view.querySelector(\".multiline\"),\n  null,\n);",
  ];
  const tsxFile = "client/tests/new-dom.test.tsx";
  const tsFile = "client/tests/new-dom.test.ts";
  write(tsxFile, badTsx.join("\n"));
  write(tsFile, badTs.join("\n"));
  check(1, [
    ...badTsx.map((_, i) => `${tsxFile}:${i + 1} ${queryNullRule}`),
    `${tsFile}:1 ${queryNullRule}`,
    `${tsFile}:2 ${queryNullRule}`,
    `${tsFile}:3 ${queryNullRule}`,
    "assert.equal(el.querySelectorAll(...).length, 0)",
    "assert.ok(!el.querySelector(...))",
  ]);
});

test("happy-dom query rule allows safe DOM assertions and non-Happy-DOM directories", t => {
  const { write, check } = repository(t);
  const safeCases = [
    'assert.equal(view.querySelector(".a")?.textContent, undefined);',
    'assert.equal(view.querySelector(".a")?.textContent, null);',
    'assert.equal(view.querySelector(".a")?.getAttribute("aria-current"), null);',
    'assert.equal(view.querySelector(".a")!.getAttribute("title"), null);',
    'assert.equal(view.querySelector<HTMLInputElement>("input")?.value, undefined);',
    'assert.equal(view.querySelector(".a")?.textContent ?? null, null);',
    'assert.ok(!view.querySelector(".a"));',
    'assert.ok(view.querySelector(".a"));',
    'assert.equal(Boolean(view.querySelector(".a")), false);',
    'assert.equal(!view.querySelector(".a"), true);',
    'assert.equal(!!view.querySelector(".a"), false);',
    'assert.equal(view.querySelector(".a") === null, true);',
    'assert.equal(view.querySelector(".a") !== null, false);',
    'assert.equal(view.querySelectorAll(".a").length, 0);',
    'assert.strictEqual(view.querySelectorAll(".a").length, 0);',
    'assert.equal(fieldMessage(view.querySelector("#x")!), null);',
    'assert.equal(document.activeElement, view.querySelector("button"));',
    'assert.equal(document.activeElement, view.querySelector("button"), undefined);',
    'assert.equal(view.querySelector("button"), palette as Element | null);',
    'assert.equal(view.querySelector("button"), other as null);',
    'assert.equal(view.querySelector("button"), other as undefined);',
    'assert.equal(view.querySelector("button"), other satisfies null);',
    'const sample = "assert.equal(view.querySelector(\'.a\'), null)";',
    'other.equal(view.querySelector(".a"), null);',
  ].join("\n");
  write("client/tests/safe-dom.test.tsx", safeCases);
  write("client/tests/safe-dom.test.ts", safeCases);
  for (const outside of [
    "client/tests/layout/flow-layout.ts",
    "client/tests/hc/link.test.ts",
    "client/src/view.tsx",
    "client/tests/other.cjs",
  ]) {
    write(outside, 'assert.equal(view.querySelector(".a"), null);');
  }
  check(0);
});

test("happy-dom query debt is monotonic and rejects same-hunk and cross-hunk additions", t => {
  const file = "client/tests/legacy-dom.test.tsx";
  const filler = Array.from({ length: 14 }, (_, i) => `export const step${i} = ${i};`);
  const legacy = [
    'assert.equal(view.querySelector(".old"), null);',
    ...filler,
    'assert.equal(view.querySelector(".safe")?.textContent, null);',
  ].join("\n");
  const { git, write, check } = repository(t, {
    [file]: legacy,
    [happyDomDebt]: JSON.stringify({ [file]: 1 }),
  });
  check(0);

  write(file, legacy.replace('".old"', '".renamed"'));
  check(0);

  write(file, legacy.replace('".old"), null);', '".old"), null);\nassert.equal(view.querySelector(".same-hunk"), null);'));
  check(1, [`${file}:2 ${queryNullRule}`, "actual 2", "debt 1", "base limit 1"]);

  write(happyDomDebt, JSON.stringify({ [file]: 2 }));
  check(1, [`${file}:2 ${queryNullRule}`, "debt 2", "base limit 1"]);

  write(happyDomDebt, JSON.stringify({ [file]: 1 }));
  const crossHunk = legacy
    .replace('assert.equal(view.querySelector(".old"), null);', 'assert.equal(view.querySelectorAll(".old").length, 0);')
    .replace('?.textContent', "");
  write(file, crossHunk);
  check(1, [
    `${file}:${filler.length + 2} ${queryNullRule}`,
    "cannot offset",
    `lower the recorded count for ${file} in ${happyDomDebt}`,
  ]);

  const cleaned = legacy.replace('assert.equal(view.querySelector(".old"), null);', 'assert.ok(!view.querySelector(".old"));');
  write(file, cleaned);
  check(1, [file, "actual 0", "debt 1", happyDomDebt]);
  write(happyDomDebt, "{}");
  check(0);

  write(file, legacy);
  write(happyDomDebt, JSON.stringify({ [file]: 1 }));
  const renamed = "client/tests/renamed-dom.test.tsx";
  git("mv", file, renamed);
  write(happyDomDebt, JSON.stringify({ [renamed]: 1 }));
  check(0);
  write(renamed, crossHunk);
  check(1, [`${renamed}:${filler.length + 2} ${queryNullRule}`]);
});
