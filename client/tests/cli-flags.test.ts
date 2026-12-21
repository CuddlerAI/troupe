import assert from "node:assert/strict";
import test from "node:test";
import {
  formatFlags, formatProfileName, groupLabel, groupVariants, launchCommand, profileDiff, profileDisplayName, setCodexProfile, tokenizeFlags, validateFlags, variantConfigs,
} from "../src/cli-flags";
import type { Cli, Machine } from "../src/generated/contract";
import { modelGroups, targetKey } from "../src/machines-models";
import { buildModelOptions, filterModelOptions } from "../src/model-spec";

test("launch flags preserve token boundaries, literal punctuation and empty quoted values", () => {
  const tokens = ["--label", "two words", "a'b", 'a"b', "a\\b", "", "$HOME", "$(id)", "a;b"];
  assert.deepEqual(tokenizeFlags(formatFlags(tokens)), { tokens });
  assert.deepEqual(tokenizeFlags(' --a="one two"  three\\ four\t\'x\\y\' "" '), { tokens: ["--a=one two", "three four", "x\\y", ""] });
  assert.deepEqual(tokenizeFlags("   "), { tokens: [] });
  for (const raw of ['"open', "'open", "tail\\"]) assert.ok(tokenizeFlags(raw).error);
});

test("Codex presets normalize all four spellings and keep other arguments intact", () => {
  const rest = ["--label", "two words", "--profiles", "-c", "a=b"];
  for (const name of ["_1", "dev_1-2", "a".repeat(64)]) {
    for (const args of [["-p", name], ["--profile", name], ["--profile=" + name], ["-p" + name], ["-p=" + name]]) {
      assert.equal(validateFlags("codex", [...rest, ...args]).profile, name);
      assert.deepEqual(setCodexProfile([...args, ...rest], ""), rest);
      assert.deepEqual(setCodexProfile([...rest, ...args], "qa"), ["-p", "qa", ...rest]);
      for (const duplicate of [["-p", "dev"], ["-px"], ["--profile", name], ["--profile=qa"]]) {
        assert.match(validateFlags("codex", [...args, ...duplicate]).error!, /only one/);
      }
    }
  }
  assert.deepEqual(setCodexProfile(["-p", "--label", "work", "--profile=qa"], "test"), ["-p", "test", "--label", "work"]);
  for (const name of ["", " ", "-bad", "a/b", "a\\b", "a.b", "dev_1.2", "..", "é", "a".repeat(65), "qa\n"]) {
    assert.ok(validateFlags("codex", ["-p", name]).error, name);
    assert.ok(validateFlags("codex", ["--profile=" + name]).error, name);
  }
  for (const option of ["--profile", "-p", "-p="]) assert.ok(validateFlags("codex", [option]).error);
});

test("launch flags match the managed switches and control character rules for each CLI", () => {
  const managed: Record<Cli, string[]> = {
    codex: ["-C", "--cd", "-m", "--no-daemon"],
    claude: ["--settings", "--append-system-prompt-file", "--resume", "-r"],
    agy: ["--settings", "--conversation", "--resume", "-r"],
  };
  for (const cli of ["codex", "claude", "agy"] as const) {
    for (const flag of ["--model", ...managed[cli]]) {
      assert.ok(validateFlags(cli, [flag, "override"]).error, flag);
      assert.ok(validateFlags(cli, [flag + "=override"]).error, flag);
    }
    for (const token of ["", "   ", "a\0b", "a\tb", "a\nb", "a\u007fb", "a\u0085b"]) {
      assert.ok(validateFlags(cli, ["--label", token]).error);
    }
    assert.equal(validateFlags(cli, ["--models", "--label", "two words"]).error, undefined);
  }
  for (const token of ["-C/tmp", "-moverride"]) assert.ok(validateFlags("codex", [token]).error);
  assert.equal(validateFlags("codex", ["--dangerously-bypass-hook-trust", "--sandbox", "read-only", "--ask-for-approval=never"]).error, undefined);
  assert.equal(validateFlags("claude", ["-p", "--conversation"]).error, undefined);
  assert.equal(validateFlags("agy", ["--append-system-prompt-file"]).error, undefined);
});

test("names and command previews follow launch order, quoting and profile default reasoning", () => {
  const config = { cli: "codex" as const, model: "foo bar", flags: ["-p", "work"] };
  assert.equal(profileDisplayName("local", config), "local · foo bar (work)");
  const flags = [...config.flags, "--dangerously-bypass-hook-trust"];
  const command = launchCommand({ ...config, flags }).map(part => part.text).join(" ");
  assert.match(command, /^codex -p work .*--no-daemon -m 'foo bar' -c check_for_update_on_startup=false/);
  assert.equal(command.match(/--dangerously-bypass-hook-trust/g)?.length, 1);
  assert.ok(!command.includes("model_reasoning_effort"));
  assert.ok(launchCommand({ ...config, reasoning: "high" }).some(part => part.text.includes('model_reasoning_effort="high"')));
  for (const cli of ["claude", "agy"] as const) {
    const preview = launchCommand({ ...config, cli, flags: ["--verbose"] }).map(part => part.text).join(" ");
    assert.ok(preview.startsWith(cli + " --verbose --dangerously-skip-permissions --model 'foo bar' --settings"));
    assert.ok(preview.includes("--add-dir"));
    assert.equal(preview.includes("--append-system-prompt-file"), cli === "claude");
  }
});

