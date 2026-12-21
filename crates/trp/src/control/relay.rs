use super::*;
use crate::protocol::{
    self, CLOSE, CREDIT, EOF, EXIT, FRAGMENT, Frame, OPEN, STDERR, STDIN, STDOUT, WINDOW,
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::unix::{OwnedReadHalf, OwnedWriteHalf},
    sync::Semaphore,
    time::Instant,
};
use troupe_contract::ids::MachineId;

pub(super) type Attach = (BufReader<OwnedReadHalf>, OwnedWriteHalf);
pub(super) type Link = mpsc::UnboundedSender<Relay>;

pub(super) enum Relay {
    Attach(Attach),
    Release(&'static str),
    ControlUpgrading(Vec<u8>),
}

const OFFLINE: &str = "Desktop client disconnected from control plane";
pub(super) const REPLACED: &str = "Desktop connection replaced";
pub(super) const REMOVED: &str = "Desktop Machine removed";
const DISCONNECTED: &str = "Desktop client lost connection to control plane";

pub(crate) fn connect_line(session: &str) -> String {
    format!(
        r#"sh -c 'p=$(command -v herdr-core) || p=$HOME/.local/bin/herdr-core; [ -x "$p" ] || {{ echo "herdr-core is not installed here" >&2; exit 127; }}; HC_SESSION={session} exec "$p" connect'"#
    )
}

fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

pub(super) fn via(data: &Path, machine: &MachineId) -> Result<String> {
    let exe = std::env::current_exe()?;
    let exe = exe.to_str().context("non-UTF8 trp path")?;
    let exe = exe.strip_suffix(" (deleted)").unwrap_or(exe);
    let data = data.to_str().context("non-UTF8 data directory")?;
    Ok(format!(
        "{} control relay {} {}",
        quote(exe),
        quote(data),
        quote(&machine.0)
    ))
}

pub(super) fn listen(state: Rc<RefCell<State>>, data: &Path) -> Result<()> {
    let listener = bind_private_socket(&data.join("relay.sock"), |path| UnixListener::bind(path))?;
    task::spawn_local(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    task::spawn_local(accept(state.clone(), stream));
                }
                Err(error) => {
                    eprintln!("relay socket: {error}");
                    time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    });
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    machine: String,
    line: String,
}

async fn accept(state: Rc<RefCell<State>>, stream: UnixStream) {
    let (read, write) = stream.into_split();
    let mut read = BufReader::new(read);
    let mut line = Vec::new();
    let hello = time::timeout(
        Duration::from_secs(5),
        (&mut read).take(64 * 1024).read_until(b'\n', &mut line),
    )
    .await;
    let link = match hello {
        Ok(Ok(_)) => match serde_json::from_slice::<Hello>(&line) {
            Ok(hello) if hello.line != connect_line(&crate::machine::session()) => {
                Err("Relay only accepts herdr-core connect")
            }
            Ok(hello) => {
                let state = state.borrow();
                match state.store.desktop_client(&hello.machine) {
                    Ok(Some(client)) => state
                        .relay_links
                        .get(&client)
                        .and_then(|links| links.last())
                        .map(|(_, link)| link.clone())
                        .ok_or(OFFLINE),
                    Ok(None) => Err("Desktop Machine no longer registered with control plane"),
                    Err(error) => {
                        eprintln!("relay lookup: {error:#}");
                        Err("Control plane cannot read desktop registration")
                    }
                }
            }
            Err(_) => Err("Invalid relay request"),
        },
        _ => Err("Invalid relay request"),
    };
    match link {
        Ok(link) => {
            if let Err(mpsc::error::SendError(Relay::Attach((_, write)))) =
                link.send(Relay::Attach((read, write)))
            {
                refuse(write, OFFLINE).await;
            }
        }
        Err(reason) => refuse(write, reason).await,
    }
}

async fn refuse(mut write: OwnedWriteHalf, reason: &str) {
    let _ = protocol::write_frame(&mut write, STDERR, 0, format!("{reason}\n").as_bytes()).await;
    let _ = protocol::write_frame(&mut write, EXIT, 0, &255u32.to_be_bytes()).await;
    let _ = write.shutdown().await;
}

pub(super) fn reconnect(route: String) {
    task::spawn_local(async move {
        let result = async {
            let mut peer = crate::hc::Peer::bounded(Duration::from_secs(10)).await?;
            for _ in 0..30 {
                let rows = peer.call("machine.list", json!({})).await?;
                let connected = rows["machines"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|m| m["name"] == route.as_str() && m["state"] == "connected");
                if !connected {
                    break;
                }
                time::sleep(Duration::from_millis(100)).await;
            }
            peer.call("machine.connect", json!({ "machine": route }))
                .await
        }
        .await;
        if let Err(error) = result {
            eprintln!("reconnect desktop {route}: {error:#}");
        }
    });
}

