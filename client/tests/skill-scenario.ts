import type {
  BuiltInGuide,
  EffectiveSkillItem,
  EffectiveSkillsResult,
  Entity,
  Machine,
  MachineProfile,
  PackSkill,
  SkillConflictInspectResult,
  SkillConflictItem,
  SkillConflictResolveResult,
  SkillConflictRestoreResult,
  SkillInstallation,
  SkillPack,
  SkillPackConfig,
  SkillPackImport,
  SkillPackUpdatePreview,
  SkillSource,
  SkillSync,
  Team,
} from "../src/generated/contract";
import { canonicalSkillSource, inferPackName } from "../src/skills-modals";
import { FakeControl, FakeRpcError } from "./fake-control";

type Found = {
  name: string;
  path: string;
  description?: string;
  manualOnly?: boolean;
  scriptPaths?: string[];
  executablePaths?: string[];
  externalRefs?: string[];
};
type Revision = { commit: string; found: Found[] };
const reserved = (name: string) => ["synced", "ship", "ship-local", "steward"].includes(name) || name.startsWith("anthropic-skills");
const sourceKey = (source: SkillSource) => source.kind === "git" ? source.url : source.path;

const defaultBuiltInGuides: BuiltInGuide[] = [
  {
    topic: "manager-workflow",
    title: "Manager Workflow",
    summary: "Coordinate Sessions, board items, on-demand Roles, dispatches, and verifications.",
    stubContent: "# Manager Workflow\n\nCoordinate Sessions, board items, and Role dispatches.\n",
    stubLines: 3,
    stubTokens: 48,
    fullTokens: 120,
    references: [
      {
        name: "confirmation-prompts",
        title: "Confirmation Prompts",
        content: "# Confirmation Prompts\n\nUse `trp pane answer` only when authorized.\n",
        tokens: 72,
      },
    ],
  },
  {
    topic: "handoff-and-recovery",
    title: "Handoff and Recovery",
    summary: "Handle cross-CLI Handoff, automatic level fallback, and isolated Skill mounting.",
    stubContent: "# Handoff and Recovery\n\nTransfer ongoing work safely across CLIs and Machines.\n",
    stubLines: 3,
    stubTokens: 52,
    fullTokens: 130,
    references: [
      {
        name: "codex-isolated-skills",
        title: "Codex Isolated Skills",
        content: "# Codex Isolated Skills\n\nMounted into `<pane-dir>/troupe/.agents/skills` with a 12,000-character index.\n",
        tokens: 78,
      },
    ],
  },
];