test("default model groups, verification keys and searches distinguish flags on identical models", () => {
  const machine: Machine = { id: "machine:local", config: { name: "Local", canSleep: false }, address: { kind: "control" },
    connection: "online", setup: { kind: "ready" }, hcVersionStatus: "supported", toolHealth: [], cliHealth: [] };
  const target = { machineId: machine.id, model: "gpt", cli: "codex" as const, reasoning: "high" };
  const cliProfiles = [[], ["-p", "work"], ["-p", "qa"]].map((flags, i) => ({
    id: String(i), config: { ...target, flags, name: "Local" },
  }));
  const [row] = modelGroups(machine, cliProfiles, new Map()).get("codex")!.models.values();
  assert.deepEqual(row.profiles, [cliProfiles[0]]);
  assert.deepEqual(row.variants, cliProfiles.slice(1));
  assert.equal(targetKey(target), targetKey(cliProfiles[0].config));
  assert.equal(new Set(cliProfiles.map(p => targetKey(p.config))).size, 3);
  assert.notEqual(targetKey({ ...target, flags: ["a b"] }), targetKey({ ...target, flags: ["a", "b"] }));
  const options = buildModelOptions({ machines: [machine], cliProfiles }, null);
  assert.deepEqual(filterModelOptions(options, "WORK"), [options[1]]);
  assert.deepEqual(filterModelOptions(options, "-p"), options.slice(1));
});

test("empty profile values are rejected and consumed when switching presets", () => {
  for (const option of ["-p", "--profile"]) {
    const tokens = tokenizeFlags(option + ' ""').tokens;
    assert.ok(validateFlags("codex", tokens).error, "Reject an empty Codex profile name");
    assert.deepEqual(setCodexProfile(tokens, "acme-lab"), ["-p", "acme-lab"],
      "setCodexProfile must consume the empty value token when replacing " + option + ' ""');
    assert.deepEqual(setCodexProfile([...tokens, "--verbose"], ""), ["--verbose"]);
  }
});

test("hyphen-prefixed searches skip internal IDs but still match visible fields", () => {
  const cliProfiles = [
    { id: "cli-profile:default", config: { cli: "agy" as const, model: "gemini-high", name: "Standard", flags: [] } },
    { id: "cli-profile:work", config: { cli: "codex" as const, model: "gpt-5.4", name: "Custom-dev", flags: ["-p", "acme-lab"] } },
  ];
  const options = buildModelOptions({ machines: [], cliProfiles }, null, "dev-box");
  for (const [query, matches] of [["-p", [options[1]]], ["-high", [options[0]]], ["-5.4", [options[1]]],
    ["-dev", [options[1]]], ["-box", options], ["cli-profile:default", [options[0]]]] as const) {
    assert.deepEqual(filterModelOptions(options, query), matches,
      "Only exclude internal cli-profile IDs from hyphen searches, keep visible models and Machines searchable: " + query);
  }
});

const gpt = { model: "gpt", tiers: ["low", "high"], suffixTiers: false };
const work = { machineId: "worker", cli: "codex" as const, flags: ["-p", "work"] };

test("CLI Profile names round-trip short labels, automatic names, custom and suffix levels", () => {
  const configs = variantConfigs("Local", gpt, work, [null, "high", "custom", "high"], "  Lab ");
  assert.deepEqual(configs.map(item => item.config.name), ["Lab · default", "Lab · high", "Lab · custom"]);
  const profiles = configs.map(({ config }, i) => ({ id: String(i), config }));
  assert.equal(groupLabel("Local", gpt, profiles), "Lab");
  assert.equal(variantConfigs("Local", gpt, work, ["high"], "Lab")[0].config.name, "Lab");
  const automatic = variantConfigs("Local", gpt, work, [null, "high"], " ");
  assert.deepEqual(automatic.map(item => item.config.name), ["Local · gpt (work)", "Local · gpt · high (work)"]);
  for (const { config } of automatic) {
    assert.equal(groupLabel("Local", gpt, [{ id: "one", config }]), "");
    assert.equal(groupLabel("Local", gpt, [{ id: "one", config: { ...config, name: "-p work" } }]), "");
  }
  const agy = variantConfigs("Local", { ...gpt, model: "gemini", suffixTiers: true },
    { ...work, cli: "agy", flags: ["--verbose"] }, ["low", "high"], "Lab");
  assert.deepEqual(agy.map(({ config }) => [config.model, config.reasoning, config.name]),
    [["gemini-low", null, "Lab · low"], ["gemini-high", null, "Lab · high"]]);
});

