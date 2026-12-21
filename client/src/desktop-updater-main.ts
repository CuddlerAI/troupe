import type { Shell } from "electron";
import type { DesktopUpdater } from "./desktop-updater";
import type { DesktopUpdateState, UpdateOptions } from "./desktop-updater-api";
import { safeHttpsUrl } from "./external-link";

export type UpdateHandler = (event: { readonly senderFrame: object | null }, input?: unknown) => Promise<unknown>;

interface UpdateView {
  readonly ipc: {
    handle(name: string, handler: UpdateHandler): void;
    removeHandler(name: string): void;
  };
  readonly mainFrame: object;
  send(channel: string, state: DesktopUpdateState): void;
  isDestroyed(): boolean;
  once(event: "did-finish-load" | "destroyed", listener: () => void): void;
  off(event: "did-finish-load", listener: () => void): void;
}

function options(value: unknown): UpdateOptions {
  if (value === undefined) return {};
  if (!value || typeof value !== "object" || Array.isArray(value) ||
      ("targetTag" in value && value.targetTag !== undefined && typeof value.targetTag !== "string") ||
      ("manual" in value && value.manual !== undefined && typeof value.manual !== "boolean")) {
    throw Error("Invalid update options.");
  }
  return value;
}

export function registerDesktopUpdater(view: UpdateView, updater: DesktopUpdater, shell: Pick<Shell, "openExternal" | "openPath" | "showItemInFolder">) {
  const ipc = view.ipc;
  const commands = {
    getState: () => updater.getState(),
    checkForUpdates: (input: unknown) => updater.checkForUpdates(options(input)),
    downloadUpdate: (input: unknown) => updater.downloadUpdate(options(input)),
    cancelDownload: () => updater.cancelDownload(),
    openInstaller: (input: unknown) => updater.useInstaller(async path => {
      if (await shell.openPath(path)) throw Error("Could not open the installer. Try Show in Finder.");
    }, options(input).targetTag),
    revealInstaller: (input: unknown) => updater.useInstaller(path => shell.showItemInFolder(path), options(input).targetTag),
    openReleasePage: (input: unknown) => {
      const url = safeHttpsUrl(updater.releasePage(options(input).targetTag));
      if (!url) throw Error("No valid release page is available.");
      return shell.openExternal(url);
    },
  };
  for (const [name, command] of Object.entries(commands)) {
    ipc.handle("updater:" + name, async (event, input: unknown) => {
      if (event.senderFrame !== view.mainFrame) throw Error("Only main frame requests are accepted.");
      return command(input);
    });
  }
  const stop = updater.subscribe(state => {
    if (!view.isDestroyed()) view.send("updater:state", state);
  });
  const check = () => { void updater.checkForUpdates(); };
  let timer: ReturnType<typeof setInterval> | undefined;
  function start() {
    check();
    timer = setInterval(check, 6 * 60 * 60 * 1000);
  }
  view.once("did-finish-load", start);
  view.once("destroyed", () => {
    view.off("did-finish-load", start);
    clearInterval(timer);
    stop();
    void updater.dispose();
    for (const name of Object.keys(commands)) ipc.removeHandler("updater:" + name);
  });
}
