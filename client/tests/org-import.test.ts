import assert from "node:assert/strict";
import test from "node:test";
import type { CliProfile, ModelPreference } from "../src/generated/contract";
import { findOrgRoleConflict, matchOrgModelPreferences } from "../src/org-import";

const preferences: ModelPreference[] = [
  { cli: "codex", model: "gpt", reasoning: "high" },
  { cli: "codex", model: "gpt", reasoning: "low" },
  { cli: "codex", model: "gpt-next" },
  { cli: "agy", model: "gemini" },
];

test("matches each organization preference by CLI, model and reasoning, preferring a local or universal profile", () => {
  const config = { cli: "codex" as const, model: "gpt", reasoning: "high", flags: [], name: "GPT" };
  const remote: CliProfile = { id: "remote", config: { ...config, machineId: "machine:remote" } };
  const local = { id: "local", config: { ...config, machineId: "machine:desk" } };
  const universal = { id: "any", config };
  for (const preferred of [local, universal]) {
    assert.deepEqual(matchOrgModelPreferences(preferences, [remote, preferred], "machine:desk"), [
      { status: "exact", profileId: preferred.id },
      { status: "closest", profileId: preferred.id },
      { status: "fallback", profileId: preferred.id },
      { status: "unmatched", profileId: null },
    ]);
  }
  assert.deepEqual(matchOrgModelPreferences([preferences[0]], [remote,
    { ...universal, config: { ...config, reasoning: null } }], "machine:desk"), [{ status: "exact", profileId: "remote" }]);
});

test("role conflicts trim names and fold only ASCII case", () => {
  const roles = [{ id: "role:one", config: { name: "  RÉviewer ", instructions: "" } }];
  assert.equal(findOrgRoleConflict("rÉViEWER", roles)?.id, "role:one");
  assert.equal(findOrgRoleConflict("réviewer", roles), undefined);
});
