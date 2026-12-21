use std::process::ExitCode;

#[cfg(target_os = "linux")]
fn run() -> std::io::Result<u8> {
    use std::{env, ffi::OsString, io};
    use troupe_testkit::HcSession;

    let mut args = env::args_os().skip(1).peekable();
    let mut names = Vec::new();
    while args.peek().is_some_and(|a| a == "--remote") {
        args.next();
        let name = args
            .next()
            .and_then(|n| n.into_string().ok())
            .ok_or_else(|| io::Error::other("--remote needs a machine name"))?;
        names.push(name);
    }
    if args.peek().is_some_and(|a| a == "--") {
        args.next();
    }
    let program = args.next().ok_or_else(|| {
        io::Error::other("usage: with-hc [--remote NAME]... [--] PROGRAM [ARGS]...")
    })?;
    let rest: Vec<OsString> = args.collect();
    let creator = env::var("TP_HC_FIXTURE_CREATOR")
        .unwrap_or_else(|_| format!("with-hc {}", program.to_string_lossy()));
    let local = HcSession::start_for(&creator)?;
    let remotes = names
        .iter()
        .map(|_| HcSession::start_for(&creator))
        .collect::<io::Result<Vec<_>>>()?;
    let routes = names
        .iter()
        .zip(&remotes)
        .map(|(name, remote)| local.add_remote(name, remote))
        .collect::<io::Result<Vec<_>>>()?;
    let described: Vec<_> = names
        .iter()
        .zip(&remotes)
        .map(|(name, remote)| {
            serde_json::json!({"name": name, "session": remote.name(), "pid": remote.pid(),
                "socket": remote.socket()})
        })
        .collect();
    let status = local
        .command(program)
        .args(rest)
        .current_dir(env::current_dir()?)
        .env(
            "TP_HC_REMOTES",
            serde_json::Value::from(described).to_string(),
        )
        .status()?;
    drop(routes);
    for remote in remotes {
        remote.close()?;
    }
    local.close()?;
    Ok(status.code().unwrap_or(1) as u8)
}

#[cfg(not(target_os = "linux"))]
fn run() -> std::io::Result<u8> {
    Err(std::io::Error::other("the hc fixture runs on Linux only"))
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("with-hc: {e}");
            ExitCode::from(2)
        }
    }
}
