import { existsSync } from "node:fs";
import { join } from "node:path";

interface IconApp {
  isPackaged: boolean;
  getAppPath(): string;
  dock?: { setIcon(path: string): void };
}

export function applyAppIcon(app: IconApp, platform: NodeJS.Platform): { icon?: string } {
  if (platform === "darwin" && app.isPackaged) return {};
  const icon = join(app.getAppPath(), "assets", "icon.png");
  if (!existsSync(icon)) return {};
  if (platform !== "darwin") return { icon };
  try {
    app.dock?.setIcon(icon);
  } catch {}
  return {};
}
