use super::{Edit, Fault, State, apply_edit, current, field_error, grid::Placement};
use crate::control::{custom_metrics, project_metrics};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};
use troupe_contract::{
    domain::{Entity, Session},
    ids::{ProjectId, SessionId},
    project_board::{
        ApprovalStatus, CollectorApproval, CustomWidget, ProjectBoardState, TemplateConflict,
        widget_payload_schema,
    },
};

type Shared = Rc<RefCell<State>>;

fn decode<T: DeserializeOwned>(prefix: &str, raw: &Value) -> Result<T, Fault> {
    serde_path_to_error::deserialize(raw).map_err(|error| {
        let detail = error.inner().to_string();
        let path = error.path().to_string();
        let mut field = prefix.to_owned();
        if path != "." {
            if !path.starts_with('[') {
                field.push('.');
            }
            field.push_str(&path);
        }
        for kind in ["missing field `", "unknown field `"] {
            if let Some(name) = detail
                .strip_prefix(kind)
                .and_then(|tail| tail.split('`').next())
            {
                if !field.ends_with(&format!(".{name}")) {
                    field.push('.');
                    field.push_str(name);
                }
                break;
            }
        }
        field_error(&field, "Field does not match the command schema")
    })
}

fn schema() -> Value {
    let series = json!({"status":"ok","series":{"points":[{"x":"Mon","y":3},{"x":"Tue","y":4}]}});
    json!({
        "schema": widget_payload_schema(),
        "requiredPayloadByMode":{"kpi":"kpi","progress":"progress","line":"series","bar":"series","table":"table","heatmap":"heatmap"},
        "examples": {
            "kpi": {"status":"ok","kpi":{"headline":"3"}},
            "progress":{"status":"ok","progress":{"items":[{"label":"Checks","cur":3,"max":4}]}},
            "line": series, "bar": series,
            "table":{"status":"neutral","table":{"columns":["Check"],"rows":[["Build"]]}},
            "heatmap":{"status":"neutral","heatmap":{"cols":["Mon"],"rows":[{"name":"Build","vals":[1]}]}}
        },
        "registrationExample": {
            "id": "quality", "title": "Quality", "modes": ["kpi"],
            "collector":{"workingMode":"L2","command":"./quality-report","args":["--json"],"envAllowlist":[]},
            "placement":{"w":2,"h":1}
        }
    })
}

fn pending(approval: &CollectorApproval) -> Value {
    json!({
        "status":"pending_approval", "approvalId":approval.widget_id,
        "fingerprint":approval.fingerprint, "commandPreview":approval.command_preview,
        "sessionId":approval.session_id, "relatedSessionIds":approval.related_session_ids
    })
}

fn refresh(state: &Shared, board: &ProjectBoardState, id: Option<&str>) -> Result<Value, Fault> {
    state
        .borrow()
        .accepted
        .require_open_project(&board.project_id.0)?;
    if let Some(id) = id
        && !board.widgets.iter().any(|w| w.id == id)
    {
        return Err(field_error("widgetId", "Unknown Widget"));
    }
    let mut results = Vec::new();
    let mut builtins_scheduled = false;
    let mut has_pending = false;
    for widget in board
        .widgets
        .iter()
        .filter(|w| id.is_none_or(|id| w.id == id))
    {
        let result = if widget.id.starts_with("builtin:") {
            if !builtins_scheduled {
                project_metrics::manual(state, board.project_id.clone());
                builtins_scheduled = true;
            }
            json!({"status":"scheduled"})
        } else if let Some(approval) = board.approvals.iter().find(|a| a.widget_id == widget.id) {
            match approval.status {
                ApprovalStatus::PendingApproval => {
                    has_pending = true;
                    pending(approval)
                }
                ApprovalStatus::Rejected => json!({"status":"rejected"}),
                ApprovalStatus::Approved => {
                    custom_metrics::manual(state, board.project_id.clone(), &widget.id)?;
                    json!({"status":"scheduled"})
                }
            }
        } else {
            json!({"status":"unavailable"})
        };
        if id.is_some() {
            return Ok(result);
        }
        results.push(json!({"widgetId":widget.id,"result":result}));
    }
    let status = if has_pending {
        "pending_approval"
    } else {
        "scheduled"
    };
    Ok(json!({"status":status,"widgets":results}))
}

