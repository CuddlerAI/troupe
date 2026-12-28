use super::*;
use rusqlite::{Connection, OptionalExtension};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::{FileExt, OpenOptionsExt},
    path::PathBuf,
};
use troupe_contract::conversation::{AttachmentKind, ConversationAttachment};

const MAX_BYTES: u64 = 10 * 1024 * 1024;
const CHUNK_SIZE: usize = 256 * 1024;
const HC_SEGMENT: usize = 2 * 1024 * 1024;
const WRITE_TIMEOUT: Duration = Duration::from_secs(40);
const ASSEMBLE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_DRAFTS: u32 = 32;

struct Stored {
    metadata: ConversationAttachment,
    received: u64,
    status: String,
    claimed: bool,
}

fn lookup(
    db: &Connection,
    session: &SessionId,
    id: &AttachmentId,
) -> rusqlite::Result<Option<Stored>> {
    db.query_row(
        "SELECT kind,name,mime_type,size_bytes,remote_path,received_bytes,status,sent_entry_id IS NOT NULL OR queue_id IS NOT NULL
         FROM conversation_attachments WHERE session=? AND id=?",
        params![session.0, id.0],
        |row| {
            let kind = match row.get::<_, String>(0)?.as_str() {
                "image" => AttachmentKind::Image,
                _ => AttachmentKind::File,
            };
            Ok(Stored {
                metadata: ConversationAttachment {
                    id: id.clone(),
                    kind,
                    name: row.get(1)?,
                    mime_type: row.get(2)?,
                    size_bytes: row.get(3)?,
                    remote_path: row.get(4)?,
                },
                received: row.get(5)?,
                status: row.get(6)?,
                claimed: row.get(7)?,
            })
        },
    )
    .optional()
}

fn record(db: &Connection, session: &SessionId, id: &AttachmentId) -> Result<Stored, Fault> {
    lookup(db, session, id)?
        .ok_or_else(|| Fault::invalid("Attachment does not exist in this session".into()))
}

pub(super) fn ready_draft(
    db: &Connection,
    session: &SessionId,
    id: &AttachmentId,
) -> Result<ConversationAttachment, Fault> {
    let row = record(db, session, id)?;
    if row.status != "ready" || row.claimed {
        return Err(Fault::invalid(
            "Attachment is not a ready, unsent draft".into(),
        ));
    }
    Ok(row.metadata)
}

pub(super) fn retained(
    state: &State,
    session: &SessionId,
    entry: &str,
    id: &AttachmentId,
) -> Result<ConversationAttachment, Fault> {
    let db = &state.store.db;
    let row = record(db, session, id)?;
    let bound: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM conversation_attachments WHERE session=? AND id=?
         AND status='ready' AND sent_entry_id=? AND queue_id IS NULL)",
        params![session.0, id.0, entry],
        |r| r.get(0),
    )?;
    if !bound
        || !local_path(&state.data, session, id)?
            .metadata()
            .is_ok_and(|file| file.is_file() && file.len() == row.metadata.size_bytes)
    {
        return Err(Fault::invalid("Original attachment is unavailable".into()));
    }
    Ok(row.metadata)
}

pub(super) fn writable(db: &Connection, id: &SessionId) -> Result<(), Fault> {
    let session: Session = store::get(db, "session", &id.0)?;
    if matches!(session.phase, SessionPhase::Archived) {
        return Err(Fault::invalid("Archived sessions are read-only".into()));
    }
    if let Some(id) = &session.worktree_id {
        let worktree: Worktree = store::get(db, "worktree", &id.0)?;
        if archive::conversation_frozen(&session, &worktree) {
            return Err(Fault::invalid("This session is being archived".into()));
        }
    }
    Ok(())
}

pub(super) fn check_closing(state: &State, session: &SessionId) -> Result<(), Fault> {
    if state
        .attachment_operations
        .for_manager(&session.0)
        .try_lock()
        .is_err()
    {
        return Err(Fault::invalid("This session is closing".into()));
    }
    Ok(())
}

