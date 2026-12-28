import { app, BrowserWindow, dialog, nativeTheme, powerMonitor, session, shell, systemPreferences, WebContentsView } from "electron";
import { monitorPower } from "./power-monitor";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { homedir } from "node:os";
import { prepareAppearance } from "./appearance-main";
import { applyAppIcon } from "./app-icon-main";
import { registerBrowser, registerSplitShortcuts } from "./browser-main";
import { readDesktopMarkdown, type PickKind } from "./desktop-import";
import { defaultReleaseRepo } from "./desktop-release";
import { DesktopUpdater } from "./desktop-updater";
import { registerDesktopUpdater } from "./desktop-updater-main";
import type { ControlDiagnosticKind } from "./control-profiles";
import { browserDirectories, prepareBrowserPreference } from "./browser-preference-main";
import { ControlProfiles } from "./control-profiles-main";
import { profileIpc } from "./control-profile-ipc";
import { registerLogin } from "./login-ipc";
import { controlLoginCommand } from "./login-process";
import { paneIpc } from "./pane-ipc";
import { localControlEnv } from "./hc-session";
import { controlCommand, controlHcCommand, processPipe } from "./process-pipe";
import { readManagerTerminal, readPreparation } from "./read-terminal";
import { startHerdrConnect, withDesktopRelay } from "./relay";
import type { Pipe } from "./stdio";
import { registerWindowChrome, windowChromeOptions } from "./window-chrome-main";

import type { ControlInfo } from "./generated/contract";
import {
  controlBinding, initializeLocalControlTrp, isControlInfo, prepareControlUpgrade, readBundledBuild, refreshManagedDesktopTrp,
} from "./trp-upgrade-main";
import { LocalControl } from "./local-control-main";
import { bundledTrp, hcEnv, installLocalHc, loginTerminal, machineIpc } from "./machine-main";

type ControlPhase =
  | { phase: "handshake" }
  | { phase: "preparing" }
  | { phase: "approved"; run: () => Promise<void> }
  | { phase: "upgrading" }
  | { phase: "bound"; info: ControlInfo };

