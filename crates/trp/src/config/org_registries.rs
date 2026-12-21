use super::{Catalog, Entry, Kind, check, input};
use crate::{
    control::Fault,
    org_provider::{Revision, provider},
    skill_pack::valid_commit,
};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{Value, json};
use troupe_contract::config::OrgRegistryConfig;

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RegistryView {
    #[serde(flatten)]
    revision: Revision,
    available_commit: Option<String>,
    last_synced_at: Option<String>,
    sync_error: Option<String>,
}

pub(super) fn fill(value: &mut Value, view: Option<&RegistryView>) {
    let empty = RegistryView::default();
    if let (Value::Object(fields), Value::Object(view)) = (value, json!(view.unwrap_or(&empty))) {
        fields.extend(view);
    }
}

pub(crate) fn validate(config: &OrgRegistryConfig) -> Result<(), Fault> {
    check(
        !config.name.trim().is_empty(),
        "Organization registry name is required",
    )?;
    check(
        config.locked_commit.as_deref().is_none_or(valid_commit),
        "Invalid locked commit",
    )?;
    provider(&config.source)
        .map(|_| ())
        .map_err(|error| Fault::invalid(error.to_string()))
}

pub(crate) fn cache(db: &Connection, id: &str, commit: &str, revision: &Revision) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO org_registry_revisions(registry,revision,snapshot) VALUES(?,?,?)",
        [id, commit, &serde_json::to_string(revision)?],
    )?;
    Ok(())
}

pub(crate) fn sync_error(db: &Connection, id: &str, error: &str) -> Result<()> {
    db.execute("INSERT INTO org_registry_updates(registry,sync_error) VALUES(?,?) ON CONFLICT(registry) DO UPDATE SET sync_error=excluded.sync_error", [id, error])?;
    Ok(())
}

pub(crate) fn cached(db: &Connection, id: &str, commit: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM org_registry_revisions WHERE registry=? AND revision=?)",
        [id, commit],
        |row| row.get(0),
    )?)
}

pub(crate) fn current_head(db: &Connection, id: &str, head: &str) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM org_registry_updates WHERE registry=? AND available_commit=? AND sync_error IS NULL)",
        [id, head], |row| row.get(0))?)
}

pub(crate) fn synced(db: &Connection, id: &str, head: &str) -> Result<()> {
    db.execute("INSERT OR REPLACE INTO org_registry_updates(registry,available_commit,last_synced_at,sync_error) VALUES(?,?,strftime('%Y-%m-%dT%H:%M:%fZ','now'),NULL)", [id, head])?;
    Ok(())
}

impl Catalog {
    pub(crate) fn org_registry_config(&self, id: &str) -> Result<OrgRegistryConfig, Fault> {
        input(&self.get(Kind::OrgRegistry, id)?.doc.config)
    }

    pub(crate) fn org_registry_file_config(&self, id: &str) -> Result<OrgRegistryConfig, Fault> {
        let path = &self.get(Kind::OrgRegistry, id)?.path;
        let entry = Entry::read(Kind::OrgRegistry, path)?;
        check(entry.doc.id == id, "Organization registry ID has changed")?;
        input(&entry.doc.config)
    }

    pub(crate) fn org_registry_value(&self, id: &str) -> Result<Value, Fault> {
        Ok(self.get(Kind::OrgRegistry, id)?.value()?)
    }

    pub(crate) fn org_registry_ids(&self) -> Vec<String> {
        self.entries
            .values()
            .filter(|entry| entry.kind == Kind::OrgRegistry)
            .map(|entry| entry.doc.id.clone())
            .collect()
    }

    pub(crate) fn restore_org_file(&self, id: &str) -> Result<(), Fault> {
        Ok(self.get(Kind::OrgRegistry, id)?.write(false)?)
    }

    pub(super) fn restore_org_registries(&mut self, db: &Connection) -> Result<()> {
        for entry in self
            .entries
            .values_mut()
            .filter(|entry| entry.kind == Kind::OrgRegistry)
        {
            let id = &entry.doc.id;
            let locked = entry.doc.config["lockedCommit"].as_str();
            let serialized: Option<String> = db
                .query_row(
                    "SELECT snapshot FROM org_registry_revisions WHERE registry=? AND revision=?",
                    rusqlite::params![id, locked],
                    |row| row.get(0),
                )
                .optional()?;
            let (available, last_synced_at, sync_error): (Option<String>, Option<String>, Option<String>) = db.query_row(
                "SELECT available_commit,last_synced_at,sync_error FROM org_registry_updates WHERE registry=?",
                [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            ).optional()?.unwrap_or_default();
            entry.org = Some(RegistryView {
                revision: serialized
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()?
                    .unwrap_or_default(),
                available_commit: available.filter(|head| Some(head.as_str()) != locked),
                last_synced_at,
                sync_error,
            });
        }
        Ok(())
    }
}
