import { createHash, randomUUID } from "node:crypto";
import { createReadStream, renameSync } from "node:fs";
import { lstat, mkdir, open, rm } from "node:fs/promises";
import { join } from "node:path";
import { gt } from "semver";
import { releasePage, UpdateError, type ReleaseSource } from "./desktop-release";
import { latestRelease, releaseBytes } from "./desktop-release-http";
import type { DesktopRelease, DesktopUpdateState, UpdateOptions, UpdateSnapshot } from "./desktop-updater-api";

interface Config extends ReleaseSource {
  directory: string;
  checkTimeoutMs?: number;
}

interface Operation {
  controller: AbortController;
  download: boolean;
  tag?: string;
  manual: boolean;
  done: Promise<DesktopUpdateState>;
}

type Downloaded = Extract<DesktopUpdateState, { status: "downloaded" }>;

async function installerFile(directory: string, update: DesktopRelease, create: boolean) {
  for (const part of ["updates", update.tag]) {
    directory = join(directory, part);
    if (create) await mkdir(directory, { recursive: true, mode: 0o700 });
    if (!(await lstat(directory)).isDirectory()) throw new UpdateError("Invalid installer directory.");
  }
  return join(directory, update.asset.filename);
}

async function verified(file: string, asset: DesktopRelease["asset"], signal?: AbortSignal) {
  const stat = await lstat(file).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== "ENOENT") throw error;
  });
  if (!stat?.isFile() || stat.size !== asset.size) return false;
  const hash = createHash("sha256");
  for await (const bytes of createReadStream(file, { signal })) hash.update(bytes);
  return hash.digest("hex") === asset.sha256;
}

async function downloadFile(directory: string, update: DesktopRelease, signal: AbortSignal, onProgress: (bytes: number) => void) {
  const file = await installerFile(directory, update, true);
  if (await verified(file, update.asset, signal)) return file;
  signal.throwIfAborted();
  const part = file + "." + randomUUID() + ".part";
  const output = await open(part, "wx", 0o600);
  try {
    const hash = createHash("sha256");
    let received = 0;
    try {
      for await (const bytes of releaseBytes(update, signal)) {
        signal.throwIfAborted();
        received += bytes.length;
        if (received > update.asset.size) throw new UpdateError("Installer size exceeds the release manifest.");
        await output.writeFile(bytes);
        hash.update(bytes);
        signal.throwIfAborted();
        onProgress(received);
      }
    } finally {
      await output.close();
    }
    if (received !== update.asset.size) throw new UpdateError("Installer size does not match the release manifest.");
    if (hash.digest("hex") !== update.asset.sha256) throw new UpdateError("SHA-256 verification failed. Download the installer again.");
    signal.throwIfAborted();
    renameSync(part, file);
    return file;
  } catch (error) {
    await rm(part, { force: true });
    throw error;
  }
}

export class DesktopUpdater {
  private state: DesktopUpdateState;
  private listeners = new Set<(state: DesktopUpdateState) => void>();
  private active?: Operation;
  private opening?: AbortController;
  private pinnedTag?: string;
  private disposed = false;

  constructor(private readonly config: Config) {
    this.state = Object.freeze({ currentVersion: config.currentVersion, status: "idle" });
  }

  getState() { return this.state; }

  releasePage(targetTag?: string) {
    if (targetTag === undefined || targetTag === this.state.update?.tag) return this.state.update?.releaseUrl;
    return releasePage(targetTag, this.config.baseUrl, this.config.releaseRepo);
  }

  subscribe(listener: (state: DesktopUpdateState) => void) {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  }

  private publish(next: UpdateSnapshot) {
    if (this.disposed) return;
    this.state = Object.freeze({ currentVersion: this.config.currentVersion, lastCheckedAt: this.state.lastCheckedAt, ...next });
    for (const listener of this.listeners) listener(this.state);
  }

  checkForUpdates({ manual = false, targetTag }: UpdateOptions = {}) {
    if (!manual && this.active?.download) return Promise.resolve(this.state);
    if (!manual && targetTag === undefined) {
      const active = this.active;
      const pinned = this.pinnedTag && this.pinnedTag === this.state.update?.tag;
      if (this.opening || pinned || active?.manual || active?.tag !== undefined) return Promise.resolve(this.state);
      if (active) return active.done;
    }
    return this.begin(false, targetTag, manual);
  }

  downloadUpdate(options: Pick<UpdateOptions, "targetTag"> = {}) {
    return this.begin(true, options.targetTag, true);
  }

  private begin(download: boolean, tag: string | undefined, manual: boolean) {
    if (this.disposed) return Promise.reject(new UpdateError("The update window is closed."));
    const previous = this.active;
    if (previous && !previous.controller.signal.aborted && previous.download === download) {
      const current = download ? this.state.update?.tag : undefined;
      if ((previous.tag ?? current) === (tag ?? current) && previous.manual === manual) {
        if (download && tag && tag === current) this.pinnedTag = tag;
        return previous.done;
      }
      if (download) return Promise.reject(new UpdateError("Another update is downloading."));
    }
    previous?.controller.abort();
    this.opening?.abort();
    const controller = new AbortController();
    const done = Promise.resolve().then(async () => {
      if (previous) await previous.done;
      if (!controller.signal.aborted) await this.run(controller, download, tag, manual);
      if (this.active?.controller === controller) this.active = undefined;
      return this.state;
    });
    this.active = { controller, download, manual, tag, done };
    return done;
  }

