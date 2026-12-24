import { formatFlags, formatProfileName } from "./cli-flags";
import type { DesktopUpdateState } from "./desktop-updater-api";
import type {
  Cli,
  CliProfile,
  ControlInfo,
  Machine,
  Plugin,
  PluginCheck,
  Snapshot,
  TestModelParams,
} from "./generated/contract";
import type { IconName } from "./icons";
import { cliLoginCommand, fingerprint, isTrpTarget, type TrpTarget } from "./machine-api";
import { findMachine, machineLabel } from "./machine-label";
import { profileProblem } from "./machine-profile";
import type { MachineRoutesHandle } from "./machine-routes";
import { agyVariants, cliDisplayName, formatModelSpecText, type ModelVerification } from "./model-spec";

export type SettingsTab = "overview" | "machines" | "system" | "roles" | "skills" | "plugins" | "appearance" | "browser";

export interface SettingsJumpTarget {
  tab: SettingsTab;
  machineId?: string;
  roleId?: string;
  entityId?: string;
  pluginTab?: "config" | "health" | "danger";
  pluginLogin?: { machineId: string; cli: Cli };
  skillsSub?: "packs" | "profiles";
  openImport?: boolean;
}

export type TriageDomain = "Machines" | "Plugins" | "Skills" | "System";
export type TriageSeverity = "amber" | "blue";

export type TriageAction =
  | { kind: "confirmInstall"; machineId: string }
  | { kind: "rescanMachine"; machineId: string }
  | { kind: "installLocalHc" }
  | { kind: "copyLoginCommand"; machineId: string; cli: Cli; command: string }
  | { kind: "retestModel"; target: TestModelParams; label: string }
  | { kind: "assignMachineProfile"; machineId: string; profileId: string; profileName: string }
  | { kind: "pinSkillPack"; packId: string; commit: string; packName: string }
  | { kind: "downloadDesktopUpdate" }
  | { kind: "navigate"; target: SettingsJumpTarget };

export interface TriageItem {
  id: string;
  severity: TriageSeverity;
  domain: TriageDomain;
  machineId?: string;
  title: string;
  detail: string;
  cta: string;
  action: TriageAction;
  secondaryCta?: string;
  secondaryTarget?: SettingsJumpTarget;
}

export interface FleetContext {
  snapshot: Snapshot;
  controlMachineId: string | null;
  controlInfo?: ControlInfo;
  verifications: Record<string, ModelVerification>;
  routes?: Pick<MachineRoutesHandle, "localHc" | "desktopRegs">;
  updateState?: DesktopUpdateState;
  controlName?: string;
  controlVersion?: string;
}

export interface FleetKpis {
  onlineMachines: number;
  totalMachines: number;
  totalCliProfiles: number;
  verifiedModels: number;
  enabledModels: number;
  failedModels: number;
  machineNotices: number;
  pluginCount: number;
  pluginChecksHealthy: number;
  pluginChecksTotal: number;
  pluginChecksWarn: number;
  skillPacksCount: number;
  machineProfilesCount: number;
  unprofiledMachines: number;
  skillNotices: number;
  systemNotices: number;
}

export interface PluginHealthSummary {
  ok: number;
  warn: number;
  total: number;
}

export interface SearchHit {
  id: string;
  group: string;
  icon: IconName;
  title: string;
  sub: string;
  target: SettingsJumpTarget;
}

export interface MachineTrpSummary {
  current: string | null;
  shortVersion: string;
  pending: boolean;
  failed: boolean;
  statusText: string;
}

export interface MachineModelTarget {
  profile: CliProfile;
  machineId: string;
  rawMachineId: string;
  target: TestModelParams;
  canonicalKey: string;
  rawKey: string;
  online: boolean;
}

const PLUGIN_CLIS: readonly Cli[] = ["claude", "codex", "agy"];

export function canonicalMachineId(machines: Machine[], id: string): string {
  return findMachine(machines, id)?.id ?? id;
}

export function modelTargetKey(input: TestModelParams): string {
  return JSON.stringify([input.machineId, input.cli, input.model, input.reasoning ?? null, input.flags ?? []]);
}

