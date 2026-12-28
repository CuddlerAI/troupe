mod agent;
mod approvals;
pub(super) use agent::manager_command;
pub(super) use approvals::approve_widgets;
mod grid;
mod template;
use template::export_template;

use super::{
    Fault, State, params, project_board_recovery,
    repo_config::{self, Save, Shared},
};
use crate::project_collect::hosting::{CADENCE, CI, FIRST_PASS, ISSUES, ReviewRules};
use crate::{
    config::{Catalog, Kind, write_bytes},
    db::Store,
};
use anyhow::{Context, Result};
use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use troupe_contract::{
    config::TeamRole,
    domain::{DirectoryKind, Health, Manager, Project},
    errors::RevisionConflict,
    events::Event,
    ids::{ManagerId, ProjectId, SessionId, TeamId},
    project_board::{
        ApprovalStatus, BoardChangeKind, BoardHistoryEntry, BoardPlacement, BoardTemplate,
        BoardWidget, CustomWidget, DeleteWidget, ProjectBoardGet, ProjectBoardState,
        ProjectBoardUndo, SetBoardLayout, SetWidgetPinned, TemplateConflict,
        UpdateIntegrationBranch, UpdateProjectTeam, UpsertWidget, WidgetMode,
    },
};

#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct BoardFile {
    revision: u64,
    #[serde(default)]
    config_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo_dashboard: Option<String>,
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

    fn sync_repo(&mut self, catalog: &Catalog, id: &str) -> Result<bool, Fault> {
        let Some(files) = catalog.repo_files(id) else {
            return Ok(false);
        };
        let raw = files.get("dashboard.json");
        let fingerprint = Some(troupe_contract::openrpc::canonical_sha256(&json!(raw)));
        if self.repo_dashboard == fingerprint {
            return Ok(false);
        }
        let template: BoardTemplate = match raw {
            Some(s) => serde_json::from_str(s).context("Invalid dashboard.json")?,
            None => BoardTemplate {
                schema_version: 1,
                widgets: vec![],
                layout: None,
            },
        };
        template::check_credentials(&template)?;
        let mut ids = BTreeSet::new();
        for widget in &template.widgets {
            if widget.id().trim().is_empty()
                || widget.id().starts_with("builtin:")
                || !ids.insert(widget.id())
            {
                return Err(field_error(
                    "dashboard.json",
                    "Invalid or duplicate Widget ID",
                ));
            }
        }
        self.custom_widgets = template.widgets.iter().map(|w| json!(w)).collect();
        self.layout_initialized = template.layout.is_some();
        self.layout = template.layout.unwrap_or_default();
        self.repo_dashboard = fingerprint;
        let widgets = grid::known_widgets(self)?;
        approvals::widgets(self)?;
        grid::validate(&widgets, &self.layout)?;
        Ok(true)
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

    fn widget_active(&self, project: &Project, id: &str) -> bool {
        match id {
            ISSUES => hosted(project) && include_issues(project),
            CI | FIRST_PASS | CADENCE => hosted(project),
            id if grid::is_optional_builtin(id) => self.detected_builtins.contains(id),
            _ => true,
        }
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
            .filter(|item| self.widget_active(project, &item.widget_id))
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
    #[serde(default)]
    post_revision: Option<u64>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    created_at: Option<i64>,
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

impl PreviousConfig {
    fn kind(&self) -> BoardChangeKind {
        match self {
            Self::Layout => BoardChangeKind::Layout,
            Self::Branch(_) => BoardChangeKind::Branch,
            Self::Roles { .. } | Self::SharedTeam { .. } => BoardChangeKind::Team,
        }
    }

    fn fallback_label(&self) -> &'static str {
        match self {
            Self::Layout => "Updated board layout",
            Self::Branch(_) => "Updated integration branch",
            Self::Roles { .. } | Self::SharedTeam { .. } => "Updated Team",
        }
    }
}

enum Edit {
    Branch(String),
    Team(ManagerId, Vec<TeamRole>),
    Layout(Vec<BoardPlacement>),
    Pin(String, bool),
    Upsert(CustomWidget, Option<grid::Placement>, Option<SessionId>),
    Delete(String),
    Import(BoardTemplate, TemplateConflict, Option<SessionId>),
    Undo(u8),
}

fn now_millis() -> Option<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
}

