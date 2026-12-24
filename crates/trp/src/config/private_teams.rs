use super::{Catalog, Kind, write_bytes};
use crate::{
    control::{self, Fault},
    runtime_store,
};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use troupe_contract::{
    domain::{EntityKey, Session, SessionPhase},
    events::{Change, Event},
    ids::{ProjectId, TeamId},
};

pub(crate) const MIGRATION_MARKER: &str = ".migrated-private-teams-v1";

impl Catalog {
    pub(crate) fn migrate_private_teams(
        &mut self,
        data: &Path,
        db: &mut Connection,
    ) -> Result<(), Fault> {
        let marker = self.root.join(MIGRATION_MARKER);
        let globals: BTreeSet<_> = self
            .entries
            .values()
            .filter(|e| e.kind == Kind::Team && e.doc.project_id.is_none())
            .map(|e| e.doc.id.clone())
            .collect();
        if !self.complete_scan {
            self.entries.retain(|id, _| !globals.contains(id));
            return Ok(());
        }
        if globals.is_empty() {
            if !marker
                .try_exists()
                .context("Check private Team migration marker")?
            {
                write_bytes(&marker, b"")?;
            }
            return Ok(());
        }
        let previous = self.clone();
        let tx = db.transaction()?;
        let mut copies = BTreeMap::new();
        let mut private = |team: &str, project: &str| -> Result<String, Fault> {
            let key = (team.to_owned(), project.to_owned());
            if !copies.contains_key(&key) {
                let mut config = previous.get(Kind::Team, team)?.doc.config.clone();
                let name = match previous.project(project) {
                    Ok(owner) => owner.config.name,
                    Err(error) if error.code == -32004 => {
                        eprintln!(
                            "Missing Project {project} while migrating Team {team}. Using its ID for the Team name."
                        );
                        project.to_owned()
                    }
                    Err(error) => return Err(error),
                };
                config["name"] = json!(format!("{name} Roles"));
                let entry = previous.new_entry(Kind::Team, Some(project.to_owned()), config)?;
                copies.insert(key.clone(), entry);
            }
            Ok(copies[&key].doc.id.clone())
        };
        let mut changed = Vec::new();
        let mut projects = BTreeSet::new();
        for entry in self
            .entries
            .values_mut()
            .filter(|e| e.kind == Kind::Manager)
        {
            let manager = previous.manager(&entry.doc.id)?;
            let team = &manager.config.default_team_id.0;
            if globals.contains(team) {
                entry.doc.config["defaultTeamId"] = json!(private(team, &manager.project_id.0)?);
                changed.push(entry.doc.id.clone());
                if previous.entries.contains_key(&manager.project_id.0) {
                    projects.insert(manager.project_id.0);
                }
            }
        }
        for mut session in runtime_store::list::<Session>(&tx, "session")? {
            if matches!(session.phase, SessionPhase::Archived)
                || !globals.contains(&session.team_id.0)
            {
                continue;
            }
            let project = tx
                .query_row(
                    "SELECT project FROM session_locations WHERE id=?1",
                    [&session.id.0],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            let owner = match project {
                Some(id) => id,
                None => previous.manager(&session.manager_id.0)?.project_id.0,
            };
            session.team_id = TeamId(private(&session.team_id.0, &owner)?);
            runtime_store::put(&tx, "session", &session.id.0, &session)?;
        }
        for entry in copies.into_values() {
            changed.push(entry.doc.id.clone());
            self.entries.insert(entry.doc.id.clone(), entry);
        }
        let retired = self.root.join(".retired-team-templates");
        fs::create_dir_all(&retired).context("Create retired Team directory")?;
        let mut paths = self.changed_paths(&previous, &changed)?;
        let mut moves = BTreeMap::new();
        let mut events = Vec::new();
        for id in &globals {
            let entry = self.entries.remove(id).expect("scanned Team");
            let original = retired.join(entry.path.file_name().context("Missing Team file name")?);
            let mut target = original.clone();
            let mut suffix = 0;
            while target.try_exists().context("Check retired Team path")?
                || moves.contains_key(&target)
            {
                suffix += 1;
                target = original.with_extension(format!("{suffix}.json"));
            }
            paths.extend([entry.path.clone(), target.clone()]);
            moves.insert(target, entry.path);
            tx.execute("DELETE FROM config_index WHERE id=?1", [id])?;
            events.push(Event::DomainChanged {
                change: Change::Delete {
                    key: EntityKey::Team {
                        id: TeamId(id.clone()),
                    },
                },
            });
            tx.execute(
                    "UPDATE project_board_undo SET snapshot=json_set(snapshot,'$.change',
                     json_object('Roles',json_object('team',json_extract(snapshot,'$.change.SharedTeam.copy'),'roles',json(?2))))
                     WHERE json_valid(snapshot) AND json_extract(snapshot,'$.change.SharedTeam.shared')=?1",
                    params![id, entry.doc.config["roles"].to_string()],
                )?;
        }
        let mut boards = Vec::new();
        for id in projects {
            if let Some((path, bytes)) =
                control::migrated_board(&tx, &previous, self, &ProjectId(id))?
            {
                paths.push(path.clone());
                boards.push((path, bytes));
            }
        }
        paths.push(marker.clone());
        control::commit_config(data, &self.root, tx, &events, paths, || {
            self.commit_changes(&previous, &changed)?;
            for (path, bytes) in boards {
                write_bytes(&path, &bytes)?;
            }
            for (target, path) in moves {
                fs::rename(path, target).context("Retire Team file")?;
            }
            write_bytes(&marker, b"")?;
            Ok(())
        })?;
        Ok(())
    }
}
