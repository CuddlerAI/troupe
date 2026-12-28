import assert from "node:assert/strict";
import test from "node:test";
import type { ConversationSuggestions } from "../src/generated/contract";
import { detectComposerTrigger, insertionPrefix, insertSuggestion, orderedSuggestionGroups, type ComposerTrigger, type Suggestion } from "../src/composer-suggestions";

test("Every composer trigger has a prefix and only slash and skill triggers enter catalog ranking", () => {
  type CatalogTrigger = Parameters<typeof orderedSuggestionGroups>[0];
  const cases: {
    [K in ComposerTrigger["kind"]]: { prefix: string; ranked: Extract<ComposerTrigger, { kind: K }> extends CatalogTrigger ? true : false }
  } = {
    slash: { prefix: "/", ranked: true },
    skill: { prefix: "$", ranked: true },
    file: { prefix: "@", ranked: false },
  };
  for (const [kind, { prefix, ranked }] of Object.entries(cases)) {
    const trigger = detectComposerTrigger(prefix, 1, 1);
    assert.equal(trigger?.kind, kind);
    assert.equal(trigger?.kind === "slash" || trigger?.kind === "skill", ranked);
  }
});

test("the built-in configuration Skill completes only at the start and includes the Project's action", () => {
  const suggestions: ConversationSuggestions = {
    commands: [], skills: [{ name: "troupe-config", source: "pack", description: "External" }],
  };
  const start = detectComposerTrigger("$troupe", 7, 7);
  assert.ok(start?.kind === "skill");
  for (const cli of ["codex", "claude", "agy"] as const) {
    for (const action of ["init", "update"] as const) {
      const rows: Suggestion[] = orderedSuggestionGroups(start, suggestions, action)[0].rows;
      assert.equal(rows.length, 1);
      assert.equal(rows[0].source, "builtIn");
      assert.equal(insertSuggestion("$troupe", start, rows[0], cli).text, `${cli === "codex" ? "$" : "/"}troupe-config ${action} `);
    }
  }
  assert.equal(orderedSuggestionGroups(start, suggestions)[0].rows[0].source, "pack");
  assert.equal(orderedSuggestionGroups({ ...start, atPromptStart: false }, suggestions, "init")[0].rows[0].source, "pack");
});

test("A caret inside a slash token uses only the text through that caret", () => {
  assert.deepEqual(detectComposerTrigger("  /review after", 5, 5), {
    kind: "slash", query: "re", rangeStart: 2, rangeEnd: 5, atPromptStart: true,
  });
});

test("Dollar skills and inline slashes require a whitespace boundary and a collapsed caret", () => {
  assert.deepEqual(detectComposerTrigger("📄 use\n$re", 10, 10), {
    kind: "skill", query: "re", rangeStart: 7, rangeEnd: 10, atPromptStart: false,
  });
  assert.deepEqual(detectComposerTrigger("add /", 5, 5), {
    kind: "slash", query: "", rangeStart: 4, rangeEnd: 5, atPromptStart: false,
  });
  for (const text of ["src/dir", "some$cash", "ordinary"]) assert.equal(detectComposerTrigger(text, text.length, text.length), null);
  assert.equal(detectComposerTrigger("/review", 1, 4), null);
  assert.equal(detectComposerTrigger("/review", 8, 8), null);
});

test("Paths and amounts stay ordinary text even when the caret is inside their token", () => {
  for (const [text, caret] of [
    ["/home/user/file", 15], ["/home/user/file", 4], ["open //host/file", 6], ["try ./file", 10],
    ["cost $100", 9], ["cost $100", 6], ["cost $3.5", 9],
  ] as const) assert.equal(detectComposerTrigger(text, caret, caret), null, text);
  assert.equal(detectComposerTrigger("cost $tdd", 9, 9)?.query, "tdd");
});

test("File mentions start at whitespace, accept directory separators and use only the query left of a collapsed caret", () => {
  const text = "read\n@client/src/other";
  const start = text.indexOf("other");
  assert.deepEqual(detectComposerTrigger(text, start, start), {
    kind: "file", query: "client/src/", rangeStart: 5, rangeEnd: start, atPromptStart: false,
  });
  assert.deepEqual(detectComposerTrigger("@", 1, 1), { kind: "file", query: "", rangeStart: 0, rangeEnd: 1, atPromptStart: true });
  for (const text of ["dev@example.com", "prefix@src", "(@path", "path/dir@file"]) {
    assert.equal(detectComposerTrigger(text, text.length, text.length), null);
  }
  assert.equal(detectComposerTrigger("@file", 1, 4), null);
});

