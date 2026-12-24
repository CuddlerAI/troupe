import type { NativeTheme } from "electron";
import { randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { defaultAppearance, parseAppearance, resolvedTheme, validAppearance, type AppearanceState } from "./appearance-api";

interface ThemeSource {
  themeSource: NativeTheme["themeSource"];
  shouldUseDarkColors: boolean;
  on(event: "updated", listener: () => void): void;
  off(event: "updated", listener: () => void): void;
}

interface MacAppearance {
  getUserDefault(key: string, type: "string"): string;
  subscribeNotification(name: string, listener: () => void): number;
  unsubscribeNotification(id: number): void;
}

interface Lifetime<Event extends string> {
  isDestroyed(): boolean;
  once(event: Event, listener: () => void): void;
  off(event: Event, listener: () => void): void;
}

interface AppearanceWindow extends Lifetime<"closed"> {
  setBackgroundColor(color: string): void;
  webContents: Lifetime<"destroyed"> & {
    mainFrame: unknown;
    send(channel: string): void;
    ipc: {
      on(channel: string, listener: (event: { senderFrame: unknown; returnValue: unknown }, value: unknown) => void): void;
      removeAllListeners(channel: string): void;
    };
  };
}

export function prepareAppearance(directory: string, native: ThemeSource, mac?: MacAppearance) {
  const path = join(directory, "appearance.json");
  let value = defaultAppearance;
  try { value = parseAppearance(readFileSync(path, "utf8")); } catch {}

  function setSource() {
    native.themeSource = value.preference === "auto" ? "system" : value.preference;
  }
  setSource();

  function read(): AppearanceState {
    const dark = mac && value.preference !== "auto"
      ? mac.getUserDefault("AppleInterfaceStyle", "string") === "Dark"
      : native.shouldUseDarkColors;
    return { ...value, systemTheme: dark ? "dark" : "light" };
  }
  const background = () => resolvedTheme(read()) === "dark" ? "#111111" : "#f4f4f5";

  function register(window: AppearanceWindow) {
    const view = window.webContents;
    const ipc = view.ipc;
    const live = () => !window.isDestroyed() && !view.isDestroyed();
    function refresh() {
      if (!live()) return;
      window.setBackgroundColor(background());
      view.send("appearance:changed");
    }
    native.on("updated", refresh);
    const observer = mac?.subscribeNotification("AppleInterfaceThemeChangedNotification", refresh);
    ipc.on("appearance:read", event => {
      event.returnValue = live() && event.senderFrame === view.mainFrame ? read() : null;
    });
    ipc.on("appearance:save", (event, input: unknown) => {
      const next = validAppearance(input);
      if (!next || !live() || event.senderFrame !== view.mainFrame) {
        event.returnValue = null;
        return;
      }
      const temp = path + "." + randomUUID() + ".tmp";
      try {
        mkdirSync(directory, { recursive: true });
        writeFileSync(temp, JSON.stringify(next), { mode: 0o600, flag: "wx" });
        renameSync(temp, path);
      } catch {
        try { rmSync(temp, { force: true }); } catch {}
        event.returnValue = null;
        return;
      }
      value = next;
      setSource();
      window.setBackgroundColor(background());
      event.returnValue = read();
    });
    function dispose() {
      native.off("updated", refresh);
      if (observer !== undefined) mac?.unsubscribeNotification(observer);
      window.off("closed", dispose);
      view.off("destroyed", dispose);
      ipc.removeAllListeners("appearance:read");
      ipc.removeAllListeners("appearance:save");
    }
    window.once("closed", dispose);
    view.once("destroyed", dispose);
  }
  return { backgroundColor: background(), register };
}
