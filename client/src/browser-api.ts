import type { RightSidebarShortcut } from "./right-sidebar-tabs";
import type { FindShortcut, WorkspaceDialog } from "./shortcut-keys";

export type BrowserShortcut = RightSidebarShortcut | WorkspaceDialog | "toggle-view";

export interface BrowserBounds {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface BrowserTabState {
  tabId: string;
  url: string;
  sourceUrl?: string;
  title: string;
  status: "idle" | "loading" | "ready" | "failed";
  isLoading: boolean;
  reason?: string;
  externalUrl?: string;
  canGoBack: boolean;
  canGoForward: boolean;
  devToolsOpen: boolean;
}

export interface BrowserSnapshot {
  scope: string;
  tabs: BrowserTabState[];
  activeTabId: string | null;
}

export interface BrowserOpenOptions {
  activate?: boolean;
  lazy?: boolean;
  title?: string;
}

export function browserOpenOptions(value: unknown): BrowserOpenOptions {
  const options: BrowserOpenOptions = {};
  if (!value || typeof value !== "object" || Array.isArray(value)) return options;
  const input = value as Record<string, unknown>;
  if (Object.hasOwn(input, "activate") && typeof input.activate === "boolean") options.activate = input.activate;
  if (Object.hasOwn(input, "lazy") && typeof input.lazy === "boolean") options.lazy = input.lazy;
  if (Object.hasOwn(input, "title") && typeof input.title === "string") options.title = input.title.trim().slice(0, 160);
  return options;
}

export interface BrowserFindShortcut {
  scope: string;
  tabId: string;
  action: FindShortcut | "close";
}

export interface BrowserFindResult {
  scope: string;
  tabId: string;
  requestId: number;
  activeMatchOrdinal: number;
  matches: number;
  finalUpdate: boolean;
}

export interface BrowserApi {
  beginFind(scope: string, tabId: string): Promise<void>;
  focusTab(scope: string, tabId: string): Promise<void>;
  find(scope: string, tabId: string, text: string, options: { forward: boolean; findNext: boolean; matchCase: boolean }): Promise<number | undefined>;
  stopFind(scope: string, tabId: string): Promise<void>;
  onFindShortcut(listener: (event: BrowserFindShortcut) => void): () => void;
  onFindResult(listener: (result: BrowserFindResult) => void): () => void;
  getSnapshot(scope: string): Promise<BrowserSnapshot>;
  createTab(scope: string, url?: string): Promise<void>;
  openUrl(scope: string, url: string, options?: BrowserOpenOptions): Promise<void>;
  navigate(scope: string, tabId: string, url: string): Promise<void>;
  activateTab(scope: string, tabId: string): Promise<void>;
  closeTab(scope: string, tabId: string): Promise<void>;
  setBounds(scope: string, bounds: BrowserBounds): Promise<void>;
  setVisible(scope: string, visible: boolean): Promise<void>;
  back(scope: string, tabId: string): Promise<void>;
  forward(scope: string, tabId: string): Promise<void>;
  reload(scope: string, tabId: string): Promise<void>;
  stop(scope: string, tabId: string): Promise<void>;
  clearSession(scope: string): Promise<void>;
  openExternal(scope: string, tabId: string): Promise<void>;
  toggleDevTools(scope: string, tabId: string): Promise<void>;
  onFocusAddress(listener: () => void): () => void;
  onRightSidebarShortcut(listener: (action: BrowserShortcut, source: "main" | "guest") => void): () => void;
  onState(listener: (snapshot: BrowserSnapshot) => void): () => void;
}
