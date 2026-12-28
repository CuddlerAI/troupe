// Generated from protocol/openrpc.json. Run make generate to update.

export type RpcApplicationError =
  | {
      code: 1002;
      message: string;
      data: CrossMachineDenied;
    }
  | {
      code: 1005;
      message: string;
      data: DeliveryRejected;
    }
  | {
      code: 1007;
      message: string;
      data: DuplicateSkillPackSource;
    }
  | {
      code: 1004;
      message: string;
      data: NameConflict;
    }
  | {
      code: 1003;
      message: string;
      data: NeedsConfirmation;
    }
  | {
      code: 1008;
      message: string;
      data: RevisionConflict;
    }
  | {
      code: 1001;
      message: string;
      data: RuleLoosened;
    }
  | {
      code: 1006;
      message: string;
      data: VariableDenied;
    };
export type MachineId = string;
export type WorktreeId = string;
export type SkillPackId = string;
export type EntityKey =
  | {
      resource: "archive";
      sessionId: SessionId;
    }
  | {
      id: ProjectId;
      resource: "project";
    }
  | {
      id: ProjectTerminalId;
      resource: "projectTerminal";
    }
  | {
      id: ManagerId;
      resource: "manager";
    }
  | {
      id: SessionId;
      resource: "session";
    }
  | {
      id: WorktreeId;
      resource: "worktree";
    }
  | {
      id: PaneId;
      resource: "pane";
    }
  | {
      id: MachineId;
      resource: "machine";
    }
  | {
      id: TeamId;
      resource: "team";
    }
  | {
      id: RoleId;
      resource: "role";
    }
  | {
      id: CliProfileId;
      resource: "cliProfile";
    }
  | {
      id: SkillPackId;
      resource: "skillPack";
    }
  | {
      id: MachineProfileId;
      resource: "machineProfile";
    }
  | {
      id: PluginId;
      resource: "plugin";
    };
export type SessionId = string;
export type ProjectId = string;
export type ProjectTerminalId = string;
export type ManagerId = string;
export type PaneId = string;
export type TeamId = string;
export type RoleId = string;
export type CliProfileId = string;
export type MachineProfileId = string;
export type PluginId = string;
export type MachineCommands =
  | {
      kind: "reusePrimary";
    }
  | {
      cleanupCommand?: string | null;
      kind: "override";
      prepareCommand?: string | null;
    };
export type ProjectCommandKind = "prepare" | "cleanup";
export type ProjectCommandStatus = "pending" | "approved" | "rejected";
export type DirectoryKind = "git" | "plain";
export type Health = "ready" | "outdated" | "missing" | "loginRequired" | "unknown" | "unsupported" | "failed";
export type RepoConfigMode = "local" | "repo";
export type RepoRoleResolutionStatus = "matched" | "bound" | "projectOnly" | "unresolved";
export type LinkStatus = "intact" | "broken" | "replaced";
export type ProjectTerminalRootKind = "project" | "worktree";
export type ApprovalStatus = "PendingApproval" | "Approved" | "Rejected";
export type WorkingMode = "L0" | "L1" | "L2";
export type WidgetMode = "kpi" | "progress" | "line" | "bar" | "table" | "heatmap";
export type CollectorFailure = "timeout" | "non_zero_exit" | "invalid_json" | "schema_mismatch" | "credential_blocked";
export type BoardChangeKind = "layout" | "branch" | "team";
export type HealthStatus = "ok" | "warn" | "error" | "neutral";
export type RepoConfigState = "missing" | "available" | "same" | "changed" | "invalid" | "unavailable";
export type ResolveRepoRoleAction = "createGlobal" | "bindExisting" | "projectOnly";
export type TemplateWidget = CustomWidget | BoardWidget;
export type TemplateConflict = "skip" | "overwrite" | "copy";
export type BranchLocation = "local" | "origin" | "both";
export type Cli = "claude" | "codex" | "agy";
export type ConversationState =
  | {
      kind: "ready";
    }
  | {
      kind: "replying";
    }
  | {
      kind: "terminalFallback";
      reason: string;
    }
  | {
      kind: "stopped";
    };
export type ShortId = string;
export type PaneState =
  | {
      activity: Activity;
      kind: "known";
    }
  | {
      kind: "unknown";
      lastKnown?: Activity | null;
      lastLines: string[];
      reason: UnknownReason;
    }
  | {
      cause: SwitchReason;
      from: CliProfileId;
      kind: "switching";
      to: CliProfileId;
    }
  | {
      kind: "closed";
    };
export type Activity =
  | {
      kind: "idle";
    }
  | {
      kind: "working";
    }
  | {
      kind: "done";
    }
  | {
      actions: RecoveryAction[];
      kind: "blocked";
      message: string;
      quotaExhausted?: QuotaExhausted | null;
      reason: BlockedReason;
    };
export type RecoveryAction =
  "openTerminal" | "retryPrepare" | "abandon" | "resume" | "nextLevel" | "relaunch" | "move" | "returnToAutomatic";
export type BlockedReason = "permission" | "question" | "auth" | "error";
export type UnknownReason = "stalled" | "startup" | "offline";
export type SwitchReason =
  | "rateLimit"
  | "crash"
  | "repeatedFailure"
  | "launchFailed"
  | "repeatedError"
  | "verificationFailed"
  | "manual"
  | "machineMove";
export type SessionPhase = "draft" | "executing" | "abandoning" | "delivered" | "archived";
export type AttachmentId = string;
export type AttachmentKind = "image" | "file";
export type TransferStage = "syncRepository" | "transferChanges" | "verifyTarget" | "startTarget" | "cleanupSource";
export type ArchiveProgress =
  | {
      status: "notStarted";
    }
  | {
      status: "running";
      step: ArchiveStep;
    }
  | {
      holders?: ArchiveHolder[];
      reason: string;
      status: "blocked";
      step: ArchiveStep;
      waitingMachineId?: MachineId | null;
    }
  | {
      pending: CleanupPending[];
      status: "completed";
    };
export type ArchiveStep =
  | "preflight"
  | "copyFiles"
  | "stopManager"
  | "readConversation"
  | "saveScreens"
  | "stopTerminals"
  | "checkDirectories"
  | "cleanup"
  | "finalize";
export type CiStatus = "running" | "failed" | "passed";
export type PullRequestState = "open" | "merged" | "closed";
export type Layout =
  | {
      kind: "leaf";
      paneId: PaneId;
    }
  | {
      direction: SplitDirection;
      first: Layout;
      kind: "split";
      ratio: number;
      second: Layout;
    };
export type SplitDirection = "horizontal" | "vertical";
export type DispatchId = string;
export type DispatchState = "assigned" | "reported" | "failed";
export type MachineAddress =
  | {
      kind: "control";
    }
  | {
      host: string;
      kind: "ssh";
    }
  | {
      clientId: string;
      kind: "desktop";
    };
export type LoginStatus = "loggedIn" | "loggedOut" | "unknown";
export type VersionStatus = "supported" | "belowBaseline" | "missing" | "unknown";
export type Connection = "online" | "offline" | "connecting";
export type MachineSetup =
  | {
      kind: "ready";
    }
  | {
      kind: "probing";
    }
  | {
      kind: "interactiveLogin";
      terminal: LoginTerminal;
    }
  | {
      kind: "confirmInstall";
      tools: ToolRequirement[];
    }
  | {
      kind: "failed";
      message: string;
    };
export type LoginTerminal =
  | {
      kind: "hc";
      terminal: Terminal;
    }
  | {
      kind: "desktopLocal";
      sshHost: string;
    }
  | {
      kind: "controlSsh";
      sshHost: string;
    };
export type Tool = "hc" | "trp";
export type HostingTool = "gh" | "glab";
export type SkillSource =
  | {
      kind: "git";
      url: string;
    }
  | {
      kind: "directory";
      path: string;
    };
export type SkillSync = "synced" | "syncedGlobal" | "usingLocal" | "outdated" | "missing" | "conflict";
export type PluginAuth =
  | {
      kind: "none";
    }
  | {
      credentialFiles: CredentialFile[];
      envNames: string[];
      kind: "pat";
    }
  | {
      kind: "oauth";
    };
export type PluginEndpoint =
  | {
      headerEnv: {
        [k: string]: string;
      };
      kind: "http";
      url: string;
    }
  | {
      args: string[];
      command: string;
      kind: "stdio";
    };
export type RoleScope =
  | {
      kind: "all";
    }
  | {
      kind: "selected";
      roleIds: RoleId[];
    };
export type InputTarget =
  | {
      kind: "manager";
      sessionId: SessionId;
    }
  | {
      kind: "pane";
      paneId: PaneId;
    };
export type Sequence = string;
export type ResumeResult = ResumeData | ResumeDownload;
export type ResumeData =
  | {
      controlMachineId?: MachineId | null;
      events: EventRecord[];
      importLinksProblem?: string | null;
      latest: Sequence;
      mode: "delta";
    }
  | {
      controlMachineId?: MachineId | null;
      importLinksProblem?: string | null;
      latest: Sequence;
      mode: "snapshot";
      snapshot: Snapshot;
    };
export type Event =
  | {
      kind: "projectBoardChanged";
      projectId: ProjectId;
      revision: number;
    }
  | {
      kind: "projectCollectorApprovalChanged";
      projectId: ProjectId;
      widgetId: string;
    }
  | {
      kind: "projectWidgetSnapshotChanged";
      projectId: ProjectId;
      widgetId: string;
    }
  | {
      kind: "boardChanged";
      rev: Sequence;
      sessionId: SessionId;
      summary: BoardSummary;
    }
  | {
      kind: "unrecognizedTerminalsChanged";
      terminals: UnknownTerminal[];
    }
  | {
      imports: SkillPackImport[];
      kind: "skillPackImportsChanged";
    }
  | {
      change: Change;
      kind: "domainChanged";
    }
  | {
      kind: "paneStateChanged";
      paneId: PaneId;
      state: PaneState;
    }
  | {
      entry: ConversationEntry;
      kind: "conversationAppended";
    }
  | {
      beforeEntryId: string;
      kind: "conversationRewound";
      sessionId: SessionId;
    }
  | {
      kind: "notification";
      message: string;
      paneId?: PaneId | null;
      reason: NoticeReason;
      sessionId?: SessionId | null;
    }
  | {
      kind: "machineConnection";
      machineId: MachineId;
      status: Connection;
    }
  | {
      kind: "importLinksProblemChanged";
      problem: string | null;
    }
  | {
      controlMachineId?: MachineId | null;
      kind: "controlMachineChanged";
    };
