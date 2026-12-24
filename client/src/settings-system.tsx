import { useCallback, useContext, useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { useStore } from "zustand";
import type { ControlClient } from "./control-client";
import { ControlConnectionsContext } from "./connection-status";
import { encodePairingCode } from "./control-profiles";
import { ProfileEditor, ProfileNotice, sshAddress } from "./control-profile-editor";
import type { DesktopUpdaterApi } from "./desktop-updater-api";
import { DesktopUpdatesPanel } from "./desktop-updates";
import type { Snapshot } from "./generated/contract";
import { Icon } from "./icons";
import { ModalDialog } from "./modal-dialog";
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
      control.onChanged(await control.api.selectProfile(id));
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not switch control planes.");
    } finally {
      setBusy(false);
    }
  }

  const target = control?.state.target ?? null;
  const override = control?.state.override ?? null;
  const profiles = control?.state.profiles ?? [];
  const activeProfileId = control?.state.activeProfileId ?? null;
  const displayName = target?.name ?? controlHostName ?? "Control plane";

  return <div className="settings-system">
    <section className="settings-surface-card" aria-label="Control Plane Connection">
      <div className="settings-card-head">
        <div className="settings-card-head-left">
          <Icon name="server" size={16} />
          <strong>Control Plane Connection</strong>
          <span className={override ? "badge badge-amber" : "badge badge-green"}>{override ? "Override" : "Connected"}</span>
        </div>
        {control && <div className="settings-card-head-right">
          {override !== "TROUPE_CONTROL_COMMAND" && <button type="button" className="btn btn-sm" onClick={() => void copyPairingCode()}>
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
              <dt>SSH endpoint</dt>
              <dd className="mono">{target ? sshAddress(target) : "Custom command"}</dd>
            </div>
            {(control.controlHostName || controlHostName) && <div>
              <dt>Control plane machine</dt>
              <dd className="mono">{control.controlHostName || controlHostName}</dd>
            </div>}
            {target?.proxyJump && <div>
              <dt>Jump host</dt>
              <dd className="mono">{target.proxyJump}</dd>
            </div>}
          </dl>
          <ProfileNotice state={control.state} />
          {override === "TROUPE_CONTROL_COMMAND"
            ? <div className="settings-xs-copy">Custom control commands have no shareable SSH pairing code.</div>
            : <div className="settings-xs-copy">Pairing codes include host details only — never SSH keys or tokens.</div>}

          {profiles.length > 0 && <div className="settings-cp-list">
            <div className="settings-xs-copy">Switch Control Plane profile</div>
            {profiles.map(profile => {
              const current = !override && profile.id === activeProfileId;
              const addr = sshAddress(profile);
              return <div key={profile.id} className={current ? "settings-cp-row active" : "settings-cp-row"}>
                <div className="settings-cp-row-copy">
                  <strong>{profile.name}</strong>
                  <code className="mono settings-xs-copy">{addr}</code>
                </div>
                {current
                  ? <span className="badge badge-green"><Icon name="check" size={14} /> Active</span>
                  : <button type="button" className="btn btn-xs" disabled={Boolean(override) || busy}
                      onClick={() => void selectProfile(profile.id)}>Switch</button>}
              </div>;
            })}
          </div>}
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

    {manageOpen && control && createPortal(
      <ModalDialog className="sm" aria-label="Manage connections" onDismiss={closeManage}>
        <header className="modal-head">
          <strong>Manage connections</strong>
          <button type="button" className="btn-secondary btn-sm" onClick={closeManage}>Close</button>
        </header>
        <div className="modal-body">
          <ProfileNotice state={control.state} />
          <ProfileEditor control={control} onConnect={closeManage} />
        </div>
      </ModalDialog>,
      document.body,
    )}
  </div>;
}
