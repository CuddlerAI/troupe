const assert = require("node:assert/strict");
const { readFileSync, readdirSync } = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const Ajv = require("ajv");
const { openrpcDocument } = require("@open-rpc/meta-schema");
const { jsonSchema } = require("@json-schema-tools/meta-schema");
const contract = require("../../protocol/openrpc.json");

test("a board template carries only versioned definitions and layout between projects", () => {
  const method = name => contract.methods.find(entry => entry.name === name);
  const validate = schema => new Ajv({ strict: false, validateFormats: false }).compile({ ...schema, components: contract.components });
  const portable = validate(method("projectBoard.exportTemplate").result.schema);
  const acceptImport = validate(method("projectBoard.importTemplate").params[0].schema);
  const template = { schemaVersion: 1, widgets: [] };
  assert.ok(portable(template));
  for (const extra of [{ projectId: "project:source" }, { snapshots: {} }, { approvals: [] }, { schemaVersion: 2 }]) {
    assert.equal(portable({ ...template, ...extra }), false);
  }
  const input = { projectId: "project:target", expectedRevision: 0, template };
  assert.ok(acceptImport(input));
  assert.ok(acceptImport({ ...input, conflictPolicy: "copy" }));
  assert.equal(acceptImport({ projectId: input.projectId, template }), false);
});

test("the client protocol guide documents the standard resources, error codes and registry configuration", () => {
  const guide = readFileSync(path.resolve(__dirname, "../../protocol/client.md"), "utf8");
  const methods = new Set(contract.methods.map(method => method.name));
  const resources = [...methods].filter(name => name.endsWith(".create"))
    .map(name => name.split(".")[0])
    .filter(resource => ["get", "list", "update", "delete"].every(op => methods.has(resource + "." + op)));
  const operations = guide.split("\n").find(line => line.includes("create/get/list/update/delete")) ?? "";
  for (const name of resources) {
    assert.ok(operations.includes("`" + name + "`"), "Add to the standard resource list in protocol/client.md " + name);
  }
  for (const match of guide.matchAll(/(\d+) resource types/g)) {
    assert.equal(Number(match[1]), resources.length, "Update standard resource count in protocol/client.md");
  }
  for (const [name, { code }] of Object.entries(contract.components.errors)) {
    assert.ok(guide.includes(`| ${code} | ${name} |`), `Document ${code} ${name} in the application error table in protocol/client.md`);
  }
});

test("the README documents new control-plane timing settings", () => {
  const readme = readFileSync(path.resolve(__dirname, "../../README.md"), "utf8");
  const control = path.resolve(__dirname, "../../crates/trp/src");
  const legacyUndocumented = new Set(["TROUPE_INTERRUPTED_RETENTION_SECS", "TROUPE_LATE_POLL_SECS", "TROUPE_ROLE_LAUNCH_SECS"]);
  const settings = new Set();
  for (const name of readdirSync(control, { recursive: true }).filter(name => name.endsWith(".rs"))) {
    const source = readFileSync(path.join(control, name), "utf8");
    for (const setting of source.match(/\bTROUPE_[A-Z_]+_SECS\b/g) ?? []) settings.add(setting);
  }
  for (const setting of settings) {
    if (!legacyUndocumented.has(setting)) {
      assert.ok(readme.includes("`" + setting + "`"), "Document control plane timing settings in README.md " + setting);
    }
  }
});

test("the published document validates against the OpenRPC 1.3 meta-schema", () => {
  const ajv = new Ajv({ strict: false, validateFormats: false });
  ajv.addMetaSchema(jsonSchema, "https://meta.json-schema.tools");
  const valid = ajv.compile(openrpcDocument);
  assert.ok(valid(contract), ajv.errorsText(valid.errors));
});

