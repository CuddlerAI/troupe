import { safeBrowserUrl } from "./browser-url";
import { externalLink } from "./external-link";

export type ExternalBrowser = { kind: "system" } | { kind: "detected"; id: string }
  | { kind: "custom"; path: string; name?: string };
export interface BrowserPreference {
  mode: "external" | "built-in";
  externalBrowser: ExternalBrowser;
}

export interface DetectedBrowser {
  id: string;
  name: string;
  shortName: string;
  path: string;
  bundleId?: string;
}

export interface BrowserScan {
  installed: DetectedBrowser[];
  systemName?: string;
  available: boolean;
}

export interface OpenResult {
  ok: boolean;
  usedFallback: boolean;
  missingBrowserName?: string;
  error?: string;
}

export interface BrowserPreferenceApi {
  read(): BrowserPreference;
  save(preference: BrowserPreference): boolean;
  rescan(): Promise<BrowserScan>;
  checkPath(path: string): boolean;
  pickCustomApp(): Promise<string | null>;
  openExternal(url: string): Promise<OpenResult>;
  onOpenFailure(listener: (result: OpenResult) => void): () => void;
}

export const defaultBrowserPreference: BrowserPreference = { mode: "external", externalBrowser: { kind: "system" } };

export const browserNames: Record<string, string> = {
  chrome: "Google Chrome", safari: "Safari", arc: "Arc", firefox: "Firefox", edge: "Microsoft Edge",
  brave: "Brave Browser", vivaldi: "Vivaldi", opera: "Opera", orion: "Orion", zen: "Zen Browser",
  dia: "Dia", chromium: "Chromium",
};

function validText(value: unknown): value is string {
  return typeof value === "string" && !!value && value === value.trim() && !/\p{Cc}/u.test(value);
}

export function validBrowserPath(value: unknown): value is string {
  return validText(value) && value.startsWith("/") && !value.slice(1).split("/").some(part => !part || part === "." || part === "..");
}

export function validBrowserPreference(input: unknown): BrowserPreference | null {
  if (!input || typeof input !== "object" || Object.keys(input).length !== 2) return null;
  const { mode, externalBrowser: browser } = input as Partial<BrowserPreference>;
  if (mode !== "external" && mode !== "built-in") return null;
  if (!browser || typeof browser !== "object") return null;
  const keys = Object.keys(browser);
  if (browser.kind === "system" && keys.length === 1) return { mode, externalBrowser: { kind: "system" } };
  if (browser.kind === "detected" && keys.length === 2 && validText(browser.id) && Object.hasOwn(browserNames, browser.id)) {
    return { mode, externalBrowser: { kind: "detected", id: browser.id } };
  }
  if (browser.kind !== "custom" || !validBrowserPath(browser.path) || keys.some(k => !["kind", "path", "name"].includes(k))) return null;
  if (browser.name !== undefined && !validText(browser.name)) return null;
  return { mode, externalBrowser: { kind: "custom", path: browser.path, ...(browser.name && { name: browser.name }) } };
}

export function parseBrowserPreference(raw: string | null): BrowserPreference {
  try { return validBrowserPreference(JSON.parse(raw ?? "null")) ?? defaultBrowserPreference; }
  catch { return defaultBrowserPreference; }
}

export function externalBrowserName(browser: ExternalBrowser) {
  if (browser.kind === "system") return "System default";
  if (browser.kind === "detected") return browserNames[browser.id];
  return browser.name ?? browser.path.split("/").at(-1)!.replace(/\.app$/i, "");
}

export type LinkAction = "click" | "alternate" | "split" | "external";

export function routeBrowserLink(input: unknown, mode: BrowserPreference["mode"], canSplit: boolean, action: LinkAction = "click") {
  const url = externalLink(input);
  if (!url) return null;
  if (url.startsWith("mailto:")) return { kind: "system", url } as const;
  const split = action === "split" || (action === "alternate" ? mode === "external" : action === "click" && mode === "built-in");
  if (split && canSplit && safeBrowserUrl(input)) return { kind: "split", url } as const;
  return { kind: "external", url } as const;
}