test("File insertion preserves the text on the right and quotes paths that need it", () => {
  for (const [text, path, expected, caret] of [
    ["look @srTAIL", "src/index.ts", "look @src/index.ts TAIL", 19],
    ["look @sr tail", "src/two words", 'look @"src/two words" tail', 22],
    ["look @sr\nnext", "src", "look @src \nnext", 10],
  ] as const) {
    const trigger = detectComposerTrigger(text, 8, 8)!;
    assert.deepEqual(insertSuggestion(text, trigger, { kind: "file", path }), { text: expected, caret });
  }
});

test("Only a prompt-opening slash offers commands, while every skill menu preserves backend order", () => {
  const catalog: ConversationSuggestions = {
    commands: [{ name: "status", description: "Inspect status" }, { name: "clear", description: "Clear context" }],
    skills: [{ name: "triage", description: "Classify", source: "project" }, { name: "audit", description: "Inspect", source: "user" }],
  };
  const slash: ComposerTrigger = { kind: "slash", query: "", rangeStart: 0, rangeEnd: 1, atPromptStart: true };
  const groups = orderedSuggestionGroups(slash, catalog);
  assert.deepEqual(groups.map(group => group.label), ["Commands", "Skills"]);
  assert.deepEqual(groups[0].rows, [
    { kind: "command", name: "status", description: "Inspect status", source: "builtIn" },
    { kind: "command", name: "clear", description: "Clear context", source: "builtIn" },
  ]);
  assert.deepEqual(groups[1].rows, [
    { kind: "skill", name: "triage", description: "Classify", source: "project" },
    { kind: "skill", name: "audit", description: "Inspect", source: "user" },
  ]);
  for (const trigger of [{ ...slash, kind: "skill" as const }, { ...slash, atPromptStart: false }]) {
    assert.deepEqual(orderedSuggestionGroups(trigger, catalog), [groups[1]]);
  }
});

test("Ranking ignores case and prefers exact, prefix, word, substring, description and subsequence matches", () => {
  const catalog: ConversationSuggestions = { commands: [], skills: [
    ["cold-start", ""], ["other", "An unrelated skill"], ["lint", "Find LOG messages"],
    ["analoGue", ""], ["project-logs", ""], ["LOGBook", ""], ["log", ""], ["loose-gap", ""],
  ].map(([name, description]) => ({ name, description, source: "pack" })) };
  const trigger: ComposerTrigger = { kind: "skill", query: "LoG", rangeStart: 0, rangeEnd: 4, atPromptStart: true };
  assert.deepEqual(orderedSuggestionGroups(trigger, catalog)[0].rows.map(skill => skill.name),
    ["log", "LOGBook", "project-logs", "analoGue", "lint", "loose-gap"]);
});

test("Completion uses the target CLI prefix, preserves the surrounding message and leaves the caret after its space", () => {
  const text = "task: $re later";
  const trigger = detectComposerTrigger(text, 9, 9)!;
  const skill = { kind: "skill", name: "review", description: "Review edits", source: "user" } as const;
  const command = { kind: "command", name: "review", description: "Review edits", source: "builtIn" } as const;
  for (const cli of ["claude", "agy", null, undefined] as const) {
    assert.equal(insertionPrefix("skill", cli), "/");
    assert.deepEqual(insertSuggestion(text, trigger, skill, cli), { text: "task: /review later", caret: 14 });
  }
  assert.equal(insertionPrefix("skill", "codex"), "$");
  assert.deepEqual(insertSuggestion(text, trigger, skill, "codex"), { text: "task: $review later", caret: 14 });
  for (const cli of ["codex", "claude", "agy", null] as const) {
    assert.equal(insertionPrefix("command", cli), "/");
    assert.deepEqual(insertSuggestion("/rev", detectComposerTrigger("/rev", 4, 4)!, command, cli), { text: "/review ", caret: 8 });
  }
});

test("A match starting at a word boundary stays ahead of an infix even across a second word", () => {
  const commands = [
    { name: "decode-review", description: "" }, { name: "apply-code-review", description: "" }, { name: "listCode-review", description: "" },
  ];
  const trigger = detectComposerTrigger("/code-r", 7, 7);
  assert.ok(trigger?.kind === "slash");
  assert.deepEqual(orderedSuggestionGroups(trigger, { commands, skills: [] })[0].rows.map(item => item.name),
    ["apply-code-review", "listCode-review", "decode-review"]);
});

