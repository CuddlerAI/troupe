import { createContext, useContext, useEffect, useState, type ReactNode } from "react";
import { BrandMark } from "./brand-mark";
import type { Status } from "./control-client";
import { canSignInInteractively, type ControlApi, type ControlDiagnosticKind, type ControlState } from "./control-profiles";
import { ProfileEditor, ProfileNotice, sshAddress } from "./control-profile-editor";
import { ControlLogin } from "./control-login";
import { ControlSwitcher } from "./control-switcher";
import type { DesktopUpdaterApi } from "./desktop-updater-api";
import { RequiredDesktopUpdate } from "./desktop-updates";
import type { Notify } from "./toast-stack";

export interface ControlConnections {
  api: ControlApi;
  state: ControlState;
  controlHostName?: string | null;
  diagnostic?: ControlDiagnosticKind;
  onChanged(next: ControlState): void;
  onRetry(): void;
  onEditing(editing: boolean): void;
}

export const ControlConnectionsContext = createContext<ControlConnections | null>(null);

const labels: Record<Status, string> = {
  connected: "Connected",
  connecting: "Reconnecting",
  offline: "Offline",
};

export function ConnectionShell({ children }: { children: ReactNode }) {
  return <div className="connection-shell">
    <div className="connection-window-bar" aria-hidden="true" />
    {children}
  </div>;
}

export function ConnectionStatus({ status, detail, diagnostic, onNotify, updater, requiredControlVersion, upgradingTo }: {
  status: Status;
  detail: string;
  diagnostic?: ControlDiagnosticKind;
  onNotify: Notify;
  updater?: DesktopUpdaterApi;
  requiredControlVersion?: string;
  upgradingTo?: string;
}) {
  const control = useContext(ControlConnectionsContext);
  const [login, setLogin] = useState(false);
  const [editingTab, setEditingTab] = useState(false);
  const target = control?.state.target;
  const canLogin = status !== "connected" && !!target && canSignInInteractively(control.diagnostic);
  const loginOpen = canLogin && login;
  const paused = editingTab || loginOpen;
  const onEditing = control?.onEditing;
  useEffect(() => { onEditing?.(paused); }, [onEditing, paused]);
  useEffect(() => { if (!canLogin) setLogin(false); }, [canLogin]);
  const text = labels[status];
  if (status === "connected") {
    if (control) return <ControlSwitcher control={control} onNotify={onNotify} />;
    return <span className="conn-badge control-status" aria-label="Control plane connection" title="Control plane connected">
      <span className="control-dot" aria-hidden="true"><span className="dot dot-green" /></span>
      <span role="status">{text}</span>
    </span>;
  }
  return <div className="connection-root"><section className="connection-card control-card" aria-label="Control plane connection">
    <header className="control-card-head"><BrandMark size="lg" />
      <div><h1>Control plane connection</h1>
        <p className="connection-state" role="status">
          <span className={`dot ${status === "connecting" ? "dot-blue pulse" : "dot-dim"}`} aria-hidden="true" />
          {upgradingTo ? `Upgrading control plane to v${upgradingTo}…` : text}{target && <span>{sshAddress(target)}</span>}
        </p>
      </div>
      {control && <button className="btn-secondary btn-sm" disabled={loginOpen || !!upgradingTo} onClick={control.onRetry}>Retry now</button>}
    </header>
    {!upgradingTo && (status === "offline" && diagnostic === "contractMismatch" && requiredControlVersion && updater
      ? <RequiredDesktopUpdate key={requiredControlVersion} api={updater} version={requiredControlVersion} />
      : detail && <p className="connection-detail">{detail}</p>)}
    {control && <>
      <ProfileNotice state={control.state} />
      {canLogin && <ControlLogin control={control} target={target} open={loginOpen} onOpen={setLogin} />}
      <ProfileEditor control={control} onEditing={setEditingTab} disabled={loginOpen} />
    </>}
  </section></div>;
}
