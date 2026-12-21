export type PickKind = "files" | "directory";
export type DesktopPick = { files: { path: string; content: string }[]; skipped: { path: string; reason: string }[] };

export type TerminalLabel = "troupe-pane" | "troupe-plugin" | "troupe-session" | "troupe-project-terminal";
export interface PaneAttach {
  paneId: string;
  label?: TerminalLabel;
  hcMachineId: string | null;
  hcTerminalId: string;
  cols: number;
  rows: number;
  history: number;
}
export interface StreamEnd { reason: string; exitCode?: number | null }
export interface StreamEvents {
  paint(cols: number, rows: number): void;
  data(bytes: Uint8Array, receivedAt: number): void;
  size(cols: number, rows: number): void;
  waiting(detail: string): void;
  closed(end: StreamEnd): void;
}
