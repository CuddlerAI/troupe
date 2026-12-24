use crate::support::{self, Process, start_command};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::OsString,
    io::{Read, Write},
    os::unix::process::CommandExt,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use tempfile::TempDir;
use troupe_testkit::HcSession;

const WINDOW: usize = 65_536;

pub fn frame(kind: u8, channel: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![1, kind, 0, 0];
    frame.extend(channel.to_be_bytes());
    frame.extend((payload.len() as u32).to_be_bytes());
    frame.extend(payload);
    frame
}

pub struct Rig {
    pub control: HcSession,
    pub desk: HcSession,
    pub dir: TempDir,
}

impl Rig {
    pub(crate) fn new() -> Self {
        Self {
            control: HcSession::start().unwrap(),
            desk: HcSession::start().unwrap(),
            dir: TempDir::new().unwrap(),
        }
    }

    pub fn start(&self) -> Process {
        let mut cmd = self.control.command("sh");
        cmd.env("TROUPE_DATA_DIR", self.dir.path())
            .env("TROUPE_CONFIG_DIR", self.dir.path().join("config"))
            .args([
                "-c",
                "umask 077; exec \"$0\" control",
                env!("CARGO_BIN_EXE_trp"),
            ]);
        start_command(self.dir.path(), &mut cmd)
    }

    pub fn route(&self, name: &str) -> Value {
        let out = self
            .control
            .hc()
            .args(["machine", "ls", "--json"])
            .output()
            .unwrap();
        let routes: Value = serde_json::from_slice(&out.stdout).unwrap();
        routes["machines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == name)
            .cloned()
            .unwrap_or_default()
    }
}

pub struct Relayed {
    pub child: Child,
    stdin: Option<Arc<ChildStdin>>,
    credit: Arc<(Mutex<usize>, Condvar)>,
}

pub struct Desktop {
    pub connection: Child,
    pub output: Arc<Mutex<ChildStdin>>,
    replies: mpsc::Receiver<Value>,
    pub relayed: Arc<Mutex<HashMap<u32, Relayed>>>,
    pub ended: Arc<AtomicBool>,
    pub silent: Arc<AtomicBool>,
    pub tracker: support::RpcTracker,
}

impl Desktop {
    pub fn connect(rig: &Rig, client: &str) -> Self {
        Self::launching(rig, client, "exec herdr-core connect")
    }