fn check_upload(state: &Shared, id: &SessionId) -> Result<(), Fault> {
    let s = state.borrow();
    check_closing(&s, id)?;
    writable(&s.store.db, id)
}

fn local_path(data: &Path, session: &SessionId, id: &AttachmentId) -> Result<PathBuf> {
    let number = session
        .0
        .strip_prefix("session:")
        .filter(|s| component(s))
        .context("Invalid session ID")?;
    ensure!(
        id.0.strip_prefix("attachment:").is_some_and(component),
        "Invalid attachment ID"
    );
    Ok(data.join("attachments").join(number).join(&id.0))
}

fn valid_name(name: &str) -> bool {
    name.len() <= 255
        && !name.trim().is_empty()
        && name != "."
        && !name.contains("..")
        && !name.starts_with('-')
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

fn valid_mime(mime: &str) -> bool {
    fn token(value: &str) -> bool {
        value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
    }
    mime.len() <= 128
        && mime
            .split_once('/')
            .is_some_and(|(a, b)| token(a) && token(b))
}

fn remote_name(name: &str) -> String {
    fn prefix(value: &str, limit: usize) -> &str {
        &value[..value.floor_char_boundary(limit.min(value.len()))]
    }
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "._-".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let Some((stem, extension)) = safe
        .rsplit_once('.')
        .filter(|(stem, extension)| !stem.is_empty() && !extension.is_empty())
    else {
        return prefix(&safe, 180).to_owned();
    };
    let extension = prefix(extension, 179 - stem.chars().next().unwrap().len_utf8());
    format!("{}.{}", prefix(stem, 179 - extension.len()), extension)
}

pub(super) fn begin(state: &Shared, input: BeginAttachment) -> Result<Value, Fault> {
    check_upload(state, &input.session_id)?;
    if !(1..=MAX_BYTES).contains(&input.size_bytes) {
        return Err(Fault::invalid(
            "Attach a nonempty file of at most 10 MiB".into(),
        ));
    }
    if !valid_mime(&input.mime_type) {
        return Err(Fault::invalid(
            "Use a MIME type/subtype of at most 128 bytes".into(),
        ));
    }
    if !valid_name(&input.name) {
        return Err(Fault::invalid(
            "Choose a filename of at most 255 bytes without paths, control characters, '..', or a leading '-'".into(),
        ));
    }
    let id = AttachmentId(format!("attachment:{}", channels::random_id()?));
    let s = state.borrow();
    let count: u32 = s.store.db.query_row(
        "SELECT COUNT(*) FROM conversation_attachments WHERE session=? AND sent_entry_id IS NULL AND queue_id IS NULL",
        [&input.session_id.0],
        |r| r.get(0),
    )?;
    if count >= MAX_DRAFTS {
        return Err(Fault::invalid(format!(
            "Remove an unsent attachment before adding more than {MAX_DRAFTS} drafts"
        )));
    }
    let path = local_path(&s.data, &input.session_id, &id)?;
    crate::private_dir(path.parent().context("Missing attachment directory")?)?;
    let part = path.with_extension("part");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&part)
        .map_err(anyhow::Error::from)?;
    let kind = if input
        .mime_type
        .split_once('/')
        .is_some_and(|(major, _)| major.eq_ignore_ascii_case("image"))
    {
        "image"
    } else {
        "file"
    };
    if let Err(error) = s.store.db.execute(
        "INSERT INTO conversation_attachments(id,session,name,mime_type,kind,size_bytes,status)
         VALUES(?,?,?,?,?,?,'uploading')",
        params![
            id.0,
            input.session_id.0,
            input.name,
            input.mime_type,
            kind,
            input.size_bytes
        ],
    ) {
        missing_ok(fs::remove_file(part))?;
        return Err(error.into());
    }
    Ok(json!(BeginAttachmentResult {
        attachment_id: id,
        chunk_size: CHUNK_SIZE as u32
    }))
}

