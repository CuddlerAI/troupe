mod board;
mod custom_metrics;
mod import;
mod machine_monitor;
mod machines;
mod project_board;
pub(crate) mod project_board_recovery;
mod repo_config;
pub(crate) use project_board::migrated_board;
pub(crate) use project_board_recovery::commit_config;
pub(crate) use repo_config::status::cli as repo_config_status_cli;
mod project_collect;
mod project_metrics;
mod relay;
mod sessions;
pub(crate) use sessions::unmatched_terminals_raw;
mod skill_conflicts;
mod skills;
mod skills_effective;
mod sync_transfer;
use crate::{
    config::{Catalog, Kind},
    db::Store,
    protocol::{self, MAX_MESSAGE, Wire},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
#[cfg(feature = "test-support")]
pub(crate) use sessions::LaunchDelivery;
pub(crate) use sessions::{hot_switch, manager_transcript, quota, send_notice};
#[cfg(feature = "test-support")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::FileExt,
    os::unix::fs::{FileTypeExt, PermissionsExt},
    path::Path,
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{UnixListener, UnixStream},
    signal::unix::{SignalKind, signal},
    sync::{mpsc, watch},
    task, time,
};
use troupe_contract::{
    config::{PluginAuth, PluginConfig},
    conversation::{ConversationDownload, ConversationReadResult},
    events::{Event, Resume, ResumeCursor, ResumeDownload, ResumePage},
    ids::{MachineId, ProjectId, Sequence},
    params::{
        AnnounceUpgrade, ApplyImport, ClientHello, ControlInfo, ConversationRead, Empty,
        ImportSource,
    },
};

pub(super) fn last_output_line<'a>(output: &'a str, context: &'static str) -> Result<&'a str> {
    output.lines().last().context(context)
}

fn missing_plugin_machines(plugin: &Value, store: &Store) -> Result<Vec<MachineId>> {
    let config: PluginConfig = serde_json::from_value(plugin["config"].clone())?;
    let PluginAuth::Pat {
        credential_files, ..
    } = config.auth
    else {
        return Ok(Vec::new());
    };
    Ok(store
        .machines()?
        .into_iter()
        .filter(|machine| {
            !credential_files
                .iter()
                .any(|file| file.machine_id == machine.id)
        })
        .map(|machine| machine.id)
        .collect())
}

type SuggestionCache = HashMap<
    (String, String, String),
    (
        time::Instant,
        Vec<troupe_contract::conversation::SkillSuggestion>,
    ),
>;

type EffectiveSkillCache = HashMap<
    (String, String, String),
    (
        time::Instant,
        String,
        Vec<crate::skill_discovery::DiscoveredEffectiveSkill>,
    ),
>;

type FileSuggestionCache = HashMap<
    (String, String, String, u32),
    (
        time::Instant,
        troupe_contract::conversation::ConversationFiles,
    ),
>;

#[derive(Default, Clone)]
struct KeyedLocks(Rc<RefCell<HashMap<String, std::rc::Weak<tokio::sync::Mutex<()>>>>>);
impl KeyedLocks {
    fn for_key(&self, key: &str) -> Rc<tokio::sync::Mutex<()>> {
        let mut locks = self.0.borrow_mut();
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(key).and_then(std::rc::Weak::upgrade) {
            return lock;
        }
        let lock = Rc::new(tokio::sync::Mutex::new(()));
        locks.insert(key.to_owned(), Rc::downgrade(&lock));
        lock
    }
}

struct State {
    project_metrics: project_metrics::Scheduler,
    custom_flights: custom_metrics::Flights,
    file_suggestion_cache: FileSuggestionCache,
    suggestion_cache: SuggestionCache,
    effective_skill_cache: EffectiveSkillCache,
    agy_sync: Rc<tokio::sync::Mutex<()>>,
    trust_operations: Rc<tokio::sync::Mutex<()>>,
    plugin_cleanup: Rc<tokio::sync::Notify>,
    session_operations: KeyedLocks,
    rewinds: crate::doc_control::Rewinds,
    attachment_operations: KeyedLocks,
    model_operations: KeyedLocks,
    last_machine_success: HashMap<String, time::Instant>,
    machine_health_epochs: HashMap<String, u64>,
    inventory_lock: Rc<tokio::sync::Mutex<()>>,
    role_launches: std::collections::HashSet<(String, i64)>,
    status_watches: std::collections::HashSet<(String, String)>,
    keypresses: HashMap<(u64, String), String>,
    machine_operations: Rc<tokio::sync::Mutex<()>>,
    presence_operations: Rc<tokio::sync::Mutex<()>>,
    delivery_checks: Rc<tokio::sync::Mutex<()>>,
    store: Store,
    config: std::path::PathBuf,
    installed_defaults: Vec<String>,
    accepted: Catalog,
    config_epoch: u64,
    links_problem_pushed: Option<String>,
    bindings: HashMap<String, HashSet<u64>>,
    subscribed_connections: HashSet<u64>,
    relay_links: HashMap<String, Vec<(u64, relay::Link)>>,
    desktop_probes: std::collections::HashSet<String>,
    registering_desktop: Option<String>,
    changes: watch::Sender<i64>,
    data: std::path::PathBuf,
    skill_sync: skills::Tracker,
    skill_imports: skills::ImportTracker,
    control_machine: Option<MachineId>,
    control_core_name: Option<String>,
    #[cfg(feature = "test-support")]
    test_presence_gate: Rc<TestPresenceGate>,
}

#[cfg(feature = "test-support")]
struct TestPresenceGate {
    armed: AtomicBool,
    entered: AtomicBool,
    released: AtomicBool,
    unbind_acquired: AtomicBool,
    handshake_done: AtomicBool,
    entered_notify: tokio::sync::Notify,
    release_notify: tokio::sync::Notify,
    unbind_notify: tokio::sync::Notify,
    handshake_notify: tokio::sync::Notify,
}

#[cfg(feature = "test-support")]
impl Default for TestPresenceGate {
    fn default() -> Self {
        Self {
            armed: AtomicBool::new(false),
            entered: AtomicBool::new(false),
            released: AtomicBool::new(false),
            unbind_acquired: AtomicBool::new(false),
            handshake_done: AtomicBool::new(false),
            entered_notify: tokio::sync::Notify::new(),
            release_notify: tokio::sync::Notify::new(),
            unbind_notify: tokio::sync::Notify::new(),
            handshake_notify: tokio::sync::Notify::new(),
        }
    }
}

#[cfg(feature = "test-support")]
impl TestPresenceGate {
    fn arm(&self) {
        self.armed.store(true, Ordering::Release);
        self.entered.store(false, Ordering::Release);
        self.released.store(false, Ordering::Release);
        self.unbind_acquired.store(false, Ordering::Release);
        self.handshake_done.store(false, Ordering::Release);
    }

    async fn wait_for(&self, flag: &AtomicBool, notify: &tokio::sync::Notify) {
        loop {
            let notified = notify.notified();
            if flag.load(Ordering::Acquire) {
                return;
            }
            notified.await;
        }
    }

    async fn before_presence_lock(&self) {
        if !self.armed.swap(false, Ordering::AcqRel) {
            return;
        }
        self.entered.store(true, Ordering::Release);
        self.entered_notify.notify_waiters();
        self.wait_for(&self.released, &self.release_notify).await;
    }

