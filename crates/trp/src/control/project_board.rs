mod agent;
mod approvals;
pub(super) use agent::manager_command;
mod grid;
mod template;
use template::export_template;

use super::{Fault, State, params, project_board_recovery};
use crate::project_collect::hosting::{CADENCE, CI, FIRST_PASS, ISSUES, ReviewRules};
use crate::{
    config::{Catalog, Kind, write_bytes},
    db::Store,
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use troupe_contract::{
    config::TeamRole,
    domain::{DirectoryKind, Health, Manager, Project, Team},
    errors::RevisionConflict,
    events::Event,
    ids::{ManagerId, ProjectId, SessionId, TeamId},
    project_board::{
        ApprovalStatus, BoardPlacement, BoardTemplate, CustomWidget, DeleteWidget, ProjectBoardGet,
        ProjectBoardState, ProjectBoardUndo, SetBoardLayout, SetWidgetPinned, TemplateConflict,
        UpdateIntegrationBranch, UpdateProjectTeam, UpsertWidget,
    },
};

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct BoardFile {
    revision: u64,
    #[serde(default)]
    config_fingerprint: String,
    #[serde(default)]
    custom_widgets: Vec<Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    widget_generations: BTreeMap<String, u64>,
    #[serde(default)]
    builtin_overrides: BTreeMap<String, Value>,
    #[serde(default)]
    layout: Vec<BoardPlacement>,
    #[serde(default)]
    layout_initialized: bool,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    detected_builtins: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    dismissed_builtins: BTreeSet<String>,
    #[serde(default)]
    hosting_layout_initialized: bool,
    #[serde(flatten)]
    extensions: BTreeMap<String, Value>,
}

impl BoardFile {
    fn open(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("Invalid project board file"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(path.parent().context("Missing project board directory")?)?;
                Ok(Self::default())
            }
            Err(error) => Err(error.into()),
        }
    }

    fn fingerprint(&self, project_fingerprint: &str) -> String {
        let mut contents = json!({
            "project": project_fingerprint,
            "customWidgets": self.custom_widgets,
            "builtinOverrides": self.builtin_overrides,
            "layout": self.layout,
            "extensions": self.extensions,
        });
        if !self.widget_generations.is_empty() {
            contents["widgetGenerations"] = json!(self.widget_generations);
        }
        troupe_contract::openrpc::canonical_json_hash(&contents)
    }

    fn initialize_layout(&mut self, project: &Project) -> Result<bool, Fault> {
        let has_hosting = hosted(project);
        if self.layout_initialized {
            if !has_hosting || self.hosting_layout_initialized {
                return Ok(false);
            }
            let mut defaults = Self {
                layout: grid::initial_layout(),
                detected_builtins: self.detected_builtins.clone(),
                ..Self::default()
            };
            sync_optional_placements(&mut defaults)?;
            if self.layout == defaults.layout {
                grid::add_hosting_defaults(&mut self.layout)?;
            }
            self.hosting_layout_initialized = true;
            return Ok(true);
        }
        if self.layout.is_empty()
            && self.custom_widgets.is_empty()
            && self.builtin_overrides.is_empty()
        {
            if !is_git(project) && !has_hosting {
                return Ok(false);
            }
            self.layout = grid::initial_layout();
            if has_hosting {
                grid::add_hosting_defaults(&mut self.layout)?;
            }
        }
        self.layout_initialized = true;
        self.hosting_layout_initialized = has_hosting;
        Ok(true)
    }

    fn review_rules(&self) -> Result<ReviewRules> {
        Ok(self
            .builtin_overrides
            .get(FIRST_PASS)
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    }

    fn populate(
        &self,
        result: &mut ProjectBoardState,
        db: &Connection,
        project: &Project,
    ) -> Result<(), Fault> {
        result.widgets = grid::widgets(self, project)?;
        result.custom_widgets = approvals::widgets(self)?;
        result.layout = self
            .layout
            .iter()
            .filter(|item| match item.widget_id.as_str() {
                ISSUES => hosted(project) && include_issues(project),
                CI | FIRST_PASS | CADENCE => hosted(project),
                _ => true,
            })
            .cloned()
            .collect();
        grid::validate(&result.widgets, &result.layout)?;
        result.snapshots = super::project_metrics::snapshots(
            db,
            project,
            &self.widget_generations,
            self.review_rules()?,
        )?;
        let ids: BTreeSet<_> = result.widgets.iter().map(|widget| &widget.id).collect();
        result.snapshots.retain(|id, _| ids.contains(id));
        Ok(())
    }

    fn upsert_widget(
        &mut self,
        mut widget: CustomWidget,
        placement: Option<grid::Placement>,
        revision: u64,
    ) -> Result<(), Fault> {
        approvals::normalize(&mut widget)?;
        self.store_widget(&widget.id, &widget.modes, json!(&widget), revision);
        if let Some(placement) = placement {
            placement.apply(&mut self.layout, &widget)?;
        }
        Ok(())
    }

    fn store_widget(
        &mut self,
        id: &str,
        modes: &[troupe_contract::project_board::WidgetMode],
        raw: Value,
        revision: u64,
    ) {
        if let Some(previous) = self.custom_widgets.iter_mut().find(|w| w["id"] == id) {
            *previous = raw;
        } else {
            self.widget_generations.insert(id.to_owned(), revision);
            self.custom_widgets.push(raw);
        }
        if let Some(placement) = self.layout.iter_mut().find(|p| p.widget_id == id)
            && !modes.contains(&placement.mode)
        {
            placement.mode = modes[0];
        }
    }

    fn delete_widget(&mut self, id: &str) -> Result<(), Fault> {
        let index = self
            .custom_widgets
            .iter()
            .position(|w| w["id"] == id)
            .ok_or_else(|| Fault::invalid("Only existing custom Widgets can be deleted".into()))?;
        self.custom_widgets.remove(index);
        self.widget_generations.remove(id);
        self.layout.retain(|p| p.widget_id != id);
        Ok(())
    }

    fn event(&self, project: &ProjectId) -> Event {
        Event::ProjectBoardChanged {
            project_id: project.clone(),
            revision: self.revision,
        }
    }

    fn write(&self, path: &Path) -> Result<()> {
        write_bytes(path, &serde_json::to_vec_pretty(self)?)
    }
}

#[derive(Serialize, Deserialize)]
struct UndoSnapshot<B> {
    board: B,
    change: PreviousConfig,
}

#[derive(Serialize, Deserialize)]
enum PreviousConfig {
    Layout,
    Branch(String),
    Roles {
        team: TeamId,
        roles: Vec<TeamRole>,
    },
    SharedTeam {
        manager: ManagerId,
        shared: TeamId,
        copy: TeamId,
    },
}

enum Edit {
    Branch(String),
    Team(ManagerId, Vec<TeamRole>),
    Layout(Vec<BoardPlacement>),
    Pin(String, bool),
    Upsert(CustomWidget, Option<grid::Placement>, Option<SessionId>),
    Delete(String),
    Import(BoardTemplate, TemplateConflict, Option<SessionId>),
    Undo,
}

pub(super) fn request(state: &mut State, method: &str, req: &Value) -> Result<Value, Fault> {
    let (project_id, expected_revision, edit) = match method {
        "project.updateIntegrationBranch" => {
            let input: UpdateIntegrationBranch = params(req)?;
            (
                input.project_id,
                input.expected_revision,
                Edit::Branch(input.integration_branch),
            )
        }
        "project.updateTeam" => {
            let input: UpdateProjectTeam = params(req)?;
            (
                input.project_id,
                input.expected_revision,
                Edit::Team(input.manager_id, input.roles),
            )
        }
        "projectBoard.setLayout" => {
            let input: SetBoardLayout = params(req)?;
            (
                input.project_id,
                input.expected_revision,
                Edit::Layout(input.layout),
            )
        }
        "projectBoard.setPinned" => {
            let input: SetWidgetPinned = params(req)?;
            (
                input.project_id,
                input.expected_revision,
                Edit::Pin(input.widget_id, input.pinned),
            )
        }
        "projectBoard.upsertWidget" => {
            let input: UpsertWidget = params(req)?;
            (
                input.project_id,
                input.expected_revision,
                Edit::Upsert(input.widget, input.pin.then(grid::Placement::default), None),
            )
        }
        "projectBoard.exportTemplate" => {
            let input: troupe_contract::project_board::ExportBoardTemplate = params(req)?;
            return Ok(json!(export_template(
                state,
                &input.project_id,
                input.widget_id.as_deref()
            )?));
        }
        "projectBoard.importTemplate" => {
            let input: troupe_contract::project_board::ImportBoardTemplate = params(req)?;
            (
                input.project_id,
                input.expected_revision,
                Edit::Import(input.template, input.conflict_policy, None),
            )
        }
        "projectBoard.deleteWidget" => {
            let input: DeleteWidget = params(req)?;
            (
                input.project_id,
                input.expected_revision,
                Edit::Delete(input.widget_id),
            )
        }
        "projectBoard.decideApproval" => return approvals::decide(state, params(req)?),
        "projectBoard.undo" => {
            let input: ProjectBoardUndo = params(req)?;
            (input.project_id, input.expected_revision, Edit::Undo)
        }
        "projectBoard.get" => {
            let input: ProjectBoardGet = params(req)?;
            let (_, _, board) = current(state, &input.project_id)?;
            return Ok(json!(board));
        }
        _ => return Err((-32601, "Method not implemented").into()),
    };
    Ok(json!(apply_edit(
        state,
        project_id,
        expected_revision,
        edit
    )?))
}

fn apply_edit(
    state: &mut State,
    project_id: ProjectId,
    expected_revision: u64,
    edit: Edit,
) -> Result<ProjectBoardState, Fault> {
    let (path, mut board, current) = current(state, &project_id)?;
    check_revision(expected_revision, board.revision)?;
    let revision = board
        .revision
        .checked_add(1)
        .context("Project board revision exhausted")?;
    let mut catalog = state.accepted.clone();
    let tx = state.store.db.transaction()?;
    let mut changed = Vec::new();
    let mut origin = None;
    let mut origin_ids = BTreeSet::new();
    let force_pending = matches!(&edit, Edit::Import(..));
    match edit {
        Edit::Undo => {
            let previous = pop_undo(&tx, &project_id)?;
            let branch_changed = matches!(previous.change, PreviousConfig::Branch(_));
            let current_detected = board.detected_builtins.clone();
            restore_config(
                &tx,
                &mut catalog,
                &project_id,
                previous.change,
                &mut changed,
            )?;
            board = previous.board;
            if !branch_changed {
                board.detected_builtins = current_detected;
                sync_optional_placements(&mut board)?;
            }
            board.initialize_layout(&catalog.project(&project_id.0)?)?;
        }
        Edit::Upsert(widget, placement, session) => {
            origin = session;
            origin_ids.insert(widget.id.clone());
            record_undo(&tx, &project_id, &board, PreviousConfig::Layout)?;
            board.upsert_widget(widget, placement, revision)?;
        }
        Edit::Import(template, policy, session) => {
            record_undo(&tx, &project_id, &board, PreviousConfig::Layout)?;
            let (did_change, imported_collectors) = template::merge(
                &mut board,
                &catalog.project(&project_id.0)?,
                &current,
                template,
                policy,
                revision,
            )?;
            if !did_change {
                return Ok(current);
            }
            origin = session;
            origin_ids = imported_collectors;
        }
        Edit::Delete(id) => {
            record_undo(&tx, &project_id, &board, PreviousConfig::Layout)?;
            board.delete_widget(&id)?;
        }
        Edit::Layout(layout) => {
            grid::validate(&current.widgets, &layout)?;
            record_undo(&tx, &project_id, &board, PreviousConfig::Layout)?;
            for id in &board.detected_builtins {
                if !grid::is_optional_builtin(id) {
                    continue;
                }
                if layout.iter().any(|item| item.widget_id == *id) {
                    board.dismissed_builtins.remove(id);
                } else if board.layout.iter().any(|item| item.widget_id == *id) {
                    board.dismissed_builtins.insert(id.clone());
                }
            }
            board.layout = layout;
            board.layout_initialized = true;
        }
        Edit::Pin(id, pinned) => {
            let widget = current
                .widgets
                .iter()
                .find(|widget| widget.id == id)
                .ok_or_else(|| Fault::invalid(format!("Unknown Widget {id}")))?;
            record_undo(&tx, &project_id, &board, PreviousConfig::Layout)?;
            grid::pin(&mut board.layout, widget, pinned)?;
            if grid::is_optional_builtin(&id) {
                if pinned {
                    board.dismissed_builtins.remove(&id);
                } else {
                    board.dismissed_builtins.insert(id);
                }
            }
            board.layout_initialized = true;
        }
        Edit::Branch(branch) => {
            if super::org_publish::invalid_branch_name(&branch) {
                return Err(Fault::invalid(
                    "integrationBranch must be a valid Git branch name.".into(),
                ));
            }
            let previous = update_branch(&mut catalog, &project_id, branch, &mut changed)?;
            record_undo(&tx, &project_id, &board, PreviousConfig::Branch(previous))?;
        }
        Edit::Team(manager, roles) => {
            let previous = update_team(&mut catalog, &project_id, &manager, roles, &mut changed)?;
            record_undo(&tx, &project_id, &board, previous)?;
        }
    }
    board.revision = revision;
    if !changed.is_empty() {
        catalog.restore_checks(&tx, state.skill_sync.local())?;
        Store::reconcile_config_in(&tx, &catalog, &state.installed_defaults)?;
    }
    let mut result = view(&catalog, &tx, &project_id, revision)?;
    board.populate(&mut result, &tx, &catalog.project(&project_id.0)?)?;
    let changes = approvals::reconcile(&result.custom_widgets, &result.approvals, |id| {
        if origin_ids.contains(id) {
            (force_pending, origin.as_ref())
        } else {
            (false, None)
        }
    });
    approvals::apply(&tx, &project_id, changes)?;
    result.approvals = approvals::read(&tx, &project_id)?;
    result.diagnostics =
        super::custom_metrics::diagnostics(&tx, &project_id, &board.widget_generations)?;
    board.config_fingerprint = board.fingerprint(&project_fingerprint(&result));
    let mut paths = catalog.changed_paths(&state.accepted, &changed)?;
    paths.push(path.clone());
    let latest = project_board_recovery::commit(
        &state.data,
        &state.config,
        tx,
        &board.event(&project_id),
        paths,
        || {
            catalog.commit_changes(&state.accepted, &changed)?;
            Ok(board.write(&path)?)
        },
    )?;
    if !changed.is_empty() {
        state.installed_defaults.clear();
        state.accepted = catalog;
        state.config_epoch = state.config_epoch.wrapping_add(1);
    }
    state.changes.send_replace(latest);
    Ok(result)
}

fn field_error(path: &str, reason: &str) -> Fault {
    Fault {
        data: Some(
            json!({"kind":"schema_mismatch", "fieldErrors":[{"path":path,"message":reason}]}),
        ),
        ..Fault::invalid(format!("{path}: {reason}"))
    }
}

fn check_revision(expected_revision: u64, revision: u64) -> Result<(), Fault> {
    if expected_revision != revision {
        return Err(Fault {
            subject: None,
            code: 1008,
            message: RevisionConflict::MESSAGE.into(),
            data: Some(json!(RevisionConflict {
                current_revision: revision
            })),
        });
    }
    Ok(())
}

pub(super) fn approved_widgets(
    state: &mut State,
    project: &ProjectId,
) -> Result<Vec<(CustomWidget, String, u64)>, Fault> {
    state.accepted.project(&project.0)?;
    project_board_recovery::recover(&state.data, &state.config)?;
    let mut board = BoardFile::open(&state.accepted.project_board_path(&project.0))?;
    let mut widgets = approvals::widgets(&board)?;
    let mut stored = approvals::read(&state.store.db, project)?;
    if !approvals::changes(&widgets, &stored).is_empty() {
        let (_, reconciled, view) = current(state, project)?;
        board = reconciled;
        widgets = view.custom_widgets;
        stored = view.approvals;
    }
    let mut approved: BTreeMap<_, _> = stored
        .into_iter()
        .filter(|a| a.status == ApprovalStatus::Approved)
        .map(|a| (a.widget_id, a.fingerprint))
        .collect();
    Ok(widgets
        .into_iter()
        .filter_map(|w| {
            let generation = board
                .widget_generations
                .get(&w.id)
                .copied()
                .unwrap_or_default();
            approved
                .remove(&w.id)
                .map(|fingerprint| (w, fingerprint, generation))
        })
        .collect())
}

fn project_fingerprint(view: &ProjectBoardState) -> String {
    let managers: BTreeMap<_, _> = view
        .managers
        .iter()
        .map(|manager| (&manager.id.0, &manager.config.default_team_id.0))
        .collect();
    troupe_contract::openrpc::canonical_json_hash(&json!({
        "integrationBranch": view.integration_branch,
        "managers": managers,
        "teams": view.teams,
    }))
}

fn sync_optional_placements(board: &mut BoardFile) -> Result<bool, Fault> {
    let mut changed = false;
    let before_len = board.layout.len();
    board.layout.retain(|tile| {
        !grid::is_optional_builtin(&tile.widget_id)
            || board.detected_builtins.contains(&tile.widget_id)
    });
    if board.layout.len() != before_len {
        changed = true;
    }
    for builtin in &grid::OPTIONAL_BUILTINS {
        if builtin.default_pinned
            && board.detected_builtins.contains(builtin.id)
            && !board.dismissed_builtins.contains(builtin.id)
            && !board.layout.iter().any(|tile| tile.widget_id == builtin.id)
        {
            grid::place_sized(&mut board.layout, builtin.id, builtin.modes[0], 2, 2)?;
            board.layout_initialized = true;
            changed = true;
        }
    }
    Ok(changed)
}

pub(super) fn reconcile_detected(
    state: &mut State,
    project: &ProjectId,
    detected: &BTreeSet<String>,
) -> Result<bool, Fault> {
    let (path, mut board, result) = current(state, project)?;
    let mut changed = false;
    if board.detected_builtins != *detected {
        board.detected_builtins = detected.clone();
        changed = true;
    }
    if sync_optional_placements(&mut board)? {
        changed = true;
    }
    if changed {
        board.revision = board
            .revision
            .checked_add(1)
            .context("Project board revision exhausted")?;
        board.config_fingerprint = board.fingerprint(&project_fingerprint(&result));
        let tx = state.store.db.transaction()?;
        let latest = project_board_recovery::commit(
            &state.data,
            &state.config,
            tx,
            &board.event(project),
            vec![path.clone()],
            || Ok(board.write(&path)?),
        )?;
        state.changes.send_replace(latest);
    }
    Ok(changed)
}

pub(super) fn review_rules(catalog: &Catalog, project: &ProjectId) -> Result<ReviewRules> {
    BoardFile::open(&catalog.project_board_path(&project.0))?.review_rules()
}

fn hosted(project: &Project) -> bool {
    crate::delivery_probe::remote(&project.config.hosting_url).is_some()
}

pub(super) fn include_issues(project: &Project) -> bool {
    let Some(tracker) = project
        .config
        .tracker_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    else {
        return true;
    };
    let Some((host, path)) = crate::delivery_probe::remote(&project.config.hosting_url) else {
        return false;
    };
    let Ok(tracker) = url::Url::parse(tracker) else {
        return false;
    };
    let Ok(repository) = url::Url::parse(&format!("{}://{host}/{path}", tracker.scheme())) else {
        return false;
    };
    let issues = tracker.path().trim_end_matches('/');
    matches!(tracker.scheme(), "https" | "http")
        && tracker.origin() == repository.origin()
        && issues
            .strip_suffix("/-/issues")
            .or_else(|| issues.strip_suffix("/issues"))
            == Some(repository.path())
}

pub(super) fn is_git(project: &Project) -> bool {
    match project.directory_kind {
        Some(kind) => kind == DirectoryKind::Git,
        None => {
            !project.config.repository.trim().is_empty()
                || !project.config.integration_branch.trim().is_empty()
                || !project.config.hosting_url.trim().is_empty()
                || !matches!(project.hosting_access, Health::Unsupported)
        }
    }
}

fn current(
    state: &mut State,
    project: &ProjectId,
) -> Result<(PathBuf, BoardFile, ProjectBoardState), Fault> {
    project_board_recovery::recover(&state.data, &state.config)?;
    state.read_config()?;
    let path = state.accepted.project_board_path(&project.0);
    let mut board = BoardFile::open(&path)?;
    let mut result = view(&state.accepted, &state.store.db, project, 0)?;
    let config = project_fingerprint(&result);
    let previous = board.fingerprint(&config);
    let legacy = board.config_fingerprint == config
        || board.config_fingerprint.is_empty()
        || (board.config_fingerprint.len() == 16
            && board
                .config_fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()));
    let edited = !legacy && board.config_fingerprint != previous;
    let project_config = state.accepted.project(&project.0)?;
    let initialized = board.initialize_layout(&project_config)?;
    board.populate(&mut result, &state.store.db, &project_config)?;
    board.config_fingerprint = if initialized {
        board.fingerprint(&config)
    } else {
        previous
    };
    let changes = approvals::changes(&result.custom_widgets, &result.approvals);
    if edited {
        board.revision = board
            .revision
            .checked_add(1)
            .context("Project board revision exhausted")?;
        let declared: BTreeSet<_> = result.custom_widgets.iter().map(|w| &w.id).collect();
        board
            .widget_generations
            .retain(|id, _| declared.contains(id));
        for widget in &result.custom_widgets {
            if !result.approvals.iter().any(|a| a.widget_id == widget.id) {
                board
                    .widget_generations
                    .insert(widget.id.clone(), board.revision);
                result.snapshots.remove(&widget.id);
            }
        }
        board.config_fingerprint = board.fingerprint(&config);
        let tx = state.store.db.transaction()?;
        tx.execute(
            "DELETE FROM project_board_undo WHERE project_id=?1",
            [&project.0],
        )?;
        approvals::apply(&tx, project, changes)?;
        result.approvals = approvals::read(&tx, project)?;
        let latest = project_board_recovery::commit(
            &state.data,
            &state.config,
            tx,
            &board.event(project),
            vec![path.clone()],
            || Ok(board.write(&path)?),
        )?;
        result.undo_depth = 0;
        state.changes.send_replace(latest);
    } else {
        if initialized || legacy {
            board.write(&path)?;
        }
        if !changes.is_empty() {
            let tx = state.store.db.transaction()?;
            approvals::apply(&tx, project, changes)?;
            result.approvals = approvals::read(&tx, project)?;
            let latest = crate::db::latest_from(&tx)?;
            tx.commit()?;
            state.changes.send_replace(latest);
        }
    }
    result.diagnostics =
        super::custom_metrics::diagnostics(&state.store.db, project, &board.widget_generations)?;
    result.revision = board.revision;
    Ok((path, board, result))
}