test("live and replay accept camelCase wire records and reject an unnumbered event", () => {
  const ajv = new Ajv({ strict: false, validateFormats: false });
  function validator(schema) {
    return ajv.compile({ ...schema, components: contract.components });
  }
  const live = validator(contract["x-notifications"][0].params[0].schema);
  const resume = contract.methods.find(method => method.name === "events.resume");
  const replay = validator(resume.result.schema);
  const event = { kind: "machineConnection", machineId: "machine:desktop", status: "offline" };
  const record = { sequence: "18", event };
  assert.ok(live(record), ajv.errorsText(live.errors));
  assert.ok(replay({ mode: "delta", latest: "18", events: [record] }), ajv.errorsText(replay.errors));
  assert.equal(live({ event }), false);
  assert.equal(live({ sequence: 18, event }), false);
});

test("a client can mark a Worktree seen without a role Pane", () => {
  const method = contract.methods.find(method => method.name === "client.seen");
  const validate = new Ajv({ strict: false, validateFormats: false }).compile({
    ...method.params[0].schema, components: contract.components,
  });
  assert.ok(validate({ target: { kind: "worktree", worktreeId: "wt:docs" }, at: "2026-11-28T08:00:00Z" }),
    JSON.stringify(validate.errors));
});

test("Managers and role Panes share the target Profile request and expose transfer stages", () => {
  const method = contract.methods.find(entry => entry.name === "cliProfile.switch");
  assert.ok(method);
  const ajv = new Ajv({ strict: false, validateFormats: false });
  const validator = schema => ajv.compile({ ...schema, components: contract.components });
  const request = validator(method.params[0].schema);
  const profileId = "cli-profile:remote";
  assert.ok(request({ target: { kind: "manager", sessionId: "session:design" }, profileId }));
  assert.ok(request({ target: { kind: "pane", paneId: "pane:review" }, profileId }));
  assert.equal(request({ target: { kind: "pane", sessionId: "session:design" }, profileId }), false);
  assert.equal(request({ target: { kind: "pane", paneId: "pane:review" }, profileId: "machine:remote" }), false);

  const session = { id: "session:design", managerId: "manager:build", name: "design", phase: "executing",
    teamId: "team:build", managerShortId: "abc", conversationState: { kind: "ready" }, managerState: { kind: "closed" }, cliSessions: [] };
  const pane = { id: "pane:review", sessionId: session.id, worktreeId: "wt:design", name: "Review",
    shortId: "def", machineId: "machine:source", state: { kind: "closed" }, automaticModel: true, handoffHistory: [] };
  const acceptsSession = validator({ $ref: "#/components/schemas/Session" });
  const acceptsPane = validator({ $ref: "#/components/schemas/Pane" });
  assert.ok(acceptsSession(session));
  assert.ok(acceptsPane(pane));
  for (const stage of ["syncRepository", "transferChanges", "verifyTarget", "startTarget", "cleanupSource"]) {
    const transferProgress = { stage, sourceMachineId: "machine:source", targetMachineId: "machine:remote" };
    assert.ok(acceptsSession({ ...session, managerMachineId: "machine:source", transferProgress }), JSON.stringify(acceptsSession.errors));
    assert.ok(acceptsPane({ ...pane, transferProgress }), JSON.stringify(acceptsPane.errors));
  }
});

test("a rejected role move identifies the Machine in structured error data", () => {
  const method = contract.methods.find(method => method.name === "pane.move");
  assert.ok(method.errors.some(error => error.$ref === "#/components/errors/crossMachineDenied"));
  const error = contract.components.errors.crossMachineDenied;
  assert.equal(error.code, 1002);
  const validate = new Ajv({ strict: false, validateFormats: false }).compile({
    ...error.data, components: contract.components,
  });
  assert.ok(validate({ machineId: "machine:remote", reason: "QA must run on the primary Machine" }));
  assert.equal(validate({ machineId: "pane:qa", reason: "offline" }), false);
});