  private async installerValid(state: Downloaded, signal: AbortSignal) {
    return installerFile(this.config.directory, state.update, false)
      .then(file => file === state.installerPath && verified(file, state.update.asset, signal)).catch(() => false);
  }

  private async refresh(tag: string | undefined, manual: boolean, signal: AbortSignal) {
    const previous = this.state;
    const known = previous.status === "available" || previous.status === "downloaded";
    if (!known) this.publish({ status: "checking", manualCheck: manual });
    const checkSignal = AbortSignal.any([signal, AbortSignal.timeout(this.config.checkTimeoutMs ?? 15000)]);
    const update = await latestRelease(this.config, tag, checkSignal);
    checkSignal.throwIfAborted();
    if (known && !manual && !tag && (!update || gt(previous.update.version, update.version))) return;
    const reusable = previous.status === "downloaded" && update?.tag === previous.update.tag
      && update.asset.filename === previous.update.asset.filename
      && update.asset.sha256 === previous.update.asset.sha256 && update.asset.size === previous.update.asset.size
      && await this.installerValid(previous, signal);
    signal.throwIfAborted();
    if (known && !manual && !tag && (this.state !== previous || (this.opening && !this.opening.signal.aborted))) return;
    this.pinnedTag = tag;
    const checked = { lastCheckedAt: new Date().toISOString(), manualCheck: manual };
    if (reusable) this.publish({ ...checked, status: "downloaded", update, installerPath: previous.installerPath });
    else if (update) this.publish({ ...checked, status: "available", update });
    else this.publish({ ...checked, status: "upToDate" });
    return update;
  }

  private async download(update: DesktopRelease, signal: AbortSignal) {
    const totalBytes = update.asset.size;
    let lastProgress = 0;
    const progress = (receivedBytes: number) => {
      const percent = Math.floor(receivedBytes / totalBytes * 100);
      const now = Date.now();
      if (this.state.progress?.receivedBytes && this.state.progress.percent === percent && now - lastProgress < 200) return;
      lastProgress = now;
      this.publish({ status: "downloading", update, progress: Object.freeze({ receivedBytes, totalBytes, percent }) });
    };
    progress(0);
    const downloadSignal = AbortSignal.any([signal, AbortSignal.timeout(30 * 60 * 1000)]);
    const installerPath = await downloadFile(this.config.directory, update, downloadSignal, progress);
    signal.throwIfAborted();
    this.publish({ status: "downloaded", update, installerPath });
  }

  private async run(controller: AbortController, download: boolean, tag: string | undefined, manual: boolean) {
    const { signal } = controller;
    let update = download && (tag === undefined || tag === this.state.update?.tag) ? this.state.update : undefined;
    try {
      if (!update) update = await this.refresh(tag, manual, signal);
      if (!download || !update) return;
      signal.throwIfAborted();
      if (tag !== undefined) this.pinnedTag = tag;
      await this.download(update, signal);
    } catch (error) {
      if (signal.aborted) {
        if (this.active?.controller === controller) this.publish(update ? { status: "available", update } : { status: "idle" });
        return;
      }
      const message = error instanceof UpdateError ? error.message : error instanceof Error && error.name === "TimeoutError"
        ? "Update request timed out. Try again." : "Could not save the installer. Check available storage and try again.";
      if (!manual) {
        console.warn("Desktop update check failed:", message);
        if (this.state.status === "checking") this.publish({ status: "idle" });
      } else this.publish({ status: "error", error: message, update, manualCheck: manual });
    }
  }

  async cancelDownload() {
    const active = this.active;
    if (active?.download) {
      active.controller.abort();
      await active.done;
    }
    return this.state;
  }

  async useInstaller(action: (path: string) => void | Promise<void>, targetTag?: string) {
    const snapshot = this.state;
    if (snapshot.status !== "downloaded") throw new UpdateError("Download the installer first.");
    const { installerPath, update } = snapshot;
    if (targetTag !== undefined && update.tag !== targetTag) throw new UpdateError("The selected update changed.");
    if (this.opening) throw new UpdateError("The installer is already being verified.");
    const opening = new AbortController();
    this.opening = opening;
    try {
      const valid = await this.installerValid(snapshot, opening.signal);
      if (opening.signal.aborted || this.state !== snapshot) throw new UpdateError("The selected update changed.");
      if (!valid) {
        const error = "Installer verification failed. Download the installer again.";
        this.publish({ status: "error", error, update });
        throw new UpdateError(error);
      }
      await action(installerPath);
    } finally {
      this.opening = undefined;
    }
  }

  async dispose() {
    this.disposed = true;
    this.listeners.clear();
    this.opening?.abort();
    this.active?.controller.abort();
    await this.active?.done;
    this.state = Object.freeze({ currentVersion: this.config.currentVersion, status: "idle" });
  }
}