export function trpDownloadTarget(machine: Machine): TrpTarget | undefined {
  if (machine.setup.kind !== "failed" || machine.address.kind === "control") return undefined;
  const target = /^(?:trp upgrade failed: )?could not download trp-([a-z0-9_-]+)(?: for [a-zA-Z0-9.-]+)?(?:\. Retry the Machine check\.)?$/.exec(machine.setup.message)?.[1];
  return isTrpTarget(target) ? target : undefined;
}

export function machineTrpSummary(machine: Machine, info?: ControlInfo): MachineTrpSummary {
  const expected = fingerprint(info);
  const local = machine.address.kind === "control" && machine.setup.kind === "ready";
  const current = local ? expected ?? info?.controlVersion ?? null : machine.trpVersion ?? null;
  const failed = machine.setup.kind === "failed" && (machine.setup.message.startsWith("trp upgrade failed:") || Boolean(trpDownloadTarget(machine)));
  const pending = Boolean(
    machine.hcMachineId
    && machine.setup.kind !== "failed"
    && expected
    && current !== expected
    && (machine.trpManaged || machine.setup.kind === "ready"),
  );
  const statusText = failed ? "Sync failed" : !pending ? "" : machine.connection === "offline" ? "Syncs on reconnect" : "Update pending";
  return {
    current,
    shortVersion: current?.split("+")[0] || "unknown",
    pending,
    failed,
    statusText,
  };
}

export function machineAddressLabel(machine: Machine): string {
  if (machine.address.kind === "control") return "Control plane";
  if (machine.address.kind === "desktop") return "This desktop";
  return `SSH · ${machine.address.host}`;
}

export function machineProfileCount(snapshot: Snapshot, machine: Machine): number {
  return snapshot.cliProfiles.filter(profile => {
    const id = profile.config.machineId;
    return Boolean(id && canonicalMachineId(snapshot.machines, id) === machine.id);
  }).length;
}

export function machineTestTargets(snapshot: Snapshot): MachineModelTarget[] {
  const agyByMachine = new Map(snapshot.machines.map(machine => [machine.id, agyVariants(machine)]));
  const targets: MachineModelTarget[] = [];
  for (const profile of snapshot.cliProfiles) {
    const rawMachineId = profile.config.machineId;
    if (!rawMachineId) continue;
    const machine = findMachine(snapshot.machines, rawMachineId);
    const machineId = machine?.id ?? rawMachineId;
    const { cli, model, flags, reasoning } = profile.config;
    const suffixTier = cli === "agy" && Boolean(agyByMachine.get(machineId)?.has(model));
    const target: TestModelParams = {
      machineId,
      cli,
      model,
      reasoning: suffixTier ? null : reasoning?.trim() || null,
      ...(flags.length ? { flags } : {}),
    };
    const rawTarget: TestModelParams = machineId === rawMachineId ? target : { ...target, machineId: rawMachineId };
    targets.push({
      profile,
      machineId,
      rawMachineId,
      target,
      canonicalKey: modelTargetKey(target),
      rawKey: modelTargetKey(rawTarget),
      online: machine?.connection === "online",
    });
  }
  return targets;
}

export function lookupModelVerification(
  verifications: Record<string, ModelVerification>,
  entry: Pick<MachineModelTarget, "canonicalKey" | "rawKey">,
): ModelVerification | undefined {
  return verifications[entry.canonicalKey] ?? verifications[entry.rawKey];
}

function isPatCredentialConfigured(machines: Machine[], plugin: Plugin, machineId: string): boolean {
  if (plugin.config.auth.kind !== "pat") return true;
  return plugin.config.auth.credentialFiles.some(
    file => file.path.trim().length > 0 && canonicalMachineId(machines, file.machineId) === machineId,
  );
}

function findPluginCheck(machines: Machine[], plugin: Plugin, machineId: string, cli: Cli): PluginCheck | undefined {
  return plugin.checks.find(
    check => check.cli === cli && canonicalMachineId(machines, check.machineId) === machineId,
  );
}

export function pluginHealthSummary(snapshot: Snapshot, plugin: Plugin): PluginHealthSummary {
  let ok = 0;
  let warn = 0;
  let total = 0;
  for (const machine of snapshot.machines) {
    if (machine.connection === "offline") continue;
    const patMissing = plugin.config.auth.kind === "pat" && !isPatCredentialConfigured(snapshot.machines, plugin, machine.id);
    for (const cli of PLUGIN_CLIS) {
      const check = findPluginCheck(snapshot.machines, plugin, machine.id, cli);
      if (check && !check.loggedIn && check.status === "unsupported") continue;
      if (!check && plugin.config.auth.kind === "oauth" && cli === "agy") continue;
      total++;
      if (check && (check.loggedIn || check.status === "ready")) {
        ok++;
      } else if (check && (check.status === "loginRequired" || check.status === "missing" || check.status === "failed" || check.status === "outdated")) {
        warn++;
      } else if (!check && patMissing) {
        warn++;
      }
    }
  }
  return { ok, warn, total };
}

