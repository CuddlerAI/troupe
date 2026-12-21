use super::{Catalog, Entry, Kind};
use crate::{
    control::Fault,
    skill_pack::{Found, SkillRow, analyze},
};
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use troupe_contract::{
    config::{MachineProfileConfig, SkillPackConfig, SkillSelection},
    conversation::{SkillUnavailableReason, UnavailableSkill},
    ids::SkillPackId,
};

#[derive(Clone, Default)]
pub(crate) struct PackState {
    available: Option<String>,
    skills: Vec<SkillRow>,
    installations: Vec<Value>,
    teams: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Desired {
    pub name: String,
    #[serde(skip)]
    pub description: String,
    pub pack: String,
    pub revision: String,
}

const CLIS: [&str; 3] = ["claude", "codex", "agy"];

pub(super) fn fill(value: &mut Value, state: Option<&PackState>) {
    let state = state.cloned().unwrap_or_default();
    value["availableCommit"] = json!(state.available);
    value["skills"] = json!(
        state
            .skills
            .iter()
            .map(SkillRow::contract)
            .collect::<Vec<_>>()
    );
    value["installations"] = Value::Array(state.installations);
    value["teamIds"] = json!(state.teams);
}

pub fn cached_scan(
    db: &rusqlite::Connection,
    pack: &str,
    commit: &str,
) -> Result<Option<Vec<Found>>> {
    let row: Option<String> = db
        .query_row(
            "SELECT skills FROM skill_pack_revisions WHERE pack=? AND revision=?",
            [pack, commit],
            |r| r.get(0),
        )
        .optional()?;
    Ok(row.map(|s| serde_json::from_str(&s)).transpose()?)
}

pub fn store_scan(
    db: &rusqlite::Connection,
    pack: &str,
    commit: &str,
    found: &[Found],
) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO skill_pack_revisions(pack,revision,skills) VALUES(?,?,?)",
        [pack, commit, &serde_json::to_string(found)?],
    )?;
    Ok(())
}

fn pack_config(entry: &Entry) -> Option<SkillPackConfig> {
    serde_json::from_value(entry.doc.config.clone()).ok()
}

impl Catalog {
    pub fn skill_pack_config(&self, id: &str) -> Result<SkillPackConfig, Fault> {
        let entry = self.get(Kind::SkillPack, id)?;
        pack_config(entry)
            .ok_or_else(|| Fault::invalid(format!("Invalid Skill Pack configuration {id}")))
    }

    pub fn skill_pack_ids(&self) -> Vec<String> {
        self.entries
            .values()
            .filter(|e| e.kind == Kind::SkillPack)
            .map(|e| e.doc.id.clone())
            .collect()
    }

    pub fn enabled_elsewhere(&self, except: Option<&str>) -> BTreeMap<String, String> {
        let mut taken = BTreeMap::new();
        for entry in self.entries.values().filter(|e| e.kind == Kind::SkillPack) {
            if Some(entry.doc.id.as_str()) == except {
                continue;
            }
            for name in pack_config(entry)
                .map(|c| c.enabled_skills)
                .unwrap_or_default()
            {
                taken.entry(name).or_insert_with(|| entry.doc.id.clone());
            }
        }
        taken
    }

