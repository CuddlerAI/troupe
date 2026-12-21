import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon } from "./icons";
import type { ControlConnections } from "./connection-status";
import { encodePairingCode } from "./control-profiles";
import { ProfileEditor, ProfileNotice, sshAddress } from "./control-profile-editor";
import { useEscapeHandler } from "./escape-stack";
import { ModalDialog } from "./modal-dialog";
import { useOverlayPresence } from "./overlay-guard";
import type { Notify } from "./toast-stack";

function ManageConnections({ control, close }: { control: ControlConnections; close(): void }) {
  return createPortal(<ModalDialog className="sm" aria-label="Manage connections" onDismiss={close}>
    <header className="modal-head"><strong>Manage connections</strong><button className="btn-secondary btn-sm" onClick={close}>Close</button></header>
    <div className="modal-body"><ProfileNotice state={control.state} /><ProfileEditor control={control} onConnect={close} /></div>
  </ModalDialog>, document.body);
}

export function ControlSwitcher({ control, onNotify }: { control: ControlConnections; onNotify: Notify }) {
  const { state, controlHostName } = control;
  const trigger = useRef<HTMLButtonElement>(null);
  const [anchor, setAnchor] = useState<{ left: number; top: number }>();
  const [manage, setManage] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const menu = useRef<HTMLElement>(null);
  function dismiss() {
    setAnchor(undefined);
    setManage(false);
    setError("");
    trigger.current?.focus();
  }
  useEscapeHandler(!!anchor, dismiss);
  useOverlayPresence(Boolean(anchor));
  useEffect(() => {
    if (!anchor) return;
    menu.current?.focus();
    function outside(event: PointerEvent) {
      if (menu.current?.contains(event.target as Node) || trigger.current?.contains(event.target as Node)) return;
      dismiss();
      window.requestAnimationFrame(() => {
        if (document.activeElement === document.body) trigger.current?.focus({ preventScroll: true });
      });
    }
    document.addEventListener("pointerdown", outside);
    window.addEventListener("resize", dismiss);
    return () => { document.removeEventListener("pointerdown", outside); window.removeEventListener("resize", dismiss); };
  }, [anchor]);
  async function copy() {
    setError("");
    let code;
    const hosts = await control.api.listLocalSshHosts().catch(() => []);
    try { code = encodePairingCode(state, controlHostName ?? undefined, hosts); }
    catch (err) { setError(err instanceof Error ? err.message : "Could not create the pairing code."); return; }
    try {
      await navigator.clipboard.writeText(code);
      onNotify("Pairing code copied.", "success");
    } catch { onNotify("Clipboard unavailable. Copy the pairing code manually.", "error", code); }
  }
  async function select(id: string) {
    setBusy(true);
    setError("");
    try { control.onChanged(await control.api.selectProfile(id)); dismiss(); }
    catch (err) { setError(err instanceof Error ? err.message : "Could not switch control planes."); }
    finally { setBusy(false); }
  }
  const { target, override, profiles, activeProfileId } = state;
  const name = target?.name ?? "Custom command";
  const host = [controlHostName, target?.host].find(value => value && value !== name);
  const dot = <span className={`dot ${override ? "dot-amber" : "dot-green"}`} aria-hidden="true" />;
  return <>
    <button ref={trigger} className="conn-badge control-trigger" aria-label="Control plane connection"
      aria-haspopup="dialog" aria-expanded={!!anchor} title={`Connected to ${name}`}
      onClick={() => {
        if (anchor) { dismiss(); return; }
        const rect = trigger.current!.getBoundingClientRect();
        setAnchor({ left: Math.max(8, Math.min(rect.left, window.innerWidth - 300 - 8)), top: rect.bottom + 6 });
      }}>
      <span className="control-dot">{dot}</span>
      <span className="control-labels">
        <span role="status">{name}</span>
        {host && <span className="control-host" title={host}>{host}</span>}
      </span>
      <Icon name="chevrons-up-down" size={14} />
    </button>
    {anchor && createPortal(<section className="control-menu" aria-label="Control plane switcher" role="dialog" ref={menu} tabIndex={-1}
      style={{ ...anchor, maxHeight: `calc(100dvh - ${anchor.top + 8}px)` }}>
      <div className="control-menu-head">
        <div className="control-menu-title">
          {dot}<strong title={name}>{name}</strong><small>{override ? "Override" : "Connected"}</small>
        </div>
        {(controlHostName || target) && <dl className="control-menu-meta">
          {controlHostName && <><dt>Host</dt><dd>{controlHostName}</dd></>}
          {target && <><dt>SSH</dt><dd>{sshAddress(target)}</dd></>}
          {target?.proxyJump && <><dt>Jump</dt><dd>{target.proxyJump}</dd></>}
        </dl>}
        <ProfileNotice state={state} />
        {override === "TROUPE_CONTROL_COMMAND" ? <p>This command has no shareable SSH address.</p> :
          <><button className="btn-secondary btn-sm" onClick={copy}><Icon name="copy" size={14} />Copy pairing code</button>
            <small>Host details only — no SSH keys or tokens.</small></>}
      </div>
      {profiles.some(profile => profile.id !== activeProfileId) && <div className="control-menu-section">
        <h3>Switch control plane</h3>
        {profiles.map(profile => {
          const current = !override && profile.id === activeProfileId;
          const address = sshAddress(profile);
          return <button className="control-menu-item" key={profile.id} aria-current={current || undefined}
            aria-label={current ? undefined : `Switch to ${profile.name}`} disabled={current || !!override || busy}
            onClick={() => void select(profile.id)}>
            <span><span title={profile.name}>{profile.name}</span><code title={address}>{address}</code></span>
            {current && <Icon name="check" size={14} />}
          </button>;
        })}
      </div>}
      {error && <span role="alert">{error}</span>}
      <div className="control-menu-foot">
        <button onClick={() => { dismiss(); setManage(true); }}><Icon name="sliders" size={14} />Manage connections...</button>
      </div>
    </section>, document.body)}
    {manage && <ManageConnections control={control} close={() => { control.onEditing(false); dismiss(); }} />}
  </>;
}
