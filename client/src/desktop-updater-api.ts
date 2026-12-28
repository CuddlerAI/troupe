export interface DesktopRelease {
  readonly version: string;
  readonly channel: string;
  readonly tag: string;
  readonly publishedAt: string;
  readonly notes: string;
  readonly contractVersion?: string;
  readonly asset: Readonly<{ filename: string; sha256: string; size: number }>;
  readonly downloadUrl: string;
  readonly releaseUrl: string;
}

type Progress = Readonly<{ receivedBytes: number; totalBytes: number; percent: number }>;
type NoDownload = { installerPath?: never; progress?: never };

export type UpdateSnapshot = Readonly<{ lastCheckedAt?: string } & (
  | NoDownload & { status: "idle"; update?: never; error?: never; manualCheck?: never }
  | NoDownload & { status: "checking"; update?: never; error?: never; manualCheck?: boolean }
  | NoDownload & { status: "upToDate"; update?: never; error?: never; manualCheck?: boolean }
  | NoDownload & { status: "available"; update: DesktopRelease; error?: never; manualCheck?: boolean }
  | { status: "downloading"; update: DesktopRelease; progress: Progress; installerPath?: never; error?: never; manualCheck?: never }
  | { status: "downloaded"; update: DesktopRelease; installerPath: string; progress?: never; error?: never; manualCheck?: boolean }
  | NoDownload & { status: "error"; error: string; update?: DesktopRelease; manualCheck?: boolean }
)>;

export type DesktopUpdateState = UpdateSnapshot & { readonly currentVersion: string };

export interface UpdateOptions {
  targetTag?: string;
  manual?: boolean;
}

export interface DesktopUpdaterApi {
  getState(): Promise<DesktopUpdateState>;
  subscribe(listener: (state: DesktopUpdateState) => void): () => void;
  checkForUpdates(options?: UpdateOptions): Promise<DesktopUpdateState>;
  downloadUpdate(options?: Pick<UpdateOptions, "targetTag">): Promise<DesktopUpdateState>;
  cancelDownload(): Promise<DesktopUpdateState>;
  openInstaller(options?: Pick<UpdateOptions, "targetTag">): Promise<void>;
  revealInstaller(options?: Pick<UpdateOptions, "targetTag">): Promise<void>;
  openReleasePage(options?: Pick<UpdateOptions, "targetTag">): Promise<void>;
}