test("a model switch and a Manager answer can be replayed with actionable details", () => {
  const validate = new Ajv({ strict: false, validateFormats: false }).compile({
    ...contract["x-notifications"][0].params[0].schema, components: contract.components,
  });
  const switched = { sequence: "37", event: {
    kind: "notification", message: "Quota exhausted",
    reason: { kind: "levelChanged", target: { kind: "manager", sessionId: "session:design" },
      from: "cli-profile:first", to: "cli-profile:second", cause: "rateLimit" },
  }};
  assert.ok(validate(switched), JSON.stringify(validate.errors));
  const answered = { sequence: "38", event: { kind: "conversationAppended", entry: {
    id: "answer-8", sessionId: "session:design", turnId: "turn-2", createdAt: "2026-11-28T08:00:00Z",
    content: { kind: "managerAnswered", paneId: "pane:rd", prompt: "Proceed?", option: "Continue" },
  }}};
  assert.ok(validate(answered), JSON.stringify(validate.errors));
});

test("a working Pane can confirm a role replacement, and thoughts always identify their step", () => {
  const ajv = new Ajv({ strict: false, validateFormats: false });
  const validator = schema => ajv.compile({ ...schema, components: contract.components });
  const operation = contract.methods.find(method => method.name === "pane.changeRole");
  const change = validator(operation.params[0].schema);
  assert.ok(change({ paneId: "pane:rd", roleId: "role:review", confirmWorking: true }));
  const result = validator(operation.result.schema);
  const pane = { id: "pane:review", shortId: "abc", sessionId: "session:demo", worktreeId: "wt:demo",
    name: "Reviewer", machineId: "machine:primary", state: { kind: "known", activity: { kind: "idle" } },
    handoffHistory: [], role: { roleId: "role:review", agent: "reviewer" }, automaticModel: true };
  const oldLayout = { kind: "split", direction: "vertical", ratio: 0.4,
    first: { kind: "leaf", paneId: "pane:rd" }, second: { kind: "leaf", paneId: "pane:qa" } };
  const reply = { replacedPaneId: "pane:rd", pane,
    layout: { ...oldLayout, first: { kind: "leaf", paneId: pane.id } } };
  assert.ok(result(reply), JSON.stringify(result.errors));
  assert.equal(reply.layout.first.paneId, reply.pane.id);
  assert.deepEqual(reply.layout.second, oldLayout.second);
  const content = validator({ $ref: "#/components/schemas/ConversationContent" });
  assert.equal(content({ kind: "thought", text: "Checking" }), false);
  assert.equal(content({ kind: "thought", text: "Checking", stepId: null }), false);
  assert.ok(content({ kind: "thought", text: "Checking", stepId: "s1" }));
});

test("a snapshot larger than the RPC ceiling can be delivered at one watermark", () => {
  const ajv = new Ajv({ strict: false, validateFormats: false });
  const validate = name => ajv.compile({ $ref: "#/components/schemas/" + name, components: contract.components });
  const projects = [], archives = [];
  const screen = "€".repeat(22_000);
  for (let i = 0; i < 257; i++) {
    archives.push({ sessionId: "session:" + i, outcome: "conclusionsOnly", files: [], prs: [],
      leftovers: [], pending: [], screens: [], managerScreen: screen, summary: [] });
  }
  const data = { mode: "snapshot", latest: "258", snapshot: { projects, archives, managers: [],
    sessions: [], worktrees: [], panes: [], machines: [], teams: [], roles: [], cliProfiles: [],
    skillPacks: [], machineProfiles: [], plugins: [], projectTerminals: [], unrecognizedTerminals: [] } };
  const bytes = Buffer.from(JSON.stringify(data));
  assert.ok(bytes.length > 16 * 1024 * 1024);
  assert.ok(validate("ResumeResult")({ mode: "paged", latest: "258", cursor: "page:0" }));
  const acceptsPage = validate("ResumePage");
  const parts = [];
  const chunkSize = 3 * 1024 * 1024;
  for (let offset = 0; offset < bytes.length; offset += chunkSize) {
    const chunk = bytes.subarray(offset, offset + chunkSize);
    const page = { base64: chunk.toString("base64"),
      nextCursor: offset + chunk.length < bytes.length ? "page:" + (offset + chunk.length) : null };
    assert.ok(acceptsPage(page));
    assert.ok(Buffer.byteLength(JSON.stringify({ jsonrpc: "2.0", id: 3, result: page })) < 16 * 1024 * 1024);
    parts.push(Buffer.from(page.base64, "base64"));
  }
  const snapshot = JSON.parse(Buffer.concat(parts).toString("utf8"));
  assert.ok(validate("ResumeData")(snapshot));
  assert.deepEqual(snapshot, data);
});