fn view(
    catalog: &Catalog,
    db: &Connection,
    project_id: &ProjectId,
    revision: u64,
) -> Result<ProjectBoardState, Fault> {
    let project = catalog.project(&project_id.0)?;
    let managers = catalog.project_managers(project_id)?;
    let team_ids: BTreeSet<_> = managers
        .iter()
        .map(|manager| &manager.config.default_team_id.0)
        .collect();
    let mut teams = Vec::new();
    for id in team_ids {
        match catalog.team(id) {
            Ok(team) => teams.push(team),
            Err(fault) if fault.code == -32004 => continue,
            Err(fault) => return Err(fault),
        }
    }
    let undo_depth = db.query_row(
        "SELECT count(*) FROM project_board_undo WHERE project_id=?1",
        [&project_id.0],
        |row| row.get(0),
    )?;
    Ok(ProjectBoardState {
        project_id: project_id.clone(),
        revision,
        undo_depth,
        integration_branch: project.config.integration_branch,
        managers,
        teams,
        widgets: Vec::new(),
        layout: Vec::new(),
        snapshots: BTreeMap::new(),
        custom_widgets: Vec::new(),
        approvals: approvals::read(db, project_id)?,
        diagnostics: BTreeMap::new(),
    })
}

fn record_undo(
    tx: &Transaction<'_>,
    project: &ProjectId,
    board: &BoardFile,
    change: PreviousConfig,
) -> Result<()> {
    let snapshot = serde_json::to_string(&UndoSnapshot { board, change })?;
    tx.execute(
        "INSERT INTO project_board_undo(project_id,revision,snapshot) VALUES(?1,?2,?3)",
        params![project.0, board.revision, snapshot],
    )?;
    tx.execute(
        "DELETE FROM project_board_undo WHERE project_id=?1 AND revision IN (
          SELECT revision FROM project_board_undo WHERE project_id=?1 ORDER BY revision DESC LIMIT -1 OFFSET 10
        )", [&project.0],
    )?;
    Ok(())
}

