import { useCallback, useContext, useState, useSyncExternalStore } from "react";
import { useStore } from "zustand";
import type { ControlClient } from "./control-client";
import { useConfirmDialog } from "./confirm-dialog";
import { LocalPairingNote, serviceTitle, switchProfile, useLocalStatus } from "./local-control";
import { ControlConnectionsContext } from "./connection-status";
import { encodePairingCode } from "./control-profiles";
import { ManageConnections, ProfileNotice, sshAddress, switchChoices } from "./control-profile-editor";
import type { DesktopUpdaterApi } from "./desktop-updater-api";
import { DesktopUpdatesPanel } from "./desktop-updates";
import type { Snapshot } from "./generated/contract";
import { Icon } from "./icons";
import { ProgressRing, setupProgress } from "./onboarding";
import type { Notify } from "./toast-stack";

const noopSnapshot = () => null;

export function SettingsSystem({
  client,
  snapshot,
  updater,
  onOpenOnboarding,
  onNotify,
}: {
  client: ControlClient;
  snapshot: Snapshot;
  updater?: DesktopUpdaterApi;
  onOpenOnboarding?(): void;
  onNotify: Notify;
}) {
  const control = useContext(ControlConnectionsContext);
  const controlHostName = useStore(client.store, state => state.controlHostName);
  const controlVersion = useStore(client.store, state => state.controlVersion);
  const [manageOpen, setManageOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const local = control?.state.target?.kind === "local";
  const { status: service, reload } = useLocalStatus(local ? control?.api : undefined);
  const { confirm, dialog } = useConfirmDialog();
  function manageService(uninstall: boolean) {
    if (!control || !local) return;
    confirm(uninstall ? {
      title: "Uninstall background service?",
      message: "This will stop the local control plane and remove its background service. All Project and Session data will be kept on this machine.",
      danger: true, confirmLabel: "Uninstall",
    } : {
      title: "Restart background service?",
      message: "This will briefly disconnect clients from the local control plane. Troupe will reconnect automatically.",
      confirmLabel: "Restart",
    }, async () => {
      const result = uninstall ? await control.api.uninstallLocalControl() : await control.api.restartLocalControl();
      reload();
      if (!result.ok) throw Error(result.message);
      if (!uninstall) control.onRetry();
    });
  }

  const progress = setupProgress(snapshot);
  const openProjects = snapshot.projects.filter(project => !project.closed);
  const onEditing = control?.onEditing;
  const subscribeEditing = useCallback(() => {
    if (!onEditing || !manageOpen) return () => {};
    onEditing(true);
    return () => { onEditing(false); };
  }, [onEditing, manageOpen]);
  useSyncExternalStore(subscribeEditing, noopSnapshot, noopSnapshot);

  function closeManage() {
    setManageOpen(false);
    if (local) reload();
  }

  async function copyPairingCode() {
    if (!control) return;
    setError("");
    let code: string;
    const hosts = await control.api.listLocalSshHosts().catch(() => []);
    try {
      code = encodePairingCode(control.state, control.controlHostName ?? controlHostName ?? undefined, hosts);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not create the pairing code.");
      return;
    }
    try {
      await navigator.clipboard.writeText(code);
      onNotify("Pairing code copied.", "success");
    } catch {
      onNotify("Clipboard unavailable. Copy the pairing code manually.", "error", code);
    }
  }

  async function selectProfile(id: string) {
    if (!control || busy) return;
    setBusy(true);
    setError("");
    try {
      if (!(await switchProfile(control, id))) setManageOpen(true);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not switch control planes.");
    } finally {
      setBusy(false);
    }
  }

  const target = control?.state.target ?? null;
  const override = control?.state.override ?? null;
  const activeProfileId = control?.state.activeProfileId ?? null;
  const displayName = target?.name ?? controlHostName ?? "Control plane";

  return <div className="settings-system">
    {dialog}
    <section className="settings-surface-card" aria-label="Control Plane Connection">
      <div className="settings-card-head">
        <div className="settings-card-head-left">
          <Icon name="server" size={16} />
          <strong>Control Plane Connection</strong>
          <span className={override ? "badge badge-amber" : "badge badge-green"}>{override ? "Override" : "Connected"}</span>
        </div>
        {control && <div className="settings-card-head-right">
          {!local && override !== "TROUPE_CONTROL_COMMAND" && <button type="button" className="btn btn-sm" onClick={() => void copyPairingCode()}>
            <Icon name="copy" size={14} /> Copy pairing code
          </button>}
          <button type="button" className="btn btn-sm" onClick={() => setManageOpen(true)}>
            <Icon name="sliders" size={14} /> Manage connections...
          </button>
        </div>}
      </div>

      <div className="settings-card-body">
        {control ? <>
          <dl className="settings-meta-grid">
            <div>
              <dt>Active profile</dt>
              <dd>{displayName}</dd>
            </div>
            <div>
              <dt>{local ? "Connection" : "SSH endpoint"}</dt>
              <dd className={local ? undefined : "mono"}>{local ? "Direct local" : target ? sshAddress(target) : "Custom command"}</dd>
            </div>
            {(local || control.controlHostName || controlHostName) && <div>
              <dt>Control plane machine</dt>
              <dd className="mono">{control.controlHostName || controlHostName || target?.host}</dd>
            </div>}
            {local && <div>
              <dt>Background service</dt>
              <dd>{service ? <>
                <span className={service.running ? "dot dot-green" : "dot dot-amber"} aria-hidden="true" />{" "}
                {!service.installed ? "Not set up" : service.running ? "Running" : "Stopped"} · {serviceTitle(service.serviceManager)}
              </> : service === null ? "Unavailable" : "Checking…"}</dd>
            </div>}
            {target?.proxyJump && <div>
              <dt>Jump host</dt>
              <dd className="mono">{target.proxyJump}</dd>
            </div>}
          </dl>
          <ProfileNotice state={control.state} />
          {local ? <>
            <div className="local-service-actions">
              <span><Icon name="package" size={14} /><code>trp {controlVersion ?? service?.trpVersion ?? "…"}</code>
                · herdr-core {service ? (service.hcRunning ? service.hcVersion ?? "running" : "unavailable") : "…"}</span>
              <button className="btn btn-sm" disabled={!service?.installed || busy} onClick={() => manageService(false)}>
                <Icon name="refresh" size={14} />Restart
              </button>
              <button className="btn btn-sm btn-danger-ghost" disabled={!service?.installed || busy} onClick={() => manageService(true)}>
                <Icon name="trash" size={14} />Uninstall
              </button>
            </div>
            <div className="info-strip machine-sleep-warning">
              <span className="dot dot-amber" aria-hidden="true" />
              <span><strong>This machine can sleep.</strong> Closing the lid or shutting down pauses coding Roles. Choose an always-on control plane to keep work running.</span>
            </div>
            <LocalPairingNote />
          </> : override === "TROUPE_CONTROL_COMMAND"
            ? <div className="settings-xs-copy">Custom control commands have no shareable SSH pairing code.</div>
            : <div className="settings-xs-copy">Pairing codes include host details only — never SSH keys or tokens.</div>}

          <div className="settings-cp-list">
            <div className="settings-xs-copy">Switch Control Plane profile</div>
            {switchChoices(control.state).map(profile => {
              const current = !override && profile.id === activeProfileId;
              const addr = profile.address;
              return <div key={profile.id} className={current ? "settings-cp-row active" : "settings-cp-row"}>
                <div className="settings-cp-row-copy">
                  <strong>{profile.name}</strong>
                  <code className="mono settings-xs-copy">{addr}</code>
                </div>
                {current
                  ? <span className="badge badge-green"><Icon name="check" size={14} /> Active</span>
                  : <button type="button" className="btn btn-xs" aria-label={`Switch to ${profile.name}`} disabled={Boolean(override) || busy}
                      onClick={() => void selectProfile(profile.id)}>Switch</button>}
              </div>;
            })}
          </div>
          {error && <p role="alert" className="settings-inline-alert">{error}</p>}
        </> : <>
          <dl className="settings-meta-grid">
            <div>
              <dt>Control plane</dt>
              <dd>{displayName}</dd>
            </div>
            {controlVersion && <div>
              <dt>Version</dt>
              <dd className="mono">{controlVersion}</dd>
            </div>}
          </dl>
          <div className="settings-xs-copy">Connection profile switching and pairing codes are available in the desktop app.</div>
        </>}
      </div>
    </section>

    <DesktopUpdatesPanel api={updater} client={client} />

    <section className="settings-surface-card" aria-label="Setup Guide">
      <div className="settings-card-head">
        <div className="settings-card-head-left">
          <ProgressRing done={progress.done} total={progress.total} />
          <strong>Setup Guide</strong>
          <span className={progress.done === progress.total ? "badge badge-green" : "badge badge-amber"}>
            {progress.done} / {progress.total} completed
          </span>
        </div>
        {onOpenOnboarding && <button type="button" className="btn btn-sm" onClick={onOpenOnboarding}>Open Setup Guide</button>}
      </div>
      <div className="settings-row">
        <div className="row-copy">
          <div className="row-title">1. Connect Machines &amp; enable CLI Profiles</div>
          <div className="settings-xs-copy">
            {snapshot.machines.length} {snapshot.machines.length === 1 ? "machine" : "machines"} registered · {snapshot.cliProfiles.length} CLI {snapshot.cliProfiles.length === 1 ? "Profile" : "Profiles"} enabled
          </div>
        </div>
        <span className={progress.step1Done ? "badge badge-green" : "badge badge-amber"}>
          {progress.step1Done && <Icon name="check" size={14} />}
          {progress.step1Done ? "Done" : "Pending"}
        </span>
      </div>
      <div className="settings-row">
        <div className="row-copy">
          <div className="row-title">2. Create Project &amp; assign Team</div>
          <div className="settings-xs-copy">
            {openProjects.length > 0
              ? `${openProjects.slice(0, 4).map(project => project.config.name).join(", ")}${openProjects.length > 4 ? ` +${openProjects.length - 4}` : ""} active`
              : "No Projects created yet"}
          </div>
        </div>
        <span className={progress.step2Done ? "badge badge-green" : "badge badge-amber"}>
          {progress.step2Done && <Icon name="check" size={14} />}
          {progress.step2Done ? "Done" : "Pending"}
        </span>
      </div>
    </section>

    {manageOpen && control && <ManageConnections control={control} close={closeManage} />}
  </div>;
}