test("an expired event cursor can recover a single oversized conversation entry", () => {
  const ajv = new Ajv({ strict: false, validateFormats: false });
  const schema = value => ajv.compile({ ...value, components: contract.components });
  const byMethod = name => contract.methods.find(method => method.name === name);
  const limit = 16 * 1024 * 1024;
  const send = { jsonrpc: "2.0", id: 1, method: "conversation.send",
    params: { input: { sessionId: "session:large", text: "" } } };
  send.params.input.text = "a".repeat(limit - Buffer.byteLength(JSON.stringify(send)));
  assert.equal(Buffer.byteLength(JSON.stringify(send)), limit);
  assert.ok(schema(byMethod("conversation.send").params[0].schema)(send.params.input));

  const snapshot = { projects: [], managers: [], sessions: [], worktrees: [], panes: [], machines: [],
    teams: [], roles: [], cliProfiles: [], skillPacks: [], machineProfiles: [], plugins: [],
    archives: [], projectTerminals: [], unrecognizedTerminals: [] };
  assert.ok(schema(byMethod("events.resume").result.schema)({ mode: "snapshot", latest: "42", snapshot }));
  const read = byMethod("conversation.read");
  const acceptsRead = schema(read.result.schema);
  const start = { mode: "paged", cursor: "history-bytes:0" };
  assert.ok(acceptsRead(start), JSON.stringify(acceptsRead.errors));
  const chunkMethod = byMethod("conversation.readChunk");
  const acceptsCursor = schema(chunkMethod.params[0].schema);
  const acceptsChunk = schema(chunkMethod.result.schema);
  for (const content of [
    { kind: "user", text: send.params.input.text },
    { kind: "manager", text: send.params.input.text + "External transcript", options: [] },
  ]) {
    const page = { entries: [{ id: "entry-1", sessionId: "session:large", turnId: "turn-1",
      createdAt: "2026-11-28T08:00:00Z", content }], nextCursor: "older-entry" };
    const bytes = Buffer.from(JSON.stringify(page));
    assert.ok(bytes.length > limit);
    const parts = [];
    let cursor = start.cursor;
    for (let offset = 0; offset < bytes.length; offset += 3 * 1024 * 1024) {
      assert.ok(acceptsCursor({ cursor }));
      const part = bytes.subarray(offset, offset + 3 * 1024 * 1024);
      const next = offset + part.length;
      const reply = { base64: part.toString("base64"), nextCursor: next < bytes.length ? "history-bytes:" + next : null };
      assert.ok(acceptsChunk(reply));
      assert.ok(Buffer.byteLength(JSON.stringify({ jsonrpc: "2.0", id: 4, result: reply })) < limit);
      parts.push(Buffer.from(reply.base64, "base64"));
      cursor = reply.nextCursor;
    }
    assert.equal(cursor, null);
    const restored = JSON.parse(Buffer.concat(parts).toString("utf8"));
    assert.ok(acceptsRead(restored));
    assert.deepEqual(restored, page);
  }
});

test("a final page must send nextCursor as null rather than omit it", () => {
  const ajv = new Ajv({ strict: false, validateFormats: false });
  const validator = schema => ajv.compile({ ...schema, components: contract.components });
  const result = name => contract.methods.find(method => method.name === name).result.schema;
  for (const [name, last] of [
    ["events.resumePage", { base64: "" }],
    ["conversation.readChunk", { base64: "" }],
    ["conversation.read", { entries: [] }],
  ]) {
    const accepts = validator(result(name));
    assert.ok(accepts({ ...last, nextCursor: null }), name + " " + JSON.stringify(accepts.errors));
    assert.ok(accepts({ ...last, nextCursor: "next" }), name + " " + JSON.stringify(accepts.errors));
    assert.equal(accepts(last), false, name + " accepted a page without nextCursor");
  }
});

