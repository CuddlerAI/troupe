import { themedTerminal } from "./terminal-theme";
import { Fragment, useEffect, useRef, useState } from "react";
import { createStore, useStore, type StoreApi } from "zustand";
import { formatFlags, formatProfileName, groupLabel, groupVariants, profileDiff, profileTier, variantConfigs, type ProfileModel, type Tier } from "./cli-flags";
import { CliProfileEditor, ProfileVariant, type ProfileDraft } from "./cli-profile-editor";
import { Icon } from "./icons";
import type { ControlClient } from "./control-client";
import { ModalDialog } from "./modal-dialog";
import type { Notify } from "./toast-stack";
import type { Cli, CliHealth, CliProfile, ControlInfo, Machine, MachineDeleteResult, Snapshot, SshConfigHost, TestModelParams } from "./generated/contract";
import { confirmMachineInstall, checkHost, cliLoginCommand, fingerprint, type MachineApi, type MachineLogin, type TrpTarget } from "./machine-api";
import { findMachine, useControlHostName, useControlMachineId, useMachineLabel } from "./machine-label";
import { MachineProfilePicker } from "./machine-profile";
import type { MachineRoutesHandle } from "./machine-routes";
import {
  agyTierOrder,
  agyVariants,
  cliDisplayName,
  formatModelSpecText,
  ModelSpec,
  modelSpecKey,
  type ModelVerification,
} from "./model-spec";
import { useConfirmDialog } from "./confirm-dialog";
import { confirmMachineRemoval } from "./remove-machine";
import {
  canonicalMachineId,
  computeNeedsAttention,
  machineAddressLabel,
  machineAttentionCount,
  machineProfileCount,
  machineTrpSummary,
  modelTargetKey,
  trpDownloadTarget,
} from "./settings-fleet";

interface MachineModel extends ProfileModel {
  machineId: string;
  cli: Cli;
  profiles: CliProfile[];
  variants: CliProfile[];
  discovered?: boolean;
}

export interface ModelActivity {
  scans: Map<string, { info: ControlInfo; uploading: boolean }>;
  scanErrors: Map<string, { info: ControlInfo; message: string; upload?: boolean }>;
  rowActions: Map<string, "update" | "test">;
  testingAll: { info: ControlInfo | undefined } | null;
  rescanningAll: { info: ControlInfo | undefined } | null;
  busyTriage: Map<string, ControlInfo | undefined>;
  lastTestedTier: Map<string, string | null>;
}

const modelActivity = new WeakMap<ControlClient, StoreApi<ModelActivity>>();

export function activityFor(client: ControlClient) {
  let store = modelActivity.get(client);
  if (!store) {
    store = createStore<ModelActivity>(() => ({
      scans: new Map(),
      scanErrors: new Map(),
      rowActions: new Map(),
      testingAll: null,
      rescanningAll: null,
      busyTriage: new Map(),
      lastTestedTier: new Map(),
    }));
    modelActivity.set(client, store);
  }
  return store;
}

function controlLoginTerminal(machine: Machine): Extract<MachineLogin, { kind: "controlSsh" }> | undefined {
  const terminal = machine.setup.kind === "interactiveLogin" ? machine.setup.terminal : undefined;
  return terminal?.kind === "controlSsh" ? terminal : undefined;
}

function desktopProgress(machine: Machine): string {
  switch (machine.setup.kind) {
    case "probing":
      return "Registering: control plane is connecting to this desktop's hc";
    case "failed":
      return `Registration failed: ${machine.setup.message}`;
    case "confirmInstall":
      return "Registration complete; trp still needs to be installed on this desktop";
    case "ready":
      return "Connected as Machine";
    default:
      return "Registering";
  }
}

function deleteWarning(result: MachineDeleteResult): string | undefined {
  return result.warning ? `${result.warning}. Remaining paths: ${result.paths.join(", ")}` : undefined;
}

function SshLoginTerminal({
  terminal,
  api,
  done,
}: {
  terminal: MachineLogin;
  api: MachineApi;
  done: () => void;
}) {
  const element = useRef<HTMLDivElement>(null);
  const finish = useRef(done);
  finish.current = done;
  useEffect(() => {
    let disposed = false;
    let cleanup: (() => void) | undefined;
    void import("@xterm/xterm").then(({ Terminal }) => {
      if (disposed || !element.current) return;
      const term = themedTerminal(new Terminal({
        cols: 80,
        rows: 14,
        convertEol: true,
      }));
      term.open(element.current);
      const proc = api.login(
        terminal,
        data => term.write(data),
        ok => {
          if (ok) finish.current();
          else term.writeln("\r\nLogin finished without confirmation. Retry or copy the command.");
        },
      );
      const input = term.onData(data => proc.write(data));
      term.focus();
      cleanup = () => {
        input.dispose();
        proc.close();
        term.dispose();
      };
    });
    return () => {
      disposed = true;
      cleanup?.();
    };
  }, [terminal, api]);
  return <div ref={element} className="inline-login-terminal" aria-label="SSH login terminal" />;
}

export function modelGroups(machine: Machine, profiles: CliProfile[], variants: ReturnType<typeof agyVariants>) {
  const groups = new Map<Cli, { health?: CliHealth; models: Map<string, MachineModel> }>();
  for (const health of machine.cliHealth) groups.set(health.cli, { health, models: new Map() });

  function getModel(cli: Cli, model: string) {
    let group = groups.get(cli);
    if (!group) {
      group = { models: new Map() };
      groups.set(cli, group);
    }
    const variant = cli === "agy" ? variants.get(model) : undefined;
    const key = JSON.stringify([variant?.base ?? model, !!variant]);
    let row = group.models.get(key);
    if (!row) {
      row = { machineId: machine.id, cli, model: variant?.base ?? model, suffixTiers: !!variant, tiers: [], profiles: [], variants: [] };
      group.models.set(key, row);
    }
    return row;
  }

  for (const health of machine.cliHealth) {
    if (health.login !== "loggedIn") continue;
    for (const { model, levels } of health.models ?? []) {
      const row = getModel(health.cli, model);
      row.discovered = true;
      if (row.suffixTiers) {
        row.tiers = agyTierOrder.filter(tier => variants.get(`${row.model}-${tier}`)?.base === row.model);
      } else {
        row.tiers = [...new Set([...row.tiers, ...levels])];
      }
    }
  }
  for (const profile of profiles) {
    if (profile.config.machineId !== machine.id) continue;
    const row = getModel(profile.config.cli, profile.config.model);
    if (profile.config.flags.length) {
      row.variants.push(profile);
      continue;
    }
    row.profiles.push(profile);
    if (row.suffixTiers || (row.discovered && row.tiers.length === 0)) continue;
    const tier = profile.config.reasoning?.trim() || null;
    if (!row.tiers.includes(tier)) row.tiers.push(tier);
  }
  return groups;
}