    fn release(&self) {
        self.released.store(true, Ordering::Release);
        self.release_notify.notify_waiters();
    }

    fn notify_unbind_acquired(&self) {
        self.unbind_acquired.store(true, Ordering::Release);
        self.unbind_notify.notify_waiters();
    }

    fn notify_handshake_done(&self) {
        self.handshake_done.store(true, Ordering::Release);
        self.handshake_notify.notify_waiters();
    }
}

impl State {
    fn stop_project_metrics(&mut self, id: &ProjectId) {
        self.project_metrics.stop(&id.0);
        self.custom_flights.stop(&id.0);
    }

    fn invalidate_registration_attempt(&mut self, client: &str) {
        if self.registering_desktop.as_deref() == Some(client) {
            self.registering_desktop = None;
        }
    }

    fn read_config(&mut self) -> Result<(), Fault> {
        let catalog = Catalog::read(&self.config)?;
        catalog.validate_reload(&self.accepted)?;
        self.publish_config(catalog)
    }
    fn publish_config(&mut self, catalog: Catalog) -> Result<(), Fault> {
        self.publish_config_with(catalog, |_| Ok(()))
    }

    fn publish_config_with(
        &mut self,
        mut catalog: Catalog,
        update: impl FnOnce(&rusqlite::Transaction) -> Result<()>,
    ) -> Result<(), Fault> {
        let tx = self.store.db.transaction()?;
        update(&tx)?;
        catalog.restore_checks(&tx, self.skill_sync.local())?;
        Store::reconcile_config_in(&tx, &catalog, &self.installed_defaults)?;
        let latest = crate::db::latest_from(&tx)?;
        tx.commit()?;
        self.installed_defaults.clear();
        self.accepted = catalog;
        self.config_epoch = self.config_epoch.wrapping_add(1);
        self.changes.send_if_modified(|previous| {
            if *previous == latest {
                return false;
            }
            *previous = latest;
            true
        });
        Ok(())
    }

    fn publish_machine(&mut self, m: &troupe_contract::domain::Machine) -> Result<()> {
        self.store.save_machine(m)?;
        self.changes.send_replace(self.store.latest()?);
        Ok(())
    }

    fn bind_connection(&mut self, client_id: &str, connection_id: u64) {
        self.bindings
            .entry(client_id.to_owned())
            .or_default()
            .insert(connection_id);
    }

    fn is_bound(&self, client_id: &str, connection_id: u64) -> bool {
        self.bindings
            .get(client_id)
            .is_some_and(|ids| ids.contains(&connection_id))
    }

    fn other_desktops(&self, client_id: &str) -> impl Iterator<Item = &relay::Link> {
        self.relay_links.iter().filter_map(move |(id, links)| {
            if id == client_id {
                return None;
            }
            links
                .iter()
                .rev()
                .find(|(connection, link)| {
                    self.subscribed_connections.contains(connection) && !link.is_closed()
                })
                .map(|(_, link)| link)
        })
    }

    fn unbind_last_connection(&mut self, client_id: &str, connection_id: u64) -> bool {
        let Some(ids) = self.bindings.get_mut(client_id) else {
            return false;
        };
        ids.remove(&connection_id);
        if ids.is_empty() {
            self.bindings.remove(client_id);
            true
        } else {
            false
        }
    }
}

pub fn info(
    config: &Path,
    control_machine_id: Option<MachineId>,
    core_name: Option<&str>,
) -> ControlInfo {
    ControlInfo {
        import_links_problem: crate::config::import_links_problem(config),
        control_machine_id,
        control_host_name: rustix::system::uname()
            .nodename()
            .to_str()
            .ok()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or(core_name)
            .map(str::to_owned),
        ..crate::build_info::identity()
    }
}

fn watch_control_machine(state: Rc<RefCell<State>>) {
    task::spawn_local(async move {
        let mut next_start = time::Instant::now();
        loop {
            let may_start = time::Instant::now() >= next_start;
            let status = if may_start {
                crate::machine::ensure_control_status().await
            } else {
                crate::machine::control_status().await
            };
            if status.is_ok() {
                next_start = time::Instant::now();
            } else if may_start {
                next_start = time::Instant::now() + Duration::from_secs(60);
            }
            let status = status.unwrap_or(Value::Null);
            if let Err(error) = record_control_machine(&state, &status["core"]) {
                eprintln!("Failed to publish control plane host ID: {error:#}");
            }
            time::sleep(Duration::from_secs(5)).await;
        }
    });
}

fn record_control_machine(state: &Rc<RefCell<State>>, core: &Value) -> Result<()> {
    let mut s = state.borrow_mut();
    s.control_core_name = core["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let id = core["id"]
        .as_str()
        .map(|id| MachineId(format!("machine:{id}")));
    if s.control_machine == id {
        return Ok(());
    }
    s.store.append_event(&Event::ControlMachineChanged {
        control_machine_id: id.clone(),
    })?;
    s.control_machine = id;
    let latest = s.store.latest()?;
    s.changes.send_replace(latest);
    Ok(())
}

fn bind_private_socket<T>(
    path: &Path,
    bind: impl FnOnce(&Path) -> std::io::Result<T>,
) -> Result<T> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.file_type().is_socket(),
                "{} is not a socket",
                path.display()
            );
            fs::remove_file(path)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let socket = bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(socket)
}

fn maintenance_interval() -> Duration {
    #[cfg(feature = "test-support")]
    if std::env::var_os("TROUPE_TEST_FAST_PROJECT_METRICS").is_some() {
        return Duration::from_secs(1);
    }
    Duration::from_secs(60)
}

#[test]
fn maintenance_defaults_to_one_minute() {
    assert_eq!(maintenance_interval(), Duration::from_secs(60));
}

