import { createStore } from "zustand/vanilla";
import {
  parseBrowserPreference, validBrowserPreference, validBrowserPath,
  type BrowserPreference, type BrowserPreferenceApi, type BrowserScan, type OpenResult,
} from "./browser-preference-api";
import { browserStorage, type WorkspaceStorage } from "./control-storage";
import { externalLink } from "./external-link";
import type { Notify } from "./toast-stack";

const key = "troupe.browserPreference.v1";

export function createBrowserPreference(storage: WorkspaceStorage, api?: BrowserPreferenceApi) {
  const initial = api?.read() ?? parseBrowserPreference(storage.getItem(key));
  const store = createStore<BrowserPreference & BrowserScan & { scanning: boolean }>(() => ({
    ...initial, installed: [], available: initial.externalBrowser.kind === "system" || !!api, scanning: false,
  }));
  let generation = 0;

  async function rescan(notify?: Notify) {
    if (!api) return;
    const request = ++generation;
    store.setState({ scanning: true });
    try {
      const scan = await api.rescan();
      if (request === generation) store.setState({ ...scan, scanning: false });
    } catch {
      if (request !== generation) return;
      store.setState({ scanning: false });
      notify?.("Unable to scan this device for browsers.", "error");
    }
  }

  function update(change: Partial<BrowserPreference>, notify: Notify) {
    const { mode, externalBrowser } = store.getState();
    const value = validBrowserPreference({ mode, externalBrowser, ...change });
    const saved = value && (api ? api.save(value) : storage.setItem(key, JSON.stringify(value)) !== false);
    if (!saved || !value) {
      notify("Unable to save the browser preference. Check the application and try again.", "error");
      return false;
    }
    const available = change.externalBrowser ? change.externalBrowser.kind === "system" || !!api : store.getState().available;
    store.setState({ ...value, available });
    if (store.getState().scanning) void rescan(notify);
    return true;
  }

  async function openExternal(input: string): Promise<OpenResult> {
    const url = externalLink(input);
    if (!url) return { ok: false, usedFallback: false, error: "Invalid link." };
    if (api) return api.openExternal(url);
    window.open(url, "_blank", "noopener,noreferrer");
    return { ok: true, usedFallback: false };
  }

  function onOpenFailure(notify: Notify, onSettings: () => void) {
    return api?.onOpenFailure(result => {
      const name = result.missingBrowserName;
      const message = name ? name + " could not open the link. " : "";
      notify(message + (result.ok ? "Opened in the system default browser." : result.error ?? "Unable to open the link."),
        "error", undefined, { onSettings });
      if (result.usedFallback) void rescan(notify);
    });
  }

  return {
    getState: store.getState, getInitialState: store.getInitialState, subscribe: store.subscribe,
    update, rescan, openExternal, onOpenFailure,
    checkPath: (path: string) => validBrowserPath(path) && (api?.checkPath(path) ?? true),
    pickCustomApp: api ? () => api.pickCustomApp() : undefined,
  };
}

export const browserPreference = createBrowserPreference(browserStorage(), globalThis.window?.troupe?.browserPreference);
