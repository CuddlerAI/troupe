import type { BrowserPreferenceApi, OpenResult } from "./browser-preference-api";
import type { AppearanceApi } from "./appearance-api";
import { browserOpenOptions, type BrowserApi, type BrowserFindShortcut, type BrowserFindResult, type BrowserShortcut, type BrowserSnapshot } from "./browser-api";
import type { ControlDiagnosticKind, ControlApi, LocalStep } from "./control-profiles";
import { externalClickAction } from "./external-link";
import type { TrpTarget } from "./machine-api";
import { machines, loginChannel } from "./machine-preload";
import { contextBridge, ipcRenderer, webFrame } from "electron";
import type { PickKind } from "./desktop-import";
import type { DesktopUpdaterApi, DesktopUpdateState } from "./desktop-updater-api";
import type { StreamEvents } from "./hc-link";
import type { PaneApi } from "./pane-api";
import type { OpenPipe, PowerEvent } from "./stdio";
import type { WindowChrome } from "./window-chrome";

let nextId = 0;
const open: OpenPipe = (data, ended) => {
  const id = ++nextId;
  const receive = (_event: Electron.IpcRendererEvent, owner: number, bytes: Uint8Array) => {
    if (owner === id) data(bytes);
  };
  const finish = (_event: Electron.IpcRendererEvent, owner: number, detail: string, kind?: ControlDiagnosticKind) => {
    if (owner === id) ended(detail, kind);
  };
  ipcRenderer.on("control:data", receive);
  ipcRenderer.on("control:end", finish);
  ipcRenderer.send("control:open", id);
  return {
    desktopVersion: () => ipcRenderer.invoke("control:desktopVersion", id),
    handshakeComplete: (info, clientId, desktop) => ipcRenderer.send("control:bound", id, info, clientId, desktop),
    prepareUpgrade: info => ipcRenderer.invoke("control:prepareUpgrade", id, info),
    upgradeControl: () => ipcRenderer.invoke("control:upgrade", id),
    write: bytes => ipcRenderer.send("control:write", id, bytes),
    close: () => {
      ipcRenderer.off("control:data", receive);
      ipcRenderer.off("control:end", finish);
      ipcRenderer.send("control:close", id);
    },
  };
};
let nextPane = 0;
const paneEvents = new Map<number, StreamEvents>();
ipcRenderer.on("pane:event", (_event, id: number, name: keyof StreamEvents, ...args: unknown[]) => {
  (paneEvents.get(id)?.[name] as ((...values: unknown[]) => void) | undefined)?.(...args);
});
const panes: PaneApi = {
  attach(request, events) {
    const id = ++nextPane;
    paneEvents.set(id, events);
    ipcRenderer.send("pane:attach", id, request);
    return {
      input: bytes => ipcRenderer.send("pane:input", id, bytes),
      resize: (cols, rows) => ipcRenderer.send("pane:resize", id, cols, rows),
      focus: on => ipcRenderer.send("pane:focus", id, on),
      credit: count => ipcRenderer.send("pane:credit", id, count),
      resync: () => ipcRenderer.send("pane:resync", id),
      close: () => {
        paneEvents.delete(id);
        ipcRenderer.send("pane:close", id);
      },
    };
  },
};
let localRequest = 0;
const control: ControlApi = {
  getLocalStatus: () => ipcRenderer.invoke("control:getLocalStatus"),
  selectLocal: () => ipcRenderer.invoke("control:selectLocal"),
  restartLocalControl: () => ipcRenderer.invoke("control:restartLocalControl"),
  uninstallLocalControl: () => ipcRenderer.invoke("control:uninstallLocalControl"),
  installLocalHc: () => ipcRenderer.invoke("control:installLocalHc"),
  async setupLocalControl(progress) {
    const id = ++localRequest;
    const receive = (_event: Electron.IpcRendererEvent, current: number, step: LocalStep) => {
      if (current === id) progress(step);
    };
    ipcRenderer.on("control:localStep", receive);
    try { return await ipcRenderer.invoke("control:setupLocalControl", id); }
    finally { ipcRenderer.off("control:localStep", receive); }
  },
  getState: () => ipcRenderer.invoke("control:getState"),
  listLocalSshHosts: () => ipcRenderer.invoke("control:listLocalSshHosts"),
  listTailscalePeers: () => ipcRenderer.invoke("control:listTailscalePeers"),
  saveProfile: input => ipcRenderer.invoke("control:saveProfile", input),
  deleteProfile: id => ipcRenderer.invoke("control:deleteProfile", id),
  selectProfile: id => ipcRenderer.invoke("control:selectProfile", id),
  interactiveLogin: loginChannel("controlLogin"),
};