enum Down {
    Output(bool, Vec<u8>),
    Exit(u8),
    Refuse(&'static str),
}

pub(super) enum Up {
    Stdin(u32, Vec<u8>),
    Eof(u32),
    Gone(u32),
    Delivered(u32, usize),
}

struct Channel {
    credit: Arc<Semaphore>,
    sent: usize,
    received: usize,
    owed: usize,
    deadline: Option<Instant>,
    down: mpsc::UnboundedSender<Down>,
    reader: task::JoinHandle<()>,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

pub(super) struct Channels {
    next: u32,
    turn: u32,
    open: BTreeMap<u32, Channel>,
    control: VecDeque<Vec<u8>>,
    data: VecDeque<(u32, Vec<u8>)>,
    up: mpsc::UnboundedSender<Up>,
}

impl Channels {
    pub fn new(up: mpsc::UnboundedSender<Up>) -> Self {
        Self {
            next: 0,
            turn: 0,
            open: BTreeMap::new(),
            control: VecDeque::new(),
            data: VecDeque::new(),
            up,
        }
    }

    pub fn attach(&mut self, (read, write): Attach) -> Result<()> {
        self.next = self
            .next
            .checked_add(1)
            .context("relay channels exhausted")?;
        let id = self.next;
        let credit = Arc::new(Semaphore::new(WINDOW));
        let (down, outputs) = mpsc::unbounded_channel();
        task::spawn_local(deliver(write, outputs, self.up.clone(), id));
        let reader = task::spawn_local(forward(read, credit.clone(), self.up.clone(), id));
        self.open.insert(
            id,
            Channel {
                credit,
                sent: 0,
                received: 0,
                owed: 0,
                deadline: None,
                down,
                reader,
            },
        );
        self.control.push_back(protocol::encode(OPEN, 0, id, &[]));
        Ok(())
    }

    pub fn up(&mut self, up: Up) {
        match up {
            Up::Stdin(id, bytes) if self.open.contains_key(&id) => self
                .data
                .push_back((id, protocol::encode(STDIN, 0, id, &bytes))),
            Up::Eof(id) if self.open.contains_key(&id) => {
                self.data.push_back((id, protocol::encode(EOF, 0, id, &[])))
            }
            Up::Gone(id) if self.open.contains_key(&id) => {
                self.control.push_back(protocol::encode(CLOSE, 0, id, &[]));
                self.release(id);
            }
            Up::Delivered(id, n) => {
                if let Some(channel) = self.open.get_mut(&id) {
                    channel.owed += n;
                    channel
                        .deadline
                        .get_or_insert_with(|| Instant::now() + Duration::from_millis(10));
                }
            }
            _ => {}
        }
    }

    pub fn incoming(&mut self, frame: Frame) -> Result<()> {
        let id = match &frame {
            Frame::Credit { channel, .. }
            | Frame::Output { channel, .. }
            | Frame::Exit { channel, .. }
            | Frame::Close { channel } => *channel,
            Frame::Rpc { .. } => anyhow::bail!("RPC on a relay channel"),
        };
        ensure!(id <= self.next, "frame for unopened relay channel {id}");
        let Some(channel) = self.open.get_mut(&id) else {
            return Ok(());
        };
        match frame {
            Frame::Credit { amount, .. } => {
                ensure!(
                    amount <= channel.sent,
                    "desktop returned excess relay credit"
                );
                channel.sent -= amount;
                channel.credit.add_permits(amount);
            }
            Frame::Output { stderr, bytes, .. } => {
                ensure!(
                    channel.received + bytes.len() <= WINDOW,
                    "desktop exceeded its relay window"
                );
                channel.received += bytes.len();
                let _ = channel.down.send(Down::Output(stderr, bytes));
            }
            Frame::Exit { code, .. } => {
                let _ = channel.down.send(Down::Exit(code));
                self.control.push_back(protocol::encode(CLOSE, 0, id, &[]));
                self.release(id);
            }
            Frame::Close { .. } | Frame::Rpc { .. } => {
                let _ = channel.down.send(Down::Refuse("Desktop ended relay"));
                self.release(id);
            }
        }
        Ok(())
    }

    pub fn release_all(&mut self, reason: &'static str) {
        for (id, channel) in std::mem::take(&mut self.open) {
            let _ = channel.down.send(Down::Refuse(reason));
            self.control.push_back(protocol::encode(CLOSE, 0, id, &[]));
        }
        self.data.clear();
    }