pub(super) async fn append(state: &Shared, input: AppendAttachment) -> Result<Value, Fault> {
    let lock = state
        .borrow()
        .attachment_operations
        .for_manager(&input.attachment_id.0);
    let _guard = lock.lock().await;
    check_upload(state, &input.session_id)?;
    let (path, row) = {
        let s = state.borrow();
        (
            local_path(&s.data, &input.session_id, &input.attachment_id)?.with_extension("part"),
            record(&s.store.db, &input.session_id, &input.attachment_id)?,
        )
    };
    if row.status != "uploading" || input.offset != row.received {
        return Err(Fault::invalid(
            "Append the next chunk at the acknowledged offset of an active upload".into(),
        ));
    }
    if input.base64.len() > CHUNK_SIZE.div_ceil(3) * 4 {
        return Err(Fault::invalid(
            "Attachment chunks may contain at most 256 KiB".into(),
        ));
    }
    let received = tokio::task::spawn_blocking(move || -> Result<u64, Fault> {
        let bytes = STANDARD
            .decode(input.base64)
            .map_err(|_| Fault::invalid("Invalid base64 attachment chunk".into()))?;
        let received = row.received + bytes.len() as u64;
        if bytes.is_empty() || bytes.len() > CHUNK_SIZE || received > row.metadata.size_bytes {
            return Err(Fault::invalid(
                "Send a nonempty chunk within the chunk and file size limits".into(),
            ));
        }
        let file = OpenOptions::new()
            .write(true)
            .open(&path)
            .map_err(anyhow::Error::from)?;
        file.write_all_at(&bytes, row.received)
            .map_err(anyhow::Error::from)?;
        Ok(received)
    })
    .await
    .map_err(anyhow::Error::from)??;
    check_upload(state, &input.session_id)?;
    let changed = state.borrow().store.db.execute(
        "UPDATE conversation_attachments SET received_bytes=? WHERE id=? AND session=? AND status='uploading' AND received_bytes=?",
        params![received,input.attachment_id.0,input.session_id.0,input.offset],
    )?;
    if changed != 1 {
        return Err(Fault::invalid(
            "This attachment is no longer uploading".into(),
        ));
    }
    Ok(json!(AppendAttachmentResult {
        received_bytes: received
    }))
}