pub async fn serve(data: &Path, config: &Path) -> Result<bool> {
    let _lock = crate::directory_lock(data)?;
    project_board_recovery::recover(data, config)?;
    let fresh_database = !data.join("state.sqlite3").try_exists()?;
    let mut installed = crate::config::install_defaults(config)?;
    if !fresh_database {
        installed.clear();
    }
    let mut store = Store::open(data)?;
    sessions::recover_submissions(&mut store, None)?;
    store.reset_presence()?;
    let (changes, _) = watch::channel(store.latest()?);
    let state = Rc::new(RefCell::new(State {
        project_metrics: Default::default(),
        custom_flights: Default::default(),
        last_machine_success: HashMap::new(),
        machine_health_epochs: HashMap::new(),
        inventory_lock: Default::default(),
        role_launches: Default::default(),
        status_watches: Default::default(),
        keypresses: Default::default(),
        machine_operations: Default::default(),
        presence_operations: Default::default(),
        delivery_checks: Default::default(),
        store,
        config: config.to_owned(),
        installed_defaults: installed,
        suggestion_cache: Default::default(),
        effective_skill_cache: Default::default(),
        file_suggestion_cache: Default::default(),
        session_operations: Default::default(),
        rewinds: Default::default(),
        attachment_operations: Default::default(),
        model_operations: Default::default(),
        agy_sync: Default::default(),
        trust_operations: Default::default(),
        plugin_cleanup: Default::default(),
        accepted: Catalog::empty(config),
        config_epoch: 0,
        links_problem_pushed: None,
        changes,
        bindings: HashMap::new(),
        subscribed_connections: HashSet::new(),
        relay_links: HashMap::new(),
        desktop_probes: Default::default(),
        registering_desktop: None,
        data: data.to_owned(),
        skill_sync: Default::default(),
        skill_imports: Default::default(),
        control_machine: None,
        control_core_name: None,
        #[cfg(feature = "test-support")]
        test_presence_gate: Rc::new(TestPresenceGate::default()),
    }));
    {
        let mut state = state.borrow_mut();
        let (mut catalog, problem) = Catalog::scan(config)?;
        if let Some(error) = problem {
            eprintln!("Cannot read configuration {}", error.message);
        }
        catalog
            .migrate_private_teams(data, &mut state.store.db)
            .map_err(|e| anyhow::anyhow!("Migrate Project Teams: {}", e.message))?;
        while let Err(error) = catalog.validate_entries() {
            let id = error.subject.context(error.message)?;
            ensure!(catalog.omit(&id), "invalid catalog entry {id}");
        }
        if let Err(error) = catalog.validate() {
            eprintln!(
                "Role rules conflict ({}), {}: {}",
                error.code,
                error.subject.as_deref().unwrap_or("Team"),
                error.message
            );
        }
        state.store.restore_manager_locations(&catalog)?;
        state.links_problem_pushed = catalog.links_problem.clone();
        state
            .publish_config(catalog)
            .map_err(|e| anyhow::anyhow!(e.message))?;
    }
    repo_config::restore(&state).await;
    let commands = Rc::clone(&state);
    let _docs = crate::doc_control::start(
        data,
        Rc::new(crate::doc_control::CommandHandler {
            rewinds: state.borrow().rewinds.clone(),
            config: config.to_owned(),
            changes: state.borrow().changes.clone(),
            dispatch: Rc::new(move |short, on, entry| {
                let state = commands.clone();
                Box::pin(async move { sessions::manager_command(&state, short, on, entry).await })
            }),
        }),
    )?;
    sessions::recover(&state)?;
    let reload = bind_private_socket(&data.join("upgrade.sock"), |path| {
        tokio::net::UnixDatagram::bind(path)
    })?;
    let mut reload_message = [0; 8];
    let listener =
        bind_private_socket(&data.join("control.sock"), |path| UnixListener::bind(path))?;
    relay::listen(state.clone(), data)?;
    sessions::start_cleanup(state.clone());
    machine_monitor::start(state.clone());
    watch_control_machine(state.clone());
    import::watch_links(state.clone());
    skills::start(state.clone()).await?;
    let mut maintenance = time::interval(maintenance_interval());
    let mut cleanup: Option<task::JoinHandle<()>> = None;
    let mut next_id = 0u64;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let restart = loop {
        tokio::select! {
            _ = interrupt.recv() => break false,
            _ = terminate.recv() => break false,
            size = reload.recv(&mut reload_message) => {
                if &reload_message[..size?] == b"restart" && data.join("bin/trp").is_file() {
                    break true;
                }
            }
            _=maintenance.tick()=>{
                if cleanup.as_ref().is_none_or(|job|job.is_finished()){
                    let owned=state.clone();
                    cleanup=Some(task::spawn_local(async move{
                        if let Err(e)=sessions::cleanup_trust(owned).await{eprintln!("archive trust cleanup: {e:#}");}
                    }));
                }
                if let Err(error)=custom_metrics::resume_first_collections(&state){eprintln!("Pending Widget receipts: {error:#}");}
                project_metrics::maintain(&state);
                if let Err(error)=state.borrow_mut().store.maintain(){eprintln!("database maintenance: {error:#}");}
            }
            accepted=listener.accept()=>{
                let (stream,_)=accepted?;
                next_id+=1;
                let mut client=Client::new(next_id,Rc::clone(&state));
                task::spawn_local(async move {
                    if let Err(error)=client.run(stream).await{eprintln!("control connection: {error:#}");}
                    if let Err(error)=client.unbind().await{eprintln!("release client binding: {error:#}");}
                });
            }
        }
    };
    crate::skill_pack::shutdown();
    Ok(restart)
}

struct Client {
    id: u64,
    state: Rc<RefCell<State>>,
    hello: Option<ClientHello>,
    version_read: bool,
    live: Option<i64>,
    subscription_changed: bool,
    download: Option<(Download, i64)>,
    histories: HistoryDownloads,
    boards: HistoryDownloads,
    generation: u64,
    link: Option<relay::Link>,
}
struct Download {
    prefix: String,
    bytes: Arc<Vec<u8>>,
}
struct DownloadChunk {
    bytes: Arc<Vec<u8>>,
    offset: usize,
    end: usize,
    next_cursor: Option<String>,
}
const PAGE: usize = 3 * 1024 * 1024;
const BLOCKING_THRESHOLD: usize = 256 * 1024;

impl Download {
    fn chunk_spec(&self, cursor: &str) -> Result<DownloadChunk, Fault> {
        let offset = cursor
            .strip_prefix(&self.prefix)
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n < self.bytes.len() && n % PAGE == 0)
            .ok_or((-32602, "Invalid download cursor"))?;
        let end = (offset + PAGE).min(self.bytes.len());
        let next_cursor = (end < self.bytes.len()).then(|| format!("{}{end}", self.prefix));
        Ok(DownloadChunk {
            bytes: Arc::clone(&self.bytes),
            offset,
            end,
            next_cursor,
        })
    }
}

#[derive(Default)]
struct HistoryDownloads {
    file: Option<Arc<fs::File>>,
    len: u64,
    ranges: HashMap<String, std::ops::Range<u64>>,
}
struct HistoryChunk {
    file: Arc<fs::File>,
    offset: u64,
    len: usize,
    next_cursor: Option<String>,
}
struct HistoryWritePlan {
    existing_keys: HashSet<String>,
    file: Option<Arc<fs::File>>,
    start: u64,
}
struct SavedHistory {
    cursor: String,
    added: Option<AddedHistory>,
}
struct AddedHistory {
    key: String,
    range: std::ops::Range<u64>,
    file: Arc<fs::File>,
}
impl HistoryWritePlan {
    fn save(self, key: String, bytes: &[u8]) -> Result<SavedHistory> {
        let cursor = format!("{key}/0");
        if self.existing_keys.contains(&key) {
            return Ok(SavedHistory {
                cursor,
                added: None,
            });
        }
        let file = match self.file {
            Some(file) => file,
            None => Arc::new(tempfile::tempfile()?),
        };
        file.write_all_at(bytes, self.start)?;
        let range = self.start..self.start + bytes.len() as u64;
        Ok(SavedHistory {
            cursor,
            added: Some(AddedHistory { key, range, file }),
        })
    }
}
impl HistoryDownloads {
    fn finish<T: Serialize>(
        &mut self,
        req: &Value,
        prepared: PreparedHistory,
        paged: impl FnOnce(String) -> T,
    ) -> Result<Response, Fault> {
        match prepared {
            PreparedHistory::Inline(framed) => Ok(Response::Raw(framed)),
            PreparedHistory::Paged(saved) => {
                let cursor = self.commit(saved);
                Ok(Response::Value(reply(&req["id"], json!(paged(cursor)))))
            }
        }
    }

    async fn read_chunk(&self, req: &Value) -> Result<Response, Fault> {
        let input: ResumeCursor = params(req)?;
        let chunk = self.chunk_spec(&input.cursor)?;
        let req_id = req["id"].clone();
        let framed = blocking(move || {
            let mut bytes = vec![0; chunk.len];
            chunk.file.read_exact_at(&mut bytes, chunk.offset)?;
            encode_page_reply(&req_id, &bytes, chunk.next_cursor)
        })
        .await?;
        Ok(Response::Raw(framed))
    }

