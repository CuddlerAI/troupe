import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { createPortal } from "react-dom";
import { ModalDialog } from "./modal-dialog";
import { LocalPanel } from "./local-control";
import { Icon } from "./icons";
import { useConfirmDialog } from "./confirm-dialog";
import { decodePairingCode, tailscaleUnavailable, validateProfileInput, type ControlProfileInput, type ControlState,
  type LocalSshHost, type TailscaleDiscovery } from "./control-profiles";
import type { ControlConnections } from "./connection-status";

export function sshAddress(target: Pick<ControlProfileInput, "host" | "user" | "port">) {
  return [target.user && target.user + "@", target.host, target.port && " · port " + target.port].filter(Boolean).join("");
}

export function switchChoices(state: ControlState) {
  const local = state.target?.kind === "local";
  return [
    { id: "local", name: "This machine", address: local ? "Direct local · Connected" : "Direct local" },
    ...state.profiles.map(profile => ({ id: profile.id, name: profile.name, address: sshAddress(profile) })),
  ];
}

export function ProfileNotice({ state }: { state: ControlState }) {
  return <>
    {state.warning && <p role="alert">{state.warning}</p>}
    {state.override && <p className="control-env" role="note"><strong>Environment override</strong> {state.override} sets the target for this app.</p>}
  </>;
}

const tabs = ["Saved", "SSH config", "Tailscale", "Manual", "Pairing code"] as const;
type Tab = (typeof tabs)[number];
const fields = [
  ["name", "Connection name"], ["host", "SSH host or alias"], ["user", "User (optional)"],
  ["port", "Port (optional)"], ["proxyJump", "Jump host (optional)"],
] as const;

function ManualForm({ initial, save }: { initial?: ControlProfileInput; save(input: ControlProfileInput): void }) {
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const input: ControlProfileInput = { name: "", host: "" };
    if (initial?.id) input.id = initial.id;
    for (const [key] of fields) {
      const field = event.currentTarget.elements.namedItem(key) as HTMLInputElement;
      const value = field.value.trim();
      if (!value) continue;
      if (key === "port") input.port = Number(value);
      else input[key] = value;
    }
    if (initial?.expectedControlHostName && initial.host === input.host) input.expectedControlHostName = initial.expectedControlHostName;
    save(input);
  }
  return <form className="control-form" onSubmit={submit}>
    <div className="control-fields">{fields.map(([key, label]) => <label key={key} className="field">{label}
      <input className="input" name={key} type={key === "port" ? "number" : "text"}
        min={key === "port" ? 1 : undefined} max={key === "port" ? 65535 : undefined}
        required={key === "name" || key === "host"} defaultValue={initial?.[key]} autoComplete="off" spellCheck={false} />
    </label>)}</div>
    <button className="btn-primary btn-sm">Save and connect</button>
  </form>;
}

function PairingForm({ save }: { save(input: ControlProfileInput): void }) {
  const [code, setCode] = useState("");
  let preview: ControlProfileInput | undefined;
  let problem = "";
  if (code.trim()) {
    try { preview = decodePairingCode(code.trim()); }
    catch (err) { problem = err instanceof Error ? err.message : "Invalid pairing code"; }
  }
  return <div className="control-form"><label className="field">Pairing code
    <textarea className="input" placeholder="troupe-pair:v1:…" spellCheck={false} value={code} onChange={e => setCode(e.target.value)} />
  </label>
    {problem && <p role="alert">{problem}</p>}
    {preview && <div className="control-preview" role="status">
      <strong>{preview.name}</strong><code>{sshAddress(preview)}</code>
      {preview.proxyJump && <span>Jump host: {preview.proxyJump}</span>}
      {preview.expectedControlHostName && <span>Control host: {preview.expectedControlHostName}</span>}
    </div>}
    <button className="btn-primary btn-sm" disabled={!preview} onClick={() => preview && save(preview)}>Save and connect</button>
  </div>;
}

