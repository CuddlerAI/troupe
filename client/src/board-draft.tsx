import { useState, type FormEvent } from "react";
import { WorkItemCard } from "./board-activity";
import type { BoardGroup } from "./board-projection";
import type { Health } from "./generated/contract";
import { findMachine, machineLabel, useControlMachineId } from "./machine-label";
import { MachineSleepWarning } from "./machine-sleep-warning";
import type { TaskBoardViewProps } from "./task-board-view";
import { resolveSessionTeam } from "./project-sessions";
import { isGitProject } from "./workspace-sidebar";

const hostingLabels: Record<Health, string> = {
  ready: "Hosting authorized", loginRequired: "Hosting sign-in required", missing: "Hosting CLI missing",
  failed: "Hosting check failed", unsupported: "Hosting unavailable", unknown: "Hosting not checked", outdated: "Hosting CLI outdated",
};

export function BoardDraft({ client, snapshot, session, project, entries, detail, canSendPrompt,
  onOpenChat, onOpenLink, onSendQuickPrompt, groups }: TaskBoardViewProps & { groups: BoardGroup[] }) {
  const [quickPrompt, setQuickPrompt] = useState("");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState("");
  const controlId = useControlMachineId(client);
  const machineId = project?.config.primaryMachineId;
  const machine = machineId ? findMachine(snapshot.machines, machineId) : undefined;
  const connection = machine?.connection ?? (machineId && machineId === controlId ? "online" : "unknown");
  const { team, effectiveTeamId } = resolveSessionTeam(snapshot, session);
  const git = !!project && isGitProject(project);
  const hosting = git && project.hostingAccess !== "unsupported" ? project.hostingAccess : null;
  const ready = !!project && !!team && connection === "online" && (!hosting || hosting === "ready");
  const recent = entries.flatMap(({ id, content }) => {
    if (content.kind !== "user" && content.kind !== "manager") return [];
    const message = content.text.trim().replace(/\s+/g, " ");
    if (!message) return [];
    return [{ id, author: content.kind === "user" ? "You" : "Manager",
      text: message.length > 180 ? message.slice(0, 179) + "…" : message }];
  }).slice(-3);
  async function submit(event: FormEvent) {
    event.preventDefault();
    const text = quickPrompt.trim();
    if (!text || !onSendQuickPrompt || !canSendPrompt || sending) return;
    setSending(true);
    setError("");
    try {
      await onSendQuickPrompt(text);
      setQuickPrompt("");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSending(false);
    }
  }

  return <div className="board-bottom">
    <div className="board-col" aria-label="Pre-start readiness">
      <div className="board-col-head">
        <strong>Pre-start readiness</strong>
        <span className={ready ? "badge badge-green" : "badge badge-amber"}>{ready ? "Ready" : "Needs attention"}</span>
      </div>
      <div className="board-col-body">
        <div className="board-ready-card">
          <strong>Repository &amp; hosting</strong>
          <div className="dim-copy">
            {project ? project.config.name + " · " + (git ? "Git repository" : "Plain folder") : "Project not linked"}
            {git && project?.config.integrationBranch && " · " + project.config.integrationBranch}
            {hosting && " · " + hostingLabels[hosting]}
          </div>
        </div>
        <div className="board-ready-card">
          <strong>Team &amp; primary machine</strong>
          <div className="dim-copy">
            {team ? team.config.name + " (" + team.config.roles.length + " roles)" : "Team unavailable · " + effectiveTeamId}
            {machineId && " · " + machineLabel(snapshot.machines, controlId, machineId) + " (" + connection + ")"}
          </div>
          <MachineSleepWarning machines={snapshot.machines} machineId={machineId} />
        </div>
        <div className="board-ready-card">
          <strong>Pre-registered items</strong>
          {groups.length ? <div className="board-item-list">{groups.map(group =>
            <WorkItemCard key={group.id} group={group} selected={false} pruned={false} partial={!!detail?.olderCursor}
              onSelect={onOpenLink} />)}</div> : !detail?.error && <div className="dim-copy">{!detail || detail.loading
            ? "Checking for registered work items..." : "No work items registered yet. Chat with Manager to break down tasks before starting."}</div>}
        </div>
      </div>
    </div>
    <div className="board-col" aria-label="Manager kickoff">
      <div className="board-col-head"><strong>Manager kickoff</strong></div>
      <div className="board-col-body">
        <div className="board-ready-card">
          <strong>Recent conversation</strong>
          {recent.length ? <ul className="board-recent-list">
            {recent.map(message => <li key={message.id}><strong>{message.author}</strong> · {message.text}</li>)}
          </ul> : <div className="dim-copy">No messages yet. Tell Manager your goal to plan and start a Worktree.</div>}
        </div>
        {onSendQuickPrompt ? <form className="board-quick-form" onSubmit={submit}>
          <input className="input" value={quickPrompt} disabled={!canSendPrompt || sending}
            aria-label="Quick message to Manager" placeholder="Send instructions to Manager..."
            onChange={event => setQuickPrompt(event.currentTarget.value)}
            onKeyDown={event => {
              if (event.key === "Enter" && (event.ctrlKey || event.metaKey) && !event.nativeEvent.isComposing) {
                event.preventDefault();
                event.currentTarget.form?.requestSubmit();
              }
            }} />
          <button className="btn btn-primary btn-sm" type="submit" disabled={!canSendPrompt || sending || !quickPrompt.trim()}>
            {sending ? "Sending..." : "Send"}
          </button>
        </form> : <button type="button" className="btn btn-ghost btn-sm" onClick={onOpenChat}>Open conversation</button>}
        {error && <p role="alert" className="inline-alert">{error}</p>}
      </div>
    </div>
  </div>;
}