fn location(db: &Connection, session: &SessionId) -> Result<(String, String)> {
    let (core, dir): (String, String) = db.query_row(
        "SELECT machine,directory FROM session_locations WHERE id=?",
        [&session.0],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    ensure!(
        Path::new(&dir).is_absolute(),
        "Session directory must be absolute"
    );
    Ok((core, format!("{dir}/attachments")))
}

struct RemoteFile {
    core: String,
    dir: String,
    stage: String,
    target: String,
}

impl RemoteFile {
    fn for_attachment(
        db: &Connection,
        session: &SessionId,
        attachment: &ConversationAttachment,
    ) -> Result<Self> {
        let (core, dir) = location(db, session)?;
        let suffix = attachment
            .id
            .0
            .strip_prefix("attachment:")
            .context("Invalid attachment ID")?;
        let stage = format!("{dir}/.{suffix}.upload");
        let target = if attachment.remote_path.is_empty() {
            format!("{dir}/{suffix}-{}", remote_name(&attachment.name))
        } else {
            attachment.remote_path.clone()
        };
        Ok(Self {
            core,
            dir,
            stage,
            target,
        })
    }

    async fn cleanup(&self, closing: bool) -> Result<Value> {
        let mut peer = Peer::bounded(MANAGER_HC_TIMEOUT).await?;
        let on = route(&mut peer, &self.core).await?;
        let script = r#"set -eu
test ! -L "$1"
rm -rf -- "$2"
rm -f -- "$3"
if [ "$4" = true ]; then
    rmdir -- "$1" "${1%/*}" 2>/dev/null || :
fi"#;
        let argv = json!([
            "sh",
            "-c",
            script,
            "trp",
            self.dir,
            self.stage,
            self.target,
            closing.to_string()
        ]);
        peer.call("machine.exec", json!({"on":on,"argv":argv}))
            .await
    }

    async fn transfer(&self, path: PathBuf, size: u64) -> Result<()> {
        let file = tokio::task::spawn_blocking(move || -> Result<File> {
            let part = path.with_extension("part");
            if part.try_exists()? {
                let file = File::open(&part)?;
                ensure!(
                    file.metadata()?.len() == size,
                    "Attachment size changed on disk"
                );
                file.sync_data()?;
                fs::rename(&part, &path)?;
                File::open(path.parent().context("Missing attachment directory")?)?.sync_all()?;
                Ok(file)
            } else {
                let file = File::open(path)?;
                ensure!(
                    file.metadata()?.len() == size,
                    "Attachment size changed on disk"
                );
                Ok(file)
            }
        })
        .await??;
        let mut peer = Peer::bounded(MANAGER_HC_TIMEOUT).await?;
        let on = route(&mut peer, &self.core).await?;
        let on = on.as_deref();
        let prepare = r#"set -eu
umask 077
mkdir -- "$1" 2>/dev/null || test -d "$1"
test ! -L "$1"
chmod 700 -- "$1"
rm -rf -- "$2"
mkdir -- "$2""#;
        exec(
            &mut peer,
            on,
            json!(["sh", "-c", prepare, "trp", self.dir, self.stage]),
        )
        .await?;
        peer.set_io_timeout(WRITE_TIMEOUT);
        let file = std::sync::Arc::new(file);
        let parts = (size as usize).div_ceil(HC_SEGMENT);
        for index in 0..parts {
            let file = file.clone();
            let offset = index * HC_SEGMENT;
            let data = tokio::task::spawn_blocking(move || -> Result<String> {
                let mut bytes = vec![0; HC_SEGMENT.min(size as usize - offset)];
                file.read_exact_at(&mut bytes, offset as u64)?;
                Ok(STANDARD.encode(bytes))
            })
            .await??;
            peer.call(
                "file.write",
                json!({"on":on,"path":format!("{}/{index}",self.stage),"data":data}),
            )
            .await?;
        }
        peer.set_io_timeout(ASSEMBLE_TIMEOUT);
        let assemble = r#"set -eu
umask 077
trap 'rm -rf -- "$1"' EXIT
i=0
while [ "$i" -lt "$2" ]; do
    cat -- "$1/$i" >> "$1/complete"
    i=$((i+1))
done
test "$(wc -c < "$1/complete")" -eq "$4"
test ! -L "$3"
test ! -d "$3"
chmod 600 -- "$1/complete"
mv -f -- "$1/complete" "$3""#;
        let argv = json!([
            "sh",
            "-c",
            assemble,
            "trp",
            self.stage,
            parts.to_string(),
            self.target,
            size.to_string()
        ]);
        exec_output(
            peer.call(
                "machine.exec",
                json!({"on":on,"argv":argv,"timeout":ASSEMBLE_TIMEOUT.as_secs()}),
            )
            .await?,
        )?;
        Ok(())
    }
}

fn mark_ready(state: &Shared, input: &ByAttachment) -> Result<(), Fault> {
    let mut s = state.borrow_mut();
    check_closing(&s, &input.session_id)?;
    let tx = s.store.db.transaction()?;
    writable(&tx, &input.session_id)?;
    let updated = tx.execute(
        "UPDATE conversation_attachments SET status='ready' WHERE session=? AND id=? AND status='syncing' AND sent_entry_id IS NULL",
        params![input.session_id.0, input.attachment_id.0],
    )?;
    if updated != 1 {
        return Err(Fault::invalid(
            "This attachment is no longer finalizing".into(),
        ));
    }
    tx.commit()?;
    Ok(())
}

pub(super) async fn finish(state: &Shared, input: ByAttachment) -> Result<Value, Fault> {
    let lock = state
        .borrow()
        .attachment_operations
        .for_manager(&input.attachment_id.0);
    let _guard = lock.lock().await;
    check_upload(state, &input.session_id)?;
    let (remote, path, metadata) = {
        let s = state.borrow();
        let mut row = record(&s.store.db, &input.session_id, &input.attachment_id)?;
        if row.status == "ready" {
            return Ok(json!(row.metadata));
        }
        if row.status == "deleting" || row.received != row.metadata.size_bytes {
            return Err(Fault::invalid(
                "Finish uploading the complete file before finalizing it".into(),
            ));
        }
        let path = local_path(&s.data, &input.session_id, &input.attachment_id)?;
        let remote = RemoteFile::for_attachment(&s.store.db, &input.session_id, &row.metadata)?;
        row.metadata.remote_path = remote.target.clone();
        s.store.db.execute(
            "UPDATE conversation_attachments SET status='syncing',remote_path=? WHERE id=?",
            params![row.metadata.remote_path, input.attachment_id.0],
        )?;
        (remote, path, row.metadata)
    };
    let result = match remote.transfer(path.clone(), metadata.size_bytes).await {
        Ok(()) => mark_ready(state, &input),
        Err(error) => Err(error.into()),
    };
    if let Err(error) = result {
        let closing = check_upload(state, &input.session_id).is_err();
        let _ = remote.cleanup(closing).await;
        if closing {
            let s = state.borrow();
            let removed = s.store.db.execute(
                "DELETE FROM conversation_attachments WHERE session=? AND id=? AND status='syncing' AND sent_entry_id IS NULL",
                params![input.session_id.0,input.attachment_id.0],
            )?;
            if removed == 1 {
                remove_copy(&path)?;
            }
        }
        return Err(error);
    }
    Ok(json!(metadata))
}

fn missing_ok(result: std::io::Result<()>) -> Result<()> {
    match result {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => Ok(other?),
    }
}

fn remove_copy(path: &Path) -> Result<()> {
    missing_ok(fs::remove_file(path.with_extension("part")))?;
    missing_ok(fs::remove_file(path))
}

pub(super) async fn delete(state: &Shared, input: ByAttachment) -> Result<Value, Fault> {
    let lock = state
        .borrow()
        .attachment_operations
        .for_manager(&input.attachment_id.0);
    let _guard = lock.lock().await;
    check_upload(state, &input.session_id)?;
    let (metadata, path) = {
        let s = state.borrow();
        let Some(row) = lookup(&s.store.db, &input.session_id, &input.attachment_id)? else {
            let owned_elsewhere: bool = s.store.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM conversation_attachments WHERE id=?)",
                [&input.attachment_id.0],
                |row| row.get(0),
            )?;
            return if owned_elsewhere {
                Err(Fault::invalid(
                    "Attachment does not exist in this session".into(),
                ))
            } else {
                Ok(Value::Null)
            };
        };
        if row.claimed {
            return Err(Fault::invalid(
                "Only unsent draft attachments may be removed".into(),
            ));
        }
        s.store.db.execute(
            "UPDATE conversation_attachments SET status='deleting' WHERE id=?",
            [&input.attachment_id.0],
        )?;
        (
            row.metadata,
            local_path(&s.data, &input.session_id, &input.attachment_id)?,
        )
    };
    if !metadata.remote_path.is_empty() {
        let remote =
            RemoteFile::for_attachment(&state.borrow().store.db, &input.session_id, &metadata)?;
        match remote.cleanup(false).await {
            Ok(reply) => {
                exec_output(reply)?;
            }
            Err(error) => {
                eprintln!("Deferred remote attachment cleanup until session removal: {error:#}")
            }
        }
    }
    remove_copy(&path)?;
    state.borrow().store.db.execute(
        "DELETE FROM conversation_attachments WHERE id=?",
        [&input.attachment_id.0],
    )?;
    Ok(Value::Null)
}

