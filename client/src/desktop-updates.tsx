import { useCallback, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { gte, prerelease } from "semver";
import { useStore } from "zustand";
import type { ControlClient } from "./control-client";
import type { DesktopRelease, DesktopUpdaterApi, DesktopUpdateState } from "./desktop-updater-api";
import { Icon } from "./icons";
import { ModalDialog } from "./modal-dialog";
import type { Notify } from "./toast-stack";
import { useRequest } from "./use-request";

interface SharedUpdateStore {
  getSnapshot(): DesktopUpdateState | undefined;
  subscribe(listener: () => void): () => void;
}

const sharedUpdateStores = new WeakMap<DesktopUpdaterApi, SharedUpdateStore>();

function sharedUpdateStore(api: DesktopUpdaterApi): SharedUpdateStore {
  let store = sharedUpdateStores.get(api);
  if (store) return store;
  let snapshot: DesktopUpdateState | undefined;
  const listeners = new Set<() => void>();
  let stopApi: (() => void) | null = null;
  let generation = 0;

  function emit(next: DesktopUpdateState) {
    snapshot = next;
    for (const listener of listeners) listener();
  }

  store = {
    getSnapshot: () => snapshot,
    subscribe(listener: () => void) {
      listeners.add(listener);
      if (!stopApi) {
        const current = ++generation;
        let pending = true;
        const receive = (state: DesktopUpdateState) => {
          if (current !== generation) return;
          pending = false;
          emit(state);
        };
        stopApi = api.subscribe(receive);
        void api.getState().then(state => {
          if (pending && current === generation) receive(state);
        }).catch(() => {});
      }
      return () => {
        listeners.delete(listener);
        if (listeners.size === 0 && stopApi) {
          generation++;
          const stop = stopApi;
          stopApi = null;
          stop();
        }
      };
    },
  };
  sharedUpdateStores.set(api, store);
  return store;
}

const noopSubscribe = () => () => {};
const emptyUpdateSnapshot = () => undefined;

export function useDesktopUpdateState(api?: DesktopUpdaterApi): DesktopUpdateState | undefined {
  const store = useMemo(() => (api ? sharedUpdateStore(api) : null), [api]);
  return useSyncExternalStore(
    store ? store.subscribe : noopSubscribe,
    store ? store.getSnapshot : emptyUpdateSnapshot,
    emptyUpdateSnapshot,
  );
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
  const state = useDesktopUpdateState(api);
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

function UpdateEntry({ api, state, controlVersion }: UpdateProps) {
  const [open, setOpen] = useState(false);
  const show = () => setOpen(true);
  return <>
    <UpdateButton state={state} show={show} />
    {open && state.update && <UpdateDialog api={api} state={state} controlVersion={controlVersion} update={state.update} close={() => setOpen(false)} />}
  </>;
}

export function DesktopUpdates({ api, client }: { api: DesktopUpdaterApi; client: ControlClient }) {
  const state = useDesktopUpdateState(api);
  const controlVersion = useStore(client.store, current => current.controlVersion);
  return state && <UpdateEntry key={state.update ? "release" : "empty"} api={api} controlVersion={controlVersion} state={state} />;
}

function DesktopUpdatesPanelInner({ api, state, controlVersion }: UpdateProps) {
  const [open, setOpen] = useState(false);
  const check = useRequest();
  const { feedback, actions } = useInstaller(api, state);
  const { status, update } = state;
  const checking = check.busy || status === "checking";
  const firstNote = update?.notes.split("\n").map(line => line.trim()).find(Boolean);
  const controlShort = controlVersion?.split("+")[0];
  const versionsAligned = !controlShort || state.currentVersion === controlShort;

  return <section className="settings-surface-card" aria-label="Desktop updates">
    <div className="settings-card-head">
      <div className="settings-card-head-left">
        <Icon name="download" size={16} />
        <strong>Desktop &amp; Control Plane Updates</strong>
        {status === "available" && update && <span className="badge badge-blue">v{update.version} available</span>}
        {status === "downloading" && <span className="badge badge-blue"><Icon name="spinner" size={14} className="settings-spin" /> Downloading...</span>}
        {status === "downloaded" && <span className="badge badge-green">Ready to install</span>}
        {status === "upToDate" && <span className="badge badge-green" role="status">Up to date</span>}
        {status === "error" && <span className="badge badge-red">Error</span>}
      </div>
      <div className="settings-card-head-right">
        {update && <button type="button" className="btn btn-sm" aria-haspopup="dialog" onClick={() => setOpen(true)}>View update</button>}
        <button type="button" className="btn btn-sm" disabled={checking || status === "downloading"}
          onClick={() => void check.run(() => api.checkForUpdates({ manual: true }))}>
          <Icon name="refresh" size={14} />{checking ? "Checking…" : "Check for updates"}
        </button>
      </div>
    </div>
    <div className="settings-card-body">
      <dl className="settings-meta-grid">
        <div>
          <dt>Desktop</dt>
          <dd className="mono">{state.currentVersion}</dd>
        </div>
        {controlVersion && <div>
          <dt>Control plane</dt>
          <dd className="mono">{controlVersion}</dd>
        </div>}
      </dl>
      {check.error && <p role="alert" className="settings-inline-alert">{check.error}</p>}
      {!update && !check.error && state.error && <p role="alert" className="settings-inline-alert">{state.error}</p>}
      {update ? <div className={status === "downloaded" ? "settings-banner settings-banner-green" : "settings-banner settings-banner-blue"}>
        <div className="settings-banner-left">
          <Icon name={status === "downloaded" ? "check-circle" : "download"} size={16} />
          <div className="settings-banner-copy">
            <div className="settings-banner-title">
              {status === "downloaded" ? `Installer ready (v${update.version})`
                : status === "downloading" ? `Downloading Troupe v${update.version}`
                  : `Troupe v${update.version} available`}
            </div>
            {firstNote && status === "available" && <div className="settings-xs-copy">{firstNote}</div>}
            {(status === "downloading" || status === "downloaded" || Boolean(state.error)) && <div className="settings-update-feedback">{feedback}</div>}
          </div>
        </div>
        <div className="settings-banner-actions">{actions}</div>
      </div> : <div className="settings-xs-copy">
        {status === "upToDate"
          ? versionsAligned
            ? "Desktop and Control Plane versions are aligned."
            : `Desktop is up to date (v${state.currentVersion}); Control plane is v${controlShort}.`
          : "Check GitHub releases to keep Desktop and Control Plane aligned."}
      </div>}
    </div>
    {open && update && <UpdateDialog api={api} state={state} controlVersion={controlVersion} update={update} close={() => setOpen(false)} />}
  </section>;
}

export function DesktopUpdatesPanel({ api, client }: { api?: DesktopUpdaterApi; client: ControlClient }) {
  const state = useDesktopUpdateState(api);
  const controlVersion = useStore(client.store, current => current.controlVersion);
  if (!api || !state) {
    return <section className="settings-surface-card" aria-label="Desktop updates">
      <div className="settings-card-head">
        <div className="settings-card-head-left">
          <Icon name="download" size={16} />
          <strong>Desktop &amp; Control Plane Updates</strong>
        </div>
      </div>
      <div className="settings-card-body">
        <dl className="settings-meta-grid">
          <div>
            <dt>Control plane</dt>
            <dd className="mono">{controlVersion ?? "unknown"}</dd>
          </div>
        </dl>
        <div className="settings-xs-copy">Desktop update checks are available in the desktop app.</div>
      </div>
    </section>;
  }
  return <DesktopUpdatesPanelInner key={state.update ? "release" : "empty"} api={api} state={state} controlVersion={controlVersion} />;
}
