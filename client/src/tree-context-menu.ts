import type { ConfirmAction } from "./confirm-dialog";
import { sessionActions } from "./session-actions";
import type { ContextMenuEntry, ContextMenuItem } from "./context-menu";
import type { ControlClient } from "./control-client";
import type { Manager, Pane, Project, Role, Session, Snapshot, Worktree } from "./generated/contract";
import { findMachine } from "./machine-label";
import { buildModelOptions, formatModelOptionText } from "./model-spec";
import { closePane } from "./pane-actions";
import { offersAction } from "./pane-activity";
import { RpcError } from "./rpc";
import { paneProfiles } from "./pane-cli";
import type { ProjectAction } from "./project-actions";
import { canDispatchToManager, isManagerStarting } from "./project-sessions";
import { isReadyToArchive } from "./sidebar-progress";
import { archiving, canMove } from "./terminal-view";
import type { SessionTarget } from "./workspace-sidebar";
import type { Notify } from "./toast-stack";

type SessionNode = { session: Session; worktree?: Worktree };
type RoleNode = SessionNode & { roleId: string; roleName: string };

export type TreeMenuTarget =
  | { kind: "project"; project: Project; manager?: Manager; git: boolean; hasTasks: boolean }
  | ({ kind: "session"; hasTeam?: boolean; activePanes?: readonly Pane[] } & SessionNode)
  | { kind: "archived-session"; session: Session }
  | ({ kind: "manager"; manager: Manager } & SessionNode)
  | ({ kind: "role-group" } & RoleNode)
  | ({ kind: "role-pane"; pane: Pane; role?: Role; project?: Project } & SessionNode)
  | ({ kind: "shell-pane"; pane: Pane } & SessionNode)
  | ({ kind: "idle-role" } & RoleNode);

export interface TreeMenuActions {
  confirm: ConfirmAction;
  client: Pick<ControlClient, "call">;
  snapshot: Pick<Snapshot, "machines"> & Partial<Pick<Snapshot, "cliProfiles">>;
  controlMachineId: string | null;
  onNotify: Notify;
  onSelectTarget(target: SessionTarget): void;
  onCreateSession(managerId: string): void;
  onEditProject(project: Project): void;
  onProjectAction(project: Project, action: ProjectAction): void;
  projectBusy: boolean;
  onRenameTask(session: Session): void;
  onToggleProject(projectId: string, collapsed: boolean): void;
}

export function isSessionFrozen(session: Session, worktree?: Worktree) {
  return session.phase === "archived" || session.phase === "abandoning"
    || (worktree ? archiving(worktree.archiveProgress) : Boolean(session.worktreeId));
}

export function hasNextTier(order: string[] | undefined, current?: string | null) {
  if (!order) return false;
  const currentIndex = current ? order.indexOf(current) : -1;
  const nextIndex = currentIndex < 0 ? 1 : currentIndex + 1;
  return nextIndex < order.length;
}

