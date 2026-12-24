import assert from "node:assert/strict";
import test from "node:test";
import type { DesktopRelease, DesktopUpdateState } from "../src/desktop-updater-api";
import type { ControlInfo, Machine, Plugin, SkillPack, Snapshot } from "../src/generated/contract";
import { fingerprint } from "../src/machine-api";
import type { ModelVerification } from "../src/model-spec";
import {
  computeFleetKpis,
  computeNeedsAttention,
  groupSearchHits,
  machineAttentionCount,
  modelTargetKey,
  pluginHealthSummary,
  searchSettingsEntities,
  type FleetContext,
  type TriageItem,
} from "../src/settings-fleet";

const FORBIDDEN_SECONDARY_CTA = /\b(rescan|retry|install|pin|download)\b/i;

function assertTriageSecondaryInvariants(items: TriageItem[]) {
  for (const item of items) {
    if (!item.secondaryTarget) continue;
    const message = `Triage secondary button "${item.secondaryCta ?? ""}" only navigates and must not claim an executable action or duplicate primary navigate target`;
    assert.equal(FORBIDDEN_SECONDARY_CTA.test(item.secondaryCta ?? ""), false, message);
    if (item.action.kind === "navigate") {
      assert.notDeepEqual(item.secondaryTarget, item.action.target, message);
    }
  }
}

const controlInfo: ControlInfo = {
  controlVersion: "0.14.2",
  buildCommit: "abc123456789",
  buildChannel: "stable",
  contractVersion: "sha256:0123456789abcdef",
  controlHostName: "dev-linux-01",
  controlMachineId: "machine:ctrl-hc-raw-9999",
};

const expectedTrp = fingerprint(controlInfo)!;

const release: DesktopRelease = {
  version: "0.14.2",
  channel: "stable",
  tag: "v0.14.2",
  publishedAt: "2026-12-20T09:00:00Z",
  notes: "Refreshed Settings layout.",
  contractVersion: controlInfo.contractVersion,
  asset: { filename: "Troupe-0.14.2-darwin-arm64.dmg", size: 50_000_000, sha256: "a".repeat(64) },
  downloadUrl: "https://example.org/Troupe.dmg",
  releaseUrl: "https://example.org/releases/v0.14.2",
};