    pub(super) fn restore_skill_packs(
        &mut self,
        db: &rusqlite::Connection,
        local: Option<&str>,
    ) -> Result<()> {
        let ids = self.skill_pack_ids();
        let mut states = BTreeMap::new();
        for id in &ids {
            let Some(config) = pack_config(&self.entries[id]) else {
                continue;
            };
            let found = match &config.locked_commit {
                Some(commit) => cached_scan(db, id, commit)?.unwrap_or_default(),
                None => vec![],
            };
            let others = self.enabled_elsewhere(Some(id));
            let skills = analyze(&found, &config.enabled_skills, |name| {
                others.get(name).cloned()
            });
            let available: Option<String> = db
                .query_row(
                    "SELECT available FROM skill_pack_updates WHERE pack=?",
                    [id],
                    |r| r.get(0),
                )
                .optional()?
                .filter(|commit| Some(commit) != config.locked_commit.as_ref());
            states.insert(
                id.clone(),
                PackState {
                    available,
                    skills,
                    installations: vec![],
                    teams: vec![],
                },
            );
        }
        for team in self.entries.values().filter(|e| e.kind == Kind::Team) {
            for member in team.members() {
                for selection in member["skills"].as_array().into_iter().flatten() {
                    if let Some(state) =
                        selection["packId"].as_str().and_then(|p| states.get_mut(p))
                        && !state.teams.contains(&team.doc.id)
                    {
                        state.teams.push(team.doc.id.clone());
                    }
                }
            }
        }
        for id in &ids {
            if let Some(entry) = self.entries.get_mut(id) {
                entry.pack = states.remove(id);
            }
        }
        let machines = db
            .prepare("SELECT id,json_extract(machine,'$.config.profileId') FROM ssh_machines UNION ALL SELECT json_extract(machine,'$.id'),json_extract(machine,'$.config.profileId') FROM desktops WHERE route IS NOT NULL ORDER BY 1")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut targets: Vec<(String, Vec<Desired>)> = machines
            .into_iter()
            .map(|(machine, profile)| (machine, self.machine_skills(profile.as_deref())))
            .collect();
        if let Some(machine) = crate::db::control_plane_machine(db, local)? {
            targets.push((machine, self.all_skills()));
        }
        let mut installations: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for (machine, desired) in targets {
            if desired.is_empty() {
                continue;
            }
            let installed = installs(db, &machine)?;
            for want in desired {
                let row = installed.get(&want.name);
                for (index, cli) in CLIS.iter().enumerate() {
                    let status = match row {
                        None => "missing",
                        Some((_, conflicts)) if conflicts[index] => "conflict",
                        Some((revision, _)) if *revision != want.revision => "outdated",
                        Some(_) => "synced",
                    };
                    installations.entry(want.pack.clone()).or_default().push(
                        json!({"machineId":machine,"cli":cli,"skill":want.name,"status":status}),
                    );
                }
            }
        }
        for (pack, rows) in installations {
            if let Some(state) = self.entries.get_mut(&pack).and_then(|e| e.pack.as_mut()) {
                state.installations = rows;
            }
        }
        Ok(())
    }

    pub fn machine_skills(&self, profile: Option<&str>) -> Vec<Desired> {
        let Some(config) = profile
            .and_then(|id| self.entries.get(id))
            .filter(|e| e.kind == Kind::MachineProfile)
            .and_then(|e| {
                serde_json::from_value::<MachineProfileConfig>(e.doc.config.clone()).ok()
            })
        else {
            return vec![];
        };
        self.chosen(&config.skills)
    }

    pub fn all_skills(&self) -> Vec<Desired> {
        let mut desired: Vec<Desired> = self
            .entries
            .values()
            .filter(|e| e.kind == Kind::SkillPack)
            .flat_map(|e| {
                e.pack
                    .iter()
                    .flat_map(|s| &s.skills)
                    .filter(|row| row.enabled && row.conflict.is_none())
                    .map(|row| Desired {
                        name: row.found.name.clone(),
                        description: row.found.description.clone().unwrap_or_default(),
                        pack: e.doc.id.clone(),
                        revision: row.found.revision.clone(),
                    })
            })
            .collect();
        desired.sort_by(|a, b| a.name.cmp(&b.name));
        desired
    }

    pub fn role_skills(
        &self,
        selections: &[SkillSelection],
    ) -> (Option<Vec<Desired>>, Vec<UnavailableSkill>) {
        if selections.is_empty() {
            return (None, vec![]);
        }
        let mut unavailable = Vec::new();
        for selection in selections {
            let reason = match self
                .entries
                .get(&selection.pack_id.0)
                .filter(|e| e.kind == Kind::SkillPack)
            {
                None => Some(SkillUnavailableReason::PackDeleted),
                Some(entry) => match entry
                    .pack
                    .iter()
                    .flat_map(|s| &s.skills)
                    .find(|r| r.found.name == selection.skill)
                {
                    None => Some(SkillUnavailableReason::NotInPack),
                    Some(row) if !row.enabled || row.conflict.is_some() => {
                        Some(SkillUnavailableReason::Disabled)
                    }
                    Some(_) => None,
                },
            };
            if let Some(reason) = reason {
                unavailable.push(UnavailableSkill {
                    pack_id: SkillPackId(selection.pack_id.0.clone()),
                    skill: selection.skill.clone(),
                    reason,
                });
            }
        }
        (Some(self.chosen(selections)), unavailable)
    }

