import { formatProfileName } from "./cli-flags";
import type { Activity, BlockedReason, CliProfile, Event, Pane, PaneState, RecoveryAction, SwitchReason } from "./generated/contract";

export const activityLabels = { idle: "Idle", working: "Working", done: "Done", blocked: "Waiting for input" };
export const blockedReasonLabels: Record<BlockedReason, string> = {
  error: "Error",
  auth: "Sign in",
  permission: "Permission",
  question: "Question",
};
const priority = { idle: 0, done: 1, working: 2, blocked: 3 };

export function paneActivityKind(pane: Pane): Activity["kind"] {
  return pane.state.kind === "known" ? pane.state.activity.kind : "idle";
}

export function aggregatePaneActivity(panes: readonly Pane[]): Activity["kind"] {
  return panes.reduce<Activity["kind"]>((highest, pane) => {
    const kind = paneActivityKind(pane);
    return priority[kind] > priority[highest] ? kind : highest;
  }, "idle");
}

const dotClasses = { idle: "dot-ring", working: "dot-blue pulse", blocked: "dot-amber pulse", done: "dot-green" };
export function activityDot(kind?: Activity["kind"]) {
  return dotClasses[kind ?? "idle"];
}

export function offersAction(state: PaneState, action: RecoveryAction): boolean {
  return state.kind === "known" && state.activity.kind === "blocked" && state.activity.actions.includes(action);
}

export function activityLabel(activity: Activity) {
  return activity.kind === "blocked" ? `Waiting for input / ${blockedReasonLabels[activity.reason]}` : activityLabels[activity.kind];
}

export function quotaReset(activity: Activity): string | undefined {
  const at = activity.kind === "blocked" ? activity.quotaExhausted?.resetsAt : undefined;
  if (!at) return undefined;
  const time = new Date(at).toLocaleString("en-US", { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false });
  return `Resets ${time}`;
}

type Notice = Extract<Event, { kind: "notification" }>;
const switchCauses: Partial<Record<SwitchReason, string>> = {
  rateLimit: "rate limit", repeatedError: "repeated errors", crash: "crash", launchFailed: "launch failed",
  repeatedFailure: "repeated dispatch failure", verificationFailed: "verification failed", machineMove: "machine move",
};

export function levelNote(pane: Pane, notices: Notice[], profiles: CliProfile[]): string | undefined {
  if (pane.state.kind === "switching" || pane.state.kind === "closed") return undefined;
  const last = [...notices].reverse().find(notice => notice.paneId === pane.id && notice.reason.kind === "levelChanged");
  if (last?.reason.kind !== "levelChanged" || last.reason.to !== pane.currentProfileId) return undefined;
  const cause = switchCauses[last.reason.cause];
  const to = last.reason.to;
  const profile = profiles.find(item => item.id === to);
  return cause && `Switched to ${profile ? formatProfileName(profile) : to} (${cause})`;
}

export function paneLabel(state: PaneState, profiles: CliProfile[]): string {
  if (state.kind === "known") return activityLabel(state.activity);
  if (state.kind === "closed") return "Closed";
  if (state.kind === "switching") {
    if (state.cause === "machineMove") return "Moving machine";
    const name = (id: string) => {
      const profile = profiles.find(item => item.id === id);
      return profile ? formatProfileName(profile) : id;
    };
    return `Switching from ${name(state.from)} to ${name(state.to)}`;
  }
  const reason = { startup: "Starting up", offline: "Machine offline", stalled: "No recent screen activity" }[state.reason];
  return `Unknown · ${reason}${state.lastKnown ? ` (last: ${activityLabel(state.lastKnown)})` : ""}`;
}
