import { useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { ControlConnections } from "./connection-status";
import type { ControlState, LocalControlApi, LocalFailure, LocalStatus, LocalStep } from "./control-profiles";
import { Icon } from "./icons";

export function useLocalStatus(api?: LocalControlApi) {
  const store = useMemo(() => {
    let status: LocalStatus | null | undefined;
    let request = 0;
    let listener: (() => void) | undefined;
    function reload() {
      const id = ++request;
      const update = (value: LocalStatus | null) => {
        if (id !== request) return;
        status = value;
        listener?.();
      };
      if (api && listener) void api.getLocalStatus().then(update, () => update(null));
    }
    return {
      read: () => status,
      reload,
      subscribe(notify: () => void) {
        listener = notify;
        reload();
        return () => { listener = undefined; request++; };
      },
    };
  }, [api]);
  const status = useSyncExternalStore(store.subscribe, store.read, store.read);
  return { status, reload: store.reload };
}

export function serviceTitle(manager?: LocalStatus["serviceManager"]) {
  if (manager === "launchd") return "macOS LaunchAgent";
  if (manager === "systemd") return "systemd user service";
  return "Background service";
}

export function LocalPairingNote() {
  return <div className="local-pairing"><Icon name="link" size={14} />
    <span>Direct local connections don’t support pairing codes. To share this control plane with another computer, connect via Tailscale or SSH.</span>
  </div>;
}

export async function switchProfile(control: ControlConnections, id: string) {
  if (id !== "local") {
    control.onChanged(await control.api.selectProfile(id));
    return true;
  }
  const result = await control.api.selectLocal();
  if (!result.ok) {
    if (result.notInstalled || result.missingHc) return false;
    throw Error(result.message);
  }
  control.onChanged(result.state);
  return true;
}

function SetupProgress({ step }: { step: LocalStep }) {
  const steps = ["Install service", "Start herdr-core", "Connect"];
  const details = ["Installing bundled trp and registering the service…", "Checking herdr-core…", "Connecting to this machine…"];
  return <div className="local-progress" role="status">
    <div><strong>{details[step - 1]}</strong><code>{step} / 3</code></div>
    <ol role="progressbar" aria-label="Local setup" aria-valuenow={step} aria-valuemin={0} aria-valuemax={3}>
      {steps.map((text, i) => <li key={text} className={i < step - 1 ? "done" : i === step - 1 ? "current" : ""}>
        {i < step - 1 ? <Icon name="check" size={14} /> : i + 1} {text}
      </li>)}
    </ol>
  </div>;
}

function SetupFailure({ error, retry }: { error: LocalFailure; retry(installHc: boolean): void }) {
  const [copied, setCopied] = useState("");
  async function copy() {
    try {
      await navigator.clipboard.writeText(error.command);
      setCopied("Copied");
    } catch { setCopied("Select the command above to copy it."); }
  }
  return <div className="local-issue">
    <strong role="alert"><Icon name="warning" size={14} />{error.message}</strong>
    <code>{error.command}</code>
    <div className="control-actions">
      {error.missingHc && <button className="btn btn-sm btn-primary" onClick={() => retry(true)}>Install herdr-core &amp; retry</button>}
      <button className={error.missingHc ? "btn btn-sm" : "btn btn-sm btn-primary"} onClick={() => retry(false)}><Icon name="refresh" size={14} />Retry</button>
      <button className="btn btn-sm" onClick={() => void copy()}><Icon name="copy" size={14} />Copy command</button>
      {copied && <span role="status">{copied}</span>}
    </div>
  </div>;
}

export function LocalPanel({ control, connected, onBusy, onSelected }: {
  control: ControlConnections; connected: boolean; onBusy(value: boolean): void; onSelected(state: ControlState): void;
}) {
  const { api, state } = control;
  const { status, reload } = useLocalStatus(api);
  const [ask, setAsk] = useState(false);
  const [step, setStep] = useState<LocalStep>();
  const [error, setError] = useState<LocalFailure>();
  const pending = useRef(false);
  const local = state.target?.kind === "local";
  const active = local && connected;
  const failure = error ?? (status === null ? { ok: false, message: "Could not check the background service.", command: "trp control status --json" } as const : undefined);
  const [label, tone] = step ? ["Setting up", "blue"] : failure ? ["Setup failed", "red"] : active ? ["Connected", "green"]
    : !status ? ["Checking…", ""] : !status.installed ? ["Not set up", ""] : status.running ? ["Running", "green"] : ["Stopped", "amber"];
  const action = active ? "Active" : !status?.installed ? "Set up & connect" : status.running ? "Connect" : "Start & connect";

  async function connect(installHc = false) {
    if (!status) { reload(); return; }
    if (pending.current) return;
    pending.current = true;
    setAsk(false);
    setError(undefined);
    setStep(installHc ? 2 : 1);
    onBusy(true);
    try {
      if (installHc) {
        const result = await api.installLocalHc();
        if (!result.ok) { setError({ ...result, missingHc: true }); return; }
      }
      const result = status.installed ? await api.selectLocal() : await api.setupLocalControl(setStep);
      if (result.ok) onSelected(result.state);
      else if (result.notInstalled) reload();
      else setError(result);
    } catch (cause) {
      setError({ ok: false, command: "trp control status --json", message: cause instanceof Error ? cause.message : "Could not connect locally." });
    } finally {
      pending.current = false;
      setStep(undefined);
      onBusy(false);
    }
  }

  return <section className="local-panel" aria-label="This machine">
    <div className="local-heading">
      <span className="local-icon"><Icon name="laptop" size={18} /></span>
      <div>
        <div className="local-title"><strong>This machine</strong><span className={tone ? "badge badge-" + tone : "badge"}>{label}</span></div>
        <code>{status?.host ?? (local ? state.target?.host : "")}</code>
      </div>
      {!ask && !step && !failure && status && <button className={active ? "btn btn-sm" : "btn btn-sm btn-primary"} disabled={active}
        onClick={() => status.installed ? void connect() : setAsk(true)}>{action}</button>}
    </div>
    <div>Direct local · No SSH required</div>
    {ask && <div className="local-confirm" role="group" aria-label="Confirm local setup">
      <strong>Set up this machine as a control plane?</strong>
      <p>Troupe will install the bundled trp, register a background service ({serviceTitle(status?.serviceManager)}), and start herdr-core on this machine.</p>
      <div className="control-actions">
        <button className="btn btn-sm" onClick={() => setAsk(false)}>Cancel</button>
        <button className="btn btn-sm btn-primary" onClick={() => void connect()}>Install &amp; connect</button>
      </div>
    </div>}
    {step && <SetupProgress step={step} />}
    {failure && <SetupFailure error={failure} retry={install => void connect(install)} />}
    <div className="local-notes">
      <div><Icon name="moon" size={14} />Closing the lid can put this machine to sleep and pause work.</div>
      <div><Icon name="link" size={14} />No pairing code for direct local connections. Share via Tailscale or SSH.</div>
    </div>
  </section>;
}
