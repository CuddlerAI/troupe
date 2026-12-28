use crate::{
    board::{BoardItem, LinkItem, UnlinkItem},
    board_read::*,
    config::*,
    conversation::*,
    domain::*,
    errors::*,
    events::*,
    explorer::*,
    ids::*,
    params::*,
    project_board::*,
};
use schemars::{
    JsonSchema,
    r#gen::{SchemaGenerator, SchemaSettings},
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::OnceLock};

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

fn sha256(input: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = (input.len() as u64)
        .checked_mul(8)
        .expect("contract exceeds sha256 input size");
    let mut padded = Vec::with_capacity((input.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (slot, word) in w.iter_mut().zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for (&k, &word) in SHA256_K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (state, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *state = state.wrapping_add(delta);
        }
    }
    let mut out = [0u8; 32];
    for (slot, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *slot = word.to_be_bytes();
    }
    out
}

fn write_canonical(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                out.extend_from_slice(i.to_string().as_bytes());
            } else if let Some(u) = n.as_u64() {
                out.extend_from_slice(u.to_string().as_bytes());
            } else if let Some(f) = n.as_f64() {
                if f == 0.0 {
                    out.push(b'0');
                } else if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
                    out.extend_from_slice((f as i64).to_string().as_bytes());
                } else {
                    out.extend_from_slice(
                        serde_json::to_string(n)
                            .expect("serialize json number")
                            .as_bytes(),
                    );
                }
            }
        }
        Value::String(s) => {
            out.extend_from_slice(
                serde_json::to_string(s)
                    .expect("serialize json string")
                    .as_bytes(),
            );
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_canonical(item, out);
            }
            out.push(b']');
        }
        Value::Object(map) => {
            out.push(b'{');
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.as_bytes().cmp(b.as_bytes()));
            for (index, (key, val)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(
                    serde_json::to_string(key)
                        .expect("serialize json key")
                        .as_bytes(),
                );
                out.push(b':');
                write_canonical(val, out);
            }
            out.push(b'}');
        }
    }
}

pub fn version_for(document: &Value) -> String {
    let mut stripped = document.clone();
    if let Some(info) = stripped.get_mut("info").and_then(Value::as_object_mut) {
        info.remove("version");
    }
    canonical_json_hash(&stripped)
}

pub fn canonical_json_hash(document: &Value) -> String {
    format!("sha256:{}", &canonical_sha256(document)[..16])
}

pub fn canonical_sha256(document: &Value) -> String {
    let mut bytes = Vec::new();
    write_canonical(document, &mut bytes);
    sha256(&bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| version_for(&content()))
}

type ResultValidator = fn(&Value) -> Result<(), String>;

struct Catalog {
    schemas: SchemaGenerator,
    methods: Vec<Value>,
    errors: serde_json::Map<String, Value>,
}

struct ValidatorRegistry {
    validators: HashMap<String, ResultValidator>,
}

trait ApiSink {
    fn method<P: JsonSchema, R: JsonSchema + DeserializeOwned>(
        &mut self,
        name: &str,
        summary: &str,
    );
    fn error<D: JsonSchema>(&mut self, name: &str, code: i32, message: &str, methods: &[&str]);
    fn resource<I, T, Create, Edit, Delete>(&mut self, group: &str, removal: &str)
    where
        I: JsonSchema,
        T: JsonSchema + DeserializeOwned,
        Create: JsonSchema,
        Edit: JsonSchema,
        Delete: JsonSchema,
    {
        self.method::<Create, T>(
            &format!("{group}.create"),
            "Create and return the resource.",
        );
        self.method::<ById<I>, T>(&format!("{group}.get"), "Read one resource by ID.");
        self.method::<Empty, Vec<T>>(&format!("{group}.list"), "List all resources of this kind.");
        let method = format!("{group}.update");
        let summary = "Replace editable fields. Ownership and runtime state are controlled by the control plane.";
        if matches!(group, "project" | "manager" | "team") {
            self.method::<crate::repo_config::RepoConfigUpdate<I, Edit>, T>(&method, summary);
        } else {
            self.method::<Update<I, Edit>, T>(&method, summary);
        }
        self.method::<Delete, ()>(&format!("{group}.delete"), removal);
    }
}

impl ApiSink for Catalog {
    fn method<P: JsonSchema, R: JsonSchema + DeserializeOwned>(
        &mut self,
        name: &str,
        summary: &str,
    ) {
        let input = self.schemas.subschema_for::<P>();
        let result = self.schemas.subschema_for::<R>();
        self.methods.push(json!({
            "name": name, "summary": summary, "paramStructure": "by-name",
            "params": [{"name": "input", "required": true, "schema": input}],
            "result": {"name": "result", "schema": result}
        }));
    }

    fn error<D: JsonSchema>(&mut self, name: &str, code: i32, message: &str, methods: &[&str]) {
        let data = self.schemas.subschema_for::<D>();
        self.errors.insert(
            name.into(),
            json!({"code": code, "message": message, "data": data}),
        );
        for method in methods {
            let entry = self
                .methods
                .iter_mut()
                .find(|entry| entry["name"] == *method)
                .expect("unknown method in error catalog");
            entry
                .as_object_mut()
                .unwrap()
                .entry("errors")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap()
                .push(json!({"$ref": format!("#/components/errors/{name}")}));
        }
    }
}

impl ApiSink for ValidatorRegistry {
    fn method<P: JsonSchema, R: JsonSchema + DeserializeOwned>(
        &mut self,
        name: &str,
        _summary: &str,
    ) {
        let previous = self.validators.insert(name.into(), |value| {
            serde_json::from_value::<R>(value.clone())
                .map(|_| ())
                .map_err(|error| {
                    format!(
                        "Response violates contract type {}: {error}. Check the control plane response against crates/contract.",
                        std::any::type_name::<R>()
                    )
                })
        });
        assert!(previous.is_none(), "duplicate OpenRPC method {name}");
    }

    fn error<D: JsonSchema>(&mut self, _name: &str, _code: i32, _message: &str, _methods: &[&str]) {
    }
}

