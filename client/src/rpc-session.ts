import type { ControlDiagnosticKind } from "./control-profiles";
import type { ControlInfo, EventRecord, Machine, RpcMethods, RpcNotifications } from "./generated/contract";
import { RpcError, request } from "./rpc";
import { RpcFrames, type OpenPipe, type Pipe } from "./stdio";

const HANDSHAKE_TIMEOUT_MS = 20_000;
const HISTORY_TIMEOUT_MS = 30_000;
export class HistoryTimeout extends Error {}
const IDLE_INTERVAL_MS = 15_000;
const SLOW_REQUEST_INTERVALS = 9;
export const LONG_OPERATIONS = new Set<keyof RpcMethods>([
  "machine.create",
  "machine.install",
  "machine.check",
  "machine.delete",
  "session.archive",
  "session.delete",
  "pane.move",
  "cliProfile.switch",
  "skillPack.preview",
  "skillPack.create",
  "skillPack.pin",
  "skillPack.previewUpdate",
  "skillPack.checkUpdates",
  "skillConflict.inspect",
  "skillConflict.resolve",
  "skillConflict.restoreBackup",
]);

export class RpcSession {
  private readonly frames: RpcFrames;
  private readonly pipe: Pipe;
  private nextId = 1;
  private closed = false;
  private bound = false;
  private watchdog: ReturnType<typeof setTimeout>;
  private expiredHistory = new Set<number>();
  private pending = new Map<number, { deadline: number; resolve(value: unknown): void; reject(reason: Error): void }>();

  constructor(open: OpenPipe, push: (record: EventRecord) => void,
    private ended: (reason: string, kind?: ControlDiagnosticKind) => void,
    upgrading?: (notice: RpcNotifications["control.upgrading"]) => void) {
    this.frames = new RpcFrames(bytes => this.pipe.write(bytes), value => {
      if (!value || typeof value !== "object" || !("jsonrpc" in value) || value.jsonrpc !== "2.0")
        throw Error("Invalid JSON-RPC message");
      if ("method" in value && value.method === "events.push" && !("id" in value)) {
        const { params } = value as { params?: { record?: EventRecord } };
        if (!params?.record) throw Error("Invalid event notification");
        push(params.record);
        return;
      }
      if ("method" in value && value.method === "control.upgrading" && !("id" in value)) {
        const params = "params" in value && value.params;
        if (!params || typeof params !== "object" || !("targetVersion" in params) || typeof params.targetVersion !== "string" ||
            !("breaking" in params) || typeof params.breaking !== "boolean") throw Error("Invalid upgrade notification");
        upgrading?.({ targetVersion: params.targetVersion, breaking: params.breaking });
        return;
      }
      const id = "id" in value && value.id;
      if (typeof id !== "number") throw Error("Invalid RPC response id");
      if (this.expiredHistory.delete(id)) return;
      const call = this.pending.get(id);
      if (!call || (!("result" in value) && !("error" in value))) throw Error("Invalid RPC response");
      this.pending.delete(id);
      if ("result" in value) call.resolve(value.result);
      else {
        const error = value.error as { message?: string; code?: number; data?: unknown } | null;
        call.reject(new RpcError(error?.message ?? "Control plane returned an RPC error", error?.code, error?.data));
      }
    });
    this.pipe = open(bytes => {
      try {
        this.frames.receive(bytes);
        if (this.bound && !this.closed) this.watchIdle();
      }
      catch (error) { ended(String(error)); }
    }, ended);
    this.watchdog = setTimeout(() => ended("Control plane handshake timed out"), HANDSHAKE_TIMEOUT_MS);
  }

  desktopVersion() {
    return this.pipe.desktopVersion?.();
  }

  async upgradeControl(info: ControlInfo, approved: () => void) {
    if (!this.pipe.upgradeControl) throw Error("Update the control plane to match the desktop client.");
    clearTimeout(this.watchdog);
    const notice = await this.pipe.prepareUpgrade?.(info);
    if (this.closed) return;
    approved();
    if (notice) {
      this.watchdog = setTimeout(() => this.ended("Control plane upgrade announcement timed out"), HANDSHAKE_TIMEOUT_MS);
      try {
        await this.call("control.announceUpgrade", notice);
      } finally {
        clearTimeout(this.watchdog);
      }
    }
    if (!this.closed) await this.pipe.upgradeControl(info);
  }

  watchSubscription() {
    this.bound = true;
    this.watchIdle();
  }

  handshakeComplete(info: ControlInfo, clientId: string, desktop?: Machine) {
    this.pipe.handshakeComplete?.(info, clientId, desktop);
  }

  private watchIdle(quietIntervals = 0, probing = false) {
    clearTimeout(this.watchdog);
    this.watchdog = setTimeout(() => {
      if (this.pending.size) {
        if (
          [...this.pending.values()].some(call => call.deadline > Date.now()) ||
          (!probing && quietIntervals + 1 < SLOW_REQUEST_INTERVALS)
        ) {
          this.watchIdle(quietIntervals + 1);
        } else {
          this.ended("Control plane response timed out");
        }
        return;
      }
      void this.call("control.info", {}).catch(error => {
        if (!this.closed) this.ended(String(error));
      });
      this.watchIdle(0, true);
    }, IDLE_INTERVAL_MS);
  }

  call<M extends keyof RpcMethods>(method: M, input: RpcMethods[NoInfer<M>]["params"]["input"]):
      Promise<RpcMethods[M]["result"]> {
    if (this.closed) return Promise.reject(Error("Control plane connection closed"));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const longOperation = LONG_OPERATIONS.has(method);
      const deadline = longOperation ? Date.now() + 180_000 : 0;
      const timer = method === "conversation.read" || method === "conversation.readChunk" ? setTimeout(() => {
        this.pending.delete(id);
        this.expiredHistory.add(id);
        reject(new HistoryTimeout("History download timed out."));
      }, HISTORY_TIMEOUT_MS) : undefined;
      this.pending.set(id, { deadline,
        resolve: result => { clearTimeout(timer); resolve(result as RpcMethods[M]["result"]); },
        reject: error => { clearTimeout(timer); reject(error); },
      });
      try { this.frames.send(request(id, method, { input })); }
      catch (error) { clearTimeout(timer); this.pending.delete(id); reject(error); }
    });
  }

  close() {
    this.closed = true;
    clearTimeout(this.watchdog);
    this.frames.close();
    this.pipe.close();
    for (const call of this.pending.values()) call.reject(Error("Control plane connection closed"));
    this.pending.clear();
    this.expiredHistory.clear();
  }
}