function safeCliLoginCommand(machine: Machine, cli: Cli): string {
  try {
    return cliLoginCommand(machine, cli);
  } catch {
    return cli === "codex" ? "codex login" : cli === "agy" ? "agy auth login" : "claude auth login";
  }
}

function needsSkillProfileNotice(snapshot: Snapshot, machine: Machine): boolean {
  const problem = profileProblem(machine, snapshot.machineProfiles);
  if (!problem) return false;
  if (machine.config.profileId) return true;
  return snapshot.skillPacks.length > 0 || snapshot.machineProfiles.length > 0;
}

export function computeNeedsAttention(ctx: FleetContext): TriageItem[] {
  const { snapshot, controlMachineId, controlInfo, verifications, routes, updateState, controlVersion } = ctx;
  const label = (id: string) => machineLabel(snapshot.machines, controlMachineId, id);
  const items: TriageItem[] = [];
  const expectedShort = (fingerprint(controlInfo) ?? controlInfo?.controlVersion ?? controlVersion)?.split("+")[0];

  if (routes?.localHc && !routes.localHc.supported) {
    items.push({
      id: "local-hc",
      severity: "amber",
      domain: "Machines",
      title: "Local herdr-core update required on this desktop",
      detail: `${routes.localHc.version ? `Detected ${routes.localHc.version}` : "Local hc not detected"}. Install to ~/.local/bin for direct terminal streaming.`,
      cta: "Install local hc",
      action: { kind: "installLocalHc" },
      secondaryCta: "Open machines",
      secondaryTarget: { tab: "machines" },
    });
  }

  for (const machine of snapshot.machines) {
    const name = label(machine.id);
    const trp = machineTrpSummary(machine, controlInfo);

    if (machine.setup.kind === "confirmInstall") {
      const tools = machine.setup.tools.map(t => `${t.tool} ${t.minimumVersion}`).join(", ");
      items.push({
        id: `install:${machine.id}`,
        severity: "amber",
        domain: "Machines",
        machineId: machine.id,
        title: `${name}: Install required tools (${tools})`,
        detail: "Confirm tool installation so this Machine stays aligned with the Control plane.",
        cta: "Confirm install",
        action: { kind: "confirmInstall", machineId: machine.id },
        secondaryCta: "Inspect",
        secondaryTarget: { tab: "machines", machineId: machine.id },
      });
    } else if (machine.setup.kind === "failed") {
      items.push({
        id: `setup-failed:${machine.id}`,
        severity: "amber",
        domain: "Machines",
        machineId: machine.id,
        title: `${name}: ${trp.failed ? "trp sync failed" : "Connection setup failed"}`,
        detail: machine.setup.message,
        cta: "Retry",
        action: { kind: "rescanMachine", machineId: machine.id },
        secondaryCta: "Open machine",
        secondaryTarget: { tab: "machines", machineId: machine.id },
      });
    } else if (machine.setup.kind === "interactiveLogin") {
      items.push({
        id: `ssh-login:${machine.id}`,
        severity: "amber",
        domain: "Machines",
        machineId: machine.id,
        title: `${name}: SSH interactive sign-in required`,
        detail: "Complete interactive SSH authentication to finish connecting this Machine.",
        cta: "Open machine",
        action: { kind: "navigate", target: { tab: "machines", machineId: machine.id } },
      });
    } else if (trp.pending && machine.connection === "online") {
      items.push({
        id: `trp:${machine.id}`,
        severity: "amber",
        domain: "Machines",
        machineId: machine.id,
        title: `${name}: trp ${expectedShort ?? "update"} pending`,
        detail: `Currently on v${trp.shortVersion}. Rescan to verify Control plane protocol alignment.`,
        cta: "Rescan",
        action: { kind: "rescanMachine", machineId: machine.id },
        secondaryCta: "Inspect",
        secondaryTarget: { tab: "machines", machineId: machine.id },
      });
    }

    const desktopReg = routes?.desktopRegs[machine.id];
    if (desktopReg && (desktopReg.kind === "login" || desktopReg.kind === "missingHc" || desktopReg.kind === "failed")) {
      items.push({
        id: `route:${machine.id}`,
        severity: "amber",
        domain: "Machines",
        machineId: machine.id,
        title: desktopReg.kind === "login"
          ? `${name}: Local desktop SSH sign-in required`
          : desktopReg.kind === "missingHc"
            ? `${name}: Remote herdr-core needs install or upgrade`
            : `${name}: Desktop terminal route failed`,
        detail: desktopReg.kind === "failed" ? desktopReg.message : "Open Machines & Models to complete desktop terminal setup.",
        cta: "Open machine",
        action: { kind: "navigate", target: { tab: "machines", machineId: machine.id } },
      });
    }

    for (const health of machine.cliHealth) {
      const cliName = cliDisplayName(health.cli);
      if (health.login === "loggedOut") {
        const cmd = safeCliLoginCommand(machine, health.cli);
        items.push({
          id: `cli-login:${machine.id}:${health.cli}`,
          severity: "amber",
          domain: "Machines",
          machineId: machine.id,
          title: `${name} · ${cliName}: Not signed in`,
          detail: health.versionStatus === "belowBaseline" && health.version
            ? `v${health.version} is also below baseline. Sign in to discover models.`
            : "Sign in on this Machine to auto-discover models.",
          cta: "Copy sign-in",
          action: { kind: "copyLoginCommand", machineId: machine.id, cli: health.cli, command: cmd },
          secondaryCta: "Open machine",
          secondaryTarget: { tab: "machines", machineId: machine.id },
        });
      } else if (health.versionStatus === "belowBaseline") {
        items.push({
          id: `cli-ver:${machine.id}:${health.cli}`,
          severity: "amber",
          domain: "Machines",
          machineId: machine.id,
          title: `${name} · ${cliName}: Version below baseline`,
          detail: `${health.version ? `v${health.version}` : "Installed CLI"} is below the minimum supported version. Upgrade and Rescan.`,
          cta: "Rescan",
          action: { kind: "rescanMachine", machineId: machine.id },
          secondaryCta: "Open machine",
          secondaryTarget: { tab: "machines", machineId: machine.id },
        });
      }
    }
  }

  const seenTargets = new Set<string>();
  for (const entry of machineTestTargets(snapshot)) {
    if (seenTargets.has(entry.canonicalKey)) continue;
    const result = lookupModelVerification(verifications, entry);
    if (!result || result.ok) continue;
    seenTargets.add(entry.canonicalKey);
    const machineName = label(entry.machineId);
    const modelLabel = formatModelSpecText(null, entry.target.model, entry.target.reasoning);
    const flagsText = entry.target.flags?.length ? ` (${formatFlags(entry.target.flags)})` : "";
    items.push({
      id: `verify:${entry.canonicalKey}`,
      severity: "amber",
      domain: "Machines",
      machineId: entry.machineId,
      title: `${machineName} · ${modelLabel}${flagsText}: Verification failed`,
      detail: result.detail || "Model probe failed. Retest or inspect CLI configuration.",
      cta: "Retest",
      action: { kind: "retestModel", target: entry.target, label: `${machineName} · ${modelLabel}${flagsText}` },
      secondaryCta: "Open machine",
      secondaryTarget: { tab: "machines", machineId: entry.machineId },
    });
  }

  for (const machine of snapshot.machines) {
    if (!needsSkillProfileNotice(snapshot, machine)) continue;
    const name = label(machine.id);
    const firstProfile = snapshot.machineProfiles[0];
    const deleted = Boolean(machine.config.profileId);
    items.push({
      id: `mp:${machine.id}`,
      severity: "amber",
      domain: "Skills",
      machineId: machine.id,
      title: deleted ? `${name}: Assigned Machine Profile was deleted` : `${name}: No Machine Profile assigned`,
      detail: "Shared Skill Packs will not sync to this Machine until a Machine Profile is assigned.",
      cta: firstProfile ? `Assign ${firstProfile.config.name}` : "Manage profiles",
      action: firstProfile
        ? { kind: "assignMachineProfile", machineId: machine.id, profileId: firstProfile.id, profileName: firstProfile.config.name }
        : { kind: "navigate", target: { tab: "skills", skillsSub: "profiles" } },
      secondaryCta: firstProfile ? "Manage profiles" : "Open machine",
      secondaryTarget: firstProfile ? { tab: "skills", skillsSub: "profiles", entityId: firstProfile.id } : { tab: "machines", machineId: machine.id },
    });
  }

  for (const pack of snapshot.skillPacks) {
    if (!pack.availableCommit) continue;
    const shortAvail = pack.availableCommit.slice(0, 7);
    const shortLocked = pack.config.lockedCommit?.slice(0, 7);
    items.push({
      id: `pack:${pack.id}`,
      severity: "blue",
      domain: "Skills",
      title: `Skill Pack "${pack.config.name}" has newer commit @${shortAvail}`,
      detail: shortLocked ? `Currently pinned at @${shortLocked}.` : "Currently unpinned.",
      cta: "Pin update",
      action: { kind: "pinSkillPack", packId: pack.id, commit: pack.availableCommit, packName: pack.config.name },
      secondaryCta: "Inspect pack",
      secondaryTarget: { tab: "skills", skillsSub: "packs", entityId: pack.id },
    });
  }

  for (const plugin of snapshot.plugins) {
    const reportedMissing = new Set<string>();
    const reportedOauth = new Set<string>();
    const reportedFailed = new Set<string>();

    for (const machine of snapshot.machines) {
      if (machine.connection === "offline") continue;
      const name = label(machine.id);
      let hasMissingCheck = false;

      for (const cli of PLUGIN_CLIS) {
        const check = findPluginCheck(snapshot.machines, plugin, machine.id, cli);
        if (!check || check.loggedIn) continue;
        if (check.status === "loginRequired") {
          const key = `${machine.id}:${cli}`;
          if (!reportedOauth.has(key)) {
            reportedOauth.add(key);
            items.push({
              id: `pl-oauth:${plugin.id}:${machine.id}:${cli}`,
              severity: "amber",
              domain: "Plugins",
              machineId: machine.id,
              title: `${plugin.config.name} · ${name} (${cli}): OAuth sign-in required`,
              detail: check.reason || "Authorize in embedded terminal to enable MCP tools.",
              cta: "Sign in",
              action: { kind: "navigate", target: { tab: "plugins", entityId: plugin.id, pluginTab: "health", pluginLogin: { machineId: machine.id, cli } } },
            });
          }
        } else if (check.status === "missing") {
          hasMissingCheck = true;
        } else if (check.status === "failed" || check.status === "outdated") {
          const key = `${machine.id}:${cli}`;
          if (!reportedFailed.has(key)) {
            reportedFailed.add(key);
            const parts = [
              check.httpStatus != null ? `HTTP ${check.httpStatus}` : "",
              check.reason ?? "",
            ].filter(Boolean);
            items.push({
              id: `pl-health:${plugin.id}:${machine.id}:${cli}`,
              severity: "amber",
              domain: "Plugins",
              machineId: machine.id,
              title: `${plugin.config.name} · ${name} (${cli}): ${check.status === "failed" ? "Health check failed" : "Configuration outdated"}`,
              detail: parts.join(" · ") || "Inspect Plugin settings and re-run health checks.",
              cta: "Inspect",
              action: { kind: "navigate", target: { tab: "plugins", entityId: plugin.id, pluginTab: "health" } },
            });
          }
        }
      }

      const patMissing = plugin.config.auth.kind === "pat" && !isPatCredentialConfigured(snapshot.machines, plugin, machine.id);
      if ((patMissing || hasMissingCheck) && !reportedMissing.has(machine.id)) {
        reportedMissing.add(machine.id);
        items.push({
          id: `pl-missing:${plugin.id}:${machine.id}`,
          severity: "amber",
          domain: "Plugins",
          machineId: machine.id,
          title: plugin.config.auth.kind === "pat"
            ? `${plugin.config.name} · ${name}: Missing credential file path`
            : `${plugin.config.name} · ${name}: Plugin unconfigured`,
          detail: "Roles launched on this Machine skip this Plugin until configured.",
          cta: "Configure",
          action: { kind: "navigate", target: { tab: "plugins", entityId: plugin.id, pluginTab: "config" } },
        });
      }
    }

    if (plugin.config.auth.kind === "pat" && plugin.missingMachines?.length) {
      for (const rawId of plugin.missingMachines) {
        const canonical = canonicalMachineId(snapshot.machines, rawId);
        if (reportedMissing.has(canonical)) continue;
        const known = findMachine(snapshot.machines, rawId);
        if (known && known.connection === "offline") continue;
        if (known && isPatCredentialConfigured(snapshot.machines, plugin, known.id)) continue;
        reportedMissing.add(canonical);
        items.push({
          id: `pl-missing:${plugin.id}:${canonical}`,
          severity: "amber",
          domain: "Plugins",
          machineId: canonical,
          title: `${plugin.config.name} · ${label(rawId)}: Missing credential file path`,
          detail: "Roles launched on this Machine skip this Plugin until configured.",
          cta: "Configure",
          action: { kind: "navigate", target: { tab: "plugins", entityId: plugin.id, pluginTab: "config" } },
        });
      }
    }
  }

  if (updateState?.status === "available") {
    const targetVer = updateState.update.version;
    const cpVer = controlVersion ?? controlInfo?.controlVersion;
    items.push({
      id: "update:desktop",
      severity: "blue",
      domain: "System",
      title: `Desktop update v${targetVer} available`,
      detail: `Desktop is v${updateState.currentVersion}${cpVer ? `; Control plane is v${cpVer}` : ""}.`,
      cta: "Download",
      action: { kind: "downloadDesktopUpdate" },
      secondaryCta: "Release notes",
      secondaryTarget: { tab: "system" },
    });
  } else if (updateState?.status === "downloaded") {
    items.push({
      id: "update:desktop-ready",
      severity: "blue",
      domain: "System",
      title: `Desktop update v${updateState.update.version} ready to install`,
      detail: "Installer verified. Open Control Plane & Updates to launch the installer.",
      cta: "Open updates",
      action: { kind: "navigate", target: { tab: "system" } },
    });
  }

  return items;
}

