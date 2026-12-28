use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader, Read};

const KEPT: usize = 4096;
fn output_tail(output: &str) -> &str {
    let start = output.len().saturating_sub(KEPT);
    &output[output.ceil_char_boundary(start)..]
}
fn output_head(output: &str) -> &str {
    &output[..output.floor_char_boundary(KEPT)]
}
fn command(input: &Value) -> Option<&Value> {
    input
        .pointer("/tool_input/command")
        .or(input.pointer("/tool_input/cmd"))
        .or(input.pointer("/tool_input/code"))
        .or(input.pointer("/toolCall/args/CommandLine"))
}
fn selected(v: &Value, keys: &[&str]) -> Map<String, Value> {
    keys.iter()
        .filter_map(|&k| v.get(k).map(|x| (k.into(), x.clone())))
        .collect()
}
pub fn event_name(body: &Value) -> Option<&str> {
    body["hook_event_name"]
        .as_str()
        .filter(|name| !name.is_empty())
        .or_else(|| {
            body["hookEventName"]
                .as_str()
                .filter(|name| !name.is_empty())
        })
}
pub fn codex_subagent(body: &Value) -> bool {
    let marked = |value: &Value| !value.is_null() && value != false && value != "";
    body["is_subagent"] == true
        || marked(&body["subagent_id"])
        || marked(&body["subagent"])
        || body["source"] == "subagent"
        || marked(&body["source"]["subagent"])
        || marked(&body["parent_thread_id"])
        || body["agent_path"]
            .as_str()
            .is_some_and(|path| path.starts_with("/root/"))
        || matches!((body["thread_id"].as_str(), body["session_id"].as_str()),
            (Some(id), Some(session)) if !id.is_empty() && !session.is_empty() && id != session)
}

pub fn codex_child_meta(record: &Value) -> bool {
    let payload = &record["payload"];
    record["type"] == "session_meta"
        && (codex_subagent(payload)
            || matches!((payload["id"].as_str(), payload["session_id"].as_str()),
                (Some(id), Some(session)) if !id.is_empty() && !session.is_empty() && id != session))
}

pub fn codex_parent_thread(record: &Value) -> Option<&str> {
    let payload = &record["payload"];
    payload["parent_thread_id"]
        .as_str()
        .or_else(|| payload["session_id"].as_str())
}

#[derive(PartialEq, Eq)]
pub enum Rollout {
    Other,
    Main,
    Child,
    Unknown,
}