fn pop_undo(tx: &Transaction<'_>, project: &ProjectId) -> Result<UndoSnapshot<BoardFile>, Fault> {
    let (revision, snapshot) = tx.query_row(
        "SELECT revision,snapshot FROM project_board_undo WHERE project_id=?1 ORDER BY revision DESC LIMIT 1",
        [&project.0], |row| Ok((row.get::<_,u64>(0)?, row.get::<_,String>(1)?)),
    ).optional()?.ok_or_else(|| Fault::invalid("No project board change to undo".into()))?;
    tx.execute(
        "DELETE FROM project_board_undo WHERE project_id=?1 AND revision=?2",
        params![project.0, revision],
    )?;
    Ok(serde_json::from_str(&snapshot).context("Invalid project board undo snapshot")?)
}

fn update_branch(
    catalog: &mut Catalog,
    project: &ProjectId,
    branch: String,
    changed: &mut Vec<String>,
) -> Result<String, Fault> {
    let mut value = catalog.project(&project.0)?;
    let previous = std::mem::replace(&mut value.config.integration_branch, branch);
    update(catalog, Kind::Project, &project.0, value.config, changed)?;
    Ok(previous)
}

fn update(
    catalog: &mut Catalog,
    kind: Kind,
    id: &str,
    config: impl Serialize,
    changed: &mut Vec<String>,
) -> Result<(), Fault> {
    catalog.run_without_write(kind, "update", &json!({"id":id,"config":config}))?;
    changed.push(id.to_owned());
    Ok(())
}