test("teams require a project and the registry and copy APIs are retired", () => {
  const method = contract.methods.find(entry => entry.name === "team.create");
  const validate = new Ajv({ strict: false, validateFormats: false })
    .compile({ ...method.params[0].schema, components: contract.components });
  const config = { name: "Example Roles", roles: [] };
  assert.ok(validate({ projectId: "project:example", config }));
  assert.equal(validate({ config }), false);
  assert.equal(validate({ projectId: null, config }), false);
  assert.ok(contract.methods.every(entry => !entry.name.startsWith("orgRegistry.") && entry.name !== "team.copy"));
  assert.ok(!Object.hasOwn(contract.components.errors, "publishBlocked"));
  assert.ok(!Object.hasOwn(contract.components.schemas.Snapshot.properties, "orgRegistries"));
});

test("generated TypeScript object interfaces do not invent phantom JSON Schema keywords like minItems", () => {
  const generated = readFileSync(path.resolve(__dirname, "../../client/src/generated/contract.ts"), "utf8");
  const progressBlock = generated.match(/export interface WidgetProgress \{[\s\S]*?\n\}/);
  assert.ok(progressBlock, "Missing WidgetProgress interface in client/src/generated/contract.ts");
  assert.equal(
    /\bminItems\b/.test(progressBlock[0]),
    false,
    "WidgetProgress has an undeclared minItems field. Check $defs rewriting in scripts/client-types.mjs and rerun make generate.",
  );
  for (const [name, schema] of Object.entries(contract.components.schemas)) {
    if (schema.type !== "object" || !schema.properties || Object.hasOwn(schema.properties, "minItems")) continue;
    const match = generated.match(new RegExp(`export interface ${name} \\{[\\s\\S]*?\\n\\}`));
    if (!match) continue;
    assert.equal(
      /^\s*minItems\??:/m.test(match[0]),
      false,
      `${name} in client/src/generated/contract.ts has an undeclared minItems field. Fix scripts/client-types.mjs and rerun make generate.`,
    );
  }
});

test("project terminals only accept registered root selectors and typed IDs", () => {
  const accepts = (name, input) => {
    const method = contract.methods.find(entry => entry.name === "projectTerminal." + name);
    assert.ok(method, name);
    const ajv = new Ajv({ strict: false, validateFormats: false });
    return ajv.validate({ ...method.params[0].schema, components: contract.components }, input);
  };
  const project = { projectId: "project:one" };
  assert.ok(accepts("roots", project));
  assert.ok(accepts("create", { ...project, sessionId: "session:a", rootId: "agent:rd" }));
  assert.ok(!accepts("create", { ...project, cwd: "/other" }));
  assert.ok(accepts("restart", { id: "pterm:one" }));
  assert.ok(!accepts("close", { id: "pane:one" }));
  assert.ok(!accepts("close", { id: "pterm:" }));
});

test("snapshot exposes read-only built-in guides with strict reference schema", () => {
  const ajv = new Ajv({ strict: false, validateFormats: false });
  const acceptsSnapshot = ajv.compile({
    $ref: "#/components/schemas/Snapshot",
    components: contract.components,
  });
  const base = {
    projects: [], managers: [], sessions: [], worktrees: [], panes: [], machines: [],
    teams: [], roles: [], cliProfiles: [], skillPacks: [], machineProfiles: [],
    plugins: [], archives: [], projectTerminals: [], unrecognizedTerminals: [],
  };
  const guide = {
    topic: "manager-workflow",
    title: "Manager Workflow",
    summary: "Coordinate Sessions and Roles.",
    stubLines: 50,
    stubTokens: 420,
    fullTokens: 980,
    stubContent: "# Manager Workflow",
    references: [{
      name: "confirmation-prompts",
      title: "Answering Role Confirmation Prompts",
      tokens: 280,
      content: "# Answering Role Confirmation Prompts",
    }],
  };
  assert.ok(acceptsSnapshot({ ...base, builtInGuides: [guide] }), JSON.stringify(acceptsSnapshot.errors));
  assert.equal(acceptsSnapshot({ ...base, builtInGuides: [{ ...guide, extraField: true }] }), false);
  assert.equal(acceptsSnapshot({ ...base, builtInGuides: [{ ...guide, references: [{ name: "x" }] }] }), false);
});