pub(super) async fn delete_queue_file(
    state: &Shared,
    session: &SessionId,
    id: &AttachmentId,
) -> Result<()> {
    let lock = state.borrow().attachment_operations.for_manager(&id.0);
    let _guard = lock.lock().await;
    let remote = {
        let s = state.borrow();
        let Some(row) = lookup(&s.store.db, session, id)? else {
            return Ok(());
        };
        if row.status != "deleting" || !row.claimed {
            return Ok(());
        }
        remove_copy(&local_path(&s.data, session, id)?)?;
        RemoteFile::for_attachment(&s.store.db, session, &row.metadata)?
    };
    exec_output(remote.cleanup(false).await?)?;
    state.borrow().store.db.execute("DELETE FROM conversation_attachments WHERE session=? AND id=? AND status='deleting' AND queue_id IS NOT NULL AND sent_entry_id IS NULL",params![session.0,id.0])?;
    Ok(())
}

pub(super) async fn retry_queue_cleanup(state: &Shared) -> Result<()> {
    let files: Vec<(SessionId,AttachmentId)> = state.borrow().store.db.prepare(
        "SELECT session,id FROM conversation_attachments WHERE status='deleting' AND queue_id IS NOT NULL AND sent_entry_id IS NULL"
    )?.query_map([], |r| Ok((SessionId(r.get(0)?),AttachmentId(r.get(1)?))))?.collect::<rusqlite::Result<_>>()?;
    for (session, id) in files {
        if let Err(error) = delete_queue_file(state, &session, &id).await {
            eprintln!("Queued attachments pending cleanup: {error:#}");
        }
    }
    Ok(())
}

