use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{env, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    net::UnixStream,
};

pub const WINDOW: usize = 20;
pub(crate) const DEFAULT_SESSION: &str = "troupe";

pub fn state_home() -> Result<PathBuf> {
    Ok(env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or(home()?.join(".local/state")))
}
fn home() -> Result<PathBuf> {
    Ok(PathBuf::from(env::var_os("HOME").context("HOME is unset")?))
}
fn session_env(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.is_empty())
}

pub(crate) fn socket_override() -> Option<PathBuf> {
    let path = env::var_os("HC_SOCKET").filter(|p| !p.is_empty())?;
    session_env("TROUPE_HC_SESSION")
        .is_none_or(|name| session_env("HC_SESSION") == Some(name))
        .then(|| path.into())
}

pub(crate) fn socket_path() -> Result<PathBuf> {
    if let Some(path) = socket_override() {
        return Ok(path);
    }
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or(home()?.join(".config"))
        .join("herdr-core/config.toml");
    #[derive(Deserialize)]
    struct SocketConfig {
        socket: Option<PathBuf>,
    }
    if session_env("TROUPE_HC_SESSION").is_none()
        && session_env("HC_SESSION").is_none()
        && let Ok(s) = std::fs::read_to_string(config)
        && let Some(path) = toml::from_str::<SocketConfig>(&s)?.socket
    {
        return Ok(path);
    }
    session_socket_path(&session())
}

pub(crate) fn session_socket_path(session: &str) -> Result<PathBuf> {
    ensure!(
        !session.is_empty() && !session.contains('/') && session != "." && session != "..",
        "invalid hc session"
    );
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            let dir = PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw()));
            dir.is_dir().then_some(dir)
        });
    let dir = match runtime {
        Some(dir) => dir.join("herdr-core"),
        None => state_home()?.join("herdr-core").join(session),
    };
    Ok(dir.join(format!("{session}.sock")))
}

pub(crate) fn session() -> String {
    session_env("TROUPE_HC_SESSION")
        .or_else(|| session_env("HC_SESSION"))
        .unwrap_or_else(|| DEFAULT_SESSION.into())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub seq: u64,
    pub token: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u8>,
    pub kind: String,
    pub data: Value,
}

impl Entry {
    pub fn generation(&self) -> u64 {
        self.token
            .split_once('.')
            .and_then(|(n, _)| u64::from_str_radix(n, 16).ok())
            .unwrap_or(0)
    }
}

#[derive(Default, Deserialize)]
pub struct Doc {
    pub version: u64,
    pub value: Option<Vec<Entry>>,
}
impl Doc {
    pub fn entries(&self) -> &[Entry] {
        self.value.as_deref().unwrap_or_default()
    }
    pub fn accepts(&self, entry: &Entry) -> Result<bool> {
        if self.entries().is_empty() {
            if entry.kind != "reply"
                && let Some(through) = crate::retirement::through(&pane()?)?
            {
                return Ok(entry.generation() > through);
            }
            return Ok(self.version == 0 || self.value.is_some());
        }
        Ok(self
            .entries()
            .iter()
            .all(|e| e.generation() <= entry.generation()))
    }
    pub fn contains(&self, entry: &Entry) -> bool {
        entry.request_id.is_some()
            && self.entries().iter().any(|e| {
                e.token == entry.token && e.request_id == entry.request_id && e.kind == entry.kind
            })
    }
}

pub fn terminal_ready(status: &Value) -> bool {
    status["state"] == "live" && status["reported"] == true
}