fn update_team(
    catalog: &mut Catalog,
    project: &ProjectId,
    manager_id: &ManagerId,
    roles: Vec<TeamRole>,
    changed: &mut Vec<String>,
) -> Result<PreviousConfig, Fault> {
    let mut manager = project_manager(catalog, project, manager_id)?;
    let mut team = catalog.team(&manager.config.default_team_id.0)?;
    if let Some(owner) = &team.project_id {
        if owner != project {
            return Err(Fault::invalid("Team belongs to another Project".into()));
        }
        let previous_roles = std::mem::replace(&mut team.config.roles, roles);
        update(catalog, Kind::Team, &team.id.0, team.config, changed)?;
        return Ok(PreviousConfig::Roles {
            team: team.id,
            roles: previous_roles,
        });
    }
    team.config.roles = roles;
    let created = catalog.run_without_write(
        Kind::Team,
        "create",
        &json!({"projectId":project,"config":team.config}),
    )?;
    let copy: Team = serde_json::from_value(created).context("Invalid private Team")?;
    changed.push(copy.id.0.clone());
    manager.config.default_team_id = copy.id.clone();
    update(
        catalog,
        Kind::Manager,
        &manager.id.0,
        manager.config,
        changed,
    )?;
    Ok(PreviousConfig::SharedTeam {
        manager: manager.id,
        shared: team.id,
        copy: copy.id,
    })
}