fn widget_title<'a>(widgets: &'a [BoardWidget], id: &'a str) -> &'a str {
    widgets
        .iter()
        .find(|widget| widget.id == id)
        .map(|widget| widget.title.as_str())
        .unwrap_or(id)
}

fn widget_mode_label(mode: WidgetMode) -> &'static str {
    match mode {
        WidgetMode::Kpi => "kpi",
        WidgetMode::Progress => "progress",
        WidgetMode::Line => "line",
        WidgetMode::Bar => "bar",
        WidgetMode::Table => "table",
        WidgetMode::Heatmap => "heatmap",
    }
}

fn describe_layout_change(
    previous: &[BoardPlacement],
    next: &[BoardPlacement],
    widgets: &[BoardWidget],
) -> String {
    let old_by_id: BTreeMap<&str, &BoardPlacement> = previous
        .iter()
        .map(|tile| (tile.widget_id.as_str(), tile))
        .collect();
    let new_by_id: BTreeMap<&str, &BoardPlacement> = next
        .iter()
        .map(|tile| (tile.widget_id.as_str(), tile))
        .collect();
    if old_by_id.len() != new_by_id.len() || !new_by_id.keys().all(|id| old_by_id.contains_key(id))
    {
        return "Updated Widget layout".to_owned();
    }
    let mut changed: Vec<(&BoardPlacement, &BoardPlacement)> = new_by_id
        .iter()
        .filter_map(|(id, after)| {
            let before = old_by_id[id];
            (before != *after).then_some((before, *after))
        })
        .collect();
    changed.sort_by_key(|(before, _)| (before.y, before.x, before.widget_id.as_str()));
    match changed.as_slice() {
        [(before, after)] => {
            let title = widget_title(widgets, &after.widget_id);
            let size_changed = before.w != after.w || before.h != after.h;
            let pos_changed = before.x != after.x || before.y != after.y;
            let mode_changed = before.mode != after.mode;
            if mode_changed && !size_changed && !pos_changed {
                format!(
                    "Changed \"{title}\" view to {}",
                    widget_mode_label(after.mode)
                )
            } else if size_changed {
                format!("Resized \"{title}\" to {}×{}", after.w, after.h)
            } else if pos_changed {
                format!("Moved \"{title}\"")
            } else {
                "Updated Widget layout".to_owned()
            }
        }
        [(before_a, after_a), (before_b, after_b)] => {
            let same_shape_a =
                before_a.w == after_a.w && before_a.h == after_a.h && before_a.mode == after_a.mode;
            let same_shape_b =
                before_b.w == after_b.w && before_b.h == after_b.h && before_b.mode == after_b.mode;
            let moved_a = before_a.x != after_a.x || before_a.y != after_a.y;
            let moved_b = before_b.x != after_b.x || before_b.y != after_b.y;
            let order_swapped = (before_a.y, before_a.x) < (before_b.y, before_b.x)
                && (after_a.y, after_a.x) > (after_b.y, after_b.x);
            let exact_swap = before_a.x == after_b.x
                && before_a.y == after_b.y
                && before_b.x == after_a.x
                && before_b.y == after_a.y;
            if same_shape_a && same_shape_b && moved_a && moved_b && (exact_swap || order_swapped) {
                format!(
                    "Reordered \"{}\" and \"{}\"",
                    widget_title(widgets, &before_a.widget_id),
                    widget_title(widgets, &before_b.widget_id)
                )
            } else {
                "Updated Widget layout".to_owned()
            }
        }
        _ => "Updated Widget layout".to_owned(),
    }
}

