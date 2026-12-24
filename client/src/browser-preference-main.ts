import type { BrowserWindow, Dialog, OpenDialogOptions } from "electron";
import { execFile, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import { accessSync, constants, mkdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "node:fs";
import { stat } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";
import {
  browserNames, defaultBrowserPreference, externalBrowserName, parseBrowserPreference, validBrowserPath, validBrowserPreference,
  type BrowserScan, type DetectedBrowser, type ExternalBrowser, type OpenResult,
} from "./browser-preference-api";
import { externalLink, safeHttpsUrl } from "./external-link";

interface BrowserSpec {
  id: string;
  bundleId: string;
  shortName?: string;
  binaries?: string[];
}

const browsers: BrowserSpec[] = [
  { id: "chrome", shortName: "Chrome", bundleId: "com.google.Chrome", binaries: ["google-chrome", "google-chrome-stable"] },
  { id: "safari", bundleId: "com.apple.Safari" },
  { id: "arc", bundleId: "company.thebrowser.Browser" },
  { id: "firefox", bundleId: "org.mozilla.firefox", binaries: ["firefox"] },
  { id: "edge", shortName: "Edge", bundleId: "com.microsoft.edgemac", binaries: ["microsoft-edge"] },
  { id: "brave", shortName: "Brave", bundleId: "com.brave.Browser", binaries: ["brave-browser"] },
  { id: "vivaldi", bundleId: "com.vivaldi.Vivaldi", binaries: ["vivaldi"] },
  { id: "opera", bundleId: "com.operasoftware.Opera" },
  { id: "orion", bundleId: "com.kagi.kagimacOS" },
  { id: "zen", shortName: "Zen", bundleId: "app.zen-browser.zen", binaries: ["zen-browser"] },
  { id: "dia", bundleId: "company.thebrowser.dia" },
  { id: "chromium", bundleId: "org.chromium.Chromium", binaries: ["chromium", "chromium-browser"] },
];

export function browserDirectories(platform: string, home: string, path: string) {
  if (platform === "darwin") return ["/Applications", "/System/Applications",
    "/System/Volumes/Preboot/Cryptexes/App/System/Applications", join(home, "Applications")];
  if (platform === "linux") return [...new Set(path.split(":").filter(dir => dir.startsWith("/") && !/\p{Cc}/u.test(dir)))];
  return [];
}

function usable(path: string, platform: string, info: { isDirectory(): boolean; isFile(): boolean }) {
  if (platform === "darwin") return /\.app$/i.test(path) && info.isDirectory();
  if (platform !== "linux" || !info.isFile()) return false;
  accessSync(path, constants.X_OK);
  return true;
}

export function checkBrowserPath(path: unknown, platform: string) {
  if (!validBrowserPath(path)) return false;
  try { return usable(path, platform, statSync(path)); }
  catch { return false; }
}

export async function detectBrowsers(platform: string, directories: string[], id?: string): Promise<DetectedBrowser[]> {
  const mac = platform === "darwin";
  const found = await Promise.all(browsers.filter(spec => !id || spec.id === id).map(async spec => {
    const name = browserNames[spec.id];
    const files = mac ? [name + ".app"] : spec.binaries ?? [];
    if (mac && spec.id === "zen") files.push("Zen.app");
    for (const directory of directories) {
      for (const file of files) {
        const path = join(directory, file);
        try {
          if (validBrowserPath(path) && usable(path, platform, await stat(path))) {
            return { id: spec.id, name, shortName: spec.shortName ?? name, path, ...(mac && { bundleId: spec.bundleId }) };
          }
        } catch {}
      }
    }
  }));
  return found.filter(browser => browser !== undefined);
}

export function resolveExternalBrowser(browser: ExternalBrowser, installed: DetectedBrowser[], customAvailable: boolean) {
  if (browser.kind === "system") return browser;
  const app = browser.kind === "detected" ? installed.find(item => item.id === browser.id)
    : customAvailable ? browser : undefined;
  return app ? { kind: "application", app } as const : { kind: "missing", name: externalBrowserName(browser) } as const;
}

function launch(target: { path: string; bundleId?: string }, url: string, platform: string) {
  return new Promise<void>((resolve, reject) => {
    if (platform === "darwin") {
      const args = target.bundleId ? ["-b", target.bundleId, url] : ["-a", target.path, url];
      execFile("open", args, { cwd: homedir() }, error => error ? reject(error) : resolve());
      return;
    }
    const child = spawn(target.path, [url], { detached: true, cwd: homedir(), stdio: "ignore" });
    child.once("error", reject);
    child.once("spawn", () => { child.unref(); resolve(); });
  });
}

interface Desktop {
  platform: string;
  directories: string[];
  openSystem(url: string): Promise<void>;
  systemName(): Promise<string | undefined>;
  pick(options: OpenDialogOptions): ReturnType<Dialog["showOpenDialog"]>;
}

export function prepareBrowserPreference(directory: string, desktop: Desktop) {
  const { platform, directories } = desktop;
  const path = join(directory, "browser-preference.json");
  let preference = defaultBrowserPreference;
  try { preference = parseBrowserPreference(readFileSync(path, "utf8")); } catch {}
  let installed: DetectedBrowser[] = [];
  let latestScan = 0;

  function targetFor(browser: ExternalBrowser, apps: DetectedBrowser[]) {
    return resolveExternalBrowser(browser, apps, browser.kind === "custom" && checkBrowserPath(browser.path, platform));
  }

  async function rescan(): Promise<BrowserScan> {
    const scan = ++latestScan;
    const [apps, name] = await Promise.all([detectBrowsers(platform, directories),
      desktop.systemName().catch(() => undefined)]);
    if (scan === latestScan) installed = apps;
    const systemName = name?.trim().replace(/\.app$/i, "");
    return { installed: apps, systemName, available: targetFor(preference.externalBrowser, apps).kind !== "missing" };
  }

  function save(input: unknown) {
    const next = validBrowserPreference(input);
    if (!next) return false;
    const browser = next.externalBrowser;
    const previous = preference.externalBrowser;
    const unchanged = browser.kind === "custom" && previous.kind === "custom" && browser.path === previous.path && browser.name === previous.name
      || browser.kind === "detected" && previous.kind === "detected" && browser.id === previous.id;
    if (!unchanged && browser.kind !== "system") {
      const path = browser.kind === "custom" ? browser.path : installed.find(app => app.id === browser.id)?.path;
      if (!checkBrowserPath(path, platform)) return false;
    }
    const temp = path + "." + randomUUID() + ".tmp";
    try {
      mkdirSync(directory, { recursive: true });
      writeFileSync(temp, JSON.stringify(next), { mode: 0o600, flag: "wx" });
      renameSync(temp, path);
    } catch {
      try { rmSync(temp, { force: true }); } catch {}
      return false;
    }
    preference = next;
    return true;
  }

  async function openExternalUrl(input: unknown): Promise<OpenResult> {
    const url = externalLink(input);
    if (!url) return { ok: false, usedFallback: false, error: "Invalid link." };
    const browser = preference.externalBrowser;
    let fallback: Pick<OpenResult, "usedFallback" | "missingBrowserName"> = { usedFallback: false };
    if (!url.startsWith("mailto:") && browser.kind !== "system") {
      const apps = browser.kind === "detected" ? await detectBrowsers(platform, directories, browser.id) : [];
      const target = targetFor(browser, apps);
      if (target.kind === "application") {
        try {
          await launch(target.app, url, platform);
          return { ok: true, usedFallback: false };
        } catch {}
      }
      fallback = { usedFallback: true, missingBrowserName: target.kind === "missing" ? target.name : externalBrowserName(browser) };
    }
    try {
      await desktop.openSystem(url);
      return { ok: true, ...fallback };
    } catch {
      return { ok: false, ...fallback, error: "The system could not open the link." };
    }
  }

  async function pickCustomApp() {
    const selection = await desktop.pick(platform === "darwin"
      ? { properties: ["openFile"], defaultPath: "/Applications", filters: [{ name: "Applications", extensions: ["app"] }] }
      : { properties: ["openFile"] });
    return selection.canceled ? null : selection.filePaths[0] ?? null;
  }

  function register(view: BrowserWindow["webContents"]) {
    const ipc = view.ipc;
    const sync = { read: () => preference, save, checkPath: (input: unknown) => checkBrowserPath(input, platform) };
    for (const [name, handle] of Object.entries(sync)) {
      ipc.on("browserPreference:" + name, (event, input: unknown) => {
        event.returnValue = event.senderFrame === view.mainFrame ? handle(input) : null;
      });
    }
    const handlers = {
      "browserPreference:rescan": rescan,
      "browserPreference:pickCustomApp": pickCustomApp,
      "markdown:openExternal": openExternalUrl,
      "board:openExternal": (input: unknown) => openExternalUrl(safeHttpsUrl(input)),
    };
    for (const [name, handle] of Object.entries(handlers)) {
      ipc.handle(name, (event, input: unknown) => {
        if (event.senderFrame !== view.mainFrame) throw Error("Only main frame requests are accepted");
        return handle(input);
      });
    }
  }
  return { register, openExternalUrl };
}