pub(super) async fn read(state: &Shared, input: ReadAttachment) -> Result<Value, Fault> {
    let (path, size) = {
        let s = state.borrow();
        let row = record(&s.store.db, &input.session_id, &input.attachment_id)?;
        if row.status != "ready" {
            return Err(Fault::invalid("Attachment is not ready for preview".into()));
        }
        (
            local_path(&s.data, &input.session_id, &input.attachment_id)?,
            row.metadata.size_bytes,
        )
    };
    let chunk = tokio::task::spawn_blocking(move || -> Result<FileChunk> {
        let file = File::open(path)?;
        let start = u64::from(input.offset).min(size);
        let limit = (input.limit as usize)
            .clamp(1, archive::COPY_CHUNK)
            .min((size - start) as usize);
        let mut bytes = vec![0; limit];
        file.read_exact_at(&mut bytes, start)?;
        let end = start + limit as u64;
        Ok(FileChunk {
            base64: STANDARD.encode(bytes),
            next_offset: (end < size).then_some(end as u32),
        })
    })
    .await
    .map_err(anyhow::Error::from)??;
    Ok(json!(chunk))
}

struct MirrorTarget<'a> {
    core: &'a str,
    dir: &'a str,
    data: &'a Path,
}

async fn transfer_authoritative(
    state: &Shared,
    session: &SessionId,
    destination: &MirrorTarget<'_>,
    id: &AttachmentId,
    name: &str,
    size: u64,
    update_db: bool,
) -> Result<Option<String>> {
    let lock = state.borrow().attachment_operations.for_manager(&id.0);
    let _guard = lock.lock().await;
    let ready = {
        let s = state.borrow();
        lookup(&s.store.db, session, id)?.is_some_and(|row| row.status == "ready")
    };
    if !ready {
        return Ok(None);
    }
    let path = local_path(destination.data, session, id)?;
    if !path.is_file() {
        return Ok(None);
    }
    let suffix =
        id.0.strip_prefix("attachment:")
            .context("Invalid attachment ID")?;
    let target = format!("{}/{suffix}-{}", destination.dir, remote_name(name));
    let remote = RemoteFile {
        core: destination.core.to_owned(),
        dir: destination.dir.to_owned(),
        stage: format!("{}/.{suffix}.upload", destination.dir),
        target: target.clone(),
    };
    if let Err(error) = remote.transfer(path, size).await {
        let _ = remote.cleanup(false).await;
        return Err(error);
    }
    if update_db {
        state.borrow().store.db.execute(
            "UPDATE conversation_attachments SET remote_path=? WHERE session=? AND id=? AND status='ready'",
            params![target, session.0, id.0],
        )?;
    }
    Ok(Some(target))
}