fn register(api: &mut impl ApiSink) {
    api.resource::<ProjectId, Project, NewProject, ProjectConfig, ById<ProjectId>>(
        "project",
        "Remove a Project, its archived Sessions, Managers, private Teams and managed caches. Reject unarchived Sessions.",
    );
    api.method::<ProjectTerminalRootsParams, ProjectTerminalRoots>(
        "projectTerminal.roots",
        "List registered Project directories and optional Session checkouts.",
    );
    api.method::<CreateProjectTerminal, ProjectTerminal>(
        "projectTerminal.create",
        "Open a Project shell on a registered root.",
    );
    api.method::<RestartProjectTerminal, ProjectTerminal>(
        "projectTerminal.restart",
        "Replace a Project shell, optionally switching its root.",
    );
    api.method::<ById<ProjectTerminalId>, ()>(
        "projectTerminal.close",
        "Stop and remove a Project shell.",
    );
    api.method::<ById<ProjectId>, Project>(
        "project.close",
        "Close a Project with no unarchived Sessions and stop polling it.",
    );
    api.method::<ById<ProjectId>, Project>(
        "project.reopen",
        "Reopen a Project for new Sessions and polling.",
    );
    api.method::<ProjectBoardGet, ProjectBoardState>(
        "projectBoard.get",
        "Read a Project home and its current revision.",
    );
    api.method::<ProjectBoardClose, ()>(
        "projectBoard.close",
        "Stop watching a Project home on this connection.",
    );
    api.method::<ProjectBoardRefresh, ()>(
        "projectBoard.refresh",
        "Refresh the Project's hosting metrics on its primary Machine.",
    );
    api.method::<crate::repo_config::DecideCommandApproval, Project>(
        "project.decideCommandApproval",
        "Approve or reject the current repository command fingerprint locally and return the updated Project.",
    );
    api.method::<crate::repo_config::ReloadRepoConfig, Project>(
        "project.reloadRepoConfig",
        "Reload .troupe configuration from the Project's primary Machine.",
    );
    api.method::<crate::repo_config::RepoConfigTarget, crate::repo_config::RepoConfigStatus>(
        "project.repoConfigStatus",
        "Compare managed .troupe files on the primary Machine with the remote integration branch.",
    );
    api.method::<crate::repo_config::RepoConfigTarget, Project>(
        "project.attachRepoConfig",
        "Bind an existing .troupe/ to a local Project, retaining its local name and integration branch.",
    );
    api.method::<crate::repo_config::RepoConfigTarget, Project>(
        "project.detachRepoConfig",
        "Keep a local copy of the current Project configuration without modifying .troupe/.",
    );
    api.method::<crate::repo_config::InitRepoConfig, Project>(
        "project.initRepoConfig",
        "Initialize portable .troupe configuration from a local Project.",
    );
    api.method::<crate::repo_config::ResolveRepoRole, Project>(
        "project.resolveRepoRole",
        "Resolve a repository Role against the local global Role library.",
    );
    api.method::<UpdateIntegrationBranch, ProjectBoardState>(
        "project.updateIntegrationBranch",
        "Set the integration branch at the expected Project board revision.",
    );
    api.method::<UpdateProjectTeam, ProjectBoardState>(
        "project.updateTeam",
        "Update the roster of a Manager's Project-owned Team.",
    );
    api.method::<ExportBoardTemplate, BoardTemplate>(
        "projectBoard.exportTemplate",
        "Export a portable custom Widget or Project board template.",
    );
    api.method::<ImportBoardTemplate, ProjectBoardState>(
        "projectBoard.importTemplate",
        "Merge a portable template at the expected revision and request fresh collector approvals.",
    );
    api.method::<SetBoardLayout, ProjectBoardState>(
        "projectBoard.setLayout",
        "Save the Project's four-column Widget layout.",
    );
    api.method::<UpsertWidget, ProjectBoardState>(
        "projectBoard.upsertWidget",
        "Create or replace a custom Widget and request approval when its collector changes.",
    );
    api.method::<DeleteWidget, ProjectBoardState>(
        "projectBoard.deleteWidget",
        "Delete a custom Widget and remove its placement.",
    );
    api.method::<DecideApproval, ProjectBoardState>(
        "projectBoard.decideApproval",
        "Approve and run, or decline, the displayed collector fingerprint.",
    );
    api.method::<RefreshWidget, ()>(
        "projectBoard.refreshWidget",
        "Request a manual refresh for an approved custom Widget.",
    );
    api.method::<SetWidgetPinned, ProjectBoardState>(
        "projectBoard.setPinned",
        "Place a Widget in the first free space or remove its placement.",
    );
    api.method::<ProjectBoardUndo, ProjectBoardState>(
        "projectBoard.undo",
        "Restore the previous Project board state and advance its revision.",
    );
    api.method::<ProbeDirectoryParams, DirectoryProbeResult>(
        "project.probeDirectory",
        "Probe directory existence, Git work tree status and current branch on a Machine.",
    );
    api.method::<ListBranchesParams, BranchListResult>(
        "project.listBranches",
        "List local and origin branches on the primary Machine or a draft repository, optionally fetching origin first.",
    );
    api.method::<CreateBranchParams, BranchWriteResult>(
        "project.createBranch",
        "Create a branch without checking it out and optionally push it to origin. Does not save Project settings.",
    );
    api.method::<PushBranchParams, BranchWriteResult>(
        "project.pushBranch",
        "Retry publishing an existing local branch to origin without creating or switching branches.",
    );
    api.method::<ListDirectoriesParams, DirectoryListResult>(
        "project.listDirectories",
        "List up to 2000 visible subdirectories on a Machine, starting at its home directory by default. An optional query filters names by case-insensitive substring before the limit is applied.",
    );
    api.method::<CreateDirectoryParams, DirectoryEntry>(
        "project.createDirectory",
        "Create one new subdirectory under an existing directory on a Machine.",
    );
    api.resource::<ManagerId, Manager, NewManager, ManagerConfig, ById<ManagerId>>(
        "manager",
        "Remove this template. Existing frozen Worktrees keep their copy.",
    );
    api.resource::<SessionId, Session, NewSession, EditSession, ById<SessionId>>(
        "session",
        "Delete a draft or archived Session and its saved history and files.",
    );
    api.resource::<WorktreeId, Worktree, NewWorktree, EditWorktree, ById<WorktreeId>>("worktree", "Delete an archived Worktree together with its archived Session using the Session deletion rules.");
    api.resource::<PaneId, Pane, NewPane, EditPane, ClosePane>(
        "pane",
        "Close the Pane, retaining its files until archive. A working Pane requires confirmation.",
    );
    api.method::<NewMachine, Machine>("machine.create", "Create and return the resource.");
    api.method::<ById<MachineId>, Machine>("machine.get", "Read one resource by ID.");
    api.method::<Empty, Vec<Machine>>("machine.list", "List all resources of this kind.");
    api.method::<Empty, Vec<SshConfigHost>>(
        "machine.listSshConfig",
        "Read non-wildcard hosts from the control plane SSH config.",
    );
    api.method::<TestModelParams, TestModelResult>(
        "machine.testModel",
        "Check a CLI model on an online Machine without running inference.",
    );
    api.method::<Update<MachineId, MachineConfig>, Machine>(
        "machine.update",
        "Replace editable fields. Ownership and runtime state are controlled by the control plane.",
    );
    api.method::<RemoveRegistration<MachineId>, MachineDeleteResult>(
        "machine.delete",
        "Remove both registrations, troupe-prefixed MCP entries, and Troupe-owned trust. Confirm potential Claude OAuth removal, including while offline.",
    );
    api.resource::<TeamId, Team, NewTeam, TeamConfig, ById<TeamId>>(
        "team",
        "Remove this Project-owned Team. Existing frozen Worktrees keep their copy.",
    );
    api.resource::<RoleId, Role, RoleConfig, RoleConfig, ById<RoleId>>(
        "role",
        "Remove this template. Existing frozen Worktrees keep their copy.",
    );
    api.resource::<CliProfileId, CliProfile, CliProfileConfig, CliProfileConfig, ById<CliProfileId>>("cliProfile", "Remove this template. Existing frozen Worktrees keep their copy.");
    api.resource::<SkillPackId, SkillPack, SkillPackConfig, SkillPackConfig, ById<SkillPackId>>(
        "skillPack",
        "Remove this template. Existing frozen Worktrees keep their copy.",
    );
    api.resource::<MachineProfileId, MachineProfile, MachineProfileConfig, MachineProfileConfig, ById<MachineProfileId>>("machineProfile", "Remove this template. Existing frozen Worktrees keep their copy.");
    api.resource::<PluginId, Plugin, PluginConfig, PluginConfig, RemoveRegistration<PluginId>>(
        "plugin",
        "Remove configuration and Troupe-owned registrations after user confirmation.",
    );
    api.method::<Empty, ControlInfo>(
        "control.info",
        "Read the control plane and wire contract versions before using the client API.",
    );
    api.method::<AnnounceUpgrade, ()>(
        "control.announceUpgrade",
        "Notify other connected desktop clients before restarting the control plane.",
    );
    api.method::<ClientHello, ()>(
        "client.hello",
        "Bind the stable desktop client and its local hc Machine identity to this connection.",
    );
    api.method::<SwitchProfile, ()>(
        "cliProfile.switch",
        "Select a specific CLI Profile for a Session's Manager or a role Pane.",
    );
    api.method::<ById<SessionId>, Session>(
        "session.nextLevel",
        "Switch this Session's Manager to the next available CLI Profile.",
    );
    api.method::<ById<SessionId>, Session>(
        "session.resumeAutomatic",
        "Return the Manager to its configured CLI Profile order.",
    );
    api.method::<ChangeRole, ChangedRole>("pane.changeRole", "Close the previous role instance and create its replacement in the same Worktree layout slot, with a new Pane ID.");
    api.method::<Resume, ResumeResult>("events.resume", "Subscribe at an atomic watermark. Replay retained events or replace local state with a snapshot, then receive live events.");
    api.method::<ResumeCursor, ResumePage>("events.resumePage", "Read a bounded slice of the same immutable delta or snapshot. The cursor belongs to this connection and can be retried.");
    api.method::<LinkItem, BoardItem>(
        "board.linkItem",
        "Attach a Project link to a Session item, inferring missing metadata from its HTTPS URL.",
    );
    api.method::<UnlinkItem, BoardItem>(
        "board.unlinkItem",
        "Remove an existing link by normalized HTTPS URL and return the updated item.",
    );
    api.method::<BoardRead, BoardReadResult>(
        "board.read",
        "Read a Session summary, a consistent current board or ascending events in (afterRev, throughRev]. Follow nextCursor in events mode within its original Session, filter and watermark.",
    );
    api.method::<ResumeCursor, ResumePage>(
        "board.readChunk",
        "Read a retryable byte slice of an immutable board.read result on this connection.",
    );
    api.method::<ConversationRead, ConversationReadResult>(
        "conversation.read",
        "Read the newest page first. Use nextCursor to fetch older entries, with entries in chronological order within each page.",
    );
    api.method::<ResumeCursor, ResumePage>("conversation.readChunk", "Read a bounded byte slice of an immutable ConversationPage, including when a single entry exceeds the message ceiling.");
    api.method::<BeginAttachment, BeginAttachmentResult>(
        "conversation.beginAttachment",
        "Start a Session attachment between 1 byte and 10 MiB. Use the returned chunk size to upload in order.",
    );
    api.method::<AppendAttachment, AppendAttachmentResult>(
        "conversation.appendAttachment",
        "Append a base64 chunk at the current byte offset.",
    );
    api.method::<ByAttachment, ConversationAttachment>(
        "conversation.finishAttachment",
        "Finish the upload and return its metadata after copying the file to the Manager machine.",
    );
    api.method::<ByAttachment, ()>(
        "conversation.deleteAttachment",
        "Delete an unsent attachment and its files.",
    );
    api.method::<ReadAttachment, FileChunk>(
        "conversation.readAttachment",
        "Read a chunk of the retained control plane copy, including after Session archival.",
    );
    api.method::<ConversationSession, ()>(
        "conversation.interrupt",
        "Interrupt the current Manager reply.",
    );
    api.method::<ConversationSession, ConversationSuggestions>(
        "conversation.suggestions",
        "List slash commands and skills available to the current Manager.",
    );
    api.method::<ConversationSearchFiles, ConversationFiles>(
        "conversation.searchFiles",
        "Find files and directories in the Session's working copy.",
    );
    api.method::<ExplorerSession, ExplorerRoots>(
        "explorer.roots",
        "List the Project, Session and agent git worktree roots available to this Session.",
    );
    api.method::<ExplorerList, ExplorerListResult>(
        "explorer.list",
        "List the direct children of a directory relative to a Session root.",
    );
    api.method::<ExplorerSearch, ExplorerSearchResult>(
        "explorer.search",
        "Search relative paths or matching lines of text within a Session root.",
    );
    api.method::<ExplorerReadFile, ExplorerFileContent>(
        "explorer.readFile",
        "Read a bounded UTF-8 or raster image preview of a file relative to a Session root.",
    );
    api.method::<ExplorerResolvePath, ExplorerResolvedPath>(
        "explorer.resolvePath",
        "Resolve an absolute, file URI or relative path within a Session's Explorer roots or archive.",
    );
    api.method::<ConversationQueueUpdate, ()>(
        "conversation.queueUpdate",
        "Edit a queued message and optionally remove attachments.",
    );
    api.method::<ConversationQueueDelete, ()>(
        "conversation.queueDelete",
        "Remove a queued message and its unsent attachments.",
    );
    api.method::<ConversationQueueReorder, ()>(
        "conversation.queueReorder",
        "Set the order of all queued message IDs.",
    );
    api.method::<ConversationQueueSteer, ()>(
        "conversation.queueSteer",
        "Send a queued message immediately, defaulting to the head.",
    );
    api.method::<ConversationSession, ()>(
        "conversation.queueResume",
        "Resume automatic delivery when the Manager is ready.",
    );
    api.method::<ConversationSend, ()>(
        "conversation.send",
        "Send text and attachments to the Manager or enqueue them when a reply or queue is pending.",
    );
    api.method::<ConversationEditAndResend, ConversationEntry>(
        "conversation.editAndResend",
        "Rewind the Manager to before a user entry, discard the suffix and queue, and return the replacement entry. Retain only attachments from the original entry.",
    );
    api.method::<ById<SessionId>, Session>(
        "session.resume",
        "Reconnect the stopped Manager to its CLI conversation.",
    );
    api.method::<ById<SessionId>, Session>(
        "session.relaunch",
        "Launch the Manager again in a new terminal after its CLI exited, keeping the Session directory and history.",
    );
    api.method::<ById<SessionId>, Session>(
        "session.archive",
        "Archive a draft Session without a Worktree.",
    );
    api.method::<ArchiveRequest, Worktree>(
        "worktree.archive",
        "Begin checked cleanup and preserve the archive.",
    );
    api.method::<ArchiveRequest, Worktree>(
        "worktree.abandon",
        "Abandon and retain dirty or unpushed directories.",
    );
    api.method::<ById<WorktreeId>, Worktree>(
        "worktree.withdraw",
        "Withdraw the Worktree launch card using the abandon rules.",
    );
    api.method::<ById<WorktreeId>, Worktree>(
        "worktree.retryPrepare",
        "Retry preparation of the same bound Worktree.",
    );
    api.method::<Deliver, Worktree>(
        "worktree.deliver",
        "Record delivery after validating the calling Manager and conclusion files.",
    );
    api.method::<ClosePane, ()>(
        "pane.close",
        "Close the Pane under the same confirmation rules as pane.delete.",
    );
    api.method::<MovePane, Pane>(
        "pane.move",
        "Switch a Role to an available CLI Profile on the requested Machine.",
    );
    api.method::<ById<PaneId>, Pane>("pane.resume", "Reconnect to the saved CLI conversation.");
    api.method::<ById<PaneId>, Pane>(
        "pane.nextLevel",
        "Select the next available CLI Profile in the Role order.",
    );
    api.method::<ById<PaneId>, Pane>("pane.relaunch", "Launch the stopped role again.");
    api.method::<ById<PaneId>, Pane>(
        "pane.resumeAutomatic",
        "Return model selection to the Team order.",
    );
    api.method::<PromptAgent, DispatchId>(
        "agent.prompt",
        "Dispatch a task or send a follow-up to a role.",
    );
    api.method::<Report, ()>(
        "agent.report",
        "Forward the role result and conclusion files to its Manager.",
    );
    api.method::<ConfirmDispatch, ()>(
        "pane.ok",
        "Accept the report, confirm any review verdict and clear consecutive failures.",
    );
    api.method::<RegisterDelivery, ()>(
        "delivery.register",
        "Register a delivery PR for this Worktree as Manager.",
    );
    api.method::<SupersedeDelivery, ()>(
        "delivery.supersede",
        "Record the replacement of an unmerged delivery PR as Manager.",
    );
    api.method::<FailDispatch, ()>("pane.fail", "Record failure for the Pane and dispatch.");
    api.method::<AnswerPane, ()>(
        "pane.answer",
        "Answer a role prompt within the Manager policy and record the choice.",
    );
    api.method::<Wait, Vec<EventRecord>>(
        "session.wait",
        "Wait for changes in the child roles of this Manager Session.",
    );
    api.method::<Keypress, ()>(
        "client.keypress",
        "Report the latest keypress time, throttled to once per two seconds.",
    );
    api.method::<Seen, ()>(
        "client.seen",
        "Mark a Worktree viewed, or a Pane seen after 500 ms of continuous focus.",
    );
    api.method::<ResolveTeamRole, String>(
        "team.resolveRole",
        "Compose the global Role, Project rules and Project Role rules for one member.",
    );
    api.method::<Install, Machine>(
        "machine.install",
        "Install or upgrade the selected tools after confirmation.",
    );
    api.method::<ById<MachineId>, Machine>(
        "machine.check",
        "Refresh connectivity, versions and login status.",
    );
    api.method::<CheckHostingLogin, Vec<HostingLogin>>(
        "machine.checkHosting",
        "Check GitHub and GitLab CLI login on the selected Machine.",
    );
    api.method::<ById<ProjectId>, Project>(
        "project.checkHosting",
        "Check access to this repository's pull requests.",
    );
    api.method::<Empty, Vec<UnknownTerminal>>(
        "terminal.unrecognized",
        "List unmatched hc terminals after reconciliation.",
    );
    api.method::<ResolveTerminal, ()>(
        "terminal.resolve",
        "Keep or explicitly end an unmatched terminal.",
    );
    api.method::<SyncSkills, Machine>(
        "machine.syncSkills",
        "Apply a Machine Profile, deferring offline work.",
    );
    api.method::<SkillSource, SkillPackPreview>(
        "skillPack.preview",
        "Fetch a source without saving it and list its Skills with conflicts and security audit metadata, so the user can choose before skillPack.create.",
    );
    api.method::<PreviewPackUpdate, SkillPackUpdatePreview>(
        "skillPack.previewUpdate",
        "Compare a Skill Pack's pinned commit against a cached target commit without writing or fetching, returning Skill diffs, script and executable changes, impacted Machine Profiles and Teams, and new conflicts.",
    );
    api.method::<PinPack, SkillPack>(
        "skillPack.pin",
        "Accept a specific revision of a Skill Pack.",
    );
    api.method::<StartSkillPackImport, SkillPackImport>(
        "skillPack.startImport",
        "Start a non-blocking background Skill Pack import and return its in-memory job immediately.",
    );
    api.method::<CancelSkillPackImport, ()>(
        "skillPack.cancelImport",
        "Cancel an in-progress Skill Pack import or dismiss a failed import job.",
    );
    api.method::<CheckPackUpdates, SkillPack>(
        "skillPack.checkUpdates",
        "Fetch upstream updates for a single Skill Pack, refresh cached metadata, and return the updated Skill Pack.",
    );
    api.method::<EffectiveSkillsParams, EffectiveSkillsResult>(
        "skills.effective",
        "Inspect effective Skills across Troupe Packs, user global directories, optional Project repositories, and built-in guides for a Machine, CLI, and optional Role or Session.",
    );
    api.method::<InspectSkillConflicts, SkillConflictInspectResult>(
        "skillConflict.inspect",
        "Inspect colliding local CLI Skill directories on an online Machine and compute line-level SKILL.md diffs against pinned Pack revisions.",
    );
    api.method::<ResolveSkillConflicts, SkillConflictResolveResult>(
        "skillConflict.resolve",
        "Safely resolve Machine Skill conflicts via syncGlobal, troupeOnly, keepLocal, or removeFromProfile with reversible backups and immediate re-sync.",
    );
    api.method::<RestoreSkillConflictBackup, SkillConflictRestoreResult>(
        "skillConflict.restoreBackup",
        "Atomically pre-check and restore a reversible Skill conflict backup on a Machine, clearing conflict overrides and re-syncing.",
    );
    api.method::<AccessPlugin, PluginCheck>(
        "plugin.check",
        "Probe this Plugin on a Machine for a CLI.",
    );
    api.method::<AccessPlugin, Terminal>(
        "plugin.login",
        "Open the login terminal on the selected Machine.",
    );
    api.method::<AccessPlugin, ()>(
        "plugin.closeLogin",
        "End this Plugin's login terminals on the selected Machine for a CLI.",
    );
    api.method::<ImportSource, Vec<ImportCandidate>>(
        "config.previewImport",
        "List Markdown candidates on the control plane, an SSH Machine or a desktop, with absolute paths and link availability.",
    );
    api.method::<ApplyImport, EntityKey>(
        "config.import",
        "Copy or link the selected file and apply approved path replacements. Only control plane files can be linked.",
    );
    api.method::<ById<SessionId>, ArchiveRecord>(
        "archive.get",
        "Read the archive, retained files and pending cleanup.",
    );
    api.method::<ArchiveFileRead, FileChunk>(
        "archive.readFile",
        "Read one page of a copied archive file.",
    );
    api.method::<DeleteLeftover, ()>(
        "worktree.deleteLeftover",
        "Discard a retained offline checkout after user confirmation.",
    );
    api.method::<DeleteLeftover, ()>(
        "archive.deleteLeftover",
        "Delete an explicitly selected leftover after user confirmation.",
    );

    api.error::<RuleLoosened>(
        "ruleLoosened",
        1001,
        "The edit would loosen a mandatory rule.",
        &[
            "project.create",
            "project.update",
            "project.updateTeam",
            "projectBoard.undo",
            "projectBoard.setLayout",
            "projectBoard.setPinned",
            "team.create",
            "team.update",
            "role.create",
            "role.update",
            "team.resolveRole",
            "manager.create",
            "manager.update",
            "config.import",
        ],
    );
    api.error::<CrossMachineDenied>(
        "crossMachineDenied",
        1002,
        "The role cannot run on the selected Machine.",
        &[
            "worktree.create",
            "pane.create",
            "pane.move",
            "pane.changeRole",
        ],
    );
    api.error::<NeedsConfirmation>(
        "needsConfirmation",
        1003,
        "The operation requires confirmation.",
        &[
            "pane.close",
            "pane.delete",
            "pane.changeRole",
            "machine.delete",
            "plugin.delete",
        ],
    );
    api.error::<NameConflict>(
        "nameConflict",
        1004,
        "One or more names conflict.",
        &[
            "skillPack.create",
            "skillPack.update",
            "skillPack.pin",
            "config.import",
        ],
    );
    api.error::<DeliveryRejected>(
        "deliveryRejected",
        1005,
        "The Worktree cannot be delivered.",
        &["worktree.deliver"],
    );
    api.error::<VariableDenied>(
        "variableDenied",
        1006,
        "The Plugin environment name is forbidden.",
        &["plugin.create", "plugin.update"],
    );
    api.error::<DuplicateSkillPackSource>(
        "duplicateSkillPackSource",
        1007,
        "A Skill Pack with this source already exists or is currently being imported.",
        &[
            "skillPack.startImport",
            "skillPack.create",
            "skillPack.update",
        ],
    );

    api.error::<RevisionConflict>(
        "revisionConflict",
        1008,
        "The Project board revision or repository configuration has changed.",
        &[
            "project.update",
            "team.update",
            "manager.update",
            "project.decideCommandApproval",
            "project.updateIntegrationBranch",
            "project.updateTeam",
            "projectBoard.upsertWidget",
            "projectBoard.deleteWidget",
            "projectBoard.decideApproval",
            "projectBoard.importTemplate",
            "projectBoard.undo",
            "projectBoard.setLayout",
            "projectBoard.setPinned",
        ],
    );
}