fn project_manager(
    catalog: &Catalog,
    project: &ProjectId,
    id: &ManagerId,
) -> Result<Manager, Fault> {
    let manager = catalog.manager(&id.0)?;
    if manager.project_id != *project {
        return Err(Fault::invalid("Manager belongs to another Project".into()));
    }
    Ok(manager)
}

fn restore_config(
    tx: &Transaction<'_>,
    catalog: &mut Catalog,
    project: &ProjectId,
    previous: PreviousConfig,
    changed: &mut Vec<String>,
) -> Result<(), Fault> {
    match previous {
        PreviousConfig::Layout => (),
        PreviousConfig::Branch(branch) => {
            update_branch(catalog, project, branch, changed)?;
        }
        PreviousConfig::Roles { team, roles } => {
            let mut team = catalog.team(&team.0)?;
            if team.project_id.as_ref() != Some(project) {
                return Err(Fault::invalid(
                    "Expected a private Team owned by this Project".into(),
                ));
            }
            team.config.roles = roles;
            update(catalog, Kind::Team, &team.id.0, team.config, changed)?;
        }
        PreviousConfig::SharedTeam {
            manager,
            shared,
            copy,
        } => {
            let mut manager = project_manager(catalog, project, &manager)?;
            if manager.config.default_team_id != copy {
                return Err(Fault::invalid("Manager's team has changed".into()));
            }
            manager.config.default_team_id = shared;
            update(
                catalog,
                Kind::Manager,
                &manager.id.0,
                manager.config,
                changed,
            )?;
            let session_uses_copy: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM runtime_entities WHERE kind='session' AND json_extract(value,'$.teamId')=?1)",
                [&copy.0], |row| row.get(0),
            )?;
            if !session_uses_copy
                && catalog
                    .project_managers(project)?
                    .iter()
                    .all(|manager| manager.config.default_team_id != copy)
            {
                catalog.prepare_delete(Kind::Team, &copy.0)?;
                changed.push(copy.0);
            }
        }
    }
    Ok(())
}
