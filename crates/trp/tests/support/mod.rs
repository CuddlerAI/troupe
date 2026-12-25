use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

pub struct Process(Child);
impl Process {
    pub fn spawn(command: &mut Command) -> std::io::Result<Self> {
        command.spawn().map(Self)
    }

    #[allow(dead_code)]
    pub fn id(&self) -> u32 {
        self.0.id()
    }

    #[allow(dead_code)]
    pub fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.0.try_wait()
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn command(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_trp"));
    cmd.env("TROUPE_DATA_DIR", root)
        .env("TROUPE_CONFIG_DIR", root.join("config"))
        .env_remove("TROUPE_HC_SESSION")
        .env("HC_SOCKET", root.join("no-hc.sock"))
        .arg("control");
    cmd
}

#[allow(dead_code)]
pub fn start(root: &Path) -> Process {
    start_command(root, &mut command(root))
}

pub fn start_command(root: &Path, command: &mut Command) -> Process {
    start_command_within(root, command, Duration::from_secs(4))
}

pub fn start_command_within(root: &Path, command: &mut Command, limit: Duration) -> Process {
    assert!(
        command
            .get_envs()
            .any(|(key, value)| key == "HC_SOCKET" && value.is_some_and(|v| !v.is_empty())),
        "Set HC_SOCKET explicitly for control plane tests to avoid connecting to the user's troupe session:\
         Use support::command(root) for tests without hc (points to missing no-hc.sock in test directory) \
         or HcSession::command(..) for hc tests, or set .env(\"HC_SOCKET\", ..)"
    );
    let proc = Process::spawn(command).unwrap();
    wait_for_control(root, limit);
    proc
}

pub fn wait_for_control(root: &Path, limit: Duration) {
    let start = Instant::now();
    loop {
        if std::os::unix::net::UnixStream::connect(root.join("control.sock")).is_ok() {
            return;
        }
        assert!(start.elapsed() < limit, "control did not listen");
        #[allow(clippy::disallowed_methods)]
        thread::sleep(Duration::from_millis(10));
    }
}

pub const RPC_TIMEOUT: Duration = Duration::from_secs(5);
const EXPLORER_MULTI_HOP_TIMEOUT: Duration = Duration::from_secs(20);
pub const MANAGER_LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);
const PANE_MOVE_TIMEOUT: Duration = Duration::from_secs(120);

#[allow(dead_code)]
pub const OVERSIZED_REPLY_TIMEOUT: Duration = MANAGER_LAUNCH_TIMEOUT;

pub fn reply_timeout(method: &str) -> Duration {
    match method {
        "session.create"
        | "session.relaunch"
        | "session.resume"
        | "conversation.editAndResend"
        | "plugin.delete"
        | "project.delete"
        | "plugin.closeLogin"
        | "machine.check"
        | "machine.syncSkills"
        | "session.archive"
        | "session.delete"
        | "plugin.login"
        | "plugin.check"
        | "machine.create"
        | "machine.install"
        | "machine.update"
        | "machine.delete"
        | "skillPack.preview"
        | "skillPack.previewUpdate"
        | "skillPack.checkUpdates"
        | "skills.effective"
        | "skillConflict.inspect"
        | "skillConflict.resolve"
        | "skillConflict.restoreBackup"
        | "skillPack.create"
        | "skillPack.update"
        | "skillPack.pin"
        | "pane.create"
        | "pane.relaunch"
        | "pane.nextLevel"
        | "pane.resume"
        | "pane.resumeAutomatic"
        | "machine.checkHosting"
        | "project.checkHosting" => MANAGER_LAUNCH_TIMEOUT,
        "pane.move" | "cliProfile.switch" => PANE_MOVE_TIMEOUT,
        "explorer.readFile" | "explorer.resolvePath" => EXPLORER_MULTI_HOP_TIMEOUT,
        _ => RPC_TIMEOUT,
    }
}

pub struct RpcTracker {
    next_id: u64,
    pending: RefCell<HashMap<u64, String>>,
}

impl RpcTracker {
    pub fn new() -> Self {
        Self {
            next_id: 0,
            pending: RefCell::new(HashMap::new()),
        }
    }

    #[allow(dead_code)]
    pub fn next_id(&self) -> u64 {
        self.next_id
    }

    pub fn allocate(&mut self, method: &str) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.pending.borrow_mut().insert(id, method.to_owned());
        id
    }

    pub fn validate(&self, message: &Value) {
        if let Some(id) = message.get("id").and_then(Value::as_u64)
            && let Some(method) = self.pending.borrow_mut().remove(&id)
        {
            assert_contract_result(&method, message);
        }
    }
}

pub struct Client {
    data_dir: PathBuf,
    _process: Process,
    input: Arc<Mutex<ChildStdin>>,
    replies: mpsc::Receiver<Value>,
    tracker: RpcTracker,
}

fn frame(kind: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![1, kind, flags, 0, 0, 0, 0, 0];
    frame.extend((payload.len() as u32).to_be_bytes());
    frame.extend(payload);
    frame
}

