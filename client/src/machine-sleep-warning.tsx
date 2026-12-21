import type { Machine } from "./generated/contract";
import { machineCanSleep } from "./machine-label";

export function MachineSleepWarning({ machines, machineId }: { machines: Machine[]; machineId?: string }) {
  if (!machineCanSleep(machines, machineId)) return null;
  return <div className="info-strip machine-sleep-warning" role="status">
    <span className="dot dot-amber" aria-hidden="true" />
    <span><strong>This machine can sleep.</strong> If you close the lid or shut down, coding roles pause.
      On another computer you can only read the history and the last terminal screen.
      Choose an always-on control plane or SSH machine to keep work running.</span>
  </div>;
}