function modelTarget(entry: MachineModel, tier: string | null): TestModelParams {
  return {
    machineId: entry.machineId,
    cli: entry.cli,
    model: entry.suffixTiers ? `${entry.model}-${tier}` : entry.model,
    reasoning: entry.suffixTiers ? null : tier,
  };
}

function profileTarget({ config }: CliProfile, machineId: string, suffixTier: boolean): TestModelParams {
  const { cli, model, flags, reasoning } = config;
  return {
    machineId, cli, model, reasoning: suffixTier ? null : reasoning?.trim() || null,
    ...(flags.length && { flags }),
  };
}

export function targetKey(input: TestModelParams) {
  return modelTargetKey(input);
}

function rowKey(machineId: string, cli: Cli, model: string, suffixTiers: boolean) {
  return modelSpecKey(machineId, cli, model, suffixTiers ? "suffix" : null);
}

function primaryTier(entry: MachineModel, profiles = entry.profiles): string | null {
  if (profiles.length === 0) {
    return ["xhigh", "high"].find(tier => entry.tiers.includes(tier)) ?? entry.tiers[0] ?? null;
  }
  const enabled = profiles.map(profile => profileTier(entry, profile));
  return ["ultra", "max", "xhigh", "high", "medium", "low"].find(tier => enabled.includes(tier))
    ?? enabled.find(tier => tier !== null) ?? null;
}

function controlStatus(machine: Machine): string {
  if (machine.setup.kind === "failed") return "Setup failed";
  if (machine.connection === "offline") return "Offline";
  if (machine.connection === "connecting") return "Connecting";
  switch (machine.setup.kind) {
    case "ready": return "Connected";
    case "probing": return "Scanning";
    case "confirmInstall": return "Install required";
    case "interactiveLogin": return "Sign-in required";
  }
}

function AddMachineModal({
  client,
  machines,
  controlHostName,
  connectingControl,
  onConnectControl,
  api,
  ownDesktop,
  localHc,
  onInstallLocalHc,
  onAdded,
  onClose,
}: {
  client: ControlClient;
  machines: Machine[];
  controlHostName: string;
  connectingControl: boolean;
  onConnectControl(reportError: (message: string) => void): Promise<void>;
  api?: MachineApi;
  ownDesktop?: Machine;
  localHc?: { supported: boolean; version?: string };
  onInstallLocalHc: () => Promise<void>;
  onAdded(machine: Machine): void;
  onClose(): void;
}) {
  const [tab, setTab] = useState<"control" | "ssh-config" | "manual" | "desktop">("control");
  const [sshHosts, setSshHosts] = useState<SshConfigHost[]>([]);
  const [sshLoading, setSshLoading] = useState(true);
  const [sshError, setSshError] = useState("");
  const [filter, setFilter] = useState("");
  const [manualName, setManualName] = useState("");
  const [manualHost, setManualHost] = useState("");
  const [canSleep, setCanSleep] = useState(false);
  const [busyHost, setBusyHost] = useState<string | null>(null);
  const [error, setError] = useState("");
  const control = machines.find(machine => machine.address.kind === "control");
  const status = control && controlStatus(control);
  const busy = busyHost !== null || connectingControl;

  useEffect(() => {
    if (tab !== "ssh-config") return;
    let active = true;
    setSshLoading(true);
    setSshError("");
    void client.call("machine.listSshConfig", {}).then(
      list => {
        if (!active) return;
        setSshHosts(list);
        setSshLoading(false);
      },
      err => {
        if (!active) return;
        setSshError(err instanceof Error ? err.message : String(err));
        setSshLoading(false);
      },
    );
    return () => { active = false; };
  }, [client, tab]);

  async function addSsh(host: string, name: string, sleeps: boolean) {
    const cleanHost = host.trim();
    const cleanName = name.trim() || cleanHost;
    if (!cleanHost) {
      setError("Enter an SSH host name.");
      return;
    }
    setBusyHost(cleanHost);
    setError("");
    try {
      const added = await client.call("machine.create", {
        address: { kind: "ssh", host: cleanHost },
        config: { name: cleanName, canSleep: sleeps },
      });
      onAdded(added);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyHost(null);
    }
  }

  async function connectDesktop() {
    if (!api) return;
    setBusyHost("desktop");
    setError("");
    try {
      const name = await api.localName();
      const added = await client.call("machine.create", {
        address: { kind: "desktop", clientId: client.clientId },
        config: { name, canSleep: true },
      });
      onAdded(added);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyHost(null);
    }
  }

  const q = filter.trim().toLowerCase();
  const filtered = sshHosts.filter(h => !q || `${h.host} ${h.hostname ?? ""} ${h.user ?? ""}`.toLowerCase().includes(q));

  return (
    <ModalDialog aria-label="Add machine" onDismiss={onClose} dismissOnBackdrop>
      <div className="modal-head">
        <div>
          <strong>Add machine</strong>
          <div className="dim-copy">Installed CLIs and models are auto-detected once connected.</div>
        </div>
        <button type="button" className="btn btn-ghost btn-sm" aria-label="Close" onClick={onClose}><Icon name="close" size={14} /></button>
      </div>
      <div className="modal-body">
        <div className="host-tabs" role="tablist">
          <button type="button" role="tab" aria-selected={tab === "control"} className={tab === "control" ? "host-tab active" : "host-tab"}
            onClick={() => setTab("control")}>This control server</button>
          <button type="button" role="tab" aria-selected={tab === "ssh-config"} className={tab === "ssh-config" ? "host-tab active" : "host-tab"}
            onClick={() => setTab("ssh-config")}>Import from ~/.ssh/config</button>
          <button type="button" role="tab" aria-selected={tab === "manual"} className={tab === "manual" ? "host-tab active" : "host-tab"}
            onClick={() => setTab("manual")}>Manual SSH</button>
          {api && <button type="button" role="tab" aria-selected={tab === "desktop"} className={tab === "desktop" ? "host-tab active" : "host-tab"}
            onClick={() => setTab("desktop")}>This desktop</button>}
        </div>

        {tab === "control" && <div className="settings-group">
          <div className="settings-row">
            <div>
              <div className="row-title">{controlHostName}</div>
              <div className="dim-copy">Run CLIs directly on the control server — no SSH needed.</div>
            </div>
            {status
              ? <span className={status === "Connected" ? "badge badge-green" : "badge"}>{status}</span>
              : <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => void onConnectControl(setError)}>
                  {connectingControl ? "Connecting..." : "Connect & Scan"}
                </button>}
          </div>
        </div>}

        {tab === "ssh-config" && <>
          <div className="dim-copy">Hosts from the control server's ~/.ssh/config</div>
          <input className="input" value={filter} placeholder="Filter ~/.ssh/config hosts..." aria-label="Filter SSH config hosts"
            onChange={event => setFilter(event.currentTarget.value)} />
          <div className="settings-group">
            {sshLoading && <div className="settings-row"><span className="dim-copy">Reading ~/.ssh/config...</span></div>}
            {!sshLoading && sshError && <div className="settings-row"><span role="alert">{sshError}</span></div>}
            {!sshLoading && !sshError && filtered.length === 0 && <div className="settings-row">
              <span className="dim-copy">No matching hosts in ~/.ssh/config. Switch to Manual SSH to enter a host directly.</span>
            </div>}
            {!sshLoading && filtered.map(host => {
              const exists = machines.some(m => (m.address.kind === "ssh" && m.address.host === host.host) || m.config.name === host.host);
              const detail = [host.user && host.hostname ? `${host.user}@${host.hostname}` : host.hostname ?? host.user ?? host.host, "SSH"].join(" · ");
              return <div className="settings-row" key={host.host}>
                <div className="row-copy">
                  <div className="row-title">{host.host}</div>
                  <div className="mono dim-copy">{detail}</div>
                </div>
                {exists
                  ? <span className="badge">Added</span>
                  : <button type="button" className="btn btn-primary btn-sm" disabled={busy}
                      onClick={() => void addSsh(host.host, host.host, false)}>
                      {busyHost === host.host ? "Connecting..." : "Connect & Scan"}
                    </button>}
              </div>;
            })}
          </div>
        </>}

        {tab === "manual" && <form id="manual-ssh-form" className="form-stack" onSubmit={event => {
          event.preventDefault();
          void addSsh(manualHost || manualName, manualName || manualHost, canSleep);
        }}>
          <div className="field">
            <label htmlFor="manual-machine-name">Machine name</label>
            <input id="manual-machine-name" className="input" value={manualName} placeholder="e.g. gpu-box-03"
              onChange={event => setManualName(event.currentTarget.value)} />
          </div>
          <div className="field">
            <label htmlFor="manual-machine-host">SSH host</label>
            <input id="manual-machine-host" className="input mono" required value={manualHost} placeholder="e.g. gpu-box-03 or 10.1.33.88"
              onChange={event => setManualHost(event.currentTarget.value)} />
          </div>
          <label className="checkbox-inline">
            <input type="checkbox" checked={canSleep} onChange={event => setCanSleep(event.currentTarget.checked)} />
            <span>This machine can sleep</span>
          </label>
        </form>}

        {tab === "desktop" && api && <div className="settings-group">
          {ownDesktop ? <div className="settings-row">
            <div>
              <div className="row-title">{ownDesktop.config.name}</div>
              <div className="dim-copy">{desktopProgress(ownDesktop)}</div>
            </div>
            <span className="badge badge-green">Connected</span>
          </div> : !localHc?.supported ? <div className="settings-row">
            <div>
              <div className="row-title">herdr-core 0.1.22 or newer required</div>
              <div className="dim-copy">{localHc?.version ? `Detected ${localHc.version}` : "Local hc not detected"}. Install to ~/.local/bin first.</div>
            </div>
            <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => {
              setBusyHost("install-hc");
              setError("");
              void onInstallLocalHc().catch(err => setError(err instanceof Error ? err.message : String(err))).finally(() => setBusyHost(null));
            }}>Install local hc</button>
          </div> : <div className="settings-row">
            <div>
              <div className="row-title">Connect this desktop as a Machine</div>
              <div className="dim-copy">Run local CLIs and browser verification directly on this machine.</div>
            </div>
            <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => void connectDesktop()}>
              {busyHost === "desktop" ? "Connecting..." : "Connect desktop"}
            </button>
          </div>}
        </div>}

        {error && <p role="alert">{error}</p>}
      </div>
      <div className="modal-foot">
        <button type="button" className="btn" onClick={onClose}>Cancel</button>
        {tab === "manual" && <button type="submit" form="manual-ssh-form" className="btn btn-primary" disabled={busy}>
          {busyHost ? "Connecting..." : "Connect & Scan"}
        </button>}
      </div>
    </ModalDialog>
  );
}