pub(super) async fn request(state: &Shared, method: &str, req: &Value) -> Result<Value, Fault> {
    let mut confirm_paths = false;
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
            confirm_paths = input.confirm_repo_config_paths.unwrap_or(false);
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
            confirm_paths = input.confirm_repo_config_paths.unwrap_or(false);
            (
                input.project_id,
                input.expected_revision,
                Edit::Upsert(input.widget, input.pin.then(grid::Placement::default), None),
            )
        }
        "projectBoard.exportTemplate" => {
            let input: troupe_contract::project_board::ExportBoardTemplate = params(req)?;
            return Ok(json!(export_template(
                &mut state.borrow_mut(),
                &input.project_id,
                input.widget_id.as_deref()
            )?));
        }
        "projectBoard.importTemplate" => {
            let input: troupe_contract::project_board::ImportBoardTemplate = params(req)?;
            confirm_paths = input.confirm_repo_config_paths.unwrap_or(false);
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
        "projectBoard.decideApproval" => {
            return approvals::decide(&mut state.borrow_mut(), params(req)?);
        }
        "projectBoard.undo" => {
            let input: ProjectBoardUndo = params(req)?;
            confirm_paths = input.confirm_repo_config_paths.unwrap_or(false);
            (
                input.project_id,
                input.expected_revision,
                Edit::Undo(input.steps.unwrap_or(1)),
            )
        }
        "projectBoard.get" => {
            let input: ProjectBoardGet = params(req)?;
            let (_, _, board) = current(&mut state.borrow_mut(), &input.project_id)?;
            return Ok(json!(board));
        }
        _ => return Err((-32601, "Method not implemented").into()),
    };
    Ok(json!(
        apply_edit(state, project_id, expected_revision, edit, confirm_paths).await?
    ))
}

enum History {
    Keep,
    Push(PreviousConfig, String),
    Pop(Vec<(u64, String)>),
}

struct BoardEdit {
    path: PathBuf,
    project_id: ProjectId,
    original: BoardFile,
    board: BoardFile,
    history: History,
    origin: Option<SessionId>,
    origin_ids: BTreeSet<String>,
    force_pending: bool,
}

async fn apply_edit(
    shared: &Shared,
    project_id: ProjectId,
    expected_revision: u64,
    edit: Edit,
    confirm_paths: bool,
) -> Result<ProjectBoardState, Fault> {
    repo_config::serialized(shared, project_id.0.clone(), async move |shared, reply| {
        let (save, plan) = {
            let mut state = shared.borrow_mut();
            let (path, board, current) = current(&mut state, &project_id)?;
            check_revision(expected_revision, board.revision)?;
            let Some(prepared) = prepare_edit(&state, path, board, &current, edit, confirm_paths)?
            else {
                return Ok(current);
            };
            prepared
        };
        save.commit(shared, reply, move |state, catalog, changed| {
            plan.commit(state, catalog, changed)
        })
        .await
    })
    .await
}