export function buildTreeMenuItems(target: TreeMenuTarget, actions: TreeMenuActions): ContextMenuEntry[] {
  const { client, onNotify, onSelectTarget } = actions;
  function command(id: string, label: string, run: () => unknown, disabled = false): ContextMenuItem {
    return { id, label, disabled, onSelect: async () => {
      try {
        await run();
      } catch (error) {
        const code = error instanceof RpcError && error.code !== undefined ? ` (RPC ${error.code})` : "";
        onNotify(`Could not complete "${label}"${code}. Try again.`, "error");
      }
    } };
  }
  function navigate(id: string, label: string, destination: SessionTarget) {
    return command(id, label, () => onSelectTarget(destination));
  }
  function destructive(id: string, label: string, run: () => unknown, disabled = false): ContextMenuItem {
    return { ...command(id, label, run, disabled), danger: true };
  }
  function copy(id: string, label: string, value: string, success: string) {
    return command(id, label, async () => {
      try {
        await navigator.clipboard.writeText(value);
        onNotify(success, "success");
      } catch {
        onNotify("Clipboard unavailable. Copy manually.", "error", value);
      }
    });
  }

  const items: ContextMenuEntry[] = [];
  if (target.kind === "project") {
    const { project, manager, git, hasTasks } = target;
    const { projectBusy, onProjectAction } = actions;
    const edit = command("edit-project", "Edit project settings...", () => actions.onEditProject(project), projectBusy);
    if (project.closed) {
      return [
        command("reopen-project", "Reopen project", () => onProjectAction(project, "reopen"), projectBusy),
        edit,
        { id: "project-separator", separator: true },
        destructive("remove-project", "Remove project...", () => onProjectAction(project, "remove"), projectBusy),
      ];
    }
    if (manager) items.push(command("new-task", "New task", () => actions.onCreateSession(manager.id)));
    items.push(edit);
    if (git) items.push(command("check-pr", "Check PR access", () => client.call("project.checkHosting", { id: project.id })));
    items.push(command("expand", "Expand all tasks", () => actions.onToggleProject(project.id, false), !hasTasks));
    items.push(command("collapse", "Collapse all tasks", () => actions.onToggleProject(project.id, true), !hasTasks));
    const { repositories, primaryMachineId } = project.config;
    const repository = repositories.find(location => location.machineId === primaryMachineId) ?? repositories[0];
    if (repository) items.push(copy("copy-path", "Copy path", repository.path, "Path copied."));
    items.push({ id: "project-separator", separator: true },
      command("close-project", "Close project", () => onProjectAction(project, "close"), projectBusy));
    return items;
  }

  const { session } = target;
  const id = session.id;
  const lifecycle = sessionActions(client, actions.confirm, session);
  if (target.kind === "archived-session") {
    return [
      navigate("view-archive", "View archive", { id, view: "chat", split: { kind: "archive" } }),
      navigate("view-board-replay", "View board replay", { id, view: "board", split: null }),
      destructive("delete-archive", "Delete archived task...", lifecycle.deleteArchived),
    ];
  }

  const { worktree } = target;
  const frozen = isSessionFrozen(session, worktree);
  const editable = worktree && !frozen;

  if (target.kind === "session") {
    const hasTeam = target.hasTeam ?? Boolean(worktree && (worktree.frozenTeam.team.config.roles.length > 0 || worktree.addedRoles.length > 0));
    items.push(navigate("open", "Open conversation", { id, view: "chat", split: null, managerTerminal: false }));
    if (hasTeam && session.phase !== "archived") {
      items.push(navigate("open-board", "Open task board", { id, view: "board" }));
    }
    if (!frozen) items.push(command("rename-task", "Rename task...", () => actions.onRenameTask(session)));
    if (session.phase === "draft" && !session.worktreeId && !worktree) {
      items.push(command("archive-draft", "Archive draft", lifecycle.archiveDraft));
      items.push(destructive("delete-draft", "Delete draft...", lifecycle.deleteDraft));
    }
    if (editable) {
      if (worktree.activity.kind === "blocked" && worktree.activity.actions.includes("retryPrepare")) {
        items.push(command("retry", "Retry preparation", () => client.call("worktree.retryPrepare", { id: worktree.id })));
      }
      if (isReadyToArchive(session, worktree, target.activePanes ?? [])) {
        items.push(command("archive", "Archive task", () => lifecycle.archiveTask(worktree.id, onNotify)));
      }
      items.push({ id: "session-actions", separator: true }, destructive("abandon", "Abandon task...", () => lifecycle.abandonTask(worktree.id)));
    }
    return items;
  }

  if (target.kind === "manager") {
    items.push(navigate("focus", "Focus conversation", { id, view: "chat", split: null, managerTerminal: false }));
    if (session.managerTerminal) items.push(navigate("terminal", "Open Manager terminal", { id, view: "chat", split: null, managerTerminal: true }));
    if (frozen || isManagerStarting(session)) return items;
    if (hasNextTier(target.manager.config.cliOrder, session.currentProfileId)) {
      items.push(command("next", "Switch to next model tier", () => client.call("session.nextLevel", { id })));
    }
    if (offersAction(session.managerState, "resume")) items.push(command("resume", "Resume conversation", () => client.call("session.resume", { id })));
    if (offersAction(session.managerState, "relaunch")) items.push(command("relaunch", "Relaunch Manager", () => client.call("session.relaunch", { id })));
    return items;
  }

  if (target.kind === "role-group" || target.kind === "idle-role") {
    const { roleId, roleName } = target;
    const group = target.kind === "role-group";
    const split = { kind: group ? "role-grid" as const : "idle-role" as const, roleId };
    if (group) {
      items.push(navigate("grid", "Open terminals grid", { id, split: { ...split, configOpen: false } }));
    } else if (!frozen) {
      items.push(command("dispatch", "Dispatch task...", () => onSelectTarget({
        id, split: { ...split, configOpen: false }, focus: "dispatch",
      }), !canDispatchToManager(session)));
    }
    if (editable) {
      items.push(command(group ? "add" : "spawn", group ? `Add ${roleName} pane` : `Spawn ${roleName} pane directly`,
        () => client.call("pane.create", { worktreeId: worktree.id, role: roleId, name: "", machineId: null })));
    }
    items.push(navigate("config", "View role config", { id, split: { ...split, configOpen: true } }));
    return items;
  }

  const { pane } = target;
  const split = { kind: "instance" as const, paneId: pane.id };
  const paneEditable = editable && pane.state.kind !== "closed";
  items.push(navigate("focus", "Focus terminal", { id, split, inspectorTab: "terminal", focus: "terminal" }));
  if (target.kind === "role-pane") {
    items.push(navigate("handoff", "Inspect handoff & reports", { id, split, inspectorTab: "handoff" }));
    items.push(navigate("model", "Model & tier order", { id, split, inspectorTab: "model" }));
    const roleId = pane.role?.roleId;
    if (roleId && session.phase !== "archived" && worktree?.archiveProgress.status !== "completed") {
      items.push(navigate("config", "View role config", { id, split: { ...split, configOpen: true } }));
    }
    if (editable && roleId) {
      items.push(command("add", `Add ${target.role?.config.name ?? roleId} pane`,
        () => client.call("pane.create", { worktreeId: worktree.id, role: roleId, name: "", machineId: null })));
    }
    items.push({ id: "pane-actions", separator: true });
    if (paneEditable) {
      const member = worktree.frozenTeam.team.config.roles.find(member => member.roleId === roleId)
        ?? worktree.addedRoles.find(added => added.role.id === roleId)?.member;
      if (hasNextTier(member?.cliOrder, pane.currentProfileId) || offersAction(pane.state, "nextLevel")) {
        items.push(command("next", "Switch to next tier", () => client.call("pane.nextLevel", { id: pane.id })));
      }
      if (!pane.automaticModel) items.push(command("automatic", "Return to automatic tier", () => client.call("pane.resumeAutomatic", { id: pane.id })));
      if (offersAction(pane.state, "resume")) items.push(command("resume", "Resume", () => client.call("pane.resume", { id: pane.id })));
      if (offersAction(pane.state, "relaunch")) items.push(command("relaunch", "Relaunch", () => client.call("pane.relaunch", { id: pane.id })));
      const cliProfiles = paneProfiles(worktree, actions.snapshot.cliProfiles ?? []);
      const primary = target.project?.directoryKind === "plain" ? target.project.config.primaryMachineId : worktree.primaryMachineId;
      const profiles = buildModelOptions({ machines: actions.snapshot.machines, cliProfiles }, actions.controlMachineId, primary, target.project?.directoryKind);
      if (profiles.length) items.push({ id: "profile", label: "Switch CLI Profile", submenu: profiles.map(option => {
        const label = formatModelOptionText(option);
        if (option.lockReason) return { id: option.id, label: "Requires Git · " + label, disabled: true };
        return command(option.id, label,
          () => client.call("cliProfile.switch", { target: { kind: "pane", paneId: pane.id }, profileId: option.id }), !!option.unavailableReason);
      }) });
      if (canMove(pane, target.role) && findMachine(actions.snapshot.machines, pane.machineId)?.connection === "offline") {
        items.push(navigate("offline", "Offline recovery", { id, split, inspectorTab: "model", focus: "offline-move" }));
      }
      items.push(navigate("reassign", "Reassign role...", { id, split, inspectorTab: "handoff", focus: "reassign" }));
    }
  }
  items.push(copy("copy", "Copy pane name", pane.name, "Pane name copied."));
  if (paneEditable) {
    items.push({ id: "close-separator", separator: true }, destructive("close", "Close pane...", () => closePane(client, pane, actions.confirm)));
  }
  return items;
}