function baseSnapshot(): Snapshot {
  const mControl: Machine = {
    id: "machine:dev",
    hcMachineId: "hc-secret-dev-01",
    config: { name: "dev-linux-01", canSleep: false, profileId: "mp:linux" },
    address: { kind: "control" },
    connection: "online",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    trpVersion: expectedTrp,
    trpManaged: true,
    setup: { kind: "ready" },
    toolHealth: [],
    cliHealth: [
      {
        cli: "codex",
        version: "0.39.0",
        versionStatus: "supported",
        login: "loggedIn",
        profiles: ["work"],
        models: [{ model: "gpt-5.4", levels: ["low", "medium", "high", "xhigh"] }],
      },
      {
        cli: "agy",
        version: "1.18.0",
        versionStatus: "supported",
        login: "loggedIn",
        models: [{ model: "gemini-3.1-pro-xhigh", levels: [] }],
      },
    ],
  };

  const mGpu: Machine = {
    id: "machine:gpu",
    hcMachineId: "hc-secret-gpu-02",
    config: { name: "gpu-box-02", canSleep: false, profileId: null },
    address: { kind: "ssh", host: "gpu-02" },
    connection: "online",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    trpVersion: "0.14.1+000000000000.stable.0123456789abcdef",
    trpManaged: true,
    setup: { kind: "confirmInstall", tools: [{ tool: "trp", minimumVersion: "0.14.2", currentVersion: "0.14.1" }] },
    toolHealth: [],
    cliHealth: [
      {
        cli: "claude",
        version: "1.0.32",
        versionStatus: "belowBaseline",
        login: "loggedOut",
        models: [],
      },
      {
        cli: "codex",
        version: "0.38.0",
        versionStatus: "belowBaseline",
        login: "loggedIn",
        models: [{ model: "gpt-5.4", levels: ["high"] }],
      },
    ],
  };

  const mOffline: Machine = {
    id: "machine:arm",
    hcMachineId: "hc-secret-arm-03",
    config: { name: "staging-arm", canSleep: true, profileId: "mp:deleted" },
    address: { kind: "ssh", host: "arm-stage" },
    connection: "offline",
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    trpVersion: "0.14.0",
    trpManaged: true,
    setup: { kind: "ready" },
    toolHealth: [],
    cliHealth: [],
  };

  const linear: Plugin = {
    id: "plugin:linear",
    config: {
      name: "Linear",
      endpoint: { kind: "http", url: "https://mcp.linear.app/mcp", headerEnv: {} },
      auth: { kind: "oauth" },
      roles: { kind: "all" },
    },
    checks: [
      { machineId: "machine:hc-secret-dev-01", cli: "claude", status: "ready", loggedIn: true },
      { machineId: "machine:dev", cli: "codex", status: "ready", loggedIn: true },
      { machineId: "machine:dev", cli: "agy", status: "unsupported" },
      { machineId: "machine:hc-secret-gpu-02", cli: "claude", status: "loginRequired" },
      { machineId: "machine:gpu", cli: "codex", status: "ready", loggedIn: true },
      { machineId: "machine:gpu", cli: "agy", status: "unsupported" },
      { machineId: "machine:arm", cli: "claude", status: "loginRequired" },
    ],
  };

  const github: Plugin = {
    id: "plugin:github",
    config: {
      name: "GitHub",
      endpoint: { kind: "http", url: "https://api.githubcopilot.com/mcp/", headerEnv: { Authorization: "GITHUB_MCP_TOKEN" } },
      auth: {
        kind: "pat",
        envNames: ["GITHUB_MCP_TOKEN"],
        credentialFiles: [{ machineId: "machine:hc-secret-dev-01", path: "/home/dev/.config/troupe/github.env" }],
      },
      roles: { kind: "selected", roleIds: ["role:rd"] },
    },
    missingMachines: ["machine:hc-secret-gpu-02", "machine:arm"],
    checks: [
      { machineId: "machine:dev", cli: "claude", status: "ready" },
      { machineId: "machine:dev", cli: "codex", status: "ready" },
      { machineId: "machine:dev", cli: "agy", status: "ready" },
      { machineId: "machine:gpu", cli: "claude", status: "missing" },
      { machineId: "machine:gpu", cli: "codex", status: "missing" },
      { machineId: "machine:gpu", cli: "agy", status: "missing" },
    ],
  };

  const engPack: SkillPack = {
    id: "pack:eng",
    config: {
      name: "troupe-engineering",
      source: { kind: "git", url: "https://github.com/CuddlerAI/troupe-skills.git" },
      enabledSkills: ["tdd", "code-review"],
      lockedCommit: "8f4c21a99999",
    },
    availableCommit: "b91e04d11111",
    skills: [
      { name: "tdd", description: "", path: "skills/tdd/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
      { name: "code-review", description: "", path: "skills/code-review/SKILL.md", enabled: true, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
      { name: "ui-audit", description: "", path: "skills/ui-audit/SKILL.md", enabled: false, manualOnly: false, fileCount: 1, totalBytes: 64, scriptPaths: [], executablePaths: [], externalRefs: [] },
    ],
    installations: [],
    teamIds: ["team:core"],
  };

  return {
    archives: [],
    machines: [mControl, mGpu, mOffline],
    cliProfiles: [
      {
        id: "cli:dev-gpt",
        config: { name: "dev-linux-01 · gpt-5.4 · high", machineId: "machine:dev", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [] },
      },
      {
        id: "cli:dev-work",
        config: { name: "dev-linux-01 · gpt-5.4 · high (work)", machineId: "machine:hc-secret-dev-01", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: ["-p", "work", "--sandbox", "workspace-write"] },
      },
      {
        id: "cli:dev-agy",
        config: { name: "dev-linux-01 · gemini-3.1-pro · xhigh", machineId: "machine:dev", cli: "agy", model: "gemini-3.1-pro-xhigh", reasoning: null, flags: [] },
      },
      {
        id: "cli:gpu-gpt",
        config: { name: "gpu-box-02 · gpt-5.4 · high", machineId: "machine:hc-secret-gpu-02", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: [] },
      },
      {
        id: "cli:shared",
        config: { name: "Shared model", machineId: null, cli: "codex", model: "gpt-5.4-mini", reasoning: "medium", flags: [] },
      },
    ],
    machineProfiles: [
      { id: "mp:linux", config: { name: "Dev Linux", skills: [{ packId: "pack:eng", skill: "tdd" }] } },
    ],
    skillPacks: [engPack],
    plugins: [linear, github],
    teams: [
      { id: "team:core", projectId: null, config: { name: "Core Engineering", roles: [] } },
      { id: "team:proj-only", projectId: "project:1", config: { name: "Local Override Team", roles: [] } },
    ],
    roles: [
      { id: "role:rd", config: { name: "RD", instructions: "Build software", writesCode: true } },
      { id: "role:reviewer", config: { name: "Reviewer", instructions: "Review PRs", writesCode: false } },
    ],
    projects: [],
    managers: [],
    sessions: [],
    worktrees: [],
    panes: [],
    unrecognizedTerminals: [],
  };
}

test("computeFleetKpis aggregates machines, normalized alias verifications, plugins and skills accurately", () => {
  const snapshot = baseSnapshot();
  const verifications: Record<string, ModelVerification> = {
    [modelTargetKey({ machineId: "machine:dev", cli: "codex", model: "gpt-5.4", reasoning: "high" })]: { ok: true, latencyMs: 620 },
    [modelTargetKey({ machineId: "machine:dev", cli: "codex", model: "gpt-5.4", reasoning: "high", flags: ["-p", "work", "--sandbox", "workspace-write"] })]: { ok: true, latencyMs: 740 },
    [modelTargetKey({ machineId: "machine:dev", cli: "agy", model: "gemini-3.1-pro-xhigh", reasoning: null })]: { ok: true, latencyMs: 510 },
    [modelTargetKey({ machineId: "machine:gpu", cli: "codex", model: "gpt-5.4", reasoning: "high" })]: { ok: false, detail: "Rate limit 429" },
  };
  const updateState: DesktopUpdateState = { currentVersion: "0.14.1", status: "available", update: release };
  const ctx: FleetContext = {
    snapshot,
    controlMachineId: controlInfo.controlMachineId ?? null,
    controlInfo,
    verifications,
    routes: {
      localHc: { supported: false, version: "0.1.20" },
      desktopRegs: { "machine:gpu": { kind: "login" } },
    },
    updateState,
    controlName: "troupe-lab",
    controlVersion: controlInfo.controlVersion,
  };

  const kpis = computeFleetKpis(ctx);
  assert.equal(kpis.onlineMachines, 2);
  assert.equal(kpis.totalMachines, 3);
  assert.equal(kpis.totalCliProfiles, 5);
  assert.equal(kpis.enabledModels, 4);
  assert.equal(kpis.verifiedModels, 3);
  assert.equal(kpis.failedModels, 1);
  assert.equal(kpis.skillPacksCount, 1);
  assert.equal(kpis.machineProfilesCount, 1);
  assert.equal(kpis.unprofiledMachines, 2);
  assert.equal(kpis.pluginCount, 2);
  assert.equal(kpis.pluginChecksHealthy, 6);
  assert.equal(kpis.pluginChecksTotal, 10);
  assert.equal(kpis.pluginChecksWarn, 4);
  assert.equal(kpis.systemNotices, 1);

  const ghSummary = pluginHealthSummary(snapshot, snapshot.plugins[1]);
  assert.deepEqual(ghSummary, { ok: 3, warn: 3, total: 6 });

  const allTriage = computeNeedsAttention(ctx);
  const expectedGpuWarns = allTriage.filter(item => item.domain === "Machines" && item.machineId === "machine:gpu").length;
  assert.equal(machineAttentionCount(ctx, snapshot.machines[1]), expectedGpuWarns);
  assert.equal(machineAttentionCount(ctx, snapshot.machines[2]), 0);
  const sumPerMachine = snapshot.machines.reduce((sum, machine) => sum + machineAttentionCount(ctx, machine, allTriage), 0);
  const localHcCount = allTriage.some(item => item.id === "local-hc") ? 1 : 0;
  assert.equal(sumPerMachine + localHcCount, kpis.machineNotices);
});

test("computeNeedsAttention covers all domains, normalizes hcMachineId aliases, and never leaks hcMachineId", () => {
  const snapshot = baseSnapshot();
  const verifications: Record<string, ModelVerification> = {
    [modelTargetKey({ machineId: "machine:gpu", cli: "codex", model: "gpt-5.4", reasoning: "high" })]: { ok: false, detail: "Rate limit 429" },
  };
  const updateState: DesktopUpdateState = { currentVersion: "0.14.1", status: "available", update: release };
  const ctx: FleetContext = {
    snapshot,
    controlMachineId: controlInfo.controlMachineId ?? null,
    controlInfo,
    verifications,
    routes: {
      localHc: { supported: false, version: "0.1.20" },
      desktopRegs: { "machine:gpu": { kind: "login" } },
    },
    updateState,
    controlVersion: controlInfo.controlVersion,
  };

  const items = computeNeedsAttention(ctx);
  const byId = new Map(items.map(item => [item.id, item]));

  assert.equal(byId.get("local-hc")?.domain, "Machines");
  assert.equal(byId.get("install:machine:gpu")?.action.kind, "confirmInstall");
  assert.equal(byId.get("route:machine:gpu")?.domain, "Machines");
  assert.equal(byId.get("cli-login:machine:gpu:claude")?.action.kind, "copyLoginCommand");
  assert.match(byId.get("cli-login:machine:gpu:claude")?.detail ?? "", /below baseline/);
  assert.equal(byId.get("cli-ver:machine:gpu:codex")?.domain, "Machines");
  assert.equal(byId.get("cli-ver:machine:gpu:codex")?.cta, "Rescan");
  assert.deepEqual(byId.get("cli-ver:machine:gpu:codex")?.action, { kind: "rescanMachine", machineId: "machine:gpu" });
  assert.equal(byId.get("cli-ver:machine:gpu:codex")?.secondaryCta, "Open machine");
  assert.deepEqual(byId.get("cli-ver:machine:gpu:codex")?.secondaryTarget, { tab: "machines", machineId: "machine:gpu" });
  assert.ok(items.some(item => item.id.startsWith("verify:") && item.action.kind === "retestModel" && item.title.includes("gpu-box-02")));
  assert.equal(byId.get("mp:machine:gpu")?.action.kind, "assignMachineProfile");
  assert.deepEqual(byId.get("mp:machine:gpu")?.secondaryTarget, { tab: "skills", skillsSub: "profiles", entityId: "mp:linux" });
  assert.equal(byId.get("mp:machine:arm")?.domain, "Skills");
  assert.match(byId.get("mp:machine:arm")?.title ?? "", /deleted/);
  assert.equal(byId.get("pack:pack:eng")?.action.kind, "pinSkillPack");
  assert.deepEqual(byId.get("pack:pack:eng")?.secondaryTarget, { tab: "skills", skillsSub: "packs", entityId: "pack:eng" });
  assert.equal(byId.get("pl-oauth:plugin:linear:machine:gpu:claude")?.domain, "Plugins");
  assert.deepEqual(byId.get("pl-oauth:plugin:linear:machine:gpu:claude")?.action, {
    kind: "navigate",
    target: { tab: "plugins", entityId: "plugin:linear", pluginTab: "health", pluginLogin: { machineId: "machine:gpu", cli: "claude" } },
  });
  assert.equal(byId.get("pl-missing:plugin:github:machine:gpu")?.domain, "Plugins");
  assert.deepEqual(byId.get("pl-missing:plugin:github:machine:gpu")?.action, {
    kind: "navigate",
    target: { tab: "plugins", entityId: "plugin:github", pluginTab: "config" },
  });
  assert.equal(byId.has("pl-missing:plugin:github:machine:dev"), false);
  assert.equal(byId.has("pl-oauth:plugin:linear:machine:arm:claude"), false);
  assert.equal(byId.get("update:desktop")?.domain, "System");
  assert.equal(byId.get("update:desktop")?.action.kind, "downloadDesktopUpdate");

  assertTriageSecondaryInvariants(items);
  assertTriageSecondaryInvariants(computeNeedsAttention({
    ...ctx,
    snapshot: { ...snapshot, machineProfiles: [] },
  }));

  for (const item of items) {
    assert.equal(item.title.includes("hc-secret-"), false, `Leaked hcMachineId in title: ${item.title}`);
    assert.equal(item.detail.includes("hc-secret-"), false, `Leaked hcMachineId in detail: ${item.detail}`);
  }
});

test("computeNeedsAttention flags pending trp update on online ready machines and returns empty when fleet is healthy", () => {
  const snapshot = baseSnapshot();
  const readyPending: Machine = {
    ...snapshot.machines[1],
    config: { ...snapshot.machines[1].config, profileId: "mp:linux" },
    setup: { kind: "ready" },
    cliHealth: [],
  };
  const pendingCtx: FleetContext = {
    snapshot: { ...snapshot, machines: [readyPending], cliProfiles: [], plugins: [], skillPacks: [] },
    controlMachineId: null,
    controlInfo,
    verifications: {},
  };
  const pendingItems = computeNeedsAttention(pendingCtx);
  assert.equal(pendingItems.length, 1);
  assert.equal(pendingItems[0].id, "trp:machine:gpu");
  assert.equal(pendingItems[0].action.kind, "rescanMachine");

  const healthyCtx: FleetContext = {
    snapshot: {
      ...snapshot,
      machines: [snapshot.machines[0]],
      cliProfiles: [snapshot.cliProfiles[0]],
      plugins: [{ ...snapshot.plugins[0], checks: [{ machineId: "machine:dev", cli: "claude", status: "ready", loggedIn: true }, { machineId: "machine:dev", cli: "codex", status: "ready", loggedIn: true }, { machineId: "machine:dev", cli: "agy", status: "unsupported" }] }],
      skillPacks: [{ ...snapshot.skillPacks[0], availableCommit: null }],
    },
    controlMachineId: controlInfo.controlMachineId ?? null,
    controlInfo,
    verifications: {
      [modelTargetKey({ machineId: "machine:dev", cli: "codex", model: "gpt-5.4", reasoning: "high" })]: { ok: true, latencyMs: 400 },
    },
    updateState: { currentVersion: "0.14.2", status: "upToDate" },
  };
  assert.deepEqual(computeNeedsAttention(healthyCtx), []);
});

test("short appearance substrings rank matching Machines ahead of the Appearance shortcut", () => {
  const snapshot = baseSnapshot();
  snapshot.machines[0].config.name = "arctic-studio";
  const hits = searchSettingsEntities({ snapshot, controlMachineId: null, controlInfo, verifications: {} }, "ar");
  const machine = hits.findIndex(hit => hit.group === "Machines" && hit.title === "arctic-studio");
  assert.ok(machine >= 0 && hits.findIndex(hit => hit.id === "nav:appearance") > machine,
    "Place Appearance after matching entities for short Settings queries");
});

test("searchSettingsEntities covers all entity groups, flags, skills and never leaks hcMachineId", () => {
  const snapshot = baseSnapshot();
  const ctx: FleetContext = {
    snapshot,
    controlMachineId: controlInfo.controlMachineId ?? null,
    controlInfo,
    verifications: {},
    controlName: "troupe-lab",
    controlVersion: controlInfo.controlVersion,
  };

  assert.deepEqual(searchSettingsEntities(ctx, "   "), []);

  const overviewHits = searchSettingsEntities(ctx, "overview");
  assert.ok(overviewHits.some(hit => hit.target.tab === "overview"));

  const machineHits = searchSettingsEntities(ctx, "gpu-box-02");
  assert.ok(machineHits.some(hit => hit.group === "Machines" && hit.target.tab === "machines" && hit.target.machineId === "machine:gpu"));

  const flagHits = searchSettingsEntities(ctx, "workspace-write");
  assert.ok(flagHits.some(hit => hit.group === "CLI Profiles" && hit.title.includes("-p work") && hit.target.machineId === "machine:dev"));

  const pluginHits = searchSettingsEntities(ctx, "linear");
  assert.ok(pluginHits.some(hit => hit.group === "Plugins" && hit.target.tab === "plugins" && hit.target.pluginTab === "config"));

  const skillHits = searchSettingsEntities(ctx, "ui-audit");
  assert.ok(skillHits.some(hit => hit.group === "Skill Packs" && hit.title === "troupe-engineering" && hit.target.tab === "skills" && hit.target.skillsSub === "packs" && hit.target.entityId === "pack:eng"));

  const mpHits = searchSettingsEntities(ctx, "Dev Linux");
  assert.ok(mpHits.some(hit => hit.group === "Machine Profiles" && hit.target.tab === "skills" && hit.target.skillsSub === "profiles" && hit.target.entityId === "mp:linux"));

  for (const query of ["Core Engineering", "Local Override Team", "template", "organization", "teams"]) {
    assert.deepEqual(searchSettingsEntities(ctx, query), [], query + " must not surface a retired Settings entry");
  }
  assert.ok(searchSettingsEntities(ctx, "roles").some(hit => hit.id === "nav:roles" && hit.target.tab === "roles"));

  const roleHits = searchSettingsEntities(ctx, "Reviewer");
  assert.ok(roleHits.some(hit => hit.group === "Roles" && hit.target.tab === "roles" && hit.target.roleId === "role:reviewer"));

  const importHits = searchSettingsEntities(ctx, "markdown");
  assert.ok(importHits.some(hit => hit.group === "Roles" && hit.target.tab === "roles" && hit.target.openImport === true));

  for (const query of ["theme", "Appearance", "light", "Dark", "auto", "dark mode", "light theme", "auto theme",
    "Light mode", "AUTO mode", "appearance settings", "change theme"]) {
    const hit = searchSettingsEntities(ctx, query).find(item => item.title === "Appearance");
    assert.equal(hit?.group, "Interface", "Group Appearance with Interface for " + query);
    assert.deepEqual(hit?.target, { tab: "appearance" }, "Open Appearance from Settings search for " + query);
  }

  const browsers = [{ name: "Google Chrome", shortName: "Chrome" }, { name: "Dia", shortName: "Dia" }];
  for (const query of ["browser", "default browser", "link", "Links", "split pane", "External", "Chrome", "Google Chrome", "Dia"]) {
    const hit = searchSettingsEntities(ctx, query, browsers).find(item => item.title === "Browser");
    assert.equal(hit?.group, "Interface", "Show the Browser shortcut for " + query);
    assert.deepEqual(hit?.target, { tab: "browser" });
  }
  assert.ok(!searchSettingsEntities(ctx, "Dia").some(item => item.id === "nav:browser"));

  const sysHits = searchSettingsEntities(ctx, "pairing");
  assert.ok(sysHits.some(hit => hit.group === "System" && hit.target.tab === "system" && hit.sub.includes("troupe-lab")));

  const grouped = groupSearchHits(searchSettingsEntities(ctx, "dev"));
  assert.ok(grouped.length >= 2);
  for (const group of grouped) {
    for (const item of group.items) {
      assert.equal(item.title.includes("hc-secret-"), false);
      assert.equal(item.sub.includes("hc-secret-"), false);
    }
  }
});
