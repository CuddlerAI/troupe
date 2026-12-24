import { themedTerminal } from "./terminal-theme";
import { useEffect, useId, useRef, useState } from "react";
import { useStore } from "zustand";
import type { ControlClient } from "./control-client";
import { useConfirmDialog } from "./confirm-dialog";
import { ModalDialog } from "./modal-dialog";
import { confirmMachineRemoval } from "./remove-machine";
import type { Machine, MachineDeleteResult, Snapshot, Pane } from "./generated/contract";
import { checkHost, confirmMachineInstall, type DesktopRegistration, type MachineApi, type MachineLogin } from "./machine-api";
import { MachineProfilePicker } from "./machine-profile";

function terminalStatus(pane: Pane, offline: boolean) {
  const state = pane.state;
  const activity =
    state.kind === "known" ? state.activity : state.kind === "unknown" ? state.lastKnown : null;
  const labels = { idle: "Idle", working: "Working", blocked: "Waiting for input", done: "Done" };
  const previous = activity && labels[activity.kind];
  if (offline) return previous ? `Unknown (last: ${previous})` : "Unknown";
  return state.kind === "known"
    ? labels[state.activity.kind]
    : state.kind === "closed"
      ? "Closed"
      : state.kind === "switching"
        ? "Switching"
        : "Unknown";
}

export function controlLoginTerminal(machine: Machine): Extract<MachineLogin, { kind: "controlSsh" }> | undefined {
  const terminal = machine.setup.kind === "interactiveLogin" ? machine.setup.terminal : undefined;
  return terminal?.kind === "controlSsh" ? terminal : undefined;
}

export function machineDeleteMessage(result: MachineDeleteResult): string | undefined {
  return result.warning ? `${result.warning}. Remaining paths: ${result.paths.join(", ")}` : undefined;
}

export function desktopProgress(machine: Machine): string {
  switch (machine.setup.kind) {
    case "probing":
      return "Registering: control plane is connecting to this desktop's hc";
    case "failed":
      return machine.connection === "online" ? machine.setup.message : `Registration failed: ${machine.setup.message}`;
    case "confirmInstall":
      return "Registration complete; trp still needs to be installed on this desktop";
    case "ready":
      return "Connected as Machine";
    default:
      return "Registering";
  }
}

export function createControlLoginHandler(
  machine: Machine,
  setLogin: (terminal: MachineLogin) => void,
): (() => void) | undefined {
  const terminal = controlLoginTerminal(machine);
  return terminal ? () => setLogin(terminal) : undefined;
}

export function MachineDetails({ machine, snapshot }: { machine: Machine; snapshot: Snapshot }) {
  const login = { loggedIn: "Signed in", loggedOut: "Not signed in", unknown: "Login unknown" };
  const isPrimary =
    snapshot.projects.some(p => p.config.primaryMachineId === machine.id) ||
    snapshot.worktrees.some(w => w.primaryMachineId === machine.id);
  return (
    <>
      {machine.address.kind === "control" && <p>Control server</p>}
      <p>
        {machine.connection === "online"
          ? "Online"
          : machine.connection === "connecting"
            ? "Connecting"
            : "Unknown"}
      </p>
      <p className={machine.hcVersionStatus === "belowBaseline" ? "below-baseline" : ""}>
        hc {machine.hcVersion ?? "not detected"}
      </p>
      <ul>
        {machine.cliHealth.map(c => (
          <li key={c.cli}>
            <span className={c.versionStatus === "belowBaseline" ? "below-baseline" : ""}>
              {c.cli} {c.version ?? "not detected"}
            </span>{" "}
            · {login[c.login]}
          </li>
        ))}
      </ul>
      {machine.config.canSleep && isPrimary && <p>This primary Machine can sleep; roles pause when closed.</p>}
      {snapshot.panes
        .filter(p => p.terminal?.machineId === machine.id)
        .map(p => (
          <p key={p.id} className={machine.connection === "offline" ? "offline-terminal" : ""}>
            {p.name} · {terminalStatus(p, machine.connection === "offline")}
          </p>
        ))}
    </>
  );
}

