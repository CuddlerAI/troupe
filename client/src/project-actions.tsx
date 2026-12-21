import { useRef, useState } from "react";
import type { ControlClient } from "./control-client";
import type { Project, Snapshot } from "./generated/contract";
import { ModalDialog } from "./modal-dialog";
import { projectSessions } from "./project-sessions";
import { RpcError } from "./rpc";
import type { Notify } from "./toast-stack";
import { phaseLabels, type SessionTarget } from "./workspace-sidebar";

const methods = { close: "project.close", reopen: "project.reopen", remove: "project.delete" } as const;
const success = { close: "closed", reopen: "reopened", remove: "removed" };
export type ProjectAction = keyof typeof methods;

function projectActionError(error: unknown) {
  if (error instanceof RpcError && error.code === -32004) return "The project or a related configuration no longer exists.";
  return (error instanceof Error ? error.message : String(error)).trim() || "Please try again.";
}

export function useProjectActions(client: ControlClient, snapshot: Snapshot, notify: Notify,
  closeSettings: (projectId: string) => void, select: (target: SessionTarget) => void) {
  const [prompt, setPrompt] = useState<{ id: string; action: "close" | "remove" }>();
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);

  function dismiss() {
    if (!pending.current) setPrompt(undefined);
  }

  async function run(project: Project, action: ProjectAction) {
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    try {
      await client.call(methods[action], { id: project.id });
      setPrompt(undefined);
      closeSettings(project.id);
      notify(`Project "${project.config.name}" ${success[action]}.`, "success");
    } catch (error) {
      notify(`Could not ${action} project "${project.config.name}". ${projectActionError(error)}`, "error");
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  function onProjectAction(project: Project, action: ProjectAction) {
    if (pending.current) return;
    if (action === "remove" || (action === "close" && projectSessions(snapshot, project.id).some(s => s.phase !== "archived"))) {
      setPrompt({ id: project.id, action });
    } else {
      void run(project, action);
    }
  }

  const project = prompt && snapshot.projects.find(item => item.id === prompt.id);
  if (!prompt || !project) return { onProjectAction, projectBusy: busy, dialog: null };
  const sessions = projectSessions(snapshot, project.id);
  const tasks = sessions.filter(session => session.phase !== "archived");
  const count = sessions.length;
  const dialog = tasks.length || prompt.action === "close" ?
    <ModalDialog aria-label="Unarchived tasks" className="sm" onDismiss={dismiss} dismissOnBackdrop>
      <div className="modal-head"><strong>Unarchived tasks</strong></div>
      <div className="modal-body project-blocking-tasks">
        {tasks.length ? <>
          <p>Archive these tasks before you {prompt.action} "{project.config.name}". Select a task to open it.</p>
          {tasks.map(task => <button type="button" className="btn" disabled={busy} key={task.id} onClick={() => {
            dismiss();
            closeSettings(project.id);
            select({ id: task.id, view: "chat", split: null, managerTerminal: false });
          }}>
            <span>{task.name}</span><span className="badge">{phaseLabels[task.phase]}</span>
          </button>)}
        </> : <p>All tasks are archived. You can now close the project.</p>}
      </div>
      <div className="modal-foot"><button type="button" className="btn" disabled={busy} onClick={dismiss}>Back</button></div>
    </ModalDialog> :
    <ModalDialog key="remove" className="sm confirm-dialog" aria-label="Remove project" initialFocus=".modal-foot button" onDismiss={dismiss}>
      <div className="modal-head"><strong>Remove project</strong></div>
      <div className="modal-body">
        <p>Remove "{project.config.name}"? This cannot be undone.</p>
        <p>This permanently removes the project configuration, associated Managers, project-specific Teams, quality board and managed repository caches.</p>
        <strong>{count === 0 ? "There are no archived tasks to delete."
          : `This also permanently deletes ${count} archived ${count === 1 ? "task" : "tasks"}, including conversations and archive files.`}</strong>
        <p>Your existing local repositories will not be deleted.</p>
      </div>
      <div className="modal-foot">
        <button type="button" className="btn" disabled={busy} onClick={dismiss}>Cancel</button>
        <button type="button" className="btn btn-danger" disabled={busy} onClick={() => void run(project, "remove")}>
          {busy ? "Removing..." : "Remove project"}
        </button>
      </div>
    </ModalDialog>;
  return { onProjectAction, projectBusy: busy, dialog };
}