test("The first visible group supplies the strongest default completion, with Commands winning ties", () => {
  const catalog: ConversationSuggestions = {
    commands: [{ name: "review", description: "Review TDD coverage" }],
    skills: [{ name: "tdd-workflow", description: "Review tests", source: "pack" }, { name: "tdd", description: "Test first", source: "user" }],
  };
  const groupedNames = (query: string) => {
    const trigger = detectComposerTrigger("/" + query, query.length + 1, query.length + 1);
    assert.ok(trigger?.kind === "slash");
    return orderedSuggestionGroups(trigger, catalog).map(group => [group.label, ...group.rows.map(row => row.name)]);
  };
  assert.deepEqual(groupedNames("tdd"), [["Skills", "tdd", "tdd-workflow"], ["Commands", "review"]]);
  assert.deepEqual(groupedNames("review"), [["Commands", "review"], ["Skills", "tdd-workflow"]]);
  assert.deepEqual(groupedNames(""), [["Commands", "review"], ["Skills", "tdd-workflow", "tdd"]]);
  assert.deepEqual(groupedNames("zz"), []);
  catalog.skills.push({ name: "review", description: "Review notes", source: "user" });
  assert.deepEqual(groupedNames("review"), [["Commands", "review"], ["Skills", "review", "tdd-workflow"]]);
});

test("packName matching ranks after name matches, before description matches, and orders exact/prefix/word/substring/subsequence", () => {
  const catalog: ConversationSuggestions = {
    commands: [],
    skills: [
      { name: "desc-hit", description: "Uses matt helpers for reviews.", source: "user" },
      { name: "subseq-pack", description: "Other", source: "pack", packName: "my-audit-team-tools" },
      { name: "infix-pack", description: "Other", source: "pack", packName: "formatted-skills" },
      { name: "word-pack", description: "Other", source: "pack", packName: "team-matt-tools" },
      { name: "prefix-pack", description: "Other", source: "pack", packName: "matt-pocock" },
      { name: "exact-pack", description: "Other", source: "pack", packName: "Matt" },
      { name: "name-infix", description: "Other", source: "pack", packName: "unrelated" },
      { name: "formattool", description: "Other", source: "user" },
    ],
  };
  const slashTrigger = detectComposerTrigger("/MATT", 5, 5)!;
  assert.equal(slashTrigger.kind, "slash");
  assert.deepEqual(
    orderedSuggestionGroups(slashTrigger, catalog)[0].rows.map(item => item.name),
    ["formattool", "exact-pack", "prefix-pack", "word-pack", "infix-pack", "desc-hit", "subseq-pack"],
  );
  const dollarTrigger = detectComposerTrigger("run $matt", 9, 9)!;
  assert.equal(dollarTrigger.kind, "skill");
  assert.deepEqual(
    orderedSuggestionGroups(dollarTrigger, catalog)[0].rows.map(item => item.name),
    ["formattool", "exact-pack", "prefix-pack", "word-pack", "infix-pack", "desc-hit", "subseq-pack"],
  );
  const subseqCatalog: ConversationSuggestions = {
    commands: [],
    skills: [
      { name: "desc-subseq", description: "makes pretty kits", source: "user" },
      { name: "pack-subseq", description: "unrelated", source: "pack", packName: "matt-pocock" },
      { name: "map-kit", description: "unrelated", source: "user" },
    ],
  };
  const fuzzy = detectComposerTrigger("/mpk", 4, 4)!;
  assert.equal(fuzzy.kind, "slash");
  assert.deepEqual(
    orderedSuggestionGroups(fuzzy, subseqCatalog)[0].rows.map(item => item.name),
    ["map-kit", "pack-subseq", "desc-subseq"],
  );
});

test("orderedSuggestionGroups keeps packName only for pack skills so non-pack items cannot match hidden packName", () => {
  const catalog: ConversationSuggestions = {
    commands: [],
    skills: [
      { name: "pack-tool", description: "Shared helper", source: "pack", packName: "  ops-pack  " },
      { name: "user-tool", description: "Personal helper", source: "user", packName: "ops-pack" },
      { name: "project-tool", description: "Repo helper", source: "project", packName: "ops-pack" },
    ],
  };
  const allTrigger = detectComposerTrigger("/", 1, 1)!;
  assert.equal(allTrigger.kind, "slash");
  const allRows = orderedSuggestionGroups(allTrigger, catalog)[0].rows;
  assert.deepEqual(
    allRows.map(row => [row.name, row.packName]),
    [["pack-tool", "ops-pack"], ["user-tool", undefined], ["project-tool", undefined]],
  );
  const queryTrigger = detectComposerTrigger("/ops-pack", 9, 9)!;
  assert.equal(queryTrigger.kind, "slash");
  assert.deepEqual(
    orderedSuggestionGroups(queryTrigger, catalog)[0].rows.map(row => row.name),
    ["pack-tool"],
  );
});
