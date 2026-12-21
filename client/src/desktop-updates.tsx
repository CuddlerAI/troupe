import { useCallback, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { gte, prerelease } from "semver";
import { useStore } from "zustand";
import type { ControlClient } from "./control-client";
import type { DesktopRelease, DesktopUpdaterApi, DesktopUpdateState } from "./desktop-updater-api";
import { Icon } from "./icons";
import { ModalDialog } from "./modal-dialog";
import type { Notify } from "./toast-stack";
import { useRequest } from "./use-request";

function updateStore(api: DesktopUpdaterApi) {
  let snapshot: DesktopUpdateState | undefined;
  return {
    getSnapshot: () => snapshot,
    subscribe(notify: () => void) {
      let pending = true;
      const receive = (state: DesktopUpdateState) => {
        pending = false;
        snapshot = state;
        notify();
      };
      const stop = api.subscribe(receive);
      void api.getState().then(state => {
        if (pending) receive(state);
      }).catch(() => {});
      return () => { pending = false; stop(); };
    },
  };
}

function useUpdateState(api: DesktopUpdaterApi) {
  const store = useMemo(() => updateStore(api), [api]);
  return useSyncExternalStore(store.subscribe, store.getSnapshot);
}

export function useControlUpdates(client: ControlClient, api: DesktopUpdaterApi | undefined, notify: Notify) {
  const lastAhead = useRef<string>(undefined);
  const lastNotice = useRef<string>(undefined);
  const subscribe = useCallback((refresh: () => void) => {
    let generation = 0;
    function onChange(state: ReturnType<typeof client.store.getState>, previous?: typeof state) {
      if (state.requiredControlVersion !== previous?.requiredControlVersion) refresh();
      const ahead = state.status === "connected" ? state.controlAhead : undefined;
      const changed = ahead !== (previous?.status === "connected" ? previous.controlAhead : undefined);
      if (!changed && state.upgradeNotice === previous?.upgradeNotice) return;
      if (changed) generation++;
      const current = generation;
      queueMicrotask(() => {
        if (current !== generation) return;
        const notice = client.store.getState().upgradeNotice;
        if (notice && notice !== lastNotice.current) {
          lastNotice.current = notice;
          notify(notice);
        }
        if (!changed || !ahead) return;
        if (ahead !== lastAhead.current) {
          lastAhead.current = ahead;
          notify(`Control plane upgraded to v${ahead}. Update Troupe when convenient.`);
        }
        void api?.getState().then(update => {
          if (current !== generation || update.status === "downloading") return;
          const cached = update.status === "available" || update.status === "downloaded";
          if (cached && gte(update.update.version, ahead)) return;
          if (cached || prerelease(ahead)) return api.checkForUpdates({ targetTag: "v" + ahead });
          return api.checkForUpdates();
        }).catch(() => {});
      });
    }
    onChange(client.store.getState());
    const stop = client.store.subscribe(onChange);
    return () => { generation++; stop(); };
  }, [client, api, notify]);
  const required = () => client.store.getState().requiredControlVersion;
  const requiredControlVersion = useSyncExternalStore(subscribe, required, required);
  const upgradingTo = useStore(client.store, current => current.upgradingTo);
  const diagnostic = useStore(client.store, current => current.diagnostic);
  return { requiredControlVersion, upgradingTo, diagnostic };
}

interface UpdateProps {
  api: DesktopUpdaterApi;
  state: DesktopUpdateState;
  controlVersion?: string;
}

function Versions({ state, controlVersion }: Pick<UpdateProps, "state" | "controlVersion">) {
  return <dl className="update-versions">
    <div><dt>Desktop</dt><dd>{state.currentVersion}</dd></div>
    {controlVersion && <div><dt>Control plane</dt><dd>{controlVersion}</dd></div>}
  </dl>;
}

function formatBytes(value: number) {
  if (value < 1024) return value + " B";
  if (value < 1048576) return (value / 1024).toFixed(1) + " KiB";
  return (value / 1048576).toFixed(1) + " MiB";
}

function useInstaller(api: DesktopUpdaterApi, state?: DesktopUpdateState, targetTag?: string) {
  const action = useRequest();
  const download = useRequest();
  const options = targetTag ? { targetTag } : undefined;
  const matches = !targetTag || state?.update?.tag === targetTag;
  const ready = matches && state?.status === "downloaded";
  const downloading = state?.status === "downloading";
  const error = (matches && state?.error) || action.error || download.error;
  const retry = (matches && state?.status === "error") || download.error;
  const label = targetTag ? "Download Troupe " + targetTag : "Download update";
  function startDownload() {
    action.clearError();
    void download.run(async () => {
      const result = await api.downloadUpdate(options);
      if (targetTag && result.status === "error" && !result.update) throw Error(result.error);
    });
  }
  const feedback = <>
    {downloading && (matches ? <div className="update-progress">
      <div>
        <span>Downloading <span>{formatBytes(state.progress.receivedBytes)}</span> of <span>{formatBytes(state.progress.totalBytes)}</span></span>
        <strong>{state.progress.percent}%</strong>
      </div>
      <progress aria-label="Download progress" value={state.progress.percent} max={100} />
    </div> : <p>Cancel the download of {state.update.tag} or wait for it to finish before downloading {targetTag}.</p>)}
    {ready && <div className="update-ready" role="status">
      <strong><Icon name="check" size={16} /> Installer verified</strong>
      Open the installer, replace Troupe in Applications, then reopen it.
      {!targetTag && " Troupe will automatically upgrade the control plane without interrupting running terminals."}
    </div>}
    {error && <p role="alert">{error}</p>}
  </>;
  const actions = <>
    <button type="button" className="btn btn-ghost" onClick={() => void action.run(() => api.openReleasePage(options))}>
      View release <Icon name="arrow-up-right" size={14} />
    </button>
    {ready ? <>
      <button type="button" className="btn" disabled={action.busy} onClick={() => void action.run(() => api.revealInstaller(options))}>Show in Finder</button>
      <button type="button" className="btn btn-primary" disabled={action.busy} onClick={() => void action.run(() => api.openInstaller(options))}>Open installer</button>
    </> : downloading
      ? <button type="button" className="btn" disabled={action.busy} onClick={() => void action.run(() => api.cancelDownload())}>Cancel download</button>
      : <button type="button" className="btn btn-primary" disabled={download.busy} onClick={startDownload}>
        <Icon name="download" size={16} />{download.busy ? "Checking…" : retry ? "Retry download" : label}
      </button>}
  </>;
  return { feedback, actions };
}

export function RequiredDesktopUpdate({ api, version }: { api: DesktopUpdaterApi; version: string }) {
  const state = useUpdateState(api);
  const { feedback, actions } = useInstaller(api, state, "v" + version);
  return <section className="required-update" aria-label="Required desktop update">
    <p>Update Troupe to <strong>v{version}</strong> to reconnect to this control plane.</p>
    {feedback}
    <div className="required-update-actions">{actions}</div>
  </section>;
}

function UpdateDialog({ api, state, controlVersion, update, close }: UpdateProps & { update: DesktopRelease; close(): void }) {
  const { feedback, actions } = useInstaller(api, state);
  return <ModalDialog className="desktop-update-dialog" aria-label="Desktop update" initialFocus=".update-close" onDismiss={close} dismissOnBackdrop>
    <header className="modal-head">
      <h2>Desktop update</h2>
      <button type="button" className="btn btn-ghost update-close" aria-label="Close update" onClick={close}><Icon name="close" /></button>
    </header>
    <div className="modal-body">
      <div className="update-release">
        <strong>Troupe {update.version}</strong>
        <time dateTime={update.publishedAt} title={update.publishedAt}>
          {new Date(update.publishedAt).toLocaleString("en-US", { dateStyle: "medium", timeStyle: "short" })}
        </time>
      </div>
      <Versions state={state} controlVersion={controlVersion} />
      <section className="update-notes" aria-label="Release notes" tabIndex={0}>
        <h3>Release notes</h3>
        <p>{update.notes}</p>
      </section>
      {feedback}
    </div>
    <footer className="modal-foot">
      {actions}
    </footer>
  </ModalDialog>;
}

function SettingsUpdates({ api, state, controlVersion, show }: UpdateProps & { show(): void }) {
  const check = useRequest();
  const { status, update } = state;
  const checking = check.busy || status === "checking";
  const error = state.error || check.error;
  return <section className="settings-updates" aria-label="Desktop updates">
    <Versions state={state} controlVersion={controlVersion} />
    {status === "upToDate" && <span role="status">Up to date</span>}
    {error && <span role="alert">{error}</span>}
    {update && <button type="button" className="btn btn-sm" aria-haspopup="dialog" onClick={show}>View update</button>}
    <button type="button" className="btn btn-sm" disabled={checking || status === "downloading"}
      onClick={() => void check.run(() => api.checkForUpdates({ manual: true }))}>
      {checking ? "Checking…" : "Check for updates"}
    </button>
  </section>;
}

const indicators = {
  available: { label: "Update available", icon: "download" },
  downloading: { label: "Downloading update", icon: "spinner" },
  downloaded: { label: "Update ready", icon: "check" },
} as const;

function UpdateButton({ state, show }: { state: DesktopUpdateState; show(): void }) {
  if (state.status !== "available" && state.status !== "downloading" && state.status !== "downloaded") return null;
  const { label, icon } = indicators[state.status];
  return <button type="button" className="sidebar-update" data-status={state.status}
    aria-label={label} title={label + " · " + state.update.version} aria-haspopup="dialog" onClick={show}>
    <Icon name={icon} size={18} />
  </button>;
}

function UpdateEntry({ api, state, settings, controlVersion }: UpdateProps & { settings?: boolean }) {
  const [open, setOpen] = useState(false);
  const show = () => setOpen(true);
  return <>
    {settings ? <SettingsUpdates api={api} state={state} controlVersion={controlVersion} show={show} />
      : <UpdateButton state={state} show={show} />}
    {open && state.update && <UpdateDialog api={api} state={state} controlVersion={controlVersion} update={state.update} close={() => setOpen(false)} />}
  </>;
}

export function DesktopUpdates({ api, client, settings }: { api: DesktopUpdaterApi; client: ControlClient; settings?: boolean }) {
  const state = useUpdateState(api);
  const controlVersion = useStore(client.store, current => current.controlVersion);
  return state && <UpdateEntry key={state.update ? "release" : "empty"} api={api} controlVersion={controlVersion} settings={settings} state={state} />;
}