fn prepare_edit(
    state: &State,
    path: PathBuf,
    mut board: BoardFile,
    current: &ProjectBoardState,
    edit: Edit,
    confirm_paths: bool,
) -> Result<Option<(Save, BoardEdit)>, Fault> {
    let project_id = current.project_id.clone();
    let original = board.clone();
    let revision = board
        .revision
        .checked_add(1)
        .context("Project board revision exhausted")?;
    let mut catalog = state.accepted.clone();
    let repo = catalog.repo_files(&project_id.0).is_some();
    let old_dashboard = repo.then(|| json!([board.custom_widgets, board.layout]));
    let history;
    let mut changed = Vec::new();
    let mut origin = None;
    let mut origin_ids = BTreeSet::new();
    let force_pending = matches!(&edit, Edit::Import(..));
    match edit {
        Edit::Undo(steps) => {
            let snapshots = read_undo_steps(&state.store.db, &project_id, steps)?;
            let current_detected = board.detected_builtins.clone();
            let mut branch_changed = false;
            let mut target_board = None;
            for (_, raw) in &snapshots {
                let previous: UndoSnapshot<BoardFile> =
                    serde_json::from_str(raw).context("Invalid project board undo snapshot")?;
                branch_changed |= matches!(previous.change, PreviousConfig::Branch(_));
                restore_config(&mut catalog, &project_id, previous.change, &mut changed)?;
                target_board = Some(previous.board);
            }
            history = History::Pop(snapshots);
            board = target_board.context("Missing undo board snapshot")?;
            if !repo {
                board.repo_dashboard = None;
            }
            if !branch_changed {
                board.detected_builtins = current_detected;
                sync_optional_placements(&mut board)?;
            }
            board.initialize_layout(&catalog.project(&project_id.0)?)?;
        }
        Edit::Upsert(widget, placement, session) => {
            origin = session;
            origin_ids.insert(widget.id.clone());
            let summary = format!("Updated widget \"{}\"", widget.title);
            history = History::Push(PreviousConfig::Layout, summary);
            board.upsert_widget(widget, placement, revision)?;
        }
        Edit::Import(template, policy, session) => {
            history = History::Push(PreviousConfig::Layout, "Imported board template".to_owned());
            let (did_change, imported_collectors) = template::merge(
                &mut board,
                &catalog.project(&project_id.0)?,
                current,
                template,
                policy,
                revision,
            )?;
            if !did_change {
                return Ok(None);
            }
            origin = session;
            origin_ids = imported_collectors;
        }
        Edit::Delete(id) => {
            let summary = format!("Removed widget \"{}\"", widget_title(&current.widgets, &id));
            history = History::Push(PreviousConfig::Layout, summary);
            board.delete_widget(&id)?;
        }
        Edit::Layout(mut layout) => {
            grid::validate(&current.widgets, &layout)?;
            let summary = describe_layout_change(&current.layout, &layout, &current.widgets);
            history = History::Push(PreviousConfig::Layout, summary);
            if repo && board.layout.len() != current.layout.len() {
                let project = catalog.project(&project_id.0)?;
                for (index, tile) in board.layout.iter().enumerate() {
                    if !board.widget_active(&project, &tile.widget_id) {
                        layout.insert(index.min(layout.len()), tile.clone());
                    }
                }
                grid::validate(&grid::known_widgets(&board)?, &layout)?;
            }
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
            let summary = format!(
                "{} \"{}\"",
                if pinned { "Added" } else { "Removed" },
                widget.title
            );
            history = History::Push(PreviousConfig::Layout, summary);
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
            if crate::prepare::invalid_branch_name(&branch) {
                return Err(Fault::invalid(
                    "integrationBranch must be a valid Git branch name.".into(),
                ));
            }
            let summary = format!("Changed branch to {branch}");
            let previous = update_branch(&mut catalog, &project_id, branch, &mut changed)?;
            history = History::Push(PreviousConfig::Branch(previous), summary);
        }
        Edit::Team(manager, roles) => {
            let (previous, team_name) =
                update_team(&mut catalog, &project_id, &manager, roles, &mut changed)?;
            let summary = if team_name.trim().is_empty() {
                "Updated Team".to_owned()
            } else {
                format!("Updated Team \"{team_name}\"")
            };
            history = History::Push(previous, summary);
        }
    }
    for id in changed.iter().filter(|id| id.starts_with("team:")) {
        let roles = catalog.team(id)?.config.roles;
        super::sessions::check_profile_order(
            state,
            &catalog,
            &project_id,
            roles.into_iter().flat_map(|role| role.cli_order),
        )?;
    }
    board.revision = revision;
    if let Some(old_dashboard) = old_dashboard {
        let dashboard = if old_dashboard != json!([board.custom_widgets, board.layout]) {
            Some(
                serde_json::from_value(
                    json!({"schemaVersion":1,"widgets":board.custom_widgets,"layout":board.layout}),
                )
                .context("Invalid dashboard template")?,
            )
        } else {
            None
        };
        catalog.project_repo_changes(
            &state.accepted,
            &project_id.0,
            &mut changed,
            dashboard,
            confirm_paths,
        )?;
        board.repo_dashboard = catalog.repo_files(&project_id.0).map(|files| {
            troupe_contract::openrpc::canonical_sha256(&json!(files.get("dashboard.json")))
        });
    }
    let save = Save::prepare(
        state,
        &state.accepted,
        catalog,
        changed,
        &project_id.0,
        original.revision,
    )?;
    Ok(Some((
        save,
        BoardEdit {
            path,
            project_id,
            original,
            board,
            history,
            origin,
            origin_ids,
            force_pending,
        },
    )))
}