    fn chosen(&self, selections: &[SkillSelection]) -> Vec<Desired> {
        let mut desired: Vec<Desired> = Vec::new();
        for selection in selections {
            let Some(row) = self
                .entries
                .get(&selection.pack_id.0)
                .and_then(|e| e.pack.as_ref())
                .and_then(|s| s.skills.iter().find(|r| r.found.name == selection.skill))
            else {
                continue;
            };
            if row.enabled
                && row.conflict.is_none()
                && !desired.iter().any(|d| d.name == row.found.name)
            {
                desired.push(Desired {
                    name: row.found.name.clone(),
                    description: row.found.description.clone().unwrap_or_default(),
                    pack: selection.pack_id.0.clone(),
                    revision: row.found.revision.clone(),
                });
            }
        }
        desired.sort_by(|a, b| a.name.cmp(&b.name));
        desired
    }
}

pub fn installs(
    db: &rusqlite::Connection,
    machine: &str,
) -> Result<BTreeMap<String, (String, [bool; 3])>> {
    Ok(db
        .prepare("SELECT skill,revision,claude,codex,agy FROM skill_installs WHERE machine=?")?
        .query_map([machine], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (r.get::<_, String>(1)?, [r.get(2)?, r.get(3)?, r.get(4)?]),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Store;
    use std::{fs, path::PathBuf};

    fn codex_rows(
        catalog: &mut Catalog,
        db: &rusqlite::Connection,
        id: &str,
        local: Option<&str>,
    ) -> Vec<Value> {
        catalog.restore_checks(db, local).unwrap();
        let pack = catalog
            .entities()
            .map(Result::unwrap)
            .find(|(key, _)| *key == id)
            .unwrap()
            .1;
        serde_json::to_value(pack).unwrap()["value"]["installations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["cli"] == "codex")
            .cloned()
            .collect()
    }

    #[test]
    fn the_control_plane_machine_shows_its_installs_until_it_is_registered() -> Result<()> {
        let scratch = option_env!("CARGO_TARGET_DIR").map_or_else(
            || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"),
            PathBuf::from,
        );
        fs::create_dir_all(&scratch)?;
        let dir = tempfile::tempdir_in(scratch)?;
        let (mut catalog, _) = Catalog::scan(&dir.path().join("config"))?;
        let pack = catalog
            .run(
                Kind::SkillPack,
                "create",
                &json!({"name":"P","source":{"kind":"directory","path":"/src"},"lockedCommit":"c1","enabledSkills":["x"]}),
            )
            .map_err(|e| anyhow::anyhow!(e.message))?;
        let id = pack["id"].as_str().unwrap().to_owned();
        let profile = catalog
            .run(
                Kind::MachineProfile,
                "create",
                &json!({"name":"dev","skills":[{"packId":id,"skill":"x"}]}),
            )
            .map_err(|e| anyhow::anyhow!(e.message))?;
        let store = Store::open(dir.path())?;
        store_scan(
            &store.db,
            &id,
            "c1",
            &[Found {
                name: "x".into(),
                description: Some("Fixture skill".into()),
                path: "x".into(),
                revision: "r1".into(),
            }],
        )?;
        store.db.execute(
            "INSERT INTO skill_installs(machine,skill,revision,claude,codex,agy) VALUES('machine:core','x','r1',0,1,0)",
            [],
        )?;
        let local =
            [json!({"machineId":"machine:core","cli":"codex","skill":"x","status":"conflict"})];
        store.db.execute(
            "INSERT INTO ssh_machines(id,machine) VALUES('machine:other','{\"id\":\"machine:other\"}')",
            [],
        )?;
        assert_eq!(codex_rows(&mut catalog, &store.db, &id, None), local);
        store.db.execute(
            "INSERT INTO desktops(client,machine,route) VALUES('old','{\"id\":\"machine:old\",\"hcMachineId\":\"core\"}',NULL)",
            [],
        )?;
        assert_eq!(codex_rows(&mut catalog, &store.db, &id, None), local);
        store.db.execute(
            "INSERT INTO desktops(client,machine,route) VALUES('desk','{\"id\":\"machine:desk\",\"hcMachineId\":\"core\"}','desk')",
            [],
        )?;
        assert!(codex_rows(&mut catalog, &store.db, &id, None).is_empty());
        store
            .db
            .execute("DELETE FROM desktops WHERE client='desk'", [])?;
        assert_eq!(codex_rows(&mut catalog, &store.db, &id, None), local);
        store.db.execute(
            "INSERT INTO ssh_machines(id,machine) VALUES('machine:ssh',?1)",
            [json!({"id":"machine:ssh","hcMachineId":"core","config":{"profileId":profile["id"]}}).to_string()],
        )?;
        assert_eq!(
            codex_rows(&mut catalog, &store.db, &id, None),
            [json!({"machineId":"machine:ssh","cli":"codex","skill":"x","status":"missing"})]
        );
        Ok(())
    }

    #[test]
    fn the_control_plane_machine_shows_the_current_core_and_otherwise_the_latest_sync() -> Result<()>
    {
        let scratch = option_env!("CARGO_TARGET_DIR").map_or_else(
            || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"),
            PathBuf::from,
        );
        fs::create_dir_all(&scratch)?;
        let dir = tempfile::tempdir_in(scratch)?;
        let (mut catalog, _) = Catalog::scan(&dir.path().join("config"))?;
        let pack = catalog
            .run(
                Kind::SkillPack,
                "create",
                &json!({"name":"P","source":{"kind":"directory","path":"/src"},"lockedCommit":"c1","enabledSkills":["x"]}),
            )
            .map_err(|e| anyhow::anyhow!(e.message))?;
        let id = pack["id"].as_str().unwrap().to_owned();
        let store = Store::open(dir.path())?;
        store_scan(
            &store.db,
            &id,
            "c1",
            &[Found {
                name: "x".into(),
                description: Some("Fixture skill".into()),
                path: "x".into(),
                revision: "r1".into(),
            }],
        )?;
        for (core, codex) in [("a", 0), ("z", 1), ("m", 0)] {
            store.db.execute(
                "INSERT INTO skill_installs(machine,skill,revision,claude,codex,agy) VALUES(?1,'x','r1',0,?2,0)",
                rusqlite::params![format!("machine:{core}"), codex],
            )?;
        }
        let shown = |core: &str, status: &str| {
            vec![
                json!({"machineId":format!("machine:{core}"),"cli":"codex","skill":"x","status":status}),
            ]
        };
        assert_eq!(
            codex_rows(&mut catalog, &store.db, &id, None),
            shown("m", "synced")
        );
        assert_eq!(
            codex_rows(&mut catalog, &store.db, &id, Some("z")),
            shown("z", "conflict")
        );
        assert!(codex_rows(&mut catalog, &store.db, &id, Some("new")).is_empty());
        store.db.execute(
            "INSERT INTO ssh_machines(id,machine) VALUES('machine:ssh','{\"id\":\"machine:ssh\"}')",
            [],
        )?;
        store.db.execute(
            "INSERT INTO skill_installs(machine,skill,revision,claude,codex,agy) VALUES('machine:ssh','x','r1',0,0,0)",
            [],
        )?;
        crate::db::forget_other_local(&store.db, "machine:z")?;
        let left: Vec<String> = store
            .db
            .prepare("SELECT machine FROM skill_installs ORDER BY machine")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(left, ["machine:ssh", "machine:z"]);
        assert_eq!(
            codex_rows(&mut catalog, &store.db, &id, None),
            shown("z", "conflict")
        );
        Ok(())
    }
}
