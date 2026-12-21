use super::*;
use crate::{
    config::org_registries::{cache, cached, current_head, sync_error, synced, validate},
    org_provider::{OrgProvider, provider},
};
use std::path::PathBuf;
use troupe_contract::{
    config::{OrgRegistryConfig, OrgSource},
    ids::OrgRegistryId,
    params::{ById, PinOrgRegistry, Update},
};

type Shared = Rc<RefCell<State>>;

pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "orgRegistry.create"
            | "orgRegistry.update"
            | "orgRegistry.delete"
            | "orgRegistry.sync"
            | "orgRegistry.pin"
            | "orgRegistry.importTeam"
            | "orgRegistry.previewPublish"
            | "orgRegistry.publishTeam"
    )
}

pub(super) async fn request(state: &Shared, method: &str, req: &Value) -> Result<Value, Fault> {
    match method {
        "orgRegistry.create" => create(state, params(req)?).await,
        "orgRegistry.sync" => {
            let id = params::<ById<OrgRegistryId>>(req)?.id.0;
            sync(state, &id, false).await?;
            state.borrow().accepted.org_registry_value(&id)
        }
        "orgRegistry.pin" => {
            let input: PinOrgRegistry = params(req)?;
            let lock = state.borrow().org_operations.for_manager(&input.id.0);
            let _guard = lock.lock().await;
            pin(state, &input.id.0, &input.commit).await
        }
        "orgRegistry.update" => {
            let input: Update<OrgRegistryId, OrgRegistryConfig> = params(req)?;
            let lock = state.borrow().org_operations.for_manager(&input.id.0);
            let _guard = lock.lock().await;
            update(&mut state.borrow_mut(), &input.id.0, input.config)
        }
        "orgRegistry.delete" => {
            let id = params::<ById<OrgRegistryId>>(req)?.id.0;
            let lock = state.borrow().org_operations.for_manager(&id);
            let _guard = lock.lock().await;
            delete(&mut state.borrow_mut(), &id)
        }
        "orgRegistry.importTeam" => {
            let input: troupe_contract::params::OrgImportTeam = params(req)?;
            let lock = state
                .borrow()
                .org_operations
                .for_manager(&input.registry_id.0);
            let _guard = lock.lock().await;
            ensure_locked_snapshot(state, &input.registry_id.0).await?;
            org_import::import(state, input)
        }
        "orgRegistry.previewPublish" => {
            let input: troupe_contract::params::OrgPreviewPublish = params(req)?;
            let lock = state
                .borrow()
                .org_operations
                .for_manager(&input.registry_id.0);
            let _guard = lock.lock().await;
            super::org_publish::preview(state, input).await
        }
        "orgRegistry.publishTeam" => {
            let input: troupe_contract::params::OrgPublishTeam = params(req)?;
            let lock = state
                .borrow()
                .org_operations
                .for_manager(&input.registry_id.0);
            let _guard = lock.lock().await;
            super::org_publish::publish(state, input).await
        }
        _ => Err((-32601, "Method not implemented").into()),
    }
}

pub(crate) fn repository(data: &Path, id: &str) -> Result<PathBuf, Fault> {
    let suffix = id
        .strip_prefix("org-registry:")
        .ok_or_else(|| Fault::missing(id))?;
    crate::config::check(
        Path::new(suffix)
            .file_name()
            .is_some_and(|name| name == suffix),
        "Invalid organization repository ID",
    )?;
    Ok(data.join("org-registries").join(format!("{suffix}.git")))
}

async fn ensure_locked_snapshot(state: &Shared, id: &str) -> Result<(), Fault> {
    let (config, repo) = {
        let mut s = state.borrow_mut();
        let (catalog, problem) = crate::config::Catalog::scan(&s.config).map_err(Fault::from)?;
        if let Some(problem) = problem {
            return Err(problem);
        }
        catalog.validate()?;
        s.publish_config(catalog)?;
        (
            s.accepted.org_registry_config(id)?,
            repository(&s.data, id)?,
        )
    };
    let Some(locked) = config.locked_commit.clone() else {
        return Ok(());
    };
    if cached(&state.borrow().store.db, id, &locked)? {
        return Ok(());
    }
    let source = provider(&config.source).map_err(source_error)?;
    let revision = source
        .revision(&repo, &locked)
        .await
        .map_err(source_error)?;
    source.keep(&repo, &locked).await.map_err(source_error)?;
    let mut s = state.borrow_mut();
    verify_config(&mut s, id, &config)?;
    let tx = s.store.db.unchecked_transaction()?;
    cache(&tx, id, &locked, &revision)?;
    tx.commit()?;
    let catalog = s.accepted.clone();
    s.publish_config(catalog)?;
    Ok(())
}

