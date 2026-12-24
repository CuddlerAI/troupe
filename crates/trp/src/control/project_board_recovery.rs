use super::Fault;
use crate::config::FileSnapshot;
use anyhow::{Context, Result, ensure};
use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;
use troupe_contract::events::Event;

const JOURNAL: &str = "project-board-pending.json";

#[derive(Deserialize, Serialize)]
struct Journal {
    config_root: PathBuf,
    sequence: i64,
    event: String,
    files: BTreeMap<PathBuf, FileSnapshot>,
}

fn target(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative == Path::new(crate::config::MIGRATION_MARKER) {
        return checked_file(root.join(relative));
    }
    let mut parts = relative.components();
    let (Some(Component::Normal(directory)), Some(Component::Normal(_)), None) =
        (parts.next(), parts.next(), parts.next())
    else {
        anyhow::bail!("Invalid Project board recovery path {}", relative.display());
    };
    ensure!(
        matches!(
            (
                directory.to_str(),
                relative.extension().and_then(|s| s.to_str())
            ),
            (
                Some("project-boards" | "teams" | ".retired-team-templates"),
                Some("json")
            ) | (Some("projects" | "managers"), Some("md"))
        ),
        "Unexpected Project board recovery file {}",
        relative.display()
    );
    let parent = root.join(directory);
    ensure!(
        fs::symlink_metadata(&parent)?.is_dir(),
        "Invalid configuration directory {}",
        parent.display()
    );
    checked_file(root.join(relative))
}

fn checked_file(path: PathBuf) -> Result<PathBuf> {
    match fs::symlink_metadata(&path) {
        Ok(metadata) => ensure!(
            metadata.is_file(),
            "Invalid configuration file {}",
            path.display()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    Ok(path)
}

impl Journal {
    fn prepare(
        data: &Path,
        config: &Path,
        sequence: i64,
        event: &Event,
        paths: Vec<PathBuf>,
    ) -> Result<Self> {
        let mut files = BTreeMap::new();
        for path in paths {
            let relative = path.strip_prefix(config)?;
            let path = target(config, relative)?;
            files.insert(relative.to_owned(), FileSnapshot::read(&path)?);
        }
        let journal = Self {
            config_root: config.canonicalize()?,
            sequence,
            event: serde_json::to_string(event)?,
            files,
        };
        let mut file = NamedTempFile::new_in(data)?;
        serde_json::to_writer(&mut file, &journal)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(data.join(JOURNAL))?;
        fs::File::open(data)?.sync_all()?;
        Ok(journal)
    }

    fn restore(&self, config: &Path) -> Result<()> {
        ensure!(
            config.canonicalize()? == self.config_root,
            "Project board recovery uses a different configuration directory"
        );
        let targets = self
            .files
            .iter()
            .map(|(relative, snapshot)| Ok((target(config, relative)?, snapshot)))
            .collect::<Result<Vec<_>>>()?;
        for (path, snapshot) in targets {
            snapshot.restore(&path)?;
        }
        Ok(())
    }
}

pub(crate) fn recover(data: &Path, config: &Path) -> Result<()> {
    let path = data.join(JOURNAL);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let journal: Journal =
        serde_json::from_slice(&bytes).context("Read pending Project board change")?;
    let db = crate::db::open_readonly(&data.join("state.sqlite3"))?;
    let committed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE sequence=?1 AND event=?2)",
        params![journal.sequence, journal.event],
        |row| row.get(0),
    )?;
    if !committed {
        journal.restore(config)?;
    }
    fs::remove_file(path)?;
    Ok(())
}

pub(super) fn commit(
    data: &Path,
    config: &Path,
    tx: Transaction<'_>,
    event: &Event,
    paths: Vec<PathBuf>,
    write: impl FnOnce() -> Result<(), Fault>,
) -> Result<i64, Fault> {
    commit_config(data, config, tx, std::slice::from_ref(event), paths, write)
}