pub(in crate::control) async fn manager_command(
    state: &Shared,
    session_id: &SessionId,
    method: &str,
    input: &Value,
) -> Result<Value, Fault> {
    let config_command = matches!(method, "project.exportConfig" | "project.checkConfig");
    let manager = {
        let mut s = state.borrow_mut();
        if !config_command {
            s.read_config()?;
        }
        let session: Session = crate::runtime_store::get(&s.store.db, "session", &session_id.0)?;
        s.accepted.manager(&session.manager_id.0)?
    };
    if config_command {
        let project = state
            .borrow()
            .accepted
            .require_open_project(&manager.project_id.0)?;
        if !super::is_git(&project) {
            return Err(Fault::invalid(
                "Sharing .troupe requires a Git Project".into(),
            ));
        }
        if method == "project.checkConfig" {
            return Ok(Value::Null);
        }
        return crate::control::repo_config::export::request(state, &manager, input).await;
    }
    let project = manager.project_id;
    if method == "widget.schema" {
        return Ok(schema());
    }
    if method == "widget.export" {
        let id: Option<String> = decode("widgetId", &input["widgetId"])?;
        return Ok(json!(super::export_template(
            &mut state.borrow_mut(),
            &project,
            id.as_deref()
        )?));
    }
    if matches!(
        method,
        "project.get" | "widget.list" | "widget.get" | "widget.refresh"
    ) {
        let board = current(&mut state.borrow_mut(), &project)?.2;
        return match method {
            "project.get" => {
                let s = state.borrow();
                let mut roles = Vec::new();
                let mut profiles = Vec::new();
                for entry in s.accepted.entities() {
                    match entry?.1 {
                        Entity::Role {value} => roles.push(json!({"id":value.id,"name":value.config.name})),
                        Entity::CliProfile {value} => profiles.push(json!({"id":value.id,"name":value.config.name,"cli":value.config.cli,"model":value.config.model,"machineId":value.config.machine_id})),
                        _ => (),
                    }
                }
                Ok(json!({
                    "project":s.accepted.project(&project.0)?, "managerId":manager.id,
                    "revision":board.revision,"integrationBranch":board.integration_branch,
                    "teamId":manager.config.default_team_id,"teams":board.teams,
                    "roles":roles,"cliProfiles":profiles,"widgets":board.widgets,"layout":board.layout
                }))
            }
            "widget.get" => {
                let id: String = decode("widgetId", &input["widgetId"])?;
                let widget = board
                    .widgets
                    .iter()
                    .find(|w| w.id == id)
                    .ok_or_else(|| field_error("widgetId", "Unknown Widget"))?;
                Ok(json!({
                    "revision":board.revision,"widget":widget,
                    "definition":board.custom_widgets.iter().find(|w| w.id == id),
                    "placement":board.layout.iter().find(|p| p.widget_id == id),
                    "approval":board.approvals.iter().find(|a| a.widget_id == id),
                    "snapshot":board.snapshots.get(&id), "diagnostic":board.diagnostics.get(&id)
                }))
            }
            "widget.refresh" => refresh(
                state,
                &board,
                decode::<Option<String>>("widgetId", &input["widgetId"])?.as_deref(),
            ),
            _ => {
                Ok(json!({"revision":board.revision,"widgets":board.widgets,"layout":board.layout}))
            }
        };
    }
    let revision: u64 = decode("expectedRevision", &input["expectedRevision"])?;
    let edit = match method {
        "project.setBranch" => {
            Edit::Branch(decode("integrationBranch", &input["integrationBranch"])?)
        }
        "project.setTeam" => Edit::Team(manager.id, decode("roles", &input["roles"])?),
        "widget.upsert" => {
            return upsert(state, project, session_id, revision, input).await;
        }
        "widget.layout" => Edit::Layout(decode("layout", &input["layout"])?),
        "widget.import" => {
            let overwrite = input
                .get("overwrite")
                .map(|value| decode("overwrite", value))
                .transpose()?
                .unwrap_or(false);
            let conflict = if overwrite {
                TemplateConflict::Overwrite
            } else {
                TemplateConflict::Skip
            };
            Edit::Import(
                decode("template", &input["template"])?,
                conflict,
                Some(session_id.clone()),
            )
        }
        "widget.delete" => Edit::Delete(decode("widgetId", &input["widgetId"])?),
        _ => return Err((-32601, "Unknown Manager command").into()),
    };
    let board = apply_edit(state, project, revision, edit, false).await?;
    Ok(json!({"status":"ok","revision":board.revision}))
}

async fn upsert(
    state: &Shared,
    project: ProjectId,
    session: &SessionId,
    revision: u64,
    input: &Value,
) -> Result<Value, Fault> {
    let mut raw = input["widget"].clone();
    let pin = input
        .get("pin")
        .map(|v| decode("pin", v))
        .transpose()?
        .unwrap_or(false);
    let placement = match raw.as_object_mut().and_then(|map| map.remove("placement")) {
        Some(value) if pin => Some(decode("widget.placement", &value)?),
        Some(_) => {
            return Err(field_error(
                "widget.placement",
                "Supply --pin to place this Widget",
            ));
        }
        None => pin.then(Placement::default),
    };
    if raw["collector"]["workingMode"] == "L2" && raw["autoRefresh"] == true {
        return Err(field_error(
            "widget.autoRefresh",
            "L2 collectors require manual refresh",
        ));
    }
    let widget: CustomWidget = decode("widget", &raw)?;
    let id = widget.id.clone();
    let board = apply_edit(
        state,
        project,
        revision,
        Edit::Upsert(widget, placement, Some(session.clone())),
        false,
    )
    .await?;
    if let Some(approval) = board
        .approvals
        .iter()
        .find(|a| a.widget_id == id && a.status == ApprovalStatus::PendingApproval)
    {
        let mut result = pending(approval);
        result["revision"] = json!(board.revision);
        return Ok(result);
    }
    Ok(json!({"status":"ok","revision":board.revision}))
}
