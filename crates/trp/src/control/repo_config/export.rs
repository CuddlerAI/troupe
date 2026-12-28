use super::{Catalog, Fault, Reply, Shared, Target, already_exists, files, repo_lock, transfer};
use crate::{config::repo, control::project_board};
use serde_json::{Value, json};
use std::{fs, io::ErrorKind, path::Path};
use troupe_contract::{domain::Manager, repo_config::RepoConfigMode};

fn unreadable() -> Fault {
    Fault::invalid("Cannot verify .troupe on the primary Machine".into())
}

async fn require_absent(target: &Target) -> Result<(), Fault> {
    if let Some(core) = &target.core {
        let mut peer = transfer::connect(core).await.map_err(|_| unreadable())?;
        return transfer::require_uninitialized(&mut peer, core, &target.path)
            .await
            .map_err(|_| {
                Fault::invalid(
                    "Check that the repository exists and .troupe is absent on the primary Machine"
                        .into(),
                )
            });
    }
    let root = Path::new(&target.path);
    if !root.is_dir() {
        return Err(unreadable());
    }
    match fs::symlink_metadata(root.join(".troupe")) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err(unreadable()),
        Ok(_) => Err(already_exists()),
    }
}

pub(in crate::control) async fn request(
    state: &Shared,
    manager: &Manager,
    input: &Value,
) -> Result<Value, Fault> {
    let mode = match input["mode"].as_str() {
        Some("init") => RepoConfigMode::Local,
        Some("update") => RepoConfigMode::Repo,
        _ => return Err(Fault::invalid("Expected init or update".into())),
    };
    let id = &manager.project_id.0;
    let lock = repo_lock(state, id);
    let _guard = lock.lock().await;
    let target = {
        let state = state.borrow();
        let project = state.accepted.require_open_project(id)?;
        if project.repo_config_mode != mode {
            return Err(Fault::invalid(
                "Use init for a local Project and update for an attached .troupe".into(),
            ));
        }
        Target::new(&state, &project.config)?.ok_or_else(unreadable)?
    };
    let source = match mode {
        RepoConfigMode::Local => {
            require_absent(&target).await?;
            None
        }
        RepoConfigMode::Repo => match target.read_strict().await.map_err(|_| unreadable())? {
            Reply::Loaded { files, .. } => Some(files),
            Reply::Missing => return Err(Fault::invalid("Missing .troupe/project.json".into())),
            Reply::Invalid(reason) => return Err(Fault::invalid(files::scan_error(&reason))),
            _ => return Err(unreadable()),
        },
    };
    let state = state.borrow();
    let catalog = Catalog::read(&state.config)
        .map_err(|_| Fault::invalid("Cannot read Project settings".into()))?;
    let project = catalog.project(id)?;
    if project.repo_config_mode != mode
        || catalog.manager(&manager.id.0)?.project_id != manager.project_id
        || Target::new(&state, &project.config)?.as_ref() != Some(&target)
    {
        return Err(Fault::invalid(
            "Project changed during export. Try again.".into(),
        ));
    }
    let files = if let Some(files) = source {
        files
    } else {
        if catalog
            .project_managers(&manager.project_id)?
            .first()
            .is_none_or(|first| first.id != manager.id)
        {
            return Err(Fault::invalid(
                "Use the Project's first Manager to initialize .troupe".into(),
            ));
        }
        catalog
            .init_repo_files(id)
            .map_err(|_| Fault::invalid("Cannot export Project settings to .troupe".into()))?
    };
    let warnings =
        repo::validate(&files).map_err(|e| Fault::invalid(files::scan_error(&e.to_string())))?;
    let (candidate, _) = catalog
        .prepare_repo_binding(id, files.clone(), None)
        .map_err(|fault| {
            if fault.code == 1001 {
                return Fault::invalid(
                    "Resolve conflicting actions in .troupe/rules.md and .troupe/roles/*.md".into(),
                );
            }
            Fault::invalid("Cannot apply this .troupe configuration to the Project".into())
        })?;
    project_board::repo_widgets(&candidate, id)
        .map_err(|_| Fault::invalid("Invalid .troupe/dashboard.json".into()))?;
    Ok(json!({"files":files, "warnings":warnings}))
}
