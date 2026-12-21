import type { BrowserWindow, BrowserWindowConstructorOptions } from "electron";

export function windowChromeOptions(platform: NodeJS.Platform): BrowserWindowConstructorOptions {
  if (platform === "darwin") return { titleBarStyle: "hidden", trafficLightPosition: { x: 16, y: 16 } };
  return {};
}

export function registerWindowChrome(window: BrowserWindow) {
  const view = window.webContents;
  const ipc = view.ipc;
  ipc.handle("window:isFullScreen", event => {
    if (window.isDestroyed() || view.isDestroyed()) return false;
    if (event.senderFrame !== view.mainFrame) throw Error("Only main frame requests are accepted");
    return window.isFullScreen();
  });
  function send(fullScreen: boolean) {
    if (!window.isDestroyed() && !view.isDestroyed()) view.send("window:fullScreen", fullScreen);
  }
  const enter = () => send(true);
  const leave = () => send(false);
  window.on("enter-full-screen", enter);
  window.on("leave-full-screen", leave);
  function dispose() {
    window.off("enter-full-screen", enter);
    window.off("leave-full-screen", leave);
    window.off("closed", dispose);
    view.off("destroyed", dispose);
    ipc.removeHandler("window:isFullScreen");
  }
  window.once("closed", dispose);
  view.once("destroyed", dispose);
}
