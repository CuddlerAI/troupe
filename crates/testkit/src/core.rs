use rustix::net::{
    AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with, sockopt,
};
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::{Duration, Instant},
};

pub const GRACE: Duration = Duration::from_secs(2);

pub struct Peer {
    stream: UnixStream,
    pub pid: u32,
}

impl Peer {
    pub fn connect(path: &Path) -> io::Result<Self> {
        let socket = socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        connect(&socket, &SocketAddrUnix::new(path)?)?;
        let pid = sockopt::socket_peercred(&socket)?
            .pid
            .as_raw_nonzero()
            .get() as u32;
        let stream = UnixStream::from(socket);
        stream.set_nonblocking(false)?;
        Ok(Self { stream, pid })
    }

    pub fn call(&mut self, method: &str, params: Value) -> io::Result<Value> {
        self.stream.set_write_timeout(Some(GRACE))?;
        let req = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        writeln!(self.stream, "{req}")?;
        let deadline = Instant::now() + GRACE;
        let mut line = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            let left = deadline
                .checked_duration_since(Instant::now())
                .filter(|t| !t.is_zero())
                .ok_or(io::ErrorKind::TimedOut)?;
            self.stream.set_read_timeout(Some(left))?;
            let count = self.stream.read(&mut chunk)?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            line.extend_from_slice(&chunk[..count]);
            if line.ends_with(b"\n") {
                break;
            }
        }
        let reply: Value = serde_json::from_slice(&line)?;
        reply
            .get("result")
            .cloned()
            .ok_or_else(|| io::Error::other(format!("{method}: {reply}")))
    }
}
