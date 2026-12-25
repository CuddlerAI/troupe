import { FindSlot } from "./find-bar";
import { useContext, useState, type ReactNode } from "react";
import { useStore } from "zustand";
import { useConfirmDialog } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import { ControlConnectionsContext } from "./connection-status";
import type { DesktopUpdaterApi } from "./desktop-updater-api";
import { useDesktopUpdateState } from "./desktop-updates";
import type { Snapshot } from "./generated/contract";
import { Icon } from "./icons";
import { confirmMachineInstall, type MachineApi } from "./machine-api";
import { useControlMachineId, useMachineLabel } from "./machine-label";
import type { MachineRoutesHandle } from "./machine-routes";
import { activityFor } from "./machines-models";
import type { ModelVerification } from "./model-spec";
import {
  computeFleetKpis,
  computeNeedsAttention,
  machineAddressLabel,
  machineAttentionCount,
  machineProfileCount,
  machineTestTargets,
  machineTrpSummary,
  modelTargetKey,
  pluginHealthSummary,
  type FleetContext,
  type SettingsJumpTarget,
  type TriageDomain,
  type TriageItem,
} from "./settings-fleet";
import type { Notify } from "./toast-stack";

const DOMAINS: readonly TriageDomain[] = ["Machines", "Plugins", "Skills", "System"];