export type BoardEventKind =
  | "itemCreated"
  | "itemUpdated"
  | "itemLinked"
  | "itemClosed"
  | "worktreeStarted"
  | "dispatchPending"
  | "dispatched"
  | "dispatchUncertain"
  | "blocked"
  | "unblocked"
  | "answerSent"
  | "answerUncertain"
  | "handoffStarted"
  | "handoffCompleted"
  | "handoffFailed"
  | "reported"
  | "reviewAccepted"
  | "reportAccepted"
  | "reviewApproved"
  | "reviewChangesRequested"
  | "reworkRequested"
  | "prUpdated"
  | "delivered"
  | "archived"
  | "abandoned";
export type SkillPackImportStage = "fetching" | "scanning" | "failed";
export type Change =
  | {
      entity: Entity;
      operation: "upsert";
    }
  | {
      key: EntityKey;
      operation: "delete";
    };
export type Entity =
  | {
      resource: "archive";
      value: ArchiveRecord;
    }
  | {
      resource: "project";
      value: Project;
    }
  | {
      resource: "projectTerminal";
      value: ProjectTerminal;
    }
  | {
      resource: "manager";
      value: Manager;
    }
  | {
      resource: "session";
      value: Session;
    }
  | {
      resource: "worktree";
      value: Worktree;
    }
  | {
      resource: "pane";
      value: Pane;
    }
  | {
      resource: "machine";
      value: Machine;
    }
  | {
      resource: "team";
      value: Team;
    }
  | {
      resource: "role";
      value: Role;
    }
  | {
      resource: "cliProfile";
      value: CliProfile;
    }
  | {
      resource: "skillPack";
      value: SkillPack;
    }
  | {
      resource: "machineProfile";
      value: MachineProfile;
    }
  | {
      resource: "plugin";
      value: Plugin;
    };
export type BoardRoleState = "idle" | "working" | "done" | "blocked" | "unknown" | "switching" | "closed";
export type DeliveryPrState = "open" | "merged" | "closed" | "unknown";
export type ArchiveOutcome = "merged" | "conclusionsOnly" | "abandoned" | "unknown";
export type ArchiveVerification = "verified" | "unverified" | "legacy";
export type ReviewVerdictKind = "approved" | "changesRequested" | "unknown";
export type ConversationContent =
  | {
      attachments?: ConversationAttachment[];
      kind: "user";
      quote?: ConversationQuote | null;
      text: string;
    }
  | {
      kind: "manager";
      options: string[];
      text: string;
    }
  | {
      kind: "hcNotice";
      text: string;
    }
  | {
      fileIds: string[];
      kind: "roleReport";
      paneId: PaneId;
      text: string;
    }
  | {
      kind: "forwarded";
      text: string;
    }
  | {
      kind: "worktreeStarted";
      worktreeId: WorktreeId;
    }
  | {
      background?: boolean;
      command: string;
      failed?: boolean;
      finishedAt?: string | null;
      head: string;
      interrupted?: boolean;
      kind: "command";
      notExecuted?: boolean;
      omittedBytes: number;
      running?: boolean;
      startedAt?: string | null;
      stepId: string;
      tail?: string | null;
      target?: string | null;
      toolKind?: ToolKind | null;
      toolName?: string | null;
      truncated: boolean;
    }
  | {
      kind: "thought";
      stepId: string;
      text: string;
    }
  | {
      kind: "progress";
      stepId: string;
      text: string;
    }
  | {
      kind: "subagent";
      stepId: string;
      text: string;
    }
  | {
      durationMs?: number | null;
      head: string;
      kind: "subagentResult";
      omittedBytes: number;
      stepId: string;
      tail?: string | null;
      truncated: boolean;
    }
  | {
      kind: "divider";
      reason: Divider;
    }
  | {
      action: PromptAction;
      kind: "prompt";
      options: string[];
      promptKind: PromptKind;
      text: string;
    }
  | {
      kind: "skillsUnavailable";
      paneId: PaneId;
      roleId: RoleId;
      skills: UnavailableSkill[];
    }
  | {
      kind: "managerAnswered";
      option: string;
      paneId: PaneId;
      prompt: string;
    }
  | {
      kind: "unrecognized";
      message: string;
    };
export type ToolKind = "read" | "edit" | "search" | "command" | "web" | "subagent" | "plan" | "mcp" | "other";
export type Divider = "handoff" | "compaction" | "reconnect" | "newSession";
export type PromptAction =
  | {
      kind: "openTerminal";
      terminal: Terminal;
    }
  | {
      kind: "sendText";
    };
export type PromptKind = "question" | "permission";
export type SkillUnavailableReason = "packDeleted" | "notInPack" | "disabled" | "notOnMachine";
export type NoticeReason =
  | {
      kind: "blocked";
    }
  | {
      kind: "exit";
    }
  | {
      kind: "stalled";
    }
  | {
      kind: "turnCompleted";
    }
  | {
      kind: "interrupted";
    }
  | {
      kind: "handoff";
    }
  | {
      cause: SwitchReason;
      from: CliProfileId;
      kind: "levelChanged";
      target: InputTarget;
      to: CliProfileId;
    }
  | {
      kind: "archive";
    }
  | {
      kind: "error";
    };
export type ResumeDownload = {
  cursor: string;
  latest: Sequence;
  mode: "paged";
};
export type BoardLinkKind = "ticket" | "pr" | "report" | "doc";
export type BoardItemState = "planned" | "inProgress" | "blocked" | "done";
export type BoardRead =
  | {
      mode: "summary";
      sessionId: SessionId;
    }
  | {
      limit?: number | null;
      mode: "current";
      sessionId: SessionId;
    }
  | {
      afterRev?: Sequence | null;
      cursor?: string | null;
      itemId?: string | null;
      limit?: number | null;
      mode: "events";
      sessionId: SessionId;
      throughRev?: Sequence | null;
    };
export type BoardReadResult =
  | {
      mode: "summary";
      rev: Sequence;
      summary: BoardSummary;
    }
  | {
      archiveSummary?: BoardArchiveSummary | null;
      baselineRev: Sequence1;
      events: BoardEvent[];
      eventsPruned: boolean;
      items: BoardItem[];
      mode: "current";
      /**
       * Use events mode with this cursor to read the preceding history in ascending order.
       */
      nextCursor: string | null;
      rev: Sequence;
      summary: BoardSummary;
    }
  | {
      events: BoardEvent[];
      eventsPruned: boolean;
      mode: "events";
      nextCursor: string | null;
      throughRev: Sequence;
    }
  | {
      cursor: string;
      mode: "paged";
    };
/**
 * Replay retained events strictly after this baseline. Equal to rev once pruned.
 */
export type Sequence1 = string;
export type BoardBinding =
  | {
      kind: "exact";
    }
  | {
      candidates: DispatchId[];
      kind: "ambiguous";
    };
export type BoardReferenceKind = "textSummary" | "artifactRef" | "conversationEntry" | "ticket" | "pr" | "commitSha";
export type ConversationReadResult = ConversationPage | ConversationDownload;
export type ConversationDownload = {
  cursor: string;
  mode: "paged";
};
export type SkillSuggestionSource = "pack" | "user" | "project";
export type FileSuggestionKind = "file" | "directory";
export type ExplorerRootKind = "project" | "agent" | "session";
export type ExplorerEntryKind = "directory" | "file" | "symlink";
export type ExplorerSearchMode = "names" | "contents";
export type ExplorerResolvedPath =
  | {
      displayPath: string;
      machineId?: MachineId | null;
      path: string;
      rootId: string;
      status: "file";
    }
  | {
      displayPath: string;
      machineId?: MachineId | null;
      path: string;
      rootId: string;
      status: "directory";
    }
  | {
      fileId: string;
      path: string;
      sizeBytes: number;
      status: "archiveFile";
    }
  | {
      path: string;
      reason: string;
      status: "archivedUnavailable";
    }
  | {
      displayPath: string;
      machineId?: MachineId | null;
      path: string;
      rootId: string;
      status: "offline";
    }
  | {
      displayPath: string;
      path: string;
      rootId?: string | null;
      status: "missing";
    }
  | {
      path: string;
      status: "outsideRoots";
    };
export type ConversationSendMode = "auto" | "queue" | "steer";
export type ReviewDecision = "approved" | "changesRequested";
export type SeenTarget =
  | {
      kind: "pane";
      paneId: PaneId;
    }
  | {
      kind: "worktree";
      worktreeId: WorktreeId;
    };
export type TerminalDecision = "keep" | "end";
export type EffectiveSkillDeliveryMode =
  "addDirCopy" | "promptIndex" | "nativeGlobal" | "nativeProject" | "onDemandCli";
export type EffectiveSkillResolution =
  "active" | "activeUserWins" | "renamedToTroupePrefix" | "overridesUser" | "coexistsWithUser" | "outdated" | "missing";
export type EffectiveSkillSource = "pack" | "user" | "project" | "builtInGuide";
export type SkillConflictDiffKind = "identical" | "changed" | "missingLocal" | "unreadable";
export type SkillConflictDiffLineKind = "meta" | "context" | "add" | "del";
export type SkillConflictPathKind = "dir" | "file" | "symlink";
export type SkillConflictResolution = "syncGlobal" | "troupeOnly" | "keepLocal" | "removeFromProfile";
export type ImportTarget =
  | {
      kind: "role";
      name: string;
    }
  | {
      kind: "projectRules";
      projectId: ProjectId;
    };
export type ImportMode = "copy" | "link";

