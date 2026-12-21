#![cfg(target_os = "linux")]
mod support;
#[path = "support/trp_version.rs"]
mod trp_version;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use support::{Client, Process, start_command};
use tempfile::TempDir;
use troupe_testkit::HcSession;
use trp_version::trp_build_version;

const WINDOW: usize = 65_536;

fn frame(kind: u8, channel: u32, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![1, kind, 0, 0];
    frame.extend(channel.to_be_bytes());
    frame.extend((payload.len() as u32).to_be_bytes());
    frame.extend(payload);
    frame
}

fn wait_for(limit: Duration, what: &str, mut done: impl FnMut() -> bool) -> Duration {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < limit, "timed out waiting for {what}");
        troupe_testkit::blocking_sleep(Duration::from_millis(50));
    }
    start.elapsed()
}

struct Rig {
    control: HcSession,
    desk: HcSession,
    dir: TempDir,
}

impl Rig {
    fn new() -> Self {
        Self {
            control: HcSession::start().unwrap(),
            desk: HcSession::start().unwrap(),
            dir: TempDir::new().unwrap(),
        }
    }

    fn start(&self) -> Process {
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

    fn route(&self, name: &str) -> Value {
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

    fn route_state(&self, name: &str) -> String {
        self.route(name)["state"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    fn relay(&self, machine: &str, line: &str, input: &[u8]) -> std::process::Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_trp"))
            .args(["control", "relay"])
            .arg(self.dir.path())
            .args([machine, line])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    }

    fn connect_line(&self) -> String {
        format!(
            r#"sh -c 'p=$(command -v herdr-core) || p=$HOME/.local/bin/herdr-core; [ -x "$p" ] || {{ echo "herdr-core is not installed here" >&2; exit 127; }}; HC_SESSION={} exec "$p" connect'"#,
            self.control.name()
        )
    }
}

struct Relayed {
    child: Child,
    stdin: Option<Arc<ChildStdin>>,
    credit: Arc<(Mutex<usize>, Condvar)>,
}

struct Desktop {
    connection: Child,
    output: Arc<Mutex<ChildStdin>>,
    replies: mpsc::Receiver<Value>,
    relayed: Arc<Mutex<HashMap<u32, Relayed>>>,
    ended: Arc<AtomicBool>,
    silent: Arc<AtomicBool>,
    tracker: support::RpcTracker,
}

impl Desktop {
    fn connect(rig: &Rig, client: &str) -> Self {
        Self::launching(rig, client, "exec herdr-core connect")
    }

    fn launching(rig: &Rig, client: &str, launch: &'static str) -> Self {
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

    fn receive(&self, timeout: Duration) -> Value {
        let reply = self.replies.recv_timeout(timeout).unwrap();
        self.tracker.validate(&reply);
        reply
    }

    fn rpc(&mut self, method: &str, input: Value) -> Value {
        self.request(method, input);
        let target_id = self.tracker.next_id();
        loop {
            let reply = self.receive(Duration::from_secs(90));
            if reply["id"] == target_id {
                return reply;
            }
        }
    }

    fn request(&mut self, method: &str, input: Value) {
        let id = self.tracker.allocate(method);
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":{"input":input}});
        let data = serde_json::to_vec(&request).unwrap();
        for (idx, chunk) in data.chunks(16384).enumerate() {
            let mut bytes = frame(0, 0, chunk);
            bytes[2] = u8::from((idx + 1) * 16384 >= data.len());
            self.output.lock().unwrap().write_all(&bytes).unwrap();
        }
    }

    fn ok(&mut self, method: &str, input: Value) -> Value {
        let reply = self.rpc(method, input);
        assert!(reply.get("result").is_some(), "{method}: {reply}");
        reply["result"].clone()
    }

    fn send_raw(&self, bytes: &[u8]) {
        let _ = self.output.lock().unwrap().write_all(bytes);
    }
}

fn kill_group(child: &mut Child) {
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

fn desktop_machine(desk: &mut Desktop, client: &str) -> Value {
    desk.ok(
        "machine.create",
        json!({"address":{"kind":"desktop","clientId":client},"config":{"name":"Mac","canSleep":true}}),
    )
}

fn route(machine: &Value) -> String {
    format!(
        "desk-{}",
        &machine["id"].as_str().unwrap()["machine:".len()..][..12]
    )
}

fn ticks(root: &Path) -> usize {
    fs::read_to_string(root.join("ticks"))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

#[test]
fn desktop_hosts_terminals_over_the_client_connection_and_recovers_after_reconnect() {
    let rig = Rig::new();
    let _server = rig.start();
    let mut viewer = Client::connect(rig.dir.path());
    viewer.handshake("viewer", None);
    let mut desk = Desktop::connect(&rig, "desk");
    let refused = desk.rpc(
        "machine.create",
        json!({"address":{"kind":"desktop","clientId":"other"},"config":{"name":"X","canSleep":true}}),
    );
    assert_eq!(refused["error"]["code"], -32602, "{refused}");
    let machine = desktop_machine(&mut desk, "desk");
    assert_eq!(machine["connection"], "online", "{machine}");
    assert_eq!(
        machine["address"],
        json!({"kind":"desktop","clientId":"desk"})
    );
    let id = machine["id"].as_str().unwrap().to_owned();
    let name = route(&machine);
    assert_eq!(machine["hcMachineId"], rig.route(&name)["id"]);
    assert_eq!(rig.route(&name)["via"], true);
    assert_eq!(desktop_machine(&mut desk, "desk")["id"], machine["id"]);
    let listed = viewer.rpc("machine.list", json!({}))["result"].clone();
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed[0]["id"], machine["id"]);

    let home = rig
        .control
        .hc()
        .args([
            "exec",
            "--on",
            &name,
            "--",
            "sh",
            "-c",
            "printf %s \"$HOME\"",
        ])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&home.stdout),
        rig.desk.root().to_str().unwrap()
    );
    let run = rig
        .control
        .hc()
        .args([
            "run",
            "--bg",
            "--on",
            &name,
            "--",
            "sh",
            "-c",
            "while :; do date +%s >> ticks; sleep 0.2; done",
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    wait_for(
        Duration::from_secs(5),
        "terminal output on the desktop",
        || ticks(rig.desk.root()) > 2,
    );

    let other = rig.relay(&id, "sh -c 'touch pwned'", b"");
    assert_eq!(other.status.code(), Some(255));
    let message = String::from_utf8_lossy(&other.stderr);
    assert!(
        message.contains("only accepts herdr-core connect"),
        "{message}"
    );
    assert!(!message.contains("Permission denied (publickey"));
    assert!(!rig.desk.root().join("pwned").exists());

    let line = rig.connect_line();
    let request = b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"server.status\",\"params\":{}}\n";
    let concurrent: Vec<_> = thread::scope(|s| {
        let handles: Vec<_> = (0..3)
            .map(|_| s.spawn(|| rig.relay(&id, &line, request)))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for out in &concurrent {
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let reply: Value =
            serde_json::from_slice(out.stdout.split(|b| *b == b'\n').next().unwrap()).unwrap();
        assert_eq!(reply["id"], 7, "{reply}");
        assert!(reply["result"].is_object(), "{reply}");
    }

    drop(desk);
    let noticed = wait_for(
        Duration::from_secs(3),
        "hc to notice the lost desktop",
        || rig.route_state(&name) != "connected",
    );
    assert!(noticed < Duration::from_secs(2), "{noticed:?}");
    wait_for(Duration::from_secs(3), "desktop marked offline", || {
        viewer.rpc("machine.get", json!({"id":id}))["result"]["connection"] == "offline"
    });
    let offline = rig.relay(&id, &line, b"");
    assert_eq!(offline.status.code(), Some(255));
    assert!(
        String::from_utf8_lossy(&offline.stderr)
            .contains("Desktop client disconnected from control plane")
    );

    troupe_testkit::blocking_sleep(Duration::from_secs(20));
    let before = ticks(rig.desk.root());
    let _desk = Desktop::connect(&rig, "desk");
    let recovered = wait_for(
        Duration::from_secs(30),
        "hc to reconnect the desktop",
        || rig.route_state(&name) == "connected",
    );
    eprintln!("desktop reconnected after {recovered:?}");
    assert!(recovered < Duration::from_secs(5), "{recovered:?}");
    wait_for(Duration::from_secs(15), "desktop back online", || {
        viewer.rpc("machine.get", json!({"id":id}))["result"]["connection"] == "online"
    });
    wait_for(
        Duration::from_secs(5),
        "the desktop terminal still running",
        || ticks(rig.desk.root()) > before + 2,
    );
}

#[test]
fn a_newer_connection_of_the_same_desktop_takes_over_relays_and_hands_them_back() {
    let rig = Rig::new();
    let _server = rig.start();
    let mut first = Desktop::connect(&rig, "desk");
    let name = route(&desktop_machine(&mut first, "desk"));
    let relays = |desk: &Desktop| desk.relayed.lock().unwrap().len();
    let reaches = || {
        rig.control
            .hc()
            .args(["exec", "--on", &name, "--", "true"])
            .output()
            .unwrap()
            .status
            .success()
    };
    wait_for(
        Duration::from_secs(5),
        "relay over the first connection",
        || rig.route_state(&name) == "connected" && relays(&first) > 0,
    );

    let second = Desktop::connect(&rig, "desk");
    wait_for(
        Duration::from_secs(5),
        "relay moved to the newer connection",
        || relays(&first) == 0 && relays(&second) > 0 && rig.route_state(&name) == "connected",
    );
    assert!(reaches());

    drop(second);
    wait_for(
        Duration::from_secs(5),
        "relay back on the remaining connection",
        || relays(&first) > 0 && rig.route_state(&name) == "connected",
    );
    assert!(reaches());
}

fn listed(viewer: &mut Client) -> Value {
    viewer.rpc("machine.list", json!({}))["result"][0].clone()
}

fn cut_off_registration(rig: &Rig, viewer: &mut Client) {
    let mut first = Desktop::connect(rig, "desk");
    first.silent.store(true, Ordering::SeqCst);
    first.request(
        "machine.create",
        json!({"address":{"kind":"desktop","clientId":"desk"},"config":{"name":"Desk","canSleep":true}}),
    );
    wait_for(Duration::from_secs(5), "the registration to start", || {
        listed(viewer)["setup"]["kind"] == "probing"
    });
    drop(first);
    troupe_testkit::blocking_sleep(Duration::from_secs(1));
    assert_eq!(listed(viewer)["setup"]["kind"], "probing");
}

fn wait_registered(viewer: &mut Client) -> Value {
    wait_for(
        Duration::from_secs(10),
        "the registration to finish",
        || {
            let machine = listed(viewer);
            machine["setup"]["kind"] == "confirmInstall" && machine["connection"] == "online"
        },
    );
    listed(viewer)
}

#[test]
fn a_registration_cut_off_with_its_connection_finishes_when_the_desktop_reconnects() {
    let rig = Rig::new();
    let _server = rig.start();
    let mut viewer = Client::connect(rig.dir.path());
    viewer.handshake("viewer", None);
    cut_off_registration(&rig, &mut viewer);

    let _second = Desktop::connect(&rig, "desk");
    let machine = wait_registered(&mut viewer);
    let name = route(&machine);
    assert_eq!(machine["hcMachineId"], rig.route(&name)["id"]);
    assert!(
        rig.control
            .hc()
            .args(["exec", "--on", &name, "--", "true"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn a_background_registration_survives_losing_its_only_desktop_connection() {
    let rig = Rig::new();
    let _server = rig.start();
    let mut viewer = Client::connect(rig.dir.path());
    viewer.handshake("viewer", None);
    cut_off_registration(&rig, &mut viewer);
    let pending = listed(&mut viewer);
    let second = Desktop::launching(&rig, "desk", "exec cat >/dev/null");
    wait_for(
        Duration::from_secs(180),
        "the resumed registration to open a relay",
        || !second.relayed.lock().unwrap().is_empty(),
    );
    drop(second);
    let saved = viewer.rpc(
        "machine.update",
        json!({"id":pending["id"],"config":pending["config"]}),
    );
    assert_eq!(saved["result"]["setup"]["kind"], "probing", "{saved}");

    let _third = Desktop::connect(&rig, "desk");
    let completed = wait_registered(&mut viewer);
    assert_eq!(completed["id"], pending["id"]);
    assert_eq!(
        completed["hcMachineId"],
        rig.route(&route(&completed))["id"]
    );
}

#[test]
fn a_queued_registration_waits_for_a_desktop_that_disconnected_before_its_turn() {
    let rig = Rig::new();
    let _server = rig.start();
    let mut viewer = Client::connect(rig.dir.path());
    viewer.handshake("viewer", None);
    cut_off_registration(&rig, &mut viewer);
    let pending = listed(&mut viewer);

    let mut busy = Desktop::launching(&rig, "busy", "exec cat >/dev/null");
    busy.request(
        "machine.create",
        json!({"address":{"kind":"desktop","clientId":"busy"},"config":{"name":"Busy","canSleep":true}}),
    );
    wait_for(
        Duration::from_secs(180),
        "the other registration to open its relay",
        || !busy.relayed.lock().unwrap().is_empty(),
    );
    drop(Desktop::connect(&rig, "desk"));
    wait_for(
        Duration::from_secs(5),
        "the queued desktop to go offline",
        || {
            viewer.rpc("machine.get", json!({"id":pending["id"]}))["result"]["connection"]
                == "offline"
        },
    );
    drop(busy);
    let saved = viewer.rpc(
        "machine.update",
        json!({"id":pending["id"],"config":pending["config"]}),
    );
    assert_eq!(saved["result"]["setup"]["kind"], "probing", "{saved}");
}

#[test]
fn a_rename_made_while_a_cut_off_registration_finishes_is_kept() {
    let rig = Rig::new();
    let _server = rig.start();
    let mut viewer = Client::connect(rig.dir.path());
    viewer.handshake("viewer", None);
    cut_off_registration(&rig, &mut viewer);

    let _second = Desktop::launching(&rig, "desk", "sleep 1; exec herdr-core connect");
    let id = listed(&mut viewer)["id"].clone();
    let renamed = viewer.rpc(
        "machine.update",
        json!({"id":id,"config":{"name":"Renamed","canSleep":true}}),
    );
    assert!(renamed.get("result").is_some(), "{renamed}");
    let machine = wait_registered(&mut viewer);
    assert_eq!(machine["config"]["name"], "Renamed", "{machine}");
}

#[test]
fn a_registration_cut_off_by_a_newer_connection_finishes_on_it() {
    let rig = Rig::new();
    let _server = rig.start();
    let mut viewer = Client::connect(rig.dir.path());
    viewer.handshake("viewer", None);
    let mut first = Desktop::launching(&rig, "desk", "exec cat >/dev/null");
    let registration_deadline = Instant::now() + Duration::from_secs(180);
    first.request(
        "machine.create",
        json!({"address":{"kind":"desktop","clientId":"desk"},"config":{"name":"Desk","canSleep":true}}),
    );
    wait_for(
        registration_deadline.saturating_duration_since(Instant::now()),
        "machine add to open the first relay",
        || !first.relayed.lock().unwrap().is_empty(),
    );
    let bin = rig.desk.root().join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    let trp = bin.join("trp");
    fs::write(
        &trp,
        format!(
            "#!/bin/sh\nif ! mkdir \"$HOME/probed\" 2>/dev/null; then echo trp {}; fi\n",
            trp_build_version()
        ),
    )
    .unwrap();
    fs::set_permissions(&trp, fs::Permissions::from_mode(0o755)).unwrap();
    let _second = Desktop::launching(
        &rig,
        "desk",
        "while [ ! -f allow-probe ]; do sleep 0.05; done; exec herdr-core connect",
    );
    fs::write(rig.desk.root().join("allow-probe"), "").unwrap();
    let reply = first.receive(registration_deadline.saturating_duration_since(Instant::now()));
    assert_eq!(reply["id"], first.tracker.next_id());
    let result = &reply["result"];
    let saved = viewer.rpc(
        "machine.update",
        json!({"id":result["id"],"config":result["config"]}),
    );
    assert_eq!(&saved["result"], result, "{saved}");
    let machine = listed(&mut viewer);
    assert_eq!(reply["result"], machine, "{reply}");
    assert_eq!(machine["setup"]["kind"], "confirmInstall", "{machine}");
    assert_eq!(machine["connection"], "online");
    assert_eq!(machine["hcMachineId"], rig.route(&route(&machine))["id"]);
}

#[test]
fn disconnect_ignores_a_buffered_relay_open() {
    let rig = Rig::new();
    let _server = rig.start();
    let desk = Desktop::launching(&rig, "desk", "exec cat >/dev/null");
    let relayed = desk.relayed.clone();
    let ended = desk.ended.clone();
    let output = desk.output.clone();
    let paused_at_reply_credit = output.lock().unwrap();
    let mut frames = frame(0, 0, br#"{"jsonrpc":"2.0","id":3,"result":null}"#);
    frames[2] = 1;
    frames.extend(frame(1, 1, &[]));
    fs::OpenOptions::new()
        .write(true)
        .open(format!("/proc/{}/fd/1", desk.connection.id()))
        .unwrap()
        .write_all(&frames)
        .unwrap();
    drop(desk);
    drop(paused_at_reply_credit);
    wait_for(
        Duration::from_secs(5),
        "the reader to consume the buffered OPEN",
        || ended.load(Ordering::SeqCst),
    );
    let mut open = relayed.lock().unwrap();
    let late_pids: Vec<_> = open.values().map(|entry| entry.child.id()).collect();
    for (_, mut entry) in open.drain() {
        kill_group(&mut entry.child);
    }
    assert!(
        late_pids.is_empty(),
        "relays started after disconnect: {late_pids:?}"
    );
}

#[test]
fn a_failed_desktop_registration_waits_for_machine_check_after_reconnect() {
    let rig = Rig::new();
    let _server = rig.start();
    let mut first = Desktop::launching(&rig, "desk", "exit 127");
    let machine = desktop_machine(&mut first, "desk");
    assert_eq!(machine["setup"]["kind"], "failed", "{machine}");
    drop(first);

    let mut second = Desktop::connect(&rig, "desk");
    troupe_testkit::blocking_sleep(Duration::from_secs(2));
    let kept = second.ok("machine.list", json!({}))[0].clone();
    assert_eq!(kept["setup"]["kind"], "failed", "{kept}");
    let checked = second.ok("machine.check", json!({"id":machine["id"]}));
    assert_eq!(checked["setup"]["kind"], "confirmInstall", "{checked}");
    assert_eq!(checked["connection"], "online", "{checked}");
}

#[test]
fn cleanup_from_an_old_ssh_machine_keeps_the_current_desktop_route() {
    let rig = Rig::new();
    let _server = rig.start();
    let mut viewer = Client::connect(rig.dir.path());
    viewer.handshake("viewer", None);
    cut_off_registration(&rig, &mut viewer);
    let status = rig.desk.hc().args(["server", "status"]).output().unwrap();
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    let core = status["core"]["id"].as_str().unwrap();

    let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO pending_plugin_cleanup(core,owner,work) VALUES(?, 'machine:old', ?)",
        [core, r#""Detach""#],
    )
    .unwrap();
    let _desk = Desktop::connect(&rig, "desk");
    let machine = wait_registered(&mut viewer);
    let name = route(&machine);
    wait_for(Duration::from_secs(5), "old cleanup to finish", || {
        db.query_row(
            "SELECT COUNT(*) FROM pending_plugin_cleanup WHERE owner='machine:old'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
            == 0
    });
    assert_eq!(rig.route(&name)["id"], core);
}

#[test]
fn answers_on_channels_the_control_plane_never_opened_end_the_connection() {
    let rig = Rig::new();
    let _server = rig.start();
    let desk = Desktop::connect(&rig, "desk");
    desk.send_raw(&frame(3, 9, b"spoofed"));
    wait_for(
        Duration::from_secs(3),
        "control to drop the connection",
        || desk.ended.load(Ordering::SeqCst),
    );
}

#[test]
fn missing_trp_is_installed_over_the_relay_but_hc_is_left_to_the_client() {
    let rig = Rig::new();
    let bin = rig.dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let staged = bin.join("trp-x86_64-unknown-linux-musl");
    fs::write(
        &staged,
        format!("#!/bin/sh\necho trp {}\n", trp_build_version()),
    )
    .unwrap();
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = rig.control.command("sh");
    cmd.env("TROUPE_DATA_DIR", rig.dir.path())
        .env("TROUPE_CONFIG_DIR", rig.dir.path().join("config"))
        .env("TROUPE_TRP_BIN_DIR", &bin)
        .args([
            "-c",
            "umask 077; exec \"$0\" control",
            env!("CARGO_BIN_EXE_trp"),
        ]);
    let _server = start_command(rig.dir.path(), &mut cmd);
    let mut desk = Desktop::connect(&rig, "desk");
    let machine = desktop_machine(&mut desk, "desk");
    assert_eq!(machine["setup"]["kind"], "confirmInstall", "{machine}");
    assert_eq!(machine["setup"]["tools"][0]["tool"], "trp", "{machine}");
    let hc = desk.rpc(
        "machine.install",
        json!({"machineId":machine["id"],"tools":["hc"]}),
    );
    assert_eq!(hc["error"]["code"], -32602, "{hc}");
    let installed = desk.ok(
        "machine.install",
        json!({"machineId":machine["id"],"tools":["trp"]}),
    );
    assert_eq!(installed["setup"]["kind"], "ready", "{installed}");
    assert!(rig.desk.root().join(".local/bin/trp").exists());
}

#[test]
fn a_managed_desktop_reconnecting_after_control_restart_updates_to_the_current_build() {
    let rig = Rig::new();
    let version = trp_build_version();
    let installed = rig.desk.root().join(".local/bin/trp");
    let asset = rig.dir.path().join("bin/trp-x86_64-unknown-linux-musl");
    let executable = format!("#!/bin/sh\necho 'trp {version}'\n");
    for path in [&asset, &installed] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, &executable).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let server = rig.start();
    let mut desk = Desktop::connect(&rig, "desk");
    let registered = desktop_machine(&mut desk, "desk");
    assert_eq!(registered["setup"]["kind"], "ready", "{registered}");
    drop(desk);
    drop(server);

    let previous = "0.1.0";
    fs::write(&installed, format!("#!/bin/sh\necho trp {previous}\n")).unwrap();
    rusqlite::Connection::open(rig.dir.path().join("state.sqlite3"))
        .unwrap()
        .execute(
            "UPDATE desktops SET machine=json_set(machine,'$.trpVersion',?1) WHERE client='desk'",
            [previous],
        )
        .unwrap();
    let _server = rig.start();
    let mut observer = Client::connect(rig.dir.path());
    observer.handshake("observer", None);
    let input = json!({"id":registered["id"]});
    let offline = observer.rpc("machine.get", input.clone());
    assert_eq!(offline["result"]["connection"], "offline", "{offline}");
    troupe_testkit::blocking_sleep(Duration::from_secs(2));
    let _desk = Desktop::connect(&rig, "desk");
    wait_for(
        Duration::from_secs(20),
        "the reconnected desktop to update trp",
        || observer.rpc("machine.get", input.clone())["result"]["trpVersion"] == version,
    );
    assert_eq!(fs::read_to_string(installed).unwrap(), executable);
}

struct Writable(PathBuf);
impl Drop for Writable {
    fn drop(&mut self) {
        let _ = Command::new("chmod")
            .arg("-R")
            .arg("u+w")
            .arg(&self.0)
            .status();
    }
}

#[test]
fn skill_packs_sync_to_the_desktop_as_read_only_copies() {
    let rig = Rig::new();
    let _writable = Writable(rig.desk.root().to_owned());
    let folder = rig.dir.path().join("folder");
    fs::create_dir_all(folder.join("lint")).unwrap();
    fs::write(
        folder.join("lint/SKILL.md"),
        "---\nname: lint\ndescription: lint\n---\nlint\n",
    )
    .unwrap();
    let _server = rig.start();
    let mut desk = Desktop::connect(&rig, "desk");
    let machine = desktop_machine(&mut desk, "desk");
    let pack = desk.ok(
        "skillPack.create",
        json!({"name":"L","source":{"kind":"directory","path":folder},"lockedCommit":null,"enabledSkills":["lint"]}),
    );
    let profile = desk.ok(
        "machineProfile.create",
        json!({"name":"desk","skills":[{"packId":pack["id"],"skill":"lint"}]}),
    );
    let synced = desk.ok(
        "machine.syncSkills",
        json!({"machineId":machine["id"],"profileId":profile["id"]}),
    );
    assert_eq!(synced["config"]["profileId"], profile["id"]);
    let copy = rig.desk.root().join(".local/share/troupe/skills/lint");
    assert_eq!(
        fs::read_to_string(copy.join("SKILL.md")).unwrap(),
        "---\nname: lint\ndescription: lint\n---\nlint\n"
    );
    assert_eq!(
        fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
        0o555
    );
    assert_eq!(
        fs::metadata(copy.join("SKILL.md"))
            .unwrap()
            .permissions()
            .mode()
            & 0o222,
        0
    );
    let pack = desk.ok("skillPack.get", json!({"id":pack["id"]}));
    let rows: Vec<_> = pack["installations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["machineId"] == machine["id"])
        .map(|i| i["status"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(rows, vec!["synced"; 3], "{pack}");
}

fn desk_rpc_error(desk: &mut Desktop, method: &str, input: Value) -> Value {
    let reply = desk.rpc(method, input);
    assert!(reply.get("error").is_some(), "{method}: {reply}");
    reply["error"].clone()
}

fn desk_tools(rig: &Rig) {
    let home = rig.desk.root();
    fs::create_dir_all(home.join("bin")).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_trp"), home.join("bin/trp")).unwrap();
    for cli in ["claude", "agy", "codex"] {
        let path = home.join("bin").join(cli);
        fs::write(&path, include_str!("support/oauth_cli.py")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut profile = fs::read_to_string(home.join(".profile")).unwrap_or_default();
    profile.push_str("export PATH=\"$HOME/bin:$PATH\"\n");
    fs::write(home.join(".profile"), profile).unwrap();
}

fn desk_entries(rig: &Rig) {
    let home = rig.desk.root();
    fs::create_dir_all(home.join(".gemini/config")).unwrap();
    fs::create_dir_all(home.join(".codex")).unwrap();
    fs::write(
        home.join(".claude.json"),
        json!({"mcpServers":{"troupe-one":{},"mine":{}},
            "projects":{"/repo":{"hasTrustDialogAccepted":true,"other":1},"/user":{"hasTrustDialogAccepted":true}}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        home.join(".gemini/config/mcp_config.json"),
        json!({"mcpServers":{"troupe-two":{},"mine":{}}}).to_string(),
    )
    .unwrap();
    fs::write(
        home.join(".codex/config.toml"),
        "[mcp_servers.troupe-three]\ncommand = 'x'\n[mcp_servers.mine]\ncommand = 'y'\n[projects.'/repo']\ntrust_level = 'trusted' # troupe\n[projects.'/user']\ntrust_level = 'trusted'\n",
    )
    .unwrap();
}

fn record_trust(rig: &Rig, core: &str) {
    let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3")).unwrap();
    db.execute(
        "INSERT INTO claude_trust(machine,path,owner) VALUES(?,?,'project:one')",
        rusqlite::params![core, "/repo"],
    )
    .unwrap();
    db.execute(
        "INSERT INTO codex_trust(machine,config,path,owner) VALUES(?,?,?,'project:one')",
        rusqlite::params![
            core,
            rig.desk.root().join(".codex/config.toml").to_str().unwrap(),
            "/repo"
        ],
    )
    .unwrap();
}

fn assert_only_user_entries_left(rig: &Rig) {
    let home = rig.desk.root();
    let claude: Value =
        serde_json::from_slice(&fs::read(home.join(".claude.json")).unwrap()).unwrap();
    assert_eq!(
        claude,
        json!({"mcpServers":{"mine":{}},"projects":{"/repo":{"other":1},"/user":{"hasTrustDialogAccepted":true}}})
    );
    let agy: Value =
        serde_json::from_slice(&fs::read(home.join(".gemini/config/mcp_config.json")).unwrap())
            .unwrap();
    assert_eq!(agy, json!({"mcpServers":{"mine":{}}}));
    let codex = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(
        !codex.contains("troupe-three") && !codex.contains("'/repo'"),
        "{codex}"
    );
    assert!(
        codex.contains("mcp_servers.mine") && codex.contains("'/user'"),
        "{codex}"
    );
}

fn hc_routes(hc: &HcSession) -> Vec<Value> {
    let out = hc.hc().args(["machine", "ls", "--json"]).output().unwrap();
    let routes: Value = serde_json::from_slice(&out.stdout).unwrap();
    routes["machines"].as_array().unwrap().clone()
}

fn desktop_rows(rig: &Rig) -> i64 {
    rusqlite::Connection::open(rig.dir.path().join("state.sqlite3"))
        .unwrap()
        .query_row("SELECT COUNT(*) FROM desktops", [], |r| r.get(0))
        .unwrap()
}

#[test]
fn removing_a_desktop_clears_both_registrations_its_relays_and_troupe_files_only() {
    let rig = Rig::new();
    let _writable = Writable(rig.desk.root().to_owned());
    desk_tools(&rig);
    desk_entries(&rig);
    let home = rig.desk.root().to_owned();
    fs::create_dir_all(home.join(".claude/skills/mine")).unwrap();
    fs::write(home.join(".claude/skills/mine/SKILL.md"), "mine").unwrap();
    fs::create_dir_all(home.join(".agents/skills/mine")).unwrap();
    let folder = rig.dir.path().join("folder");
    fs::create_dir_all(folder.join("lint")).unwrap();
    fs::write(
        folder.join("lint/SKILL.md"),
        "---\nname: lint\ndescription: lint\n---\nlint\n",
    )
    .unwrap();
    let _server = rig.start();
    let mut viewer = Client::connect(rig.dir.path());
    viewer.handshake("viewer", None);
    let mut desk = Desktop::connect(&rig, "desk");
    let machine = desktop_machine(&mut desk, "desk");
    assert_eq!(machine["connection"], "online", "{machine}");
    let name = route(&machine);
    let core = machine["hcMachineId"].as_str().unwrap().to_owned();
    let pack = desk.ok(
        "skillPack.create",
        json!({"name":"L","source":{"kind":"directory","path":folder},"lockedCommit":null,"enabledSkills":["lint"]}),
    );
    let profile = desk.ok(
        "machineProfile.create",
        json!({"name":"desk","skills":[{"packId":pack["id"],"skill":"lint"}]}),
    );
    desk.ok(
        "machine.syncSkills",
        json!({"machineId":machine["id"],"profileId":profile["id"]}),
    );
    let copy = home.join(".local/share/troupe/skills/lint");
    let link = home.join(".agents/skills/troupe-lint");
    assert!(copy.join("SKILL.md").exists());
    assert!(fs::symlink_metadata(&link).is_ok());
    record_trust(&rig, &core);
    assert!(!rig.route(&name).is_null());
    assert!(!desk.relayed.lock().unwrap().is_empty());
    let desk_side = hc_routes(&rig.desk);
    let mut direct = Command::new(env!("CARGO_BIN_EXE_trp"))
        .args(["control", "relay"])
        .arg(rig.dir.path())
        .args([machine["id"].as_str().unwrap(), &rig.connect_line()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let direct_input = direct.stdin.take();
    let opened = desk.relayed.lock().unwrap().len();
    wait_for(Duration::from_secs(5), "the direct relay to open", || {
        desk.relayed.lock().unwrap().len() > opened
    });

    let denied = desk_rpc_error(&mut desk, "machine.delete", json!({"id":machine["id"]}));
    assert_eq!(denied["code"], 1003, "{denied}");
    assert!(
        denied["data"]["reason"].as_str().unwrap().contains("Mac"),
        "{denied}"
    );
    let removed = desk.ok(
        "machine.delete",
        json!({"id":machine["id"],"confirmOauth":true}),
    );
    assert_eq!(removed, json!({"paths":[]}));

    assert!(rig.route(&name).is_null(), "{}", rig.route(&name));
    assert!(
        hc_routes(&rig.control)
            .iter()
            .all(|r| r["id"] != core.as_str())
    );
    let desk_after = hc_routes(&rig.desk);
    assert!(desk_after.iter().all(|r| r["id"] != core.as_str()));
    assert_eq!(desk_after.len(), desk_side.len());
    assert_eq!(desktop_rows(&rig), 0);
    assert_eq!(viewer.rpc("machine.list", json!({}))["result"], json!([]));
    wait_for(Duration::from_secs(5), "relayed processes to end", || {
        desk.relayed.lock().unwrap().is_empty()
    });
    let ended = direct.wait_with_output().unwrap();
    drop(direct_input);
    assert_eq!(ended.status.code(), Some(255));
    assert!(
        String::from_utf8_lossy(&ended.stderr).contains("Desktop Machine removed"),
        "{ended:?}"
    );
    assert!(!copy.exists());
    assert!(fs::symlink_metadata(&link).is_err());
    assert!(home.join(".claude/skills/mine/SKILL.md").exists());
    assert!(home.join(".agents/skills/mine").is_dir());
    assert_only_user_entries_left(&rig);
    let trust: i64 = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3"))
        .unwrap()
        .query_row(
            "SELECT (SELECT COUNT(*) FROM claude_trust)+(SELECT COUNT(*) FROM codex_trust)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(trust, 0);

    let again = desktop_machine(&mut desk, "desk");
    assert_ne!(again["id"], machine["id"]);
    assert_eq!(again["connection"], "online", "{again}");
    assert_eq!(again["hcMachineId"], core.as_str());
    assert_eq!(rig.route(&route(&again))["state"], "connected");
}

#[test]
fn a_failed_desktop_registration_can_be_removed() {
    let rig = Rig::new();
    let _server = rig.start();
    let mut desk = Desktop::launching(&rig, "desk", "exit 127");
    let machine = desktop_machine(&mut desk, "desk");
    assert_eq!(machine["setup"]["kind"], "failed", "{machine}");
    let removed = desk.ok("machine.delete", json!({"id":machine["id"]}));
    assert_eq!(removed, json!({"paths":[]}));
    assert!(rig.route(&route(&machine)).is_null());
    assert_eq!(desktop_rows(&rig), 0);
    assert_eq!(desk.ok("machine.list", json!({})), json!([]));
}

#[test]
fn a_desktop_whose_hc_route_has_not_reconnected_yet_gets_the_desktop_warning() {
    let rig = Rig::new();
    desk_tools(&rig);
    desk_entries(&rig);
    let _server = rig.start();
    let mut desk = Desktop::connect(&rig, "desk");
    let machine = desktop_machine(&mut desk, "desk");
    drop(desk);
    let mut desk = Desktop::launching(&rig, "desk", "sleep 5; exec herdr-core connect");
    let denied = desk.rpc("machine.delete", json!({"id":machine["id"]}));
    assert_eq!(denied["error"]["code"], 1003, "{denied}");
    let reason = denied["error"]["data"]["reason"].as_str().unwrap();
    assert!(reason.contains("reconnects as a Machine"), "{reason}");
}

#[test]
fn an_offline_desktop_is_removed_after_confirmation_and_cleaned_when_added_again() {
    let rig = Rig::new();
    desk_tools(&rig);
    desk_entries(&rig);
    let _server = rig.start();
    let mut viewer = Client::connect(rig.dir.path());
    viewer.handshake("viewer", None);
    let mut desk = Desktop::connect(&rig, "desk");
    let machine = desktop_machine(&mut desk, "desk");
    let name = route(&machine);
    let core = machine["hcMachineId"].as_str().unwrap().to_owned();
    record_trust(&rig, &core);
    drop(desk);
    wait_for(Duration::from_secs(5), "the desktop to go offline", || {
        listed(&mut viewer)["connection"] == "offline"
    });

    let denied = viewer.rpc("machine.delete", json!({"id":machine["id"]}));
    assert_eq!(denied["error"]["code"], 1003, "{denied}");
    let reason = denied["error"]["data"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("cannot reach") && reason.contains("reconnects as a Machine"),
        "{reason}"
    );
    let removed = viewer.rpc(
        "machine.delete",
        json!({"id":machine["id"],"confirmOauth":true}),
    );
    assert_eq!(
        removed["result"]["warning"],
        "Control plane cannot reach this computer. Skill copies remain. Entries starting with troupe- and trust entries will be cleared when it reconnects as a Machine.",
        "{removed}"
    );
    assert!(
        removed["result"]["paths"]
            .as_array()
            .unwrap()
            .contains(&json!("~/.local/share/troupe/skills")),
        "{removed}"
    );
    assert!(rig.route(&name).is_null());
    assert_eq!(desktop_rows(&rig), 0);
    let claude = fs::read_to_string(rig.desk.root().join(".claude.json")).unwrap();
    assert!(claude.contains("troupe-one"), "{claude}");

    let mut desk = Desktop::connect(&rig, "desk");
    let again = desktop_machine(&mut desk, "desk");
    assert_eq!(again["hcMachineId"], core.as_str());
    let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3")).unwrap();
    wait_for(Duration::from_secs(10), "the deferred cleanup", || {
        db.query_row(
            "SELECT (SELECT COUNT(*) FROM claude_trust)+(SELECT COUNT(*) FROM codex_trust)
             +(SELECT COUNT(*) FROM pending_plugin_cleanup WHERE owner=?1 AND work='\"Machine\"')",
            [machine["id"].as_str().unwrap()],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 0
    });
    assert_only_user_entries_left(&rig);
    wait_for(
        Duration::from_secs(10),
        "every cleanup of this core",
        || {
            db.query_row(
                "SELECT COUNT(*) FROM pending_plugin_cleanup WHERE core=?1",
                [core.as_str()],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
                == 0
        },
    );
    assert_eq!(rig.route(&route(&again))["state"], "connected");
}

#[test]
fn a_failed_hc_removal_keeps_the_desktop_and_its_troupe_entries() {
    let rig = Rig::new();
    desk_tools(&rig);
    desk_entries(&rig);
    let find = rig
        .control
        .command("sh")
        .args(["-c", "command -v herdr-core"])
        .output()
        .unwrap();
    let real = String::from_utf8(find.stdout).unwrap().trim().to_owned();
    let wrapper = rig.control.root().join("bin");
    fs::create_dir_all(&wrapper).unwrap();
    fs::write(
        wrapper.join("herdr-core"),
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$PATH\" >> \"$TROUPE_DATA_DIR/wrapper-paths\"\nif [ \"$1\" = machine ] && [ \"$2\" = rm ]; then echo injected >&2; exit 1; fi\nexec '{real}' \"$@\"\n"
        ),
    )
    .unwrap();
    fs::set_permissions(
        wrapper.join("herdr-core"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let _server = rig.start();
    let mut viewer = Client::connect(rig.dir.path());
    viewer.handshake("viewer", None);
    let mut desk = Desktop::connect(&rig, "desk");
    let machine = desktop_machine(&mut desk, "desk");
    let core = machine["hcMachineId"].as_str().unwrap().to_owned();
    record_trust(&rig, &core);
    drop(desk);
    wait_for(Duration::from_secs(5), "the desktop to go offline", || {
        listed(&mut viewer)["connection"] == "offline"
    });
    let failed = viewer.rpc(
        "machine.delete",
        json!({"id":machine["id"],"confirmOauth":true}),
    );
    let fakes = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../testkit/fakes")
        .canonicalize()
        .unwrap();
    let paths = fs::read_to_string(rig.dir.path().join("wrapper-paths")).unwrap();
    assert!(!paths.is_empty(), "wrapper did not receive a PATH");
    for path in paths.lines() {
        let first = std::env::split_paths(std::ffi::OsStr::new(path))
            .next()
            .unwrap();
        assert_eq!(
            first, fakes,
            "wrapper PATH must retain this checkout's fakes first"
        );
    }
    assert!(failed.get("error").is_some(), "{failed}");
    assert_eq!(listed(&mut viewer)["id"], machine["id"]);
    let db = rusqlite::Connection::open(rig.dir.path().join("state.sqlite3")).unwrap();
    let pending: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM pending_plugin_cleanup WHERE owner=?1",
            [machine["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, 0);
    db.execute(
        "INSERT INTO pending_plugin_cleanup(core,owner,work) VALUES(?1,?2,'\"Machine\"')",
        [core.as_str(), machine["id"].as_str().unwrap()],
    )
    .unwrap();

    let mut desk = Desktop::connect(&rig, "desk");
    let checked = desk.ok("machine.check", json!({"id":machine["id"]}));
    assert_eq!(checked["connection"], "online", "{checked}");
    troupe_testkit::blocking_sleep(Duration::from_secs(3));
    let claude = fs::read_to_string(rig.desk.root().join(".claude.json")).unwrap();
    assert!(claude.contains("troupe-one"), "{claude}");
    let trust: i64 = db
        .query_row(
            "SELECT (SELECT COUNT(*) FROM claude_trust)+(SELECT COUNT(*) FROM codex_trust)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(trust, 2);
    let works: Vec<String> = db
        .prepare("SELECT work FROM pending_plugin_cleanup WHERE owner=?1")
        .unwrap()
        .query_map([machine["id"].as_str().unwrap()], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(works, ["\"Machine\""]);
}
