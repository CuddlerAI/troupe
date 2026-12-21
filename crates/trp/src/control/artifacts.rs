use super::*;
use rusqlite::OptionalExtension;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ArtifactKind {
    Task,
    Result,
    Handoff,
}

impl ArtifactKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Result => "result",
            Self::Handoff => "handoff",
        }
    }

    fn parse(raw: &str) -> Result<Self> {
        match raw {
            "task" => Ok(Self::Task),
            "result" => Ok(Self::Result),
            "handoff" => Ok(Self::Handoff),
            other => anyhow::bail!("invalid artifact kind: {other}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StoredArtifact {
    pub(super) name: String,
    pub(super) kind: ArtifactKind,
    pub(super) control_path: String,
    pub(super) size_bytes: u64,
}

pub(super) enum PullOutcome {
    Synced,
    Missing,
    Skipped,
}

fn session_number(session: &SessionId) -> Result<&str> {
    session
        .0
        .strip_prefix("session:")
        .filter(|value| component(value))
        .context("invalid Session ID")
}

pub(super) fn normalize_name(name: &str) -> Result<String> {
    let mut parts = Vec::new();
    for part in Path::new(name).components() {
        let Component::Normal(segment) = part else {
            anyhow::bail!("invalid artifact path");
        };
        let segment = segment.to_str().context("artifact path must be UTF-8")?;
        ensure!(component(segment), "invalid artifact path segment");
        parts.push(segment);
    }
    ensure!(!parts.is_empty(), "empty artifact path");
    Ok(parts.join("/"))
}

pub(super) fn handoff_name(path: &str) -> Result<String> {
    let name = Path::new(path)
        .file_name()
        .and_then(|value| value.to_str())
        .context("missing handoff filename")?;
    ensure!(
        name.starts_with("handoff-") && name.ends_with(".md"),
        "invalid handoff filename"
    );
    normalize_name(name)
}

pub(super) fn artifact_name_for_path(manager_dir: &str, path: &str) -> Result<String> {
    if let Ok(relative) = Path::new(path).strip_prefix(Path::new(manager_dir))
        && let Some(text) = relative.to_str()
        && let Ok(normalized) = normalize_name(text)
    {
        return Ok(normalized);
    }
    let basename = Path::new(path)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file.md");
    let safe: String = basename
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || "._-".contains(ch) {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let safe = if safe.is_empty() || safe == "." || safe == ".." {
        "file.md".to_owned()
    } else {
        safe
    };
    let hash = troupe_contract::openrpc::canonical_json_hash(&json!(path));
    normalize_name(&format!("delivered/{}-{safe}", &hash[..12]))
}

fn stage_artifact(path: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
    let parent = path.parent().context("missing artifact directory")?;
    crate::private_dir(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    Ok(staged)
}

pub(super) fn write_authoritative(
    state: &Shared,
    session: &SessionId,
    kind: ArtifactKind,
    name: &str,
    bytes: &[u8],
) -> Result<StoredArtifact> {
    let number = session_number(session)?;
    let normalized = normalize_name(name)?;
    let control_path = format!("sessions/{number}/{normalized}");
    let full_path = state.borrow().data.join(&control_path);
    stage_artifact(&full_path, bytes)?.persist(&full_path)?;
    let size_bytes = bytes.len() as u64;
    state.borrow().store.db.execute(
        "INSERT INTO session_artifact_files(session,name,kind,control_path,size_bytes,updated_at)
         VALUES(?,?,?,?,?,unixepoch())
         ON CONFLICT(session,name) DO UPDATE SET
           kind=excluded.kind,
           control_path=excluded.control_path,
           size_bytes=excluded.size_bytes,
           updated_at=unixepoch()",
        params![
            session.0,
            normalized,
            kind.as_str(),
            control_path,
            size_bytes as i64
        ],
    )?;
    Ok(StoredArtifact {
        name: normalized,
        kind,
        control_path,
        size_bytes,
    })
}

pub(super) fn read_authoritative(
    state: &Shared,
    session: &SessionId,
    name: &str,
) -> Result<Option<Vec<u8>>> {
    let normalized = normalize_name(name)?;
    let path: Option<PathBuf> = {
        let s = state.borrow();
        let control_path: Option<String> = s
            .store
            .db
            .query_row(
                "SELECT control_path FROM session_artifact_files WHERE session=? AND name=?",
                params![session.0, normalized],
                |row| row.get(0),
            )
            .optional()?;
        control_path.map(|relative| s.data.join(relative))
    };
    let Some(path) = path else {
        return Ok(None);
    };
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn exists(state: &Shared, session: &SessionId, name: &str) -> Result<bool> {
    let normalized = normalize_name(name)?;
    let s = state.borrow();
    let control_path: Option<String> = s
        .store
        .db
        .query_row(
            "SELECT control_path FROM session_artifact_files WHERE session=? AND name=?",
            params![session.0, normalized],
            |row| row.get(0),
        )
        .optional()?;
    Ok(control_path.is_some_and(|relative| s.data.join(relative).is_file()))
}

pub(super) fn list_for_session(
    state: &Shared,
    session: &SessionId,
    kinds: &[ArtifactKind],
) -> Result<Vec<StoredArtifact>> {
    if kinds.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; kinds.len()].join(",");
    let sql = format!(
        "SELECT name,kind,control_path,size_bytes FROM session_artifact_files
         WHERE session=? AND kind IN ({placeholders}) ORDER BY name"
    );
    let s = state.borrow();
    let mut stmt = s.store.db.prepare(&sql)?;
    let kind_names: Vec<&'static str> = kinds.iter().map(|kind| kind.as_str()).collect();
    let mut values: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(kind_names.len() + 1);
    values.push(&session.0);
    for kind in &kind_names {
        values.push(kind);
    }
    let raw_rows = stmt
        .query_map(rusqlite::params_from_iter(values), |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?.max(0) as u64,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    raw_rows
        .into_iter()
        .map(|(name, kind, control_path, size_bytes)| {
            Ok(StoredArtifact {
                name,
                kind: ArtifactKind::parse(&kind)?,
                control_path,
                size_bytes,
            })
        })
        .collect()
}

pub(super) fn remove_session_dir(data: &Path, session: &SessionId) -> Result<()> {
    let Ok(number) = session_number(session) else {
        return Ok(());
    };
    let dir = data.join("sessions").join(number);
    if dir.try_exists()? {
        fs::remove_dir_all(dir)?;
    }
    Ok(())
}

pub(super) fn exec_output_bytes(result: &Value) -> Result<Vec<u8>> {
    ensure!(
        result["code"] == 0,
        "Machine command failed: {}",
        String::from_utf8_lossy(&STANDARD.decode(result["stderr"].as_str().unwrap_or(""))?)
    );
    ensure!(result["truncated"] == false, "Incomplete Machine output");
    Ok(STANDARD.decode(
        result["stdout"]
            .as_str()
            .context("Machine returned no output")?,
    )?)
}

pub(super) async fn read_remote_bytes(
    peer: &mut Peer,
    on: Option<&str>,
    path: &str,
    size: u64,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(size as usize);
    while (bytes.len() as u64) < size {
        let result = peer
            .call(
                "machine.exec",
                json!({
                    "on": on,
                    "argv": [
                        "trp",
                        "transcript",
                        "read",
                        path,
                        "--from",
                        bytes.len().to_string(),
                        "--max",
                        archive::COPY_CHUNK.to_string()
                    ]
                }),
            )
            .await?;
        let chunk =
            exec_output_bytes(&result).with_context(|| format!("Failed to read file {path}"))?;
        if chunk.is_empty() {
            break;
        }
        bytes.extend(chunk);
    }
    Ok(bytes)
}

pub(super) async fn write_remote_bytes(
    peer: &mut Peer,
    on: Option<&str>,
    target: &Path,
    bytes: &[u8],
) -> Result<()> {
    if let Some(parent) = target.parent() {
        exec(
            peer,
            on,
            json!(["sh", "-c", "umask 077 && mkdir -p -- \"$1\"", "trp", parent]),
        )
        .await?;
    }
    launch::write(peer, on, target, bytes).await
}

pub(super) async fn pull_remote_file(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    session: &SessionId,
    kind: ArtifactKind,
    name: &str,
    remote_path: &Path,
) -> Result<PullOutcome> {
    let output = exec(peer, on, json!(["trp", "archive-files", "", remote_path])).await?;
    let rows: Vec<Value> = serde_json::from_str(&output)?;
    let Some(row) = rows.first() else {
        return Ok(PullOutcome::Missing);
    };
    let path = row["path"]
        .as_str()
        .context("Machine returned no file path")?;
    let size = row["size"]
        .as_u64()
        .context("Machine returned no file size")?;
    if size > archive::COPY_LIMIT || row["private"] == true {
        return Ok(PullOutcome::Skipped);
    }
    let bytes = read_remote_bytes(peer, on, path, size).await?;
    write_authoritative(state, session, kind, name, &bytes)?;
    Ok(PullOutcome::Synced)
}

pub(super) fn manager_location(
    state: &Shared,
    session: &SessionId,
) -> Result<Option<(String, String)>> {
    Ok(state
        .borrow()
        .store
        .db
        .query_row(
            "SELECT machine,directory FROM session_locations WHERE id=?",
            [&session.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

pub(super) async fn sync_task_from_manager(
    state: &Shared,
    peer: &mut Peer,
    session: &SessionId,
) -> Result<bool> {
    let Some((core, dir)) = manager_location(state, session)? else {
        return exists(state, session, "task.md");
    };
    let MachineRoute::Address(on) = available_route(state, peer, &core).await? else {
        return exists(state, session, "task.md");
    };
    let remote_task = Path::new(&dir).join("task.md");
    match pull_remote_file(
        state,
        peer,
        on.as_deref(),
        session,
        ArtifactKind::Task,
        "task.md",
        &remote_task,
    )
    .await?
    {
        PullOutcome::Synced | PullOutcome::Skipped => return Ok(true),
        PullOutcome::Missing => {}
    }
    if let Some(bytes) = read_authoritative(state, session, "task.md")? {
        let absent = exec(
            peer,
            on.as_deref(),
            json!([
                "sh",
                "-c",
                "if [ -e \"$1\" ] || [ -L \"$1\" ]; then printf exists; else printf missing; fi",
                "trp",
                remote_task
            ]),
        )
        .await?;
        if absent.trim() == "missing" {
            write_remote_bytes(peer, on.as_deref(), &remote_task, &bytes).await?;
        }
        return Ok(true);
    }
    Ok(false)
}

pub(super) async fn sync_task_from_manager_fresh(
    state: &Shared,
    session: &SessionId,
) -> Result<bool> {
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    sync_task_from_manager(state, &mut peer, session).await
}

pub(super) async fn mirror_task_to_machine(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    session: &SessionId,
    target_dir: &Path,
) -> Result<bool> {
    let Some(bytes) = read_authoritative(state, session, "task.md")? else {
        return Ok(false);
    };
    write_remote_bytes(peer, on, &target_dir.join("task.md"), &bytes).await?;
    Ok(true)
}

pub(super) async fn mirror_all_to_manager(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    session: &SessionId,
    manager_dir: &Path,
) -> Result<()> {
    let artifacts = list_for_session(
        state,
        session,
        &[
            ArtifactKind::Task,
            ArtifactKind::Result,
            ArtifactKind::Handoff,
        ],
    )?;
    for item in artifacts {
        if item.name.starts_with("delivered/") {
            continue;
        }
        let path = state.borrow().data.join(&item.control_path);
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        write_remote_bytes(peer, on, &manager_dir.join(&item.name), &bytes).await?;
    }
    Ok(())
}

async fn missing_remote_results<'a>(
    peer: &mut Peer,
    on: &str,
    dir: &str,
    mut items: &'a [StoredArtifact],
) -> Result<Vec<&'a StoredArtifact>> {
    const PROBE: &str = r#"set -eu
dir=$1
shift
i=0
for name do
    if [ ! -f "$dir/$name" ]; then printf '%s\n' "$i"; fi
    i=$((i + 1))
done"#;
    const BATCH_BYTES: usize = 32 * 1024;
    let mut missing = Vec::new();
    while !items.is_empty() {
        let mut argv = vec!["sh", "-c", PROBE, "trp", dir];
        let prefix = argv.len();
        let mut bytes = 0;
        for item in items {
            bytes += item.name.len() + 1 + size_of::<usize>();
            if bytes > BATCH_BYTES {
                break;
            }
            argv.push(&item.name);
        }
        ensure!(argv.len() > prefix, "Result file path too long");
        let (batch, rest) = items.split_at(argv.len() - prefix);
        let output = exec(peer, Some(on), json!(argv)).await?;
        for line in output.lines() {
            let index = line.parse::<usize>().context("Invalid result file index")?;
            missing.push(
                batch
                    .get(index)
                    .context("Result file index out of bounds")?,
            );
        }
        items = rest;
    }
    Ok(missing)
}

pub(super) async fn mirror_missing_results_fresh(
    state: &Shared,
    session: &SessionId,
) -> Result<bool> {
    let artifacts = list_for_session(state, session, &[ArtifactKind::Result])?;
    let active: Vec<StoredArtifact> = artifacts
        .into_iter()
        .filter(|item| !item.name.starts_with("delivered/"))
        .collect();
    if active.is_empty() {
        return Ok(true);
    }
    let Some((core, dir)) = manager_location(state, session)? else {
        return Ok(false);
    };
    let mut peer = Peer::bounded(Duration::from_secs(15)).await?;
    let MachineRoute::Address(on) = available_route(state, &mut peer, &core).await? else {
        return Ok(false);
    };
    let manager_dir = Path::new(&dir);
    let data = state.borrow().data.clone();
    if let Some(on) = on.as_deref() {
        for item in missing_remote_results(&mut peer, on, &dir, &active).await? {
            if let Ok(bytes) = fs::read(data.join(&item.control_path)) {
                write_remote_bytes(&mut peer, Some(on), &manager_dir.join(&item.name), &bytes)
                    .await?;
            }
        }
    } else {
        for item in active {
            let target = manager_dir.join(&item.name);
            if target.is_file() {
                continue;
            }
            let Ok(bytes) = fs::read(data.join(&item.control_path)) else {
                continue;
            };
            let staged = stage_artifact(&target, &bytes)?;
            staged
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o644))?;
            if let Err(error) = staged.persist_noclobber(&target)
                && (error.error.kind() != std::io::ErrorKind::AlreadyExists || !target.is_file())
            {
                return Err(error.into());
            }
        }
    }
    Ok(true)
}

pub(super) async fn sync_delivered(
    state: &Shared,
    peer: &mut Peer,
    on: Option<&str>,
    session: &SessionId,
    manager_dir: &str,
    delivered: &[String],
) -> Result<HashMap<String, String>> {
    let mut argv = vec![json!("trp"), json!("archive-files"), json!(manager_dir)];
    argv.extend(delivered.iter().map(|path| json!(path)));
    let output = exec(peer, on, json!(argv)).await?;
    let rows: Vec<Value> = serde_json::from_str(&output)?;
    let mut mapped = HashMap::new();
    let mut kept_delivered = HashSet::new();
    for row in &rows {
        let path = row["path"]
            .as_str()
            .context("Machine returned no file path")?;
        let size = row["size"]
            .as_u64()
            .context("Machine returned no file size")?;
        if size > archive::COPY_LIMIT || row["private"] == true {
            continue;
        }
        let name = artifact_name_for_path(manager_dir, path)?;
        let kind = if name == "task.md" {
            ArtifactKind::Task
        } else {
            ArtifactKind::Result
        };
        let bytes = read_remote_bytes(peer, on, path, size).await?;
        write_authoritative(state, session, kind, &name, &bytes)?;
        if name.starts_with("delivered/") {
            kept_delivered.insert(name.clone());
        }
        mapped.insert(path.to_owned(), name);
    }
    let stale_delivered: Vec<(String, String)> = {
        let s = state.borrow();
        let mut stmt = s.store.db.prepare(
            "SELECT name,control_path FROM session_artifact_files WHERE session=? AND name LIKE 'delivered/%'",
        )?;
        let rows = stmt
            .query_map([&session.0], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .filter(|(name, _)| !kept_delivered.contains(name))
            .collect()
    };
    if !stale_delivered.is_empty() {
        let data = state.borrow().data.clone();
        for (name, control_path) in stale_delivered {
            let full = data.join(&control_path);
            let _ = fs::remove_file(&full);
            state.borrow().store.db.execute(
                "DELETE FROM session_artifact_files WHERE session=? AND name=?",
                params![session.0, name],
            )?;
        }
    }
    Ok(mapped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn mirror_missing_results_skips_hc_without_active_results() -> Result<()> {
        const ROOT: &str = "TROUPE_TEST_NO_ACTIVE_RESULTS";
        const FAILURE: &str =
            "mirror_missing_results_fresh must skip hc when no Result artifacts are active";
        let Some(root) = std::env::var_os(ROOT) else {
            let dir = tempfile::tempdir()?;
            let output = std::process::Command::new(std::env::current_exe()?)
                .arg("artifacts::tests::mirror_missing_results_skips_hc_without_active_results")
                .env(ROOT, dir.path())
                .env_remove("TROUPE_HC_SESSION")
                .env("HC_SOCKET", dir.path().join("no-hc.sock"))
                .output()?;
            assert!(
                output.status.success() && dir.path().join("state.sqlite3").is_file(),
                "{FAILURE}\n{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return Ok(());
        };
        let dir = Path::new(&root);
        assert_eq!(crate::hc::socket_path()?, dir.join("no-hc.sock"));
        let state = crate::control::test_state_on_disk(dir)?;
        let session = SessionId("session:0123456789abcdef0123456789abcdef".into());
        state.borrow().store.db.execute(
            "INSERT INTO session_locations(id,project,machine,directory) VALUES(?,'sample','worker',?)",
            params![session.0, dir.to_str().unwrap()],
        )?;
        let empty = mirror_missing_results_fresh(&state, &session).await;
        write_authoritative(
            &state,
            &session,
            ArtifactKind::Result,
            "delivered/result.md",
            b"done",
        )?;
        let delivered = mirror_missing_results_fresh(&state, &session).await;
        assert!(
            matches!(empty, Ok(true)) && matches!(delivered, Ok(true)),
            "{FAILURE} (empty table {empty:?}, delivered/ only {delivered:?})"
        );
        write_authoritative(
            &state,
            &session,
            ArtifactKind::Result,
            "panes/rd/result.md",
            b"active",
        )?;
        let error = mirror_missing_results_fresh(&state, &session)
            .await
            .unwrap_err();
        assert!(
            error.is::<std::io::Error>(),
            "Expected an hc connection attempt for active Result artifacts, got {error:#}"
        );
        Ok(())
    }

    #[test]
    fn authoritative_round_trip_and_cleanup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let session = SessionId("session:0123456789abcdef0123456789abcdef".into());
        let saved = write_authoritative(&state, &session, ArtifactKind::Task, "task.md", b"goal")?;
        assert_eq!(
            saved.control_path,
            "sessions/0123456789abcdef0123456789abcdef/task.md"
        );
        assert_eq!(saved.size_bytes, 4);
        assert!(exists(&state, &session, "task.md")?);
        assert_eq!(
            read_authoritative(&state, &session, "task.md")?,
            Some(b"goal".to_vec())
        );
        write_authoritative(
            &state,
            &session,
            ArtifactKind::Result,
            "panes/rd/result.md",
            b"done",
        )?;
        write_authoritative(
            &state,
            &session,
            ArtifactKind::Handoff,
            "handoff-rd-1.md",
            b"handoff",
        )?;
        let listed = list_for_session(
            &state,
            &session,
            &[ArtifactKind::Task, ArtifactKind::Result],
        )?;
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].name, "panes/rd/result.md");
        assert_eq!(listed[0].kind, ArtifactKind::Result);
        assert_eq!(listed[1].name, "task.md");
        assert_eq!(listed[1].kind, ArtifactKind::Task);
        let data = state.borrow().data.clone();
        remove_session_dir(&data, &session)?;
        assert!(
            !data
                .join("sessions/0123456789abcdef0123456789abcdef")
                .exists()
        );
        Ok(())
    }

    #[test]
    fn rejects_path_traversal_artifact_names() {
        assert!(normalize_name("../secret.md").is_err());
        assert!(normalize_name("/etc/passwd").is_err());
        assert!(normalize_name("").is_err());
        assert_eq!(
            normalize_name("panes/rd/result.md").unwrap(),
            "panes/rd/result.md"
        );
    }
}
