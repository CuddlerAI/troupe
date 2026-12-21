import type { WebContents } from "electron";
import { PaneStreams, checkAttach } from "./pane-streams";
import type { OpenPipe } from "./stdio";

export function paneIpc(view: WebContents, open: { local?: OpenPipe; control?: OpenPipe }) {
  const streams = new PaneStreams(open, (id, event) => {
    if (!view.isDestroyed()) view.send("pane:event", id, ...event);
  });
  function on<Args extends unknown[]>(channel: string, handle: (id: number, ...args: Args) => void) {
    view.ipc.on(channel, (event, id: number, ...args: Args) => {
      if (event.senderFrame !== view.mainFrame || !Number.isSafeInteger(id)) return;
      try { handle(id, ...args); }
      catch (error) { view.send("pane:event", id, "closed", { reason: String(error) }); }
    });
  }
  on("pane:attach", (id, request: unknown) => streams.attach(id, checkAttach(request)));
  on("pane:input", (id, bytes: unknown) => { if (bytes instanceof Uint8Array) streams.input(id, bytes); });
  on("pane:resize", (id, cols: number, rows: number) => streams.resize(id, cols, rows));
  on("pane:focus", (id, focused: unknown) => streams.focus(id, focused === true));
  on("pane:credit", (id, count: number) => streams.credit(id, count));
  on("pane:resync", id => streams.resync(id));
  on("pane:close", id => streams.close(id));
  return streams;
}