pub fn rollout(path: &str, session: Option<&str>) -> Rollout {
    let Some(file) = path
        .rsplit('/')
        .next()
        .and_then(|name| name.strip_prefix("rollout-"))
        .and_then(|name| name.strip_suffix(".jsonl"))
    else {
        return Rollout::Other;
    };
    let uuid = |id: &str| {
        id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
    };
    let Some(thread) = file
        .get(file.len().saturating_sub(36)..)
        .filter(|id| uuid(id))
    else {
        return Rollout::Other;
    };
    match session.filter(|id| uuid(id)) {
        Some(id) if thread.eq_ignore_ascii_case(id) => Rollout::Main,
        Some(_) => Rollout::Child,
        None => Rollout::Unknown,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum CodexHeader {
    Unwritten,
    Pending,
    Invalid,
    Child(Option<String>),
    Main(String),
    Message,
}

pub fn codex_header(bytes: &[u8]) -> CodexHeader {
    let limit = crate::transcript::READ_LIMIT;
    let Some(end) = bytes.iter().take(limit).position(|b| *b == b'\n') else {
        return if bytes.len() < limit {
            CodexHeader::Pending
        } else {
            CodexHeader::Invalid
        };
    };
    let Ok(record) = serde_json::from_slice::<Value>(&bytes[..end]) else {
        return CodexHeader::Invalid;
    };
    let payload = &record["payload"];
    match record["type"].as_str() {
        Some("session_meta") if codex_child_meta(&record) => {
            CodexHeader::Child(codex_parent_thread(&record).map(str::to_owned))
        }
        Some("session_meta") => payload["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map_or(CodexHeader::Invalid, |id| CodexHeader::Main(id.to_owned())),
        Some("response_item" | "event_msg") if payload["type"].is_string() => CodexHeader::Message,
        _ => CodexHeader::Invalid,
    }
}

fn rollout_meta(path: &str) -> Option<CodexHeader> {
    let path = std::path::Path::new(path);
    match path.metadata() {
        Ok(info) if !info.is_file() => return None,
        Ok(_) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(CodexHeader::Unwritten),
        Err(_) => return None,
    }
    let file = std::fs::File::open(path).ok()?;
    let mut line = Vec::new();
    BufReader::new(file.take(crate::transcript::READ_LIMIT as u64))
        .read_until(b'\n', &mut line)
        .ok()?;
    Some(if line.is_empty() {
        CodexHeader::Unwritten
    } else {
        codex_header(&line)
    })
}

pub fn fields(kind: &str, input: Value) -> Value {
    if kind == "statusline" {
        let mut out = selected(
            &input,
            &[
                "rate_limits",
                "cost",
                "context_window",
                "session_id",
                "transcript_path",
            ],
        );
        if let Some(id) = input.pointer("/model/id") {
            out.insert("model".into(), json!({"id":id}));
        }
        return Value::Object(out);
    }
    let mut out = selected(
        &input,
        &[
            "session_id",
            "transcript_path",
            "conversationId",
            "transcriptPath",
            "model",
            "modelName",
            "hook_event_name",
            "hookEventName",
            "lastUserInput",
            "is_subagent",
            "subagent",
            "subagent_id",
            "parent_thread_id",
            "thread_id",
            "agent_path",
        ],
    );
    let event = event_name(&input).unwrap_or("");
    let path = input["transcript_path"].as_str();
    let meta = path.and_then(rollout_meta);
    if codex_subagent(&input) || matches!(meta, Some(CodexHeader::Child(_))) {
        out.insert("is_subagent".into(), Value::Bool(true));
    } else if meta == Some(CodexHeader::Unwritten)
        && matches!(event, "SessionStart" | "UserPromptSubmit")
        && path.is_some_and(|p| rollout(p, input["session_id"].as_str()) == Rollout::Main)
    {
        out.insert("rollout_unwritten".into(), Value::Bool(true));
    } else if input["session_id"].as_str().is_none_or(str::is_empty)
        && let Some(CodexHeader::Main(owner)) = meta
    {
        out.insert("session_id".into(), json!(owner));
    }
    let keys: &[&str] = match event {
        "SessionStart" => &["source"],
        "SessionEnd" => &["reason"],
        "PermissionRequest" => &["tool_name"],
        "SubagentStart" | "SubagentStop" => &["agent_id", "background_tasks"],
        "Stop" => &["background_tasks", "fullyIdle", "last_assistant_message"],
        "StopFailure" => &[
            "error",
            "error_type",
            "error_details",
            "last_assistant_message",
        ],
        "PreModelSwitch" | "PostModelSwitch" => &[
            "requested_model",
            "from_model",
            "to_model",
            "context_tokens",
            "prompt_cache_warm",
            "estimated_cache_write_usd",
        ],
        _ => &[],
    };
    out.extend(selected(&input, keys));
    if event == "PreToolUse" {
        if let Some(name) = input["tool_name"]
            .as_str()
            .or_else(|| input.pointer("/toolCall/name").and_then(Value::as_str))
        {
            out.insert("tool_name".into(), json!(name));
            let args = input
                .get("tool_input")
                .or_else(|| input.pointer("/toolCall/args"));
            if let Some(target) = args.and_then(|args| crate::transcript::tool_target(name, args)) {
                out.insert("target".into(), json!(target));
            }
        }
        if let Some(id) = input["tool_use_id"]
            .as_str()
            .or_else(|| input.pointer("/toolCall/id").and_then(Value::as_str))
        {
            out.insert("tool_use_id".into(), json!(id));
        }
    }
    if event == "PermissionRequest"
        && let Some(cmd) = command(&input)
            .or(input.pointer("/tool_input/file_path"))
            .and_then(Value::as_str)
    {
        out.insert("command".into(), json!(output_head(cmd)));
    }
    if event == "PostToolUse"
        && let Some(cmd) = command(&input)
    {
        out.insert("command".into(), cmd.clone());
        if let Some(name) = input.get("tool_name").or(input.pointer("/toolCall/name")) {
            out.insert("tool_name".into(), name.clone());
        }
        if let Some(res) = input
            .get("tool_response")
            .or(input.pointer("/toolCall/result"))
            .or(input.get("toolResponse"))
        {
            let text = if let Some(s) = res.as_str() {
                s.to_owned()
            } else {
                ["result", "stdout", "stderr", "output"]
                    .iter()
                    .filter_map(|k| res[*k].as_str())
                    .collect::<String>()
            };
            out.insert("output".into(), json!(output_tail(&text)));
        }
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unwritten_matching_codex_rollout_can_signal_early_startup() {
        let dir = tempfile::tempdir().unwrap();
        let id = "11111111-1111-4111-8111-111111111111";
        let path = dir.path().join(format!("rollout-{id}.jsonl"));
        let launch = |path: &std::path::Path, owner: &str| {
            fields(
                "hook",
                json!({"hook_event_name":"SessionStart","source":"startup",
                "session_id":owner,"transcript_path":path,"rollout_unwritten":true}),
            )
        };
        assert_eq!(launch(&path, id)["rollout_unwritten"], true);
        assert!(launch(&dir.path().join("claude.jsonl"), id)["rollout_unwritten"].is_null());
        assert!(
            launch(&path, "22222222-2222-4222-8222-222222222222")["rollout_unwritten"].is_null()
        );
        std::fs::write(&path, "").unwrap();
        assert_eq!(launch(&path, id)["rollout_unwritten"], true);
        for data in [
            "{",
            "{broken\n",
            include_str!("../../tests/fixtures/codex/parent-rollout.jsonl"),
        ] {
            std::fs::write(&path, data).unwrap();
            assert!(launch(&path, id)["rollout_unwritten"].is_null());
        }
    }

    #[test]
    fn codex_hook_marks_child_rollouts_on_the_machine_that_owns_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout-fixture.jsonl");
        let stop = json!({"hook_event_name":"Stop","session_id":"main","transcript_path":path});
        assert_eq!(fields("hook", stop.clone()), stop);
        for (payload, child) in [
            (
                json!({"id":"main","session_id":"main","source":"cli"}),
                false,
            ),
            (json!({"source":{"subagent":{"thread_spawn":{}}}}), true),
            (json!({"source":"subagent"}), true),
            (json!({"parent_thread_id":"main"}), true),
            (json!({"id":"other","session_id":"main"}), true),
        ] {
            let meta = json!({"type":"session_meta","payload":payload});
            std::fs::write(&path, format!("{meta}\n{{}}\n")).unwrap();
            assert_eq!(
                fields("hook", stop.clone())["is_subagent"] == true,
                child,
                "{meta}"
            );
        }
        let child = fields(
            "hook",
            json!({"hook_event_name":"Stop","parent_thread_id":"main","agent_path":"/root/feedback"}),
        );
        assert_eq!(child["parent_thread_id"], "main");
        assert_eq!(child["agent_path"], "/root/feedback");
        let marked = fields(
            "hook",
            json!({"hook_event_name":"Stop","subagent_id":"child"}),
        );
        assert_eq!(marked["is_subagent"], true);
        assert_eq!(marked["subagent_id"], "child");
    }

    #[test]
    fn pre_tool_use_keeps_only_the_display_target_from_each_cli() {
        for (fixture, name, target) in [
            (
                include_str!("../../../testkit/fakes/hooks/claude.json"),
                "REPL",
                r#"print("fixture")"#,
            ),
            (
                include_str!("../../../testkit/fakes/hooks/codex.json"),
                "Bash",
                "echo fixture",
            ),
            (
                include_str!("../../../testkit/fakes/hooks/agy.json"),
                "run_command",
                "echo fixture",
            ),
        ] {
            let fixture: Value = serde_json::from_str(fixture).unwrap();
            let body = fields("hook", fixture["PreToolUse"].clone());
            assert_eq!(event_name(&body), Some("PreToolUse"));
            assert_eq!(body["tool_name"], name);
            assert_eq!(body["tool_use_id"], "tool_fixture");
            assert_eq!(body["target"], target);
            assert!(body.get("tool_input").is_none() && body.get("toolCall").is_none());
        }
        let body = fields(
            "hook",
            json!({"hookEventName":"PreToolUse","toolCall":{
            "name":"view_file", "id":"tool", "args":{"AbsolutePath":"€".repeat(300)}}}),
        );
        assert_eq!(body["target"], "€".repeat(85));
    }

    #[test]
    fn event_name_reads_snake_case_and_agy_camel_case() {
        assert_eq!(
            event_name(&json!({"hook_event_name": "SessionStart"})),
            Some("SessionStart")
        );
        assert_eq!(
            event_name(&json!({"hookEventName": "SessionStart"})),
            Some("SessionStart")
        );
        assert_eq!(
            event_name(&json!({"hook_event_name": "", "hookEventName": "Stop"})),
            Some("Stop")
        );
        assert_eq!(event_name(&json!({"hook_event_name": ""})), None);
        assert_eq!(event_name(&json!({})), None);
    }
}