test("skillPack.previewUpdate and PackSkill enforce audit metadata and strict diff schemas", () => {
  const ajv = new Ajv({ strict: false, validateFormats: false });
  const method = contract.methods.find(entry => entry.name === "skillPack.previewUpdate");
  assert.ok(method, "skillPack.previewUpdate method must exist");
  const acceptsParams = ajv.compile({ ...method.params[0].schema, components: contract.components });
  const acceptsResult = ajv.compile({ ...method.result.schema, components: contract.components });
  assert.ok(acceptsParams({ packId: "skill-pack:one" }));
  assert.ok(acceptsParams({ packId: "skill-pack:one", commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }));
  assert.equal(acceptsParams({ packId: "invalid", commit: "abc" }), false);
  assert.equal(acceptsParams({ packId: "skill-pack:one", extra: true }), false);

  const packSkill = {
    name: "deploy",
    description: "Run release scripts",
    path: "skills/deploy",
    enabled: true,
    conflict: null,
    manualOnly: false,
    fileCount: 3,
    totalBytes: 512,
    scriptPaths: ["scripts/run.sh"],
    executablePaths: ["scripts/run.sh"],
    externalRefs: ["../shared/guide.md"],
  };
  const validPreview = {
    packId: "skill-pack:one",
    currentCommit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    targetCommit: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    added: [packSkill],
    modified: [{
      skill: packSkill,
      previousDescription: "Old description",
      addedScripts: ["scripts/run.sh"],
      removedScripts: [],
      modifiedScripts: ["scripts/existing.sh"],
      addedExecutables: ["scripts/run.sh"],
      addedExternalRefs: ["../shared/guide.md"],
    }],
    removed: [],
    unchangedCount: 2,
    newScripts: [{ skill: "deploy", paths: ["scripts/run.sh"] }],
    newExecutables: [{ skill: "deploy", paths: ["scripts/run.sh"] }],
    impactedProfiles: [{ id: "machine-profile:dev", name: "Dev", removedSkills: ["legacy"] }],
    impactedTeams: [{
      projectId: "project:one",
      projectName: "Troupe",
      teamId: "team:eng",
      teamName: "Engineering",
      roleId: "role:rd",
      roleName: "RD",
      removedSkills: ["legacy"],
    }],
    conflicts: [{ skill: "ship", path: "skills/ship", conflict: "reserved" }],
  };
  assert.ok(acceptsResult(validPreview), JSON.stringify(acceptsResult.errors));
  assert.equal(acceptsResult({ ...validPreview, extra: true }), false);
  const { scriptPaths: _omitted, ...incompleteSkill } = packSkill;
  assert.equal(acceptsResult({ ...validPreview, added: [incompleteSkill] }), false);
  const { modifiedScripts: _omittedModifiedScripts, ...incompleteModified } = validPreview.modified[0];
  assert.equal(acceptsResult({ ...validPreview, modified: [incompleteModified] }), false);
});

test("skillPack async import, checkUpdates, and 1007 duplicate source error schemas are registered", () => {
  const ajv = new Ajv({ strict: false, validateFormats: false });
  const dup = contract.components.errors.duplicateSkillPackSource;
  assert.ok(dup, "duplicateSkillPackSource error must exist");
  assert.equal(dup.code, 1007);
  const acceptsDup = ajv.compile({ ...dup.data, components: contract.components });
  assert.ok(acceptsDup({ canonicalSource: "git:github.com/org/skills", existingPackId: "skill-pack:one" }));
  assert.ok(acceptsDup({ canonicalSource: "dir:/packs/tools", existingImportId: "skill-import:1" }));
  assert.equal(acceptsDup({ existingPackId: "skill-pack:one" }), false);

  for (const name of ["skillPack.startImport", "skillPack.create", "skillPack.update"]) {
    const method = contract.methods.find(entry => entry.name === name);
    assert.ok(method, `${name} must exist`);
    assert.ok(
      method.errors.some(err => err.$ref === "#/components/errors/duplicateSkillPackSource"),
      `${name} must declare duplicateSkillPackSource error`,
    );
  }
  assert.ok(contract.methods.some(entry => entry.name === "skillPack.cancelImport"));
  assert.ok(contract.methods.some(entry => entry.name === "skillPack.checkUpdates"));
});