fn source_error(error: anyhow::Error) -> Fault {
    Fault::invalid(error.to_string())
}

fn current(state: &Shared, id: &str) -> Result<(OrgRegistryConfig, PathBuf), Fault> {
    let mut s = state.borrow_mut();
    s.read_config()?;
    Ok((
        s.accepted.org_registry_config(id)?,
        repository(&s.data, id)?,
    ))
}

fn verify_config(s: &mut State, id: &str, expected: &OrgRegistryConfig) -> Result<(), Fault> {
    s.read_config()?;
    crate::config::check(
        s.accepted.org_registry_config(id)? == *expected,
        "The organization registry changed during the operation. Please retry.",
    )
}

async fn create(state: &Shared, mut config: OrgRegistryConfig) -> Result<Value, Fault> {
    validate(&config)?;
    let dir = state.borrow().data.join("org-registries");
    fs::create_dir_all(&dir).map_err(anyhow::Error::from)?;
    let staging = tempfile::tempdir_in(dir).map_err(anyhow::Error::from)?;
    let repo = staging.path().join("new.git");
    let source = provider(&config.source).map_err(source_error)?;
    let head = source.fetch(&repo).await.map_err(source_error)?;
    let commit = config.locked_commit.clone().unwrap_or_else(|| head.clone());
    let locked = source
        .revision(&repo, &commit)
        .await
        .map_err(source_error)?;
    let latest = if head == commit {
        None
    } else {
        Some(source.revision(&repo, &head).await)
    };
    source.keep(&repo, &commit).await.map_err(source_error)?;
    config.locked_commit = Some(commit.clone());
    let mut s = state.borrow_mut();
    s.read_config()?;
    let mut catalog = s.accepted.clone();
    let entity = catalog.run(Kind::OrgRegistry, "create", &json!(config))?;
    let id = entity["id"]
        .as_str()
        .context("Missing organization registry ID")?;
    let target = repository(&s.data, id)?;
    let result = (|| -> Result<(), Fault> {
        let tx = s.store.db.unchecked_transaction()?;
        cache(&tx, id, &commit, &locked)?;
        match &latest {
            Some(Err(error)) => sync_error(&tx, id, &error.to_string())?,
            result => {
                if let Some(Ok(revision)) = result {
                    cache(&tx, id, &head, revision)?;
                }
                synced(&tx, id, &head)?;
            }
        }
        fs::rename(&repo, &target).map_err(anyhow::Error::from)?;
        if let Err(error) = tx.commit() {
            fs::rename(&target, &repo).map_err(anyhow::Error::from)?;
            return Err(error.into());
        }
        Ok(())
    })();
    if let Err(error) = result {
        catalog.run(Kind::OrgRegistry, "delete", &json!({"id":id}))?;
        return Err(error);
    }
    s.publish_config(catalog)?;
    s.accepted.org_registry_value(id)
}

fn update(s: &mut State, id: &str, config: OrgRegistryConfig) -> Result<Value, Fault> {
    s.read_config()?;
    let old = s.accepted.org_registry_config(id)?;
    validate(&config)?;
    let same_url = matches!((&old.source, &config.source), (OrgSource::Git {url: a,..}, OrgSource::Git {url: b,..}) if a == b);
    crate::config::check(
        same_url && old.locked_commit == config.locked_commit,
        "Only the name and branch may change. Use orgRegistry.pin to change the locked commit.",
    )?;
    let mut catalog = s.accepted.clone();
    let tx = s.store.db.unchecked_transaction()?;
    if old.source != config.source {
        tx.execute("DELETE FROM org_registry_updates WHERE registry=?", [id])?;
    }
    catalog.run(
        Kind::OrgRegistry,
        "update",
        &json!({"id":id,"config":config}),
    )?;
    if let Err(error) = tx.commit() {
        s.accepted.restore_org_file(id)?;
        return Err(error.into());
    }
    s.publish_config(catalog)?;
    s.accepted.org_registry_value(id)
}