export function skillScenario() {
  const control = new FakeControl();
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const sources = new Map<string, Revision[]>();
  const packs = new Map<string, { config: SkillPackConfig; available: string | null; installations: SkillInstallation[] }>();
  let imports: SkillPackImport[] = [];
  let teams: Team[] = [];
  let created = 0;
  let importSeq = 0;

  const publishImports = () => control.emit({ kind: "skillPackImportsChanged", imports: imports.map(j => ({ ...j })) });
  const findSource = (source: SkillSource): Revision[] | undefined => {
    const direct = sources.get(sourceKey(source));
    if (direct) return direct;
    const target = canonicalSkillSource(source);
    for (const [key, list] of sources) {
      const candidate: SkillSource = key.startsWith("/") ? { kind: "directory", path: key } : { kind: "git", url: key };
      if (canonicalSkillSource(candidate) === target) return list;
    }
    return undefined;
  };
  const revision = (source: SkillSource, commit: string) => findSource(source)!.find(r => r.commit === commit)!;
  const head = (source: SkillSource) => findSource(source)!.at(-1)!;
  const checkDuplicateSource = (source: SkillSource, excludePackId?: string) => {
    const canonical = canonicalSkillSource(source);
    for (const [id, pack] of packs) {
      if (id === excludePackId) continue;
      if (canonicalSkillSource(pack.config.source) === canonical) {
        throw new FakeRpcError("Skill Pack already imported", 1007, {
          canonicalSource: canonical,
          existingPackId: id,
        });
      }
    }
    const active = imports.find(job => job.stage !== "failed" && canonicalSkillSource(job.source) === canonical);
    if (active) {
      throw new FakeRpcError("Skill Pack is already importing", 1007, {
        canonicalSource: canonical,
        existingImportId: active.id,
      });
    }
  };
  const enabledElsewhere = (except?: string) => {
    const taken = new Map<string, string>();
    for (const [id, pack] of packs) if (id !== except) for (const name of pack.config.enabledSkills) taken.set(name, id);
    return taken;
  };
  const analyze = (found: Found[], enabled: string[], except?: string): PackSkill[] => {
    const taken = enabledElsewhere(except);
    return found.map(f => ({
      name: f.name,
      description: f.description ?? "",
      path: f.path,
      enabled: enabled.includes(f.name),
      manualOnly: f.manualOnly ?? false,
      fileCount: 1 + (f.scriptPaths?.length ?? 0),
      totalBytes: 256 + (f.scriptPaths?.length ?? 0) * 128,
      scriptPaths: f.scriptPaths ?? [],
      executablePaths: f.executablePaths ?? [],
      externalRefs: f.externalRefs ?? [],
      conflict: !/^[a-z0-9][a-z0-9._-]*$/.test(f.name) ? "invalidName" : reserved(f.name) ? "reserved"
        : found.filter(o => o.name === f.name).length > 1 ? "duplicate" : taken.get(f.name) ?? null,
    }));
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
    return {
      id,
      config: pack.config,
      availableCommit: pack.available,
      installations: pack.installations,
      skills: analyze(revision(pack.config.source, pack.config.lockedCommit!).found, pack.config.enabledSkills, id),
      teamIds: teams.filter(team => team.config.roles.some(role => role.skills.some(s => s.packId === id))).map(team => team.id),
    };
  };
  const publishPacks = () => { for (const id of packs.keys()) publish({ resource: "skillPack", value: value(id) }); };

  control.builtInGuides = defaultBuiltInGuides;

  let backupSeq = 0;
  let inspectFailureOnce: string | undefined;
  let resolveFailureOnce: string | undefined;
  const conflictBackups = new Map<string, {
    machineId: string;
    skills: string[];
    paths: string[];
    previousByPack: Map<string, SkillInstallation[]>;
  }>();

  const inspectItemFor = (machineId: string, packId: string, skillName: string): SkillConflictItem => {
    const pack = packs.get(packId)!;
    const rows = pack.installations.filter(r => r.machineId === machineId && r.skill === skillName);
    const statuses = rows.map(r => r.status);
    const currentStatus: SkillSync = statuses.includes("conflict")
      ? "conflict"
      : statuses.includes("usingLocal")
        ? "usingLocal"
        : statuses.includes("syncedGlobal")
          ? "syncedGlobal"
          : statuses.includes("outdated")
            ? "outdated"
            : statuses.includes("missing")
              ? "missing"
              : "synced";
    const clis = rows.filter(r => r.status === "conflict" || r.status === "usingLocal" || r.status === "syncedGlobal").map(r => r.cli);
    const isIdentical = skillName === "deploy" || skillName === "notes";
    const shortCommit = (pack.config.lockedCommit ?? "").slice(0, 7) || "unpinned";
    return {
      skill: skillName,
      packId,
      packName: pack.config.name,
      packCommit: pack.config.lockedCommit ?? undefined,
      clis: clis.length ? clis : ["codex"],
      paths: [
        {
          cli: "codex",
          path: `~/.agents/skills/${skillName}`,
          kind: currentStatus === "syncedGlobal" ? "symlink" : "dir",
          ...(currentStatus === "syncedGlobal" ? { symlinkTarget: `~/.local/share/troupe/skills/${skillName}` } : {}),
          managedByTroupe: currentStatus === "syncedGlobal",
          modifiedAt: "2026-12-23 19:00 UTC",
        },
        ...(clis.includes("claude") || skillName === "review" ? [{
          cli: "claude" as const,
          path: `~/.claude/skills/${skillName}`,
          kind: "symlink" as const,
          symlinkTarget: currentStatus === "syncedGlobal"
            ? `~/.local/share/troupe/skills/${skillName}`
            : `../../.agents/skills/${skillName}`,
          managedByTroupe: currentStatus === "syncedGlobal",
          modifiedAt: "2026-12-23 19:00 UTC",
        }] : []),
      ],
      diffKind: isIdentical ? "identical" : "changed",
      diffSummary: isIdentical
        ? `Identical to Pack ${pack.config.name} @${shortCommit}`
        : `+2 / -1 lines vs Pack @${shortCommit}`,
      diffLines: isIdentical
        ? [
          { kind: "meta", text: `@@ Identical content (matches Pack ${pack.config.name} @${shortCommit}) @@` },
          { kind: "context", text: "  No differences between local copy and pinned Pack revision." },
        ]
        : [
          { kind: "meta", text: `@@ local (~/.agents/skills/${skillName}/SKILL.md, 2026-12-23 19:00 UTC) vs Pack ${pack.config.name} @${shortCommit} @@` },
          { kind: "meta", text: "@@ -1,3 +1,4 @@" },
          { kind: "context", text: "  Audit pull requests for correctness." },
          { kind: "del", text: "- Run quick lint check only." },
          { kind: "add", text: "+ Run full lint, typecheck, and regression suite." },
          { kind: "add", text: "+ Report verbatim command outputs." },
        ],
      diffTruncated: false,
      recommended: "syncGlobal",
      currentStatus,
    };
  };

  control.handle("skillConflict.inspect", ({ machineId, skills }): SkillConflictInspectResult => {
    if (inspectFailureOnce) {
      const msg = inspectFailureOnce;
      inspectFailureOnce = undefined;
      throw new FakeRpcError(msg, -32603);
    }
    const machine = machines.get(machineId);
    if (machine?.connection === "offline") {
      throw new FakeRpcError(`Machine ${machine.config.name} is offline.`, -32602);
    }
    const profileId = machine?.config.profileId ?? undefined;
    const profile = profileId ? profiles.get(profileId) : undefined;
    const profileSharedMachines = profileId
      ? [...machines.values()].filter(m => m.config.profileId === profileId).length
      : 0;
    const candidates = new Map<string, string>();
    for (const [packId, pack] of packs) {
      for (const row of pack.installations) {
        if (row.machineId !== machineId) continue;
        if (skills?.length) {
          if (skills.includes(row.skill)) candidates.set(row.skill, packId);
        } else if (row.status === "conflict") {
          candidates.set(row.skill, packId);
        }
      }
    }
    const orderedNames = skills?.length
      ? skills.filter(name => candidates.has(name))
      : [...candidates.keys()].sort();
    const items = orderedNames.map(name => inspectItemFor(machineId, candidates.get(name)!, name));
    const manualPaths = items.flatMap(item => item.paths.filter(p => !p.managedByTroupe).map(p => `"${p.path.replace(/^~/, "$HOME")}"`));
    const manualCommand = manualPaths.length
      ? `backup="$HOME/.local/share/troupe/conflict-backups/$(date +%Y%m%d-%H%M%S)" && mkdir -p "$backup" && chmod 700 "$backup" && mv \\\n  ${[...new Set(manualPaths)].join(" \\\n  ")} \\\n  "$backup/"`
      : "";
    return {
      machineId,
      ...(profileId ? { profileId } : {}),
      ...(profile ? { profileName: profile.config.name } : {}),
      profileSharedMachines,
      items,
      manualCommand,
    };
  });

  control.handle("skillConflict.resolve", ({ machineId, decisions }): SkillConflictResolveResult => {
    if (resolveFailureOnce) {
      const msg = resolveFailureOnce;
      resolveFailureOnce = undefined;
      throw new FakeRpcError(msg, -32603);
    }
    const machine = machines.get(machineId);
    if (machine?.connection === "offline") {
      throw new FakeRpcError(`Machine ${machine.config.name} is offline.`, -32602);
    }
    const syncedGlobal: string[] = [];
    const troupeOnly: string[] = [];
    const keptLocal: string[] = [];
    const removedFromProfile: string[] = [];
    const previousByPack = new Map<string, SkillInstallation[]>();
    for (const [packId, pack] of packs) {
      previousByPack.set(packId, pack.installations.map(row => ({ ...row })));
    }
    for (const decision of decisions) {
      if (decision.resolution === "keepLocal") {
        const hasLocalCopy = [...packs.values()].some(pack =>
          pack.installations.some(row =>
            row.machineId === machineId
            && row.skill === decision.skill
            && (row.status === "conflict" || row.status === "usingLocal")));
        if (!hasLocalCopy) {
          throw new FakeRpcError(`Skill ${decision.skill} has no local non-Troupe copy on disk; restore backup before selecting Keep local`, -32602);
        }
      }
      if (decision.resolution === "syncGlobal") syncedGlobal.push(decision.skill);
      else if (decision.resolution === "troupeOnly") troupeOnly.push(decision.skill);
      else if (decision.resolution === "keepLocal") keptLocal.push(decision.skill);
      else removedFromProfile.push(decision.skill);

      for (const pack of packs.values()) {
        if (decision.resolution === "removeFromProfile") {
          pack.installations = pack.installations.filter(row => !(row.machineId === machineId && row.skill === decision.skill));
          continue;
        }
        pack.installations = pack.installations.map(row => {
          if (row.machineId !== machineId || row.skill !== decision.skill) return row;
          if (decision.resolution === "syncGlobal") return { ...row, status: "syncedGlobal" };
          if (decision.resolution === "troupeOnly") return { ...row, status: "synced" };
          if (decision.resolution === "keepLocal") {
            return row.status === "conflict" || row.status === "usingLocal"
              ? { ...row, status: "usingLocal" }
              : { ...row, status: "synced" };
          }
          return row;
        });
      }
    }
    if (removedFromProfile.length && machine?.config.profileId) {
      const profile = profiles.get(machine.config.profileId);
      if (profile) {
        const updated: MachineProfile = {
          ...profile,
          config: {
            ...profile.config,
            skills: profile.config.skills.filter(s => !removedFromProfile.includes(s.skill)),
          },
        };
        profiles.set(updated.id, updated);
        publish({ resource: "machineProfile", value: updated });
      }
    }
    publishPacks();
    const backedUpSkills = [...syncedGlobal, ...troupeOnly];
    let backupId: string | undefined;
    let backupPath: string | undefined;
    if (backedUpSkills.length > 0) {
      backupId = `20261223-193200-b${++backupSeq}`;
      backupPath = `/home/worker/.local/share/troupe/conflict-backups/${backupId}`;
      conflictBackups.set(backupId, {
        machineId,
        skills: backedUpSkills,
        paths: backedUpSkills.map(s => `/home/worker/.agents/skills/${s}`),
        previousByPack,
      });
    }
    return {
      machineId,
      ...(backupId ? { backupId, backupPath } : {}),
      syncedGlobal,
      troupeOnly,
      keptLocal,
      removedFromProfile,
    };
  });

  control.handle("skillConflict.restoreBackup", ({ machineId, backupId }): SkillConflictRestoreResult => {
    const entry = conflictBackups.get(backupId);
    if (!entry || entry.machineId !== machineId) {
      throw new FakeRpcError(`Backup ${backupId} not found`, -32602);
    }
    for (const [packId, prev] of entry.previousByPack) {
      const pack = packs.get(packId);
      if (pack) pack.installations = prev.map(row => ({ ...row }));
    }
    conflictBackups.delete(backupId);
    publishPacks();
    return {
      machineId,
      backupId,
      restoredPaths: entry.paths,
      restoredSkills: entry.skills,
    };
  });

  control.handle("skillPack.preview", source => {
    const { commit, found } = head(source);
    return { commit, skills: analyze(found, []) };
  });
  control.handle("skillPack.previewUpdate", ({ packId, commit }): SkillPackUpdatePreview => {
    const pack = packs.get(packId);
    if (!pack) throw new FakeRpcError(`Skill Pack not found (${packId})`, -32004);
    const currentCommit = pack.config.lockedCommit!;
    const targetCommit = commit ?? pack.available;
    if (!targetCommit) throw new FakeRpcError("No update available", -32602);
    const currentSkills = analyze(revision(pack.config.source, currentCommit).found, pack.config.enabledSkills, packId);
    const targetSkills = analyze(revision(pack.config.source, targetCommit).found, pack.config.enabledSkills, packId);
    const byNameCurrent = new Map(currentSkills.map(s => [s.name, s]));
    const byNameTarget = new Map(targetSkills.map(s => [s.name, s]));
    const added = targetSkills.filter(s => !byNameCurrent.has(s.name));
    const removed = currentSkills.filter(s => !byNameTarget.has(s.name));
    const modified = targetSkills.flatMap(after => {
      const before = byNameCurrent.get(after.name);
      if (!before) return [];
      const addedScripts = (after.scriptPaths ?? []).filter(p => !(before.scriptPaths ?? []).includes(p));
      const removedScripts = (before.scriptPaths ?? []).filter(p => !(after.scriptPaths ?? []).includes(p));
      const addedExecutables = (after.executablePaths ?? []).filter(p => !(before.executablePaths ?? []).includes(p));
      const addedExternalRefs = (after.externalRefs ?? []).filter(p => !(before.externalRefs ?? []).includes(p));
      if (before.description === after.description && !addedScripts.length && !removedScripts.length && !addedExecutables.length && !addedExternalRefs.length) {
        return [];
      }
      return [{
        skill: after,
        previousDescription: before.description,
        addedScripts,
        removedScripts,
        modifiedScripts: [],
        addedExecutables,
        addedExternalRefs,
      }];
    });
    const unchangedCount = targetSkills.length - added.length - modified.length;
    const removedNames = new Set(removed.map(s => s.name));
    const impactedProfiles = [...profiles.values()].flatMap(mp => {
      const hit = mp.config.skills.filter(s => s.packId === packId && removedNames.has(s.skill)).map(s => s.skill);
      return hit.length ? [{ id: mp.id, name: mp.config.name, removedSkills: hit }] : [];
    });
    const impactedTeams = teams.flatMap(team => team.config.roles.flatMap(role => {
      const hit = role.skills.filter(s => s.packId === packId && removedNames.has(s.skill)).map(s => s.skill);
      return hit.length ? [{
        ...(team.projectId ? { projectId: team.projectId } : {}),
        teamId: team.id,
        teamName: team.config.name,
        roleId: role.roleId,
        roleName: role.roleId === "role:rd" ? "RD" : "Reviewer",
        removedSkills: hit,
      }] : [];
    }));
    const newScripts = [
      ...added.filter(s => (s.scriptPaths ?? []).length > 0).map(s => ({ skill: s.name, paths: s.scriptPaths ?? [] })),
      ...modified.filter(m => m.addedScripts.length > 0).map(m => ({ skill: m.skill.name, paths: m.addedScripts })),
    ];
    const newExecutables = [
      ...added.filter(s => (s.executablePaths ?? []).length > 0).map(s => ({ skill: s.name, paths: s.executablePaths ?? [] })),
      ...modified.filter(m => m.addedExecutables.length > 0).map(m => ({ skill: m.skill.name, paths: m.addedExecutables })),
    ];
    const conflicts = targetSkills
      .filter(s => !!s.conflict && !byNameCurrent.get(s.name)?.conflict)
      .map(s => ({ skill: s.name, path: s.path, conflict: s.conflict! }));
    return {
      packId,
      currentCommit,
      targetCommit,
      added,
      modified,
      removed,
      unchangedCount,
      newScripts,
      newExecutables,
      impactedProfiles,
      impactedTeams,
      conflicts,
    };
  });
  control.handle("skillPack.startImport", ({ name, source }) => {
    const cleaned: SkillSource = source.kind === "git"
      ? { kind: "git", url: source.url.trim() }
      : { kind: "directory", path: source.path.trim() };
    checkDuplicateSource(cleaned);
    const trimmedName = name?.trim();
    const job: SkillPackImport = {
      id: `skill-import:${++importSeq}`,
      name: trimmedName ? trimmedName : inferPackName(cleaned),
      source: cleaned,
      stage: "fetching",
      startedAt: "2026-12-23T08:00:00Z",
    };
    imports = [job, ...imports];
    publishImports();
    return job;
  });
  control.handle("skillPack.cancelImport", ({ id }) => {
    const before = imports.length;
    imports = imports.filter(job => job.id !== id);
    if (imports.length !== before) publishImports();
    return null;
  });
  control.handle("skillPack.checkUpdates", ({ packId }) => {
    const pack = packs.get(packId);
    if (!pack) throw new FakeRpcError(`Skill Pack not found (${packId})`, -32004);
    const latest = head(pack.config.source).commit;
    pack.available = latest !== pack.config.lockedCommit ? latest : null;
    publishPacks();
    return value(packId);
  });
  control.handle("skillPack.create", config => {
    checkDuplicateSource(config.source);
    const locked = config.lockedCommit ?? head(config.source).commit;
    admit(revision(config.source, locked).found, config.enabledSkills);
    const id = `skill-pack:new${++created}`;
    packs.set(id, { config: { ...config, lockedCommit: locked }, available: null, installations: [] });
    publishPacks();
    return value(id);
  });
  control.handle("skillPack.update", ({ id, config }) => {
    const current = packs.get(id)!;
    checkDuplicateSource(config.source, id);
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
  const machine = (id: string, name: string, connection: Machine["connection"], profileId: string | null): Machine => ({
    id,
    config: { name, canSleep: false, profileId },
    address: { kind: "ssh", host: name },
    hcMachineId: name,
    hcVersion: "0.1.22",
    hcVersionStatus: "supported",
    setup: { kind: "ready" },
    connection,
    cliHealth: [],
    toolHealth: [],
  });
  for (const value of [
    {
      id: "machine-profile:common",
      config: {
        name: "Shared",
        skills: [
          { packId: "skill-pack:common", skill: "review" },
          { packId: "skill-pack:common", skill: "deploy" },
        ],
      },
    },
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
  control.handle("machineProfile.delete", ({ id }) => {
    profiles.delete(id);
    control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "machineProfile", id } } });
    return null;
  });
  control.handle("machine.update", ({ id, config }) => {
    const saved = { ...machines.get(id)!, config };
    saveMachine(saved);
    recomputeInstallations(saved);
    return saved;
  });
  control.handle("skills.effective", input => {
    const targetMachine = machines.get(input.machineId);
    const offline = targetMachine?.connection === "offline";
    const delivery = input.cli === "codex" ? "promptIndex" : "addDirCopy";
    const items: EffectiveSkillItem[] = [];
    const profile = targetMachine?.config.profileId ? profiles.get(targetMachine.config.profileId) : undefined;
    const selections = profile ? profile.config.skills : [...packs.entries()].flatMap(([packId, p]) =>
      p.config.enabledSkills.map(skill => ({ packId, skill })),
    );
    const codexLines: string[] = [];
    let autoCount = 0;
    let manualCount = 0;
    for (const sel of selections) {
      const pack = packs.get(sel.packId);
      if (!pack || !pack.config.enabledSkills.includes(sel.skill)) continue;
      const skillMeta = value(sel.packId).skills.find(s => s.name === sel.skill);
      const inst = pack.installations.find(i => i.machineId === input.machineId && i.cli === input.cli && i.skill === sel.skill);
      const isConflict = inst?.status === "conflict";
      const resolution = inst?.status === "missing"
        ? "missing"
        : inst?.status === "outdated"
          ? "outdated"
          : isConflict
            ? (input.cli === "claude" ? "renamedToTroupePrefix" : input.cli === "agy" ? "overridesUser" : "coexistsWithUser")
            : "active";
      items.push({
        name: sel.skill,
        description: skillMeta?.description ?? "",
        source: "pack",
        sourceDetail: `${pack.config.name} (${(pack.config.lockedCommit ?? "").slice(0, 7)})`,
        packId: sel.packId,
        deliveryMode: delivery,
        resolution,
        ...(isConflict ? {
          conflictsWith: input.cli === "claude" ? `~/.claude/skills/${sel.skill}/SKILL.md` : `~/.agents/skills/${sel.skill}/SKILL.md`,
          note: input.cli === "claude"
            ? `User global Skill keeps /${sel.skill}; Troupe Pack Skill is invoked as /troupe:${sel.skill}.`
            : input.cli === "agy"
              ? "Mounted via --add-dir; overrides the user global Skill with the same name."
              : "Mounted copy coexists with the user global Skill; Codex sees both.",
        } : {}),
        manualOnly: skillMeta?.manualOnly ?? false,
        scriptPaths: skillMeta?.scriptPaths ?? [],
        executablePaths: skillMeta?.executablePaths ?? [],
        externalRefs: skillMeta?.externalRefs ?? [],
      });
      if (input.cli === "codex" && resolution !== "missing") {
        if (skillMeta?.manualOnly) {
          manualCount += 1;
          codexLines.push(`- ${sel.skill} -> <pane-dir>/troupe/.agents/skills/${sel.skill}/SKILL.md`);
        } else {
          autoCount += 1;
          const desc = skillMeta?.description ? `: ${skillMeta.description}` : "";
          codexLines.push(`- ${sel.skill}${desc} -> <pane-dir>/troupe/.agents/skills/${sel.skill}/SKILL.md`);
        }
      }
    }
    if (!offline) {
      items.push({
        name: "review",
        description: "Personal review checklist",
        source: "user",
        sourceDetail: input.cli === "claude" ? "~/.claude/skills/review/SKILL.md" : "~/.agents/skills/review/SKILL.md",
        deliveryMode: "nativeGlobal",
        resolution: input.cli === "claude" ? "activeUserWins" : input.cli === "codex" ? "coexistsWithUser" : "active",
        manualOnly: false,
        scriptPaths: [],
        executablePaths: [],
        externalRefs: [],
      });
    }
    for (const guide of defaultBuiltInGuides) {
      items.push({
        name: guide.topic,
        description: guide.summary,
        source: "builtInGuide",
        sourceDetail: `trp guide get ${guide.topic}`,
        deliveryMode: "onDemandCli",
        resolution: "active",
        manualOnly: false,
        scriptPaths: [],
        executablePaths: [],
        externalRefs: [],
      });
    }
    const previewText = input.cli === "codex" && codexLines.length
      ? `## Assigned Troupe Skills\n\nWhen a task matches an assigned Skill, read its SKILL.md first and follow its workflow.\n\n${codexLines.join("\n")}`
      : "";
    const result: EffectiveSkillsResult = {
      machineId: input.machineId,
      cli: input.cli,
      ...(input.projectId ? { projectId: input.projectId } : {}),
      ...(input.teamId ? { teamId: input.teamId } : {}),
      ...(input.roleId ? { roleId: input.roleId } : {}),
      frozen: Boolean(input.sessionId),
      cachedAt: "2026-12-22T12:00:00Z",
      ...(offline ? { scanWarning: "Machine is offline; user global and Project Skills could not be scanned." } : {}),
      items,
      ...(input.cli === "codex" ? {
        codexIndex: {
          budgetChars: 12_000,
          usedChars: previewText.length,
          autoCount,
          manualCount,
          truncatedCount: 0,
          previewText,
        },
      } : {}),
    };
    return result;
  });

  publish({ resource: "role", value: { id: "role:rd", config: { name: "RD", instructions: "", writesCode: true } } });
  publish({ resource: "role", value: { id: "role:reviewer", config: { name: "Reviewer", instructions: "", writesCode: false } } });
  publish({ resource: "cliProfile", value: { id: "cli-profile:claude", config: { name: "claude default", cli: "claude", model: "opus", reasoning: null, flags: [] } } });
  teams = [{
    id: "team:delivery",
    projectId: "project:troupe",
    config: {
      name: "Delivery team",
      roles: [
        { roleId: "role:rd", count: 1, cliOrder: ["cli-profile:claude"], overrides: "", skills: [] },
        { roleId: "role:reviewer", count: 1, cliOrder: ["cli-profile:claude"], overrides: "", skills: [] },
      ],
    },
  }];
  publish({ resource: "team", value: teams[0] });

  const common: SkillSource = { kind: "git", url: "https://git.example/common.git" };
  sources.set(sourceKey(common), [
    {
      commit: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
      found: [
        { name: "review", path: "review", description: "Audit pull requests for correctness and standards", scriptPaths: ["scripts/check.sh"] },
        { name: "deploy", path: "ops/deploy", description: "Manual deployment checklist", manualOnly: true },
        { name: "notes", path: "notes", description: "Capture release notes and decision logs" },
      ],
    },
    {
      commit: "f9e8d7c6b5a40312233445566778899aabbccdde",
      found: [
        { name: "review", path: "review", description: "Audit pull requests with stricter checks", scriptPaths: ["scripts/check.sh", "scripts/lint.py"], executablePaths: ["scripts/lint.py"] },
        { name: "notes", path: "notes", description: "Capture release notes and decision logs" },
        { name: "release", path: "release", description: "Cut versioned releases", manualOnly: true, scriptPaths: ["scripts/tag.sh"] },
      ],
    },
  ]);
  sources.set("/packs/tools", [{
    commit: "0123456789abcdef0123456789abcdef01234567",
    found: [
      { name: "lint", path: "lint", description: "Run repository lint suite", scriptPaths: ["scripts/lint.sh"] },
      { name: "format", path: "style/format", description: "Format source files" },
      { name: "review", path: "review", description: "Duplicate review skill" },
      { name: "ship", path: "ship", description: "Reserved ship skill" },
      { name: "todo", path: "a/todo", description: "Duplicate todo A" },
      { name: "todo", path: "b/todo", description: "Duplicate todo B" },
    ],
  }]);
  sources.set("/packs/tools-two", [{
    commit: "9876543210fedcba9876543210fedcba98765432",
    found: [
      { name: "lint", path: "lint", description: "Run repository lint suite" },
      { name: "format", path: "style/format", description: "Format source files" },
      { name: "docs", path: "docs", description: "Generate project docs" },
    ],
  }]);
  const install = (skill: string, machineId: string, cli: SkillInstallation["cli"], status: SkillInstallation["status"]) =>
    ({ skill, machineId, cli, status });
  packs.set("skill-pack:common", {
    config: {
      name: "Shared Skill",
      source: common,
      enabledSkills: ["review", "deploy"],
      lockedCommit: "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
    },
    available: "f9e8d7c6b5a40312233445566778899aabbccdde",
    installations: [
      install("review", "machine:worker", "claude", "synced"), install("deploy", "machine:worker", "claude", "outdated"),
      install("review", "machine:worker", "codex", "conflict"), install("deploy", "machine:worker", "codex", "synced"),
      install("review", "machine:laptop", "claude", "missing"), install("deploy", "machine:laptop", "claude", "missing"),
    ],
  });
  const plans: SkillSource = { kind: "git", url: "https://git.example/plans.git" };
  sources.set(sourceKey(plans), [
    { commit: "1111111111111111111111111111111111111111", found: [{ name: "plan", path: "plan", description: "Draft execution plans" }, { name: "brief", path: "brief", description: "Write project briefs" }] },
    {
      commit: "2222222222222222222222222222222222222222",
      found: [
        { name: "plan", path: "a/plan", description: "Draft execution plans A" },
        { name: "plan", path: "b/plan", description: "Draft execution plans B" },
        { name: "brief", path: "brief", description: "Write project briefs" },
      ],
    },
  ]);
  packs.set("skill-pack:plans", {
    config: {
      name: "Plan Skill",
      source: plans,
      enabledSkills: ["plan", "brief"],
      lockedCommit: "1111111111111111111111111111111111111111",
    },
    available: "2222222222222222222222222222222222222222",
    installations: [],
  });
  publishPacks();

  return {
    control,
    teams: () => teams,
    packConfig: (id: string) => packs.get(id)?.config,
    machineConfig: (id: string) => machines.get(id)?.config,
    imports: () => imports,
    enablePackOnServer(id: string, enabledSkills: string[], publishNow = true) {
      const pack = packs.get(id);
      if (!pack) throw Error(`Unknown pack ${id}`);
      pack.config = { ...pack.config, enabledSkills };
      if (publishNow) publishPacks();
    },
    publishPacks,
    addSource(source: SkillSource, revisions: Revision[]) {
      sources.set(sourceKey(source), revisions);
    },
    setImports(next: SkillPackImport[]) {
      imports = next.map(j => ({ ...j }));
      publishImports();
    },
    advanceImport(id: string, stage: SkillPackImport["stage"]) {
      imports = imports.map(job => job.id === id ? { ...job, stage } : job);
      publishImports();
    },
    failImport(id: string, error: string) {
      imports = imports.map(job => job.id === id ? { ...job, stage: "failed", error } : job);
      publishImports();
    },
    completeImport(id: string, overrides?: { commit?: string; found?: Found[] }) {
      const job = imports.find(item => item.id === id);
      if (!job) throw Error(`Unknown import job ${id}`);
      if (overrides?.found) {
        sources.set(sourceKey(job.source), [{
          commit: overrides.commit ?? "abcdef0123456789abcdef0123456789abcdef01",
          found: overrides.found,
        }]);
      }
      const latest = overrides?.commit ?? head(job.source).commit;
      const packId = `skill-pack:new${++created}`;
      packs.set(packId, {
        config: {
          name: job.name,
          source: job.source,
          lockedCommit: latest,
          enabledSkills: [],
        },
        available: null,
        installations: [],
      });
      imports = imports.filter(item => item.id !== id);
      publishPacks();
      publishImports();
      return value(packId);
    },
    clearPacks() {
      for (const id of [...packs.keys()]) {
        packs.delete(id);
        control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "skillPack", id } } });
      }
    },
    syncCore(core: string) {
      const machineId = "machine:" + core;
      packs.get("skill-pack:common")!.installations.push(
        install("review", machineId, "claude", "synced"), install("deploy", machineId, "claude", "synced"),
        install("review", machineId, "codex", "conflict"), install("deploy", machineId, "codex", "outdated"),
        install("review", machineId, "agy", "missing"), install("deploy", machineId, "agy", "missing"));
      publishPacks();
    },
    setMachineConflicts(machineId: string, rows: SkillInstallation[]) {
      const commonPack = packs.get("skill-pack:common")!;
      commonPack.installations = [
        ...commonPack.installations.filter(r => r.machineId !== machineId),
        ...rows,
      ];
      publishPacks();
    },
    failConflictInspectOnce(message: string) { inspectFailureOnce = message; },
    failConflictResolveOnce(message: string) { resolveFailureOnce = message; },
    failSync(message: string) { syncFailure = message; },
    rejectSync(message: string) { syncRejection = message; },
    deleteProfile(id: string) {
      profiles.delete(id);
      control.emit({ kind: "domainChanged", change: { operation: "delete", key: { resource: "machineProfile", id } } });
    },
    startSession() {
      const projectId = "project:troupe";
      publish({
        resource: "project",
        value: {
          id: projectId,
          hostingAccess: "ready",
          config: {
            name: "Troupe",
            repository: "troupe",
            hostingUrl: "",
            integrationBranch: "main",
            primaryMachineId: "machine:worker",
            worktreeRoot: "/worktrees",
            rules: "",
            repositories: [],
          },
        },
      });
      publish({
        resource: "manager",
        value: {
          id: "manager:rd",
          projectId,
          config: {
            name: "Engineering Manager",
            handbook: "",
            scope: "Engineering",
            cliOrder: ["cli-profile:claude"],
            defaultTeamId: teams[0].id,
          },
        },
      });
      publish({
        resource: "session",
        value: {
          id: "session:demo",
          managerId: "manager:rd",
          managerShortId: "abc",
          name: "Fix login",
          phase: "executing",
          cliSessions: [],
          teamId: teams[0].id,
          worktreeId: "wt:demo",
          managerTerminal: null,
          conversationState: { kind: "ready" },
          managerState: { kind: "unknown", reason: "startup", lastLines: [] },
        },
      });
      publish({
        resource: "worktree",
        value: {
          id: "wt:demo",
          sessionId: "session:demo",
          name: "feature",
          primaryMachineId: "machine:worker",
          frozenTeam: { team: teams[0], roles: [{ id: "role:rd", config: { name: "RD", instructions: "", writesCode: true } }], cliProfiles: [] },
          addedRoles: [],
          activity: { kind: "working" },
          archiveProgress: { status: "notStarted" },
          deliveryBranches: [],
        },
      });
      control.emit({
        kind: "conversationAppended",
        entry: {
          id: "entry:skills",
          turnId: "turn:skills",
          sessionId: "session:demo",
          createdAt: "2026-11-29T08:00:00Z",
          content: {
            kind: "skillsUnavailable",
            paneId: "pane:rd-1",
            roleId: "role:rd",
            skills: [
              { packId: "skill-pack:common", skill: "notes", reason: "disabled" },
              { packId: "skill-pack:gone", skill: "triage", reason: "packDeleted" },
              { packId: "skill-pack:common", skill: "review", reason: "notOnMachine" },
            ],
          },
        },
      });
    },
  };
}