pub struct Peer {
    core_id: Option<String>,
    io_timeout: Option<std::time::Duration>,
    poisoned: bool,
    lines: Lines<BufReader<UnixStream>>,
}
async fn with_hc_timeout<T>(
    limit: Duration,
    operation: &str,
    request: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::time::timeout(limit, request).await.map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!(
                "{operation} timed out. hc did not respond within {} seconds. Check hc service status, target Machine connectivity and load.",
                limit.as_secs_f64()
            ),
        )
    })?
}
impl Peer {
    pub async fn connect() -> Result<Self> {
        let stream = UnixStream::connect(socket_path()?)
            .await
            .context("connect to hc")?;
        Ok(Self::from_stream(stream))
    }
    pub(crate) fn from_stream(stream: UnixStream) -> Self {
        Self {
            core_id: None,
            io_timeout: None,
            poisoned: false,
            lines: BufReader::new(stream).lines(),
        }
    }
    pub async fn bounded(limit: Duration) -> Result<Self> {
        Self::connect_with_timeout(limit, Self::connect()).await
    }
    async fn connect_with_timeout(
        limit: Duration,
        connect: impl Future<Output = Result<Self>>,
    ) -> Result<Self> {
        let mut peer = with_hc_timeout(limit, "Connecting to hc", connect).await?;
        peer.set_io_timeout(limit);
        Ok(peer)
    }
    pub fn set_io_timeout(&mut self, duration: std::time::Duration) {
        self.io_timeout = Some(duration);
    }
    pub async fn local_core_id(&mut self) -> Result<&str> {
        if self.core_id.is_none() {
            let status = self.call("server.status", json!({})).await?;
            self.core_id = Some(
                status["core"]["id"]
                    .as_str()
                    .context("missing hc core ID")?
                    .to_owned(),
            );
        }
        self.core_id.as_deref().context("missing hc core ID")
    }
    async fn read(&mut self) -> Result<Value> {
        let line = self.lines.next_line().await?.context("hc disconnected")?;
        Ok(serde_json::from_str(&line)?)
    }
    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        if matches!(method, "terminal.run" | "machine.exec")
            && let Some(control_id) = ["TRP_LAUNCH_CONTROL_ID", "TROUPE_CONTROL_ID"]
                .iter()
                .find_map(|name| params["env"][*name].as_str().filter(|id| !id.is_empty()))
        {
            let probe = json!({"on":params["on"],"argv":["trp","check-control-id",control_id]});
            let result = self.call_inner("machine.exec", probe).await?;
            ensure!(
                result["code"] == 0,
                "Upgrade trp on the target Machine to support control plane instance isolation"
            );
        }
        self.call_inner(method, params).await
    }
    async fn call_inner(&mut self, method: &str, mut params: Value) -> Result<Value> {
        let trp_path = if params["on"].is_string() {
            r#"export PATH="$HOME/.local/bin:$HOME/.local/share/troupe/bin:$PATH"; exec "$@""#
        } else {
            r#"export PATH="$HOME/.local/share/troupe/bin:$HOME/.local/bin:$PATH"; exec "$@""#
        };
        if matches!(method, "terminal.run" | "machine.exec")
            && let Some(argv) = params.get_mut("argv").and_then(Value::as_array_mut)
            && argv.first().and_then(Value::as_str) == Some("trp")
        {
            argv.splice(..0, ["sh", "-c", trp_path, "sh"].map(Value::from));
        }
        match self.io_timeout {
            Some(limit) => with_hc_timeout(limit, method, self.exchange(method, params)).await,
            None => self.exchange(method, params).await,
        }
    }
    async fn exchange(&mut self, method: &str, params: Value) -> Result<Value> {
        ensure!(
            !self.poisoned,
            "Incomplete hc request invalidated the connection. Recreate the Peer."
        );
        let mut bytes =
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))?;
        bytes.push(b'\n');
        self.poisoned = true;
        self.lines.get_mut().get_mut().write_all(&bytes).await?;
        let value = self.read().await?;
        self.poisoned = false;
        if let Some(err) = value.get("error") {
            let kind = err["data"]["kind"].as_str().unwrap_or("unknown");
            return Err(HcError {
                input_unsettled: method == "terminal.send"
                    && kind == "unavailable"
                    && err["message"].as_str().is_some_and(|msg| {
                        msg.ends_with("is still starting: its output has not settled")
                    })
                    && err["data"]["hint"]
                        .as_str()
                        .is_some_and(|hint| hint.starts_with("nothing was typed;")),
                method: method.to_owned(),
                kind: kind.to_owned(),
            }
            .into());
        }
        value.get("result").cloned().context("missing hc result")
    }
    pub async fn get(&mut self, name: &str, on: Option<&str>) -> Result<Doc> {
        Ok(serde_json::from_value(
            self.call("doc.get", json!({"name":name,"on":on})).await?,
        )?)
    }
    pub async fn set(
        &mut self,
        name: &str,
        on: Option<&str>,
        version: u64,
        value: Value,
    ) -> Result<u64> {
        self.call(
            "doc.set",
            json!({"name":name,"on":on,"version":version,"value":value}),
        )
        .await?["version"]
            .as_u64()
            .context("missing doc version")
    }
    pub async fn subscribe(pattern: &str) -> Result<Self> {
        let mut peer = Self::connect().await?;
        peer.call("events.subscribe", json!({"docs":[pattern]}))
            .await?;
        Ok(peer)
    }
    pub async fn next_event(&mut self) -> Result<Value> {
        self.read().await
    }
    pub async fn notification(&mut self) -> Result<Notice> {
        loop {
            if let Some(n) = self.notification_with_heartbeat().await? {
                return Ok(n);
            }
        }
    }
    pub async fn notification_with_heartbeat(&mut self) -> Result<Option<Notice>> {
        let value = self.read().await?;
        let params = &value["params"];
        match value["method"].as_str() {
            Some("missed") => Ok(Some(Notice::Refresh)),
            Some("event") if params["type"] == "doc" => Ok(Some(Notice::Changed {
                name: params["data"]["name"]
                    .as_str()
                    .context("missing doc name")?
                    .into(),
                on: params["machine"].as_str().map(str::to_owned),
            })),
            _ => Ok(None),
        }
    }

    pub async fn append(
        &mut self,
        name: &str,
        on: Option<&str>,
        doc: &mut Doc,
        entry: &Entry,
    ) -> Result<()> {
        loop {
            ensure!(doc.accepts(entry)?, "doc launch retired");
            if doc.contains(entry) {
                return Ok(());
            }
            let mut entries = doc.entries().to_vec();
            let mut next = entry.clone();
            next.seq = entries
                .last()
                .map_or(0, |e| e.seq)
                .max(doc.version)
                .checked_add(1)
                .context("doc sequence exhausted")?;
            entries.push(next);
            if entries.len() > WINDOW {
                let obsolete = if entry.slot.is_some() {
                    entries[..WINDOW].iter().enumerate().position(|(i, old)| {
                        old.token != entry.token
                            || old.slot.is_none()
                            || entries[i + 1..].iter().any(|new| new.slot == old.slot)
                    })
                } else {
                    None
                };
                entries.remove(obsolete.unwrap_or(0));
            }
            match self
                .set(name, on, doc.version, serde_json::to_value(&entries)?)
                .await
            {
                Ok(version) => {
                    *doc = Doc {
                        version,
                        value: Some(entries),
                    };
                    return Ok(());
                }
                Err(e) if kind(&e) == Some("conflict") => {}
                Err(e) if kind(&e) == Some("unavailable") && entry.request_id.is_some() => {}
                Err(e) => return Err(e),
            }
            *doc = self.get(name, on).await?;
        }
    }
}
#[derive(Clone)]
pub enum Notice {
    Refresh,
    Changed { name: String, on: Option<String> },
}
pub(crate) fn input_unsettled(e: &anyhow::Error) -> bool {
    e.downcast_ref::<HcError>()
        .is_some_and(|e| e.input_unsettled)
}