export function SettingsOverview({
  sidebarToggle,
  client,
  snapshot,
  verifications,
  onVerified,
  routes,
  machineApi,
  updater,
  onNavigate,
  onNotify,
}: {
  sidebarToggle?: ReactNode;
  client: ControlClient;
  snapshot: Snapshot;
  verifications: Record<string, ModelVerification>;
  onVerified(key: string, result: ModelVerification): void;
  routes?: MachineRoutesHandle;
  machineApi?: MachineApi;
  updater?: DesktopUpdaterApi;
  onNavigate(target: SettingsJumpTarget): void;
  onNotify: Notify;
}) {
  const { confirm, dialog } = useConfirmDialog();
  const controlConnections = useContext(ControlConnectionsContext);
  const controlMachineId = useControlMachineId(client);
  const label = useMachineLabel(client, snapshot.machines);
  const controlInfo = useStore(client.store, state => state.controlInfo);
  const controlVersion = useStore(client.store, state => state.controlVersion);
  const updateState = useDesktopUpdateState(updater);
  const activity = activityFor(client);
  const {
    scans,
    rowActions,
    testingAll: testingAllToken,
    rescanningAll: rescanningAllToken,
    busyTriage,
  } = useStore(activity);

  const [domainFilter, setDomainFilter] = useState<"all" | TriageDomain>("all");
  const rescanningAll = rescanningAllToken !== null && rescanningAllToken.info === controlInfo;
  const verifyingAll = testingAllToken !== null && testingAllToken.info === controlInfo;

  const fleetCtx: FleetContext = {
    snapshot,
    controlMachineId,
    controlInfo,
    verifications,
    routes,
    updateState,
    controlName: controlConnections?.state.target?.name ?? controlInfo?.controlHostName ?? undefined,
    controlVersion,
  };

  const kpis = computeFleetKpis(fleetCtx);
  const triage = computeNeedsAttention(fleetCtx);
  const domainCounts = Object.fromEntries(
    DOMAINS.map(domain => [domain, triage.filter(item => item.domain === domain).length]),
  ) as Record<TriageDomain, number>;
  const activeFilter: "all" | TriageDomain = domainFilter !== "all" && domainCounts[domainFilter] === 0 ? "all" : domainFilter;
  const filteredTriage = activeFilter === "all" ? triage : triage.filter(item => item.domain === activeFilter);

  const testableTargets = machineTestTargets(snapshot).filter(entry => entry.online);

  async function runRescanAll() {
    const expectedInfo = controlInfo;
    const current = activity.getState();
    if (!expectedInfo || (current.rescanningAll !== null && current.rescanningAll.info === expectedInfo)) return;
    const targets = snapshot.machines;
    if (targets.length === 0) {
      onNotify("No machines registered yet.", "info");
      return;
    }
    const token = { info: expectedInfo };
    activity.setState({ rescanningAll: token });
    let okCount = 0;
    const failures: string[] = [];
    try {
      for (const machine of targets) {
        if (client.store.getState().controlInfo !== expectedInfo) return;
        if (activity.getState().scans.get(machine.id)?.info === expectedInfo) continue;
        activity.setState(state => ({
          scans: new Map(state.scans).set(machine.id, { info: expectedInfo, uploading: false }),
        }));
        try {
          const checked = await client.call("machine.check", { id: machine.id });
          if (client.store.getState().controlInfo !== expectedInfo) return;
          if (checked.setup.kind === "failed") {
            failures.push(`${label(machine.id)}: ${checked.setup.message}`);
          } else {
            okCount++;
          }
        } catch (err) {
          if (client.store.getState().controlInfo !== expectedInfo) return;
          failures.push(`${label(machine.id)}: ${err instanceof Error ? err.message : String(err)}`);
        } finally {
          const active = activity.getState().scans;
          if (active.get(machine.id)?.info === expectedInfo) {
            const remaining = new Map(active);
            remaining.delete(machine.id);
            activity.setState({ scans: remaining });
          }
        }
      }
      if (client.store.getState().controlInfo !== expectedInfo) return;
      routes?.refreshRoutes();
      if (failures.length === 0) {
        onNotify(
          `Rescanned ${okCount}/${targets.length} ${targets.length === 1 ? "machine" : "machines"}`,
          "success",
        );
      } else {
        onNotify(
          `Rescanned ${okCount}/${targets.length} ${targets.length === 1 ? "machine" : "machines"}`,
          "error",
          failures.join("\n"),
        );
      }
    } finally {
      if (activity.getState().rescanningAll === token) activity.setState({ rescanningAll: null });
    }
  }

  async function runVerifyAll() {
    const expectedInfo = controlInfo;
    const current = activity.getState();
    const testing = current.testingAll !== null && current.testingAll.info === expectedInfo;
    if (testing || current.rowActions.size > 0 || testableTargets.length === 0) return;
    const token = { info: expectedInfo };
    activity.setState({ testingAll: token });
    let okCount = 0;
    try {
      for (const entry of testableTargets) {
        if (client.store.getState().controlInfo !== expectedInfo) return;
        let result: ModelVerification;
        try {
          result = await client.call("machine.testModel", entry.target);
        } catch (err) {
          result = { ok: false, detail: err instanceof Error ? err.message : String(err) };
        }
        if (client.store.getState().controlInfo !== expectedInfo) return;
        onVerified(modelTargetKey(entry.target), result);
        if (result.ok) okCount++;
      }
      onNotify(
        `Verified ${okCount}/${testableTargets.length} models`,
        okCount === testableTargets.length ? "success" : "error",
      );
    } finally {
      if (activity.getState().testingAll === token) activity.setState({ testingAll: null });
    }
  }

  async function withItemBusy(id: string, work: () => Promise<void>) {
    const expectedInfo = controlInfo;
    const current = activity.getState().busyTriage;
    if (current.has(id) && current.get(id) === expectedInfo) return;
    activity.setState(state => ({ busyTriage: new Map(state.busyTriage).set(id, expectedInfo) }));
    try {
      await work();
    } catch (err) {
      if (client.store.getState().controlInfo === expectedInfo) {
        onNotify(err instanceof Error ? err.message : String(err), "error");
      }
    } finally {
      const latest = activity.getState().busyTriage;
      if (latest.has(id) && latest.get(id) === expectedInfo) {
        const next = new Map(latest);
        next.delete(id);
        activity.setState({ busyTriage: next });
      }
    }
  }

  function runTriageAction(item: TriageItem) {
    const action = item.action;
    if (action.kind === "navigate") {
      onNavigate(action.target);
      return;
    }
    if (action.kind === "copyLoginCommand") {
      void (async () => {
        try {
          await navigator.clipboard.writeText(action.command);
          onNotify(`Copied sign-in command: ${action.command}`, "success");
        } catch {
          onNotify("Clipboard unavailable. Copy the sign-in command manually.", "error", action.command);
        }
      })();
      return;
    }
    if (action.kind === "confirmInstall") {
      const machine = snapshot.machines.find(m => m.id === action.machineId);
      if (!machine || machine.setup.kind !== "confirmInstall") {
        onNavigate({ tab: "machines", machineId: action.machineId });
        return;
      }
      const expectedInfo = controlInfo;
      const tools = machine.setup.tools.map(req => req.tool).join(", ");
      confirm({
        title: "Install required tools",
        message: `Install ${tools} on ${label(machine.id)}? Troupe will keep trp up to date on this Machine.`,
        confirmLabel: "Confirm install",
      }, () => withItemBusy(item.id, async () => {
        if (!expectedInfo || client.store.getState().controlInfo !== expectedInfo) return;
        const checked = await confirmMachineInstall(client, machineApi, machine);
        if (client.store.getState().controlInfo !== expectedInfo) return;
        routes?.refreshRoutes();
        if (checked?.setup.kind === "ready") {
          onNotify(`Installed tools on ${label(machine.id)}`, "success");
        } else if (checked?.setup.kind === "failed") {
          onNotify(`Install failed on ${label(machine.id)}: ${checked.setup.message}`, "error");
        }
      }));
      return;
    }
    if (action.kind === "rescanMachine") {
      void withItemBusy(item.id, async () => {
        const expectedInfo = controlInfo;
        if (!expectedInfo || client.store.getState().controlInfo !== expectedInfo) return;
        if (activity.getState().scans.get(action.machineId)?.info === expectedInfo) return;
        activity.setState(state => ({
          scans: new Map(state.scans).set(action.machineId, { info: expectedInfo, uploading: false }),
        }));
        try {
          const checked = await client.call("machine.check", { id: action.machineId });
          if (client.store.getState().controlInfo !== expectedInfo) return;
          routes?.refreshRoutes();
          if (checked.setup.kind === "failed") {
            onNotify(`Rescan failed on ${label(action.machineId)}: ${checked.setup.message}`, "error");
          } else {
            onNotify(`Rescanned ${label(action.machineId)}`, "success");
          }
        } finally {
          const active = activity.getState().scans;
          if (active.get(action.machineId)?.info === expectedInfo) {
            const remaining = new Map(active);
            remaining.delete(action.machineId);
            activity.setState({ scans: remaining });
          }
        }
      });
      return;
    }
    if (action.kind === "installLocalHc") {
      if (!routes) {
        onNavigate({ tab: "machines" });
        return;
      }
      void withItemBusy(item.id, async () => {
        await routes.installLocalHc();
        onNotify("Installed local herdr-core", "success");
      });
      return;
    }
    if (action.kind === "retestModel") {
      void withItemBusy(item.id, async () => {
        const expectedInfo = controlInfo;
        let result: ModelVerification;
        try {
          result = await client.call("machine.testModel", action.target);
        } catch (err) {
          result = { ok: false, detail: err instanceof Error ? err.message : String(err) };
        }
        if (client.store.getState().controlInfo !== expectedInfo) return;
        onVerified(modelTargetKey(action.target), result);
        if (result.ok) onNotify(`Verified ${action.label} (${result.latencyMs}ms)`, "success");
        else onNotify(`Verification failed: ${result.detail ?? action.label}`, "error");
      });
      return;
    }
    if (action.kind === "assignMachineProfile") {
      void withItemBusy(item.id, async () => {
        const expectedInfo = controlInfo;
        await client.call("machine.syncSkills", { machineId: action.machineId, profileId: action.profileId });
        if (client.store.getState().controlInfo !== expectedInfo) return;
        onNotify(`Assigned "${action.profileName}" to ${label(action.machineId)}`, "success");
      });
      return;
    }
    if (action.kind === "pinSkillPack") {
      const pack = snapshot.skillPacks.find(p => p.id === action.packId);
      if (!pack) return;
      void withItemBusy(item.id, async () => {
        const expectedInfo = controlInfo;
        await client.call("skillPack.pin", { packId: pack.id, commit: action.commit });
        if (client.store.getState().controlInfo !== expectedInfo) return;
        onNotify(`Updated Skill Pack "${action.packName}" to @${action.commit.slice(0, 7)}`, "success");
      });
      return;
    }
    if (action.kind === "downloadDesktopUpdate") {
      if (!updater) {
        onNavigate({ tab: "system" });
        return;
      }
      void withItemBusy(item.id, async () => {
        const next = await updater.downloadUpdate();
        if (next.status === "error") {
          onNotify(next.error, "error");
        } else if (next.status === "downloaded") {
          onNotify(`Desktop update v${next.update.version} ready to install`, "success");
        } else if (next.status === "downloading") {
          onNotify("Downloading desktop update", "info");
        }
      });
    }
  }

  const versionBadge = controlVersion ?? controlInfo?.controlVersion;

  return <div className="main" aria-label="Settings: Overview">
    {dialog}
    <div className="topbar">
      <div className="topbar-left">
        {sidebarToggle}
        <strong className="topbar-project">Overview</strong>
        <span className="settings-topbar-sub">Fleet health, actionable notices &amp; quick navigation</span>
      </div>
      <div className="topbar-right">
        <button type="button" className="btn btn-sm" disabled={rescanningAll || snapshot.machines.length === 0}
          onClick={() => void runRescanAll()}>
          <Icon name="refresh" size={14} className={rescanningAll ? "settings-spin" : undefined} />
          {rescanningAll ? "Scanning..." : "Rescan all"}
        </button>
        <button type="button" className="btn btn-secondary btn-sm" disabled={verifyingAll || rowActions.size > 0 || testableTargets.length === 0}
          onClick={() => void runVerifyAll()}>
          {verifyingAll ? "Verifying..." : "Verify all models"}
        </button>
      </div>
    </div>
    <FindSlot area="settings" />
    <div className="scroll-pane">
      <div className="content-max settings-content-max">
        <div className="fleet-overview">

    <div className="fleet-kpi-grid" role="region" aria-label="Fleet health summary">
      <button type="button" className="fleet-kpi-card" onClick={() => onNavigate({ tab: "machines" })}>
        <div className="fleet-kpi-label"><span>Machines Online</span><Icon name="server" size={14} /></div>
        <div className="fleet-kpi-value">{kpis.onlineMachines} / {kpis.totalMachines}</div>
        <div className="fleet-kpi-foot">
          <span className={`dot ${kpis.totalMachines > 0 && kpis.onlineMachines === kpis.totalMachines ? "dot-green" : "dot-amber"}`} aria-hidden="true" />
          <span>{kpis.totalCliProfiles} active CLI {kpis.totalCliProfiles === 1 ? "Profile" : "Profiles"}</span>
        </div>
      </button>

      <button type="button" className="fleet-kpi-card" onClick={() => onNavigate({ tab: "machines" })}>
        <div className="fleet-kpi-label"><span>Verified Models</span><Icon name="check-circle" size={14} /></div>
        <div className="fleet-kpi-value">{kpis.verifiedModels} / {kpis.enabledModels}</div>
        <div className="fleet-kpi-foot">
          <span className={`dot ${kpis.machineNotices > 0 ? "dot-amber" : "dot-green"}`} aria-hidden="true" />
          <span>{kpis.machineNotices > 0
            ? `${kpis.machineNotices} machine ${kpis.machineNotices === 1 ? "notice" : "notices"}`
            : "All CLIs healthy"}</span>
        </div>
      </button>

      <button type="button" className="fleet-kpi-card" onClick={() => onNavigate({ tab: "plugins" })}>
        <div className="fleet-kpi-label"><span>Plugin Health</span><Icon name="plug" size={14} /></div>
        <div className="fleet-kpi-value">{kpis.pluginChecksHealthy} / {kpis.pluginChecksTotal}</div>
        <div className="fleet-kpi-foot">
          <span className={`dot ${kpis.pluginChecksWarn > 0 ? "dot-amber" : "dot-green"}`} aria-hidden="true" />
          <span>{kpis.pluginChecksWarn > 0
            ? `${kpis.pluginChecksWarn} ${kpis.pluginChecksWarn === 1 ? "check needs" : "checks need"} action`
            : kpis.pluginCount === 0 ? "No Plugins configured" : "All Plugins ready"}</span>
        </div>
      </button>

      <button type="button" className="fleet-kpi-card" onClick={() => onNavigate({ tab: "skills" })}>
        <div className="fleet-kpi-label"><span>Skill Packs</span><Icon name="package" size={14} /></div>
        <div className="fleet-kpi-value">{kpis.skillPacksCount} {kpis.skillPacksCount === 1 ? "pack" : "packs"}</div>
        <div className="fleet-kpi-foot">
          <span className={`dot ${kpis.skillNotices > 0 ? "dot-amber" : "dot-green"}`} aria-hidden="true" />
          <span>{kpis.skillPacksCount === 0 && kpis.machineProfilesCount === 0
            ? "No Skill Packs yet"
            : kpis.unprofiledMachines > 0
              ? `${kpis.unprofiledMachines} unprofiled ${kpis.unprofiledMachines === 1 ? "machine" : "machines"}`
              : `${kpis.machineProfilesCount} Machine ${kpis.machineProfilesCount === 1 ? "Profile" : "Profiles"} synced`}</span>
        </div>
      </button>
    </div>

    <section className="settings-surface-card" aria-label="Needs Attention">
      <div className="settings-card-head">
        <div className="settings-card-head-left">
          <strong>Needs Attention</strong>
          <span className={`badge ${triage.length > 0 ? "badge-amber" : "badge-green"}`}>
            {triage.length > 0 ? `${triage.length} actionable` : "All clear"}
          </span>
        </div>
        {triage.length > 0 && <div className="settings-seg-tabs" role="tablist" aria-label="Filter notices by domain">
          <button type="button" role="tab" aria-selected={activeFilter === "all"}
            className={activeFilter === "all" ? "settings-seg-tab active" : "settings-seg-tab"}
            onClick={() => setDomainFilter("all")}>
            All <span className="settings-seg-cnt">{triage.length}</span>
          </button>
          {DOMAINS.filter(domain => domainCounts[domain] > 0).map(domain => <button
            key={domain}
            type="button"
            role="tab"
            aria-selected={activeFilter === domain}
            className={activeFilter === domain ? "settings-seg-tab active" : "settings-seg-tab"}
            onClick={() => setDomainFilter(domain)}
          >
            {domain} <span className="settings-seg-cnt">{domainCounts[domain]}</span>
          </button>)}
        </div>}
      </div>

      {triage.length === 0 ? <div className="fleet-all-clear">
        <div className="fleet-all-clear-left">
          <span className="fleet-all-clear-icon" aria-hidden="true"><Icon name="check" size={16} /></span>
          <div>
            <div className="row-title">Your Troupe fleet is healthy</div>
            <div className="dim-copy">
              {versionBadge
                ? `All Machines are aligned on trp v${versionBadge.split("+")[0]}, CLIs are ready, and Plugin checks are clear.`
                : "All registered Machines, CLIs, Plugins, and Skills are healthy."}
            </div>
          </div>
        </div>
        <button type="button" className="btn btn-sm" disabled={verifyingAll || rowActions.size > 0 || testableTargets.length === 0}
          onClick={() => void runVerifyAll()}>
          <Icon name="refresh" size={14} className={verifyingAll ? "settings-spin" : undefined} />
          {verifyingAll ? "Verifying..." : "Run verification sweep"}
        </button>
      </div> : filteredTriage.length === 0 ? <div className="settings-row">
        <span className="dim-copy">No pending notices in {activeFilter}.</span>
      </div> : <div>
        {filteredTriage.map(item => {
          const itemBusy = (busyTriage.has(item.id) && busyTriage.get(item.id) === controlInfo)
            || (item.action.kind === "rescanMachine" && scans.get(item.action.machineId)?.info === controlInfo);
          return <div className="fleet-triage-row" key={item.id}>
            <div className="fleet-triage-left">
              <span className={`dot ${item.severity === "amber" ? "dot-amber" : "dot-blue"}`} aria-hidden="true" />
              <div className="fleet-triage-copy">
                <div className="fleet-triage-title-row">
                  <span className="badge">{item.domain}</span>
                  <strong className="fleet-triage-title">{item.title}</strong>
                </div>
                <div className="fleet-xs-copy">{item.detail}</div>
              </div>
            </div>
            <div className="fleet-triage-actions">
              {item.secondaryCta && item.secondaryTarget && <button type="button" className="btn btn-ghost btn-sm"
                onClick={() => onNavigate(item.secondaryTarget!)}>
                {item.secondaryCta}
              </button>}
              <button type="button"
                className={item.severity === "amber" ? "btn btn-primary btn-sm" : "btn btn-secondary btn-sm"}
                disabled={itemBusy}
                onClick={() => runTriageAction(item)}>
                {itemBusy ? "Working..." : item.cta}
              </button>
            </div>
          </div>;
        })}
      </div>}
    </section>

    <div className="fleet-overview-split">
      <section className="settings-surface-card" aria-label="Machines overview">
        <div className="settings-card-head">
          <div className="settings-card-head-left">
            <Icon name="server" size={14} />
            <strong>Machines</strong>
            <span className="badge badge-mono">{kpis.onlineMachines}/{kpis.totalMachines}</span>
          </div>
          <button type="button" className="btn btn-ghost btn-xs" onClick={() => onNavigate({ tab: "machines" })}>
            Manage <Icon name="arrow-right" size={14} />
          </button>
        </div>
        <div>
          {snapshot.machines.length === 0 ? <div className="settings-row">
            <span className="dim-copy">No Machines registered yet. Open Machines &amp; Models to connect one.</span>
          </div> : snapshot.machines.map(machine => {
            const warns = machineAttentionCount(fleetCtx, machine, triage);
            const trp = machineTrpSummary(machine, controlInfo);
            const count = machineProfileCount(snapshot, machine);
            const connLabel = machine.connection === "online" ? "Online" : machine.connection === "connecting" ? "Connecting" : "Offline";
            return <button key={machine.id} type="button" className="fleet-mini-row"
              onClick={() => onNavigate({ tab: "machines", machineId: machine.id })}>
              <div className="fleet-mini-left">
                <div className="fleet-mini-title-row">
                  <span className="fleet-mini-name-wrap">
                    <span className={`dot ${machine.connection === "online" ? "dot-green" : machine.connection === "connecting" ? "dot-amber" : "dot-dim"}`} aria-hidden="true" />
                    <strong className="fleet-mini-name">{label(machine.id)}</strong>
                    <span className="sr-only"> ({connLabel})</span>
                  </span>
                  <span className="fleet-xs-copy">{machineAddressLabel(machine)}</span>
                </div>
                {machine.cliHealth.length > 0 && <div className="fleet-mini-badges">
                  {machine.cliHealth.map(health => <span key={health.cli}
                    className={`badge ${health.login === "loggedIn" ? "badge-green" : health.login === "loggedOut" ? "badge-amber" : ""}`}>
                    {health.cli}{health.version ? "" : " missing"}
                  </span>)}
                </div>}
              </div>
              <div className="fleet-mini-right">
                <span className={`badge badge-mono ${trp.pending || trp.failed ? "badge-amber" : ""}`}>trp {trp.shortVersion}</span>
                {warns > 0
                  ? <span className="fleet-xs-copy fleet-warn-copy">{warns} {warns === 1 ? "notice" : "notices"}</span>
                  : <span className="fleet-xs-copy">{count} {count === 1 ? "profile" : "profiles"}</span>}
              </div>
            </button>;
          })}
        </div>
      </section>

      <section className="settings-surface-card" aria-label="Plugins overview">
        <div className="settings-card-head">
          <div className="settings-card-head-left">
            <Icon name="plug" size={14} />
            <strong>Plugins</strong>
            <span className="badge badge-mono">{snapshot.plugins.length}</span>
          </div>
          <button type="button" className="btn btn-ghost btn-xs" onClick={() => onNavigate({ tab: "plugins" })}>
            Manage <Icon name="arrow-right" size={14} />
          </button>
        </div>
        <div>
          {snapshot.plugins.length === 0 ? <div className="settings-row">
            <span className="dim-copy">No Plugins configured yet. Open Plugins to register an MCP server.</span>
          </div> : snapshot.plugins.map(plugin => {
            const sum = pluginHealthSummary(snapshot, plugin);
            const endpointSummary = plugin.config.endpoint.kind === "http"
              ? plugin.config.endpoint.url
              : `${plugin.config.endpoint.command} ${plugin.config.endpoint.args.join(" ")}`.trim();
            return <button key={plugin.id} type="button" className="fleet-mini-row"
              onClick={() => onNavigate({ tab: "plugins", entityId: plugin.id, pluginTab: sum.warn > 0 ? "health" : "config" })}>
              <div className="fleet-mini-left">
                <div className="fleet-mini-title-row">
                  <span className={`dot ${sum.warn > 0 ? "dot-amber" : sum.ok > 0 ? "dot-green" : "dot-dim"}`} aria-hidden="true" />
                  <strong className="fleet-mini-name">{plugin.config.name}</strong>
                  <span className={`badge ${plugin.config.auth.kind === "oauth" ? "badge-violet" : plugin.config.auth.kind === "pat" ? "badge-cyan" : ""}`}>
                    {plugin.config.auth.kind.toUpperCase()}
                  </span>
                </div>
                <div className="fleet-xs-copy mono fleet-mini-endpoint">{endpointSummary}</div>
              </div>
              <div className="fleet-mini-right">
                <span className={`badge ${sum.warn > 0 ? "badge-amber" : sum.ok > 0 ? "badge-green" : ""}`}>
                  {sum.ok}/{sum.total} ready
                </span>
                <span className="fleet-xs-copy">
                  {plugin.config.roles.kind === "all"
                    ? "All Roles"
                    : `${plugin.config.roles.roleIds.length} ${plugin.config.roles.roleIds.length === 1 ? "Role" : "Roles"}`}
                </span>
              </div>
            </button>;
          })}
        </div>
      </section>
    </div>
        </div>
      </div>
    </div>
  </div>;
}