function Terminal({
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
      const term = themedTerminal(new Terminal({ cols: 80, rows: 16, convertEol: true }));
      term.open(element.current);
      const p = api.login(
        terminal,
        s => term.write(s),
        ok => {
          if (ok) finish.current();
          else term.writeln("\r\nLogin ended. Retry or copy the command.");
        },
      );
      const input = term.onData(s => p.write(s));
      term.focus();
      cleanup = () => {
        input.dispose();
        p.close();
        term.dispose();
      };
    });
    return () => {
      disposed = true;
      cleanup?.();
    };
  }, [terminal, api]);
  return <div className="inline-login-terminal" ref={element} aria-label="SSH login terminal" />;
}

type LocalRoutes = Record<string, string>;
function readRoutes(): LocalRoutes {
  try {
    return JSON.parse(localStorage.getItem("troupe.machineRoutes") ?? "{}");
  } catch {
    return {};
  }
}

export function MachineList({ client, api, visible, manage }: { client: ControlClient; api: MachineApi; visible: boolean; manage?: { machine: Machine } }) {
  const { snapshot, status } = useStore(client.store);
  const [local, setLocal] = useState<{ supported: boolean; version?: string }>();
  const [showLocal, setShowLocal] = useState(false);
  const [opened, setOpened] = useState(false);
  const [host, setHost] = useState("");
  const [sleeps, setSleeps] = useState(false);
  const [selected, setSelected] = useState<string>();
  const [desktop, setDesktop] = useState<Record<string, DesktopRegistration>>({});
  const [login, setLogin] = useState<MachineLogin>();
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const dialogTitle = useId();
  const { confirm, dialog: confirmation } = useConfirmDialog();
  const records = useRef<LocalRoutes>(readRoutes());
  const save = () => localStorage.setItem("troupe.machineRoutes", JSON.stringify(records.current));
  const [joining, setJoining] = useState(false);
  const own = snapshot.machines.find(m => m.address.kind === "desktop" && m.address.clientId === client.clientId);
  const m = snapshot.machines.find(m => m.id === selected) ?? (joining ? own : undefined);
  const hostFor = (m: Machine) => (m.address.kind === "ssh" ? m.address.host : "");
  const routing = JSON.stringify(
    snapshot.machines.filter(m => m.address.kind === "ssh").map(m => [m.id, hostFor(m), m.hcMachineId]),
  );
  const tasks = useRef(Promise.resolve());

  useEffect(() => {
    void api
      .localHc()
      .then(r => {
        setLocal(r);
        setShowLocal(!r.supported);
      })
      .catch(e => setMessage(String(e)));
  }, [api]);
  useEffect(() => {
    if (status !== "connected" || !local?.supported) return;
    let cancelled = false;
    tasks.current = tasks.current
      .then(async () => {
        const list: [string, string, string | null][] = JSON.parse(routing);
        for (const [id, core] of Object.entries(records.current)) {
          if (!list.some(([key]) => key === id)) {
            if (cancelled) return;
            if (!list.some(([key, , expected]) => expected === core || records.current[key] === core)) {
              await api.remove(core);
            }
            delete records.current[id];
            save();
          }
        }
        for (const [id, host, expected] of list) {
          if (cancelled) return;
          const result = await api.register(host, expected ?? undefined);
          if (expected && records.current[id] && records.current[id] !== expected) {
            delete records.current[id];
            save();
          }
          if (result.kind === "ready") {
            records.current[id] = result.id;
            save();
          }
          if (!cancelled) setDesktop(old => ({ ...old, [id]: result }));
        }
      })
      .catch(e => setMessage(String(e)));
    return () => {
      cancelled = true;
    };
  }, [api, routing, status, local?.supported, refresh]);
  const run = async (fn: () => Promise<void>) => {
    setBusy(true);
    setMessage("");
    try {
      await fn();
    } catch (e) {
      setMessage(String(e));
    } finally {
      setBusy(false);
    }
  };
  const close = () => {
    setLogin(undefined);
    setJoining(false);
    setOpened(false);
    setShowLocal(false);
  };
  const open = (machine?: Machine) => {
    setJoining(false);
    setSelected(machine?.id);
    setHost(machine ? hostFor(machine) : "");
    setLogin(undefined);
    setSleeps(machine?.config.canSleep ?? false);
    setOpened(true);
    setMessage("");
  };
  useEffect(() => {
    if (manage) open(manage.machine);
  }, [manage]);
  const check = async () => {
    if (!m) return;
    const checked = await client.call("machine.check", { id: m.id });
    setSelected(checked.id);
    setRefresh(v => v + 1);
  };
  const join = () => {
    open();
    setJoining(true);
    void run(async () => {
      const name = await api.localName();
      const added = await client.call("machine.create", {
        address: { kind: "desktop", clientId: client.clientId },
        config: { name, canSleep: true },
      });
      setSelected(added.id);
    });
  };
  const remove = () => {
    if (!m) return;
    let core: string | undefined;
    confirmMachineRemoval(confirm, client, m, async result => {
      const warning = machineDeleteMessage(result);
      if (warning) setMessage(warning);
      if (core) {
        try {
          if (!Object.entries(records.current).some(([id, known]) => id !== m.id && known === core))
            await api.remove(core);
          delete records.current[m.id];
          save();
        } catch (error) {
          setMessage([warning, String(error)].filter(Boolean).join(" "));
        }
      }
      close();
    }, async () => {
      setMessage("");
      if (m.address.kind !== "ssh") return;
      await tasks.current;
      core = m.hcMachineId ?? records.current[m.id];
      if (core) {
        records.current[m.id] = core;
        save();
      }
    });
  };
  const localResult = m && desktop[m.id];
  const requested = m?.setup.kind === "interactiveLogin" ? m.setup.terminal : undefined;
  const controlLogin = m ? controlLoginTerminal(m) : undefined;
  const startControlLogin = m ? createControlLoginHandler(m, setLogin) : undefined;
  let desktopLogin: Extract<MachineLogin, { kind: "desktopLocal" }> | undefined;
  if (requested?.kind === "desktopLocal") desktopLogin = requested;
  else if (localResult?.kind === "login" && m) desktopLogin = { kind: "desktopLocal", sshHost: hostFor(m) };
  const copyHost = (login ?? controlLogin ?? desktopLogin)?.sshHost ?? (requested && m && hostFor(m));
  return (
    <div className="machines">
      {confirmation}
      {visible && (
        <section className="machine-list" aria-label="Machines">
          <header className="admin-header"><h2>Machines</h2><p>{snapshot.machines.length
            ? "Inspect connected execution machines, CLI health, and terminals."
            : "Connect this desktop or an SSH machine to run CLIs and terminals."}</p></header>
          <button type="button" className="primary-button" disabled={status !== "connected"} onClick={() => open()}>
            Add Machine
          </button>
          {!local?.supported && local && <button type="button" onClick={() => setShowLocal(true)}>Check local hc</button>}
          {local?.supported && !own && (
            <button type="button" disabled={status !== "connected" || busy} onClick={join}>
              Connect this desktop
            </button>
          )}
          {snapshot.machines.map(machine => (
            <article key={machine.id}>
              <h3>{machine.config.name}</h3>
              <MachineDetails machine={machine} snapshot={snapshot} />
              {machine.address.kind === "desktop" && <p>{desktopProgress(machine)}</p>}
              <MachineProfilePicker client={client} machine={machine} profiles={snapshot.machineProfiles} />
              <button type="button" onClick={() => open(machine)}>Manage</button>
            </article>
          ))}
          {message && !opened && !showLocal && <p role="alert">{message}</p>}
        </section>
      )}
      {(opened || showLocal) && <ModalDialog className="machine-setup-dialog" aria-labelledby={dialogTitle} onDismiss={close}>
        {showLocal ? (
          <>
            <h2 id={dialogTitle}>herdr-core 0.1.22 or newer required</h2>
            <p>
              {local?.version ? `Detected ${local.version}` : "Local hc not detected"}. Confirm to install into ~/.local/bin.
            </p>
            <button
              type="button"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  await api.installLocalHc();
                  setLocal(await api.localHc());
                  setShowLocal(false);
                })
              }
            >
              Confirm install
            </button>
          </>
        ) : (
          <>
            <h2 id={dialogTitle}>{m?.config.name ?? (joining ? "Connect this desktop" : "Add Machine")}</h2>
            {joining && !m && busy && <p>Registering this desktop</p>}
            {!m && !joining && (
              <form
                onSubmit={e => {
                  e.preventDefault();
                  void run(async () => {
                    const name = host.trim();
                    const added = await client.call("machine.create", {
                      address: { kind: "ssh", host: name },
                      config: { name, canSleep: sleeps },
                    });
                    setSelected(added.id);
                  });
                }}
              >
                <label>
                  SSH host{" "}
                  <input value={host} onChange={e => setHost(e.target.value)} required autoFocus />
                </label>
                <label>
                  <input type="checkbox" checked={sleeps} onChange={e => setSleeps(e.target.checked)} />{" "}
                  This machine can sleep
                </label>
                <button disabled={busy}>Connect</button>
              </form>
            )}
            {m && (
              <>
                <MachineDetails machine={m} snapshot={snapshot} />
                {m.address.kind === "desktop" && (
                  <p className={m.setup.kind === "failed" && m.connection === "online" ? "below-baseline" : undefined} role={m.setup.kind === "failed" ? "alert" : "status"}>{desktopProgress(m)}</p>
                )}
                {m.address.kind === "desktop" && m.setup.kind === "failed" && (
                  <button type="button" disabled={busy} onClick={() => void run(check)}>
                    Retry check
                  </button>
                )}
                {m.setup.kind === "confirmInstall" && (
                  <p>
                    {m.address.kind === "desktop" ? "Install required tools on this desktop: "
                      : m.address.kind === "control" ? "Install required tools on the control server: " : "Install or upgrade on remote machine: "}
                    {m.setup.tools.map(t => `${t.tool} ${t.minimumVersion}`).join(", ")}.
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        void run(async () => {
                          await confirmMachineInstall(client, api, m);
                          setRefresh(v => v + 1);
                        })
                      }
                    >
                      Confirm install
                    </button>
                  </p>
                )}
                {m.setup.kind === "failed" && m.address.kind !== "desktop" && <p className={m.connection === "online" ? "below-baseline" : undefined} role="alert">{m.setup.message}</p>}
                {localResult?.kind === "failed" && <p>{localResult.message}</p>}
                {localResult?.kind === "missingHc" && <p>Remote hc requires install or upgrade.</p>}
                {localResult?.kind === "ready" && <p>Registered on desktop</p>}
                {controlLogin && startControlLogin && (
                  <button type="button" onClick={startControlLogin}>Sign in on control plane</button>
                )}
                {desktopLogin && (
                  <button type="button" onClick={() => setLogin(desktopLogin)}>Sign in locally</button>
                )}
                {copyHost && (
                  <button
                    type="button"
                    onClick={() =>
                      void run(() => navigator.clipboard.writeText(`trp machine add ${checkHost(copyHost)}`))
                    }
                  >
                    Copy command
                  </button>
                )}
                {login && (
                  <Terminal
                    terminal={login}
                    api={api}
                    done={() => {
                      setLogin(undefined);
                      void run(check);
                    }}
                  />
                )}
                {m.address.kind !== "desktop" && (
                  <button type="button" disabled={busy} onClick={() => void run(check)}>
                    Rescan
                  </button>
                )}
                <button type="button" disabled={busy} onClick={remove}>
                  Remove Machine
                </button>
              </>
            )}
          </>
        )}
        {message && <p role="alert">{message}</p>}
        <button type="button" onClick={close}>Close</button>
      </ModalDialog>}
    </div>
  );
}