    fn write_plan(&self) -> HistoryWritePlan {
        HistoryWritePlan {
            existing_keys: self.ranges.keys().cloned().collect(),
            file: self.file.clone(),
            start: self.len,
        }
    }

    fn commit(&mut self, saved: SavedHistory) -> String {
        if let Some(added) = saved.added {
            self.len = added.range.end;
            self.file = Some(added.file);
            self.ranges.insert(added.key, added.range);
        }
        saved.cursor
    }

    fn chunk_spec(&self, cursor: &str) -> Result<HistoryChunk, Fault> {
        let invalid = (-32602, "Invalid download cursor");
        let (key, offset) = cursor.rsplit_once('/').ok_or(invalid)?;
        let range = self.ranges.get(key).ok_or(invalid)?;
        let length = range.end - range.start;
        let offset = offset
            .parse::<u64>()
            .ok()
            .filter(|&n| n < length && n % PAGE as u64 == 0)
            .ok_or(invalid)?;
        let end = (offset + PAGE as u64).min(length);
        let file = Arc::clone(self.file.as_ref().ok_or(invalid)?);
        let next_cursor = (end < length).then(|| format!("{key}/{end}"));
        Ok(HistoryChunk {
            file,
            offset: range.start + offset,
            len: (end - offset) as usize,
            next_cursor,
        })
    }
}

enum Response {
    Value(Value),
    Raw(Vec<u8>),
}

enum PreparedResume {
    Inline(Vec<u8>),
    Paged(Vec<u8>),
}

enum PreparedHistory {
    Inline(Vec<u8>),
    Paged(SavedHistory),
}