fn catalog() -> Catalog {
    let mut api = Catalog {
        schemas: SchemaSettings::draft07()
            .with(|settings| {
                settings.definitions_path = "#/components/schemas/".into();
            })
            .into_generator(),
        methods: Vec::new(),
        errors: Default::default(),
    };
    register(&mut api);
    api
}

fn validators() -> HashMap<String, ResultValidator> {
    let mut registry = ValidatorRegistry {
        validators: HashMap::new(),
    };
    register(&mut registry);
    registry.validators
}

fn content() -> Value {
    let mut api = catalog();
    api.schemas
        .subschema_for::<crate::repo_config::RepoProjectConfig>();
    let event = api.schemas.subschema_for::<EventRecord>();
    let upgrade = AnnounceUpgrade::json_schema(&mut api.schemas)
        .into_object()
        .object
        .expect("AnnounceUpgrade must have named parameters");
    let upgrade_params: Vec<_> = upgrade
        .properties
        .iter()
        .map(|(name, schema)| {
            json!({"name": name, "required": upgrade.required.contains(name), "schema": schema})
        })
        .collect();
    json!({
        "openrpc": "1.3.2",
        "info": {"title": "Troupe client contract"},
        "methods": api.methods,
        "x-notifications": [{
            "name": "events.push", "params": [{"name": "record", "required": true, "schema": event}]
        }, {
            "name": "control.upgrading", "params": upgrade_params
        }],
        "components": {"schemas": api.schemas.take_definitions(), "errors": api.errors}
    })
}

