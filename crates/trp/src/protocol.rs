use anyhow::{Result, ensure};
use std::{collections::VecDeque, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::unix::{OwnedReadHalf, OwnedWriteHalf},
    time::Instant,
};

pub const HEADER: usize = 12;
pub const FRAGMENT: usize = 16_384;
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;
pub const WINDOW: usize = 65_536;

pub const OPEN: u8 = 1;
pub const STDIN: u8 = 2;
pub const STDOUT: u8 = 3;
pub const STDERR: u8 = 4;
pub const EOF: u8 = 5;
pub const EXIT: u8 = 6;
pub const CLOSE: u8 = 7;
pub const CREDIT: u8 = 8;

pub enum Frame {
    Rpc {
        end: bool,
        bytes: Vec<u8>,
    },
    Credit {
        channel: u32,
        amount: usize,
    },
    Output {
        channel: u32,
        stderr: bool,
        bytes: Vec<u8>,
    },
    Exit {
        channel: u32,
        code: u8,
    },
    Close {
        channel: u32,
    },
}
pub async fn read(reader: &mut OwnedReadHalf) -> Result<Frame> {
    let mut head = [0u8; HEADER];
    reader.read_exact(&mut head).await?;
    ensure!(head[0] == 1 && head[3] == 0, "invalid frame header");
    let channel = u32::from_be_bytes(head[4..8].try_into()?);
    let size = u32::from_be_bytes(head[8..].try_into()?) as usize;
    match (head[1], channel) {
        (0, 0) => {
            ensure!(
                head[2] & !3 == 0 && (1..=FRAGMENT).contains(&size),
                "invalid RPC fragment"
            );
            Ok(Frame::Rpc {
                end: head[2] & 1 == 1,
                bytes: payload(reader, size).await?,
            })
        }
        (CREDIT, _) => {
            ensure!(head[2] == 0 && size == 4, "invalid CREDIT");
            let amount =
                u32::from_be_bytes(payload(reader, size).await?.try_into().expect("4 bytes"))
                    as usize;
            ensure!(amount > 0 && amount <= WINDOW, "invalid credit amount");
            Ok(Frame::Credit { channel, amount })
        }
        (STDOUT | STDERR, 1..) => {
            ensure!(
                head[2] == 0 && (1..=FRAGMENT).contains(&size),
                "invalid relay output"
            );
            Ok(Frame::Output {
                channel,
                stderr: head[1] == STDERR,
                bytes: payload(reader, size).await?,
            })
        }
        (EXIT, 1..) => {
            ensure!(head[2] == 0 && size == 4, "invalid EXIT");
            let code =
                u32::from_be_bytes(payload(reader, size).await?.try_into().expect("4 bytes"));
            ensure!(code <= 255, "invalid exit status");
            Ok(Frame::Exit {
                channel,
                code: code as u8,
            })
        }
        (CLOSE, 1..) => {
            ensure!(head[2] == 0 && size == 0, "invalid CLOSE");
            Ok(Frame::Close { channel })
        }
        _ => anyhow::bail!("unexpected frame kind {} on channel {channel}", head[1]),
    }
}

async fn payload(reader: &mut OwnedReadHalf, size: usize) -> Result<Vec<u8>> {
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await?;
    Ok(bytes)
}

pub fn encode(kind: u8, flags: u8, channel: u32, data: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(HEADER + data.len());
    frame.extend([1, kind, flags, 0]);
    frame.extend(channel.to_be_bytes());
    frame.extend((data.len() as u32).to_be_bytes());
    frame.extend(data);
    frame
}

pub async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    kind: u8,
    channel: u32,
    data: &[u8],
) -> Result<()> {
    writer.write_all(&encode(kind, 0, channel, data)).await?;
    Ok(())
}

pub async fn read_raw(reader: &mut (impl AsyncRead + Unpin)) -> Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; HEADER];
    match reader.read_exact(&mut head).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    ensure!(
        head[0] == 1 && head[2] == 0 && head[3] == 0,
        "invalid relay frame"
    );
    let size = u32::from_be_bytes(head[8..].try_into()?) as usize;
    ensure!(size <= FRAGMENT, "relay frame too large");
    let mut bytes = vec![0; size];
    reader.read_exact(&mut bytes).await?;
    Ok(Some((head[1], bytes)))
}

async fn write(writer: &mut OwnedWriteHalf, kind: u8, flags: u8, data: &[u8]) -> Result<()> {
    writer.write_all(&encode(kind, flags, 0, data)).await?;
    Ok(())
}

pub struct Wire {
    assembling: Vec<u8>,
    owed: usize,
    pub credit_deadline: Option<Instant>,
    available: usize,
    pending: VecDeque<Vec<u8>>,
    queued_bytes: usize,
    offset: usize,
}
impl Default for Wire {
    fn default() -> Self {
        Self {
            assembling: vec![],
            owed: 0,
            credit_deadline: None,
            available: WINDOW,
            pending: VecDeque::new(),
            queued_bytes: 0,
            offset: 0,
        }
    }
}
impl Wire {
    pub fn accept(&mut self, frame: Frame) -> Result<Option<Vec<u8>>> {
        match frame {
            Frame::Credit { amount: n, .. } => {
                ensure!(self.available + n <= WINDOW, "peer returned excess credit");
                self.available += n;
            }
            Frame::Rpc { bytes, end } => {
                ensure!(
                    self.owed + bytes.len() <= WINDOW,
                    "peer exceeded its window"
                );
                ensure!(
                    self.assembling.len() + bytes.len() <= MAX_MESSAGE,
                    "RPC exceeds 16 MiB"
                );
                self.owed += bytes.len();
                self.credit_deadline
                    .get_or_insert_with(|| Instant::now() + Duration::from_millis(10));
                self.assembling.extend(bytes);
                if end {
                    return Ok(Some(std::mem::take(&mut self.assembling)));
                }
            }
            _ => anyhow::bail!("relay frame on channel zero"),
        }
        Ok(None)
    }
    pub fn enqueue(&mut self, bytes: Vec<u8>) -> Result<()> {
        ensure!(
            bytes.len() <= MAX_MESSAGE,
            "outgoing message exceeds 16 MiB"
        );
        ensure!(
            self.queued_bytes + bytes.len() <= 2 * MAX_MESSAGE,
            "client stopped consuming replies"
        );
        self.queued_bytes += bytes.len();
        self.pending.push_back(bytes);
        Ok(())
    }
    pub fn idle(&self) -> bool {
        self.pending.is_empty()
    }
    pub fn can_write(&self) -> bool {
        !self.idle() && self.available > 0
    }
    pub fn credit_due(&self) -> bool {
        self.owed >= FRAGMENT || self.credit_deadline.is_some_and(|t| t <= Instant::now())
    }
    pub async fn return_credit(&mut self, writer: &mut OwnedWriteHalf) -> Result<()> {
        write(writer, 8, 0, &(self.owed as u32).to_be_bytes()).await?;
        self.owed = 0;
        self.credit_deadline = None;
        Ok(())
    }
    pub async fn send_fragment(&mut self, writer: &mut OwnedWriteHalf) -> Result<()> {
        let bytes = self.pending.front().expect("writable message");
        let size = FRAGMENT.min(self.available).min(bytes.len() - self.offset);
        let end = self.offset + size;
        let last = end == bytes.len();
        write(writer, 0, u8::from(last), &bytes[self.offset..end]).await?;
        self.available -= size;
        self.queued_bytes -= size;
        self.offset = end;
        if last {
            self.pending.pop_front();
            self.offset = 0;
        }
        Ok(())
    }
}