fn frame_reply(id: &Value, result_bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    const PREFIX: &[u8] = br#"{"jsonrpc":"2.0","id":"#;
    const MID: &[u8] = br#","result":"#;
    let id_bytes = serde_json::to_vec(id)?;
    let total = PREFIX.len() + id_bytes.len() + MID.len() + result_bytes.len() + 1;
    if total > MAX_MESSAGE {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(PREFIX);
    out.extend_from_slice(&id_bytes);
    out.extend_from_slice(MID);
    out.extend_from_slice(result_bytes);
    out.push(b'}');
    Ok(Some(out))
}

fn encode_page_reply(id: &Value, bytes: &[u8], next_cursor: Option<String>) -> Result<Vec<u8>> {
    let page = ResumePage {
        base64: STANDARD.encode(bytes),
        next_cursor,
    };
    let result_bytes = serde_json::to_vec(&page)?;
    frame_reply(id, &result_bytes)?.context("encoded page exceeds MAX_MESSAGE")
}

fn encode_push(sequence: i64, raw_event: &str) -> Vec<u8> {
    const PREFIX: &[u8] =
        br#"{"jsonrpc":"2.0","method":"events.push","params":{"record":{"sequence":""#;
    const MID: &[u8] = br#"","event":"#;
    const SUFFIX: &[u8] = b"}}}";
    let seq = sequence.to_string();
    let mut push =
        Vec::with_capacity(PREFIX.len() + seq.len() + MID.len() + raw_event.len() + SUFFIX.len());
    push.extend_from_slice(PREFIX);
    push.extend_from_slice(seq.as_bytes());
    push.extend_from_slice(MID);
    push.extend_from_slice(raw_event.as_bytes());
    push.extend_from_slice(SUFFIX);
    push
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> std::result::Result<T, Fault> {
    match task::spawn_blocking(work).await {
        Ok(result) => internal(result),
        Err(error) => internal(Err(anyhow::anyhow!(error))),
    }
}

async fn unbind_desktop_locked(
    state: &Rc<RefCell<State>>,
    client_id: &str,
    connection_id: u64,
) -> Result<()> {
    let went_zero = state
        .borrow_mut()
        .unbind_last_connection(client_id, connection_id);
    if went_zero {
        let db_path = state.borrow().store.path().to_owned();
        let offline_client = client_id.to_owned();
        let latest = task::spawn_blocking(move || {
            crate::db::set_presence_at(&db_path, &offline_client, None, false)
        })
        .await??;
        state.borrow().changes.send_replace(latest);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params<T> {
    input: T,
}
#[derive(Clone, Debug, Serialize)]
pub struct Fault {
    #[serde(skip)]
    pub subject: Option<String>,
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}
impl Fault {
    pub fn at(mut self, id: &str) -> Self {
        self.subject = Some(id.to_owned());
        self
    }
    pub fn invalid(message: String) -> Self {
        Self {
            subject: None,
            code: -32602,
            message,
            data: None,
        }
    }
    pub fn missing(id: &str) -> Self {
        Self {
            subject: None,
            code: -32004,
            message: format!("Template deleted ({id})"),
            data: None,
        }
    }
}
impl From<(i32, &str)> for Fault {
    fn from((code, message): (i32, &str)) -> Self {
        Self {
            subject: None,
            code,
            message: message.into(),
            data: None,
        }
    }
}
impl From<anyhow::Error> for Fault {
    fn from(e: anyhow::Error) -> Self {
        Self {
            subject: None,
            code: -32603,
            message: format!("{e:#}"),
            data: None,
        }
    }
}
impl From<rusqlite::Error> for Fault {
    fn from(e: rusqlite::Error) -> Self {
        anyhow::Error::from(e).into()
    }
}
fn params<T: DeserializeOwned>(req: &Value) -> std::result::Result<T, Fault> {
    serde_json::from_value::<Params<T>>(req["params"].clone())
        .map(|p| p.input)
        .map_err(|_| (-32602, "Invalid parameters").into())
}
fn error(id: &Value, fault: impl Into<Fault>) -> Value {
    let fault = fault.into();
    json!({"jsonrpc":"2.0","id":id,"error":fault})
}
fn reply(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
fn internal<T>(result: Result<T>) -> std::result::Result<T, Fault> {
    result.map_err(|e| {
        eprintln!("control request: {e:#}");
        (-32603, "Internal error").into()
    })
}

impl Client {
    fn new(id: u64, state: Rc<RefCell<State>>) -> Self {
        Self {
            id,
            state,
            hello: None,
            version_read: false,
            live: None,
            subscription_changed: false,
            download: None,
            histories: HistoryDownloads::default(),
            boards: HistoryDownloads::default(),
            generation: 0,
            link: None,
        }
    }

    async fn run(&mut self, stream: UnixStream) -> Result<()> {
        let (mut reader, mut writer) = stream.into_split();
        let (tx, mut incoming) = mpsc::channel(1);
        let reader_task = task::spawn_local(async move {
            while let Ok(frame) = protocol::read(&mut reader).await {
                if tx.send(frame).await.is_err() {
                    break;
                }
            }
        });
        struct Reader(task::JoinHandle<()>);
        impl Drop for Reader {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let _reader = Reader(reader_task);
        let connection_id = self.id;
        let state = self.state.clone();
        let (submit, mut requests) =
            mpsc::channel::<(Vec<u8>, tokio::sync::OwnedSemaphorePermit)>(64);
        let (replies, mut responses) = mpsc::channel(1);
        let budget = std::sync::Arc::new(tokio::sync::Semaphore::new(2 * MAX_MESSAGE));
        let (link, mut attached) = mpsc::unbounded_channel();
        self.link = Some(link);
        let execute = async {
            while let Some((bytes, _permit)) = requests.recv().await {
                if let Some(response) = self.request(bytes).await? {
                    let subscription =
                        std::mem::take(&mut self.subscription_changed).then_some(self.live);
                    replies.send((response, subscription)).await?;
                }
            }
            Ok::<(), anyhow::Error>(())
        };
        let transport = async {
            let mut changes = state.borrow().changes.subscribe();
            let mut live = None;
            let mut wire = Wire::default();
            let (up, mut relayed) = mpsc::unbounded_channel();
            let mut channels = relay::Channels::new(up);
            loop {
                if wire.credit_due() {
                    wire.return_credit(&mut writer).await?;
                }
                channels.return_credit();
                channels.flush_control(&mut writer).await?;
                let relay_ready = channels.has_data() && !wire.can_write();
                let relay_deadline = channels.deadline();
                if wire.idle()
                    && let Some(n) = live
                    && n < *changes.borrow_and_update()
                {
                    let raw = state
                        .borrow()
                        .store
                        .raw_record(n + 1)?
                        .context("live cursor expired")?;
                    wire.enqueue(encode_push(n + 1, &raw))?;
                    live = Some(n + 1);
                }
                tokio::select! {
                    frame=incoming.recv()=>{
                        let Some(frame)=frame else {return Ok(());};
                        match frame {
                            frame @ (protocol::Frame::Rpc{..} | protocol::Frame::Credit{channel:0,..}) => {
                                if let Some(bytes) = wire.accept(frame)? {
                                    let permit = budget.clone().try_acquire_many_owned(bytes.len() as u32)?;
                                    submit.try_send((bytes,permit)).map_err(|_| anyhow::anyhow!("too many outstanding requests"))?;
                                }
                            }
                            frame => channels.incoming(frame)?,
                        }
                    }
                    Some(relay)=attached.recv()=>match relay {
                        relay::Relay::Attach(stream)=>channels.attach(stream)?,
                        relay::Relay::Release(reason)=>channels.release_all(reason),
                        relay::Relay::ControlUpgrading(notice)=>if live.is_some() {wire.enqueue(notice)?},
                    },
                    Some(event)=relayed.recv()=>channels.up(event),
                    _=std::future::ready(()),if relay_ready=>channels.send_data(&mut writer).await?,
                    _=async{if let Some(deadline)=relay_deadline{time::sleep_until(deadline).await;}},if relay_deadline.is_some()=>{},
                    response=responses.recv()=>{
                        let Some((bytes,subscription)) = response else { return Ok(()); };
                        wire.enqueue(bytes)?;
                        if let Some(cursor) = subscription {
                            live = cursor;
                            if live.is_some() {
                                state.borrow_mut().subscribed_connections.insert(connection_id);
                            } else {
                                state.borrow_mut().subscribed_connections.remove(&connection_id);
                            }
                        }
                    }
                    _=std::future::ready(()),if wire.can_write()=>wire.send_fragment(&mut writer).await?,
                    _=changes.changed()=>{},
                    _=async{if let Some(deadline)=wire.credit_deadline{time::sleep_until(deadline).await;}},if wire.credit_deadline.is_some()=>{},
                }
            }
        };
        tokio::select! { result = execute => result, result = transport => result }
    }

    async fn request(&mut self, bytes: Vec<u8>) -> Result<Option<Vec<u8>>> {
        let parsed = if bytes.len() > BLOCKING_THRESHOLD {
            task::spawn_blocking(move || serde_json::from_slice::<Value>(&bytes)).await?
        } else {
            serde_json::from_slice::<Value>(&bytes)
        };
        let Ok(request) = parsed else {
            return Ok(Some(serde_json::to_vec(&error(
                &Value::Null,
                (-32700, "Parse error"),
            ))?));
        };
        if let Value::Array(requests) = request {
            if requests.is_empty() {
                return Ok(Some(serde_json::to_vec(&error(
                    &Value::Null,
                    (-32600, "Invalid request"),
                ))?));
            }
            let mut responses = Vec::new();
            for request in requests {
                if let Some(response) = self.request_one(&request).await {
                    responses.push(response);
                }
            }
            if responses.is_empty() {
                return Ok(None);
            }
            let mut out = Vec::new();
            out.push(b'[');
            for (index, response) in responses.into_iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                match response {
                    Response::Value(value) => serde_json::to_writer(&mut out, &value)?,
                    Response::Raw(raw) => out.extend_from_slice(&raw),
                }
            }
            out.push(b']');
            return Ok(Some(out));
        }
        match self.request_one(&request).await {
            Some(Response::Value(value)) => Ok(Some(serde_json::to_vec(&value)?)),
            Some(Response::Raw(raw)) => Ok(Some(raw)),
            None => Ok(None),
        }
    }

    #[cfg(feature = "test-support")]
    async fn test_presence_gate(&self, req: &Value) -> std::result::Result<(), Fault> {
        let input: Value = params(req)?;
        let action = input["action"]
            .as_str()
            .ok_or((-32602, "Missing test presence gate action"))?;
        let gate = self.state.borrow().test_presence_gate.clone();
        match action {
            "arm" => gate.arm(),
            "wait_entered" => gate.wait_for(&gate.entered, &gate.entered_notify).await,
            "wait_unbind" => {
                gate.wait_for(&gate.unbind_acquired, &gate.unbind_notify)
                    .await
            }
            "release" => gate.release(),
            "wait_handshake" => {
                gate.wait_for(&gate.handshake_done, &gate.handshake_notify)
                    .await
            }
            _ => return Err((-32602, "Unknown test presence gate action").into()),
        }
        Ok(())
    }

    async fn request_one(&mut self, req: &Value) -> Option<Response> {
        let id = &req["id"];
        let Some(method) = req["method"].as_str() else {
            return Some(Response::Value(error(
                &Value::Null,
                (-32600, "Invalid request"),
            )));
        };
        if req["jsonrpc"] != "2.0" || !(id.is_null() || id.is_string() || id.is_number()) {
            return Some(Response::Value(error(
                &Value::Null,
                (-32600, "Invalid request"),
            )));
        }
        req.get("id")?;
        #[cfg(feature = "test-support")]
        if method == "test.presenceGate" {
            return Some(match self.test_presence_gate(req).await {
                Ok(()) => Response::Value(reply(id, Value::Null)),
                Err(fault) => Response::Value(error(id, fault)),
            });
        }
        if method == "client.hello" {
            return Some(match self.client_hello(req).await {
                Ok(response) => response,
                Err(fault) => Response::Value(error(id, fault)),
            });
        }
        if self.hello.is_some()
            && let Some(result) = match method {
                "control.info" => Some(self.control_info(req).await),
                "events.resume" => Some(self.events_resume(req).await),
                "events.resumePage" => Some(self.events_resume_page(req).await),
                "conversation.read" => Some(self.conversation_read(req).await),
                "conversation.readChunk" => Some(self.histories.read_chunk(req).await),
                "board.read" => Some(self.board_read(req).await),
                "board.readChunk" => Some(self.boards.read_chunk(req).await),
                _ => None,
            }
        {
            return Some(match result {
                Ok(response) => response,
                Err(fault) => Response::Value(error(id, fault)),
            });
        }
        let result = if self.hello.is_some() && sessions::handles(method) {
            match params::<Value>(req) {
                Ok(input) => sessions::request(&self.state, method, input).await,
                Err(e) => Err(e),
            }
        } else if self.hello.is_some() && skills::handles(method) {
            skills::request(&self.state, method, req).await
        } else if self.hello.is_some() && method.starts_with("machine.") {
            self.machine_request(method, req).await
        } else if let Some(hello) = &self.hello
            && import::handles(method)
        {
            let client = hello.client_id.clone();
            import::request(&self.state, &client, method, req).await
        } else if self.hello.is_some() && matches!(method, "project.create" | "project.update") {
            match sessions::probe_project_change(&self.state, method, req).await {
                Ok(()) if method == "project.create" => repo_config::create(&self.state, req).await,
                Ok(()) => self.dispatch(method, req).await,
                Err(fault) => Err(fault),
            }
        } else {
            self.dispatch(method, req).await
        };
        if let Ok(data) = &result {
            let project = match method {
                "project.updateIntegrationBranch" | "projectBoard.undo" => {
                    data["projectId"].as_str()
                }
                "project.update" => data["id"].as_str(),
                _ => None,
            };
            if let Some(id) = project {
                project_metrics::config_changed(&self.state, id);
            }
        }
        let response = match result {
            Ok(data) => reply(id, data),
            Err(fault) => error(id, fault),
        };
        Some(Response::Value(response))
    }

    async fn client_hello(&mut self, req: &Value) -> std::result::Result<Response, Fault> {
        if self.hello.is_some() {
            return Err((-32000, "Client is already bound").into());
        }
        let hello: ClientHello = params(req)?;
        if hello.client_id.is_empty() {
            return Err((-32602, "Empty clientId").into());
        }
        let client_id = hello.client_id.clone();
        let connection_id = self.id;
        let is_desktop = internal(self.state.borrow().store.has_desktop(&client_id))?;
        self.state
            .borrow_mut()
            .bind_connection(&client_id, connection_id);
        self.hello = Some(hello);
        if is_desktop {
            let hc = self
                .hello
                .as_ref()
                .and_then(|hello| hello.hc_machine_id.clone());
            let state = Rc::clone(&self.state);
            let lock = state.borrow().presence_operations.clone();
            #[cfg(feature = "test-support")]
            let test_presence_gate = state.borrow().test_presence_gate.clone();
            let write_client = client_id.clone();
            let result = task::spawn_local(async move {
                #[cfg(feature = "test-support")]
                test_presence_gate.before_presence_lock().await;
                let result = async {
                    let _guard = lock.lock().await;
                    if !state.borrow().is_bound(&write_client, connection_id) {
                        return Ok(());
                    }
                    let db_path = state.borrow().store.path().to_owned();
                    let presence_client = write_client.clone();
                    let outcome = blocking(move || {
                        crate::db::set_presence_at(&db_path, &presence_client, hc.as_deref(), true)
                    })
                    .await;
                    match outcome {
                        Ok(latest) => {
                            state.borrow().changes.send_replace(latest);
                            Ok(())
                        }
                        Err(fault) => {
                            let _ =
                                unbind_desktop_locked(&state, &write_client, connection_id).await;
                            Err(fault)
                        }
                    }
                }
                .await;
                #[cfg(feature = "test-support")]
                test_presence_gate.notify_handshake_done();
                result
            })
            .await;
            match result {
                Ok(Ok(())) => {}
                Ok(Err(fault)) => {
                    self.hello = None;
                    return Err(fault);
                }
                Err(error) => {
                    self.hello = None;
                    let lock = self.state.borrow().presence_operations.clone();
                    let _guard = lock.lock().await;
                    let _ = unbind_desktop_locked(&self.state, &client_id, connection_id).await;
                    return Err(Fault::from(anyhow::anyhow!(error)));
                }
            }
        } else {
            let state = self.state.borrow();
            state.changes.send_replace(internal(state.store.latest())?);
        }
        Ok(Response::Value(reply(&req["id"], Value::Null)))
    }

    async fn control_info(&mut self, req: &Value) -> std::result::Result<Response, Fault> {
        let _: Empty = params(req)?;
        if !self.version_read {
            self.open_relays().await?;
            self.version_read = true;
        }
        let state = self.state.borrow();
        let mut result = info(
            &state.config,
            state.control_machine.clone(),
            state.control_core_name.as_deref(),
        );
        result.connected_other_clients = self
            .hello
            .as_ref()
            .map(|hello| state.other_desktops(&hello.client_id).count() as u32);
        Ok(Response::Value(reply(&req["id"], json!(result))))
    }

    async fn events_resume(&mut self, req: &Value) -> std::result::Result<Response, Fault> {
        if !self.version_read {
            return Err((-32000, "Call control.info first").into());
        }
        let input: Resume = params(req)?;
        let last = match input.last_sequence {
            Some(seq) => {
                let s = seq.0;
                if s.is_empty()
                    || !s.bytes().all(|b| b.is_ascii_digit())
                    || (s.len() > 1 && s.starts_with('0'))
                {
                    return Err((-32602, "Invalid sequence").into());
                }
                s.parse::<i64>().ok()
            }
            None => None,
        };
        let mut attempts = 0u8;
        let (high, prepared) = loop {
            let (epoch, imports_epoch, imports, problem, control, catalog, db_path) = {
                let mut state = self.state.borrow_mut();
                let problem = match state.read_config() {
                    Ok(()) => state.accepted.links_problem.clone(),
                    Err(error) => {
                        eprintln!("Cannot read configuration {}", error.message);
                        crate::config::import_links_problem(&state.config)
                    }
                };
                (
                    state.config_epoch,
                    state.skill_imports.epoch(),
                    state.skill_imports.snapshot(),
                    problem,
                    state.control_machine.clone(),
                    state.accepted.clone(),
                    state.store.path().to_owned(),
                )
            };
            let req_id = req["id"].clone();
            let sent = control.clone();
            let (high, prepared) = blocking(move || {
                let (high, raw) = crate::db::resume_raw_at(&db_path, last, problem, sent)?;
                let bytes = raw.serialize(Some(catalog), imports)?;
                let prepared = match frame_reply(&req_id, &bytes)? {
                    Some(framed) => PreparedResume::Inline(framed),
                    None => PreparedResume::Paged(bytes),
                };
                Ok((high, prepared))
            })
            .await?;
            let state = self.state.borrow();
            if state.config_epoch == epoch
                && state.skill_imports.epoch() == imports_epoch
                && state.control_machine == control
            {
                break (high, prepared);
            }
            drop(state);
            attempts += 1;
            if attempts >= 8 {
                return Err((-32603, "Internal error").into());
            }
        };
        self.download = None;
        self.subscription_changed = true;
        match prepared {
            PreparedResume::Inline(framed) => {
                self.live = Some(high);
                Ok(Response::Raw(framed))
            }
            PreparedResume::Paged(bytes) => {
                self.live = None;
                self.generation += 1;
                let prefix = format!("{}-{}-", self.id, self.generation);
                let cursor = format!("{prefix}0");
                self.download = Some((
                    Download {
                        prefix,
                        bytes: Arc::new(bytes),
                    },
                    high,
                ));
                let result = serde_json::to_value(ResumeDownload::Paged {
                    latest: Sequence(high.to_string()),
                    cursor,
                })
                .expect("resume download is serializable");
                Ok(Response::Value(reply(&req["id"], result)))
            }
        }
    }

    async fn events_resume_page(&mut self, req: &Value) -> std::result::Result<Response, Fault> {
        let input: ResumeCursor = params(req)?;
        let (chunk, watermark) = {
            let (download, watermark) = self
                .download
                .as_ref()
                .ok_or((-32602, "Invalid download cursor"))?;
            (download.chunk_spec(&input.cursor)?, *watermark)
        };
        let finished = chunk.next_cursor.is_none();
        let req_id = req["id"].clone();
        let framed = blocking(move || {
            encode_page_reply(
                &req_id,
                &chunk.bytes[chunk.offset..chunk.end],
                chunk.next_cursor,
            )
        })
        .await?;
        if finished && self.live.is_none() {
            self.subscription_changed = true;
            self.live = Some(watermark);
        }
        Ok(Response::Raw(framed))
    }

    async fn conversation_read(&mut self, req: &Value) -> std::result::Result<Response, Fault> {
        let input: ConversationRead = params(req)?;
        let session = input.session_id.0.clone();
        let db_path = self.state.borrow().store.path().to_owned();
        let client_id = self.id;
        let req_id = req["id"].clone();
        let plan = self.histories.write_plan();
        let prepared =
            task::spawn_blocking(move || -> std::result::Result<PreparedHistory, Fault> {
                let mut db = crate::db::open_readonly(&db_path)?;
                let tx = db.transaction()?;
                let raw = sessions::read_history_from(&tx, input)?;
                tx.commit()?;
                let history = raw.serialize()?;
                if let Some(framed) = frame_reply(&req_id, &history.bytes)? {
                    return Ok(PreparedHistory::Inline(framed));
                }
                let key = serde_json::to_string(&(
                    client_id,
                    session,
                    history.first_id,
                    history.last_id,
                    history.next_cursor,
                ))
                .map_err(anyhow::Error::from)?;
                let saved = plan.save(key, &history.bytes)?;
                Ok(PreparedHistory::Paged(saved))
            })
            .await
            .map_err(|error| Fault::from(anyhow::anyhow!(error)))??;
        self.histories.finish(req, prepared, |cursor| {
            ConversationReadResult::Download(ConversationDownload::Paged { cursor })
        })
    }

    async fn dispatch(&mut self, method: &str, req: &Value) -> std::result::Result<Value, Fault> {
        let hello = self
            .hello
            .as_ref()
            .ok_or((-32000, "Call client.hello first"))?;
        match method {
            "board.linkItem" => sessions::board_items::link(&self.state, params(req)?),
            "board.unlinkItem" => sessions::board_items::unlink(&self.state, params(req)?),
            "control.announceUpgrade" => {
                if !self.version_read {
                    return Err((-32000, "Call control.info first").into());
                }
                let input: AnnounceUpgrade = params(req)?;
                let target = semver::Version::parse(&input.target_version)
                    .map_err(|_| (-32602, "Invalid target version"))?;
                let current =
                    semver::Version::parse(env!("CARGO_PKG_VERSION")).expect("package version");
                if !target.cmp_precedence(&current).is_gt() {
                    return Err((
                        -32602,
                        "Upgrade target must be newer than the control plane",
                    )
                        .into());
                }
                let notice = serde_json::to_vec(&json!({
                    "jsonrpc": "2.0", "method": "control.upgrading", "params": input
                }))
                .map_err(anyhow::Error::from)?;
                for link in self.state.borrow().other_desktops(&hello.client_id) {
                    let _ = link.send(relay::Relay::ControlUpgrading(notice.clone()));
                }
                Ok(Value::Null)
            }
            "project.decideCommandApproval" => repo_config::decide(&self.state, params(req)?).await,
            "project.reloadRepoConfig" => repo_config::reload(&self.state, params(req)?).await,
            "project.repoConfigStatus" => {
                repo_config::status::request(&self.state, params(req)?).await
            }
            "project.attachRepoConfig" => {
                repo_config::attach_existing(&self.state, params(req)?).await
            }
            "project.detachRepoConfig" => repo_config::detach(&self.state, params(req)?).await,
            "project.initRepoConfig" => repo_config::init(&self.state, params(req)?).await,
            "project.resolveRepoRole" => repo_config::resolve_role(&self.state, params(req)?).await,
            "projectBoard.get" => {
                let input: troupe_contract::project_board::ProjectBoardGet = params(req)?;
                if !input.observe_only {
                    let mut state = self.state.borrow_mut();
                    state.read_config()?;
                    state.accepted.require_open_project(&input.project_id.0)?;
                }
                let result = project_board::request(&self.state, method, req).await?;
                if !input.observe_only {
                    project_metrics::open(&self.state, self.id, input.project_id)?;
                }
                Ok(result)
            }
            "projectBoard.refresh" => {
                let input: troupe_contract::project_board::ProjectBoardRefresh = params(req)?;
                self.state
                    .borrow()
                    .accepted
                    .require_open_project(&input.project_id.0)?;
                project_metrics::hosting::schedule(
                    &self.state,
                    input.project_id,
                    project_metrics::hosting::Refresh::Manual,
                );
                Ok(Value::Null)
            }
            "projectBoard.close" => {
                let input: troupe_contract::project_board::ProjectBoardClose = params(req)?;
                self.state
                    .borrow_mut()
                    .project_metrics
                    .close(self.id, &input.project_id);
                Ok(Value::Null)
            }
            "project.updateIntegrationBranch"
            | "project.updateTeam"
            | "projectBoard.upsertWidget"
            | "projectBoard.exportTemplate"
            | "projectBoard.importTemplate"
            | "projectBoard.deleteWidget"
            | "projectBoard.setLayout"
            | "projectBoard.setPinned"
            | "projectBoard.undo" => project_board::request(&self.state, method, req).await,
            "projectBoard.decideApproval" => {
                let input: troupe_contract::project_board::DecideApproval = params(req)?;
                if input.approve {
                    self.state
                        .borrow()
                        .accepted
                        .require_open_project(&input.project_id.0)?;
                }
                let board = project_board::request(&self.state, method, req).await?;
                if input.approve {
                    custom_metrics::manual(&self.state, input.project_id, &input.widget_id)?;
                }
                Ok(board)
            }
            "projectBoard.refreshWidget" => {
                let input: troupe_contract::project_board::RefreshWidget = params(req)?;
                custom_metrics::manual(&self.state, input.project_id, &input.widget_id)?;
                Ok(Value::Null)
            }
            "client.keypress" => {
                use troupe_contract::params::{InputTarget, Keypress};
                let input: Keypress = params(req)?;
                let target = match input.target {
                    InputTarget::Manager { session_id } => {
                        internal(
                            self.state
                                .borrow()
                                .store
                                .db
                                .execute(
                                    "INSERT OR REPLACE INTO manager_keys SELECT id,CAST(unixepoch('subsec')*1000 AS INTEGER) FROM runtime_entities WHERE kind='session' AND id=?",
                                    [&session_id.0],
                                )
                                .map_err(anyhow::Error::from),
                        )?;
                        session_id.0
                    }
                    InputTarget::Pane { pane_id } => {
                        self.state.borrow().store.db.execute("UPDATE pane_launches SET touched_ms=CAST(unixepoch('subsec')*1000 AS INTEGER) WHERE pane=?", [&pane_id.0])?;
                        pane_id.0
                    }
                };
                self.state
                    .borrow_mut()
                    .keypresses
                    .insert((self.id, target), input.at);
                Ok(Value::Null)
            }
            _ if let Some((group, op)) = method.split_once('.')
                && let Some(kind) = Kind::named(group) =>
            {
                let args: Value = params(req)?;
                if matches!(kind, Kind::Project | Kind::Manager | Kind::Team)
                    && matches!(op, "create" | "update")
                    && let Some(value) = repo_config::change(&self.state, kind, op, &args).await?
                {
                    return Ok(value);
                }
                let mut state = self.state.borrow_mut();
                let issue = state.read_config().err();
                if matches!(op, "get" | "list" | "resolveRole")
                    && let Some(issue) = issue.as_ref()
                    && (issue.subject.is_none()
                        || issue
                            .subject
                            .as_deref()
                            .and_then(|id| id.split_once(':'))
                            .is_some_and(|(prefix, _)| prefix == kind.prefix())
                        || op == "resolveRole")
                {
                    if issue.code == 1001 {
                        return Err(issue.clone());
                    }
                    return Err(Fault::invalid(issue.message.clone()));
                }
                let mut catalog = if issue.is_some() && matches!(op, "create" | "update" | "delete")
                {
                    Catalog::read(&state.config)?
                } else {
                    state.accepted.clone()
                };
                sessions::check_profile_edit(&state, &catalog, kind, op, &args)?;
                let mut result = catalog.run(kind, op, &args)?;
                if kind == Kind::Plugin
                    && matches!(op, "create" | "update")
                    && let Ok(missing) = missing_plugin_machines(&result, &state.store)
                    && !missing.is_empty()
                {
                    result["missingMachines"] = json!(missing);
                }
                if matches!(op, "create" | "update" | "delete") {
                    state.publish_config(catalog)?;
                    if kind == Kind::Project
                        && let Some(id) = result["id"].as_str()
                    {
                        result = json!(state.accepted.project(id)?);
                    }
                }
                Ok(result)
            }
            _ => Err((-32601, "Method not implemented").into()),
        }
    }

    async fn open_relays(&mut self) -> std::result::Result<(), Fault> {
        let (Some(hello), Some(link)) = (&self.hello, &self.link) else {
            return Ok(());
        };
        let client_id = hello.client_id.clone();
        let (is_desktop, db_path) = {
            let mut state = self.state.borrow_mut();
            state.invalidate_registration_attempt(&client_id);
            let links = state.relay_links.entry(client_id.clone()).or_default();
            for (_, old) in links.iter() {
                let _ = old.send(relay::Relay::Release(relay::REPLACED));
            }
            links.push((self.id, link.clone()));
            (
                internal(state.store.has_desktop(&client_id))?,
                state.store.path().to_owned(),
            )
        };
        if !is_desktop {
            return Ok(());
        }
        let lookup_client = client_id.clone();
        let relay_info =
            blocking(move || crate::db::desktop_relay_info_at(&db_path, &lookup_client)).await?;
        let mut state = self.state.borrow_mut();
        if let Some((machine, route)) = relay_info.route {
            state
                .last_machine_success
                .insert(machine, time::Instant::now());
            relay::reconnect(route);
        }
        if let Some(known_id) = relay_info.probing_id
            && state.desktop_probes.insert(known_id.clone())
        {
            task::spawn_local(machines::finish_registration(
                self.state.clone(),
                client_id,
                known_id,
            ));
        }
        Ok(())
    }

    async fn unbind(&mut self) -> Result<()> {
        let Some(hello) = self.hello.take() else {
            return Ok(());
        };
        let (reconnect, is_desktop, db_path) = {
            let mut state = self.state.borrow_mut();
            state.subscribed_connections.remove(&self.id);
            state.project_metrics.disconnect(self.id);
            state
                .keypresses
                .retain(|(connection, _), _| *connection != self.id);
            let mut reconnect = false;
            if let Some(links) = state.relay_links.get_mut(&hello.client_id) {
                let newest = links.last().is_some_and(|(id, _)| *id == self.id);
                links.retain(|(id, _)| *id != self.id);
                if links.is_empty() {
                    state.relay_links.remove(&hello.client_id);
                } else if newest {
                    reconnect = true;
                }
                if newest {
                    state.invalidate_registration_attempt(&hello.client_id);
                }
            }
            (
                reconnect,
                state.store.has_desktop(&hello.client_id)?,
                state.store.path().to_owned(),
            )
        };
        if reconnect && is_desktop {
            let lookup_path = db_path.clone();
            let lookup_client = hello.client_id.clone();
            if let Some((_, route)) = task::spawn_blocking(move || {
                crate::db::desktop_relay_info_at(&lookup_path, &lookup_client)
            })
            .await??
            .route
            {
                relay::reconnect(route);
            }
        }
        if is_desktop {
            let lock = self.state.borrow().presence_operations.clone();
            let _guard = lock.lock().await;
            #[cfg(feature = "test-support")]
            self.state
                .borrow()
                .test_presence_gate
                .notify_unbind_acquired();
            unbind_desktop_locked(&self.state, &hello.client_id, self.id).await?;
        } else {
            self.state
                .borrow_mut()
                .unbind_last_connection(&hello.client_id, self.id);
        }
        Ok(())
    }
}

#[cfg(test)]
fn test_state(dir: &Path) -> Result<Rc<RefCell<State>>> {
    test_state_with_store(dir, Store::open_test_in_memory()?)
}

#[cfg(test)]
fn test_state_on_disk(dir: &Path) -> Result<Rc<RefCell<State>>> {
    test_state_with_store(dir, Store::open(dir)?)
}

#[cfg(test)]
fn test_state_with_store(dir: &Path, store: Store) -> Result<Rc<RefCell<State>>> {
    let (changes, _) = watch::channel(store.latest()?);
    let config = dir.join("config");
    Ok(Rc::new(RefCell::new(State {
        project_metrics: Default::default(),
        custom_flights: Default::default(),
        last_machine_success: HashMap::new(),
        machine_health_epochs: HashMap::new(),
        inventory_lock: Default::default(),
        role_launches: Default::default(),
        status_watches: Default::default(),
        keypresses: Default::default(),
        machine_operations: Default::default(),
        presence_operations: Default::default(),
        delivery_checks: Default::default(),
        store,
        accepted: Catalog::empty(&config),
        config,
        installed_defaults: Vec::new(),
        suggestion_cache: Default::default(),
        effective_skill_cache: Default::default(),
        file_suggestion_cache: Default::default(),
        session_operations: Default::default(),
        rewinds: Default::default(),
        attachment_operations: Default::default(),
        model_operations: Default::default(),
        agy_sync: Default::default(),
        trust_operations: Default::default(),
        plugin_cleanup: Default::default(),
        config_epoch: 0,
        links_problem_pushed: None,
        changes,
        bindings: HashMap::new(),
        subscribed_connections: HashSet::new(),
        relay_links: HashMap::new(),
        desktop_probes: Default::default(),
        registering_desktop: None,
        data: dir.to_owned(),
        skill_sync: Default::default(),
        skill_imports: Default::default(),
        control_machine: None,
        control_core_name: None,
        #[cfg(feature = "test-support")]
        test_presence_gate: Rc::new(TestPresenceGate::default()),
    })))
}