pub(crate) fn send_finished(e: &anyhow::Error) -> bool {
    e.downcast_ref::<HcError>()
        .is_some_and(|e| e.method == "terminal.send" && e.kind == "finished")
}

#[derive(Debug)]
struct HcError {
    input_unsettled: bool,
    method: String,
    kind: String,
}
impl std::fmt::Display for HcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "hc {}: {}", self.method, self.kind)
    }
}
impl std::error::Error for HcError {}
pub(crate) fn kind(e: &anyhow::Error) -> Option<&str> {
    e.downcast_ref::<HcError>().map(|e| e.kind.as_str())
}

pub(crate) fn file_not_found(error: &anyhow::Error) -> bool {
    kind(error) == Some("not_found")
        || error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        || error.to_string().contains("No such file")
}

pub fn doc_name(control_id: &str, pane: &str, suffix: char) -> String {
    if control_id.is_empty() {
        format!("trp.{pane}.{suffix}")
    } else {
        format!("trp.{control_id}.{pane}.{suffix}")
    }
}

pub fn pane() -> Result<String> {
    let pane = env::var("TROUPE_PANE")?;
    validate_pane(&pane)?;
    Ok(pane)
}
pub fn validate_pane(pane: &str) -> Result<()> {
    if pane.is_empty()
        || pane.len() > 8
        || !pane
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
    {
        bail!("invalid TROUPE_PANE");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn old_worker_rejects_scoped_launch_and_retirement_but_serves_legacy_routes() -> Result<()>
    {
        use std::os::unix::fs::PermissionsExt;
        use troupe_testkit::HcSession;

        let core = HcSession::start()?;
        let bin = core.root().join(".local/share/troupe/bin");
        std::fs::create_dir_all(&bin)?;
        let worker = bin.join("trp");
        std::fs::write(
            &worker,
            "#!/bin/sh\ncase \"$1\" in\nretire-docs) printf %s \"$3\" > \"$HOME/retirement\" ;;\nread-hook) [ \"$#\" = 4 ] || exit 2; printf 'true' ;;\n*) exit 2 ;;\nesac\n",
        )?;
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o700))?;
        let retirement = core.root().join("retirement");
        std::fs::write(&retirement, "6")?;
        let mut peer = Peer::from_stream(UnixStream::connect(core.socket()).await?);
        peer.set_io_timeout(Duration::from_secs(5));
        let id = "0123456789abcdef";
        for (method, params) in [
            (
                "terminal.run",
                json!({"argv":["trp","role-exec","codex"],"env":{"TRP_LAUNCH_CONTROL_ID":id}}),
            ),
            (
                "machine.exec",
                json!({"argv":["trp","retire-docs","b","1"],"env":{"TROUPE_CONTROL_ID":id}}),
            ),
        ] {
            let error = peer.call(method, params).await.unwrap_err();
            assert!(error.to_string().contains("Upgrade"), "{error}");
        }
        assert_eq!(std::fs::read_to_string(&retirement)?, "6");
        let body = "0123456789abcdef0123456789abcdef";
        let error = crate::hook_body::fetch(&mut peer, None, "b", body, id)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Upgrade"), "{error}");
        assert_eq!(
            crate::hook_body::fetch(&mut peer, None, "b", body, "").await?,
            json!(true)
        );
        let legacy = peer
            .call(
                "machine.exec",
                json!({"argv":["trp","retire-docs","b","7"],"env":{"TROUPE_CONTROL_ID":""}}),
            )
            .await?;
        assert_eq!(legacy["code"], 0);
        assert_eq!(std::fs::read_to_string(&retirement)?, "7");
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn local_and_remote_cores_find_trp_with_a_minimal_path() -> Result<()> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use std::os::unix::fs::symlink;
        use troupe_testkit::HcSession;

        let local = HcSession::start()?;
        let remote = HcSession::start()?;
        let _registration = local.add_remote("worker", &remote)?;
        let mut peer = Peer::from_stream(UnixStream::connect(local.socket()).await?);
        peer.set_io_timeout(Duration::from_secs(10));
        let service_bin = ".local/share/troupe/bin";
        let worker_bin = ".local/bin";
        for (on, machine, preferred, fallback) in [
            (None, &local, service_bin, worker_bin),
            (Some("worker"), &remote, worker_bin, service_bin),
        ] {
            let preferred = machine.root().join(preferred);
            let fallback = machine.root().join(fallback);
            let params = json!({
                "on": on,
                "argv": ["trp", "-c", r#"command -v trp; printf '%s\n' "$1" "$MARK" "$PATH"; exit 23"#, "trp", "two words; $HOME"],
                "env": {"MARK":"caller value","PATH":"/usr/bin:/bin"}
            });
            std::fs::create_dir_all(&fallback)?;
            symlink("/bin/false", fallback.join("trp"))?;
            let result = peer.call("machine.exec", params.clone()).await?;
            let stderr = STANDARD.decode(result["stderr"].as_str().unwrap())?;
            assert_eq!(result["code"], 1, "{}", String::from_utf8_lossy(&stderr));

            std::fs::create_dir_all(&preferred)?;
            let trp = preferred.join("trp");
            symlink("/bin/sh", &trp)?;
            let result = peer.call("machine.exec", params).await?;
            let stderr = STANDARD.decode(result["stderr"].as_str().unwrap())?;
            assert_eq!(result["code"], 23, "{}", String::from_utf8_lossy(&stderr));
            let stdout = STANDARD.decode(result["stdout"].as_str().unwrap())?;
            assert_eq!(
                String::from_utf8(stdout)?,
                format!(
                    "{}\ntwo words; $HOME\ncaller value\n{}:{}:/usr/bin:/bin\n",
                    trp.display(),
                    preferred.display(),
                    fallback.display()
                )
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn peer_rejects_a_late_reply_after_timeout_but_allows_rpc_errors() -> Result<()> {
        let (client, mut server) = UnixStream::pair()?;
        let mut peer = Peer::from_stream(client);
        server
            .write_all(b"{\"id\":1,\"error\":{\"data\":{\"kind\":\"not_found\"}}}\n")
            .await?;
        let error = peer.call("terminal.get", json!({})).await.unwrap_err();
        assert_eq!(kind(&error), Some("not_found"));
        peer.set_io_timeout(Duration::from_millis(20));
        let timeout = peer.call("terminal.kill", json!({})).await.unwrap_err();
        assert_eq!(
            timeout.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::TimedOut
        );
        server.write_all(b"{\"id\":1,\"result\":{}}\n").await?;
        let error = peer.call("terminal.rm", json!({})).await.unwrap_err();
        assert!(error.to_string().contains("Recreate the Peer"), "{error}");
        Ok(())
    }

    #[tokio::test]
    async fn peer_requires_reconnect_after_eof() -> Result<()> {
        let (client, mut server) = UnixStream::pair()?;
        let mut peer = Peer::from_stream(client);
        server.shutdown().await?;
        let error = peer.call("terminal.get", json!({})).await.unwrap_err();
        assert!(error.to_string().contains("hc disconnected"), "{error}");
        let error = peer.call("terminal.get", json!({})).await.unwrap_err();
        assert!(error.to_string().contains("Recreate the Peer"), "{error}");
        Ok(())
    }

    #[tokio::test]
    async fn connecting_to_an_unresponsive_hc_reports_the_timeout() {
        let error = Peer::connect_with_timeout(Duration::from_millis(1), std::future::pending())
            .await
            .err()
            .unwrap();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::TimedOut
        );
        assert_eq!(
            format!("{error:#}"),
            "Connecting to hc timed out. hc did not respond within 0.001 seconds. Check hc service status, target Machine connectivity and load."
        );
    }
}