pub(super) async fn mirror_to_target(
    state: &Shared,
    session: &SessionId,
    core: &str,
    dir: &str,
    force: bool,
) -> Result<Vec<(AttachmentId, String)>> {
    let (rows, data) = {
        let s = state.borrow();
        let mut stmt = s.store.db.prepare(
            "SELECT id,name,size_bytes,remote_path FROM conversation_attachments
             WHERE session=? AND status='ready' ORDER BY rowid",
        )?;
        let rows = stmt
            .query_map([&session.0], |row| {
                Ok((
                    AttachmentId(row.get(0)?),
                    row.get::<_, String>(1)?,
                    row.get::<_, u64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        (rows, s.data.clone())
    };
    let destination = MirrorTarget {
        core,
        dir,
        data: &data,
    };
    let prefix = format!("{dir}/");
    let mut mirrored = Vec::new();
    for (id, name, size, current_remote) in rows {
        if !force && current_remote.starts_with(&prefix) {
            continue;
        }
        if let Some(target) =
            transfer_authoritative(state, session, &destination, &id, &name, size, false).await?
        {
            mirrored.push((id, target));
        }
    }
    Ok(mirrored)
}

pub(super) fn commit_remote_paths(
    tx: &rusqlite::Transaction,
    session: &SessionId,
    updates: &[(AttachmentId, String)],
) -> Result<()> {
    for (id, target) in updates {
        tx.execute(
            "UPDATE conversation_attachments SET remote_path=? WHERE session=? AND id=? AND status='ready'",
            params![target, session.0, id.0],
        )?;
    }
    Ok(())
}

pub(super) async fn mirror_to_manager(
    state: &Shared,
    session: &SessionId,
    force: bool,
) -> Result<()> {
    let (core, dir) = {
        let s = state.borrow();
        location(&s.store.db, session)?
    };
    let updates = mirror_to_target(state, session, &core, &dir, force).await?;
    if !updates.is_empty() {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        commit_remote_paths(&tx, session, &updates)?;
        tx.commit()?;
    }
    Ok(())
}

pub(super) enum Delivery {
    Send,
    Rewind,
}

pub(super) async fn ensure_on_manager(
    state: &Shared,
    session: &SessionId,
    attachments: &mut [ConversationAttachment],
    delivery: Delivery,
) -> Result<()> {
    if attachments.is_empty() {
        return Ok(());
    }
    let sending = matches!(delivery, Delivery::Send);
    let (core, dir, data) = {
        let s = state.borrow();
        let (core, dir) = location(&s.store.db, session)?;
        (core, dir, s.data.clone())
    };
    let mut peer = Peer::bounded(Duration::from_secs(15)).await?;
    let MachineRoute::Address(on) = available_route(state, &mut peer, &core).await? else {
        ensure!(sending, "Manager Machine is offline");
        return Ok(());
    };
    let destination = MirrorTarget {
        core: &core,
        dir: &dir,
        data: &data,
    };
    let prefix = format!("{dir}/");
    for attachment in attachments.iter_mut() {
        let present = attachment.remote_path.starts_with(&prefix)
            && launch::file_exists(&mut peer, on.as_deref(), Path::new(&attachment.remote_path))
                .await?;
        if present {
            continue;
        }
        if let Some(target) = transfer_authoritative(
            state,
            session,
            &destination,
            &attachment.id,
            &attachment.name,
            attachment.size_bytes,
            sending,
        )
        .await?
        {
            attachment.remote_path = target;
        } else if !sending {
            anyhow::bail!("Original attachment is unavailable");
        }
    }
    Ok(())
}

fn forget_queue(db: &Connection, id: &SessionId) -> Result<()> {
    for table in ["conversation_queue", "conversation_queue_state"] {
        db.execute(&format!("DELETE FROM {table} WHERE session=?"), [&id.0])?;
    }
    Ok(())
}

pub(super) fn discard_drafts(
    db: &Connection,
    data: &Path,
    session: Option<&SessionId>,
) -> Result<()> {
    if let Some(id) = session {
        forget_queue(db, id)?;
    }
    let mut stmt = db.prepare("SELECT session,id FROM conversation_attachments WHERE sent_entry_id IS NULL AND (session=?1 OR (?1 IS NULL AND queue_id IS NULL AND status IN ('uploading','deleting')))")?;
    let filter = session.map(|s| s.0.as_str());
    let ids = stmt.query_map([filter], |r| {
        Ok((SessionId(r.get(0)?), AttachmentId(r.get(1)?)))
    })?;
    for row in ids {
        let (session, id) = row?;
        remove_copy(&local_path(data, &session, &id)?)?;
    }
    db.execute("DELETE FROM conversation_attachments WHERE sent_entry_id IS NULL AND (session=?1 OR (?1 IS NULL AND queue_id IS NULL AND status IN ('uploading','deleting')))",[filter])?;
    Ok(())
}

pub(super) fn recover(state: &Shared) -> Result<()> {
    let s = state.borrow();
    let tx = s.store.db.unchecked_transaction()?;
    discard_drafts(&tx, &s.data, None)?;
    let dir = s.data.join("attachments");
    if dir.try_exists()? {
        for session in fs::read_dir(dir)? {
            let session = session?;
            if !session.file_type()?.is_dir() {
                continue;
            }
            let owner = format!("session:{}", session.file_name().to_string_lossy());
            for part in fs::read_dir(session.path())? {
                let part = part?;
                let filename = part.file_name();
                let Some(id) = filename
                    .to_str()
                    .and_then(|f| f.strip_suffix(".part"))
                    .filter(|f| f.starts_with("attachment:"))
                else {
                    continue;
                };
                let syncing: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM conversation_attachments WHERE session=? AND id=? AND status='syncing')",params![owner,id],|r|r.get(0))?;
                if !syncing && part.file_type()?.is_file() {
                    missing_ok(fs::remove_file(part.path()))?;
                }
            }
        }
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn forget(db: &Connection, dir: &Path, session: &SessionId) -> Result<()> {
    forget_queue(db, session)?;
    missing_ok(fs::remove_dir_all(dir))?;
    db.execute(
        "DELETE FROM conversation_attachments WHERE session=?",
        [&session.0],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_filenames_are_rejected_and_remote_names_fit_one_component() {
        for name in [
            "", " ", ".", "..", "../x", "a/b", "a\\b", "-file", "a\0b", "a\nb",
        ] {
            assert!(!valid_name(name), "{name:?}");
        }
        assert!(valid_name("photo (2).png"));
        assert_eq!(remote_name("photo (2).png"), "photo__2_.png");
        let long = remote_name(&format!("{}.png", "€".repeat(80)));
        assert!(
            long.len() <= 180 && long.ends_with(".png"),
            "Truncate the sanitized stem at a UTF-8 boundary and preserve the extension inside 180 bytes"
        );
        assert!(
            !remote_name("!#$%").is_empty(),
            "Replace unsupported filename characters with a safe character"
        );
    }

    #[test]
    fn slow_primary_machine_has_time_for_each_chunk_and_assembly() {
        assert!(
            WRITE_TIMEOUT >= Duration::from_secs(35),
            "Allow at least 35 seconds for each hc file.write"
        );
        assert!(
            ASSEMBLE_TIMEOUT >= Duration::from_secs(60),
            "Allow at least 60 seconds for hc machine.exec to assemble the attachment"
        );
    }
}