test("skillConflict inspect/resolve/restoreBackup and extended SkillSync schemas are registered", () => {
  const ajv = new Ajv({ strict: false, validateFormats: false });
  const syncSchema = contract.components.schemas.SkillSync;
  assert.ok(syncSchema.enum.includes("syncedGlobal"), "SkillSync must include syncedGlobal");
  assert.ok(syncSchema.enum.includes("usingLocal"), "SkillSync must include usingLocal");

  for (const name of ["skillConflict.inspect", "skillConflict.resolve", "skillConflict.restoreBackup"]) {
    assert.ok(contract.methods.some(entry => entry.name === name), `${name} must exist`);
  }

  const inspectMethod = contract.methods.find(entry => entry.name === "skillConflict.inspect");
  const acceptsInspectResult = ajv.compile({ ...inspectMethod.result.schema, components: contract.components });
  const validInspect = {
    machineId: "machine:worker",
    profileId: "machine-profile:aaaa",
    profileName: "aaaa",
    profileSharedMachines: 2,
    items: [{
      skill: "implement",
      packId: "skill-pack:skills",
      packName: "skills",
      packCommit: "6634aff000000000000000000000000000000000",
      clis: ["claude", "codex", "agy"],
      paths: [{
        cli: "codex",
        path: "~/.agents/skills/implement",
        kind: "dir",
        managedByTroupe: false,
        modifiedAt: "2026-12-23 19:00 UTC",
      }],
      diffKind: "changed",
      diffSummary: "+2 / -1 lines vs Pack @6634aff",
      diffLines: [
        { kind: "meta", text: "@@ -1,1 +1,2 @@" },
        { kind: "del", text: "- old" },
        { kind: "add", text: "+ new" },
      ],
      diffTruncated: false,
      recommended: "syncGlobal",
      currentStatus: "conflict",
    }],
    manualCommand: "mkdir -p \"$HOME/.local/share/troupe/conflict-backups/demo\"",
  };
  assert.ok(acceptsInspectResult(validInspect), JSON.stringify(acceptsInspectResult.errors));
  assert.equal(acceptsInspectResult({ ...validInspect, extra: true }), false);

  const resolveMethod = contract.methods.find(entry => entry.name === "skillConflict.resolve");
  const acceptsResolveParams = ajv.compile({ ...resolveMethod.params[0].schema, components: contract.components });
  assert.ok(acceptsResolveParams({
    machineId: "machine:worker",
    decisions: [
      { skill: "implement", resolution: "syncGlobal" },
      { skill: "code-review", resolution: "troupeOnly" },
      { skill: "tdd", resolution: "keepLocal" },
      { skill: "drop", resolution: "removeFromProfile" },
    ],
  }));
  assert.equal(acceptsResolveParams({
    machineId: "machine:worker",
    decisions: [{ skill: "implement", resolution: "unknownMode" }],
  }), false);

  const restoreMethod = contract.methods.find(entry => entry.name === "skillConflict.restoreBackup");
  const acceptsRestoreResult = ajv.compile({ ...restoreMethod.result.schema, components: contract.components });
  assert.ok(acceptsRestoreResult({
    machineId: "machine:worker",
    backupId: "20261223-193200-a1b2c3d4",
    restoredPaths: ["/home/u/.agents/skills/implement"],
    restoredSkills: ["implement"],
  }));
  assert.equal(acceptsRestoreResult({ machineId: "machine:worker", backupId: "demo" }), false);
});