function downloadTarget(machine: Machine) {
  return trpDownloadTarget(machine);
}

function MachineTrp({ machine, info }: { machine: Machine; info?: ControlInfo }) {
  const { current, shortVersion, failed, statusText } = machineTrpSummary(machine, info);
  return <span className="machine-trp" title={current ?? undefined}>
    <span className="mono">trp {shortVersion}</span>
    {statusText && <span className={failed ? "sync-failed" : "sync-pending"}> · {statusText}</span>}
  </span>;
}

export function MachinesAndModels({
  client,
  snapshot,
  api,
  routes,
  verifications,
  onVerified,
  onNotify,
  compact = false,
  selectedMachineId,
  onSelectMachine,
  addRequestSeq,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  api?: MachineApi;
  routes?: MachineRoutesHandle;
  verifications: Record<string, ModelVerification>;
  onVerified(key: string, result: ModelVerification): void;
  onNotify?: Notify;
  compact?: boolean;
  selectedMachineId?: string;
  onSelectMachine?(machineId: string): void;
  addRequestSeq?: number;
}) {
  const controlMachineId = useControlMachineId(client);
  const label = useMachineLabel(client, snapshot.machines);
  const controlHostName = useControlHostName(client);
  const resolvedExternalId = selectedMachineId ? findMachine(snapshot.machines, selectedMachineId)?.id ?? selectedMachineId : undefined;
  const [selectedId, setSelectedId] = useState<string>(() => resolvedExternalId ?? snapshot.machines[0]?.id ?? "");
  const [prevExternalId, setPrevExternalId] = useState<string | undefined>(resolvedExternalId);
  const [pendingAddedId, setPendingAddedId] = useState<string | null>(null);
  const [draft, setDraft] = useState<ProfileDraft>();
  const [addOpen, setAddOpen] = useState(false);
  const [prevAddSeq, setPrevAddSeq] = useState(addRequestSeq ?? 0);
  const [connectingControl, setConnectingControl] = useState(false);
  const controlInfo = useStore(client.store, state => state.controlInfo);
  const activity = activityFor(client);
  const { scans, scanErrors, rowActions, testingAll: testingAllToken, lastTestedTier } = useStore(activity);
  const testingAll = testingAllToken !== null && testingAllToken.info === controlInfo;
  const [busyAction, setBusyAction] = useState(false);
  const [error, setError] = useState("");
  const [openLogin, setLogin] = useState<{ machineId: string; terminal: MachineLogin }>();
  const [cliLoginHint, setCliLoginHint] = useState<{ machineId: string; cli: Cli; cmd: string } | null>(null);
  const [collapsedClis, setCollapsedClis] = useState<Record<string, boolean>>({});

  if (addRequestSeq !== undefined && addRequestSeq !== prevAddSeq) {
    setPrevAddSeq(addRequestSeq);
    setAddOpen(true);
  }

  if (resolvedExternalId !== prevExternalId) {
    setPrevExternalId(resolvedExternalId);
    if (resolvedExternalId) {
      if (resolvedExternalId !== pendingAddedId) setPendingAddedId(null);
      setSelectedId(resolvedExternalId);
      setLogin(undefined);
      setCliLoginHint(null);
      setError("");
    }
  }

  const selected = snapshot.machines.find(m => m.id === selectedId) ?? snapshot.machines[0];
  if (draft && (draft.machineId !== selected?.id || draft.controlInfo !== controlInfo)) setDraft(undefined);
  const scan = selected && scans.get(selected.id);
  const scanning = !!scan && scan.info === controlInfo;
  const scanError = selected && scanErrors.get(selected.id);
  const scanMessage = scanError && scanError.info === controlInfo && (!scanError.upload || selected.setup.kind === "failed")
    ? scanError.message : "";
  const relayTarget = selected && fingerprint(controlInfo) && api?.warmControlTrpCache
    ? downloadTarget(selected) : undefined;
  const login = openLogin && openLogin.machineId === selected?.id ? openLogin.terminal : undefined;
  const ownDesktop = snapshot.machines.find(m => m.address.kind === "desktop" && m.address.clientId === client.clientId);

  useEffect(() => {
    if (selected?.id === selectedId) setPendingAddedId(null);
    else if (selected && selectedId !== pendingAddedId) setSelectedId(selected.id);
  }, [selected, selectedId, pendingAddedId]);

  const { confirm, dialog } = useConfirmDialog();
  const agyByMachine = new Map(snapshot.machines.map(machine => [machine.id, agyVariants(machine)]));

  const totalEnabled = snapshot.cliProfiles.length;
  const testableTargets = snapshot.cliProfiles.flatMap(profile => {
    const { machineId: rawMachineId, cli, model } = profile.config;
    if (!rawMachineId) return [];
    const machineId = canonicalMachineId(snapshot.machines, rawMachineId);
    return [profileTarget(profile, machineId, cli === "agy" && !!agyByMachine.get(machineId)?.has(model))];
  });
  const enabledOnSelected = selected ? machineProfileCount(snapshot, selected) : 0;
  const verifiedCount = testableTargets.filter(target => verifications[targetKey(target)]?.ok).length;

  function promptForTrp(machine: Machine) {
    if (machine.address.kind === "control" || machine.setup.kind !== "confirmInstall" ||
        !machine.setup.tools.some(requirement => requirement.tool === "trp")) return;
    const tools = machine.setup.tools.map(requirement => requirement.tool).join(", ");
    confirm({
      title: "Install required tools",
      message: `Install ${tools} on ${machine.config.name}? Troupe will keep trp up to date on this machine.`,
      confirmLabel: "Confirm install",
    }, () => installTools(machine));
  }

  function onAdded(machine: Machine, message = `Added ${machine.config.name}`) {
    const machines = client.store.getState().snapshot.machines;
    setPendingAddedId(machines.some(m => m.id === machine.id) ? null : machine.id);
    setSelectedId(machine.id);
    onSelectMachine?.(machine.id);
    setAddOpen(false);
    onNotify?.(message, "success");
    promptForTrp(machine);
  }

  async function connectControl(reportError: (message: string) => void) {
    setConnectingControl(true);
    reportError("");
    try {
      const added = await client.call("machine.create", {
        address: { kind: "control" },
        config: { name: controlHostName, canSleep: false },
      });
      if (added.address.kind === "control") {
        onAdded(added);
      } else {
        const via = added.address.kind === "ssh" ? `SSH (${added.address.host})` : "a desktop connection";
        onAdded(added, `Already registered as ${added.config.name} via ${via}.`);
      }
    } catch (err) {
      reportError(err instanceof Error ? err.message : String(err));
    } finally {
      setConnectingControl(false);
    }
  }

  async function rescan(machine: Machine, upload?: TrpTarget) {
    const current = () => client.store.getState().controlInfo === controlInfo;
    if (!controlInfo || !current() || activity.getState().scans.get(machine.id)?.info === controlInfo) return;
    const request = { info: controlInfo, uploading: !!upload };
    activity.setState(state => {
      const remaining = new Map(state.scanErrors);
      remaining.delete(machine.id);
      return { scans: new Map(state.scans).set(machine.id, request), scanErrors: remaining };
    });
    setError("");
    try {
      if (upload && api?.warmControlTrpCache) {
        await api.warmControlTrpCache(upload);
        const latest = client.store.getState().snapshot.machines.find(m => m.id === machine.id);
        if (!current() || !latest || downloadTarget(latest) !== upload) return;
        activity.setState(state => ({ scans: new Map(state.scans).set(machine.id, { info: controlInfo, uploading: false }) }));
      }
      const checked = await client.call("machine.check", { id: machine.id });
      if (!current()) return;
      if (machine.setup.kind !== "confirmInstall") promptForTrp(checked);
      routes?.refreshRoutes();
      if (checked.setup.kind !== "failed") onNotify?.(`Rescanned ${label(machine.id)}`, "success");
    } catch (err) {
      if (!current()) return;
      const message = err instanceof Error ? err.message : String(err);
      activity.setState(state => ({
        scanErrors: new Map(state.scanErrors).set(machine.id, { info: controlInfo, message, upload: Boolean(upload) }),
      }));
    } finally {
      const active = activity.getState().scans;
      if (active.get(machine.id)?.info === controlInfo) {
        const remaining = new Map(active);
        remaining.delete(machine.id);
        activity.setState({ scans: remaining });
      }
    }
  }

  function createModelProfile(entry: MachineModel, tier: string | null) {
    return client.call("cliProfile.create", {
      name: formatModelSpecText(label(entry.machineId), entry.model, tier),
      ...modelTarget(entry, tier),
      flags: [],
    });
  }

  async function currentModelProfiles(entry: MachineModel) {
    const all = await client.call("cliProfile.list", {});
    return all.filter(({ config }) =>
      config.flags.length === 0 && config.machineId === entry.machineId && config.cli === entry.cli &&
      (entry.suffixTiers ? agyByMachine.get(entry.machineId)?.get(config.model)?.base === entry.model : config.model === entry.model));
  }

  async function runRowAction(key: string, action: "update" | "test", run: () => Promise<unknown>) {
    if (client.store.getState().controlInfo !== controlInfo) return;
    const current = activity.getState();
    const testing = current.testingAll !== null && current.testingAll.info === controlInfo;
    if (testing || current.rowActions.has(key)) return;
    activity.setState({ rowActions: new Map(current.rowActions).set(key, action) });
    setError("");
    try {
      await run();
    } catch (err) {
      if (client.store.getState().controlInfo === controlInfo) setError(err instanceof Error ? err.message : String(err));
    } finally {
      const remaining = new Map(activity.getState().rowActions);
      remaining.delete(key);
      activity.setState({ rowActions: remaining });
    }
  }

  function removeVariants(key: string, profiles: CliProfile[]) {
    return runRowAction(key, "update", async () => {
      const remaining = new Set((await client.call("cliProfile.list", {})).map(item => item.id));
      for (const { id } of profiles) {
        if (client.store.getState().controlInfo !== controlInfo) return;
        if (remaining.has(id)) await client.call("cliProfile.delete", { id });
      }
    });
  }

  function toggleModel(entry: MachineModel, tier?: string | null) {
    return runRowAction(rowKey(entry.machineId, entry.cli, entry.model, entry.suffixTiers), "update", async () => {
      const matches = (profile: CliProfile) => tier === undefined || profileTier(entry, profile) === tier;
      const disable = entry.profiles.some(matches);
      const current = (await currentModelProfiles(entry)).filter(matches);
      if (disable) {
        for (const profile of current) await client.call("cliProfile.delete", { id: profile.id });
      } else if (current.length === 0) {
        await createModelProfile(entry, tier === undefined ? primaryTier(entry) : tier);
      }
    });
  }

  async function verifyModel(input: TestModelParams, notifyLabel?: string): Promise<ModelVerification> {
    const variant = input.cli === "agy" ? agyByMachine.get(input.machineId)?.get(input.model) : undefined;
    const target = variant ? { ...input, reasoning: null } : input;
    const tier = variant?.tier ?? input.reasoning ?? null;
    let result: ModelVerification;
    try {
      result = await client.call("machine.testModel", target);
    } catch (err) {
      result = { ok: false, detail: err instanceof Error ? err.message : String(err) };
    }
    if (client.store.getState().controlInfo !== controlInfo) return result;
    if (!input.flags?.length) {
      const key = rowKey(input.machineId, input.cli, variant?.base ?? input.model, !!variant);
      activity.setState(state => ({ lastTestedTier: new Map(state.lastTestedTier).set(key, tier) }));
    }
    onVerified(targetKey(target), result);
    if (notifyLabel) {
      if (result.ok) onNotify?.(`Verified ${notifyLabel} (${result.latencyMs}ms)`, "success");
      else onNotify?.(`Verification failed: ${result.detail ?? notifyLabel}`, "error");
    }
    return result;
  }

  function testSingle(entry: MachineModel) {
    return runRowAction(rowKey(entry.machineId, entry.cli, entry.model, entry.suffixTiers), "test", async () => {
      const profiles = await currentModelProfiles(entry);
      const tier = primaryTier(entry, profiles);
      if (!profiles.length) await createModelProfile(entry, tier);
      await verifyModel(modelTarget(entry, tier), formatModelSpecText(label(entry.machineId), entry.model, tier));
    });
  }

  async function testSelected() {
    const current = activity.getState();
    const testing = current.testingAll !== null && current.testingAll.info === controlInfo;
    if (testing || current.rowActions.size > 0 || testableTargets.length === 0) return;
    const token = { info: controlInfo };
    activity.setState({ testingAll: token });
    setError("");
    let okCount = 0;
    try {
      for (const target of testableTargets) {
        if (client.store.getState().controlInfo !== controlInfo) return;
        const result = await verifyModel(target);
        if (client.store.getState().controlInfo !== controlInfo) return;
        if (result.ok) okCount++;
      }
      onNotify?.(`Verified ${okCount}/${testableTargets.length} models`, okCount === testableTargets.length ? "success" : "error");
    } finally {
      if (activity.getState().testingAll === token) activity.setState({ testingAll: null });
    }
  }

  async function copyLoginCommand(command: string, message: string) {
    try {
      await navigator.clipboard.writeText(command);
      onNotify?.(message, "success");
    } catch {
      onNotify?.("Clipboard unavailable. Copy the login command manually.", "error", command);
    }
  }

  async function installTools(machine: Machine) {
    if (machine.setup.kind !== "confirmInstall") return;
    setBusyAction(true);
    setError("");
    try {
      const checked = await confirmMachineInstall(client, api, machine);
      routes?.refreshRoutes();
      if (checked?.setup.kind === "ready") onNotify?.(`Installed tools on ${label(machine.id)}`, "success");
      if (checked && machine.setup.tools.every(requirement => requirement.tool !== "trp")) promptForTrp(checked);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyAction(false);
    }
  }

  function removeMachine(machine: Machine) {
    confirmMachineRemoval(confirm, client, machine, async result => {
      await routes?.removeLocalRoute(machine).catch(() => {});
      const warn = deleteWarning(result);
      if (warn) setError(warn);
      onNotify?.(`Removed ${machine.config.name}`, "success");
    }, () => {
      setPendingAddedId(current => (current === machine.id ? null : current));
      setError("");
    });
  }

  const hostFor = (m: Machine) => (m.address.kind === "ssh" ? m.address.host : "");
  const localHc = routes?.localHc;
  const localReg = selected ? routes?.desktopRegs[selected.id] : undefined;
  const controlLogin = selected ? controlLoginTerminal(selected) : undefined;
  const requestedLogin = selected?.setup.kind === "interactiveLogin" ? selected.setup.terminal : undefined;
  const desktopLogin: Extract<MachineLogin, { kind: "desktopLocal" }> | undefined =
    requestedLogin?.kind === "desktopLocal"
      ? requestedLogin
      : localReg?.kind === "login" && selected
        ? { kind: "desktopLocal", sshHost: hostFor(selected) }
        : undefined;
  const copyHost = (login ?? controlLogin ?? desktopLogin)?.sshHost ?? (requestedLogin && selected ? hostFor(selected) : undefined);
  const showSetupBanner = !!selected && (
    selected.setup.kind !== "ready"
    || localReg?.kind === "login"
    || localReg?.kind === "missingHc"
    || localReg?.kind === "failed"
    || !!login
  );

  const unboundProfiles = snapshot.cliProfiles.filter(profile => !profile.config.machineId);
  const onlineCount = snapshot.machines.filter(m => m.connection === "online").length;
  const fleetCtx = { snapshot, controlMachineId, controlInfo, verifications, routes };
  const triage = computeNeedsAttention(fleetCtx);
  const setupFailed = selected?.setup.kind === "failed" || localReg?.kind === "failed";

  function selectMachine(machineId: string) {
    setPendingAddedId(null);
    setSelectedId(machineId);
    onSelectMachine?.(machineId);
    setLogin(undefined);
    setCliLoginHint(null);
    setError("");
  }

  return <div className="machines-models" aria-label="Machines & Models">
    {dialog}
    {draft && selected && <CliProfileEditor client={client} draft={draft}
      health={selected.cliHealth.find(health => health.cli === draft.cli)} machineName={label(draft.machineId)}
      onClose={() => setDraft(undefined)} />}
    {compact ? <div className="host-bar">
      <div className="host-tabs" role="tablist" aria-label="Machines">
        {snapshot.machines.map(machine => {
          const count = machineProfileCount(snapshot, machine);
          const isActive = selected?.id === machine.id;
          return <button
            key={machine.id}
            type="button"
            role="tab"
            aria-selected={isActive}
            className={isActive ? "host-tab active" : "host-tab"}
            onClick={() => selectMachine(machine.id)}
          >
            <span className={`dot ${machine.connection === "online" ? "dot-green" : machine.connection === "connecting" ? "dot-amber pulse" : "dot-dim"}`} />
            <span>{label(machine.id)}</span>
            {count > 0 && <span className="badge count-badge">{count}</span>}
          </button>;
        })}
      </div>
      <div className="host-actions">
        <button type="button" className="btn btn-ghost btn-sm" onClick={() => setAddOpen(true)}>+ Add machine</button>
        {selected && <button type="button" className="btn btn-sm" disabled={scanning} onClick={() => void rescan(selected)}>
          {scanning && !scan.uploading ? "Scanning..." : <><Icon name="refresh" size={14} /> Rescan</>}
        </button>}
        <button type="button" className="btn btn-secondary btn-sm" disabled={testingAll || rowActions.size > 0 || testableTargets.length === 0} onClick={() => void testSelected()}>
          {testingAll ? "Testing..." : `Test selected (${testableTargets.length})`}
        </button>
      </div>
    </div> : <>
      <div className="machines-toolbar">
        <span className="settings-xs-copy">
          Select a Machine to inspect CLIs, enable models, or configure launch flags ({onlineCount}/{snapshot.machines.length} online)
        </span>
        <div className="host-actions">
          {addRequestSeq === undefined && <button type="button" className="btn btn-primary btn-sm" onClick={() => setAddOpen(true)}>+ Add machine</button>}
          {selected && <button type="button" className="btn btn-sm" disabled={scanning} onClick={() => void rescan(selected)}>
            {scanning && !scan.uploading ? "Scanning..." : <><Icon name="refresh" size={14} /> Rescan</>}
          </button>}
          <button type="button" className="btn btn-secondary btn-sm" disabled={testingAll || rowActions.size > 0 || testableTargets.length === 0} onClick={() => void testSelected()}>
            {testingAll ? "Testing..." : `Test selected (${testableTargets.length})`}
          </button>
        </div>
      </div>
      {snapshot.machines.length > 0 && <div className="host-tabs machine-strip" role="tablist" aria-label="Machines">
        {snapshot.machines.map(machine => {
          const count = machineProfileCount(snapshot, machine);
          const isActive = selected?.id === machine.id;
          const warns = machineAttentionCount(fleetCtx, machine, triage);
          const trp = machineTrpSummary(machine, controlInfo);
          const name = label(machine.id);
          const addr = machineAddressLabel(machine);
          const connLabel = machine.connection === "online" ? "Online" : machine.connection === "connecting" ? "Connecting" : "Offline";
          return <button
            key={machine.id}
            type="button"
            role="tab"
            aria-selected={isActive}
            className={isActive ? "host-tab machine-card active" : "host-tab machine-card"}
            onClick={() => selectMachine(machine.id)}
          >
            <div className="machine-card-top">
              <span className="machine-card-name" title={name}>
                <span className={`dot ${machine.connection === "online" ? "dot-green" : machine.connection === "connecting" ? "dot-amber pulse" : "dot-dim"}`} aria-hidden="true" />
                <span className="machine-card-name-text">{name}</span>
                <span className="sr-only"> ({connLabel})</span>
              </span>
              <span className="badge badge-mono count-badge">{count}</span>
            </div>
            <div className="machine-card-meta">
              <span className="machine-card-addr" title={addr}>{addr}</span>
              {warns > 0
                ? <span className="machine-card-warn">{warns} {warns === 1 ? "notice" : "notices"}</span>
                : <span className="machine-card-trp" title={`trp ${trp.shortVersion}`}>trp {trp.shortVersion}</span>}
            </div>
          </button>;
        })}
      </div>}
    </>}

    {api && localHc && !localHc.supported && <div className="settings-group setup-banner setup-banner-amber">
      <div className="settings-row">
        <div className="setup-banner-left">
          <Icon name="warning" size={16} className="setup-banner-icon" />
          <div>
            <div className="row-title">herdr-core 0.1.22 or newer required on this desktop</div>
            <div className="dim-copy">{localHc.version ? `Detected ${localHc.version}` : "Local hc not detected"}. Install to ~/.local/bin for direct terminal streaming.</div>
          </div>
        </div>
        <button type="button" className="btn btn-primary btn-sm" disabled={busyAction} onClick={() => {
          setBusyAction(true);
          setError("");
          void routes?.installLocalHc()
            .then(() => onNotify?.("Installed local hc", "success"))
            .catch(err => setError(err instanceof Error ? err.message : String(err)))
            .finally(() => setBusyAction(false));
        }}>Install local hc</button>
      </div>
    </div>}

    {(error || scanMessage || routes?.routeError) && <p role="alert" className="inline-alert">{error || scanMessage || routes?.routeError}</p>}

    {!selected ? <div className="settings-group">
      <div className="settings-row">
        <div>
          <div className="row-title">No machines connected yet</div>
          <div className="dim-copy">Scan {controlHostName} for installed CLIs and models.</div>
        </div>
        <div className="host-actions">
          <button type="button" className="btn btn-primary btn-sm" disabled={connectingControl} onClick={() => void connectControl(setError)}>
            {connectingControl ? "Connecting..." : "Connect control server"}
          </button>
          <button type="button" className="btn btn-sm" onClick={() => setAddOpen(true)}>+ Add machine</button>
        </div>
      </div>
    </div> : <div className="machine-panel">
      {compact ? <div className="section-label">
        <span className="machine-identity">
          <span><strong>{label(selected.id)}</strong> · {selected.address.kind === "ssh" ? `Remote SSH (${selected.address.host})`
            : selected.address.kind === "desktop" ? "Desktop" : "Control server"}
            {selected.connection !== "online" && ` · ${selected.connection === "connecting" ? "Connecting" : "Offline"}`}
          </span>
          <span><span className="mono">hc {selected.hcVersion ?? "unknown"}</span>
            {" · "}<MachineTrp machine={selected} info={controlInfo} />
          </span>
        </span>
        <span className="section-meta">
          <span>
            {enabledOnSelected} enabled{totalEnabled !== enabledOnSelected ? ` · ${totalEnabled} total` : ""}
            {verifiedCount > 0 ? ` · ${verifiedCount} verified` : ""}
          </span>
          <button type="button" className="btn btn-ghost btn-xs" disabled={busyAction} onClick={() => removeMachine(selected)}>Remove</button>
        </span>
      </div> : <div className="settings-group machine-identity-card">
        <div className="settings-row">
          <div className="machine-identity machine-identity-main">
            <div className="machine-identity-top">
              <span className={`dot ${selected.connection === "online" ? "dot-green" : selected.connection === "connecting" ? "dot-amber pulse" : "dot-dim"}`} aria-hidden="true" />
              <strong className="machine-identity-name">{label(selected.id)}</strong>
              {selected.connection === "online" && <span className="sr-only"> (Online)</span>}
              <span className="badge">{selected.address.kind === "ssh" ? `Remote SSH (${selected.address.host})`
                : selected.address.kind === "desktop" ? "Desktop" : "Control plane"}</span>
              {selected.connection !== "online" && <span className="badge badge-amber">
                {selected.connection === "connecting" ? "Connecting" : "Offline"}
              </span>}
              {selected.config.canSleep && <span className="badge">Can sleep</span>}
            </div>
            <div className="settings-xs-copy">
              <span className="mono">hc {selected.hcVersion ?? "unknown"}</span>
              {" · "}
              <MachineTrp machine={selected} info={controlInfo} />
              {" · "}
              <span>
                {enabledOnSelected} enabled{totalEnabled !== enabledOnSelected ? ` · ${totalEnabled} total` : ""}
                {verifiedCount > 0 ? ` · ${verifiedCount} verified` : ""}
              </span>
            </div>
          </div>
          <div className="machine-identity-controls">
            <MachineProfilePicker client={client} machine={selected} profiles={snapshot.machineProfiles} />
            <button type="button" className="btn btn-ghost btn-sm" disabled={busyAction} onClick={() => removeMachine(selected)}>Remove</button>
          </div>
        </div>
      </div>}

      {showSetupBanner && <div className={setupFailed ? "settings-group setup-banner setup-banner-red" : "settings-group setup-banner setup-banner-amber"}>
        <div className="settings-row">
          <div className="setup-banner-left">
            <Icon name="warning" size={16} className="setup-banner-icon" />
            <div>
              <div className="row-title">
                {selected.setup.kind === "probing" && "Connecting to machine..."}
                {selected.setup.kind === "confirmInstall" && `Install required tools (${selected.setup.tools.map(t => `${t.tool} ${t.minimumVersion}`).join(", ")})`}
                {selected.setup.kind === "interactiveLogin" && "SSH interactive login required"}
                {selected.setup.kind === "failed" && (selected.connection === "online" ? <span className="below-baseline">{selected.setup.message}</span> : `Connection failed: ${selected.setup.message}`)}
                {selected.setup.kind === "ready" && localReg?.kind === "login" && "Local desktop SSH login required"}
                {selected.setup.kind === "ready" && localReg?.kind === "missingHc" && "Remote hc requires install or upgrade"}
                {selected.setup.kind === "ready" && localReg?.kind === "failed" && localReg.message}
              </div>
              {selected.address.kind === "desktop" && selected.setup.kind !== "failed" && <div className="dim-copy">{desktopProgress(selected)}</div>}
              {selected.setup.kind !== "ready" && localReg?.kind === "failed" && <div className="dim-copy">{localReg.message}</div>}
            </div>
          </div>
          <div className="host-actions">
            {selected.setup.kind === "confirmInstall" && <button type="button" className="btn btn-primary btn-sm" disabled={busyAction}
              onClick={() => void installTools(selected)}>Confirm install</button>}
            {controlLogin && api && <button type="button" className="btn btn-primary btn-sm" onClick={() => setLogin({ machineId: selected.id, terminal: controlLogin })}>Sign in via control plane</button>}
            {desktopLogin && api && <button type="button" className="btn btn-sm" onClick={() => setLogin({ machineId: selected.id, terminal: desktopLogin })}>Sign in locally</button>}
            {copyHost && <button type="button" className="btn btn-sm" onClick={() => {
              try {
                const safeHost = checkHost(copyHost);
                void copyLoginCommand(`trp machine add ${safeHost}`, "Copied login command");
              } catch (err) {
                setError(err instanceof Error ? err.message : String(err));
              }
            }}>Copy command</button>}
            {selected.setup.kind === "failed" && <button type="button" className="btn btn-sm" disabled={scanning}
              onClick={() => void rescan(selected)}>Retry</button>}
            {relayTarget && <button type="button" className="btn btn-primary btn-sm" disabled={scanning}
              onClick={() => void rescan(selected, relayTarget)}>
              {scanning && scan.uploading ? "Uploading..." : "Upload from this computer & retry"}
            </button>}
          </div>
        </div>
        {login && api && <div className="settings-row">
          <SshLoginTerminal terminal={login} api={api} done={() => {
            setLogin(undefined);
            routes?.refreshRoutes();
            void rescan(selected);
          }} />
        </div>}
      </div>}

      <div className={compact ? "settings-group" : "cli-group-list"}>
        {selected.cliHealth.length === 0 && <div className={compact ? "settings-row" : "settings-group"}>
          <div className={compact ? undefined : "settings-row"}>
            <span className="dim-copy">No CLIs detected yet on {label(selected.id)}. Click Rescan to probe Codex, Antigravity, and Claude Code.</span>
          </div>
        </div>}
        {Array.from(modelGroups(selected, snapshot.cliProfiles, agyByMachine.get(selected.id)!), ([cli, { health, models }]) => {
          const discovered = [...models.values()].filter(entry => entry.discovered);
          const scans = cli === "codex" ? health?.profiles ?? [] : [];
          const cliKey = `${selected.id}:${cli}`;
          const expanded = compact || !collapsedClis[cliKey];
          function openEditor(entry: ProfileModel = discovered[0] ?? { model: "", tiers: [], suffixTiers: false }, profiles: CliProfile[] = []) {
            setDraft({ controlInfo, machineId: selected.id, cli, entry, models: discovered, profiles });
          }
          return <div key={cli} className={compact ? undefined : "settings-group"}>
            <div className="settings-row-head">
              <div className="cli-head-left">
                {compact ? <strong>{cliDisplayName(cli)}</strong>
                  : <button type="button" className="cli-collapse-btn" aria-expanded={expanded}
                      onClick={() => setCollapsedClis(prev => ({ ...prev, [cliKey]: !prev[cliKey] }))}>
                      <Icon name={expanded ? "chevron-down" : "chevron-right"} size={14} />
                      <strong>{cliDisplayName(cli)}</strong>
                    </button>}
                <span className={health?.versionStatus === "belowBaseline" ? "mono below-baseline" : "mono dim-copy"}>
                  {health?.version ? `v${health.version}` : health ? "not installed" : "Version unknown"}
                </span>
                {health?.login === "loggedIn"
                  ? <span className="badge badge-green">Signed in</span>
                  : health?.login === "loggedOut"
                    ? <span className="badge badge-amber">Not signed in</span>
                    : <span className="badge">Status unknown</span>}
                {scans.length > 0 && <span className="badge badge-cyan"
                  title={`Auto-scanned from ~/.codex/*.config.toml on ${label(selected.id)}: ${scans.map(name => name + ".config.toml").join(", ")}`}>
                  <Icon name="folder" size={14} />~/.codex: {scans.join(", ")}
                </span>}
              </div>
              <div className="cli-head-right">
                {health?.login === "loggedOut"
                  ? <button type="button" className="btn btn-sm" onClick={() => {
                      setError("");
                      try {
                        const cmd = cliLoginCommand(selected, cli);
                        setCliLoginHint({ machineId: selected.id, cli, cmd });
                        void copyLoginCommand(cmd, `Run in terminal: ${cmd}`);
                      } catch (err) {
                        setCliLoginHint(null);
                        setError(err instanceof Error ? err.message : String(err));
                      }
                    }}>Sign in via terminal</button>
                  : <span className="dim-copy">{models.size} {models.size === 1 ? "model" : "models"}</span>}
                <button type="button" className="btn btn-xs" onClick={() => openEditor()}>
                  <Icon name="plus" size={14} />Add with flags
                </button>
              </div>
            </div>
            {expanded && <>
              {health?.login === "loggedIn" && models.size === 0 && <div className="settings-row">
                <span className="dim-copy">No models returned yet. Click Rescan to refresh available {cliDisplayName(cli)} models.</span>
              </div>}
              {Array.from(models.values(), entry => {
                const key = rowKey(selected.id, cli, entry.model, entry.suffixTiers);
                const on = entry.profiles.length > 0;
                const busy = rowActions.has(key) || testingAll;
                const testing = rowActions.get(key) === "test" || (testingAll && on);
                const tier = primaryTier(entry);
                const primaryResult = verifications[targetKey(modelTarget(entry, tier))];
                const previousTier = lastTestedTier.get(key);
                const verified = primaryResult ?? (previousTier !== undefined ? verifications[targetKey(modelTarget(entry, previousTier))] : undefined);
                const tierPrefix = primaryResult ? "" : `${previousTier ?? "Default"} · `;
                return <Fragment key={key}>
                  <div className={on ? "settings-row model-row selected" : "settings-row model-row"}>
                    <label className="model-row-left" title={entry.model}>
                      <input type="checkbox" aria-label={entry.model} checked={on} disabled={busy}
                        onChange={() => void toggleModel(entry)} />
                      <ModelSpec model={entry.model} />
                    </label>
                    {entry.tiers.some(level => level !== null) && <div className="model-tiers" role="group" aria-label={`${entry.model} reasoning tiers`}>
                      {entry.tiers.map(level => <button key={level ?? ""} type="button" className="model-tier" title={level ?? "Default"} disabled={busy}
                        aria-pressed={entry.profiles.some(profile => profileTier(entry, profile) === level)}
                        onClick={() => void toggleModel(entry, level)}>{level ?? "Default"}</button>)}
                    </div>}
                    <div className="model-row-right">
                      {verified && (verified.ok
                        ? <span className="verify-ok" title={(primaryResult ? tier : previousTier) ?? "Default"}>{tierPrefix}<Icon name="check" size={14} label="Verified" /> {verified.latencyMs}ms</span>
                        : <span className="verify-fail" title={tierPrefix + (verified.detail ?? "Failed")}>{tierPrefix}<Icon name="close" size={14} label="Verification failed" /> {verified.detail ?? "Failed"}</span>)}
                      <button type="button" className="btn btn-ghost btn-xs" onClick={() => openEditor(entry)}>
                        <Icon name="plus" size={14} />Flags
                      </button>
                      <button type="button" className="btn btn-xs" title={formatModelSpecText(null, entry.model, tier)}
                        disabled={busy || selected.connection !== "online"} onClick={() => void testSingle(entry)}>
                        {testing ? "Testing..." : primaryResult?.ok ? "Retest" : "Test"}
                      </button>
                    </div>
                  </div>
                  {groupVariants(entry.variants).map(profiles => {
                    const levels = profiles.map(profile => profileTier(entry, profile));
                    const primary = profiles[levels.indexOf(primaryTier(entry, profiles))];
                    const target = profileTarget(primary, entry.machineId, entry.suffixTiers);
                    const { flags } = primary.config;
                    const variantKey = JSON.stringify([key, flags]);
                    const machineName = label(entry.machineId);
                    const name = groupLabel(machineName, entry, profiles);
                    function removeGroup() {
                      const count = profiles.length;
                      confirm({
                        title: count === 1 ? "Remove CLI Profile" : "Remove CLI Profiles",
                        message: `Remove ${count} CLI Profile${count === 1 ? "" : "s"} for ${entry.model} with ${formatFlags(flags)} on ${machineName}?`,
                        confirmLabel: "Remove", danger: true,
                      }, () => removeVariants(variantKey, profiles));
                    }
                    function toggle(level: Tier) {
                      const matches = profiles.filter(profile => profileTier(entry, profile) === level);
                      if (matches.length === profiles.length) return removeGroup();
                      if (matches.length) return void removeVariants(variantKey, matches);
                      void runRowAction(variantKey, "update", async () => {
                        const existing = await client.call("cliProfile.list", {});
                        if (client.store.getState().controlInfo !== controlInfo) return;
                        const input = { cli, machineId: entry.machineId, flags };
                        const added = variantConfigs(machineName, entry, input, [...levels, level], name).filter(item => item.tier === level);
                        for (const { config } of profileDiff(existing, [], added).creates) await client.call("cliProfile.create", config);
                      });
                    }
                    return <ProfileVariant key={variantKey} entry={entry} profiles={profiles} label={name}
                      verified={verifications[targetKey(target)]} busy={rowActions.has(variantKey) || testingAll}
                      testing={rowActions.get(variantKey) === "test" || testingAll} online={selected.connection === "online"}
                      onEdit={() => openEditor(entry, profiles)} onToggle={toggle}
                      onTest={() => void runRowAction(variantKey, "test", () => verifyModel(target, formatProfileName(primary)))}
                      onRemove={removeGroup} />;
                  })}
                </Fragment>;
              })}
              {health && health.login !== "loggedIn" && <div className="settings-row">
                <span className="dim-copy">
                  Sign in to auto-discover available {cliDisplayName(cli)} models on this machine.
                  {cliLoginHint?.machineId === selected.id && cliLoginHint.cli === cli && <> Run <code className="mono">{cliLoginHint.cmd}</code> and click Rescan.</>}
                </span>
              </div>}
            </>}
          </div>;
        })}
      </div>
    </div>}

    {!compact && unboundProfiles.length > 0 && <div>
      <div className="section-label"><span>Shared models (not pinned to a machine)</span><span>{unboundProfiles.length}</span></div>
      <div className="settings-group">
        {unboundProfiles.map(profile => <div className="settings-row" key={profile.id}>
          <ModelSpec machineName="Any machine" model={profile.config.model} tier={profile.config.reasoning} flagsText={formatFlags(profile.config.flags)} />
          <button type="button" className="btn btn-ghost btn-xs" onClick={() => confirm({
            title: "Remove shared model", message: `Remove "${formatProfileName(profile)}" from the shared model list?`,
            confirmLabel: "Remove", danger: true,
          }, () => client.call("cliProfile.delete", { id: profile.id }))}>Remove</button>
        </div>)}
      </div>
    </div>}

    {addOpen && <AddMachineModal
      client={client}
      machines={snapshot.machines}
      controlHostName={controlHostName}
      connectingControl={connectingControl}
      onConnectControl={connectControl}
      api={api}
      ownDesktop={ownDesktop}
      localHc={localHc}
      onInstallLocalHc={async () => {
        if (routes) await routes.installLocalHc();
        else if (api) await api.installLocalHc();
      }}
      onAdded={onAdded}
      onClose={() => setAddOpen(false)}
    />}
  </div>;
}