pub(crate) fn commit_config(
    data: &Path,
    config: &Path,
    tx: Transaction<'_>,
    events: &[Event],
    paths: Vec<PathBuf>,
    write: impl FnOnce() -> Result<(), Fault>,
) -> Result<i64, Fault> {
    for event in events {
        crate::runtime_store::event(&tx, event)?;
    }
    let event = events.last().context("Missing configuration event")?;
    let sequence = crate::db::latest_from(&tx)?;
    let journal = Journal::prepare(data, config, sequence, event, paths)?;
    let result = write().and_then(|()| tx.commit().map_err(Fault::from));
    if let Err(fault) = result {
        journal
            .restore(config)
            .with_context(|| format!("Restore failed Project board change: {}", fault.message))?;
        fs::remove_file(data.join(JOURNAL)).context("Clear reverted Project board change")?;
        return Err(fault);
    }
    if let Err(error) = fs::remove_file(data.join(JOURNAL)) {
        eprintln!("Could not clear committed Project board change at {sequence}: {error}");
    }
    Ok(sequence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, os::unix::fs::PermissionsExt, process};
    use troupe_contract::ids::ProjectId;

    #[test]
    fn interrupted_write_recovers_files_and_committed_event() -> Result<()> {
        const PHASE: &str = "TRP_TEST_BOARD_EXIT_AFTER_COMMIT";
        if let Some(after_commit) = env::var_os(PHASE) {
            let data = env::current_dir()?;
            let config = data.join("config");
            let board = config.join("project-boards/p.json");
            let team = config.join("teams/t.json");
            let mut store = crate::db::Store::open(&data)?;
            let tx = store.db.transaction()?;
            let event = Event::ProjectBoardChanged {
                project_id: ProjectId("p".into()),
                revision: 1,
            };
            crate::runtime_store::event(&tx, &event)?;
            let sequence = crate::db::latest_from(&tx)?;
            Journal::prepare(
                &data,
                &config,
                sequence,
                &event,
                vec![board.clone(), team.clone()],
            )?;
            crate::config::write_bytes(&board, b"new board")?;
            fs::set_permissions(&board, fs::Permissions::from_mode(0o600))?;
            crate::config::write_bytes(&team, b"new team")?;
            if after_commit == "1" {
                tx.commit()?;
            }
            #[expect(
                clippy::disallowed_methods,
                reason = "This crash fixture must bypass transaction destructors"
            )]
            process::exit(73);
        }
        for after_commit in [false, true] {
            let temp = tempfile::tempdir()?;
            let data = temp.path();
            let config = data.join("config");
            fs::create_dir_all(config.join("project-boards"))?;
            fs::create_dir_all(config.join("teams"))?;
            let board = config.join("project-boards/p.json");
            let team = config.join("teams/t.json");
            fs::write(&board, b"old board")?;
            fs::set_permissions(&board, fs::Permissions::from_mode(0o640))?;
            let status = process::Command::new(env::current_exe()?)
                .arg("project_board_recovery::tests::interrupted_write_recovers_files_and_committed_event")
                .current_dir(data)
                .env(PHASE, if after_commit { "1" } else { "0" })
                .status()?;
            assert_eq!(status.code(), Some(73));
            assert_eq!(fs::read(&board)?, b"new board");
            assert_eq!(fs::read(&team)?, b"new team");
            assert!(data.join(JOURNAL).is_file());
            recover(data, &config)?;
            recover(data, &config)?;
            let db = crate::db::open_readonly(&data.join("state.sqlite3"))?;
            let events: i64 = db.query_row("SELECT count(*) FROM events WHERE json_extract(event,'$.kind')='projectBoardChanged'", [], |row| row.get(0))?;
            assert_eq!(events, i64::from(after_commit));
            assert_eq!(team.exists(), after_commit);
            if after_commit {
                assert_eq!(fs::read(board)?, b"new board");
            } else {
                assert_eq!(fs::read(&board)?, b"old board");
                assert_eq!(fs::metadata(board)?.permissions().mode() & 0o777, 0o640);
            }
        }
        Ok(())
    }
}
