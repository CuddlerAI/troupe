import { themedTerminal } from "./terminal-theme";
import { useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import type { ControlConnections } from "./connection-status";
import { sshVerificationCommand, type ControlApi, type ControlProfileInput } from "./control-profiles";

function LoginTerminal({ api, target, onEnd }: { api: ControlApi; target: ControlProfileInput; onEnd(ok: boolean): void }) {
  const host = useRef<HTMLDivElement>(null);
  const finish = useRef(onEnd);
  finish.current = onEnd;
  useEffect(() => {
    const term = themedTerminal(new Terminal({ cols: 64, rows: 8, fontSize: 12, convertEol: true }));
    let active = true;
    let proc: ReturnType<ControlApi["interactiveLogin"]> | undefined;
    try {
      term.open(host.current!);
      proc = api.interactiveLogin(target, text => { if (active) term.write(text); }, ok => { if (active) finish.current(ok); });
      term.onData(text => proc?.write(text));
      term.focus();
    } catch { finish.current(false); }
    return () => {
      active = false;
      proc?.close();
      term.dispose();
    };
  }, [api, target]);
  return <div className="inline-login-terminal control-login-terminal" ref={host} aria-label="SSH login terminal" />;
}

export function ControlLogin({ control, target, open, onOpen }: {
  control: ControlConnections; target: ControlProfileInput; open: boolean; onOpen(value: boolean): void;
}) {
  const [failed, setFailed] = useState(false);
  const command = sshVerificationCommand(target, "interactive");
  return <div className="control-form"><div className="control-actions">
    {open ? <button className="btn-secondary btn-sm" onClick={() => onOpen(false)}>Cancel sign-in</button>
      : <button className="btn-secondary btn-sm" onClick={() => { setFailed(false); onOpen(true); }}>Sign in interactively</button>}
  </div>
    {open && <LoginTerminal api={control.api} target={target} onEnd={ok => {
      onOpen(false);
      setFailed(!ok);
      if (ok) control.onRetry();
    }} />}
    {failed && <p role="alert">Sign-in did not finish. Try again or use your terminal.</p>}
    <label className="field">Verify in your terminal<input className="input mono" aria-label="Verification command" readOnly
      value={command} onFocus={e => e.target.select()} /></label>
  </div>;
}