impl BoardEdit {
    fn commit(
        self,
        state: &mut State,
        mut catalog: Catalog,
        changed: Vec<String>,
    ) -> Result<ProjectBoardState, Fault> {
        let Self {
            path,
            project_id,
            original,
            mut board,
            history,
            origin,
            origin_ids,
            force_pending,
        } = self;
        let live = BoardFile::open(&path)?;
        if live != original {
            return Err(crate::config::repo::conflict(live.revision));
        }
        let revision = board.revision;
        let tx = state.store.db.transaction()?;
        match history {
            History::Keep => {}
            History::Push(previous, summary) => {
                record_undo(&tx, &project_id, &original, previous, revision, summary)?
            }
            History::Pop(rows) => {
                for (rev, raw) in rows {
                    let deleted = tx.execute(
                        "DELETE FROM project_board_undo WHERE project_id=?1 AND revision=?2 AND snapshot=?3",
                        params![project_id.0, rev, raw],
                    )?;
                    if deleted != 1 {
                        return Err(crate::config::repo::conflict(live.revision));
                    }
                }
            }
        }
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
    if board.sync_repo(&state.accepted, &project.0)? {
        board = current(state, project)?.1;
    }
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

pub(crate) fn migrated_board(
    db: &Connection,
    previous: &Catalog,
    current: &Catalog,
    project: &ProjectId,
) -> Result<Option<(PathBuf, Vec<u8>)>, Fault> {
    let path = current.project_board_path(&project.0);
    if !path.try_exists().context("Check Project board")? {
        return Ok(None);
    }
    let mut board = BoardFile::open(&path)?;
    let old = project_fingerprint(&view(previous, db, project, board.revision)?);
    if board.config_fingerprint != board.fingerprint(&old) && board.config_fingerprint != old {
        return Ok(None);
    }
    let new = project_fingerprint(&view(current, db, project, board.revision)?);
    board.config_fingerprint = board.fingerprint(&new);
    Ok(Some((
        path,
        serde_json::to_vec_pretty(&board).context("Encode Project board")?,
    )))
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
    let before_len = board.layout.len();
    if board.repo_dashboard.is_none() {
        board.layout.retain(|tile| {
            !grid::is_optional_builtin(&tile.widget_id)
                || board.detected_builtins.contains(&tile.widget_id)
        });
    }
    let mut changed = board.layout.len() != before_len;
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

pub(super) fn detach_repo_config(state: &mut State, project: &ProjectId) -> Result<(), Fault> {
    project_board_recovery::recover(&state.data, &state.config)?;
    let previous = Catalog::read(&state.config)?;
    let mut catalog = previous.clone();
    catalog.detach_repo(&project.0)?;
    catalog.validate_reload(&state.accepted)?;
    let path = catalog.project_board_path(&project.0);
    let original = BoardFile::open(&path)?;
    let mut board = original.clone();
    board.sync_repo(&previous, &project.0)?;
    board.repo_dashboard = None;
    board.revision = board
        .revision
        .checked_add(1)
        .context("Project board revision exhausted")?;
    BoardEdit {
        path,
        project_id: project.clone(),
        original,
        board,
        history: History::Keep,
        origin: None,
        origin_ids: BTreeSet::new(),
        force_pending: false,
    }
    .commit(state, catalog, vec![project.0.clone()])?;
    Ok(())
}

pub(super) fn repo_widgets(catalog: &Catalog, id: &str) -> Result<Vec<CustomWidget>, Fault> {
    let mut board = BoardFile::default();
    board.sync_repo(catalog, id)?;
    approvals::widgets(&board)
}

pub(super) fn reconcile_repo_approvals(
    tx: &Transaction<'_>,
    id: &str,
    widgets: &[CustomWidget],
) -> Result<()> {
    let project = ProjectId(id.to_owned());
    let stored = approvals::read(tx, &project)?;
    approvals::apply(tx, &project, approvals::changes(widgets, &stored))
}

fn current(
    state: &mut State,
    project: &ProjectId,
) -> Result<(PathBuf, BoardFile, ProjectBoardState), Fault> {
    project_board_recovery::recover(&state.data, &state.config)?;
    state.read_config()?;
    let path = state.accepted.project_board_path(&project.0);
    let mut board = BoardFile::open(&path)?;
    let imported = board.sync_repo(&state.accepted, &project.0)?;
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
        result.history.clear();
        state.changes.send_replace(latest);
    } else {
        if initialized || legacy || imported {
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
    let mut stmt = db.prepare(
        "SELECT revision,snapshot FROM project_board_undo WHERE project_id=?1 ORDER BY revision DESC",
    )?;
    let mut rows = stmt.query([&project_id.0])?;
    let mut history = Vec::new();
    while let Some(row) = rows.next()? {
        let row_revision: u64 = row.get(0)?;
        let raw: String = row.get(1)?;
        let snapshot: UndoSnapshot<Value> =
            serde_json::from_str(&raw).context("Invalid project board undo snapshot")?;
        let entry_revision = snapshot
            .post_revision
            .unwrap_or_else(|| row_revision.saturating_add(1));
        let kind = snapshot.change.kind();
        let label = snapshot
            .summary
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| snapshot.change.fallback_label().to_owned());
        history.push(BoardHistoryEntry {
            revision: entry_revision,
            kind,
            label,
            created_at: snapshot.created_at,
        });
    }
    let undo_depth = u8::try_from(history.len()).unwrap_or(u8::MAX);
    Ok(ProjectBoardState {
        project_id: project_id.clone(),
        revision,
        undo_depth,
        history,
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
    post_revision: u64,
    summary: String,
) -> Result<()> {
    let snapshot = serde_json::to_string(&UndoSnapshot {
        board,
        change,
        post_revision: Some(post_revision),
        summary: Some(summary),
        created_at: now_millis(),
    })?;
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

fn read_undo_steps(
    db: &Connection,
    project: &ProjectId,
    steps: u8,
) -> Result<Vec<(u64, String)>, Fault> {
    if steps == 0 {
        return Err(Fault::invalid("Undo steps must be at least 1".into()));
    }
    let rows: Vec<(u64, String)> = {
        let mut stmt = db.prepare(
            "SELECT revision,snapshot FROM project_board_undo WHERE project_id=?1 ORDER BY revision DESC LIMIT ?2",
        )?;
        stmt.query_map(params![project.0, steps], |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<std::result::Result<_, _>>()?
    };
    if rows.is_empty() {
        return Err(Fault::invalid("No project board change to undo".into()));
    }
    if rows.len() < usize::from(steps) {
        return Err(Fault::invalid(format!(
            "Requested {steps} undo steps, but only {} available",
            rows.len()
        )));
    }
    Ok(rows)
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
) -> Result<(PreviousConfig, String), Fault> {
    let manager = project_manager(catalog, project, manager_id)?;
    let mut team = catalog.team(&manager.config.default_team_id.0)?;
    if team.project_id.as_ref() != Some(project) {
        return Err(Fault::invalid("Team belongs to another Project".into()));
    }
    let team_name = team.config.name.clone();
    let previous_roles = std::mem::replace(&mut team.config.roles, roles);
    update(catalog, Kind::Team, &team.id.0, team.config, changed)?;
    Ok((
        PreviousConfig::Roles {
            team: team.id,
            roles: previous_roles,
        },
        team_name,
    ))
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
        PreviousConfig::SharedTeam { shared, .. } => return Err(Fault::missing(&shared.0)),
    }
    Ok(())
}