async fn sync(state: &Shared, id: &str, background: bool) -> Result<(), Fault> {
    let lock = state.borrow().org_operations.for_manager(id);
    let _guard = lock.lock().await;
    let (config, repo) = if background {
        let s = state.borrow();
        (
            s.accepted.org_registry_file_config(id)?,
            repository(&s.data, id)?,
        )
    } else {
        current(state, id)?
    };
    let source = provider(&config.source).map_err(source_error)?;
    let head = source.fetch(&repo).await;
    let mut recovered = None;
    let result = async {
        if let Some(locked) = config.locked_commit.as_deref() {
            let missing = !cached(&state.borrow().store.db, id, locked)?;
            if missing || source.keep(&repo, locked).await.is_err() {
                let revision = source.revision(&repo, locked).await?;
                source.keep(&repo, locked).await?;
                recovered = Some((locked, revision));
            }
        }
        let head = head?;
        let has_head = cached(&state.borrow().store.db, id, &head)?;
        if background
            && recovered.is_none()
            && has_head
            && current_head(&state.borrow().store.db, id, &head)?
        {
            return Ok(None);
        }
        let restored_head = recovered
            .as_ref()
            .is_some_and(|(locked, _)| *locked == head);
        let revision = if has_head || restored_head {
            None
        } else {
            Some(source.revision(&repo, &head).await?)
        };
        Ok::<_, anyhow::Error>(Some((head, revision)))
    }
    .await;
    if matches!(result, Ok(None)) {
        return Ok(());
    }
    let mut s = state.borrow_mut();
    verify_config(&mut s, id, &config)?;
    let tx = s.store.db.unchecked_transaction()?;
    if let Some((locked, revision)) = recovered {
        cache(&tx, id, locked, &revision)?;
    }
    let synced_result = match result {
        Ok(Some((head, revision))) => {
            if let Some(revision) = revision {
                cache(&tx, id, &head, &revision)?;
            }
            synced(&tx, id, &head)?;
            Ok(())
        }
        Ok(None) => unreachable!(),
        Err(error) => {
            let fault = source_error(error);
            sync_error(&tx, id, &fault.message)?;
            Err(fault)
        }
    };
    tx.commit()?;
    let catalog = s.accepted.clone();
    s.publish_config(catalog)?;
    synced_result
}

async fn pin(state: &Shared, id: &str, commit: &str) -> Result<Value, Fault> {
    let (old, repo) = current(state, id)?;
    let source = provider(&old.source).map_err(source_error)?;
    let revision = source.revision(&repo, commit).await.map_err(source_error)?;
    source.keep(&repo, commit).await.map_err(source_error)?;
    let result = (|| -> Result<Catalog, Fault> {
        let mut s = state.borrow_mut();
        verify_config(&mut s, id, &old)?;
        let mut catalog = s.accepted.clone();
        let mut config = old.clone();
        config.locked_commit = Some(commit.to_owned());
        let tx = s.store.db.unchecked_transaction()?;
        cache(&tx, id, commit, &revision)?;
        catalog.run(
            Kind::OrgRegistry,
            "update",
            &json!({"id":id, "config":config}),
        )?;
        if let Err(error) = tx.commit() {
            s.accepted.restore_org_file(id)?;
            return Err(error.into());
        }
        Ok(catalog)
    })();
    let catalog = match result {
        Ok(catalog) => catalog,
        Err(error) => {
            if let Some(previous) = &old.locked_commit {
                source.keep(&repo, previous).await.map_err(source_error)?;
            }
            return Err(error);
        }
    };
    let mut s = state.borrow_mut();
    s.publish_config(catalog)?;
    s.accepted.org_registry_value(id)
}

fn delete(s: &mut State, id: &str) -> Result<Value, Fault> {
    s.read_config()?;
    let mut catalog = s.accepted.clone();
    catalog.org_registry_config(id)?;
    let repo = repository(&s.data, id)?;
    let parent = repo.parent().context("Missing registry directory")?;
    fs::create_dir_all(parent).map_err(anyhow::Error::from)?;
    let staging = tempfile::tempdir_in(parent).map_err(anyhow::Error::from)?;
    let staged = staging.path().join("deleted.git");
    let existed = repo.try_exists().map_err(anyhow::Error::from)?;
    let tx = s.store.db.unchecked_transaction()?;
    tx.execute("DELETE FROM org_registry_updates WHERE registry=?", [id])?;
    tx.execute("DELETE FROM org_registry_revisions WHERE registry=?", [id])?;
    if existed {
        fs::rename(&repo, &staged).map_err(anyhow::Error::from)?;
    }
    let result = catalog
        .run(Kind::OrgRegistry, "delete", &json!({"id":id}))
        .and_then(|_| tx.commit().map_err(Fault::from));
    if let Err(error) = result {
        if existed {
            fs::rename(&staged, &repo).map_err(anyhow::Error::from)?;
        }
        s.accepted.restore_org_file(id)?;
        return Err(error);
    }
    s.publish_config(catalog)?;
    Ok(Value::Null)
}

pub(super) fn start(state: Shared) {
    let seconds = std::env::var("TROUPE_ORG_REGISTRY_CHECK_SECS")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(600);
    task::spawn_local(async move {
        let mut tick = time::interval(Duration::from_secs(seconds));
        tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            let ids = state.borrow().accepted.org_registry_ids();
            for id in ids {
                let _ = sync(&state, &id, true).await;
            }
        }
    });
}
