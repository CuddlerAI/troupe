use anyhow::{Context, Result, ensure};
use std::{
    env,
    io::{self, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};
use troupe_contract::config::PluginEndpoint;

pub const TIMEOUT_MARKER: &str = "__troupe_probe_timeout__";
pub const FAILURE_MARKER: &str = "__troupe_probe_failed__";

pub fn is_timeout(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("timeout") || text.contains("timed out") || text.contains("deadline has elapsed")
}

fn http(url: &str, headers: &std::collections::BTreeMap<String, String>) -> Result<u16> {
    let mut input = Vec::new();
    for (name, variable) in headers {
        let value = env::var(variable).context("Missing HTTP header variable")?;
        ensure!(
            !value.chars().any(char::is_control),
            "Invalid HTTP header value"
        );
        let prefix = if name.eq_ignore_ascii_case("Authorization") {
            "Bearer "
        } else {
            ""
        };
        writeln!(input, "{name}: {prefix}{value}")?;
    }
    let max_time = if cfg!(test) { "1" } else { "4" };
    let mut child = Command::new("curl").args([
        "-q","--silent","--globoff","--proto","=http,https","--max-time",max_time,"--output","/dev/null","--write-out","%{http_code}",
        "--header","@-","--header","Content-Type: application/json","--header","Accept: application/json, text/event-stream",
        "--data-binary",r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"troupe","version":"1"}}}"#,
        "--url",url
    ]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let sent = child
        .stdin
        .take()
        .context("missing curl input")?
        .write_all(&input);
    let out = child.wait_with_output()?;
    sent?;
    let code: u16 = std::str::from_utf8(&out.stdout)?.parse()?;
    if out.status.code() == Some(28) && code == 0 {
        anyhow::bail!("Health check timed out");
    }
    ensure!(
        (100..600).contains(&code) && (out.status.success() || out.status.code() == Some(28)),
        "HTTP initialization failed"
    );
    Ok(code)
}

fn stdio(program: &str, args: &[String]) -> Result<()> {
    use rustix::process::{Pid, Signal, kill_process_group};
    let mut child = Command::new(program)
        .args(args)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let group = Pid::from_raw(child.id() as i32).context("missing MCP process")?;
    #[allow(clippy::disallowed_methods)]
    std::thread::sleep(Duration::from_millis(150));
    let status = child.try_wait();
    let _ = kill_process_group(group, Signal::KILL);
    child.wait()?;
    ensure!(status?.is_none(), "stdio MCP exited during startup");
    Ok(())
}

pub fn mcp(endpoint: &str) -> Result<()> {
    let endpoint: PluginEndpoint = serde_json::from_str(endpoint)?;
    let result = match endpoint {
        PluginEndpoint::Http { url, header_env } => {
            http(&url, &header_env).map(|code| code.to_string())
        }
        PluginEndpoint::Stdio { command, args } => stdio(&command, &args).map(|()| "ready".into()),
    };
    match result {
        Ok(output) => println!("{output}"),
        Err(error) => {
            let marker = if is_timeout(&format!("{error:#}")) {
                TIMEOUT_MARKER
            } else {
                FAILURE_MARKER
            };
            println!("{marker}");
        }
    }
    Ok(())
}

pub fn hosting(github: &str, gitlab: &str) -> Result<()> {
    use troupe_contract::domain::{HostingLogin, HostingTool, LoginStatus};
    let mut logins = Vec::new();
    for (tool, command, host) in [
        (HostingTool::Gh, "gh", github),
        (HostingTool::Glab, "glab", gitlab),
    ] {
        let status = if matches!(tool, HostingTool::Gh) {
            gh_auth_status(Path::new(command), host).map(|output| output.status)
        } else {
            auth_status(Path::new(command), host, false).map(|output| output.status)
        };
        let login = match status {
            Ok(s) if s.success() => LoginStatus::LoggedIn,
            Ok(s) if s.code() == Some(1) => LoginStatus::LoggedOut,
            _ => LoginStatus::Unknown,
        };
        logins.push(HostingLogin {
            tool,
            host: host.into(),
            status: login,
        });
    }
    println!("{}", serde_json::to_string(&logins)?);
    Ok(())
}

fn auth_status(command: &Path, host: &str, active: bool) -> io::Result<Output> {
    let mut probe = Command::new(command);
    probe.args(["auth", "status", "--hostname", host]);
    if active {
        probe.arg("--active");
    }
    let mut attempts = 0;
    loop {
        let result = probe
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .env("GH_PROMPT_DISABLED", "1")
            .env("GLAB_PROMPT_DISABLED", "1")
            .env("NO_COLOR", "1")
            .output();
        match result {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 3 => {
                attempts += 1;
                #[allow(clippy::disallowed_methods)]
                std::thread::sleep(Duration::from_millis(1));
            }
            result => return result,
        }
    }
}

pub(crate) fn gh_auth_status(command: &Path, host: &str) -> io::Result<Output> {
    let output = auth_status(command, host, true)?;
    let old_version_rejected_active = output.status.code() == Some(1)
        && String::from_utf8_lossy(&output.stderr).contains("unknown flag: --active");
    if old_version_rejected_active {
        auth_status(command, host, false)
    } else {
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::{gh_auth_status, http};
    use std::{
        collections::BTreeMap,
        fs,
        io::{Read, Write},
        net::TcpListener,
        os::unix::fs::PermissionsExt,
        path::Path,
        thread,
        time::Duration,
    };

    #[test]
    fn old_gh_retries_auth_status_without_active() {
        let directory = tempfile::tempdir().unwrap();
        let command = directory.path().join("gh");
        fs::write(
            &command,
            r#"#!/bin/sh
printf '%s\n' "$*" >> "$(dirname "$0")/args"
if [ "$*" = "auth status --hostname github.com --active" ]; then
  echo 'unknown flag: --active' >&2
  exit 1
fi
if [ "$*" = "auth status --hostname github.com" ]; then
  exit 0
fi
exit 2
"#,
        )
        .unwrap();
        fs::set_permissions(&command, fs::Permissions::from_mode(0o700)).unwrap();
        let output = gh_auth_status(Path::new(&command), "github.com").unwrap();
        assert!(output.status.success());
        assert_eq!(
            fs::read_to_string(directory.path().join("args")).unwrap(),
            "auth status --hostname github.com --active\nauth status --hostname github.com\n"
        );
    }

    #[test]
    fn streaming_http_response_with_headers_is_ready_after_curl_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
                .unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let _ = stream.read_to_end(&mut Vec::new());
        });
        let status = http(&format!("http://{address}/mcp"), &BTreeMap::new()).unwrap();
        assert_eq!(status, 200);
        server.join().unwrap();
    }

    #[test]
    fn streaming_http_response_without_headers_is_a_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request);
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let _ = stream.read_to_end(&mut Vec::new());
        });
        let error = http(&format!("http://{address}/mcp"), &BTreeMap::new()).unwrap_err();
        assert!(
            error.to_string().contains("Health check timed out"),
            "{error:#}"
        );
        server.join().unwrap();
    }
}
