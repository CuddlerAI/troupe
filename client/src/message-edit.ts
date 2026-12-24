import type { ConversationAttachment, ConversationEntry, Session, Snapshot } from "./generated/contract";
import { findMachine } from "./machine-label";

const clock = new Intl.DateTimeFormat("en-US", { hour: "numeric", minute: "2-digit", hour12: true });
const day = new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric" });
const full = new Intl.DateTimeFormat("en-US", { dateStyle: "full", timeStyle: "long" });

export function messageTime(createdAt: string, now: Date) {
  const date = new Date(createdAt);
  if (!Number.isFinite(date.getTime())) return;
  const prefix = date.toDateString() === now.toDateString() ? "" : day.format(date) + ", ";
  return { label: prefix + clock.format(date), title: full.format(date) };
}

export function canEditMessage(session: Session, snapshot: Pick<Snapshot, "machines" | "cliProfiles">,
  primary: string | undefined, controlId: string | null,
  { connected, frozen, switchingModel, busy }: { connected: boolean; frozen: boolean; switchingModel: boolean; busy: boolean }) {
  const { managerState: state, conversationState, managerTerminal } = session;
  if (!connected || frozen || switchingModel || busy || session.transferProgress ||
      session.phase === "archived" || session.phase === "abandoning" ||
      state.kind === "switching" || state.kind === "unknown" ||
      (state.kind === "known" && state.activity.kind === "blocked" && state.activity.reason === "auth")) return false;
  if (conversationState.kind !== "stopped" &&
      (conversationState.kind !== "ready" || !managerTerminal || state.kind === "closed")) return false;
  const profile = snapshot.cliProfiles.find(item => item.id === (session.currentProfileId ?? session.manualProfileId));
  const machineId = profile?.config.machineId ?? primary;
  if (!profile || !machineId) return false;
  const machine = findMachine(snapshot.machines, machineId);
  if (managerTerminal && managerTerminal.machineId !== machineId &&
      (!machine || findMachine(snapshot.machines, managerTerminal.machineId)?.id !== machine.id)) return false;
  if (!machine) return machineId === (controlId ?? "machine:control");
  return machine.connection === "online" && machine.setup.kind === "ready" &&
    !machine.cliHealth.some(item => item.cli === profile.config.cli && item.login === "loggedOut");
}

export function rewindHint(entries: ConversationEntry[], entryId: string, queued: number) {
  const index = entries.findIndex(entry => entry.id === entryId);
  const count = index < 0 ? 0 : entries.slice(index + 1).filter(entry => entry.content.kind === "user").length;
  if (count) return `Rewinds ${count} subsequent ${count === 1 ? "turn" : "turns"}` + (queued ? ` · clears ${queued} queued` : "");
  if (queued) return `Clears ${queued} queued ${queued === 1 ? "message" : "messages"}`;
  return undefined;
}

export function retainedAttachments(files: ConversationAttachment[], removeId: string) {
  return files.filter(file => file.id !== removeId);
}

export function canResend(text: string, files: ConversationAttachment[]) {
  return !!text.trim() || files.length > 0;
}
