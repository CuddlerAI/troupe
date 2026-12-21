import type {
  Entity, Machine, MachineProfile, PackSkill, SkillInstallation, SkillPack, SkillPackConfig, SkillSource, Team,
} from "../src/generated/contract";
import { FakeControl, FakeRpcError } from "./fake-control";

type Found = { name: string; path: string };
type Revision = { commit: string; found: Found[] };
const reserved = (name: string) => ["synced", "ship", "ship-local", "steward"].includes(name) || name.startsWith("anthropic-skills");
const sourceKey = (source: SkillSource) => source.kind === "git" ? source.url : source.path;

export function skillScenario() {
  const control = new FakeControl();
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const sources = new Map<string, Revision[]>();
  const packs = new Map<string, { config: SkillPackConfig; available: string | null; installations: SkillInstallation[] }>();
  let teams: Team[] = [];
  let created = 0;

  const revision = (source: SkillSource, commit: string) => sources.get(sourceKey(source))!.find(r => r.commit === commit)!;
  const head = (source: SkillSource) => sources.get(sourceKey(source))!.at(-1)!;
  const enabledElsewhere = (except?: string) => {
    const taken = new Map<string, string>();
    for (const [id, pack] of packs) if (id !== except) for (const name of pack.config.enabledSkills) taken.set(name, id);
    return taken;
  };
  const analyze = (found: Found[], enabled: string[], except?: string): PackSkill[] => {
    const taken = enabledElsewhere(except);
    return found.map(f => ({ name: f.name, path: f.path, enabled: enabled.includes(f.name),
      conflict: !/^[a-z0-9][a-z0-9._-]*$/.test(f.name) ? "invalidName" : reserved(f.name) ? "reserved"
        : found.filter(o => o.name === f.name).length > 1 ? "duplicate" : taken.get(f.name) ?? null }));
  };
  const admit = (found: Found[], enabled: string[], except?: string) => {
    for (const [i, name] of enabled.entries()) {
      if (enabled.indexOf(name) !== i) throw new FakeRpcError(`Skill enabled twice: ${name}`, -32602);
      if (!found.some(f => f.name === name)) throw new FakeRpcError(`Skill Pack does not contain ${name}`, -32602);
    }
    const names = [...new Set(analyze(found, enabled, except).filter(r => r.enabled && r.conflict).map(r => r.name))].sort();
    if (names.length) throw new FakeRpcError("Duplicate Skill name", 1004, { names });
  };
  const value = (id: string): SkillPack => {
    const pack = packs.get(id)!;
    return { id, config: pack.config, availableCommit: pack.available, installations: pack.installations,
      skills: analyze(revision(pack.config.source, pack.config.lockedCommit!).found, pack.config.enabledSkills, id),
      teamIds: teams.filter(team => team.config.roles.some(role => role.skills.some(s => s.packId === id))).map(team => team.id) };
  };
  const publishPacks = () => { for (const id of packs.keys()) publish({ resource: "skillPack", value: value(id) }); };

  control.handle("skillPack.preview", source => {
    const { commit, found } = head(source);
    return { commit, skills: analyze(found, []) };
  });
  control.handle("skillPack.create", config => {
    const locked = config.lockedCommit ?? head(config.source).commit;
    admit(revision(config.source, locked).found, config.enabledSkills);
    const id = `skill-pack:new${++created}`;
    packs.set(id, { config: { ...config, lockedCommit: locked }, available: null, installations: [] });
    publishPacks();
    return value(id);
  });
  control.handle("skillPack.update", ({ id, config }) => {
    const current = packs.get(id)!;
    if (JSON.stringify(current.config.source) !== JSON.stringify(config.source) || current.config.lockedCommit !== config.lockedCommit)
      throw new FakeRpcError("Source and pinned commit are read-only. Update with skillPack.pin.", -32602);
    admit(revision(config.source, config.lockedCommit!).found, config.enabledSkills, id);
    current.config = config;
    publishPacks();
    return value(id);
  });
  control.handle("skillPack.pin", ({ packId, commit }) => {
    const current = packs.get(packId)!;
    const { found } = revision(current.config.source, commit);
    const enabledSkills = current.config.enabledSkills.filter(name => found.some(f => f.name === name));
    admit(found, enabledSkills, packId);
    current.config = { ...current.config, enabledSkills, lockedCommit: commit };
    current.available = null;
    publishPacks();
    return value(packId);
  });
  control.handle("skillPack.delete", ({ id }) => {
    packs.delete(id);
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "skillPack", id } } });
    publishPacks();
    return null;
  });
  control.handle("team.update", ({ id, config }) => {
    const before = teams.find(t => t.id === id)!;
    const kept = new Set(before.config.roles.flatMap(role => role.skills.map(s => `${role.roleId}\n${s.packId}\n${s.skill}`)));
    for (const role of config.roles) for (const s of role.skills)
      if (!packs.has(s.packId) && !kept.has(`${role.roleId}\n${s.packId}\n${s.skill}`))
        throw new FakeRpcError(`Template deleted (${s.packId})`, -32004);
    const team = { ...before, config };
    teams = teams.map(t => t.id === id ? team : t);
    publish({ resource: "team", value: team });
    publishPacks();
    return team;
  });

  const machines = new Map<string, Machine>();
  const profiles = new Map<string, MachineProfile>();
  let syncFailure: string | undefined;
  let syncRejection: string | undefined;
  const saveMachine = (value: Machine) => {
    machines.set(value.id, value);
    publish({ resource: "machine", value });
  };
  const machine = (id: string, name: string, connection: Machine["connection"], profileId: string | null): Machine => ({ id,
    config: { name, canSleep: false, profileId }, address: { kind: "ssh", host: name }, hcMachineId: name, hcVersion: "0.1.22",
    hcVersionStatus: "supported", setup: { kind: "ready" }, connection, cliHealth: [], toolHealth: [] });
  for (const value of [
    { id: "machine-profile:common", config: { name: "Shared", skills: [
      { packId: "skill-pack:common", skill: "review" }, { packId: "skill-pack:common", skill: "deploy" }] } },
    { id: "machine-profile:plans", config: { name: "Plans only", skills: [{ packId: "skill-pack:plans", skill: "plan" }] } },
  ]) {
    profiles.set(value.id, value);
    publish({ resource: "machineProfile", value });
  }
  saveMachine(machine("machine:worker", "worker", "online", "machine-profile:common"));
  saveMachine(machine("machine:laptop", "laptop", "offline", "machine-profile:common"));
  saveMachine(machine("machine:spare", "spare", "online", null));
  const recomputeInstallations = (value: Machine) => {
    for (const pack of packs.values()) pack.installations = pack.installations.filter(row => row.machineId !== value.id);
    const profile = value.config.profileId ? profiles.get(value.config.profileId) : undefined;
    for (const { packId, skill } of profile?.config.skills ?? []) {
      const pack = packs.get(packId);
      if (pack?.config.enabledSkills.includes(skill))
        for (const cli of ["claude", "codex", "agy"] as const) pack.installations.push(install(skill, value.id, cli, "missing"));
    }
    publishPacks();
  };
  control.handle("machine.syncSkills", ({ machineId, profileId }) => {
    const current = machines.get(machineId)!;
    if (!profiles.has(profileId)) throw new FakeRpcError(`Template deleted (${profileId})`, -32004);
    if (syncRejection) throw new FakeRpcError(syncRejection, -32602);
    const saved = { ...current, config: { ...current.config, profileId } };
    saveMachine(saved);
    recomputeInstallations(saved);
    if (syncFailure) throw new FakeRpcError(syncFailure, -32603);
    return saved;
  });
  const rejectDeletedPacks = (skills: MachineProfile["config"]["skills"]) => {
    const gone = skills.find(selection => !packs.has(selection.packId));
    if (gone) throw new FakeRpcError(`Template deleted (${gone.packId})`, -32004);
  };
  control.handle("machineProfile.create", config => {
    rejectDeletedPacks(config.skills);
    const value = { id: `machine-profile:new${++created}`, config };
    profiles.set(value.id, value);
    publish({ resource: "machineProfile", value });
    return value;
  });
  control.handle("machineProfile.update", ({ id, config }) => {
    rejectDeletedPacks(config.skills);
    const value = { id, config };
    profiles.set(id, value);
    publish({ resource: "machineProfile", value });
    return value;
  });
  control.handle("machine.update", ({ id, config }) => {
    const saved = { ...machines.get(id)!, config };
    saveMachine(saved);
    recomputeInstallations(saved);
    return saved;
  });
  publish({ resource: "role", value: { id: "role:rd", config: { name: "RD", instructions: "", writesCode: true } } });
  publish({ resource: "role", value: { id: "role:reviewer", config: { name: "Reviewer", instructions: "", writesCode: false } } });
  publish({ resource: "cliProfile", value: { id: "cli-profile:claude", config: { name: "claude default", cli: "claude", model: "opus", reasoning: null, flags: [] } } });
  teams = [{ id: "team:delivery", projectId: null, config: { name: "Delivery team", roles: [
    { roleId: "role:rd", count: 1, cliOrder: ["cli-profile:claude"], overrides: "", skills: [] },
    { roleId: "role:reviewer", count: 1, cliOrder: ["cli-profile:claude"], overrides: "", skills: [] },
  ] } }];
  publish({ resource: "team", value: teams[0] });

  const common: SkillSource = { kind: "git", url: "https://git.example/common.git" };
  sources.set(sourceKey(common), [
    { commit: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678", found: [
      { name: "review", path: "review" }, { name: "deploy", path: "ops/deploy" }, { name: "notes", path: "notes" }] },
    { commit: "f9e8d7c6b5a40312233445566778899aabbccdde", found: [
      { name: "review", path: "review" }, { name: "notes", path: "notes" }, { name: "release", path: "release" }] },
  ]);
  sources.set("/packs/tools", [{ commit: "0123456789abcdef0123456789abcdef01234567", found: [
    { name: "lint", path: "lint" }, { name: "format", path: "style/format" }, { name: "review", path: "review" },
    { name: "ship", path: "ship" }, { name: "todo", path: "a/todo" }, { name: "todo", path: "b/todo" }] }]);
  const install = (skill: string, machineId: string, cli: SkillInstallation["cli"], status: SkillInstallation["status"]) =>
    ({ skill, machineId, cli, status });
  packs.set("skill-pack:common", { config: { name: "Shared Skill", source: common, enabledSkills: ["review", "deploy"],
    lockedCommit: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678" }, available: "f9e8d7c6b5a40312233445566778899aabbccdde",
  installations: [
    install("review", "machine:worker", "claude", "synced"), install("deploy", "machine:worker", "claude", "outdated"),
    install("review", "machine:worker", "codex", "conflict"), install("deploy", "machine:worker", "codex", "synced"),
    install("review", "machine:laptop", "claude", "missing"), install("deploy", "machine:laptop", "claude", "missing"),
  ] });
  const plans: SkillSource = { kind: "git", url: "https://git.example/plans.git" };
  sources.set(sourceKey(plans), [
    { commit: "1111111111111111111111111111111111111111", found: [{ name: "plan", path: "plan" }, { name: "brief", path: "brief" }] },
    { commit: "2222222222222222222222222222222222222222", found: [{ name: "plan", path: "a/plan" }, { name: "plan", path: "b/plan" },
      { name: "brief", path: "brief" }] },
  ]);
  packs.set("skill-pack:plans", { config: { name: "Plan Skill", source: plans, enabledSkills: ["plan", "brief"],
    lockedCommit: "1111111111111111111111111111111111111111" }, available: "2222222222222222222222222222222222222222", installations: [] });
  publishPacks();

  return { control, teams: () => teams, packConfig: (id: string) => packs.get(id)?.config,
    machineConfig: (id: string) => machines.get(id)?.config,
    syncCore(core: string) {
      const machineId = "machine:" + core;
      packs.get("skill-pack:common")!.installations.push(
        install("review", machineId, "claude", "synced"), install("deploy", machineId, "claude", "synced"),
        install("review", machineId, "codex", "conflict"), install("deploy", machineId, "codex", "outdated"),
        install("review", machineId, "agy", "missing"), install("deploy", machineId, "agy", "missing"));
      publishPacks();
    },
    failSync(message: string) { syncFailure = message; },
    rejectSync(message: string) { syncRejection = message; },
    deleteProfile(id: string) {
      profiles.delete(id);
      control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "machineProfile", id } } });
    },
    startSession() {
      const projectId = "project:troupe";
      publish({ resource: "project", value: { id: projectId, hostingAccess: "ready", config: { name: "Troupe",
        repository: "troupe", hostingUrl: "", integrationBranch: "main", primaryMachineId: "machine:worker",
        worktreeRoot: "/worktrees", rules: "", repositories: [] } } });
      publish({ resource: "manager", value: { id: "manager:rd", projectId, config: { name: "Engineering Manager",
        handbook: "", scope: "Engineering", cliOrder: ["cli-profile:claude"], defaultTeamId: teams[0].id } } });
      publish({ resource: "session", value: { id: "session:demo", managerId: "manager:rd", managerShortId: "abc", name: "Fix login",
        phase: "executing", cliSessions: [], teamId: teams[0].id, worktreeId: "wt:demo", managerTerminal: null,
        conversationState: { kind: "ready" }, managerState: { kind: "unknown", reason: "startup", lastLines: [] } } });
      publish({ resource: "worktree", value: { id: "wt:demo", sessionId: "session:demo", name: "feature", primaryMachineId: "machine:worker",
        frozenTeam: { team: teams[0], roles: [{ id: "role:rd", config: { name: "RD", instructions: "", writesCode: true } }], cliProfiles: [] }, addedRoles: [],
        activity: { kind: "working" }, archiveProgress: { status: "notStarted" }, deliveryBranches: [] } });
      control.emit({ kind: "conversationAppended", entry: { id: "entry:skills", turnId: "turn:skills", sessionId: "session:demo",
        createdAt: "2026-11-29T08:00:00Z", content: { kind: "skillsUnavailable", paneId: "pane:rd-1", roleId: "role:rd", skills: [
          { packId: "skill-pack:common", skill: "notes", reason: "disabled" },
          { packId: "skill-pack:gone", skill: "triage", reason: "packDeleted" },
          { packId: "skill-pack:common", skill: "review", reason: "notOnMachine" },
        ] } } });
    } };
}