const linkFailures = new Set<(result: OpenResult) => void>();

async function openExternal(channel: string, ...args: string[]): Promise<OpenResult> {
  const result: OpenResult = await ipcRenderer.invoke(channel, ...args).catch(() =>
    ({ ok: false, usedFallback: false, error: "Unable to open this link." }));
  if (result && (!result.ok || result.usedFallback)) {
    for (const listener of linkFailures) listener(result);
  }
  return result;
}

document.addEventListener("click", event => {
  if (event.defaultPrevented || !event.isTrusted || !(event.target instanceof Element)) return;
  const action = externalClickAction(event.target);
  if (!action) return;
  event.preventDefault();
  void openExternal(action.channel, action.href);
});

function installerAction(channel: string, options?: { targetTag?: string }) {
  return options?.targetTag === undefined ? ipcRenderer.invoke(channel) : ipcRenderer.invoke(channel, { targetTag: options.targetTag });
}

contextBridge.exposeInMainWorld("troupe", {
  browserPreference: {
    read: () => ipcRenderer.sendSync("browserPreference:read"),
    save: value => ipcRenderer.sendSync("browserPreference:save", value),
    checkPath: path => ipcRenderer.sendSync("browserPreference:checkPath", path),
    rescan: () => ipcRenderer.invoke("browserPreference:rescan"),
    pickCustomApp: () => ipcRenderer.invoke("browserPreference:pickCustomApp"),
    openExternal: url => openExternal("markdown:openExternal", url),
    onOpenFailure(listener) {
      linkFailures.add(listener);
      return () => { linkFailures.delete(listener); };
    },
  } satisfies BrowserPreferenceApi,
  appearance: {
    read: () => ipcRenderer.sendSync("appearance:read"),
    save: value => ipcRenderer.sendSync("appearance:save", value),
    onChange(listener) {
      const receive = () => listener();
      ipcRenderer.on("appearance:changed", receive);
      return () => { ipcRenderer.off("appearance:changed", receive); };
    },
  } satisfies AppearanceApi,
  onPower(listener: (event: PowerEvent) => void) {
    const receive = (_event: Electron.IpcRendererEvent, event: PowerEvent) => listener(event);
    ipcRenderer.on("control:power", receive);
    return () => { ipcRenderer.off("control:power", receive); };
  },
  open,
  control,
  machines: {
    ...machines,
    warmControlTrpCache: (target: TrpTarget) => ipcRenderer.invoke("machine:warmControlTrpCache", nextId, target),
  },
  panes,
  updater: {
    getState: () => ipcRenderer.invoke("updater:getState"),
    subscribe(listener) {
      const receive = (_event: Electron.IpcRendererEvent, state: DesktopUpdateState) => listener(state);
      ipcRenderer.on("updater:state", receive);
      return () => { ipcRenderer.off("updater:state", receive); };
    },
    checkForUpdates: options => ipcRenderer.invoke("updater:checkForUpdates", options),
    downloadUpdate: options => ipcRenderer.invoke("updater:downloadUpdate", options),
    cancelDownload: () => ipcRenderer.invoke("updater:cancelDownload"),
    openInstaller: options => installerAction("updater:openInstaller", options),
    revealInstaller: options => installerAction("updater:revealInstaller", options),
    openReleasePage: options => installerAction("updater:openReleasePage", options),
  } satisfies DesktopUpdaterApi,
  browser: {
    getSnapshot: scope => ipcRenderer.invoke("browser:getSnapshot", scope),
    createTab: (scope, url) => ipcRenderer.invoke("browser:createTab", scope, url),
    openUrl: (scope, url, options) => options === undefined
      ? ipcRenderer.invoke("browser:openUrl", scope, url)
      : ipcRenderer.invoke("browser:openUrl", scope, url, browserOpenOptions(options)),
    navigate: (scope, tabId, url) => ipcRenderer.invoke("browser:navigate", scope, tabId, url),
    activateTab: (scope, tabId) => ipcRenderer.invoke("browser:activateTab", scope, tabId),
    closeTab: (scope, tabId) => ipcRenderer.invoke("browser:closeTab", scope, tabId),
    setBounds(scope, bounds) {
      const zoom = webFrame.getZoomFactor();
      const x = Math.round(bounds.x * zoom);
      const y = Math.round(bounds.y * zoom);
      return ipcRenderer.invoke("browser:setBounds", scope, {
        x, y,
        width: Math.round((bounds.x + bounds.width) * zoom) - x,
        height: Math.round((bounds.y + bounds.height) * zoom) - y,
      });
    },
    setVisible: (scope, visible) => ipcRenderer.invoke("browser:setVisible", scope, visible),
    back: (scope, tabId) => ipcRenderer.invoke("browser:back", scope, tabId),
    forward: (scope, tabId) => ipcRenderer.invoke("browser:forward", scope, tabId),
    reload: (scope, tabId) => ipcRenderer.invoke("browser:reload", scope, tabId),
    stop: (scope, tabId) => ipcRenderer.invoke("browser:stop", scope, tabId),
    clearSession: scope => ipcRenderer.invoke("browser:clearSession", scope),
    openExternal: async (scope, tabId) => { await openExternal("browser:openExternal", scope, tabId); },
    toggleDevTools: (scope, tabId) => ipcRenderer.invoke("browser:toggleDevTools", scope, tabId),
    beginFind: (scope, tabId) => ipcRenderer.invoke("browser:beginFind", scope, tabId),
    focusTab: (scope, tabId) => ipcRenderer.invoke("browser:focusTab", scope, tabId),
    find: (scope, tabId, text, options) => ipcRenderer.invoke("browser:find", scope, tabId, text, options),
    stopFind: (scope, tabId) => ipcRenderer.invoke("browser:stopFind", scope, tabId),
    onFindShortcut(listener) {
      const receive = (_event: Electron.IpcRendererEvent, shortcut: BrowserFindShortcut) => listener(shortcut);
      ipcRenderer.on("browser:findShortcut", receive);
      return () => { ipcRenderer.off("browser:findShortcut", receive); };
    },
    onFindResult(listener) {
      const receive = (_event: Electron.IpcRendererEvent, result: BrowserFindResult) => listener(result);
      ipcRenderer.on("browser:findResult", receive);
      return () => { ipcRenderer.off("browser:findResult", receive); };
    },
    onFocusAddress(listener) {
      const focus = () => listener();
      ipcRenderer.on("browser:focusAddress", focus);
      return () => { ipcRenderer.off("browser:focusAddress", focus); };
    },
    onRightSidebarShortcut(listener) {
      const receive = (_event: Electron.IpcRendererEvent, action: BrowserShortcut, source: "main" | "guest" = "guest") => listener(action, source);
      ipcRenderer.on("browser:rightSidebarShortcut", receive);
      return () => { ipcRenderer.off("browser:rightSidebarShortcut", receive); };
    },
    onState(listener) {
      const receive = (_event: Electron.IpcRendererEvent, snapshot: BrowserSnapshot) => listener(snapshot);
      ipcRenderer.on("browser:state", receive);
      return () => { ipcRenderer.off("browser:state", receive); };
    },
  } satisfies BrowserApi,
  windowChrome: {
    platform: process.platform,
    isFullScreen: () => ipcRenderer.invoke("window:isFullScreen"),
    onFullScreenChange(listener) {
      const receive = (_event: Electron.IpcRendererEvent, fullScreen: boolean) => listener(fullScreen);
      ipcRenderer.on("window:fullScreen", receive);
      return () => { ipcRenderer.off("window:fullScreen", receive); };
    },
  } satisfies WindowChrome,
  files: {
    pick: (kind: PickKind) => ipcRenderer.invoke("import:pickDesktop", kind),
    pickFolder: () => ipcRenderer.invoke("project:pickFolder"),
  },
  readPreparation: (address: string, worktreeId: string) =>
    ipcRenderer.invoke("worktree:readPreparation", address, worktreeId),
  readManagerTerminal: (address: string, sessionId: string) =>
    ipcRenderer.invoke("session:readManagerTerminal", address, sessionId),
});
