import { ipcRenderer } from "electron";
import type { MachineApi } from "./machine-api";
let next = 0;
export const machines: MachineApi = {
  localHc: () => ipcRenderer.invoke("machine:localHc"),
  localName: () => ipcRenderer.invoke("machine:localName"),
  installLocalTrp: version => ipcRenderer.invoke("machine:installLocalTrp", version),
  installLocalHc: () => ipcRenderer.invoke("machine:installLocalHc"),
  register: (host, expected) => ipcRenderer.invoke("machine:register", host, expected),
  remove: (id) => ipcRenderer.invoke("machine:remove", id),
  login: loginChannel("machine"),
};

export function loginChannel<T>(channel: string) {
  return (terminal: T, data: (text: string) => void, ended: (ok: boolean) => void) => {
    const id = ++next;
    const receive = (_: unknown, owner: number, s: string) => {
      if (owner === id) data(s);
    };
    const finish = (_: unknown, owner: number, ok: boolean) => {
      if (owner === id) {
        detach();
        ended(ok);
      }
    };
    function detach() {
      ipcRenderer.off(channel + ":output", receive);
      ipcRenderer.off(channel + ":end", finish);
    }
    ipcRenderer.on(channel + ":output", receive);
    ipcRenderer.on(channel + ":end", finish);
    ipcRenderer.send(channel + ":login", id, terminal);
    return {
      write: (s: string) => ipcRenderer.send(channel + ":key", id, s),
      close: () => {
        detach();
        ipcRenderer.send(channel + ":close", id);
      },
    };
  };
}