pub fn validate_result(method: &str, value: &Value) -> Result<(), String> {
    static VALIDATORS: OnceLock<HashMap<String, ResultValidator>> = OnceLock::new();
    let validators = VALIDATORS.get_or_init(validators);
    let Some(validate) = validators.get(method) else {
        return Err(format!(
            "RPC method {method} missing from crates/contract/src/openrpc.rs. Register it in Catalog and run make generate."
        ));
    };
    validate(value).map_err(|detail| format!("RPC method {method} {detail}"))
}

pub fn document() -> Value {
    let mut doc = content();
    let version = version_for(&doc);
    doc["info"]["version"] = Value::String(version);
    doc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: [u8; 32]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn teams_allow_on_demand_roles() {
        let schemas = &document()["components"]["schemas"];
        assert_eq!(
            schemas["TeamRole"]["properties"]["count"]["minimum"].as_f64(),
            Some(0.0)
        );
    }

    #[test]
    fn repo_manifest_and_update_guards_are_in_the_contract() {
        let doc = document();
        let schemas = &doc["components"]["schemas"];
        let create = &schemas["NewProject"];
        assert_eq!(create["properties"]["useRepoConfig"]["default"], true);
        assert!(
            schemas["ProjectConfig"]["properties"]
                .get("useRepoConfig")
                .is_none()
        );
        assert_eq!(
            schemas["RepoConfigTarget"]["required"],
            json!(["projectId"])
        );
        for method in ["project.attachRepoConfig", "project.detachRepoConfig"] {
            let request = doc["methods"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["name"] == method)
                .unwrap();
            assert_eq!(
                request["params"][0]["schema"]["$ref"],
                "#/components/schemas/RepoConfigTarget"
            );
            assert_eq!(
                request["result"]["schema"]["$ref"],
                "#/components/schemas/Project"
            );
        }
        let manifest = &schemas["RepoProjectConfig"];
        assert_eq!(manifest["required"], json!(["roles", "schemaVersion"]));
        let version = &manifest["properties"]["schemaVersion"];
        for bound in ["minimum", "maximum"] {
            assert_eq!(version[bound].as_f64(), Some(1.0));
        }
        let role = &schemas["RepoRole"];
        assert_eq!(role["required"], json!(["role", "writesCode"]));
        assert_eq!(role["properties"]["count"]["default"], 0);
        assert_eq!(
            role["properties"]["role"]["pattern"],
            "^[a-z0-9][a-z0-9_-]{0,63}$"
        );
        assert_eq!(schemas["RepoSkillRef"]["additionalProperties"], false);
        for name in ["project.update", "team.update", "manager.update"] {
            let method = doc["methods"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["name"] == name)
                .unwrap();
            let reference = method["params"][0]["schema"]["$ref"].as_str().unwrap();
            let input = doc.pointer(reference.strip_prefix('#').unwrap()).unwrap();
            assert_eq!(input["required"], json!(["config", "id"]));
            assert!(
                input["properties"]
                    .get("expectedRepoConfigFingerprint")
                    .is_some()
            );
        }
    }

    #[test]
    fn project_command_approval_contract_exposes_decisions_and_defaults() {
        let doc = document();
        let schemas = &doc["components"]["schemas"];
        assert_eq!(
            schemas["Project"]["properties"]["commandApprovals"]["default"],
            json!([])
        );
        assert_eq!(
            schemas["ProjectCommandKind"]["enum"],
            json!(["prepare", "cleanup"])
        );
        assert_eq!(
            schemas["ProjectCommandStatus"]["enum"],
            json!(["pending", "approved", "rejected"])
        );
        assert_eq!(
            schemas["ProjectCommandApproval"]["required"],
            json!([
                "commandPreview",
                "fingerprint",
                "kind",
                "status",
                "updatedAt"
            ])
        );
        let method = doc["methods"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == "project.decideCommandApproval")
            .unwrap();
        assert_eq!(
            method["params"][0]["schema"]["$ref"],
            "#/components/schemas/DecideCommandApproval"
        );
        assert_eq!(
            schemas["DecideCommandApproval"]["required"],
            json!(["approve", "fingerprint", "kind", "projectId"])
        );
        assert_eq!(
            method["result"]["schema"]["$ref"],
            "#/components/schemas/Project"
        );
    }

    #[test]
    fn methods_with_expected_revision_declare_the_conflict_error() {
        let doc = document();
        let conflict = json!({"$ref": "#/components/errors/revisionConflict"});
        assert_eq!(
            doc["components"]["errors"]["revisionConflict"]["code"],
            1008
        );
        for method in doc["methods"].as_array().unwrap() {
            let input = &method["params"][0]["schema"];
            let schema = match input["$ref"].as_str() {
                Some(reference) => doc.pointer(reference.strip_prefix('#').unwrap()).unwrap(),
                None => input,
            };
            if schema["properties"].get("expectedRevision").is_some()
                || schema["properties"]
                    .get("expectedRepoConfigFingerprint")
                    .is_some()
            {
                assert!(
                    method["errors"]
                        .as_array()
                        .is_some_and(|errors| errors.contains(&conflict)),
                    "{} accepts a revision or fingerprint and must declare revisionConflict (1008)",
                    method["name"],
                );
            }
        }
    }

    #[test]
    fn sha256_matches_fips_180_4_vectors() {
        assert_eq!(
            hex(sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let million_a = vec![b'a'; 1_000_000];
        assert_eq!(
            hex(sha256(&million_a)),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn version_is_derived_from_content_and_ignores_info_version() {
        let doc = document();
        let derived = version();
        assert!(derived.starts_with("sha256:"), "{derived}");
        assert_eq!(derived.len(), "sha256:".len() + 16);
        assert!(
            derived["sha256:".len()..]
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        );
        assert_eq!(doc["info"]["version"], derived);
        assert_eq!(version_for(&doc), derived);

        let mut retagged = doc.clone();
        retagged["info"]["version"] = json!("0.0.0-manual");
        assert_eq!(version_for(&retagged), derived);

        let mut modified = doc.clone();
        modified["methods"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name": "extra.ping"}));
        assert_ne!(version_for(&modified), derived);
    }

    #[test]
    fn canonical_serialization_matches_js_numbers_and_keys() {
        let a = json!({"z": 1, "a": 0, "info": {"title": "T", "version": "old"}});
        let b = json!({"info": {"version": "new", "title": "T"}, "a": -0.0, "z": 1.0});
        assert_eq!(version_for(&a), version_for(&b));
    }

    #[test]
    fn validate_explorer_results() {
        for (method, mut result, required_field) in [
            (
                "explorer.roots",
                json!({
                    "roots": [
                        {
                            "id": "project", "label": "Troupe", "kind": "project", "path": "/project",
                            "machineId": "machine:worker", "branch": "main", "available": true
                        },
                        {
                            "id": "session", "label": "Session", "kind": "session", "path": "/runs/s1",
                            "machineId": "machine:worker", "branch": null, "available": true
                        }
                    ],
                    "defaultRootId": "project"
                }),
                "/roots/0/available",
            ),
            (
                "explorer.list",
                json!({
                    "rootId": "project", "path": "", "truncated": false,
                    "entries": [{
                        "name": ".notes", "path": ".notes", "kind": "symlink",
                        "sizeBytes": null, "hidden": true
                    }]
                }),
                "/entries/0/kind",
            ),
            (
                "explorer.search",
                json!({
                    "rootId": "project", "mode": "contents", "query": "Example",
                    "files": [], "truncated": false,
                    "matches": [{"path": "README", "line": 2, "column": 3, "text": "Usage example"}]
                }),
                "/matches/0/column",
            ),
            (
                "explorer.readFile",
                json!({
                    "rootId": "project", "path": "README", "sizeBytes": 6,
                    "binary": false, "truncated": false, "content": "Example"
                }),
                "/content",
            ),
            (
                "explorer.readFile",
                json!({
                    "rootId": "session", "path": "shot.png", "sizeBytes": 8,
                    "binary": true, "truncated": false, "content": "",
                    "imageMime": "image/png", "imageBase64": "iVBORw0KGgo="
                }),
                "/binary",
            ),
            (
                "explorer.resolvePath",
                json!({
                    "status": "file", "rootId": "session", "path": "delivery.md",
                    "displayPath": "/runs/s1/delivery.md", "machineId": "machine:worker"
                }),
                "/rootId",
            ),
            (
                "explorer.resolvePath",
                json!({
                    "status": "directory", "rootId": "project", "path": "src",
                    "displayPath": "/project/src", "machineId": null
                }),
                "/displayPath",
            ),
            (
                "explorer.resolvePath",
                json!({
                    "status": "archiveFile", "fileId": "file-0", "path": "/runs/s1/delivery.md",
                    "sizeBytes": 128
                }),
                "/fileId",
            ),
            (
                "explorer.resolvePath",
                json!({
                    "status": "archivedUnavailable", "path": "/runs/s1/draft.md",
                    "reason": "This item was removed when the session was archived."
                }),
                "/reason",
            ),
            (
                "explorer.resolvePath",
                json!({
                    "status": "offline", "rootId": "agent:rd", "path": "src/main.rs",
                    "displayPath": "/worktrees/rd/src/main.rs", "machineId": "machine:worker"
                }),
                "/rootId",
            ),
            (
                "explorer.resolvePath",
                json!({
                    "status": "missing", "rootId": null, "path": "absent.md",
                    "displayPath": "absent.md"
                }),
                "/displayPath",
            ),
            (
                "explorer.resolvePath",
                json!({
                    "status": "outsideRoots", "path": "/etc/passwd"
                }),
                "/path",
            ),
        ] {
            validate_result(method, &result).unwrap();
            *result.pointer_mut(required_field).unwrap() = Value::Null;
            assert!(
                validate_result(method, &result).is_err(),
                "{method}: {required_field}"
            );
        }
    }

    #[test]
    fn validate_result_covers_all_registered_methods_and_rejects_drift() {
        let doc = document();
        let methods = doc["methods"].as_array().unwrap();
        let registered = validators();
        assert_eq!(registered.len(), methods.len());
        for entry in methods {
            let name = entry["name"].as_str().unwrap();
            assert!(
                registered.contains_key(name),
                "missing validator for {name}"
            );
        }

        assert!(
            validate_result(
                "skillPack.preview",
                &json!({
                    "commit": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "skills": [{
                        "name": "review",
                        "description": "Review changes",
                        "path": "skills/review",
                        "enabled": false,
                        "conflict": null,
                        "manualOnly": false,
                        "fileCount": 2,
                        "totalBytes": 128,
                        "scriptPaths": ["scripts/check.sh"],
                        "executablePaths": ["scripts/check.sh"],
                        "externalRefs": []
                    }]
                })
            )
            .is_ok()
        );
        assert!(
            validate_result(
                "skillPack.previewUpdate",
                &json!({
                    "packId": "skill-pack:one",
                    "currentCommit": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "targetCommit": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "added": [],
                    "modified": [],
                    "removed": [],
                    "unchangedCount": 1,
                    "newScripts": [],
                    "newExecutables": [],
                    "impactedProfiles": [],
                    "impactedTeams": [],
                    "conflicts": []
                })
            )
            .is_ok()
        );
        assert!(validate_result("client.hello", &Value::Null).is_ok());

        let missing = validate_result("skillPack.preview", &json!({"skills": []})).unwrap_err();
        assert!(missing.contains("skillPack.preview"), "{missing}");
        assert!(missing.contains("commit"), "{missing}");

        let extra = validate_result(
            "skillPack.preview",
            &json!({"commit": "abc", "skills": [], "unexpected": true}),
        )
        .unwrap_err();
        assert!(extra.contains("unexpected"), "{extra}");

        let wrong_unit = validate_result("client.hello", &json!({})).unwrap_err();
        assert!(wrong_unit.contains("client.hello"), "{wrong_unit}");

        let missing_nullable =
            validate_result("conversation.read", &json!({"entries": []})).unwrap_err();
        assert!(
            missing_nullable.contains("nextCursor") || missing_nullable.contains("untagged"),
            "{missing_nullable}"
        );
        assert!(
            validate_result(
                "conversation.read",
                &json!({"entries": [], "nextCursor": null})
            )
            .is_ok()
        );
        let missing_page_cursor =
            validate_result("events.resumePage", &json!({"base64": ""})).unwrap_err();
        assert!(
            missing_page_cursor.contains("nextCursor"),
            "{missing_page_cursor}"
        );
        assert!(
            validate_result(
                "events.resumePage",
                &json!({"base64": "", "nextCursor": null})
            )
            .is_ok()
        );

        let missing_board_cursor = validate_result(
            "board.read",
            &json!({"mode": "events", "throughRev": "1", "eventsPruned": false, "events": []}),
        )
        .unwrap_err();
        assert!(
            missing_board_cursor.contains("nextCursor"),
            "{missing_board_cursor}"
        );
        assert!(
            validate_result(
                "board.read",
                &json!({"mode": "events", "throughRev": "1", "eventsPruned": false, "events": [], "nextCursor": null})
            )
            .is_ok()
        );
        let missing_board_current_cursor = validate_result(
            "board.read",
            &json!({
                "mode": "current",
                "rev": "1",
                "baselineRev": "1",
                "eventsPruned": false,
                "items": [],
                "summary": crate::board::BoardSummary::default(),
                "events": []
            }),
        )
        .unwrap_err();
        assert!(
            missing_board_current_cursor.contains("nextCursor"),
            "{missing_board_current_cursor}"
        );
        assert!(
            validate_result(
                "board.read",
                &json!({
                    "mode": "current",
                    "rev": "1",
                    "baselineRev": "1",
                    "eventsPruned": false,
                    "items": [],
                    "summary": crate::board::BoardSummary::default(),
                    "events": [],
                    "nextCursor": null
                })
            )
            .is_ok()
        );
        assert!(
            serde_json::from_value::<crate::events::Event>(json!({
                "kind": "importLinksProblemChanged"
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<crate::events::Event>(json!({
                "kind": "importLinksProblemChanged",
                "problem": null
            }))
            .is_ok()
        );

        assert!(
            validate_result(
                "conversation.searchFiles",
                &json!({"files": [{"path": "README.md", "kind": "file"}], "truncated": false})
            )
            .is_ok()
        );
        let missing_truncated =
            validate_result("conversation.searchFiles", &json!({"files": []})).unwrap_err();
        assert!(
            missing_truncated.contains("truncated"),
            "{missing_truncated}"
        );

        assert!(
            validate_result(
                "skills.effective",
                &json!({
                    "machineId": "machine:worker",
                    "cli": "codex",
                    "frozen": false,
                    "cachedAt": "2026-01-01T00:00:00Z",
                    "items": [],
                    "codexIndex": {
                        "budgetChars": 12000,
                        "usedChars": 0,
                        "autoCount": 0,
                        "manualCount": 0,
                        "truncatedCount": 0,
                        "previewText": ""
                    }
                })
            )
            .is_ok()
        );
        let missing_cached_at = validate_result(
            "skills.effective",
            &json!({"machineId": "machine:worker", "cli": "claude", "frozen": false, "items": []}),
        )
        .unwrap_err();
        assert!(
            missing_cached_at.contains("cachedAt"),
            "{missing_cached_at}"
        );

        let unknown = validate_result("no.suchMethod", &Value::Null).unwrap_err();
        assert!(unknown.contains("no.suchMethod"), "{unknown}");
        assert!(unknown.contains("openrpc.rs"), "{unknown}");
    }
}
