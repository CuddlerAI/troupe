use crate::control::manager_transcript;
use crate::hc::{Doc, Entry, Notice, Peer, WINDOW};
use crate::hook::CodexHeader;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    rc::Rc,
    time::Duration,
};
use tokio::{
    sync::{broadcast, watch},
    task::{self, JoinHandle},
    time::{self, timeout},
};

#[derive(Clone, Default)]
pub(crate) struct Rewinds(Rc<RefCell<HashSet<String>>>);

pub(crate) struct PausedManager {
    rewinds: Rewinds,
    short: String,
}

impl Rewinds {
    pub(crate) fn pause(&self, short: &str) -> PausedManager {
        self.0.borrow_mut().insert(short.to_owned());
        PausedManager {
            rewinds: self.clone(),
            short: short.to_owned(),
        }
    }

    pub(crate) fn contains(&self, short: &str) -> bool {
        self.0.borrow().contains(short)
    }
}

impl Drop for PausedManager {
    fn drop(&mut self) {
        self.rewinds.0.borrow_mut().remove(&self.short);
    }
}

pub struct CommandHandler {
    pub(crate) rewinds: Rewinds,
    pub config: std::path::PathBuf,
    pub changes: watch::Sender<i64>,
    pub dispatch: Rc<Dispatch>,
}
type ReplyFuture<'a> = std::pin::Pin<Box<dyn std::future::Future<Output = Value> + 'a>>;
type Dispatch = dyn for<'a> Fn(&'a str, &'a str, &'a Entry) -> ReplyFuture<'a>;
type Db = Rc<RefCell<Connection>>;
const RETRY: Duration = Duration::from_millis(250);
const RETRY_LIMIT: Duration = Duration::from_secs(30);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const TRANSCRIPT_CHUNK: usize = 1024 * 1024;
const TRANSCRIPT_CHUNK_FLOOR: usize = 64 * 1024;
const RECHECK: Duration = Duration::from_millis(250);
const RECHECKS: u8 = 4;
const LATE_POLL_INTERVAL: Duration = Duration::from_secs(1);
const LATE_POLL_WINDOW_SECS: u64 = 120;
const INTERRUPTED_RETENTION_SECS: u64 = 3600;

fn env_secs(name: &str, default: u64) -> Duration {
    Duration::from_secs(
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default),
    )
}

fn late_poll_window() -> Duration {
    env_secs("TROUPE_LATE_POLL_SECS", LATE_POLL_WINDOW_SECS)
}

fn interrupted_retention() -> Duration {
    env_secs(
        "TROUPE_INTERRUPTED_RETENTION_SECS",
        INTERRUPTED_RETENTION_SECS,
    )
    .max(late_poll_window())
}