test("CLI Profile diff retains bound IDs when flags or model change and deduplicates exact keys only", () => {
  const previous = variantConfigs("Local", gpt, work, ["high", "low", null], "A");
  const original = previous.map(({ tier }, i) => ({ tier, id: "bound-" + i }));
  const existing = previous.map(({ config }, i) => ({ id: original[i].id, config }));
  const other = { ...work, flags: ["--label", "a b"] };
  const next = variantConfigs("Local", { ...gpt, model: "next" }, other, ["high", null, "custom"], "B");
  const diff = profileDiff(existing, original, next);
  assert.deepEqual(diff.updates, [{ id: "bound-0", config: next[0].config }, { id: "bound-2", config: next[1].config }]);
  assert.deepEqual(diff.creates, [next[2]]);
  assert.deepEqual(diff.deletes, ["bound-1"]);
  const match = { id: "elsewhere", config: { ...next[0].config, name: "Other" } };
  assert.throws(() => profileDiff([...existing, match], original, next), /already uses these flags/);
  assert.deepEqual(profileDiff([match], [], next), {
    updates: [{ id: match.id, config: next[0].config }], creates: next.slice(1), deletes: [],
  });
  for (const change of [{ machineId: "other" }, { cli: "claude" as const }, { model: "gpt" }, { reasoning: "low" },
    { flags: [] }, { flags: ["--label", "a", "b"] }]) {
    const other = { id: "other", config: { ...match.config, ...change } };
    assert.deepEqual(profileDiff([other], [], next).creates, next);
  }
  const different = { ...match, config: { ...match.config, flags: ["--label", "a", "b"] } };
  assert.deepEqual(groupVariants([...existing, match, different, { ...match, config: { ...match.config, flags: [] } }]),
    [existing, [match], [different]]);
});

test("CLI Profile diff rejects a newly selected tier owned by another group after a flag change", () => {
  const [original] = variantConfigs("Local", gpt, work, ["high"], "Work");
  const desired = variantConfigs("Local", gpt, { ...work, flags: ["-p", "qa"] }, ["high", "xhigh"], "Work");
  const existing = [{ id: "work", config: original.config }, { id: "other", config: { ...desired[1].config, name: "QA" } }];
  assert.throws(() => profileDiff(existing, [{ id: "work", tier: "high" }], desired), /already uses these flags at xhigh/,
    "Editing a group must reject any matching tier owned by another group, never silently overwrite it");
});

test("CLI Profile diff checks every matching ID even when the original ID comes last", () => {
  const desired = variantConfigs("Local", gpt, work, ["high"], "Work");
  const existing = [{ id: "other", config: { ...desired[0].config, name: "Other" } }, { id: "work", config: desired[0].config }];
  assert.throws(() => profileDiff(existing, [{ id: "work", tier: "high" }], desired), /already uses these flags at high/,
    "Editing a group must reject a matching external ID even when an original ID follows it in the list");
});

test("formatProfileName preserves unflagged names, uses token boundaries and normalizes Codex -p automatic names", () => {
  const base = { cli: "codex" as const, model: "gpt-6.3-astra", reasoning: "max", machineId: "machine:gpu" };
  assert.equal(formatProfileName({ config: { ...base, name: "gpu-box-01 · gpt-6.3-astra · max", flags: [] } }),
    "gpu-box-01 · gpt-6.3-astra · max");
  assert.equal(formatProfileName({ config: { ...base, name: "Work · max", flags: ["-p", "custom"] } }),
    "Work · max · -p custom");
  assert.equal(formatProfileName({ config: { ...base, name: "custom · max", flags: ["-p", "custom"] } }),
    "custom · max · -p custom");
  assert.equal(formatProfileName({ config: { ...base, name: "gpu-box-01 · gpt-6.3-astra (--verbose)", flags: ["--verbose"] } }),
    "gpu-box-01 · gpt-6.3-astra (--verbose)");
  assert.equal(formatProfileName({ config: { ...base, name: "  ", flags: ["-p", "custom"] } }),
    "-p custom");
  assert.equal(formatProfileName({ config: { ...base, name: "dev-box · gpt-5.4", flags: ["-b"] } }),
    "dev-box · gpt-5.4 · -b");
  assert.equal(formatProfileName({ config: { ...base, name: "claude-opus-4-6", flags: ["-6"] } }),
    "claude-opus-4-6 · -6");
  assert.equal(formatProfileName({ config: { ...base, name: "Work -p dev2", flags: ["-p", "dev"] } }),
    "Work -p dev2 · -p dev");
  const autoCodex = profileDisplayName("gpu-box-01", { ...base, flags: ["-p", "custom"] });
  assert.equal(autoCodex, "gpu-box-01 · gpt-6.3-astra · max (custom)");
  assert.equal(formatProfileName({ config: { ...base, name: autoCodex, flags: ["-p", "custom"] } }),
    "gpu-box-01 · gpt-6.3-astra · max · -p custom");
  assert.equal(formatProfileName({ config: { ...base, name: autoCodex, flags: ["-p", "custom", "--verbose"] } }),
    "gpu-box-01 · gpt-6.3-astra · max (custom) · -p custom --verbose");
});
