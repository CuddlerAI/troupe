use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};

#[derive(Serialize, Deserialize)]
pub(crate) struct Resume {
    pub session_id: String,
    pub path: PathBuf,
    pub offset: u64,
}

pub(crate) fn fork(path: &Path, previous: &str) -> Result<Resume> {
    ensure!(
        path.extension().is_some_and(|ext| ext == "jsonl"),
        "Expected a Claude JSONL file"
    );
    let mut id = trp::channels::random_id()?;
    id.replace_range(12..13, "4");
    let variant = (u8::from_str_radix(&id[16..17], 16)? & 3) | 8;
    id.replace_range(16..17, &format!("{variant:x}"));
    for index in [20, 16, 12, 8] {
        id.insert(index, '-');
    }
    let bytes =
        crate::cli_parsers::rewind::claude_branch(&fs::read_to_string(path)?, previous, &id)?;
    let target = path.with_file_name(format!("{id}.jsonl"));
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().context("Missing transcript directory")?)?;
    file.write_all(&bytes)?;
    file.persist_noclobber(&target)?;
    Ok(Resume {
        session_id: id,
        path: target,
        offset: bytes.len() as u64,
    })
}

async fn revert(
    command: &mut Command,
    thread: &str,
    turn: &str,
    deadline: Duration,
) -> Result<PathBuf> {
    let mut child = command
        .args([
            "app-server",
            "--stdio",
            "-c",
            "check_for_update_on_startup=false",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut writer = child.stdin.take().context("Missing Codex input")?;
    let mut lines = BufReader::new(child.stdout.take().context("Missing Codex output")?).lines();
    let response = timeout(deadline, async {
        let mut path = None;
        for (id,method,params) in [
            (1,"initialize",json!({"clientInfo":{"name":"trp","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})),
            (2,"thread/resume",json!({"threadId":thread})),
            (3,"thread/revert",json!({"threadId":thread,"beforeTurnId":turn})),
        ] {
            let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
            writer.write_all(format!("{request}\n").as_bytes()).await?;
            loop {
                let line = lines.next_line().await?.context("Codex exited before replying")?;
                let response: Value = serde_json::from_str(&line)?;
                if response["id"] != id || response.get("method").is_some() {
                    continue;
                }
                ensure!(response.get("error").is_none() && response["result"].is_object(), "Codex rejected {method}");
                if id == 1 {
                    writer.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"initialized\"}\n").await?;
                } else {
                    let result = &response["result"]["thread"];
                    ensure!(result["id"] == thread, "Unexpected Codex thread");
                    if id == 3 && let Some(value) = result["path"].as_str() {
                        path = Some(PathBuf::from(value));
                    }
                }
                break;
            }
        }
        drop(writer);
        while lines.next_line().await?.is_some() {}
        ensure!(child.wait().await?.success(), "Codex app-server failed");
        path.context("Missing Codex rollout path")
    }).await;
    if !matches!(response, Ok(Ok(_))) {
        let _ = child.kill().await;
    }
    response.context("Codex app-server timed out")?
}

pub(crate) fn codex(thread: &str, turn: &str) -> Result<Resume> {
    let path = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(revert(
            &mut Command::new("codex"),
            thread,
            turn,
            Duration::from_secs(8),
        ))?;
    Ok(Resume {
        session_id: thread.to_owned(),
        offset: fs::metadata(&path)?.len(),
        path,
    })
}

pub(crate) fn print(resume: Resume) -> Result<()> {
    println!("{}", serde_json::to_string(&resume)?);
    Ok(())
}

fn context_paths(id: &str) -> Result<(String, String)> {
    ensure!(
        id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid rewind ID"
    );
    Ok((format!(".rewind-{id}.pending"), format!("rewind-{id}.md")))
}

pub(crate) fn cleanup(kind: &str, id: &str) -> Result<()> {
    let remove = |path: String| match fs::remove_file(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    match kind {
        "context" => {
            let (pending, installed) = context_paths(id)?;
            remove(pending)?;
            remove(installed)?;
        }
        "claude" => {
            ensure!(
                id.len() == 36
                    && id.bytes().enumerate().all(|(i, b)| match i {
                        8 | 13 | 18 | 23 => b == b'-',
                        _ => b.is_ascii_hexdigit(),
                    }),
                "Invalid Claude fork ID"
            );
            remove(format!("{id}.jsonl"))?;
        }
        _ => anyhow::bail!("Unknown rewind file kind"),
    }
    println!("true");
    Ok(())
}

pub(crate) fn install_context(id: &str) -> Result<()> {
    let (staged, path) = context_paths(id)?;
    let source = fs::symlink_metadata(&staged)?;
    ensure!(
        source.is_file() && source.len() > 0,
        "Missing rewind context"
    );
    fs::rename(staged, &path)?;
    println!("{}", json!(path));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOCK: &str = r#"
import json, sys
assert sys.argv[2:] == ["app-server", "--stdio", "-c", "check_for_update_on_startup=false"]
def receive(method):
    request = json.loads(input())
    assert request["method"] == method
    return request
def reply(request, result):
    print(json.dumps({"method":"thread/status/changed","params":{}}))
    print(json.dumps({"id":request["id"],"result":result}), flush=True)
init = receive("initialize")
assert init["params"]["capabilities"]["experimentalApi"] is True
reply(init, {})
assert "id" not in receive("initialized")
resume = receive("thread/resume")
assert resume["params"] == {"threadId":"thread"}
reply(resume, {"thread":{"id":"thread","path":"/rollout"}})
revert = receive("thread/revert")
assert revert["params"] == {"threadId":"thread","beforeTurnId":"turn"}
if sys.argv[1] == "error":
    print(json.dumps({"id":revert["id"],"error":{"code":-32601}}), flush=True)
else:
    reply(revert, {"thread":{"id":"thread","path":"/reverted"}})
assert not sys.stdin.read()
"#;

    #[tokio::test]
    async fn codex_rewind_protocol_and_notifications() -> Result<()> {
        let mut mock = Command::new("python3.11");
        mock.args(["-c", MOCK, "success"]);
        assert_eq!(
            revert(&mut mock, "thread", "turn", Duration::from_secs(5)).await?,
            Path::new("/reverted")
        );
        Ok(())
    }

    #[tokio::test]
    async fn codex_rewind_protocol_error_and_timeout() {
        let mut mock = Command::new("python3.11");
        mock.args(["-c", MOCK, "error"]);
        let error = revert(&mut mock, "thread", "turn", Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("rejected thread/revert"),
            "{error}"
        );
        let mut hung = Command::new("sh");
        hung.args(["-c", "exec sleep 30"]);
        let error = revert(&mut hung, "thread", "turn", Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("timed out"));
    }

    #[test]
    fn claude_rewind_forks_only_the_selected_ancestry_and_preserves_the_original() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("original.jsonl");
        let data = r#"{"type":"user","sessionId":"old","uuid":"root","parentUuid":null}
{"type":"file-history-snapshot","messageId":"root"}
{"type":"assistant","sessionId":"old","uuid":"abandoned","parentUuid":"root"}
{"type":"file-history-snapshot","messageId":"abandoned"}
{"type":"assistant","sessionId":"old","uuid":"answer","parentUuid":"root"}
{"type":"user","sessionId":"old","uuid":"edited","parentUuid":"answer"}
"#;
        fs::write(&source, data)?;
        let output = fork(&source, "answer")?;
        assert_eq!(
            output.path,
            dir.path().join(format!("{}.jsonl", output.session_id))
        );
        assert_eq!(output.session_id.len(), 36);
        assert_eq!(&output.session_id[14..15], "4");
        assert_eq!(fs::read_to_string(&source)?, data);
        let bytes = fs::read_to_string(&output.path)?;
        assert_eq!(bytes.len() as u64, output.offset);
        let rows = bytes
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["uuid"], "root");
        assert_eq!(rows[1]["messageId"], "root");
        assert_eq!(rows[2]["uuid"], "answer");
        assert_eq!(rows[0]["sessionId"], output.session_id);
        assert_eq!(rows[2]["sessionId"], output.session_id);
        let other = fork(&source, "root")?;
        assert_ne!(output.session_id, other.session_id);
        assert_eq!(fs::read_to_string(other.path)?.lines().count(), 1);
        Ok(())
    }

    #[test]
    fn claude_rewind_requires_valid_session_ids_along_the_whole_branch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("original.jsonl");
        for invalid in [Value::Null, json!(""), json!(" "), json!(42)] {
            let mut row = json!({"uuid":"target","parentUuid":null});
            if !invalid.is_null() {
                row["sessionId"] = invalid;
            }
            fs::write(&source, row.to_string())?;
            assert!(
                fork(&source, "target").is_err(),
                "Require a nonempty Claude sessionId before forking"
            );
            assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        }
        for parent in [json!(null), json!("different")] {
            let root = json!({"sessionId":parent,"uuid":"root","parentUuid":null});
            let end = json!({"sessionId":"active","uuid":"target","parentUuid":"root"});
            fs::write(&source, format!("{root}\n{end}"))?;
            assert!(
                fork(&source, "target").is_err(),
                "Reject a missing or mismatched ancestor sessionId"
            );
        }
        Ok(())
    }

    #[test]
    fn claude_rewind_rejects_broken_or_compacted_history_without_output() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("original.jsonl");
        for data in [
            r#"{"sessionId":"valid","uuid":"other","parentUuid":null}"#,
            r#"{"sessionId":"valid","uuid":"target","parentUuid":"missing"}"#,
            r#"{"sessionId":"valid","uuid":"target","parentUuid":"target"}"#,
            r#"{"sessionId":"valid","uuid":"target","isSidechain":true,"parentUuid":null}"#,
            r#"{"sessionId":"valid","uuid":"target","parentUuid":null}
{"type":"system","subtype":"compact_boundary"}"#,
            r#"{"sessionId":"valid","uuid":"compact","subtype":"compact_boundary","parentUuid":null}
{"sessionId":"valid","uuid":"target","parentUuid":"compact"}"#,
            r#"{"sessionId":"valid","uuid":"target","parentUuid":null}
invalid"#,
        ] {
            fs::write(&source, data)?;
            assert!(fork(&source, "target").is_err());
            assert_eq!(fs::read_to_string(&source)?, data);
            assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        }
        Ok(())
    }
}