struct Task(JoinHandle<()>);
impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub fn start(data: &Path, handler: Rc<CommandHandler>) -> Result<JoinHandle<()>> {
    let db = Rc::new(RefCell::new(crate::db::open_readwrite(
        &data.join("state.sqlite3"),
    )?));
    Ok(task::spawn_local(async move {
        let (tx, _) = broadcast::channel(128);
        let mut stream = None;
        let mut workers = HashMap::<(String, String, String), (Option<String>, Task)>::new();
        loop {
            match routes(&db.borrow()) {
                Ok(mut routes) => {
                    routes.retain(|(short, _, _), _| !handler.rewinds.contains(short));
                    workers.retain(|_, (_, t)| !t.0.is_finished());
                    workers.retain(|key, (token, _)| routes.get(key) == Some(token));
                    if !routes.is_empty() && stream.is_none() {
                        stream = Some(Task(task::spawn_local(listen(tx.clone()))));
                    }
                    if routes.is_empty() {
                        stream = None;
                    }
                    for ((short, on, control_id), token) in routes {
                        workers
                            .entry((short.clone(), on.clone(), control_id.clone()))
                            .or_insert_with(|| {
                                let worker = Route {
                                    control_id,
                                    short,
                                    on,
                                    token: token.clone(),
                                    db: db.clone(),
                                    handler: handler.clone(),
                                    transcript_chunk: Cell::new(TRANSCRIPT_CHUNK),
                                    hooks: watch::channel(0).0,
                                    catch_up_wanted: Cell::new(false),
                                    board_reply: RefCell::default(),
                                };
                                (token, Task(task::spawn_local(worker.run(tx.subscribe()))))
                            });
                    }
                }
                Err(e) => eprintln!("load hc doc routes: {e:#}"),
            }
            time::sleep(RETRY).await;
        }
    }))
}
type Routes = HashMap<(String, String, String), Option<String>>;
fn routes(db: &Connection) -> Result<Routes> {
    Ok(db
        .prepare("SELECT short,machine,token,control_id FROM doc_routes")?
        .query_map([], |r| Ok(((r.get(0)?, r.get(1)?, r.get(3)?), r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?)
}
async fn listen(tx: broadcast::Sender<Notice>) {
    loop {
        if let Ok(Ok(mut sub)) = timeout(IO_TIMEOUT, Peer::subscribe("trp.*")).await {
            let _ = tx.send(Notice::Refresh);
            while let Ok(Ok(notice)) =
                timeout(Duration::from_secs(45), sub.notification_with_heartbeat()).await
            {
                if let Some(notice) = notice {
                    let _ = tx.send(notice);
                }
            }
        }
        time::sleep(RETRY).await;
    }
}
struct Route {
    control_id: String,
    short: String,
    on: String,
    token: Option<String>,
    db: Db,
    handler: Rc<CommandHandler>,
    transcript_chunk: Cell<usize>,
    hooks: watch::Sender<u64>,
    catch_up_wanted: Cell<bool>,
    board_reply: RefCell<Option<Entry>>,
}
impl Route {
    fn notify_hooks(&self) {
        self.hooks.send_modify(|n| *n = n.wrapping_add(1));
    }
    fn machine(&self) -> Option<&str> {
        (!self.on.is_empty()).then_some(&self.on)
    }
    fn name(&self, suffix: char) -> String {
        crate::hc::doc_name(&self.control_id, &self.short, suffix)
    }
    fn cursors(&self) -> Result<Option<(u64, u64)>> {
        if self.handler.rewinds.contains(&self.short) {
            return Ok(None);
        }
        Ok(self.db.borrow().query_row("SELECT hook_seq,command_seq FROM doc_routes WHERE short=? AND machine=? AND control_id=? AND token IS ?",
            params![self.short,self.on,self.control_id,self.token],|r|Ok((r.get(0)?,r.get(1)?))).optional()?)
    }
    async fn run(self, mut notices: broadcast::Receiver<Notice>) {
        let route = Rc::new(self);
        let _hooks = route.token.is_some().then(|| {
            let hooks = route.hooks.subscribe();
            Task(task::spawn_local(route.clone().follow_hooks(hooks)))
        });
        let mut replies = Doc::default();
        let mut refresh = true;
        loop {
            if route.cursors().ok().flatten().is_none() {
                return;
            }
            if route.token.is_none() {
                if matches!(timeout(IO_TIMEOUT, route.cleanup()).await, Ok(Ok(()))) {
                    return;
                }
                time::sleep(RETRY).await;
                continue;
            }
            if refresh {
                if route.reconcile(&mut replies).await.is_err() {
                    time::sleep(RETRY).await;
                    continue;
                }
                refresh = false;
            }
            match notices.recv().await {
                Ok(Notice::Changed { name, on }) if on.as_deref() == route.machine() => {
                    if name == route.name('h') {
                        route.notify_hooks();
                    } else if name == route.name('c') {
                        refresh = route.consume_commands(&mut replies).await.is_err();
                    }
                }
                Ok(Notice::Refresh) | Err(broadcast::error::RecvError::Lagged(_)) => refresh = true,
                Err(broadcast::error::RecvError::Closed) => return,
                _ => {}
            }
        }
    }
    async fn reconcile(&self, replies: &mut Doc) -> Result<()> {
        let mut peer = Peer::bounded(IO_TIMEOUT).await?;
        for suffix in ['r', 'c', 'h'] {
            let name = self.name(suffix);
            let mut doc = peer.get(&name, self.machine()).await?;
            if doc.version > 0 && doc.value.is_none() && self.cursors()?.is_some() {
                doc.version = peer
                    .set(&name, self.machine(), doc.version, json!([]))
                    .await?;
                doc.value = Some(Vec::new());
            }
            if suffix == 'r' {
                *replies = doc;
            }
        }
        self.consume_commands(replies).await?;
        self.catch_up_wanted.set(true);
        self.notify_hooks();
        Ok(())
    }
    async fn follow_hooks(self: Rc<Self>, mut hooks: watch::Receiver<u64>) {
        let mut changes = self.handler.changes.subscribe();
        let mut schedule = HookSchedule::new(time::Instant::now());
        let mut late_poll = LatePoll::new(late_poll_window());
        let interval = Duration::from_millis(
            std::env::var("TROUPE_REPLY_POLL_MS")
                .ok()
                .and_then(|value| value.parse().ok())
                .filter(|&ms| ms > 0)
                .unwrap_or(1200),
        );
        let mut reply_poll = None;
        let mut probes = task::JoinSet::new();
        let mut probing = HashSet::new();
        loop {
            match self.pending_paths() {
                Ok(paths) => {
                    for path in paths {
                        if probing.insert(path.clone()) {
                            let route = self.clone();
                            let retry_at = schedule.retry_at;
                            probes.spawn_local(async move {
                                let header =
                                    probe_rollout(retry_at, || route.read_header(&path)).await;
                                (path, header)
                            });
                        }
                    }
                }
                Err(error) => eprintln!("list pending Codex hooks: {error:#}"),
            }
            let deadline = schedule
                .deadline()
                .into_iter()
                .chain(late_poll.deadline())
                .min();
            let replying = deadline.is_none()
                && manager_transcript::replying_transcript(&self.db.borrow(), &self.short)
                    .is_ok_and(|t| t.is_some());
            if replying {
                reply_poll.get_or_insert_with(|| time::Instant::now() + interval);
            } else {
                reply_poll = None;
            }
            let wake = tokio::select! {
                Some(probe) = probes.join_next(), if !probes.is_empty() => {
                    let Ok((path, header)) = probe else { return };
                    probing.remove(&path);
                    HookWake::Replay(self.replay_hooks(&path, &header).await)
                }
                changed = hooks.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    HookWake::Notified
                }
                _=time::sleep_until(deadline.unwrap_or(schedule.recheck_at)), if deadline.is_some()=>HookWake::Timer,
                _=time::sleep_until(reply_poll.unwrap_or(schedule.recheck_at)), if reply_poll.is_some()=>{
                    if let Err(error) = self.poll_reply().await {
                        eprintln!("read active Manager transcript: {error:#}");
                        schedule.retry_at = Some(time::Instant::now() + schedule.backoff);
                    }
                    reply_poll = None;
                    continue;
                }
                _=changes.changed()=>{
                    let db = self.db.borrow();
                    if db.query_row("SELECT EXISTS(SELECT 1 FROM osc_turn_ends WHERE short=?)",[&self.short],|r|r.get::<_,bool>(0)).unwrap_or(false) {
                        HookWake::Notified
                    } else if manager_transcript::needs_stopped_cleanup(&db, &self.short).unwrap_or(false) {
                        self.catch_up_wanted.set(true);
                        HookWake::Timer
                    } else {
                        continue
                    }
                }
            };
            if late_poll.due(time::Instant::now()) {
                self.catch_up_wanted.set(true);
            }
            let read_transcript = schedule
                .step(
                    wake,
                    &self.catch_up_wanted,
                    time::Instant::now,
                    || self.consume_hooks(),
                    || self.catch_up(),
                    || self.finish_terminal_turn(),
                )
                .await;
            if read_transcript
                && schedule.deadline().is_none()
                && let Err(error) = manager_transcript::prune_interrupted(
                    &self.db.borrow(),
                    &self.short,
                    interrupted_retention(),
                )
            {
                eprintln!("prune interrupted Manager tools: {error:#}");
            }
            let pending = manager_transcript::pending_codex_interrupt(
                &self.db.borrow(),
                &self.short,
                late_poll_window(),
            )
            .unwrap_or_default();
            late_poll.update(time::Instant::now(), pending, schedule.deadline().is_some());
        }
    }
    async fn consume_hooks(&self) -> Result<bool> {
        let mut peer = Peer::bounded(IO_TIMEOUT).await?;
        let doc = peer.get(&self.name('h'), self.machine()).await?;
        let Some((after, _)) = self.cursors()? else {
            return Ok(false);
        };
        let mut read_any = false;
        for e in doc.entries().iter().filter(|e| e.seq > after) {
            if Some(&e.token) != self.token.as_ref() {
                continue;
            }
            let body = match &e.body_ref {
                Some(id) => {
                    crate::hook_body::fetch(
                        &mut peer,
                        self.machine(),
                        &self.short,
                        id,
                        &self.control_id,
                    )
                    .await?
                }
                None => e.data.clone(),
            };
            if self.handler.rewinds.contains(&self.short) {
                return Ok(read_any);
            }
            let found = self.accept_report(e, body)?;
            read_any |= self.apply_hook(&mut peer, found).await?;
        }
        Ok(read_any)
    }

    async fn apply_hook(&self, peer: &mut Peer, found: manager_transcript::Hooked) -> Result<bool> {
        if found.ignored {
            return Ok(false);
        }
        self.publish()?;
        let mut read = match &found.transcript {
            Some(t) => self.read_transcript(peer, t).await,
            None => Ok(()),
        };
        if let Some(text) = found.permission
            && self.cursors()?.is_some()
        {
            manager_transcript::permission(&mut self.db.borrow_mut(), &self.short, text)?;
            self.publish()?;
        }
        if found.ends {
            if let (Some(reply), Some(t)) = (&found.reply, &found.transcript) {
                for _ in 0..RECHECKS {
                    if read.is_err()
                        || manager_transcript::replied(&self.db.borrow(), &self.short, reply)?
                    {
                        break;
                    }
                    time::sleep(RECHECK).await;
                    read = self.read_transcript(peer, t).await;
                }
            }
            if read.is_ok() {
                self.finish_turns(true)?;
            }
        }
        read?;
        Ok(found.transcript.is_some())
    }

    async fn consume_commands(&self, replies: &mut Doc) -> Result<()> {
        let mut peer = Peer::bounded(IO_TIMEOUT).await?;
        let doc = peer.get(&self.name('c'), self.machine()).await?;
        let Some((_, after)) = self.cursors()? else {
            return Ok(());
        };
        for e in doc.entries().iter().filter(|e| e.seq > after) {
            if Some(&e.token) != self.token.as_ref() {
                continue;
            }
            if self.cursors()?.is_none() {
                return Ok(());
            }
            if e.kind == "request"
                && e.request_id.is_some()
                && !replies
                    .entries()
                    .iter()
                    .any(|r| r.token == e.token && r.request_id == e.request_id)
            {
                if crate::doc_cli::board::command_name(&e.data["method"]).is_some() {
                    self.reply_to_board_command(&mut peer, replies, e).await?;
                } else {
                    let reply = Entry {
                        kind: "reply".into(),
                        data: if matches!(
                            e.data["method"].as_str(),
                            Some(
                                "worktree.start"
                                    | "item.create"
                                    | "item.upsert"
                                    | "item.update"
                                    | "item.link"
                                    | "item.close"
                                    | "agent.prompt"
                                    | "pane.fail"
                                    | "pane.ok"
                                    | "pane.answer"
                                    | "agent.report"
                                    | "delivery.register"
                                    | "delivery.supersede"
                                    | "worktree.deliver"
                                    | "worktree.archive"
                                    | "worktree.abandon"
                                    | "session.wait"
                                    | "session.claim"
                                    | "pane.add"
                                    | "pane.move"
                            )
                        ) {
                            (self.handler.dispatch)(&self.short, &self.on, e).await
                        } else {
                            dispatch(&e.data, &self.handler.config)
                        },
                        ..e.clone()
                    };
                    if e.data["method"] != "session.wait" || reply.data.get("error").is_some() {
                        peer.append(&self.name('r'), self.machine(), replies, &reply)
                            .await?;
                    }
                }
            }
            self.db.borrow().execute(
                "UPDATE doc_routes SET command_seq=? WHERE short=? AND machine=? AND token=?",
                params![e.seq, self.short, self.on, self.token],
            )?;
        }
        Ok(())
    }
    async fn reply_to_board_command(
        &self,
        peer: &mut Peer,
        replies: &mut Doc,
        request: &Entry,
    ) -> Result<()> {
        let cached = self
            .board_reply
            .borrow()
            .as_ref()
            .filter(|r| r.request_id == request.request_id)
            .cloned();
        let mut reply = if let Some(reply) = cached {
            reply
        } else {
            let mut decoded = request.clone();
            let data = match crate::doc_body::unpack(peer, self.machine(), &self.name('c'), request)
                .await
            {
                Ok(data) => {
                    decoded.data = data;
                    (self.handler.dispatch)(&self.short, &self.on, &decoded).await
                }
                Err(e) if e.is::<crate::doc_body::InvalidBody>() => {
                    json!({"error":{"code":-32602,"message":e.to_string()}})
                }
                Err(e) => return Err(e),
            };
            let reply = Entry {
                kind: "reply".into(),
                data,
                body_ref: None,
                ..request.clone()
            };
            self.board_reply.replace(Some(reply.clone()));
            reply
        };
        let channel = self.name('r');
        crate::doc_body::pack(
            peer,
            self.machine(),
            &channel,
            &mut reply,
            request.data["acceptBodyRef"] == true,
        )
        .await?;
        peer.append(&channel, self.machine(), replies, &reply)
            .await?;
        self.board_reply.replace(None);
        Ok(())
    }
    fn publish(&self) -> Result<()> {
        let latest: i64 = self.db.borrow().query_row(
            "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name='events'),0)",
            [],
            |row| row.get(0),
        )?;
        self.handler.changes.send_replace(latest);
        Ok(())
    }
    async fn finish_terminal_turn(&self) -> Result<OscTurnEnd> {
        let pending: Option<(String, String)> = self
            .db
            .borrow()
            .query_row(
                "SELECT session,token FROM osc_turn_ends WHERE short=?",
                [&self.short],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((session, token)) = pending else {
            return Ok(OscTurnEnd::None);
        };
        let mut waiter = RouteOscWaiter {
            db: &self.db,
            short: &self.short,
            session: &session,
            token: &token,
            hooks: self.hooks.subscribe(),
            changes: self.handler.changes.subscribe(),
            next_tick: None,
        };
        let catch_up = catch_up_osc_turn(
            &self.db,
            &self.short,
            &session,
            &token,
            || self.consume_hooks(),
            || self.catch_up(),
            &mut waiter,
        )
        .await?;
        if self.cursors()?.is_none() {
            return Ok(OscTurnEnd::None);
        }
        let outcome = complete_osc_turn(
            &mut self.db.borrow_mut(),
            &self.short,
            &session,
            &token,
            &catch_up.read,
        )?;
        if outcome != OscTurnEnd::None {
            self.publish()?;
        }
        Ok(if catch_up.hook_read {
            OscTurnEnd::HookRead
        } else {
            outcome
        })
    }

    async fn poll_reply(&self) -> Result<()> {
        let current = manager_transcript::replying_transcript(&self.db.borrow(), &self.short)?;
        if let Some(transcript) = current {
            let mut peer = Peer::bounded(IO_TIMEOUT).await?;
            self.read_transcript(&mut peer, &transcript).await?;
        }
        Ok(())
    }

    async fn catch_up(&self) -> Result<()> {
        let transcripts = manager_transcript::transcripts(&self.db.borrow(), &self.short)?;
        let read = async {
            if !transcripts.is_empty() {
                let mut peer = Peer::bounded(IO_TIMEOUT).await?;
                for t in &transcripts {
                    self.read_transcript(&mut peer, t).await?;
                }
            }
            Ok(())
        }
        .await;
        self.finish_turns(read.is_ok())?;
        read
    }
    fn finish_turns(&self, read: bool) -> Result<()> {
        if self.cursors()?.is_some()
            && manager_transcript::finish_turns(&mut self.db.borrow_mut(), &self.short, read)?
        {
            self.publish()?;
        }
        Ok(())
    }
    async fn transcript_bytes(&self, peer: &mut Peer, path: &str, offset: u64) -> Result<Vec<u8>> {
        let chunk = self.transcript_chunk.get();
        let argv = json!([
            "trp",
            "transcript",
            "read",
            path,
            "--from",
            offset.to_string(),
            "--max",
            chunk.to_string()
        ]);
        let started = time::Instant::now();
        let result = peer
            .call("machine.exec", json!({"on": self.machine(), "argv": argv}))
            .await
            .inspect_err(|error| {
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::TimedOut)
                {
                    self.transcript_chunk
                        .set((chunk / 2).max(TRANSCRIPT_CHUNK_FLOOR));
                }
            })?;
        let decode = |key: &str| -> Result<Vec<u8>> {
            Ok(STANDARD.decode(
                result[key]
                    .as_str()
                    .context("hc returned no command output")?,
            )?)
        };
        ensure!(
            result["code"] == 0,
            "read Manager transcript: {}",
            String::from_utf8_lossy(&decode("stderr")?)
        );
        if result["truncated"] != false {
            self.transcript_chunk
                .set((chunk / 2).max(TRANSCRIPT_CHUNK_FLOOR));
            bail!("hc truncated transcript output");
        }
        let bytes = decode("stdout")?;
        if bytes.len() == chunk && started.elapsed() < IO_TIMEOUT / 4 {
            self.transcript_chunk.set((chunk * 2).min(TRANSCRIPT_CHUNK));
        }
        Ok(bytes)
    }

    fn pending_paths(&self) -> Result<Vec<String>> {
        let db = self.db.borrow();
        let mut stmt =
            db.prepare("SELECT DISTINCT path FROM pending_codex_hooks WHERE short=? AND token=?")?;
        Ok(stmt
            .query_map(params![self.short, self.token], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    async fn read_header(&self, path: &str) -> Result<CodexHeader> {
        let mut peer = Peer::bounded(IO_TIMEOUT).await?;
        let mut header = Vec::new();
        while header.len() < crate::transcript::READ_LIMIT {
            let bytes = self
                .transcript_bytes(&mut peer, path, header.len() as u64)
                .await?;
            header.extend_from_slice(&bytes);
            if bytes.is_empty() || bytes.contains(&b'\n') {
                break;
            }
        }
        let parsed = crate::hook::codex_header(&header);
        if parsed == CodexHeader::Message
            && let Some(token) = &self.token
        {
            return Ok(manager_transcript::pending_message_owner(
                &self.db.borrow(),
                &self.short,
                token,
                path,
            )?
            .map_or(CodexHeader::Pending, CodexHeader::Main));
        }
        Ok(parsed)
    }

    async fn replay_hooks(&self, path: &str, header: &CodexHeader) -> Result<bool> {
        let Some(token) = &self.token else {
            return Ok(false);
        };
        if matches!(header, CodexHeader::Child(_)) {
            self.db.borrow().execute(
                "DELETE FROM pending_codex_hooks WHERE short=? AND token=? AND path=?",
                params![self.short, token, path],
            )?;
            return Ok(false);
        }
        let hooks = {
            let db = self.db.borrow();
            let mut stmt = db.prepare(
                "SELECT seq,data FROM pending_codex_hooks WHERE short=? AND token=? AND path=? ORDER BY seq",
            )?;
            stmt.query_map(params![self.short, token, path], |r| {
                Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut read_any = false;
        let mut peer = Peer::bounded(IO_TIMEOUT).await?;
        for (seq, data) in hooks {
            if self.cursors()?.is_none() {
                break;
            }
            let mut body = serde_json::from_str(&data)?;
            let found = self.commit_report(seq, token, "hook", &mut body, Some(header))?;
            read_any |= self.apply_hook(&mut peer, found).await?;
        }
        Ok(read_any)
    }

    async fn read_transcript(
        &self,
        peer: &mut Peer,
        t: &manager_transcript::Transcript,
    ) -> Result<()> {
        let Some(token) = self.token.as_deref() else {
            return Ok(());
        };
        let mut pending = Vec::new();
        loop {
            let cursor = manager_transcript::cursor(&self.db.borrow(), t)?;
            let bytes = self
                .transcript_bytes(peer, &t.path, cursor.offset + pending.len() as u64)
                .await?;
            if bytes.is_empty() {
                return Ok(());
            }
            pending.extend_from_slice(&bytes);
            let full = pending.len() >= crate::transcript::READ_LIMIT;
            if !cursor.skipping && !full && !bytes.contains(&b'\n') {
                continue;
            }
            if self.handler.rewinds.contains(&self.short) {
                return Ok(());
            }
            let Some(consumed) = manager_transcript::store_from_route(
                &mut self.db.borrow_mut(),
                token,
                t,
                &cursor,
                &pending,
                full,
            )?
            else {
                return Ok(());
            };
            self.publish()?;
            pending.drain(..consumed as usize);
        }
    }
    fn accept_report(&self, e: &Entry, mut body: Value) -> Result<manager_transcript::Hooked> {
        self.commit_report(e.seq, &e.token, &e.kind, &mut body, None)
    }

    fn commit_report(
        &self,
        seq: u64,
        token: &str,
        kind: &str,
        body: &mut Value,
        header: Option<&CodexHeader>,
    ) -> Result<manager_transcript::Hooked> {
        let mut db = self.db.borrow_mut();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut found = manager_transcript::Hooked::default();
        let accepted = if header.is_some() {
            tx.execute(
                "DELETE FROM pending_codex_hooks WHERE short=? AND token=? AND seq=?",
                params![self.short, token, seq],
            )?
        } else {
            tx.execute("UPDATE doc_routes SET hook_seq=? WHERE short=? AND machine=? AND token=? AND hook_seq<?",
                params![seq,self.short,self.on,token,seq])?
        };
        if accepted > 0 && matches!(kind, "hook" | "statusline") {
            if kind == "hook" {
                if let Some(header) = header {
                    found.ignored =
                        !manager_transcript::verify_rollout(&tx, &self.short, body, header)?;
                } else if manager_transcript::needs_codex_owner(&tx, &self.short, token, body)? {
                    tx.execute(
                        "INSERT INTO pending_codex_hooks(short,token,seq,path,data) VALUES(?,?,?,?,?)",
                        params![self.short, token, seq, body["transcript_path"].as_str(), body.to_string()],
                    )?;
                    found.ignored = true;
                }
                if !found.ignored {
                    found = manager_transcript::hook(&tx, &self.short, body)?;
                }
                if found.ignored {
                    tx.commit()?;
                    return Ok(found);
                }
            }
            tx.execute(
                "INSERT INTO doc_reports(short,seq,kind,data) VALUES(?,?,?,?)",
                params![self.short, seq, kind, body.to_string()],
            )?;
            tx.execute("DELETE FROM doc_reports WHERE short=?1 AND seq IN (SELECT seq FROM doc_reports WHERE short=?1 ORDER BY seq DESC LIMIT -1 OFFSET ?2)",params![self.short,WINDOW])?;
            crate::control::hot_switch::observe(&tx, &self.short, body)?;
            if kind == "statusline" {
                manager_transcript::statusline(&tx, &self.short, body)?;
            } else {
                crate::control::quota::note(&tx, &self.short, seq, body)?;
                if let Some(cli_session) = body
                    .get("session_id")
                    .or_else(|| body.get("conversationId"))
                    .and_then(Value::as_str)
                {
                    let owner: Option<String> = tx
                        .query_row(
                            "SELECT owner FROM doc_owners WHERE kind='pane' AND short=?",
                            [&self.short],
                            |row| row.get(0),
                        )
                        .optional()?;
                    if let Some(owner) = &owner
                        && let Some(path) = body
                            .get("transcript_path")
                            .or_else(|| body.get("transcriptPath"))
                            .and_then(Value::as_str)
                    {
                        tx.execute(
                            "UPDATE pane_launches SET transcript=? WHERE pane=?",
                            params![path, owner],
                        )?;
                    }
                    if let Some(owner) = owner
                        && let Ok(mut pane) = crate::runtime_store::get::<
                            troupe_contract::domain::Pane,
                        >(&tx, "pane", &owner)
                        && let Some((cli, flags)) =
                            crate::control::hot_switch::pane_cli_target(&tx, &owner, &pane)
                    {
                        let next_session = troupe_contract::domain::CliSession {
                            cli,
                            session_id: cli_session.to_owned(),
                            flags,
                        };
                        if pane.current_cli_session.as_ref() != Some(&next_session) {
                            if let Some(previous) = pane.current_cli_session.take()
                                && (previous.cli != next_session.cli
                                    || (previous.session_id != next_session.session_id
                                        && previous.flags != next_session.flags))
                            {
                                pane.handoff_history.push(previous);
                            }
                            pane.current_cli_session = Some(next_session);
                            crate::runtime_store::put(&tx, "pane", &owner, &pane)?;
                        }
                    }
                }
            }
        }
        tx.commit()?;
        Ok(found)
    }
    async fn cleanup(&self) -> Result<()> {
        let mut peer = Peer::bounded(IO_TIMEOUT).await?;
        let through: Option<u64> = self.db.borrow().query_row(
            "SELECT retired_through FROM doc_routes WHERE short=? AND machine=? AND control_id=? AND token IS NULL",
            params![self.short, self.on, self.control_id], |r| r.get(0),
        ).optional()?;
        let Some(through) = through else {
            return Ok(());
        };
        let result = peer.call("machine.exec", json!({
            "on": self.machine(),
            "argv":["trp","retire-docs",self.short,through.to_string()], "env":{"TROUPE_CONTROL_ID":self.control_id}
        })).await?;
        ensure!(result["code"] == 0, "could not retire Machine docs");
        self.db.borrow().execute(
            "DELETE FROM doc_routes WHERE short=? AND machine=? AND control_id=? AND token IS NULL AND retired_through=?",
            params![self.short, self.on, self.control_id, through],
        )?;
        Ok(())
    }
}
fn dispatch(data: &Value, config: &Path) -> Value {
    if data["method"] == "control.info" && data["input"] == json!({}) {
        json!({"result":crate::control::info(config, None, None)})
    } else {
        json!({"error":{"code":-32601,"message":"Unsupported doc command"}})
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OscTurnEnd {
    None,
    HookRead,
    Ended { recheck: bool },
}

async fn probe_rollout(
    retry_at: Option<time::Instant>,
    read_header: impl AsyncFn() -> Result<CodexHeader>,
) -> CodexHeader {
    if let Some(at) = retry_at {
        time::sleep_until(at).await;
    }
    let mut delay = RETRY;
    loop {
        if let Ok(header) = read_header().await
            && !matches!(header, CodexHeader::Pending | CodexHeader::Invalid)
        {
            return header;
        }
        time::sleep(delay).await;
        delay = (delay * 2).min(RETRY_LIMIT);
    }
}

enum HookWake {
    Notified,
    Timer,
    Replay(Result<bool>),
}

struct HookSchedule {
    rechecks: u8,
    recheck_at: time::Instant,
    retry_at: Option<time::Instant>,
    backoff: Duration,
}

impl HookSchedule {
    fn new(now: time::Instant) -> Self {
        Self {
            rechecks: 0,
            recheck_at: now,
            retry_at: None,
            backoff: RETRY,
        }
    }

    fn deadline(&self) -> Option<time::Instant> {
        self.retry_at
            .into_iter()
            .chain((self.rechecks > 0).then_some(self.recheck_at))
            .min()
    }

    async fn step<H, HFut, C, CFut, F, FFut>(
        &mut self,
        wake: HookWake,
        catch_up_wanted: &Cell<bool>,
        now: impl Fn() -> time::Instant,
        consume_hooks: H,
        catch_up: C,
        finish_terminal_turn: F,
    ) -> bool
    where
        H: FnOnce() -> HFut,
        HFut: std::future::Future<Output = Result<bool>>,
        C: FnOnce() -> CFut,
        CFut: std::future::Future<Output = Result<()>>,
        F: FnOnce() -> FFut,
        FFut: std::future::Future<Output = Result<OscTurnEnd>>,
    {
        let start = now();
        let (notified, replay) = match wake {
            HookWake::Notified => (true, Ok(false)),
            HookWake::Timer => (false, Ok(false)),
            HookWake::Replay(read) => (false, read),
        };
        let retrying = self.retry_at.is_some_and(|at| notified || at <= start);
        if self.rechecks > 0 && self.recheck_at <= start {
            self.rechecks -= 1;
            self.recheck_at = start + RECHECK;
            catch_up_wanted.set(true);
        }
        let mut should_recheck = matches!(replay, Ok(true));
        let mut read_transcript = should_recheck;
        let mut outcome = replay.map(|_| ());
        if outcome.is_ok() && (notified || retrying) {
            match consume_hooks().await {
                Ok(read_any) => {
                    should_recheck |= read_any;
                    read_transcript |= read_any;
                }
                Err(error) => outcome = Err(error),
            }
        }
        if outcome.is_ok() && (catch_up_wanted.take() || retrying) {
            outcome = catch_up().await;
            if outcome.is_ok() {
                read_transcript = true;
            }
        }
        if outcome.is_ok() {
            match finish_terminal_turn().await {
                Ok(OscTurnEnd::None) => {}
                Ok(OscTurnEnd::HookRead) => {
                    should_recheck = true;
                    read_transcript = true;
                }
                Ok(OscTurnEnd::Ended { recheck }) => should_recheck |= recheck,
                Err(error) => outcome = Err(error),
            }
        }
        if should_recheck {
            self.rechecks = RECHECKS;
            self.recheck_at = now() + RECHECK;
        }
        match outcome {
            Ok(()) if retrying => {
                self.retry_at = None;
                self.backoff = RETRY;
                read_transcript
            }
            Ok(()) => read_transcript,
            Err(error) => {
                eprintln!("read Manager hooks or transcript: {error:#}");
                self.retry_at = Some(now() + self.backoff);
                self.backoff = std::cmp::min(self.backoff * 2, RETRY_LIMIT);
                false
            }
        }
    }
}

struct LatePoll {
    window: Duration,
    deadlines: BTreeMap<String, time::Instant>,
    next_at: Option<time::Instant>,
}

impl LatePoll {
    fn new(window: Duration) -> Self {
        Self {
            window,
            deadlines: BTreeMap::new(),
            next_at: None,
        }
    }

    fn deadline(&self) -> Option<time::Instant> {
        self.next_at
    }

    fn due(&self, now: time::Instant) -> bool {
        self.next_at.is_some_and(|at| at <= now)
    }

    fn update(
        &mut self,
        now: time::Instant,
        pending: Vec<(String, Duration)>,
        other_timers_active: bool,
    ) {
        if pending.is_empty() {
            self.deadlines.clear();
            self.next_at = None;
            return;
        }
        let mut next_deadlines = BTreeMap::new();
        for (tool, remaining) in pending {
            let stop_at = self
                .deadlines
                .get(&tool)
                .copied()
                .unwrap_or_else(|| now + remaining.min(self.window));
            next_deadlines.insert(tool, stop_at);
        }
        self.deadlines = next_deadlines;
        if other_timers_active {
            self.next_at = None;
            return;
        }
        let Some(stop_at) = self
            .deadlines
            .values()
            .copied()
            .max()
            .filter(|stop_at| *stop_at > now)
        else {
            self.next_at = None;
            return;
        };
        self.next_at = Some((now + LATE_POLL_INTERVAL).min(stop_at));
    }
}

fn osc_turn_is_replying(db: &Connection, short: &str, session: &str, token: &str) -> Result<bool> {
    let pending: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM osc_turn_ends WHERE short=? AND token=?)",
        params![short, token],
        |r| r.get(0),
    )?;
    if !pending {
        return Ok(false);
    }
    use troupe_contract::domain::{ConversationState, Session};
    let stored: Session = crate::runtime_store::get(db, "session", session)?;
    Ok(matches!(
        stored.conversation_state,
        ConversationState::Replying
    ))
}

fn osc_turn_is_idle(db: &Connection, short: &str, session: &str, token: &str) -> Result<bool> {
    let pending: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM osc_turn_ends WHERE short=? AND token=?)",
        params![short, token],
        |r| r.get(0),
    )?;
    if !pending {
        return Ok(false);
    }
    use troupe_contract::domain::{Activity, ConversationState, PaneState, Session};
    let stored: Session = crate::runtime_store::get(db, "session", session)?;
    Ok(
        matches!(stored.conversation_state, ConversationState::Replying)
            && matches!(
                stored.manager_state,
                PaneState::Known {
                    activity: Activity::Idle
                }
            ),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OscWait {
    Tick,
    Hook,
}

struct OscCatchUp {
    read: Result<()>,
    hook_read: bool,
}

trait OscWaiter {
    async fn wait(&mut self) -> Result<OscWait>;
}

impl<F, Fut> OscWaiter for F
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<OscWait>>,
{
    async fn wait(&mut self) -> Result<OscWait> {
        self().await
    }
}

struct RouteOscWaiter<'a> {
    db: &'a RefCell<Connection>,
    short: &'a str,
    session: &'a str,
    token: &'a str,
    hooks: watch::Receiver<u64>,
    changes: watch::Receiver<i64>,
    next_tick: Option<time::Instant>,
}

impl OscWaiter for RouteOscWaiter<'_> {
    async fn wait(&mut self) -> Result<OscWait> {
        let now = time::Instant::now();
        let deadline = *self.next_tick.get_or_insert(now + RECHECK);
        if now >= deadline {
            self.next_tick = None;
            return Ok(OscWait::Tick);
        }
        loop {
            tokio::select! {
                biased;
                _ = time::sleep_until(deadline) => {
                    self.next_tick = None;
                    return Ok(OscWait::Tick);
                }
                changed = self.hooks.changed() => {
                    return Ok(if changed.is_ok() {
                        OscWait::Hook
                    } else {
                        OscWait::Tick
                    });
                }
                changed = self.changes.changed() => {
                    if changed.is_err()
                        || !osc_turn_is_idle(
                            &self.db.borrow(),
                            self.short,
                            self.session,
                            self.token,
                        )?
                    {
                        self.next_tick = None;
                        return Ok(OscWait::Tick);
                    }
                }
            }
        }
    }
}

async fn catch_up_osc_turn<H, HFut, R, RFut, W>(
    db: &RefCell<Connection>,
    short: &str,
    session: &str,
    token: &str,
    mut consume_hooks: H,
    mut catch_up: R,
    waiter: &mut W,
) -> Result<OscCatchUp>
where
    H: FnMut() -> HFut,
    HFut: std::future::Future<Output = Result<bool>>,
    R: FnMut() -> RFut,
    RFut: std::future::Future<Output = Result<()>>,
    W: OscWaiter,
{
    let mut hook_read = consume_hooks().await?;
    if !osc_turn_is_replying(&db.borrow(), short, session, token)? {
        return Ok(OscCatchUp {
            read: Ok(()),
            hook_read,
        });
    }
    let mut read = catch_up().await;
    if read.is_ok() {
        let mut ticks = 0;
        while ticks < RECHECKS {
            let awaiting = {
                let db = db.borrow();
                osc_turn_is_idle(&db, short, session, token)?
                    && manager_transcript::has_interruptible_commands(&db, session)?
            };
            if !awaiting {
                break;
            }
            let wake = waiter.wait().await?;
            if !osc_turn_is_idle(&db.borrow(), short, session, token)? {
                break;
            }
            hook_read |= consume_hooks().await?;
            if !osc_turn_is_idle(&db.borrow(), short, session, token)? {
                break;
            }
            match wake {
                OscWait::Hook => {}
                OscWait::Tick => {
                    ticks += 1;
                    read = catch_up().await;
                    if read.is_err() {
                        break;
                    }
                }
            }
        }
    }
    Ok(OscCatchUp { read, hook_read })
}

fn complete_osc_turn(
    db: &mut Connection,
    short: &str,
    session: &str,
    token: &str,
    read: &Result<()>,
) -> Result<OscTurnEnd> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if tx.execute(
        "DELETE FROM osc_turn_ends WHERE short=? AND token=?",
        params![short, token],
    )? == 0
    {
        return Ok(OscTurnEnd::None);
    }
    use troupe_contract::domain::{Activity, ConversationState, PaneState, Session};
    let mut stored: Session = crate::runtime_store::get(&tx, "session", session)?;
    let is_idle = matches!(
        stored.manager_state,
        PaneState::Known {
            activity: Activity::Idle
        }
    );
    let outcome = if matches!(stored.conversation_state, ConversationState::Replying) {
        tx.execute("DELETE FROM manager_turns WHERE session=?", [session])?;
        match read {
            Ok(()) => {
                let end = if manager_transcript::session_stopped(&stored) {
                    manager_transcript::TurnEnd::SessionEnded
                } else if matches!(
                    stored.manager_state,
                    PaneState::Known {
                        activity: Activity::Done
                    }
                ) {
                    manager_transcript::TurnEnd::Normal
                } else {
                    manager_transcript::TurnEnd::Interrupted
                };
                manager_transcript::record_turn_end(&tx, session, end)?;
                manager_transcript::finish_turn(&tx, session, true)?;
            }
            Err(e) => {
                stored.reply_started_at = None;
                stored.conversation_state = ConversationState::TerminalFallback {
                    reason: format!("Cannot read Manager turn: {e:#}"),
                };
                crate::runtime_store::put(&tx, "session", session, &stored)?;
            }
        }
        OscTurnEnd::Ended {
            recheck: is_idle && read.is_ok(),
        }
    } else {
        OscTurnEnd::None
    };
    tx.commit()?;
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use troupe_contract::domain::Session;

    fn fixture(conversation_state: Value, manager_state: Value) -> RefCell<Connection> {
        let mut db = crate::db::test_connection().unwrap();
        let session: Session = serde_json::from_value(json!({
            "id": "session:s",
            "managerId": "manager:m",
            "name": "n",
            "phase": "executing",
            "teamId": "team:t",
            "worktreeId": null,
            "managerShortId": "m1",
            "managerTerminal": {"machineId": "machine:a", "hcTerminalId": "t1"},
            "conversationState": conversation_state,
            "managerState": manager_state,
            "currentProfileId": null,
            "cliSessions": []
        }))
        .unwrap();
        let tx = db.transaction().unwrap();
        crate::runtime_store::put(&tx, "session", "session:s", &session).unwrap();
        tx.execute(
            "INSERT INTO osc_turn_ends(short,session,token) VALUES('m1','session:s','tok')",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
        RefCell::new(db)
    }

    fn add_pending_command(db: &Connection, id: &str) {
        db.execute(
            "INSERT INTO transcript_tools(session,tool,turn,command,kind,background) VALUES('session:s',?,'turn-1','touch /tmp/x','command',0)",
            [id],
        )
        .unwrap();
    }

    fn test_route(dir: &Path, short: &str, dispatch: Rc<Dispatch>) -> Result<Route> {
        Ok(Route {
            control_id: String::new(),
            short: short.into(),
            on: String::new(),
            token: Some("tok".into()),
            db: Rc::new(RefCell::new(crate::db::open_readwrite(
                &dir.join("state.sqlite3"),
            )?)),
            handler: Rc::new(CommandHandler {
                rewinds: Default::default(),
                config: dir.into(),
                changes: watch::channel(0).0,
                dispatch,
            }),
            transcript_chunk: Cell::new(TRANSCRIPT_CHUNK),
            hooks: watch::channel(0).0,
            catch_up_wanted: Cell::new(false),
            board_reply: RefCell::default(),
        })
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn retries_board_body_after_hc_disconnect_without_caching_an_error() -> Result<()> {
        use tokio::{io::AsyncWriteExt, net::UnixStream};
        use troupe_testkit::HcSession;

        let core = HcSession::start()?;
        let dir = core.root().join("data");
        std::fs::create_dir_all(&dir)?;
        let calls = Rc::new(Cell::new(0));
        let attempts = Rc::clone(&calls);
        let route = test_route(
            &dir,
            "m1",
            Rc::new(move |_, _, request| {
                attempts.set(attempts.get() + 1);
                Box::pin(async move { json!({"result":request.data["input"]}) })
            }),
        )?;
        let body: Entry = serde_json::from_value(json!({
            "seq":1, "token":"tok", "kind":"request", "requestId":"read", "slot":0,
            "data":{"method":"widget.get","input":{"widgetId":"quality"}}
        }))?;
        let request = Entry {
            body_ref: body.request_id.clone(),
            data: json!({"method":"widget.get","acceptBodyRef":true}),
            ..body.clone()
        };
        let (stream, mut remote) = UnixStream::pair()?;
        remote.shutdown().await?;
        let mut replies = Doc::default();
        let disconnected = route
            .reply_to_board_command(&mut Peer::from_stream(stream), &mut replies, &request)
            .await
            .unwrap_err();
        assert_eq!(disconnected.to_string(), "hc disconnected");
        assert!(
            route.board_reply.borrow().is_none(),
            "An interrupted read must be retried"
        );
        assert_eq!(calls.get(), 0);

        let mut peer = Peer::from_stream(UnixStream::connect(core.socket()).await?);
        peer.set("trp.m1.ca", None, 0, json!([body])).await?;
        route
            .reply_to_board_command(&mut peer, &mut replies, &request)
            .await?;
        assert_eq!(
            replies.entries()[0].data,
            json!({"result":{"widgetId":"quality"}})
        );
        assert_eq!(calls.get(), 1);

        let invalid = Entry {
            request_id: Some("next".into()),
            ..request
        };
        route
            .reply_to_board_command(&mut peer, &mut replies, &invalid)
            .await?;
        assert_eq!(replies.entries()[1].data["error"]["code"], -32602);
        assert_eq!(calls.get(), 1);
        core.close()?;
        Ok(())
    }

    #[test]
    fn role_pane_hook_publishes_only_when_cli_or_session_id_changes() -> Result<()> {
        use troupe_contract::{config::Cli, domain::CliSession};

        let previous = CliSession {
            cli: Cli::Claude,
            session_id: "first".into(),
            flags: Vec::new(),
        };
        let (dir, store) = crate::control::hot_switch::tests::seed_pane(
            Cli::Agy,
            "model",
            1,
            "complete",
            Some(previous),
            None,
        );
        store.db.execute(
            "INSERT INTO doc_routes(short,machine,token) VALUES('p1','','tok')",
            [],
        )?;
        let route = test_route(dir.path(), "p1", Rc::new(|_, _, _| unreachable!()))?;
        for (seq, session_id, changed) in
            [(1, "first", true), (2, "next", true), (3, "next", false)]
        {
            let before = store.latest()?;
            let entry: Entry = serde_json::from_value(json!({
                "seq": seq, "kind": "hook", "token": "tok", "data": {"conversationId": session_id}
            }))?;
            route.accept_report(&entry, entry.data.clone())?;
            assert_eq!(route.cursors()?, Some((seq, 0)));
            let pane: Value = crate::runtime_store::get(&store.db, "pane", "pane:1")?;
            assert_eq!(
                pane["currentCliSession"],
                json!({"cli": "agy", "sessionId": session_id})
            );
            assert_eq!(
                pane["handoffHistory"],
                json!([{"cli": "claude", "sessionId": "first"}])
            );
            assert_eq!(store.latest()?, before + i64::from(changed), "hook {seq}");
            if changed {
                let event: Value = serde_json::from_str(&store.raw_record(before + 1)?.unwrap())?;
                assert_eq!(
                    event,
                    json!({"kind": "domainChanged", "change": {
                        "operation": "upsert", "entity": {"resource": "pane", "value": pane}
                    }})
                );
            }
        }
        Ok(())
    }

    #[test]
    fn role_pane_hook_uses_launch_recorded_flags_and_backfills_without_duplicating_history()
    -> Result<()> {
        use troupe_contract::{config::Cli, domain::CliSession};

        let previous = CliSession {
            cli: Cli::Codex,
            session_id: "sess-1".into(),
            flags: Vec::new(),
        };
        let (dir, store) = crate::control::hot_switch::tests::seed_pane(
            Cli::Codex,
            "gpt-test",
            1,
            "complete",
            Some(previous),
            None,
        );
        store.db.execute(
            "INSERT INTO doc_routes(short,machine,token) VALUES('p1','','tok')",
            [],
        )?;
        store.db.execute(
            "UPDATE pane_launches
             SET hook_generation=launch_generation, hook_cli='codex', hook_flags='[\"-p\",\"old\"]',
                 manual_profile=?1
             WHERE pane='pane:1'",
            [json!({
                "id": "profile:manual-next",
                "config": {
                    "name": "next",
                    "cli": "codex",
                    "model": "gpt-test",
                    "reasoning": null,
                    "flags": ["-p", "custom"],
                    "machineId": null
                }
            })
            .to_string()],
        )?;
        let route = test_route(dir.path(), "p1", Rc::new(|_, _, _| unreachable!()))?;

        let backfill: Entry = serde_json::from_value(json!({
            "seq": 1, "kind": "hook", "token": "tok", "data": {"session_id": "sess-1"}
        }))?;
        route.accept_report(&backfill, backfill.data.clone())?;
        let pane: Value = crate::runtime_store::get(&store.db, "pane", "pane:1")?;
        assert_eq!(
            pane["currentCliSession"],
            json!({"cli": "codex", "sessionId": "sess-1", "flags": ["-p", "old"]})
        );
        assert_eq!(pane["handoffHistory"], json!([]));

        store.db.execute(
            "UPDATE pane_launches SET hook_flags='[\"-p\",\"custom\"]' WHERE pane='pane:1'",
            [],
        )?;
        let handed_off: Entry = serde_json::from_value(json!({
            "seq": 2, "kind": "hook", "token": "tok", "data": {"session_id": "sess-2"}
        }))?;
        route.accept_report(&handed_off, handed_off.data.clone())?;
        let pane: Value = crate::runtime_store::get(&store.db, "pane", "pane:1")?;
        assert_eq!(
            pane["currentCliSession"],
            json!({"cli": "codex", "sessionId": "sess-2", "flags": ["-p", "custom"]})
        );
        assert_eq!(
            pane["handoffHistory"],
            json!([{"cli": "codex", "sessionId": "sess-1", "flags": ["-p", "old"]}])
        );
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn osc_idle_without_pending_commands_does_not_wait() {
        let db = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "idle"}}),
        );
        db.borrow()
            .execute(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,background) VALUES('session:s','done','turn-1','echo ok','finished',0),('session:s','bg','turn-1','sleep 10','command',1)",
                [],
            )
            .unwrap();
        let reads = Cell::new(0u8);
        let waits = Cell::new(0u8);
        let mut wait = || {
            waits.set(waits.get() + 1);
            async { Ok(OscWait::Tick) }
        };
        let catch_up = catch_up_osc_turn(
            &db,
            "m1",
            "session:s",
            "tok",
            || async { Ok(false) },
            || {
                reads.set(reads.get() + 1);
                async { Ok(()) }
            },
            &mut wait,
        )
        .await
        .unwrap();
        assert!(catch_up.read.is_ok());
        assert!(!catch_up.hook_read);
        assert_eq!(reads.get(), 1);
        assert_eq!(waits.get(), 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn osc_idle_with_pending_command_polls_until_resolved_or_recheck_limit() {
        let db = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "idle"}}),
        );
        add_pending_command(&db.borrow(), "toolu_1");
        let reads = Cell::new(0u8);
        let waits = Cell::new(0u8);
        let mut wait = || {
            waits.set(waits.get() + 1);
            async { Ok(OscWait::Tick) }
        };
        let catch_up = catch_up_osc_turn(
            &db,
            "m1",
            "session:s",
            "tok",
            || async { Ok(false) },
            || {
                let n = reads.get() + 1;
                reads.set(n);
                if n == 2 {
                    db.borrow()
                        .execute("DELETE FROM transcript_tools WHERE tool='toolu_1'", [])
                        .unwrap();
                }
                async { Ok(()) }
            },
            &mut wait,
        )
        .await
        .unwrap();
        assert!(catch_up.read.is_ok());
        assert_eq!(reads.get(), 2);
        assert_eq!(waits.get(), 1);

        add_pending_command(&db.borrow(), "toolu_2");
        reads.set(0);
        waits.set(0);
        let mut wait = || {
            waits.set(waits.get() + 1);
            async { Ok(OscWait::Tick) }
        };
        let catch_up = catch_up_osc_turn(
            &db,
            "m1",
            "session:s",
            "tok",
            || async { Ok(false) },
            || {
                reads.set(reads.get() + 1);
                async { Ok(()) }
            },
            &mut wait,
        )
        .await
        .unwrap();
        assert!(catch_up.read.is_ok());
        assert_eq!(reads.get(), RECHECKS + 1);
        assert_eq!(waits.get(), RECHECKS);

        let done_db = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "done"}}),
        );
        add_pending_command(&done_db.borrow(), "toolu_3");
        reads.set(0);
        waits.set(0);
        let mut wait = || {
            waits.set(waits.get() + 1);
            async { Ok(OscWait::Tick) }
        };
        let catch_up = catch_up_osc_turn(
            &done_db,
            "m1",
            "session:s",
            "tok",
            || async { Ok(false) },
            || {
                reads.set(reads.get() + 1);
                async { Ok(()) }
            },
            &mut wait,
        )
        .await
        .unwrap();
        assert!(catch_up.read.is_ok());
        assert_eq!(reads.get(), 1);
        assert_eq!(waits.get(), 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn osc_idle_consumes_pending_and_late_stop_hooks_before_interrupting_running_command() {
        use troupe_contract::domain::ConversationState;

        let db = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "idle"}}),
        );
        db.borrow()
            .execute(
                "INSERT INTO transcript_turns(session,turn) VALUES('session:s','turn-1')",
                [],
            )
            .unwrap();
        db.borrow()
            .execute(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,result)
                 VALUES('session:s','bg_1','turn-1','make bg','finished',0,'Script running with cell ID 1')",
                [],
            )
            .unwrap();
        let hooks = Cell::new(0u8);
        let reads = Cell::new(0u8);
        let waits = Cell::new(0u8);
        let mut wait = || {
            waits.set(waits.get() + 1);
            async { Ok(OscWait::Tick) }
        };
        let catch_up = catch_up_osc_turn(
            &db,
            "m1",
            "session:s",
            "tok",
            || {
                hooks.set(hooks.get() + 1);
                update_session(&mut db.borrow_mut(), |session| {
                    session.conversation_state = ConversationState::Ready;
                });
                async { Ok(true) }
            },
            || {
                reads.set(reads.get() + 1);
                async { Ok(()) }
            },
            &mut wait,
        )
        .await
        .unwrap();
        assert!(catch_up.read.is_ok());
        assert!(catch_up.hook_read);
        assert_eq!(hooks.get(), 1);
        assert_eq!(reads.get(), 0);
        assert_eq!(waits.get(), 0);

        let db2 = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "idle"}}),
        );
        db2.borrow()
            .execute(
                "INSERT INTO transcript_turns(session,turn) VALUES('session:s','turn-1')",
                [],
            )
            .unwrap();
        db2.borrow()
            .execute(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,result)
                 VALUES('session:s','bg_1','turn-1','make bg','finished',0,'Script running with cell ID 1')",
                [],
            )
            .unwrap();
        let hooks = Cell::new(0u8);
        let reads = Cell::new(0u8);
        let waits = Cell::new(0u8);
        let mut wait = || {
            let n = waits.get() + 1;
            waits.set(n);
            async move { Ok(if n == 1 { OscWait::Hook } else { OscWait::Tick }) }
        };
        let catch_up = catch_up_osc_turn(
            &db2,
            "m1",
            "session:s",
            "tok",
            || {
                let n = hooks.get() + 1;
                hooks.set(n);
                let ended = n == 2;
                if ended {
                    update_session(&mut db2.borrow_mut(), |session| {
                        session.conversation_state = ConversationState::Ready;
                    });
                }
                async move { Ok(ended) }
            },
            || {
                reads.set(reads.get() + 1);
                async { Ok(()) }
            },
            &mut wait,
        )
        .await
        .unwrap();
        assert!(catch_up.read.is_ok());
        assert!(catch_up.hook_read);
        assert_eq!(hooks.get(), 2);
        assert_eq!(reads.get(), 1);
        assert_eq!(waits.get(), 1);

        let db3 = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "idle"}}),
        );
        db3.borrow()
            .execute(
                "INSERT INTO transcript_turns(session,turn) VALUES('session:s','turn-2')",
                [],
            )
            .unwrap();
        db3.borrow()
            .execute(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,result)
                 VALUES('session:s','bg_old','turn-1','make bg','finished',0,'Script running with cell ID 1')",
                [],
            )
            .unwrap();
        let reads = Cell::new(0u8);
        let waits = Cell::new(0u8);
        let mut wait = || {
            waits.set(waits.get() + 1);
            async { Ok(OscWait::Tick) }
        };
        let catch_up = catch_up_osc_turn(
            &db3,
            "m1",
            "session:s",
            "tok",
            || async { Ok(false) },
            || {
                reads.set(reads.get() + 1);
                async { Ok(()) }
            },
            &mut wait,
        )
        .await
        .unwrap();
        assert!(catch_up.read.is_ok());
        assert!(!catch_up.hook_read);
        assert_eq!(reads.get(), 1);
        assert_eq!(waits.get(), 0);
    }

    fn replying_with_queue() -> RefCell<Connection> {
        let db = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "idle"}}),
        );
        {
            let mut conn = db.borrow_mut();
            let tx = conn.transaction().unwrap();
            let session: Session = crate::runtime_store::get(&tx, "session", "session:s").unwrap();
            tx.execute(
                "INSERT INTO conversation_queue_state(session) VALUES(?)",
                [&session.id.0],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO conversation_queue(id,session,position,message) VALUES('q',?,1,?)",
                params![session.id.0, json!({"id":"q","text":"next","attachments":[],"createdAt":"2026-01-01T00:00:00Z"}).to_string()],
            ).unwrap();
            crate::runtime_store::put(&tx, "session", &session.id.0, &session).unwrap();
            tx.commit().unwrap();
        }
        assert!(!queued_session(&db).queue_paused);
        db
    }

    fn queued_session(db: &RefCell<Connection>) -> Session {
        let session: Session =
            crate::runtime_store::get(&db.borrow(), "session", "session:s").unwrap();
        assert_eq!(session.queued_messages.len(), 1);
        assert_eq!(session.queued_messages[0].id, "q");
        session
    }

    #[test]
    fn interrupted_osc_turn_pauses_queue_before_ready() {
        let db = replying_with_queue();
        assert_eq!(
            complete_osc_turn(&mut db.borrow_mut(), "m1", "session:s", "tok", &Ok(())).unwrap(),
            OscTurnEnd::Ended { recheck: true }
        );
        let session = queued_session(&db);
        assert!(matches!(
            session.conversation_state,
            troupe_contract::domain::ConversationState::Ready
        ));
        assert!(
            session.queue_paused,
            "Terminal/OSC interruption must pause queued messages before returning to Ready"
        );
    }

    #[test]
    fn interrupted_transcript_item_pauses_queue_without_a_stop_hook() {
        let db = replying_with_queue();
        let transcript = manager_transcript::Transcript {
            session: "session:s".into(),
            path: "p".into(),
            cli: troupe_contract::config::Cli::Codex,
        };
        db.borrow()
            .execute(
                "INSERT INTO transcript_cursors(session,path,cli) VALUES(?,?,'codex')",
                params![transcript.session, transcript.path],
            )
            .unwrap();
        let cursor = manager_transcript::cursor(&db.borrow(), &transcript).unwrap();
        let record =
            br#"{"type":"event_msg","payload":{"type":"turn_aborted","reason":"interrupted"}}
"#;
        manager_transcript::store(&mut db.borrow_mut(), &transcript, &cursor, record, false)
            .unwrap();
        assert!(
            queued_session(&db).queue_paused,
            "A transcript interruption must pause queued messages without waiting for a Stop hook"
        );
    }

    #[test]
    fn complete_osc_turn_requests_recheck_only_when_idle_turn_ends_cleanly() {
        let db = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "idle"}}),
        );
        assert_eq!(
            complete_osc_turn(&mut db.borrow_mut(), "m1", "session:s", "tok", &Ok(())).unwrap(),
            OscTurnEnd::Ended { recheck: true }
        );

        let db = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "done"}}),
        );
        assert_eq!(
            complete_osc_turn(&mut db.borrow_mut(), "m1", "session:s", "tok", &Ok(())).unwrap(),
            OscTurnEnd::Ended { recheck: false }
        );

        let db = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "idle"}}),
        );
        assert_eq!(
            complete_osc_turn(
                &mut db.borrow_mut(),
                "m1",
                "session:s",
                "tok",
                &Err(anyhow::anyhow!("boom"))
            )
            .unwrap(),
            OscTurnEnd::Ended { recheck: false }
        );

        let db = fixture(
            json!({"kind": "ready"}),
            json!({"kind": "known", "activity": {"kind": "idle"}}),
        );
        assert_eq!(
            complete_osc_turn(&mut db.borrow_mut(), "m1", "session:s", "tok", &Ok(())).unwrap(),
            OscTurnEnd::None
        );

        let db = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "blocked", "reason": "error", "message": "User exited CLI", "actions": ["relaunch"], "quotaExhausted": null}}),
        );
        add_pending_command(&db.borrow(), "toolu_exit");
        assert_eq!(
            complete_osc_turn(&mut db.borrow_mut(), "m1", "session:s", "tok", &Ok(())).unwrap(),
            OscTurnEnd::Ended { recheck: false }
        );
        let left: i64 = db
            .borrow()
            .query_row(
                "SELECT COUNT(*) FROM transcript_tools WHERE session='session:s' AND kind='interrupted'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(left, 0);
    }

    fn update_session(db: &mut Connection, update: impl FnOnce(&mut Session)) {
        let tx = db.transaction().unwrap();
        let mut session: Session = crate::runtime_store::get(&tx, "session", "session:s").unwrap();
        update(&mut session);
        crate::runtime_store::put(&tx, "session", "session:s", &session).unwrap();
        tx.commit().unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn osc_idle_stops_reading_when_manager_leaves_idle_during_wait() {
        use troupe_contract::domain::{Activity, ConversationState, PaneState};

        let cases: [fn(&mut Connection); 4] = [
            |db| {
                update_session(db, |session| {
                    session.manager_state = PaneState::Known {
                        activity: Activity::Working,
                    };
                });
            },
            |db| {
                db.execute("DELETE FROM osc_turn_ends WHERE short='m1'", [])
                    .unwrap();
            },
            |db| {
                db.execute(
                    "UPDATE osc_turn_ends SET token='newer' WHERE short='m1'",
                    [],
                )
                .unwrap();
            },
            |db| {
                update_session(db, |session| {
                    session.conversation_state = ConversationState::Ready;
                });
            },
        ];

        for leave_idle in cases {
            let db = fixture(
                json!({"kind": "replying"}),
                json!({"kind": "known", "activity": {"kind": "idle"}}),
            );
            add_pending_command(&db.borrow(), "toolu_1");
            let reads = Cell::new(0u8);
            let waits = Cell::new(0u8);
            let mut wait = || {
                waits.set(waits.get() + 1);
                leave_idle(&mut db.borrow_mut());
                async { Ok(OscWait::Tick) }
            };
            let catch_up = catch_up_osc_turn(
                &db,
                "m1",
                "session:s",
                "tok",
                || async { Ok(false) },
                || {
                    reads.set(reads.get() + 1);
                    async { Ok(()) }
                },
                &mut wait,
            )
            .await
            .unwrap();
            assert!(catch_up.read.is_ok());
            assert_eq!(reads.get(), 1);
            assert_eq!(waits.get(), 1);
        }
    }

    struct ScheduleHarness {
        db: RefCell<Connection>,
        schedule: HookSchedule,
        clock: Cell<time::Instant>,
        catch_up_wanted: Cell<bool>,
    }

    impl ScheduleHarness {
        fn new(manager_state: Value, has_osc_end: bool) -> Self {
            let db = fixture(json!({"kind": "replying"}), manager_state);
            if !has_osc_end {
                db.borrow()
                    .execute("DELETE FROM osc_turn_ends WHERE short='m1'", [])
                    .unwrap();
            }
            let now = time::Instant::now();
            Self {
                db,
                schedule: HookSchedule::new(now),
                clock: Cell::new(now),
                catch_up_wanted: Cell::new(false),
            }
        }

        fn enqueue_osc_end(&self) {
            self.db
                .borrow()
                .execute(
                    "INSERT INTO osc_turn_ends(short,session,token) VALUES('m1','session:s','tok')",
                    [],
                )
                .unwrap();
        }

        fn conversation_state(&self) -> troupe_contract::domain::ConversationState {
            let stored: Session =
                crate::runtime_store::get(&self.db.borrow(), "session", "session:s").unwrap();
            stored.conversation_state
        }

        async fn hook_read(&mut self, ends_turn: bool) {
            use troupe_contract::domain::ConversationState;
            let db = &self.db;
            let clock = &self.clock;
            self.schedule
                .step(
                    HookWake::Notified,
                    &self.catch_up_wanted,
                    || clock.get(),
                    || {
                        if ends_turn {
                            update_session(&mut db.borrow_mut(), |session| {
                                session.conversation_state = ConversationState::Ready;
                            });
                        }
                        async { Ok(true) }
                    },
                    || async { Ok(()) },
                    || async {
                        complete_osc_turn(&mut db.borrow_mut(), "m1", "session:s", "tok", &Ok(()))
                    },
                )
                .await;
        }

        async fn osc_end(&mut self, read: Result<()>) {
            let db = &self.db;
            let clock = &self.clock;
            self.schedule
                .step(
                    HookWake::Notified,
                    &self.catch_up_wanted,
                    || clock.get(),
                    || async { Ok(false) },
                    || async { Ok(()) },
                    || async {
                        complete_osc_turn(&mut db.borrow_mut(), "m1", "session:s", "tok", &read)
                    },
                )
                .await;
        }

        async fn tick(&mut self) -> bool {
            let Some(deadline) = self.schedule.deadline() else {
                return false;
            };
            self.clock.set(deadline);
            let clock = &self.clock;
            let ran = Cell::new(false);
            self.schedule
                .step(
                    HookWake::Timer,
                    &self.catch_up_wanted,
                    || clock.get(),
                    || async { Ok(false) },
                    || {
                        ran.set(true);
                        async { Ok(()) }
                    },
                    || async { Ok(OscTurnEnd::None) },
                )
                .await;
            assert!(ran.get());
            true
        }

        async fn drain_rechecks(&mut self) -> u8 {
            let mut catch_ups = 0u8;
            while self.tick().await {
                catch_ups += 1;
            }
            catch_ups
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn osc_done_preserves_remaining_hook_rechecks_without_arming_new_ones() {
        use troupe_contract::domain::ConversationState;

        let mut pending = ScheduleHarness::new(
            json!({"kind": "known", "activity": {"kind": "done"}}),
            false,
        );
        let t0 = pending.clock.get();
        pending.hook_read(false).await;
        assert_eq!(pending.schedule.deadline(), Some(t0 + RECHECK));

        assert!(pending.tick().await);
        let first_tick = pending.clock.get();
        let next_tick = pending.schedule.deadline().unwrap();

        pending.enqueue_osc_end();
        pending.clock.set(first_tick + Duration::from_millis(100));
        pending.osc_end(Ok(())).await;
        assert!(matches!(
            pending.conversation_state(),
            ConversationState::Ready
        ));
        assert_eq!(pending.schedule.deadline(), Some(next_tick));
        assert_eq!(pending.drain_rechecks().await, RECHECKS - 1);

        let mut stop_then_done =
            ScheduleHarness::new(json!({"kind": "known", "activity": {"kind": "done"}}), true);
        stop_then_done.hook_read(true).await;
        assert_eq!(stop_then_done.drain_rechecks().await, RECHECKS);

        let mut bare_done =
            ScheduleHarness::new(json!({"kind": "known", "activity": {"kind": "done"}}), true);
        bare_done.osc_end(Ok(())).await;
        assert_eq!(bare_done.schedule.deadline(), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn osc_idle_clean_end_arms_rechecks_and_read_error_preserves_hook_rechecks() {
        use troupe_contract::domain::ConversationState;

        let mut clean_idle =
            ScheduleHarness::new(json!({"kind": "known", "activity": {"kind": "idle"}}), true);
        clean_idle.osc_end(Ok(())).await;
        assert_eq!(clean_idle.drain_rechecks().await, RECHECKS);

        let mut failed_osc = ScheduleHarness::new(
            json!({"kind": "known", "activity": {"kind": "idle"}}),
            false,
        );
        let t0 = failed_osc.clock.get();
        failed_osc.hook_read(false).await;
        failed_osc.enqueue_osc_end();
        failed_osc.clock.set(t0 + Duration::from_millis(100));
        failed_osc.osc_end(Err(anyhow::anyhow!("boom"))).await;
        assert!(matches!(
            failed_osc.conversation_state(),
            ConversationState::TerminalFallback { .. }
        ));
        assert_eq!(failed_osc.drain_rechecks().await, RECHECKS);
    }

    #[test]
    fn late_poll_stops_at_window_and_tracks_each_interrupted_command_independently() {
        let window = Duration::from_secs(LATE_POLL_WINDOW_SECS);
        let base = time::Instant::now();
        let mut poll = LatePoll::new(window);
        poll.update(base, Vec::new(), false);
        assert_eq!(poll.deadline(), None);
        assert!(!poll.due(base));

        poll.update(base, vec![("c1".into(), window)], true);
        assert_eq!(poll.deadline(), None);

        let after_rechecks = base + Duration::from_secs(1);
        poll.update(
            after_rechecks,
            vec![("c1".into(), window - Duration::from_secs(1))],
            false,
        );
        assert_eq!(poll.deadline(), Some(after_rechecks + LATE_POLL_INTERVAL));
        assert!(!poll.due(after_rechecks + LATE_POLL_INTERVAL - Duration::from_millis(1)));
        assert!(poll.due(after_rechecks + LATE_POLL_INTERVAL));

        let mid = base + Duration::from_secs(50);
        poll.update(
            mid,
            vec![
                ("c1".into(), window - Duration::from_secs(50)),
                ("c2".into(), window),
            ],
            false,
        );
        assert_eq!(poll.deadline(), Some(mid + LATE_POLL_INTERVAL));

        let c2_done = base + Duration::from_secs(100);
        poll.update(
            c2_done,
            vec![("c1".into(), window - Duration::from_secs(100))],
            false,
        );
        assert_eq!(poll.deadline(), Some(c2_done + LATE_POLL_INTERVAL));

        let before_c1_cap = base + window - Duration::from_millis(400);
        poll.update(
            before_c1_cap,
            vec![("c1".into(), Duration::from_millis(400))],
            false,
        );
        assert_eq!(poll.deadline(), Some(base + window));

        let at_c1_cap = base + window;
        poll.update(
            at_c1_cap,
            vec![("c1".into(), Duration::from_secs(1))],
            false,
        );
        assert_eq!(poll.deadline(), None);
        assert!(!poll.due(at_c1_cap + Duration::from_secs(30)));

        poll.update(
            at_c1_cap + Duration::from_secs(5),
            vec![("c1".into(), Duration::from_secs(1))],
            true,
        );
        poll.update(
            at_c1_cap + Duration::from_secs(6),
            vec![("c1".into(), Duration::from_secs(1))],
            false,
        );
        assert_eq!(poll.deadline(), None);

        let c3_at = at_c1_cap + Duration::from_secs(10);
        poll.update(
            c3_at,
            vec![("c1".into(), Duration::from_secs(1)), ("c3".into(), window)],
            false,
        );
        assert_eq!(poll.deadline(), Some(c3_at + LATE_POLL_INTERVAL));

        let c3_done = c3_at + Duration::from_secs(10);
        poll.update(c3_done, vec![("c1".into(), Duration::from_secs(1))], false);
        assert_eq!(poll.deadline(), None);

        let c4_at = c3_done + Duration::from_secs(5);
        poll.update(
            c4_at,
            vec![("c1".into(), Duration::from_secs(1)), ("c4".into(), window)],
            false,
        );
        assert_eq!(poll.deadline(), Some(c4_at + LATE_POLL_INTERVAL));

        poll.update(c4_at + Duration::from_secs(1), Vec::new(), false);
        assert_eq!(poll.deadline(), None);
        assert!(!poll.due(c4_at + Duration::from_secs(100)));

        let mut restarted = LatePoll::new(window);
        restarted.update(base, vec![("c5".into(), Duration::from_secs(30))], false);
        assert_eq!(restarted.deadline(), Some(base + LATE_POLL_INTERVAL));
        restarted.update(
            base + Duration::from_secs(30),
            vec![("c5".into(), Duration::from_secs(30))],
            false,
        );
        assert_eq!(restarted.deadline(), None);

        let mut clamped = LatePoll::new(window);
        clamped.update(base, vec![("c6".into(), Duration::from_secs(300))], false);
        clamped.update(
            base + window,
            vec![("c6".into(), Duration::from_secs(180))],
            false,
        );
        assert_eq!(clamped.deadline(), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_completed_probe_cannot_consume_the_retry_for_unread_hooks() {
        for replay_read in [false, true] {
            let now = time::Instant::now();
            let mut schedule = HookSchedule::new(now);
            let attempts = Cell::new(0);
            let wanted = Cell::new(false);
            let mut step = async |wake, at| {
                let read = schedule
                    .step(
                        wake,
                        &wanted,
                        || at,
                        || async {
                            attempts.set(attempts.get() + 1);
                            ensure!(
                                attempts.get() > 1,
                                "transient hook read failure before Stop"
                            );
                            Ok(true)
                        },
                        || async { Ok(()) },
                        || async { Ok(OscTurnEnd::None) },
                    )
                    .await;
                (read, schedule.retry_at)
            };
            let (_, retry) = step(HookWake::Notified, now).await;
            let retry_at = retry.unwrap();
            let replay = || HookWake::Replay(Ok(replay_read));
            assert_eq!(
                step(replay(), now + RETRY / 2).await,
                (replay_read, Some(retry_at)),
                "An early probe must preserve the retry for an unread Stop",
            );
            assert_eq!(attempts.get(), 1);
            assert_eq!(step(replay(), retry_at).await, (true, None));
            assert_eq!(
                attempts.get(),
                2,
                "A probe at the deadline must also retry the hook document"
            );
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn failed_replay_delays_the_next_rollout_probe() {
        let now = time::Instant::now();
        let mut schedule = HookSchedule::new(now);
        schedule
            .step(
                HookWake::Replay(Err(anyhow::anyhow!("apply_hook failed"))),
                &Cell::new(false),
                || now,
                || async { Ok(false) },
                || async { Ok(()) },
                || async { Ok(OscTurnEnd::None) },
            )
            .await;
        let read = async || Ok(CodexHeader::Child(None));
        assert!(
            timeout(Duration::ZERO, probe_rollout(schedule.retry_at, read))
                .await
                .is_err(),
            "Do not read the header again before the failed replay's retry deadline"
        );
        assert_eq!(
            probe_rollout(Some(now), read).await,
            CodexHeader::Child(None)
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn schedule_step_reports_transcript_read_only_when_a_read_actually_succeeded() {
        let now = time::Instant::now();
        let mut schedule = HookSchedule::new(now);
        let catch_up_wanted = Cell::new(false);

        let no_read = schedule
            .step(
                HookWake::Notified,
                &catch_up_wanted,
                || now,
                || async { Ok(false) },
                || async { Ok(()) },
                || async { Ok(OscTurnEnd::None) },
            )
            .await;
        assert!(!no_read);

        let osc_fallback_without_read = schedule
            .step(
                HookWake::Notified,
                &catch_up_wanted,
                || now,
                || async { Ok(false) },
                || async { Ok(()) },
                || async { Ok(OscTurnEnd::Ended { recheck: false }) },
            )
            .await;
        assert!(!osc_fallback_without_read);

        catch_up_wanted.set(true);
        let catch_up_ok = schedule
            .step(
                HookWake::Timer,
                &catch_up_wanted,
                || now,
                || async { Ok(false) },
                || async { Ok(()) },
                || async { Ok(OscTurnEnd::None) },
            )
            .await;
        assert!(catch_up_ok);

        catch_up_wanted.set(true);
        let catch_up_err = schedule
            .step(
                HookWake::Timer,
                &catch_up_wanted,
                || now,
                || async { Ok(false) },
                || async { Err(anyhow::anyhow!("io")) },
                || async { Ok(OscTurnEnd::None) },
            )
            .await;
        assert!(!catch_up_err);

        let hook_read_ok = schedule
            .step(
                HookWake::Notified,
                &catch_up_wanted,
                || now,
                || async { Ok(true) },
                || async { Ok(()) },
                || async { Ok(OscTurnEnd::None) },
            )
            .await;
        assert!(hook_read_ok);

        let mut osc_hook_schedule = HookSchedule::new(now);
        let osc_hook_read = osc_hook_schedule
            .step(
                HookWake::Timer,
                &catch_up_wanted,
                || now,
                || async { Ok(false) },
                || async { Ok(()) },
                || async { Ok(OscTurnEnd::HookRead) },
            )
            .await;
        assert!(osc_hook_read);
        assert_eq!(osc_hook_schedule.deadline(), Some(now + RECHECK));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn route_osc_waiter_wakes_on_hooks_ignores_unrelated_changes_and_bounds_by_tick() {
        use troupe_contract::domain::{Activity, PaneState};

        let db = fixture(
            json!({"kind": "replying"}),
            json!({"kind": "known", "activity": {"kind": "idle"}}),
        );
        let (hook_tx, hook_rx) = watch::channel(0u64);
        let (change_tx, change_rx) = watch::channel(0i64);
        let far = time::Instant::now() + Duration::from_secs(10);
        let mut waiter = RouteOscWaiter {
            db: &db,
            short: "m1",
            session: "session:s",
            token: "tok",
            hooks: hook_rx,
            changes: change_rx,
            next_tick: Some(far),
        };

        hook_tx.send_modify(|n| *n += 1);
        assert_eq!(waiter.wait().await.unwrap(), OscWait::Hook);
        assert_eq!(waiter.next_tick, Some(far));

        waiter.next_tick = Some(time::Instant::now());
        hook_tx.send_modify(|n| *n += 1);
        assert_eq!(waiter.wait().await.unwrap(), OscWait::Tick);
        assert_eq!(waiter.next_tick, None);
        waiter.hooks.borrow_and_update();

        waiter.next_tick = Some(time::Instant::now() + Duration::from_secs(10));
        change_tx.send_replace(1);
        assert!(
            timeout(Duration::from_millis(30), waiter.wait())
                .await
                .is_err()
        );

        update_session(&mut db.borrow_mut(), |session| {
            session.manager_state = PaneState::Known {
                activity: Activity::Working,
            };
        });
        change_tx.send_replace(2);
        let left = timeout(Duration::from_secs(2), waiter.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(left, OscWait::Tick);
        assert_eq!(waiter.next_tick, None);
    }
}

#[cfg(test)]
#[path = "doc_control_proptest.rs"]
mod proptest_doc_control;