function LocalHosts({ control, save }: { control: ControlConnections; save(input: ControlProfileInput): void }) {
  const [hosts, setHosts] = useState<LocalSshHost[]>();
  const [error, setError] = useState(false);
  useEffect(() => {
    let active = true;
    void control.api.listLocalSshHosts().then(value => { if (active) setHosts(value); }, () => { if (active) setError(true); });
    return () => { active = false; };
  }, [control.api]);
  if (error) return <p role="alert">Could not read the local SSH config.</p>;
  if (!hosts) return <p role="status">Reading SSH config…</p>;
  if (!hosts.length) return <p>No host aliases found in ~/.ssh/config.</p>;
  return <div className="control-rows">{hosts.map(({ host, hostname, user, port, proxyJump }) =>
    <div className="control-row" key={host}><div><strong>{host}</strong>
      <small>{sshAddress({ host: hostname ?? host, user, port })}{proxyJump && ` via ${proxyJump}`}</small></div>
      <button className="btn-secondary btn-sm" aria-label={`Connect to ${host}`} onClick={() => save({ name: host, host, user, port, proxyJump })}>Connect</button>
    </div>)}</div>;
}

type TailscaleState = TailscaleDiscovery | { status: "loading" };
const tailscaleHints = {
  loading: "Looking for Tailscale devices…",
  notInstalled: "Install Tailscale and make its CLI available on this machine, then refresh.",
  stopped: "Start Tailscale and connect to your tailnet, then refresh.",
  needsLogin: "Sign in to Tailscale and approve this machine if prompted, then refresh.",
};

function TailscaleDevices({ discovery, refresh, save, edit }: {
  discovery: TailscaleState; refresh(): void;
  save(input: ControlProfileInput): void; edit(input: ControlProfileInput): void;
}) {
  const ready = discovery.status === "ready";
  return <div className="control-rows control-tailscale">
    <header><strong>{ready && discovery.tailnet ? discovery.tailnet : "Tailscale devices"}</strong>
      <button className="btn-secondary btn-sm" disabled={discovery.status === "loading"} onClick={refresh}>Refresh</button>
    </header>
    {!ready ? <p role="status">{discovery.status === "unavailable" ? discovery.message : tailscaleHints[discovery.status]}</p>
      : !discovery.peers.length ? <p role="status">No devices found. Check your tailnet and refresh.</p>
      : <>
        {discovery.peers.some(peer => /^(macos|darwin)$/i.test(peer.os ?? "")) &&
          <p>With the macOS app, enable Remote Login and set up passwordless SSH with a public key.</p>}
        {discovery.peers.some(peer => peer.isSelf) &&
          <p>Connect to this machine via Tailscale to copy a pairing code for another computer.</p>}
        {discovery.peers.map(peer => {
          const input = { name: peer.name, host: peer.host };
          return <div className="control-row" key={peer.id}>
            <div>
              <strong>{peer.name}</strong>
              <div className="control-peer-tags">
                {peer.isSelf && <span className="badge badge-cyan">This machine</span>}
                <span className={peer.online ? "badge badge-green" : "badge"}>{peer.online ? "Online" : "Offline"}</span>
                {peer.os && <span className="badge">{peer.os}</span>}
                {peer.sshEnabled && <span className="badge">Tailscale SSH</span>}
              </div>
              <small>{[peer.host, discovery.magicDnsEnabled && peer.ip !== peer.host ? peer.ip : undefined].filter(Boolean).join(" · ")}</small>
            </div>
            <span className="control-actions">
              <button className="btn-secondary btn-sm" aria-label={`Connect to ${peer.name}`} onClick={() => save(input)}>Connect</button>
              <button className="btn-ghost btn-sm" aria-label={`Edit ${peer.name}`} onClick={() => edit(input)}>Edit</button>
            </span>
          </div>;
        })}
      </>}
  </div>;
}

export function ManageConnections({ control, close }: { control: ControlConnections; close(): void }) {
  const [busy, setBusy] = useState(false);
  return createPortal(<ModalDialog className="sm" aria-label="Manage connections" onDismiss={close} busy={busy}>
    <header className="modal-head">
      <strong>Manage connections</strong>
      <button type="button" className="btn-secondary btn-sm" disabled={busy} onClick={close}>Close</button>
    </header>
    <div className="modal-body">
      <ProfileNotice state={control.state} />
      <ProfileEditor control={control} onConnect={close} onBusy={setBusy} />
    </div>
  </ModalDialog>, document.body);
}