#[allow(dead_code)]
pub fn assert_contract_result(method: &str, reply: &Value) {
    #[cfg(feature = "test-support")]
    if method == "test.presenceGate" {
        return;
    }
    if let Some(result) = reply.get("result")
        && let Err(error) = troupe_contract::openrpc::validate_result(method, result)
    {
        panic!("RPC response contract violation ({method}): {error}\nActual response: {result}");
    }
}

impl Client {
    pub fn connect(root: &Path) -> Self {
        let mut proc = command(root)
            .arg("connect")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = proc.stdout.take().unwrap();
        let input = Arc::new(Mutex::new(proc.stdin.take().unwrap()));
        let acknowledger = Arc::clone(&input);
        let (tx, replies) = mpsc::channel();
        thread::spawn(move || {
            let mut json = Vec::new();
            let mut head = [0; 12];
            while output.read_exact(&mut head).is_ok() {
                let size = u32::from_be_bytes(head[8..12].try_into().unwrap()) as usize;
                assert!(size <= 16384);
                let mut data = vec![0; size];
                output.read_exact(&mut data).unwrap();
                if head[1] == 8 {
                    continue;
                }
                assert_eq!(head[1], 0);
                if acknowledger
                    .lock()
                    .unwrap()
                    .write_all(&frame(8, 0, &(size as u32).to_be_bytes()))
                    .is_err()
                {
                    break;
                }
                json.extend(data);
                if head[2] & 1 != 0 {
                    let message = serde_json::from_slice(&json).unwrap();
                    json.clear();
                    if tx.send(message).is_err() {
                        break;
                    }
                }
            }
        });
        Self {
            data_dir: root.to_owned(),
            _process: Process(proc),
            input,
            replies,
            tracker: RpcTracker::new(),
        }
    }

    #[allow(dead_code)]
    pub fn control_id(&self) -> String {
        let db = rusqlite::Connection::open_with_flags(
            self.data_dir.join("state.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        db.query_row("SELECT id FROM control_identity", [], |row| row.get(0))
            .unwrap()
    }

    #[allow(dead_code)]
    pub fn project_runs(&self, project: &str) -> PathBuf {
        Path::new(".local/share/troupe/runs")
            .join(self.control_id())
            .join(project)
    }

    fn recv_checked(&self, timeout: Duration) -> Result<Value, mpsc::RecvTimeoutError> {
        let reply = self.replies.recv_timeout(timeout)?;
        self.tracker.validate(&reply);
        Ok(reply)
    }

    pub fn rpc(&mut self, method: &str, input: Value) -> Value {
        self.send(method, input);
        self.recv_checked(reply_timeout(method))
            .unwrap_or_else(|error| panic!("missing {method} response: {error}"))
    }

    #[allow(dead_code)]
    pub fn call(&mut self, method: &str, input: Value, timeout: Duration) -> Value {
        self.send(method, input);
        let reply = self.recv_checked(timeout).unwrap_or_else(|error| {
            panic!("missing {method} response after waiting up to {timeout:?}: {error}")
        });
        assert!(reply.get("result").is_some(), "{method}: {reply}");
        let result = reply["result"].clone();
        if method == "session.create" {
            self.wait_for_manager(result, timeout)
        } else {
            result
        }
    }

    pub fn wait_for_manager(&mut self, mut session: Value, timeout: Duration) -> Value {
        let deadline = Instant::now() + timeout;
        while session["managerTerminal"].is_null() && session["managerState"]["reason"] == "startup"
        {
            assert!(
                Instant::now() < deadline,
                "Manager startup timed out: {session}"
            );
            troupe_testkit::blocking_sleep(Duration::from_millis(20));
            let reply = self.rpc("session.get", json!({"id":session["id"]}));
            assert!(reply["result"].is_object(), "session.get: {reply}");
            session = reply["result"].clone();
        }
        session
    }

    pub fn send(&mut self, method: &str, input: Value) {
        let id = self.tracker.allocate(method);
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":{"input":input}});
        let data = serde_json::to_vec(&request).unwrap();
        for (idx, chunk) in data.chunks(16384).enumerate() {
            self.input
                .lock()
                .unwrap()
                .write_all(&frame(0, u8::from((idx + 1) * 16384 >= data.len()), chunk))
                .unwrap();
        }
    }

    #[allow(dead_code)]
    pub fn receive(&self) -> Value {
        self.receive_with_timeout(RPC_TIMEOUT)
    }

    pub fn receive_with_timeout(&self, timeout: Duration) -> Value {
        self.recv_checked(timeout).expect("missing stdio response")
    }

    #[allow(dead_code)]
    pub fn try_receive(&self, timeout: Duration) -> Option<Value> {
        self.recv_checked(timeout).ok()
    }
    pub fn handshake(&mut self, id: &str, hc: Option<&str>) {
        let hello_id = self.tracker.next_id() + 1;
        assert_eq!(
            self.rpc("client.hello", json!({"clientId":id,"hcMachineId":hc})),
            json!({"jsonrpc":"2.0","id":hello_id,"result":null})
        );
        assert_eq!(
            self.rpc("control.info", json!({}))["result"]["contractVersion"],
            troupe_contract::openrpc::version()
        );
    }
}
