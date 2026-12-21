import type { PowerEvent } from "./stdio";

interface PowerMonitor {
  on(event: PowerEvent, listener: () => void): void;
  off(event: PowerEvent, listener: () => void): void;
}

export function monitorPower(monitor: PowerMonitor, notify: (event: PowerEvent) => void) {
  const suspend = () => notify("suspend");
  const resume = () => notify("resume");
  monitor.on("suspend", suspend);
  monitor.on("resume", resume);
  return () => {
    monitor.off("suspend", suspend);
    monitor.off("resume", resume);
  };
}
