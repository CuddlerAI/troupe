import "../src/preload";
import { contextBridge, ipcRenderer } from "electron";

contextBridge.exposeInMainWorld("bench", {
  hc: (method: string, params: unknown) => ipcRenderer.invoke("bench:hc", method, params),
  setup: () => ipcRenderer.invoke("bench:setup"),
  clock: () => ipcRenderer.invoke("bench:clock"),
  shot: (name: string) => ipcRenderer.invoke("bench:shot", name),
  bare: (panes: unknown, count: number, typed: number) => ipcRenderer.invoke("bench:bare", panes, count, typed),
  keyBegin: () => ipcRenderer.invoke("bench:key-begin"),
  keyEnd: () => ipcRenderer.invoke("bench:key-end"),
  memory: () => ipcRenderer.invoke("bench:memory"),
  log: (text: string) => ipcRenderer.send("bench:log", text),
  done: (result: unknown) => ipcRenderer.send("bench:done", result),
});
