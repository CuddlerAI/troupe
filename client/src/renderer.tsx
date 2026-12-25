import "./appearance";
import { browserPreference } from "./browser-preference";
import { createRoot } from "react-dom/client";
import { ConnectionShell } from "./connection-status";
import { browserStorage } from "./control-storage";
import { ControlWorkspace, type DesktopBridge } from "./control-workspace";
import "@xterm/xterm/css/xterm.css";
import "./control-connections.css";
import "./attachment-preview.css";
import "./composer-queue.css";
import "./composer-quote.css";
import "./composer-context-usage.css";
import "./right-split.css";
import "./explorer.css";
import "./project-home.css";
import "./templates.css";
import "./modal-dialog.css";
import "./command-palette.css";
import "./workspace-sidebar-filter.css";
import "./workspace-sidebar-rail.css";
import "./desktop-updates.css";
import "./shortcuts-modal.css";
import "./find-bar.css";
import "./toast-stack.css";
import "./settings.css";
import "./appearance.css";
import "./browser-settings.css";

declare global {
  interface Window {
    troupe: DesktopBridge;
  }
}

const storage = browserStorage();
const clientId = storage.getItem("troupe.clientId") ?? crypto.randomUUID();
storage.setItem("troupe.clientId", clientId);

document.addEventListener("DOMContentLoaded", () => {
  void browserPreference.rescan();
  const root = createRoot(document.getElementById("root")!);
  void start(root);
}, { once: true });

async function start(root: ReturnType<typeof createRoot>) {
  try {
    const profiles = await window.troupe.control?.getState() ?? null;
    root.render(<ControlWorkspace bridge={window.troupe} clientId={clientId} profiles={profiles} />);
  } catch {
    root.render(<ConnectionShell><main className="connection-root"><section className="connection-card" role="alert">
      <h1>Unable to read connection settings</h1>
      <button className="btn" onClick={() => void start(root)}>Retry now</button>
    </section></main></ConnectionShell>);
  }
}