    pub fn return_credit(&mut self) {
        let now = Instant::now();
        for (id, channel) in self.open.iter_mut() {
            if channel.owed > 0
                && (channel.owed >= FRAGMENT || channel.deadline.is_some_and(|t| t <= now))
            {
                let amount = (channel.owed as u32).to_be_bytes();
                self.control
                    .push_back(protocol::encode(CREDIT, 0, *id, &amount));
                channel.received -= channel.owed;
                channel.owed = 0;
                channel.deadline = None;
            }
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.open.values().filter_map(|c| c.deadline).min()
    }

    pub async fn flush_control(&mut self, writer: &mut OwnedWriteHalf) -> Result<()> {
        while let Some(frame) = self.control.pop_front() {
            writer.write_all(&frame).await?;
        }
        Ok(())
    }

    pub fn has_data(&self) -> bool {
        !self.data.is_empty()
    }

    pub async fn send_data(&mut self, writer: &mut OwnedWriteHalf) -> Result<()> {
        let Some(frame) = self.next_data() else {
            return Ok(());
        };
        writer.write_all(&frame).await?;
        Ok(())
    }

    fn next_data(&mut self) -> Option<Vec<u8>> {
        let ids = self.data.iter().map(|(id, _)| *id);
        let id = ids
            .clone()
            .filter(|id| *id > self.turn)
            .min()
            .or_else(|| ids.min())?;
        let index = self.data.iter().position(|(channel, _)| *channel == id)?;
        let (_, frame) = self.data.remove(index)?;
        self.turn = id;
        if let Some(channel) = self.open.get_mut(&id) {
            channel.sent += frame.len() - protocol::HEADER;
        }
        Some(frame)
    }

    fn release(&mut self, id: u32) {
        self.open.remove(&id);
        self.data.retain(|(channel, _)| *channel != id);
    }
}

async fn forward(
    mut read: BufReader<OwnedReadHalf>,
    credit: Arc<Semaphore>,
    up: mpsc::UnboundedSender<Up>,
    id: u32,
) {
    let mut ended = false;
    loop {
        match protocol::read_raw(&mut read).await {
            Ok(Some((STDIN, bytes))) if !ended && !bytes.is_empty() => {
                let Ok(permit) = credit.acquire_many(bytes.len() as u32).await else {
                    return;
                };
                permit.forget();
                if up.send(Up::Stdin(id, bytes)).is_err() {
                    return;
                }
            }
            Ok(Some((EOF, bytes))) if !ended && bytes.is_empty() => {
                ended = true;
                if up.send(Up::Eof(id)).is_err() {
                    return;
                }
            }
            _ => {
                let _ = up.send(Up::Gone(id));
                return;
            }
        }
    }
}

async fn deliver(
    mut write: OwnedWriteHalf,
    mut down: mpsc::UnboundedReceiver<Down>,
    up: mpsc::UnboundedSender<Up>,
    id: u32,
) {
    let reason = loop {
        match down.recv().await {
            Some(Down::Output(stderr, bytes)) => {
                let kind = if stderr { STDERR } else { STDOUT };
                let _ = protocol::write_frame(&mut write, kind, 0, &bytes).await;
                let _ = up.send(Up::Delivered(id, bytes.len()));
            }
            Some(Down::Exit(code)) => {
                let _ = protocol::write_frame(&mut write, EXIT, 0, &u32::from(code).to_be_bytes())
                    .await;
                let _ = write.shutdown().await;
                return;
            }
            Some(Down::Refuse(reason)) => break reason,
            None => break DISCONNECTED,
        }
    };
    refuse(write, reason).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_data_takes_turns_by_channel_and_keeps_each_channels_order() {
        let mut channels = Channels::new(mpsc::unbounded_channel().0);
        for (id, kind, byte) in [
            (1, STDIN, b'a'),
            (1, STDIN, b'b'),
            (1, EOF, 0),
            (2, STDIN, b'c'),
            (2, STDIN, b'd'),
            (3, STDIN, b'e'),
        ] {
            let payload = if kind == EOF { vec![] } else { vec![byte] };
            channels
                .data
                .push_back((id, protocol::encode(kind, 0, id, &payload)));
        }
        let sent: Vec<(u32, u8, Vec<u8>)> = std::iter::from_fn(|| channels.next_data())
            .map(|f| {
                let id = u32::from_be_bytes(f[4..8].try_into().unwrap());
                (id, f[1], f[protocol::HEADER..].to_vec())
            })
            .collect();
        assert_eq!(
            sent,
            [
                (1, STDIN, b"a".to_vec()),
                (2, STDIN, b"c".to_vec()),
                (3, STDIN, b"e".to_vec()),
                (1, STDIN, b"b".to_vec()),
                (2, STDIN, b"d".to_vec()),
                (1, EOF, vec![]),
            ]
        );
        channels
            .data
            .push_back((2, protocol::encode(STDIN, 0, 2, b"f")));
        channels
            .data
            .push_back((1, protocol::encode(STDIN, 0, 1, b"g")));
        assert_eq!(
            channels.next_data().map(|f| f[4..8].to_vec()),
            Some(2u32.to_be_bytes().to_vec())
        );
    }
}
