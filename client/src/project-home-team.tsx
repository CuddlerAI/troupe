import type { ControlClient } from "./control-client";
import type { Manager, Project, ProjectBoardState, Role, Snapshot, Team, TeamRole } from "./generated/contract";
import type { ModelOption } from "./model-spec";
import { TeamConfigDialog } from "./team-config-dialog";
import type { Notify } from "./toast-stack";

export interface TeamDraft {
  managerId: string;
  team: Team;
  revision: number;
  roles: TeamRole[];
  initialRoleId?: string;
  onSaved?(): void;
}

export function ProjectHomeTeam({
  client,
  draft,
  project,
  snapshot,
  controlMachineId,
  managers,
  teams,
  roleDefaultModels,
  onRoleDefaultModelChange,
  catalog,
  profiles,
  preferredMachineId,
  boardReady,
  retrying,
  saving,
  error,
  change,
  selectManager,
  clearError,
  onRetryBoard,
  close,
  saveTeam,
  onRepoProjectUpdated,
  board,
  onNotify,
}: {
  client: ControlClient;
  draft: TeamDraft;
  project: Project;
  snapshot: Snapshot;
  controlMachineId: string | null;
  managers: Manager[];
  teams: ReadonlyMap<string, Team>;
  roleDefaultModels: Record<string, string>;
  onRoleDefaultModelChange?(roleId: string, profileId: string): void;
  catalog: Role[];
  profiles: ModelOption[];
  preferredMachineId?: string;
  boardReady: boolean;
  retrying: boolean;
  saving: boolean;
  error: string | null;
  change(roles: TeamRole[]): void;
  selectManager(id: string): void;
  clearError(): void;
  onRetryBoard(): void;
  close(): void;
  saveTeam(confirmRepoConfigPaths?: boolean): Promise<boolean>;
  onRepoProjectUpdated?(project: Project, syncRoles?: boolean): Promise<void> | void;
  board?: ProjectBoardState;
  onNotify?: Notify;
}) {
  return <TeamConfigDialog
    client={client}
    initialRoleId={draft.initialRoleId}
    revision={draft.revision}
    project={project}
    snapshot={snapshot}
    controlMachineId={controlMachineId}
    managers={managers}
    selectedManagerId={draft.managerId}
    teams={teams}
    roleDefaultModels={roleDefaultModels}
    onRoleDefaultModelChange={onRoleDefaultModelChange}
    catalog={catalog}
    profiles={profiles}
    preferredMachineId={preferredMachineId}
    roles={draft.roles}
    savedRoles={draft.team.config.roles}
    boardReady={boardReady}
    retrying={retrying}
    saving={saving}
    error={error}
    onChangeRoles={change}
    onSelectManager={selectManager}
    onClearError={clearError}
    onDiscard={() => {
      if (boardReady) clearError();
      change(draft.team.config.roles);
    }}
    onRetryBoard={onRetryBoard}
    onClose={close}
    onSaved={draft.onSaved}
    onSaveTeam={saveTeam}
    onRepoProjectUpdated={onRepoProjectUpdated}
    board={board}
    onNotify={onNotify}
  />;
}