export function ProfileEditor({ control, disabled = false, onConnect, onEditing, onBusy }: {
  control: ControlConnections; disabled?: boolean; onConnect?(): void; onEditing?(editing: boolean): void; onBusy?(busy: boolean): void;
}) {
  const { confirm, dialog } = useConfirmDialog();
  const [tab, setTab] = useState<Tab>("Saved");
  const [editing, setEditing] = useState<ControlProfileInput>();
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const [error, setError] = useState("");
  const [discovery, setDiscovery] = useState<TailscaleState>({ status: "loading" });
  const request = useRef(0);
  const editor = useRef<HTMLFieldSetElement>(null);
  const id = useId();
  async function refreshTailscale() {
    const current = ++request.current;
    setDiscovery({ status: "loading" });
    const result = await control.api.listTailscalePeers().catch(() => tailscaleUnavailable);
    if (current === request.current && editor.current) setDiscovery(result);
  }
  function changeTab(next: Tab, edit?: ControlProfileInput) {
    if (next === "Tailscale") void refreshTailscale();
    else request.current++;
    setEditing(edit);
    setError("");
    setTab(next);
    onEditing?.(next !== "Saved");
  }
  async function connect(action: () => Promise<ControlState>) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setError("");
    try {
      const state = await action();
      control.onChanged(state);
      changeTab("Saved");
      onConnect?.();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not update this connection.");
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }
  const save = (input: ControlProfileInput) => { void connect(() => control.api.saveProfile(validateProfileInput(input))); };
  return <fieldset ref={editor} className="control-editor" disabled={disabled || busy || !!control.state.override}>
    {dialog}
    <div className="control-tabs" role="tablist" aria-label="Connection source">{tabs.map(item =>
      <button key={item} role="tab" aria-selected={tab === item} aria-controls={id} onClick={() => changeTab(item)}>{item}</button>)}</div>
    <div id={id} role="tabpanel" aria-label={tab}>
      {tab === "Saved" && <>
        <LocalPanel key={control.state.scope} control={control} connected={!!onConnect}
          onBusy={value => { setBusy(value); onBusy?.(value); onEditing?.(value); }}
          onSelected={next => { control.onChanged(next); onConnect?.(); }} />
        <h3 className="remote-heading">Saved remote connections <span>{control.state.profiles.length}</span></h3>
        {control.state.profiles.length ? <div className="control-rows">
        {control.state.profiles.map(profile => <div className="control-row" key={profile.id}>
          <div><strong>{profile.name}</strong><small>{sshAddress(profile)}</small></div>
          <span className="control-actions">
            {onConnect && !control.state.override && profile.id === control.state.activeProfileId
              ? <span className="badge badge-green"><Icon name="check" size={14} />Active</span>
              : <button className="btn-secondary btn-sm" aria-label={`Connect to ${profile.name}`} onClick={() => void connect(() => control.api.selectProfile(profile.id))}>Connect</button>}
            <button className="btn-ghost btn-sm" aria-label={`Edit ${profile.name}`} onClick={() => changeTab("Manual", profile)}>Edit</button>
            <button className="btn-ghost btn-sm" aria-label={`Delete ${profile.name}`} onClick={() => confirm({
              title: "Delete saved connection", message: `Delete the saved control connection "${profile.name}" (${sshAddress(profile)})?`,
              confirmLabel: "Delete", danger: true,
            }, async () => {
              control.onChanged(await control.api.deleteProfile(profile.id));
              changeTab("Saved");
            })}>Delete</button>
          </span>
        </div>)}</div> : <p className="remote-empty">No saved remote connections. Choose an SSH host or Tailscale device, enter details manually, or paste a pairing code.</p>}
      </>}
      {tab === "Manual" && <ManualForm key={editing?.id ?? "new"} initial={editing} save={save} />}
      {tab === "SSH config" && <LocalHosts control={control} save={save} />}
      {tab === "Tailscale" && <TailscaleDevices discovery={discovery} refresh={() => void refreshTailscale()}
        save={save} edit={input => changeTab("Manual", input)} />}
      {tab === "Pairing code" && <PairingForm save={save} />}
    </div>
    {error && <p role="alert">{error}</p>}
  </fieldset>;
}
