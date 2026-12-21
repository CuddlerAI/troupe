use anyhow::{Context, Result, bail, ensure};
use serde_json::json;
use std::{
    io::{self, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    process::ExitCode,
    thread,
};

use crate::protocol::{EOF, EXIT, FRAGMENT, HEADER, STDERR, STDIN, STDOUT, encode};

pub fn run(data: &Path, machine: &str, line: &str) -> ExitCode {
    match bridge(data, machine, line) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("trp relay: {error:#}");
            ExitCode::from(255)
        }
    }
}

fn frame(writer: &mut impl Write, kind: u8, data: &[u8]) -> io::Result<()> {
    writer.write_all(&encode(kind, 0, 0, data))
}

fn bridge(data: &Path, machine: &str, line: &str) -> Result<u8> {
    let socket =
        UnixStream::connect(data.join("relay.sock")).context("Cannot connect to control plane")?;
    let mut upstream = socket.try_clone()?;
    writeln!(upstream, "{}", json!({"machine": machine, "line": line}))?;
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        let mut buf = [0u8; FRAGMENT];
        loop {
            match input.read(&mut buf) {
                Ok(0) | Err(_) => {
                    let _ = frame(&mut upstream, EOF, &[]);
                    return;
                }
                Ok(n) => {
                    if frame(&mut upstream, STDIN, &buf[..n]).is_err() {
                        return;
                    }
                }
            }
        }
    });
    let mut downstream = BufReader::new(socket);
    loop {
        let mut head = [0u8; HEADER];
        if downstream.read_exact(&mut head).is_err() {
            bail!("Control plane disconnected relay");
        }
        ensure!(head[0] == 1, "Invalid relay frame from control plane");
        let size = u32::from_be_bytes(head[8..].try_into()?) as usize;
        ensure!(size <= FRAGMENT, "Invalid relay frame from control plane");
        let mut payload = vec![0; size];
        downstream.read_exact(&mut payload)?;
        match head[1] {
            STDOUT => {
                let mut out = io::stdout().lock();
                out.write_all(&payload)?;
                out.flush()?;
            }
            STDERR => io::stderr().lock().write_all(&payload)?,
            EXIT if size == 4 => {
                let code = u32::from_be_bytes(payload.try_into().expect("4 bytes"));
                return u8::try_from(code).context("Invalid exit code from control plane");
            }
            _ => bail!("Invalid relay frame from control plane"),
        }
    }
}