export function machineAttentionCount(ctx: FleetContext, machine: Machine, items = computeNeedsAttention(ctx)): number {
  return items.filter(item => item.domain === "Machines" && item.machineId === machine.id).length;
}

export function computeFleetKpis(ctx: FleetContext): FleetKpis {
  const { snapshot, verifications } = ctx;
  const triage = computeNeedsAttention(ctx);
  const targets = machineTestTargets(snapshot);
  const verifiedModels = targets.filter(entry => lookupModelVerification(verifications, entry)?.ok).length;
  const failedModels = targets.filter(entry => {
    const res = lookupModelVerification(verifications, entry);
    return Boolean(res && !res.ok);
  }).length;
  let pluginChecksHealthy = 0;
  let pluginChecksTotal = 0;
  let pluginChecksWarn = 0;
  for (const plugin of snapshot.plugins) {
    const summary = pluginHealthSummary(snapshot, plugin);
    pluginChecksHealthy += summary.ok;
    pluginChecksTotal += summary.total;
    pluginChecksWarn += summary.warn;
  }
  const unprofiledMachines = snapshot.machines.filter(m => Boolean(profileProblem(m, snapshot.machineProfiles))).length;
  return {
    onlineMachines: snapshot.machines.filter(m => m.connection === "online").length,
    totalMachines: snapshot.machines.length,
    totalCliProfiles: snapshot.cliProfiles.length,
    verifiedModels,
    enabledModels: targets.length,
    failedModels,
    machineNotices: triage.filter(item => item.domain === "Machines").length,
    pluginCount: snapshot.plugins.length,
    pluginChecksHealthy,
    pluginChecksTotal,
    pluginChecksWarn,
    skillPacksCount: snapshot.skillPacks.length,
    machineProfilesCount: snapshot.machineProfiles.length,
    unprofiledMachines,
    skillNotices: triage.filter(item => item.domain === "Skills").length,
    systemNotices: triage.filter(item => item.domain === "System").length,
  };
}