export interface ClientContract {
  applicationError: RpcApplicationError;
  methods: RpcMethods;
  notifications: RpcNotifications;
}
export interface CrossMachineDenied {
  machineId: MachineId;
  reason: string;
}
export interface DeliveryRejected {
  files: string[];
  reason: string;
  worktreeId: WorktreeId;
}
export interface DuplicateSkillPackSource {
  canonicalSource: string;
  existingImportId?: string | null;
  existingPackId?: SkillPackId | null;
}
export interface NameConflict {
  names: string[];
}
export interface NeedsConfirmation {
  reason: string;
  target: EntityKey;
}
export interface RevisionConflict {
  currentRevision: number;
}
export interface RuleLoosened {
  rule: string;
}
export interface VariableDenied {
  reason: string;
  variable: string;
}
export interface RpcMethods {
  "project.create": {
    params: {
      input: NewProject;
    };
    result: Project;
  };
  "project.get": {
    params: {
      input: ByIdFor_ProjectId;
    };
    result: Project;
  };
  "project.list": {
    params: {
      input: Empty;
    };
    result: Project[];
  };
  "project.update": {
    params: {
      input: RepoConfigUpdateFor_ProjectIdAnd_ProjectConfig;
    };
    result: Project;
  };
  "project.delete": {
    params: {
      input: ByIdFor_ProjectId;
    };
    result: null;
  };
  "projectTerminal.roots": {
    params: {
      input: ProjectTerminalRootsParams;
    };
    result: ProjectTerminalRoots;
  };
  "projectTerminal.create": {
    params: {
      input: CreateProjectTerminal;
    };
    result: ProjectTerminal;
  };
  "projectTerminal.restart": {
    params: {
      input: RestartProjectTerminal;
    };
    result: ProjectTerminal;
  };
  "projectTerminal.close": {
    params: {
      input: ByIdFor_ProjectTerminalId;
    };
    result: null;
  };
  "project.close": {
    params: {
      input: ByIdFor_ProjectId;
    };
    result: Project;
  };
  "project.reopen": {
    params: {
      input: ByIdFor_ProjectId;
    };
    result: Project;
  };
  "projectBoard.get": {
    params: {
      input: ProjectBoardGet;
    };
    result: ProjectBoardState;
  };
  "projectBoard.close": {
    params: {
      input: ProjectBoardClose;
    };
    result: null;
  };
  "projectBoard.refresh": {
    params: {
      input: ProjectBoardRefresh;
    };
    result: null;
  };
  "project.decideCommandApproval": {
    params: {
      input: DecideCommandApproval;
    };
    result: Project;
  };
  "project.reloadRepoConfig": {
    params: {
      input: ReloadRepoConfig;
    };
    result: Project;
  };
  "project.repoConfigStatus": {
    params: {
      input: RepoConfigTarget;
    };
    result: RepoConfigStatus;
  };
  "project.attachRepoConfig": {
    params: {
      input: RepoConfigTarget;
    };
    result: Project;
  };
  "project.detachRepoConfig": {
    params: {
      input: RepoConfigTarget;
    };
    result: Project;
  };
  "project.initRepoConfig": {
    params: {
      input: InitRepoConfig;
    };
    result: Project;
  };
  "project.resolveRepoRole": {
    params: {
      input: ResolveRepoRole;
    };
    result: Project;
  };
  "project.updateIntegrationBranch": {
    params: {
      input: UpdateIntegrationBranch;
    };
    result: ProjectBoardState;
  };
  "project.updateTeam": {
    params: {
      input: UpdateProjectTeam;
    };
    result: ProjectBoardState;
  };
  "projectBoard.exportTemplate": {
    params: {
      input: ExportBoardTemplate;
    };
    result: BoardTemplate;
  };
  "projectBoard.importTemplate": {
    params: {
      input: ImportBoardTemplate;
    };
    result: ProjectBoardState;
  };
  "projectBoard.setLayout": {
    params: {
      input: SetBoardLayout;
    };
    result: ProjectBoardState;
  };
  "projectBoard.upsertWidget": {
    params: {
      input: UpsertWidget;
    };
    result: ProjectBoardState;
  };
  "projectBoard.deleteWidget": {
    params: {
      input: DeleteWidget;
    };
    result: ProjectBoardState;
  };
  "projectBoard.decideApproval": {
    params: {
      input: DecideApproval;
    };
    result: ProjectBoardState;
  };
  "projectBoard.refreshWidget": {
    params: {
      input: RefreshWidget;
    };
    result: null;
  };
  "projectBoard.setPinned": {
    params: {
      input: SetWidgetPinned;
    };
    result: ProjectBoardState;
  };
  "projectBoard.undo": {
    params: {
      input: ProjectBoardUndo;
    };
    result: ProjectBoardState;
  };
  "project.probeDirectory": {
    params: {
      input: ProbeDirectoryParams;
    };
    result: DirectoryProbeResult;
  };
  "project.listBranches": {
    params: {
      input: ListBranchesParams;
    };
    result: BranchListResult;
  };
  "project.createBranch": {
    params: {
      input: CreateBranchParams;
    };
    result: BranchWriteResult;
  };
  "project.pushBranch": {
    params: {
      input: PushBranchParams;
    };
    result: BranchWriteResult;
  };
  "project.listDirectories": {
    params: {
      input: ListDirectoriesParams;
    };
    result: DirectoryListResult;
  };
  "project.createDirectory": {
    params: {
      input: CreateDirectoryParams;
    };
    result: DirectoryEntry;
  };
  "manager.create": {
    params: {
      input: NewManager;
    };
    result: Manager;
  };
  "manager.get": {
    params: {
      input: ByIdFor_ManagerId;
    };
    result: Manager;
  };
  "manager.list": {
    params: {
      input: Empty;
    };
    result: Manager[];
  };
  "manager.update": {
    params: {
      input: RepoConfigUpdateFor_ManagerIdAnd_ManagerConfig;
    };
    result: Manager;
  };
  "manager.delete": {
    params: {
      input: ByIdFor_ManagerId;
    };
    result: null;
  };
  "session.create": {
    params: {
      input: NewSession;
    };
    result: Session;
  };
  "session.get": {
    params: {
      input: ByIdFor_SessionId;
    };
    result: Session;
  };
  "session.list": {
    params: {
      input: Empty;
    };
    result: Session[];
  };
  "session.update": {
    params: {
      input: UpdateFor_SessionIdAnd_EditSession;
    };
    result: Session;
  };
  "session.delete": {
    params: {
      input: ByIdFor_SessionId;
    };
    result: null;
  };
  "worktree.create": {
    params: {
      input: NewWorktree;
    };
    result: Worktree;
  };
  "worktree.get": {
    params: {
      input: ByIdFor_WorktreeId;
    };
    result: Worktree;
  };
  "worktree.list": {
    params: {
      input: Empty;
    };
    result: Worktree[];
  };
  "worktree.update": {
    params: {
      input: UpdateFor_WorktreeIdAnd_EditWorktree;
    };
    result: Worktree;
  };
  "worktree.delete": {
    params: {
      input: ByIdFor_WorktreeId;
    };
    result: null;
  };
  "pane.create": {
    params: {
      input: NewPane;
    };
    result: Pane;
  };
  "pane.get": {
    params: {
      input: ByIdFor_PaneId;
    };
    result: Pane;
  };
  "pane.list": {
    params: {
      input: Empty;
    };
    result: Pane[];
  };
  "pane.update": {
    params: {
      input: UpdateFor_PaneIdAnd_EditPane;
    };
    result: Pane;
  };
  "pane.delete": {
    params: {
      input: ClosePane;
    };
    result: null;
  };
  "machine.create": {
    params: {
      input: NewMachine;
    };
    result: Machine;
  };
  "machine.get": {
    params: {
      input: ByIdFor_MachineId;
    };
    result: Machine;
  };
  "machine.list": {
    params: {
      input: Empty;
    };
    result: Machine[];
  };
  "machine.listSshConfig": {
    params: {
      input: Empty;
    };
    result: SshConfigHost[];
  };
  "machine.testModel": {
    params: {
      input: TestModelParams;
    };
    result: TestModelResult;
  };
  "machine.update": {
    params: {
      input: UpdateFor_MachineIdAnd_MachineConfig;
    };
    result: Machine;
  };
  "machine.delete": {
    params: {
      input: RemoveRegistrationFor_MachineId;
    };
    result: MachineDeleteResult;
  };
  "team.create": {
    params: {
      input: NewTeam;
    };
    result: Team;
  };
  "team.get": {
    params: {
      input: ByIdFor_TeamId;
    };
    result: Team;
  };
  "team.list": {
    params: {
      input: Empty;
    };
    result: Team[];
  };
  "team.update": {
    params: {
      input: RepoConfigUpdateFor_TeamIdAnd_TeamConfig;
    };
    result: Team;
  };
  "team.delete": {
    params: {
      input: ByIdFor_TeamId;
    };
    result: null;
  };
  "role.create": {
    params: {
      input: RoleConfig;
    };
    result: Role;
  };
  "role.get": {
    params: {
      input: ByIdFor_RoleId;
    };
    result: Role;
  };
  "role.list": {
    params: {
      input: Empty;
    };
    result: Role[];
  };
  "role.update": {
    params: {
      input: UpdateFor_RoleIdAnd_RoleConfig;
    };
    result: Role;
  };
  "role.delete": {
    params: {
      input: ByIdFor_RoleId;
    };
    result: null;
  };
  "cliProfile.create": {
    params: {
      input: CliProfileConfig;
    };
    result: CliProfile;
  };
  "cliProfile.get": {
    params: {
      input: ByIdFor_CliProfileId;
    };
    result: CliProfile;
  };
  "cliProfile.list": {
    params: {
      input: Empty;
    };
    result: CliProfile[];
  };
  "cliProfile.update": {
    params: {
      input: UpdateFor_CliProfileIdAnd_CliProfileConfig;
    };
    result: CliProfile;
  };
  "cliProfile.delete": {
    params: {
      input: ByIdFor_CliProfileId;
    };
    result: null;
  };
  "skillPack.create": {
    params: {
      input: SkillPackConfig;
    };
    result: SkillPack;
  };
  "skillPack.get": {
    params: {
      input: ByIdFor_SkillPackId;
    };
    result: SkillPack;
  };
  "skillPack.list": {
    params: {
      input: Empty;
    };
    result: SkillPack[];
  };
  "skillPack.update": {
    params: {
      input: UpdateFor_SkillPackIdAnd_SkillPackConfig;
    };
    result: SkillPack;
  };
  "skillPack.delete": {
    params: {
      input: ByIdFor_SkillPackId;
    };
    result: null;
  };
  "machineProfile.create": {
    params: {
      input: MachineProfileConfig;
    };
    result: MachineProfile;
  };
  "machineProfile.get": {
    params: {
      input: ByIdFor_MachineProfileId;
    };
    result: MachineProfile;
  };
  "machineProfile.list": {
    params: {
      input: Empty;
    };
    result: MachineProfile[];
  };
  "machineProfile.update": {
    params: {
      input: UpdateFor_MachineProfileIdAnd_MachineProfileConfig;
    };
    result: MachineProfile;
  };
  "machineProfile.delete": {
    params: {
      input: ByIdFor_MachineProfileId;
    };
    result: null;
  };
  "plugin.create": {
    params: {
      input: PluginConfig;
    };
    result: Plugin;
  };
  "plugin.get": {
    params: {
      input: ByIdFor_PluginId;
    };
    result: Plugin;
  };
  "plugin.list": {
    params: {
      input: Empty;
    };
    result: Plugin[];
  };
  "plugin.update": {
    params: {
      input: UpdateFor_PluginIdAnd_PluginConfig;
    };
    result: Plugin;
  };
  "plugin.delete": {
    params: {
      input: RemoveRegistrationFor_PluginId;
    };
    result: null;
  };
  "control.info": {
    params: {
      input: Empty;
    };
    result: ControlInfo;
  };
  "control.announceUpgrade": {
    params: {
      input: AnnounceUpgrade;
    };
    result: null;
  };
  "client.hello": {
    params: {
      input: ClientHello;
    };
    result: null;
  };
  "cliProfile.switch": {
    params: {
      input: SwitchProfile;
    };
    result: null;
  };
  "session.nextLevel": {
    params: {
      input: ByIdFor_SessionId;
    };
    result: Session;
  };
  "session.resumeAutomatic": {
    params: {
      input: ByIdFor_SessionId;
    };
    result: Session;
  };
  "pane.changeRole": {
    params: {
      input: ChangeRole;
    };
    result: ChangedRole;
  };
  "events.resume": {
    params: {
      input: Resume;
    };
    result: ResumeResult;
  };
  "events.resumePage": {
    params: {
      input: ResumeCursor;
    };
    result: ResumePage;
  };
  "board.linkItem": {
    params: {
      input: LinkItem;
    };
    result: BoardItem;
  };
  "board.unlinkItem": {
    params: {
      input: UnlinkItem;
    };
    result: BoardItem;
  };
  "board.read": {
    params: {
      input: BoardRead;
    };
    result: BoardReadResult;
  };
  "board.readChunk": {
    params: {
      input: ResumeCursor;
    };
    result: ResumePage;
  };
  "conversation.read": {
    params: {
      input: ConversationRead;
    };
    result: ConversationReadResult;
  };
  "conversation.readChunk": {
    params: {
      input: ResumeCursor;
    };
    result: ResumePage;
  };
  "conversation.beginAttachment": {
    params: {
      input: BeginAttachment;
    };
    result: BeginAttachmentResult;
  };
  "conversation.appendAttachment": {
    params: {
      input: AppendAttachment;
    };
    result: AppendAttachmentResult;
  };
  "conversation.finishAttachment": {
    params: {
      input: ByAttachment;
    };
    result: ConversationAttachment;
  };
  "conversation.deleteAttachment": {
    params: {
      input: ByAttachment;
    };
    result: null;
  };
  "conversation.readAttachment": {
    params: {
      input: ReadAttachment;
    };
    result: FileChunk;
  };
  "conversation.interrupt": {
    params: {
      input: ConversationSession;
    };
    result: null;
  };
  "conversation.suggestions": {
    params: {
      input: ConversationSession;
    };
    result: ConversationSuggestions;
  };
  "conversation.searchFiles": {
    params: {
      input: ConversationSearchFiles;
    };
    result: ConversationFiles;
  };
  "explorer.roots": {
    params: {
      input: ExplorerSession;
    };
    result: ExplorerRoots;
  };
  "explorer.list": {
    params: {
      input: ExplorerList;
    };
    result: ExplorerListResult;
  };
  "explorer.search": {
    params: {
      input: ExplorerSearch;
    };
    result: ExplorerSearchResult;
  };
  "explorer.readFile": {
    params: {
      input: ExplorerReadFile;
    };
    result: ExplorerFileContent;
  };
  "explorer.resolvePath": {
    params: {
      input: ExplorerResolvePath;
    };
    result: ExplorerResolvedPath;
  };
  "conversation.queueUpdate": {
    params: {
      input: ConversationQueueUpdate;
    };
    result: null;
  };
  "conversation.queueDelete": {
    params: {
      input: ConversationQueueDelete;
    };
    result: null;
  };
  "conversation.queueReorder": {
    params: {
      input: ConversationQueueReorder;
    };
    result: null;
  };
  "conversation.queueSteer": {
    params: {
      input: ConversationQueueSteer;
    };
    result: null;
  };
  "conversation.queueResume": {
    params: {
      input: ConversationSession;
    };
    result: null;
  };
  "conversation.send": {
    params: {
      input: ConversationSend;
    };
    result: null;
  };
  "conversation.editAndResend": {
    params: {
      input: ConversationEditAndResend;
    };
    result: ConversationEntry;
  };
  "session.resume": {
    params: {
      input: ByIdFor_SessionId;
    };
    result: Session;
  };
  "session.relaunch": {
    params: {
      input: ByIdFor_SessionId;
    };
    result: Session;
  };
  "session.archive": {
    params: {
      input: ByIdFor_SessionId;
    };
    result: Session;
  };
  "worktree.archive": {
    params: {
      input: ArchiveRequest;
    };
    result: Worktree;
  };
  "worktree.abandon": {
    params: {
      input: ArchiveRequest;
    };
    result: Worktree;
  };
  "worktree.withdraw": {
    params: {
      input: ByIdFor_WorktreeId;
    };
    result: Worktree;
  };
  "worktree.retryPrepare": {
    params: {
      input: ByIdFor_WorktreeId;
    };
    result: Worktree;
  };
  "worktree.deliver": {
    params: {
      input: Deliver;
    };
    result: Worktree;
  };
  "pane.close": {
    params: {
      input: ClosePane;
    };
    result: null;
  };
  "pane.move": {
    params: {
      input: MovePane;
    };
    result: Pane;
  };
  "pane.resume": {
    params: {
      input: ByIdFor_PaneId;
    };
    result: Pane;
  };
  "pane.nextLevel": {
    params: {
      input: ByIdFor_PaneId;
    };
    result: Pane;
  };
  "pane.relaunch": {
    params: {
      input: ByIdFor_PaneId;
    };
    result: Pane;
  };
  "pane.resumeAutomatic": {
    params: {
      input: ByIdFor_PaneId;
    };
    result: Pane;
  };
  "agent.prompt": {
    params: {
      input: PromptAgent;
    };
    result: DispatchId;
  };
  "agent.report": {
    params: {
      input: Report;
    };
    result: null;
  };
  "pane.ok": {
    params: {
      input: ConfirmDispatch;
    };
    result: null;
  };
  "delivery.register": {
    params: {
      input: RegisterDelivery;
    };
    result: null;
  };
  "delivery.supersede": {
    params: {
      input: SupersedeDelivery;
    };
    result: null;
  };
  "pane.fail": {
    params: {
      input: FailDispatch;
    };
    result: null;
  };
  "pane.answer": {
    params: {
      input: AnswerPane;
    };
    result: null;
  };
  "session.wait": {
    params: {
      input: Wait;
    };
    result: EventRecord[];
  };
  "client.keypress": {
    params: {
      input: Keypress;
    };
    result: null;
  };
  "client.seen": {
    params: {
      input: Seen;
    };
    result: null;
  };
  "team.resolveRole": {
    params: {
      input: ResolveTeamRole;
    };
    result: string;
  };
  "machine.install": {
    params: {
      input: Install;
    };
    result: Machine;
  };
  "machine.check": {
    params: {
      input: ByIdFor_MachineId;
    };
    result: Machine;
  };
  "machine.checkHosting": {
    params: {
      input: CheckHostingLogin;
    };
    result: HostingLogin[];
  };
  "project.checkHosting": {
    params: {
      input: ByIdFor_ProjectId;
    };
    result: Project;
  };
  "terminal.unrecognized": {
    params: {
      input: Empty;
    };
    result: UnknownTerminal[];
  };
  "terminal.resolve": {
    params: {
      input: ResolveTerminal;
    };
    result: null;
  };
  "machine.syncSkills": {
    params: {
      input: SyncSkills;
    };
    result: Machine;
  };
  "skillPack.preview": {
    params: {
      input: SkillSource;
    };
    result: SkillPackPreview;
  };
  "skillPack.previewUpdate": {
    params: {
      input: PreviewPackUpdate;
    };
    result: SkillPackUpdatePreview;
  };
  "skillPack.pin": {
    params: {
      input: PinPack;
    };
    result: SkillPack;
  };
  "skillPack.startImport": {
    params: {
      input: StartSkillPackImport;
    };
    result: SkillPackImport;
  };
  "skillPack.cancelImport": {
    params: {
      input: CancelSkillPackImport;
    };
    result: null;
  };
  "skillPack.checkUpdates": {
    params: {
      input: CheckPackUpdates;
    };
    result: SkillPack;
  };
  "skills.effective": {
    params: {
      input: EffectiveSkillsParams;
    };
    result: EffectiveSkillsResult;
  };
  "skillConflict.inspect": {
    params: {
      input: InspectSkillConflicts;
    };
    result: SkillConflictInspectResult;
  };
  "skillConflict.resolve": {
    params: {
      input: ResolveSkillConflicts;
    };
    result: SkillConflictResolveResult;
  };
  "skillConflict.restoreBackup": {
    params: {
      input: RestoreSkillConflictBackup;
    };
    result: SkillConflictRestoreResult;
  };
  "plugin.check": {
    params: {
      input: AccessPlugin;
    };
    result: PluginCheck;
  };
  "plugin.login": {
    params: {
      input: AccessPlugin;
    };
    result: Terminal;
  };
  "plugin.closeLogin": {
    params: {
      input: AccessPlugin;
    };
    result: null;
  };
  "config.previewImport": {
    params: {
      input: ImportSource;
    };
    result: ImportCandidate[];
  };
  "config.import": {
    params: {
      input: ApplyImport;
    };
    result: EntityKey;
  };
  "archive.get": {
    params: {
      input: ByIdFor_SessionId;
    };
    result: ArchiveRecord;
  };
  "archive.readFile": {
    params: {
      input: ArchiveFileRead;
    };
    result: FileChunk;
  };
  "worktree.deleteLeftover": {
    params: {
      input: DeleteLeftover;
    };
    result: null;
  };
  "archive.deleteLeftover": {
    params: {
      input: DeleteLeftover;
    };
    result: null;
  };
}
export interface NewProject {
  cleanupCommand?: string | null;
  hostingUrl?: string;
  integrationBranch?: string;
  machineCommands?: {
    [k: string]: MachineCommands;
  };
  name: string;
  prepareCommand?: string | null;
  primaryMachineId: MachineId;
  repositories: RepoLocation[];
  repository?: string;
  rules?: string;
  trackerUrl?: string | null;
  useRepoConfig?: boolean;
  worktreeRoot?: string;
}
export interface RepoLocation {
  machineId: MachineId;
  path: string;
}
export interface Project {
  closed?: boolean;
  commandApprovals?: ProjectCommandApproval[];
  config: ProjectConfig;
  directoryKind?: DirectoryKind | null;
  hostingAccess: Health;
  id: ProjectId;
  repoConfigBranchMismatch?: boolean;
  repoConfigFingerprint?: string | null;
  repoConfigMode?: RepoConfigMode;
  repoConfigWarnings?: string[];
  repoRoles?: RepoRoleStatus[];
  rulesLink?: ImportLink | null;
}
export interface ProjectCommandApproval {
  commandPreview: string;
  fingerprint: string;
  kind: ProjectCommandKind;
  status: ProjectCommandStatus;
  updatedAt: string;
}
export interface ProjectConfig {
  cleanupCommand?: string | null;
  hostingUrl?: string;
  integrationBranch?: string;
  machineCommands?: {
    [k: string]: MachineCommands;
  };
  name: string;
  prepareCommand?: string | null;
  primaryMachineId: MachineId;
  repositories: RepoLocation[];
  repository?: string;
  rules?: string;
  trackerUrl?: string | null;
  worktreeRoot?: string;
}
export interface RepoRoleStatus {
  name?: string | null;
  role: string;
  roleId?: RoleId | null;
  status: RepoRoleResolutionStatus;
  writesCode: boolean;
}
export interface ImportLink {
  originalPath: string;
  status: LinkStatus;
}
export interface ByIdFor_ProjectId {
  id: ProjectId;
}
export interface Empty {}
export interface RepoConfigUpdateFor_ProjectIdAnd_ProjectConfig {
  config: ProjectConfig;
  confirmRepoConfigPaths?: boolean;
  expectedRepoConfigFingerprint?: string | null;
  id: ProjectId;
}
export interface ProjectTerminalRootsParams {
  projectId: ProjectId;
  sessionId?: SessionId | null;
}
export interface ProjectTerminalRoots {
  defaultRootId?: string | null;
  roots: ProjectTerminalRoot[];
}
export interface ProjectTerminalRoot {
  available: boolean;
  branch?: string | null;
  id: string;
  kind: ProjectTerminalRootKind;
  label: string;
  machineId: MachineId;
  path: string;
}
export interface CreateProjectTerminal {
  name?: string | null;
  projectId: ProjectId;
  rootId?: string | null;
  sessionId?: SessionId | null;
}
export interface ProjectTerminal {
  branch?: string | null;
  createdAt: string;
  cwd: string;
  id: ProjectTerminalId;
  machineId: MachineId;
  name: string;
  projectId: ProjectId;
  rootId?: string | null;
  terminal?: Terminal | null;
}
export interface Terminal {
  hcTerminalId: string;
  machineId: MachineId;
}
export interface RestartProjectTerminal {
  id: ProjectTerminalId;
  rootId?: string | null;
  sessionId?: SessionId | null;
}
export interface ByIdFor_ProjectTerminalId {
  id: ProjectTerminalId;
}
export interface ProjectBoardGet {
  observeOnly?: boolean;
  projectId: ProjectId;
}
export interface ProjectBoardState {
  approvals: CollectorApproval[];
  customWidgets: CustomWidget[];
  diagnostics: {
    [k: string]: CollectorDiagnostic;
  };
  history?: BoardHistoryEntry[];
  integrationBranch: string;
  layout: BoardPlacement[];
  managers: Manager[];
  projectId: ProjectId;
  revision: number;
  snapshots: {
    [k: string]: WidgetPayload;
  };
  teams: Team[];
  undoDepth: number;
  widgets: BoardWidget[];
}
export interface CollectorApproval {
  commandPreview: string;
  fingerprint: string;
  relatedSessionIds?: SessionId[];
  sessionId?: SessionId | null;
  status: ApprovalStatus;
  widgetId: string;
}
export interface CustomWidget {
  collector: CollectorSpec;
  id: string;
  modes: WidgetMode[];
  title: string;
}
export interface CollectorSpec {
  args?: string[];
  command: string;
  envAllowlist?: string[];
  workingMode: WorkingMode;
}
export interface CollectorDiagnostic {
  exitCode?: number | null;
  kind: CollectorFailure;
  missingFields: string[];
  stderrTail: string;
  truncated: boolean;
}
export interface BoardHistoryEntry {
  createdAt?: number | null;
  kind: BoardChangeKind;
  label: string;
  revision: number;
}
export interface BoardPlacement {
  h: number;
  mode: WidgetMode;
  w: number;
  widgetId: string;
  x: number;
  y: number;
}
export interface Manager {
  config: ManagerConfig;
  id: ManagerId;
  projectId: ProjectId;
}
export interface ManagerConfig {
  /**
   * @minItems 1
   * @maxItems 5
   */
  cliOrder: [CliProfileId, ...CliProfileId[]];
  defaultTeamId: TeamId;
  handbook: string;
  name: string;
  scope: string;
}
export interface WidgetPayload {
  badge?: string | null;
  heatmap?: WidgetHeatmap | null;
  kpi?: WidgetKpi | null;
  note?: string | null;
  progress?: WidgetProgress | null;
  series?: WidgetSeries | null;
  status: HealthStatus;
  table?: WidgetTable | null;
}
export interface WidgetHeatmap {
  cols: string[];
  rows: HeatmapRow[];
}
export interface HeatmapRow {
  name: string;
  vals: number[];
}
export interface WidgetKpi {
  headline: string;
  label?: string | null;
  secondaryHeadline?: string | null;
  secondaryLabel?: string | null;
  secondarySub?: string | null;
  sub?: string | null;
}
export interface WidgetProgress {
  items: WidgetProgressItem[];
}
export interface WidgetProgressItem {
  cur: number;
  label: string;
  max: number;
  tone?: HealthStatus | null;
}
export interface WidgetSeries {
  points: WidgetPoint[];
  stackLabel?: string | null;
  unit?: string | null;
}
export interface WidgetPoint {
  detail?: string | null;
  stack?: number | null;
  tone?: HealthStatus | null;
  x: string;
  y: number;
}
export interface WidgetTable {
  columns: string[];
  rows: string[][];
}
export interface Team {
  config: TeamConfig;
  id: TeamId;
  projectId?: ProjectId | null;
}
export interface TeamConfig {
  name: string;
  roles: TeamRole[];
}
export interface TeamRole {
  /**
   * @minItems 1
   * @maxItems 5
   */
  cliOrder: [CliProfileId, ...CliProfileId[]];
  count: number;
  overrides: string;
  roleId: RoleId;
  skills: SkillSelection[];
}
export interface SkillSelection {
  packId: SkillPackId;
  skill: string;
}
export interface BoardWidget {
  id: string;
  modes: WidgetMode[];
  title: string;
}
export interface ProjectBoardClose {
  projectId: ProjectId;
}
export interface ProjectBoardRefresh {
  projectId: ProjectId;
}
export interface DecideCommandApproval {
  approve: boolean;
  fingerprint: string;
  kind: ProjectCommandKind;
  projectId: ProjectId;
}
export interface ReloadRepoConfig {
  projectId: ProjectId;
}
export interface RepoConfigTarget {
  projectId: ProjectId;
}
export interface RepoConfigStatus {
  changedFiles: number;
  state: RepoConfigState;
}
export interface InitRepoConfig {
  confirmRepoConfigPaths?: boolean;
  projectId: ProjectId;
}
export interface ResolveRepoRole {
  action: ResolveRepoRoleAction;
  projectId: ProjectId;
  role: string;
  roleId?: RoleId | null;
}
export interface UpdateIntegrationBranch {
  expectedRevision: number;
  integrationBranch: string;
  projectId: ProjectId;
}
export interface UpdateProjectTeam {
  confirmRepoConfigPaths?: boolean | null;
  expectedRevision: number;
  managerId: ManagerId;
  projectId: ProjectId;
  roles: TeamRole[];
}
export interface ExportBoardTemplate {
  projectId: ProjectId;
  widgetId?: string | null;
}
export interface BoardTemplate {
  layout?: BoardPlacement[] | null;
  schemaVersion: number;
  widgets: TemplateWidget[];
}
export interface ImportBoardTemplate {
  confirmRepoConfigPaths?: boolean | null;
  conflictPolicy?: TemplateConflict;
  expectedRevision: number;
  projectId: ProjectId;
  template: BoardTemplate;
}
export interface SetBoardLayout {
  expectedRevision: number;
  layout: BoardPlacement[];
  projectId: ProjectId;
}
export interface UpsertWidget {
  confirmRepoConfigPaths?: boolean | null;
  expectedRevision: number;
  pin?: boolean;
  projectId: ProjectId;
  widget: CustomWidget;
}
export interface DeleteWidget {
  expectedRevision: number;
  projectId: ProjectId;
  widgetId: string;
}
export interface DecideApproval {
  approve: boolean;
  expectedRevision: number;
  fingerprint: string;
  projectId: ProjectId;
  widgetId: string;
}
export interface RefreshWidget {
  projectId: ProjectId;
  widgetId: string;
}
export interface SetWidgetPinned {
  expectedRevision: number;
  pinned: boolean;
  projectId: ProjectId;
  widgetId: string;
}
export interface ProjectBoardUndo {
  confirmRepoConfigPaths?: boolean | null;
  expectedRevision: number;
  projectId: ProjectId;
  steps?: number | null;
}
export interface ProbeDirectoryParams {
  machineId: MachineId;
  path: string;
}
export interface DirectoryProbeResult {
  branch?: string | null;
  dotTroupe?: DotTroupeSummary | null;
  exists: boolean;
  hasDotTroupe?: boolean;
  kind?: DirectoryKind | null;
}
export interface DotTroupeSummary {
  error?: string | null;
  hasDashboard: boolean;
  hasManager: boolean;
  hasRules: boolean;
  integrationBranch?: string | null;
  name?: string | null;
  pendingCommandsCount: number;
  roleCount: number;
  roles: DotTroupeRoleSummary[];
  trackerUrl?: string | null;
}
export interface DotTroupeRoleSummary {
  hasGlobalRole: boolean;
  matchedRoleId?: RoleId | null;
  name?: string | null;
  role: string;
  writesCode: boolean;
}
export interface ListBranchesParams {
  fetch?: boolean;
  machineId?: MachineId | null;
  projectId: ProjectId;
  repository?: string | null;
}
export interface BranchListResult {
  branches: ProjectBranch[];
  defaultBaseRef?: string | null;
  hasOrigin: boolean;
  syncedAt?: number | null;
}
export interface ProjectBranch {
  committedAt: number;
  headSha: string;
  location: BranchLocation;
  name: string;
}
export interface CreateBranchParams {
  baseRef: string;
  machineId?: MachineId | null;
  name: string;
  projectId: ProjectId;
  push?: boolean;
  repository?: string | null;
}
export interface BranchWriteResult {
  createdLocally: boolean;
  pushError?: string | null;
  pushed: boolean;
}
export interface PushBranchParams {
  machineId?: MachineId | null;
  name: string;
  projectId: ProjectId;
  repository?: string | null;
}
export interface ListDirectoriesParams {
  machineId: MachineId;
  path?: string | null;
  query?: string | null;
}
export interface DirectoryListResult {
  entries: DirectoryEntry[];
  home: string;
  parent?: string | null;
  path: string;
  shortcuts: DirectoryShortcut[];
  truncated: boolean;
}
export interface DirectoryEntry {
  branch?: string | null;
  kind: DirectoryKind;
  name: string;
  path: string;
}
export interface DirectoryShortcut {
  label: string;
  path: string;
}
export interface CreateDirectoryParams {
  machineId: MachineId;
  name: string;
  parentPath: string;
}
export interface NewManager {
  config: ManagerConfig;
  projectId: ProjectId;
}
export interface ByIdFor_ManagerId {
  id: ManagerId;
}
export interface RepoConfigUpdateFor_ManagerIdAnd_ManagerConfig {
  config: ManagerConfig;
  confirmRepoConfigPaths?: boolean;
  expectedRepoConfigFingerprint?: string | null;
  id: ManagerId;
}
export interface NewSession {
  managerId: ManagerId;
  name: string;
  teamId?: TeamId | null;
}
export interface Session {
  cliSessions: CliSession[];
  contextUsage?: ContextUsage | null;
  conversationState: ConversationState;
  currentProfileId?: CliProfileId | null;
  id: SessionId;
  lastActivityAt?: string | null;
  managerId: ManagerId;
  managerMachineId?: MachineId | null;
  managerShortId: ShortId;
  managerState: PaneState;
  managerTerminal?: Terminal | null;
  manualProfileId?: CliProfileId | null;
  name: string;
  phase: SessionPhase;
  queuePaused?: boolean;
  queuedMessages?: QueuedMessage[];
  quotaLimit?: QuotaLimitNotice | null;
  replyStartedAt?: string | null;
  teamId: TeamId;
  transferProgress?: TransferProgress | null;
  worktreeId?: WorktreeId | null;
}
export interface CliSession {
  cli: Cli;
  flags?: string[];
  sessionId: string;
}
export interface ContextUsage {
  cacheReadTokens?: number | null;
  contextWindow?: number | null;
  inputTokens?: number | null;
  outputTokens?: number | null;
  percent?: number | null;
  updatedAt: string;
  usedTokens: number;
}
export interface QuotaExhausted {
  resetsAt?: string | null;
}
export interface QueuedMessage {
  attachments: ConversationAttachment[];
  createdAt: string;
  id: string;
  quote?: ConversationQuote | null;
  text: string;
}
export interface ConversationAttachment {
  id: AttachmentId;
  kind: AttachmentKind;
  mimeType: string;
  name: string;
  remotePath: string;
  sizeBytes: number;
}
export interface ConversationQuote {
  author: string;
  entryId?: string | null;
  excerpt: string;
}
export interface QuotaLimitNotice {
  message: string;
  resetsAt?: string | null;
  window?: string | null;
}
export interface TransferProgress {
  pauseReason?: string | null;
  sourceMachineId: MachineId;
  stage: TransferStage;
  targetMachineId: MachineId;
  targetProfileId?: CliProfileId | null;
}
export interface ByIdFor_SessionId {
  id: SessionId;
}
export interface UpdateFor_SessionIdAnd_EditSession {
  config: EditSession;
  id: SessionId;
}
export interface EditSession {
  name?: string | null;
  teamId?: TeamId | null;
}
export interface NewWorktree {
  name: string;
  primaryMachineId?: MachineId | null;
  sessionId: SessionId;
  teamId?: TeamId | null;
}
export interface Worktree {
  activity: Activity;
  addedRoles: AddedRole[];
  archiveProgress: ArchiveProgress;
  deliveryBranches: DeliveryBranch[];
  frozenTeam: FrozenTeam;
  id: WorktreeId;
  layout?: Layout | null;
  name: string;
  prepareTerminal?: Terminal | null;
  primaryMachineId: MachineId;
  seenAt?: string | null;
  sessionId: SessionId;
  wakeLeftovers?: Leftover[];
}
export interface AddedRole {
  cliProfiles: CliProfile[];
  member: TeamRole;
  role: Role;
}
export interface CliProfile {
  config: CliProfileConfig;
  id: CliProfileId;
}
export interface CliProfileConfig {
  cli: Cli;
  flags: string[];
  machineId?: MachineId | null;
  model: string;
  name: string;
  reasoning?: string | null;
}
export interface Role {
  config: RoleConfig;
  id: RoleId;
  sourceLink?: ImportLink | null;
}
export interface RoleConfig {
  instructions: string;
  name: string;
  writesCode?: boolean;
}
export interface ArchiveHolder {
  command?: string | null;
  cwd: string;
  machineId: MachineId;
  pid: number;
  started?: string | null;
}
export interface CleanupPending {
  description: string;
  machineId: MachineId;
  reason?: string | null;
}
export interface DeliveryBranch {
  branch: string;
  ciStatus?: CiStatus | null;
  headSha?: string | null;
  prUrl: string;
  state: PullRequestState;
}
export interface FrozenTeam {
  cliProfiles: CliProfile[];
  projectRules?: string | null;
  roles: Role[];
  team: Team;
}
export interface Leftover {
  branch?: string | null;
  canDelete?: boolean | null;
  headSha?: string | null;
  id: string;
  machineId: MachineId;
  path: string;
  reason?: string | null;
}
export interface ByIdFor_WorktreeId {
  id: WorktreeId;
}
export interface UpdateFor_WorktreeIdAnd_EditWorktree {
  config: EditWorktree;
  id: WorktreeId;
}
export interface EditWorktree {
  layout?: Layout | null;
  name: string;
}
export interface NewPane {
  machineId?: MachineId | null;
  name: string;
  role?: RoleId | null;
  sourcePaneId?: PaneId | null;
  worktreeId: WorktreeId;
}
export interface Pane {
  automaticModel: boolean;
  currentCliSession?: CliSession | null;
  currentProfileId?: CliProfileId | null;
  dispatch?: Dispatch | null;
  handoffHistory: CliSession[];
  id: PaneId;
  lastScreen?: string | null;
  machineId: MachineId;
  name: string;
  role?: RoleInstance | null;
  seenAt?: string | null;
  sessionId: SessionId;
  shortId: ShortId;
  state: PaneState;
  terminal?: Terminal | null;
  transferProgress?: TransferProgress | null;
  worktreeId: WorktreeId;
}
export interface Dispatch {
  id: DispatchId;
  state: DispatchState;
}
export interface RoleInstance {
  agent: string;
  roleId: RoleId;
}
export interface ByIdFor_PaneId {
  id: PaneId;
}
export interface UpdateFor_PaneIdAnd_EditPane {
  config: EditPane;
  id: PaneId;
}
export interface EditPane {
  name: string;
}
export interface ClosePane {
  confirmWorking: boolean;
  id: PaneId;
}
export interface NewMachine {
  address: MachineAddress;
  config: MachineConfig;
}
export interface MachineConfig {
  canSleep: boolean;
  name: string;
  profileId?: MachineProfileId | null;
}
export interface Machine {
  address: MachineAddress;
  cliHealth: CliHealth[];
  config: MachineConfig;
  connection: Connection;
  hcMachineId?: string | null;
  hcVersion?: string | null;
  hcVersionStatus: VersionStatus;
  id: MachineId;
  setup: MachineSetup;
  toolHealth: HostingLogin[];
  trpManaged?: boolean;
  trpVersion?: string | null;
}
export interface CliHealth {
  cli: Cli;
  login: LoginStatus;
  models?: DiscoveredModel[];
  profiles?: string[];
  version?: string | null;
  versionStatus: VersionStatus;
}
export interface DiscoveredModel {
  levels: string[];
  model: string;
}
export interface ToolRequirement {
  currentVersion?: string | null;
  minimumVersion: string;
  tool: Tool;
}
export interface HostingLogin {
  host: string;
  status: LoginStatus;
  tool: HostingTool;
}
export interface ByIdFor_MachineId {
  id: MachineId;
}
export interface SshConfigHost {
  host: string;
  hostname?: string | null;
  user?: string | null;
}
export interface TestModelParams {
  cli: Cli;
  flags?: string[];
  machineId: MachineId;
  model: string;
  reasoning?: string | null;
}
export interface TestModelResult {
  detail?: string | null;
  latencyMs: number;
  ok: boolean;
}
export interface UpdateFor_MachineIdAnd_MachineConfig {
  config: MachineConfig;
  id: MachineId;
}
export interface RemoveRegistrationFor_MachineId {
  confirmOauth?: boolean;
  id: MachineId;
}
export interface MachineDeleteResult {
  paths: string[];
  warning?: string | null;
}
export interface NewTeam {
  config: TeamConfig;
  projectId: ProjectId;
}
export interface ByIdFor_TeamId {
  id: TeamId;
}
export interface RepoConfigUpdateFor_TeamIdAnd_TeamConfig {
  config: TeamConfig;
  confirmRepoConfigPaths?: boolean;
  expectedRepoConfigFingerprint?: string | null;
  id: TeamId;
}
export interface ByIdFor_RoleId {
  id: RoleId;
}
export interface UpdateFor_RoleIdAnd_RoleConfig {
  config: RoleConfig;
  id: RoleId;
}
export interface ByIdFor_CliProfileId {
  id: CliProfileId;
}
export interface UpdateFor_CliProfileIdAnd_CliProfileConfig {
  config: CliProfileConfig;
  id: CliProfileId;
}
export interface SkillPackConfig {
  enabledSkills: string[];
  lockedCommit?: string | null;
  name: string;
  source: SkillSource;
}
export interface SkillPack {
  availableCommit?: string | null;
  config: SkillPackConfig;
  id: SkillPackId;
  installations: SkillInstallation[];
  skills: PackSkill[];
  teamIds: TeamId[];
}
export interface SkillInstallation {
  cli: Cli;
  machineId: MachineId;
  skill: string;
  status: SkillSync;
}
export interface PackSkill {
  conflict?: string | null;
  description: string;
  enabled: boolean;
  executablePaths: string[];
  externalRefs: string[];
  fileCount: number;
  manualOnly: boolean;
  name: string;
  path: string;
  scriptPaths: string[];
  totalBytes: number;
}
export interface ByIdFor_SkillPackId {
  id: SkillPackId;
}
export interface UpdateFor_SkillPackIdAnd_SkillPackConfig {
  config: SkillPackConfig;
  id: SkillPackId;
}
export interface MachineProfileConfig {
  name: string;
  skills: SkillSelection[];
}
export interface MachineProfile {
  config: MachineProfileConfig;
  id: MachineProfileId;
}
export interface ByIdFor_MachineProfileId {
  id: MachineProfileId;
}
export interface UpdateFor_MachineProfileIdAnd_MachineProfileConfig {
  config: MachineProfileConfig;
  id: MachineProfileId;
}
export interface PluginConfig {
  auth: PluginAuth;
  endpoint: PluginEndpoint;
  name: string;
  roles: RoleScope;
}
export interface CredentialFile {
  machineId: MachineId;
  path: string;
}
export interface Plugin {
  checks: PluginCheck[];
  config: PluginConfig;
  id: PluginId;
  missingMachines?: MachineId[] | null;
}
export interface PluginCheck {
  cli: Cli;
  httpStatus?: number | null;
  loggedIn?: boolean;
  machineId: MachineId;
  reason?: string | null;
  status: Health;
}
export interface ByIdFor_PluginId {
  id: PluginId;
}
export interface UpdateFor_PluginIdAnd_PluginConfig {
  config: PluginConfig;
  id: PluginId;
}
export interface RemoveRegistrationFor_PluginId {
  confirmOauth?: boolean;
  id: PluginId;
}
export interface ControlInfo {
  buildChannel?: string | null;
  buildCommit?: string | null;
  connectedOtherClients?: number | null;
  contractVersion: string;
  controlHostName?: string | null;
  controlMachineId?: MachineId | null;
  controlVersion: string;
  importLinksProblem?: string | null;
}
export interface AnnounceUpgrade {
  breaking: boolean;
  targetVersion: string;
}
export interface ClientHello {
  clientId: string;
  hcMachineId?: string | null;
}
export interface SwitchProfile {
  profileId: CliProfileId;
  restartOfflineTerminal?: string | null;
  target: InputTarget;
}
export interface ChangeRole {
  confirmWorking?: boolean;
  paneId: PaneId;
  roleId: RoleId;
}
export interface ChangedRole {
  layout: Layout;
  pane: Pane;
  replacedPaneId: PaneId;
}
export interface Resume {
  lastSequence?: Sequence | null;
}
export interface EventRecord {
  event: Event;
  sequence: Sequence;
}
export interface BoardSummary {
  action?: string | null;
  activeActor?: string | null;
  doneCount: number;
  fromActor?: string | null;
  itemLabel?: string | null;
  latestKind?: BoardEventKind | null;
  latestTitle: string;
  packetLabel?: string | null;
  totalCount: number;
}
export interface UnknownTerminal {
  createdMs: number;
  label: string;
  terminal: Terminal;
}
export interface SkillPackImport {
  error?: string | null;
  id: string;
  name: string;
  source: SkillSource;
  stage: SkillPackImportStage;
  startedAt: string;
}
export interface ArchiveRecord {
  archivedAt?: string | null;
  boardSummary?: BoardArchiveSummary | null;
  deliveryPrs?: DeliveryPr[] | null;
  files: ArchiveFile[];
  integrationBranch?: string | null;
  leftovers: Leftover[];
  managerScreen?: string | null;
  outcome: ArchiveOutcome;
  outcomeVerification?: ArchiveVerification | null;
  pending: CleanupPending[];
  prs: DeliveryBranch[];
  reviews?: ArchivedReviewVerdict[] | null;
  screens: ArchivedScreen[];
  sessionId: SessionId;
  summary: string[];
}
export interface BoardArchiveSummary {
  archivedAt: string;
  eventsPruned: boolean;
  finalRev: Sequence;
  keyMilestones: BoardMilestone[];
  roleFinalStates: BoardRoleFinalState[];
  summary: BoardSummary;
}
export interface BoardMilestone {
  kind: BoardEventKind;
  recordedAt: string;
  rev: Sequence;
  title: string;
}
export interface BoardRoleFinalState {
  paneId: PaneId;
  roleId: RoleId;
  state: BoardRoleState;
}
export interface DeliveryPr {
  branch?: string | null;
  ciStatus?: CiStatus | null;
  closedAt?: string | null;
  headSha?: string | null;
  itemId?: string | null;
  mergeCommitSha?: string | null;
  mergedAt?: string | null;
  number: number;
  prUrl: string;
  repository: string;
  state: DeliveryPrState;
  supersededBy?: DeliveryPrRef | null;
  targetBranch?: string | null;
  verifiedAt?: string | null;
}
export interface DeliveryPrRef {
  number: number;
  prUrl?: string | null;
  repository: string;
}
export interface ArchiveFile {
  byteSize: string;
  copied: boolean;
  id: string;
  path: string;
}
export interface ArchivedReviewVerdict {
  confirmedAt?: string | null;
  dispatchId: DispatchId;
  itemId?: string | null;
  paneId: PaneId;
  prNumber?: number | null;
  recordedAt: string;
  repository?: string | null;
  reviewedHeadSha?: string | null;
  verdict: ReviewVerdictKind;
}
export interface ArchivedScreen {
  paneId: PaneId;
  screen: string;
}
export interface ConversationEntry {
  content: ConversationContent;
  createdAt: string;
  id: string;
  replyDurationMs?: number | null;
  sessionId: SessionId;
  turnId: string;
}
export interface UnavailableSkill {
  packId: SkillPackId;
  reason: SkillUnavailableReason;
  skill: string;
}
export interface Snapshot {
  archives: ArchiveRecord[];
  builtInGuides?: BuiltInGuide[];
  cliProfiles: CliProfile[];
  machineProfiles: MachineProfile[];
  machines: Machine[];
  managers: Manager[];
  panes: Pane[];
  plugins: Plugin[];
  projectTerminals?: ProjectTerminal[];
  projects: Project[];
  roles: Role[];
  sessions: Session[];
  skillPackImports?: SkillPackImport[];
  skillPacks: SkillPack[];
  teams: Team[];
  unrecognizedTerminals: UnknownTerminal[];
  worktrees: Worktree[];
}
export interface BuiltInGuide {
  fullTokens: number;
  references: BuiltInGuideReference[];
  stubContent: string;
  stubLines: number;
  stubTokens: number;
  summary: string;
  title: string;
  topic: string;
}
export interface BuiltInGuideReference {
  content: string;
  name: string;
  title: string;
  tokens: number;
}
export interface ResumeCursor {
  cursor: string;
}
export interface ResumePage {
  /**
   * A base64-encoded slice of an immutable UTF-8 JSON download (up to 3 MiB raw).
   */
  base64: string;
  nextCursor: string | null;
}
export interface LinkItem {
  expectedVersion?: number | null;
  externalId?: string | null;
  itemId: string;
  kind?: BoardLinkKind | null;
  label?: string | null;
  provider?: string | null;
  sessionId: SessionId;
  url: string;
}
export interface BoardItem {
  createdAt: string;
  itemId: string;
  /**
   * @maxItems 32
   */
  links: BoardLink[];
  meta: BoardItemMeta;
  position: number;
  sessionId: SessionId;
  state: BoardItemState;
  title: string;
  updatedAt: string;
  version: number;
}
export interface BoardLink {
  externalId: string;
  kind: BoardLinkKind;
  label: string;
  provider: string;
  url: string;
}
export interface BoardItemMeta {
  description?: string | null;
}
export interface UnlinkItem {
  expectedVersion?: number | null;
  itemId: string;
  sessionId: SessionId;
  url: string;
}
export interface BoardEvent {
  binding?: BoardBinding | null;
  detail?: string | null;
  dispatchId?: DispatchId | null;
  from?: string | null;
  inputs: BoardReference[];
  itemAfter?: BoardItem | null;
  itemId?: string | null;
  kind: BoardEventKind;
  outputs: BoardReference[];
  packet?: string | null;
  previousDispatchId?: DispatchId | null;
  recordedAt: string;
  rev: Sequence;
  sessionId: SessionId;
  title: string;
  to?: string | null;
}
export interface BoardReference {
  available: boolean;
  kind: BoardReferenceKind;
  label: string;
  source: string;
  value: string;
}
export interface ConversationRead {
  cursor?: string | null;
  limit: number;
  sessionId: SessionId;
}
export interface ConversationPage {
  entries: ConversationEntry[];
  nextCursor: string | null;
  totalEntries?: number | null;
}
export interface BeginAttachment {
  mimeType: string;
  name: string;
  sessionId: SessionId;
  sizeBytes: number;
}
export interface BeginAttachmentResult {
  attachmentId: AttachmentId;
  chunkSize: number;
}
export interface AppendAttachment {
  attachmentId: AttachmentId;
  base64: string;
  offset: number;
  sessionId: SessionId;
}
export interface AppendAttachmentResult {
  receivedBytes: number;
}
export interface ByAttachment {
  attachmentId: AttachmentId;
  sessionId: SessionId;
}
export interface ReadAttachment {
  attachmentId: AttachmentId;
  limit: number;
  offset: number;
  sessionId: SessionId;
}
export interface FileChunk {
  base64: string;
  nextOffset?: number | null;
}
export interface ConversationSession {
  sessionId: SessionId;
}
export interface ConversationSuggestions {
  cli?: Cli | null;
  commands: SlashCommandSuggestion[];
  skills: SkillSuggestion[];
}
export interface SlashCommandSuggestion {
  description: string;
  name: string;
}
export interface SkillSuggestion {
  description: string;
  name: string;
  packName?: string | null;
  source: SkillSuggestionSource;
}
export interface ConversationSearchFiles {
  limit?: number | null;
  query: string;
  sessionId: SessionId;
}
export interface ConversationFiles {
  files: FileSuggestion[];
  truncated: boolean;
}
export interface FileSuggestion {
  kind: FileSuggestionKind;
  path: string;
}
export interface ExplorerSession {
  sessionId: SessionId;
}
export interface ExplorerRoots {
  defaultRootId?: string | null;
  roots: ExplorerRoot[];
}
export interface ExplorerRoot {
  available: boolean;
  branch?: string | null;
  id: string;
  kind: ExplorerRootKind;
  label: string;
  machineId?: MachineId | null;
  path: string;
}
export interface ExplorerList {
  path?: string | null;
  rootId?: string | null;
  sessionId: SessionId;
}
export interface ExplorerListResult {
  entries: ExplorerEntry[];
  path: string;
  rootId: string;
  truncated: boolean;
}
export interface ExplorerEntry {
  hidden: boolean;
  kind: ExplorerEntryKind;
  name: string;
  path: string;
  sizeBytes?: number | null;
}
export interface ExplorerSearch {
  limit?: number | null;
  mode: ExplorerSearchMode;
  query: string;
  rootId?: string | null;
  sessionId: SessionId;
}
export interface ExplorerSearchResult {
  files: FileSuggestion[];
  matches: ExplorerContentMatch[];
  mode: ExplorerSearchMode;
  query: string;
  rootId: string;
  truncated: boolean;
}
export interface ExplorerContentMatch {
  column: number;
  line: number;
  path: string;
  text: string;
}
export interface ExplorerReadFile {
  maxBytes?: number | null;
  path: string;
  rootId?: string | null;
  sessionId: SessionId;
}
export interface ExplorerFileContent {
  binary: boolean;
  content: string;
  imageBase64?: string | null;
  imageMime?: string | null;
  path: string;
  rootId: string;
  sizeBytes: number;
  truncated: boolean;
}
export interface ExplorerResolvePath {
  basePath?: string | null;
  baseRootId?: string | null;
  sessionId: SessionId;
  target: string;
}
export interface ConversationQueueUpdate {
  messageId: string;
  removeAttachmentIds?: AttachmentId[];
  sessionId: SessionId;
  text: string;
}
export interface ConversationQueueDelete {
  messageId: string;
  sessionId: SessionId;
}
export interface ConversationQueueReorder {
  messageIds: string[];
  sessionId: SessionId;
}
export interface ConversationQueueSteer {
  messageId?: string | null;
  sessionId: SessionId;
}
export interface ConversationSend {
  attachmentIds?: AttachmentId[];
  mode?: ConversationSendMode;
  quote?: ConversationQuote | null;
  sessionId: SessionId;
  text: string;
}
export interface ConversationEditAndResend {
  /**
   * @maxItems 5
   */
  attachmentIds?: AttachmentId[];
  entryId: string;
  sessionId: SessionId;
  text: string;
}
export interface ArchiveRequest {
  id: WorktreeId;
  stopHolders?: ArchiveStopHolder[];
}
export interface ArchiveStopHolder {
  machineId: MachineId;
  pid: number;
  started: string;
}
export interface Deliver {
  /**
   * @minItems 1
   */
  files: [string, ...string[]];
  worktreeId: WorktreeId;
}
export interface MovePane {
  id: PaneId;
  machineId: MachineId;
}
export interface PromptAgent {
  paneId: PaneId;
  review?: ReviewTarget | null;
  text: string;
}
export interface ReviewTarget {
  number: number;
  repository: string;
}
export interface Report {
  files: string[];
  head?: string | null;
  paneId: PaneId;
  pr?: number | null;
  repo?: string | null;
  result: string;
  supersedes?: number | null;
  verdict?: ReviewDecision | null;
}
export interface ConfirmDispatch {
  dispatchId: DispatchId;
  head?: string | null;
  paneId: PaneId;
  pr?: number | null;
  repo?: string | null;
  verdict?: ReviewDecision | null;
}
export interface RegisterDelivery {
  pr: number;
  worktreeId: WorktreeId;
}
export interface SupersedeDelivery {
  by: number;
  old: number;
  worktreeId: WorktreeId;
}
export interface FailDispatch {
  dispatchId: DispatchId;
  paneId: PaneId;
  reason: string;
}
export interface AnswerPane {
  option: string;
  paneId: PaneId;
}
export interface Wait {
  after?: Sequence | null;
  sessionId: SessionId;
}
export interface Keypress {
  at: string;
  target: InputTarget;
}
export interface Seen {
  at: string;
  target: SeenTarget;
}
export interface ResolveTeamRole {
  projectId: ProjectId;
  roleId: RoleId;
  teamId: TeamId;
}
export interface Install {
  machineId: MachineId;
  tools: Tool[];
}
export interface CheckHostingLogin {
  githubHost?: string | null;
  gitlabHost?: string | null;
  machineId: MachineId;
}
export interface ResolveTerminal {
  createdMs: number;
  decision: TerminalDecision;
  terminal: Terminal;
}
export interface SyncSkills {
  machineId: MachineId;
  profileId: MachineProfileId;
}
export interface SkillPackPreview {
  commit: string;
  skills: PackSkill[];
}
export interface PreviewPackUpdate {
  commit?: string | null;
  packId: SkillPackId;
}
export interface SkillPackUpdatePreview {
  added: PackSkill[];
  conflicts: SkillPackUpdateConflict[];
  currentCommit: string;
  impactedProfiles: ImpactedMachineProfile[];
  impactedTeams: ImpactedTeamRole[];
  modified: SkillPackModifiedSkill[];
  newExecutables: SkillPackScriptSummary[];
  newScripts: SkillPackScriptSummary[];
  packId: SkillPackId;
  removed: PackSkill[];
  targetCommit: string;
  unchangedCount: number;
}
export interface SkillPackUpdateConflict {
  conflict: string;
  path: string;
  skill: string;
}
export interface ImpactedMachineProfile {
  id: MachineProfileId;
  name: string;
  removedSkills: string[];
}
export interface ImpactedTeamRole {
  projectId?: ProjectId | null;
  projectName?: string | null;
  removedSkills: string[];
  roleId: RoleId;
  roleName: string;
  teamId: TeamId;
  teamName: string;
}
export interface SkillPackModifiedSkill {
  addedExecutables: string[];
  addedExternalRefs: string[];
  addedScripts: string[];
  modifiedScripts: string[];
  previousDescription: string;
  removedScripts: string[];
  skill: PackSkill;
}
export interface SkillPackScriptSummary {
  paths: string[];
  skill: string;
}
export interface PinPack {
  commit: string;
  packId: SkillPackId;
}
export interface StartSkillPackImport {
  name?: string | null;
  source: SkillSource;
}
export interface CancelSkillPackImport {
  id: string;
}
export interface CheckPackUpdates {
  packId: SkillPackId;
}
export interface EffectiveSkillsParams {
  cli: Cli;
  machineId: MachineId;
  projectId?: ProjectId | null;
  refresh?: boolean | null;
  roleId?: RoleId | null;
  sessionId?: SessionId | null;
  teamId?: TeamId | null;
}
export interface EffectiveSkillsResult {
  cachedAt: string;
  cli: Cli;
  codexIndex?: CodexSkillsIndexPreview | null;
  frozen: boolean;
  items: EffectiveSkillItem[];
  machineId: MachineId;
  projectId?: ProjectId | null;
  roleId?: RoleId | null;
  scanWarning?: string | null;
  teamId?: TeamId | null;
}
export interface CodexSkillsIndexPreview {
  autoCount: number;
  budgetChars: number;
  manualCount: number;
  previewText: string;
  truncatedCount: number;
  usedChars: number;
}
export interface EffectiveSkillItem {
  conflictsWith?: string | null;
  deliveryMode: EffectiveSkillDeliveryMode;
  description?: string;
  executablePaths?: string[];
  externalRefs?: string[];
  manualOnly?: boolean;
  name: string;
  note?: string | null;
  packId?: SkillPackId | null;
  resolution: EffectiveSkillResolution;
  scriptPaths?: string[];
  source: EffectiveSkillSource;
  sourceDetail: string;
}
export interface InspectSkillConflicts {
  machineId: MachineId;
  skills?: string[] | null;
}
export interface SkillConflictInspectResult {
  items: SkillConflictItem[];
  machineId: MachineId;
  manualCommand: string;
  profileId?: MachineProfileId | null;
  profileName?: string | null;
  profileSharedMachines: number;
}
export interface SkillConflictItem {
  clis: Cli[];
  currentStatus: SkillSync;
  diffKind: SkillConflictDiffKind;
  diffLines: SkillConflictDiffLine[];
  diffSummary: string;
  diffTruncated: boolean;
  packCommit?: string | null;
  packId: SkillPackId;
  packName: string;
  paths: SkillConflictPath[];
  recommended: SkillConflictResolution;
  skill: string;
}
export interface SkillConflictDiffLine {
  kind: SkillConflictDiffLineKind;
  text: string;
}
export interface SkillConflictPath {
  cli: Cli;
  kind: SkillConflictPathKind;
  managedByTroupe: boolean;
  modifiedAt?: string | null;
  path: string;
  symlinkTarget?: string | null;
}
export interface ResolveSkillConflicts {
  decisions: SkillConflictDecision[];
  machineId: MachineId;
}
export interface SkillConflictDecision {
  resolution: SkillConflictResolution;
  skill: string;
}
export interface SkillConflictResolveResult {
  backupId?: string | null;
  backupPath?: string | null;
  keptLocal: string[];
  machineId: MachineId;
  removedFromProfile: string[];
  syncedGlobal: string[];
  troupeOnly: string[];
}
export interface RestoreSkillConflictBackup {
  backupId: string;
  machineId: MachineId;
}
export interface SkillConflictRestoreResult {
  backupId: string;
  machineId: MachineId;
  restoredPaths: string[];
  restoredSkills: string[];
}
export interface AccessPlugin {
  cli: Cli;
  machineId: MachineId;
  pluginId: PluginId;
}
export interface ImportSource {
  content?: string | null;
  machineId?: MachineId | null;
  path: string;
}
export interface ImportCandidate {
  absolutePaths: string[];
  linkAllowed: boolean;
  projectFields: ProjectPrefill;
  source: ImportSource;
  suggestedTarget?: ImportTarget | null;
}
export interface ProjectPrefill {
  cleanupCommand?: string | null;
  hostingUrl?: string | null;
  integrationBranch?: string | null;
  name?: string | null;
  prepareCommand?: string | null;
  repository?: string | null;
  trackerUrl?: string | null;
  worktreeRoot?: string | null;
}
export interface ApplyImport {
  mode: ImportMode;
  pathReplacements: {
    [k: string]: string;
  };
  source: ImportSource;
  target: ImportTarget;
}
export interface ArchiveFileRead {
  fileId: string;
  limit: number;
  offset: number;
  sessionId: SessionId;
}
export interface DeleteLeftover {
  leftoverId: string;
  sessionId: SessionId;
}
export interface RpcNotifications {
  "events.push": {
    record: EventRecord;
  };
  "control.upgrading": {
    breaking: boolean;
    targetVersion: string;
  };
}

export const CONTRACT_VERSION = "sha256:71843f0f51079c92" as const;