    pub fn launching(rig: &Rig, client: &str, launch: &'static str) -> Self {
        let mut connection = Command::new(env!("CARGO_BIN_EXE_trp"))
            .env("TROUPE_DATA_DIR", rig.dir.path())
            .env("TROUPE_CONFIG_DIR", rig.dir.path().join("config"))
            .args(["control", "connect"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = connection.stdout.take().unwrap();
        let output = Arc::new(Mutex::new(connection.stdin.take().unwrap()));
        let relayed: Arc<Mutex<HashMap<u32, Relayed>>> = Default::default();
        let ended = Arc::new(AtomicBool::new(false));
        let silent = Arc::new(AtomicBool::new(false));
        let envs: Vec<(OsString, OsString)> = rig
            .desk
            .command("sh")
            .get_envs()
            .map(|(k, v)| (k.to_owned(), v.unwrap().to_owned()))
            .collect();
        let root = rig.desk.root().to_owned();
        let (tx, replies) = mpsc::channel();
        {
            let output = output.clone();
            let relayed = relayed.clone();
            let ended = ended.clone();
            let silent = silent.clone();
            thread::spawn(move || {
                let mut json = Vec::new();
                let mut head = [0; 12];
                while input.read_exact(&mut head).is_ok() {
                    let channel = u32::from_be_bytes(head[4..8].try_into().unwrap());
                    let size = u32::from_be_bytes(head[8..12].try_into().unwrap()) as usize;
                    let mut data = vec![0; size];
                    input.read_exact(&mut data).unwrap();
                    let send = |bytes: Vec<u8>| output.lock().unwrap().write_all(&bytes).is_ok();
                    match (head[1], channel) {
                        (0, 0) => {
                            send(frame(8, 0, &(size as u32).to_be_bytes()));
                            json.extend(data);
                            if head[2] & 1 != 0 {
                                let _ = tx.send(serde_json::from_slice(&json).unwrap());
                                json.clear();
                            }
                        }
                        (8, 0) => {}
                        (1, n) => {
                            let mut open = relayed.lock().unwrap();
                            if silent.load(Ordering::SeqCst) {
                                continue;
                            }
                            assert!(data.is_empty());
                            let mut child = Command::new("sh")
                                .args(["-c", launch])
                                .env_clear()
                                .envs(envs.iter().cloned())
                                .current_dir(&root)
                                .stdin(Stdio::piped())
                                .stdout(Stdio::piped())
                                .stderr(Stdio::piped())
                                .process_group(0)
                                .spawn()
                                .unwrap();
                            let credit = Arc::new((Mutex::new(WINDOW), Condvar::new()));
                            let mut pumps = vec![];
                            for (kind, mut stream) in [
                                (
                                    3u8,
                                    Box::new(child.stdout.take().unwrap()) as Box<dyn Read + Send>,
                                ),
                                (4u8, Box::new(child.stderr.take().unwrap())),
                            ] {
                                let output = output.clone();
                                let credit = credit.clone();
                                pumps.push(thread::spawn(move || {
                                    let mut buf = [0u8; 16384];
                                    while let Ok(count) = stream.read(&mut buf) {
                                        if count == 0 {
                                            return;
                                        }
                                        let mut sent = 0;
                                        while sent < count {
                                            let (lock, ready) = &*credit;
                                            let mut available = lock.lock().unwrap();
                                            while *available == 0 {
                                                available = ready.wait(available).unwrap();
                                            }
                                            let part = (count - sent).min(*available);
                                            *available -= part;
                                            drop(available);
                                            let bytes = frame(kind, n, &buf[sent..sent + part]);
                                            if output.lock().unwrap().write_all(&bytes).is_err() {
                                                return;
                                            }
                                            sent += part;
                                        }
                                    }
                                }));
                            }
                            let stdin = child.stdin.take().map(Arc::new);
                            open.insert(
                                n,
                                Relayed {
                                    child,
                                    stdin,
                                    credit,
                                },
                            );
                            drop(open);
                            let relayed = relayed.clone();
                            let output = output.clone();
                            thread::spawn(move || {
                                for pump in pumps {
                                    let _ = pump.join();
                                }
                                let status = loop {
                                    let mut map = relayed.lock().unwrap();
                                    let Some(entry) = map.get_mut(&n) else { return };
                                    if let Some(status) = entry.child.try_wait().unwrap() {
                                        break status;
                                    }
                                    drop(map);
                                    troupe_testkit::blocking_sleep(Duration::from_millis(10));
                                };
                                let code = status.code().unwrap_or(255) as u32;
                                let _ = output.lock().unwrap().write_all(&frame(
                                    6,
                                    n,
                                    &code.to_be_bytes(),
                                ));
                            });
                        }
                        (2, n) => {
                            let stdin = relayed
                                .lock()
                                .unwrap()
                                .get(&n)
                                .and_then(|entry| entry.stdin.clone());
                            if let Some(stdin) = stdin {
                                let _ = (&*stdin).write_all(&data);
                            }
                            send(frame(8, n, &(size as u32).to_be_bytes()));
                        }
                        (5, n) => {
                            if let Some(entry) = relayed.lock().unwrap().get_mut(&n) {
                                entry.stdin.take();
                            }
                        }
                        (7, n) => {
                            if let Some(mut entry) = relayed.lock().unwrap().remove(&n) {
                                kill_group(&mut entry.child);
                            }
                        }
                        (8, n) => {
                            if let Some(entry) = relayed.lock().unwrap().get(&n) {
                                let (lock, ready) = &*entry.credit;
                                *lock.lock().unwrap() +=
                                    u32::from_be_bytes(data.try_into().unwrap()) as usize;
                                ready.notify_all();
                            }
                        }
                        other => panic!("unexpected frame {other:?}"),
                    }
                }
                ended.store(true, Ordering::SeqCst);
            });
        }
        let mut desktop = Self {
            connection,
            output,
            replies,
            relayed,
            ended,
            silent,
            tracker: support::RpcTracker::new(),
        };
        assert_eq!(
            desktop.rpc("client.hello", json!({"clientId":client}))["result"],
            Value::Null
        );
        assert!(desktop.rpc("control.info", json!({}))["result"].is_object());
        desktop
    }

    pub fn receive(&self, timeout: Duration) -> Value {
        let reply = self.replies.recv_timeout(timeout).unwrap();
        self.tracker.validate(&reply);
        reply
    }

    pub fn rpc(&mut self, method: &str, input: Value) -> Value {
        self.request(method, input);
        let target_id = self.tracker.next_id();
        loop {
            let reply = self.receive(Duration::from_secs(90));
            if reply["id"] == target_id {
                return reply;
            }
        }
    }

    pub fn request(&mut self, method: &str, input: Value) {
        let id = self.tracker.allocate(method);
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":{"input":input}});
        let data = serde_json::to_vec(&request).unwrap();
        for (idx, chunk) in data.chunks(16384).enumerate() {
            let mut bytes = frame(0, 0, chunk);
            bytes[2] = u8::from((idx + 1) * 16384 >= data.len());
            self.output.lock().unwrap().write_all(&bytes).unwrap();
        }
    }

    pub fn ok(&mut self, method: &str, input: Value) -> Value {
        let reply = self.rpc(method, input);
        assert!(reply.get("result").is_some(), "{method}: {reply}");
        reply["result"].clone()
    }
}

pub fn kill_group(child: &mut Child) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", child.id())])
        .stderr(Stdio::null())
        .status();
    let _ = child.wait();
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.silent.store(true, Ordering::SeqCst);
        let _ = self.connection.kill();
        let _ = self.connection.wait();
        for (_, mut entry) in self.relayed.lock().unwrap().drain() {
            kill_group(&mut entry.child);
        }
    }
}

pub fn desktop_machine(desk: &mut Desktop, client: &str) -> Value {
    desk.ok(
        "machine.create",
        json!({"address":{"kind":"desktop","clientId":client},"config":{"name":"Mac","canSleep":true}}),
    )
}

pub fn route(machine: &Value) -> String {
    format!(
        "desk-{}",
        &machine["id"].as_str().unwrap()["machine:".len()..][..12]
    )
}