export function searchSettingsEntities(ctx: FleetContext, query: string, browsers: { name: string; shortName: string }[] = []): SearchHit[] {
  const term = query.trim().toLowerCase();
  if (!term) return [];
  const { snapshot, controlMachineId, controlInfo, controlName, controlVersion } = ctx;
  const label = (id: string) => machineLabel(snapshot.machines, controlMachineId, id);
  const triageCount = computeNeedsAttention(ctx).length;
  const hits: SearchHit[] = [];

  if ("overview health triage notices attention fleet".includes(term) || term.includes("overview") || term.includes("health") || term.includes("triage")) {
    hits.push({
      id: "nav:overview",
      group: "Navigation",
      icon: "grid",
      title: "Fleet Overview",
      sub: triageCount ? `${triageCount} notice${triageCount === 1 ? "" : "s"}` : "All clear",
      target: { tab: "overview" },
    });
  }

  for (const machine of snapshot.machines) {
    const name = label(machine.id);
    const addr = machineAddressLabel(machine);
    const trp = machineTrpSummary(machine, controlInfo);
    const haystack = `${name} ${addr} ${machine.connection} trp ${trp.shortVersion} machine`.toLowerCase();
    if (haystack.includes(term)) {
      const count = machineProfileCount(snapshot, machine);
      hits.push({
        id: `machine:${machine.id}`,
        group: "Machines",
        icon: machine.address.kind === "desktop" ? "laptop" : "server",
        title: name,
        sub: `${machine.connection} · ${count} profile${count === 1 ? "" : "s"}`,
        target: { tab: "machines", machineId: machine.id },
      });
    }
  }

  const seenModels = new Set<string>();
  for (const profile of snapshot.cliProfiles) {
    const machineId = profile.config.machineId ? canonicalMachineId(snapshot.machines, profile.config.machineId) : undefined;
    const machineName = machineId ? label(machineId) : "Any machine";
    const flagsText = formatFlags(profile.config.flags);
    const cliName = cliDisplayName(profile.config.cli);
    const haystack = `${formatProfileName(profile)} ${profile.config.cli} ${cliName} ${profile.config.model} ${profile.config.reasoning ?? ""} ${flagsText} ${machineName} cli profile model`.toLowerCase();
    if (haystack.includes(term)) {
      if (machineId) seenModels.add(`${machineId}:${profile.config.cli}:${profile.config.model}`);
      const baseTitle = formatModelSpecText(null, profile.config.model, profile.config.reasoning);
      hits.push({
        id: `profile:${profile.id}`,
        group: "CLI Profiles",
        icon: "terminal",
        title: flagsText ? `${baseTitle} (${flagsText})` : baseTitle,
        sub: `${machineName} · ${cliName}`,
        target: machineId ? { tab: "machines", machineId } : { tab: "machines" },
      });
    }
  }

  for (const machine of snapshot.machines) {
    const machineName = label(machine.id);
    for (const health of machine.cliHealth) {
      const cliName = cliDisplayName(health.cli);
      for (const discovered of health.models ?? []) {
        const dedupeKey = `${machine.id}:${health.cli}:${discovered.model}`;
        if (seenModels.has(dedupeKey)) continue;
        const haystack = `${health.cli} ${cliName} ${discovered.model} ${machineName} model`.toLowerCase();
        if (haystack.includes(term)) {
          seenModels.add(dedupeKey);
          hits.push({
            id: `model:${dedupeKey}`,
            group: "CLI Profiles",
            icon: "terminal",
            title: discovered.model,
            sub: `${machineName} · ${cliName}`,
            target: { tab: "machines", machineId: machine.id },
          });
        }
      }
    }
  }

  for (const plugin of snapshot.plugins) {
    const endpointDetail = plugin.config.endpoint.kind === "http"
      ? plugin.config.endpoint.url
      : `${plugin.config.endpoint.command} ${plugin.config.endpoint.args.join(" ")}`;
    const haystack = `${plugin.config.name} ${plugin.config.endpoint.kind} ${plugin.config.auth.kind} ${endpointDetail} mcp plugin`.toLowerCase();
    if (haystack.includes(term)) {
      hits.push({
        id: `plugin:${plugin.id}`,
        group: "Plugins",
        icon: "plug",
        title: plugin.config.name,
        sub: `${plugin.config.endpoint.kind.toUpperCase()} · ${plugin.config.auth.kind.toUpperCase()}`,
        target: { tab: "plugins", entityId: plugin.id, pluginTab: "config" },
      });
    }
  }

  for (const pack of snapshot.skillPacks) {
    const sourceText = pack.config.source.kind === "git" ? pack.config.source.url : pack.config.source.path;
    const skillNames = pack.skills.map(s => s.name).join(" ");
    const haystack = `${pack.config.name} ${sourceText} ${skillNames} skill pack`.toLowerCase();
    if (haystack.includes(term)) {
      hits.push({
        id: `pack:${pack.id}`,
        group: "Skill Packs",
        icon: "package",
        title: pack.config.name,
        sub: `${pack.config.enabledSkills.length}/${pack.skills.length} enabled`,
        target: { tab: "skills", skillsSub: "packs", entityId: pack.id },
      });
    }
  }

  for (const mp of snapshot.machineProfiles) {
    const skillNames = mp.config.skills.map(s => s.skill).join(" ");
    const haystack = `${mp.config.name} ${skillNames} machine profile`.toLowerCase();
    if (haystack.includes(term)) {
      hits.push({
        id: `mp:${mp.id}`,
        group: "Machine Profiles",
        icon: "sliders",
        title: mp.config.name,
        sub: `${mp.config.skills.length} skill${mp.config.skills.length === 1 ? "" : "s"}`,
        target: { tab: "skills", skillsSub: "profiles", entityId: mp.id },
      });
    }
  }

  let matchedRoles = 0;
  for (const role of snapshot.roles) {
    const haystack = `${role.config.name} role`.toLowerCase();
    if (haystack.includes(term)) {
      matchedRoles++;
      hits.push({
        id: `role:${role.id}`,
        group: "Roles",
        icon: "shield",
        title: role.config.name,
        sub: role.config.writesCode ? "Writes code" : "Read-only",
        target: { tab: "roles", roleId: role.id },
      });
    }
  }

  if (matchedRoles === 0 && "roles".includes(term)) {
    hits.push({
      id: "nav:roles",
      group: "Roles",
      icon: "shield",
      title: "Roles",
      sub: "Global role definitions",
      target: { tab: "roles" },
    });
  }

  if ("import markdown symlink rules roles project".includes(term) || term.includes("import") || term.includes("markdown")) {
    hits.push({
      id: "nav:import",
      group: "Roles",
      icon: "upload",
      title: "Import Markdown (Roles & Project rules)",
      sub: "Scan & replace paths",
      target: { tab: "roles", openImport: true },
    });
  }

  if ("theme appearance light dark auto".includes(term)
    || term.includes("theme")
    || term.includes("appearance")
    || term.includes("light")
    || term.includes("dark")
    || term.includes("auto")) {
    hits.push({
      id: "nav:appearance",
      group: "Interface",
      icon: "monitor",
      title: "Appearance",
      sub: "Theme · Light, Dark or Auto",
      target: { tab: "appearance" },
    });
  }

  const browserTerms = ["default browser", "links", "split pane", "external browser", ...browsers.flatMap(app => [app.name, app.shortName])];
  if (browserTerms.some(keyword => keyword.toLowerCase().includes(term))) {
    hits.push({
      id: "nav:browser",
      group: "Interface",
      icon: "globe",
      title: "Browser",
      sub: "Link opening · External browser or split pane",
      target: { tab: "browser" },
    });
  }

  if ("control plane update updates pairing ssh version desktop setup guide".includes(term)
    || term.includes("update")
    || term.includes("control")
    || term.includes("pair")
    || term.includes("setup")) {
    const ver = controlVersion ?? controlInfo?.controlVersion;
    const sub = [controlName, ver ? `v${ver}` : ""].filter(Boolean).join(" · ") || "Connection & updates";
    hits.push({
      id: "nav:system",
      group: "System",
      icon: "download",
      title: "Control Plane & Updates",
      sub,
      target: { tab: "system" },
    });
  }

  const perGroup = new Map<string, number>();
  const balanced: SearchHit[] = [];
  for (const hit of hits) {
    const count = perGroup.get(hit.group) ?? 0;
    if (count >= 4) continue;
    perGroup.set(hit.group, count + 1);
    balanced.push(hit);
    if (balanced.length >= 16) break;
  }
  return balanced;
}

export function groupSearchHits(hits: SearchHit[]): { group: string; items: SearchHit[] }[] {
  const groups = new Map<string, SearchHit[]>();
  for (const hit of hits) {
    const list = groups.get(hit.group);
    if (list) list.push(hit);
    else groups.set(hit.group, [hit]);
  }
  return [...groups.entries()].map(([group, items]) => ({ group, items }));
}