function openWindow(iconOptions: { icon?: string }) {
  const appearance = prepareAppearance(app.getPath("userData"), nativeTheme, process.platform === "darwin" ? systemPreferences : undefined);
  const window = new BrowserWindow({
    ...windowChromeOptions(process.platform),
    ...iconOptions,
    title: "Troupe",
    width: 1320,
    height: 840,
    minWidth: 800,
    minHeight: 600,
    backgroundColor: appearance.backgroundColor,
    webPreferences: {
      contextIsolation: true, sandbox: true, nodeIntegration: false,
      preload: join(__dirname, "../preload.js"),
    },
  });
  appearance.register(window);
  registerWindowChrome(window);
  const profiles = new ControlProfiles(app.getPath("userData"));
  const links = prepareBrowserPreference(app.getPath("userData"), {
    platform: process.platform,
    directories: browserDirectories(process.platform, homedir(), process.env.PATH ?? ""),
    openSystem: url => shell.openExternal(url),
    systemName: async () => process.platform === "darwin" ? (await app.getApplicationInfoForProtocol("https://example.com")).name : undefined,
    pick: options => dialog.showOpenDialog(window, options),
  });
  links.register(window.webContents);
  const browser = registerBrowser(window, () => profiles.getState().scope, {
    app, WebContentsView, session, shell: { openExternal: links.openExternalUrl },
  });
  const target = () => profiles.getState().target ?? undefined;
  let active: {
    id: number; pipe: Pipe; lifetime: AbortController; state: ControlPhase;
  } | undefined;
  const currentConnection = () => active?.state.phase === "bound"
    ? { id: active.id, info: active.state.info, signal: active.lifetime.signal, profile: target() } : undefined;
  const stopMachineLogin = loginTerminal(window, target, currentConnection);
  const view = window.webContents;
  registerSplitShortcuts(view);
  registerDesktopUpdater(view, new DesktopUpdater({
    currentVersion: app.getVersion(), platform: process.platform + "-" + process.arch,
    directory: app.getPath("userData"), baseUrl: process.env.TROUPE_UPDATE_BASE_URL || undefined,
    releaseRepo: defaultReleaseRepo,
  }), shell);
  machineIpc(view, currentConnection);
  let diagnostic: ControlDiagnosticKind | undefined;
  const stopControlLogin = registerLogin(view, "controlLogin", input =>
    controlLoginCommand(input, profiles.getState().target, diagnostic), process.env);
  const panes = paneIpc(view, {
    local: processPipe(["herdr-core", "connect"], "Local hc", hcEnv),
    control: process.env.TROUPE_CONTROL_COMMAND ? undefined : (data, end) => {
      const profile = target();
      const command = controlHcCommand(process.env, profile);
      if (!command) throw Error("This connection has no control SSH address");
      return processPipe(command, "Control plane hc", profile?.kind === "local" ? localControlEnv(process.env) : process.env, profile)(data, end);
    },
  });
  profileIpc(view, profiles, () => {
    browser.reset();
    close();
    panes.stop();
    stopMachineLogin();
    stopControlLogin();
    diagnostic = undefined;
  }, new LocalControl(bundledTrp, process.env, installLocalHc));
  function close() {
    active?.lifetime.abort();
    active?.pipe.close();
    active = undefined;
  }
  function leave() {
    browser.reset();
    close();
    diagnostic = undefined;
    panes.stop();
  }
  view.setWindowOpenHandler(() => ({ action: "deny" }));
  view.on("will-navigate", event => event.preventDefault());
  view.on("did-start-navigation", (details) => {
    if (details.isMainFrame && !details.isSameDocument) leave();
  });
  view.on("render-process-gone", leave);
  view.once("destroyed", leave);
  view.once("destroyed", monitorPower(powerMonitor, event => {
    if (event === "suspend") close();
    panes.resetControl();
    view.send("control:power", event);
  }));
  view.ipc.handle("worktree:readPreparation", (event, address: string, worktreeId: string) => {
    if (event.senderFrame !== view.mainFrame || !active) throw Error("Control plane is not connected");
    return readPreparation(address, worktreeId, process.env, target(), active.lifetime.signal);
  });
  view.ipc.handle("session:readManagerTerminal", (event, address: string, sessionId: string) => {
    if (event.senderFrame !== view.mainFrame || !active) throw Error("Control plane is not connected");
    return readManagerTerminal(address, sessionId, process.env, target(), active.lifetime.signal);
  });
  view.ipc.handle("import:pickDesktop", async (event, kind: PickKind) => {
    if (event.senderFrame !== view.mainFrame) throw Error("Only main frame requests are accepted");
    const picked = await dialog.showOpenDialog(window, kind === "directory"
      ? { properties: ["openDirectory"] }
      : { properties: ["openFile", "multiSelections"], filters: [{ name: "Markdown", extensions: ["md"] }] });
    return picked.canceled ? null : readDesktopMarkdown(picked.filePaths);
  });
  view.ipc.handle("project:pickFolder", async event => {
    if (event.senderFrame !== view.mainFrame) throw Error("Only main frame requests are accepted");
    const picked = await dialog.showOpenDialog(window, { properties: ["openDirectory"] });
    const folder = picked.canceled ? undefined : picked.filePaths[0];
    return folder ? { path: folder, isGit: existsSync(join(folder, ".git")) } : null;
  });
  view.ipc.on("control:open", (event, id: number) => {
    if (event.senderFrame !== view.mainFrame || !Number.isSafeInteger(id) || id <= 0) return;
    close();
    try {
      const profile = target();
      const env = profile?.kind === "local" ? localControlEnv(process.env) : hcEnv;
      const open = processPipe(controlCommand(process.env, profile, bundledTrp), "Control plane", env, profile);
      const pipe = withDesktopRelay(open, () => startHerdrConnect(process.env))(
        bytes => { if (active?.id === id) view.send("control:data", id, bytes); },
        (detail, kind) => {
          if (active?.id !== id || active.state.phase === "upgrading") return;
          active.lifetime.abort();
          active = undefined;
          diagnostic = kind;
          view.send("control:end", id, detail, kind);
        },
      );
      active = { id, pipe, lifetime: new AbortController(), state: { phase: "handshake" } };
    } catch (error) {
      diagnostic = "other";
      view.send("control:end", id, error instanceof SyntaxError ? "Invalid control command configuration" : String(error), diagnostic);
    }
  });
  view.ipc.handle("control:desktopVersion", (event, id: number) => {
    if (event.senderFrame !== view.mainFrame || active?.id !== id) throw Error("The control connection changed.");
    if (app.isPackaged) return app.getVersion();
    return readBundledBuild(bundledTrp).then(build => build.controlVersion).catch(() => undefined);
  });
  view.ipc.handle("control:prepareUpgrade", async (event, id: number, info: unknown) => {
    if (event.senderFrame !== view.mainFrame || !active || active.id !== id || active.state.phase !== "handshake" || !isControlInfo(info))
      throw Error("The control connection changed. Retry the connection.");
    const connection = active;
    connection.state = { phase: "preparing" };
    const profile = target();
    const env = profile?.kind === "local" ? localControlEnv(process.env) : hcEnv;
    const plan = await prepareControlUpgrade(bundledTrp, info, env, profile, async (from, to, affected) => {
      const message = from !== to ? `Switch the control plane from ${from} to ${to}?`
        : to === "stable" ? "Upgrade the control plane?" : `Upgrade the control plane on the ${to} channel?`;
      const detail = affected > 0 ? `${affected} other desktop ${affected === 1 ? "client is" : "clients are"} online. ` +
        "They will need to update Troupe before they can reconnect." : undefined;
      const choice = await dialog.showMessageBox(window, { type: "warning", buttons: ["Cancel", "Upgrade control plane"],
        defaultId: 0, cancelId: 0, message, detail, signal: connection.lifetime.signal });
      return choice.response === 1;
    }, connection.lifetime.signal);
    if (!plan || connection !== active) throw Error("The control connection changed. Retry the connection.");
    connection.state = { phase: "approved", run: plan.run };
    return plan.notice;
  });
  view.ipc.handle("control:upgrade", async (event, id: number) => {
    if (event.senderFrame !== view.mainFrame || !active || active.id !== id || active.state.phase !== "approved")
      throw Error("The control connection changed. Retry the connection.");
    const { run } = active.state;
    active.state = { phase: "upgrading" };
    await run();
  });
  view.ipc.on("control:bound", (event, id: number, info: unknown, clientId: unknown, desktop?: unknown) => {
    if (event.senderFrame !== view.mainFrame || !active || active.id !== id || active.state.phase !== "handshake") return;
    const bound = controlBinding(info, clientId, desktop);
    if (!bound) return;
    active.state = { phase: "bound", info: bound.info };
    diagnostic = undefined;
    profiles.markConnected();
    if (app.isPackaged && bound.desktop) {
      void refreshManagedDesktopTrp(join(homedir(), ".local/bin/trp"), bundledTrp,
        bound.info, bound.clientId, bound.desktop, active.lifetime.signal).catch(() => {});
    }
  });
  view.ipc.on("control:write", (event, id: number, bytes: Uint8Array) => {
    if (event.senderFrame === view.mainFrame && active?.id === id && bytes instanceof Uint8Array) active.pipe.write(bytes);
  });
  view.ipc.on("control:close", (event, id: number) => {
    if (event.senderFrame === view.mainFrame && active?.id === id) close();
  });
  void window.loadFile(join(__dirname, "../index.html"));
}

void app.whenReady().then(async () => {
  const iconOptions = applyAppIcon(app, process.platform);
  if (app.isPackaged && process.platform === "darwin") {
    try {
      await initializeLocalControlTrp(bundledTrp, join(homedir(), ".local/bin/trp"), hcEnv, async () => {
        const choice = await dialog.showMessageBox({ type: "question", buttons: ["Cancel", "Install trp"],
          defaultId: 0, cancelId: 0, message: "Install trp to connect to the control plane on this Mac?" });
        return choice.response === 1;
      });
    } catch (error) {
      dialog.showErrorBox("Local trp installation failed", error instanceof Error ? error.message : String(error));
    }
  }
  openWindow(iconOptions);
  app.on("activate", () => {
    if (BrowserWindow.getAllWindows().length === 0) openWindow(iconOptions);
  });
});
app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});
