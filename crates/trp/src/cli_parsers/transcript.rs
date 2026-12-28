use serde_json::Value;
use troupe_contract::config::Cli;
use troupe_contract::conversation::ToolKind;

const COMMAND_LIMIT: usize = 64 * 1024;
const COMMAND_EDGE: usize = 32 * 1024;
pub const READ_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolOutcome {
    Completed,
    Failed,
    Rejected,
    NotExecuted,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterruptScope {
    IncludeFinished,
    PendingAndRunning,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Item {
    User(String),
    Manager(String),
    Progress {
        text: String,
        block: Option<usize>,
    },
    Thought(String),
    Subagent {
        id: String,
        text: String,
        target: Option<String>,
    },
    SubagentActivity {
        interacted: bool,
        path: String,
        thread_id: Option<String>,
        started_ms: Option<i64>,
        completed_ms: Option<i64>,
    },
    ToolUse {
        codex_turn: Option<String>,
        id: String,
        command: String,
        exec_command: bool,
        tool_name: String,
        tool_kind: ToolKind,
        target: Option<String>,
    },
    ToolResult {
        id: String,
        output: String,
        outcome: ToolOutcome,
    },
    NextToolResult {
        output: String,
        outcome: ToolOutcome,
    },
    Background {
        task: String,
    },
    Unknown(String),
    Awaiting {
        id: String,
        send_text: bool,
    },
    SubagentReport {
        sender: String,
        text: String,
    },
    Question {
        text: String,
        options: Vec<String>,
        send_text: bool,
    },
    Compaction,
    Interrupted(InterruptScope),
    CommandResult {
        codex_turn: Option<String>,
        command: String,
        output: String,
        process_id: Option<String>,
        outcome: ToolOutcome,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Source {
    User,
    HcNotice,
    Forwarded,
}

pub type Parsed = Result<Vec<Item>, String>;

pub fn key(record: &Value, line: &[u8]) -> String {
    if let Some(uuid) = record["uuid"].as_str() {
        return uuid.to_owned();
    }
    let digest = line.iter().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3)
    });
    format!("line-{digest:016x}")
}

pub fn parse(cli: &Cli, record: &Value, key: &str) -> Parsed {
    if !record.is_object() {
        return Err("Expected a JSON object".into());
    }
    match cli {
        Cli::Claude => claude(record),
        Cli::Codex => codex(record),
        Cli::Agy => agy(record, key),
    }
}

const CLAUDE_IGNORED_BLOCKS: &[&str] = &[
    "redacted_thinking",
    "image",
    "document",
    "server_tool_use",
    "web_search_tool_result",
    "advisor_tool_result",
    "fallback",
];

pub fn claude(record: &Value) -> Parsed {
    let role = match record["type"].as_str() {
        Some("user") => "user",
        Some("assistant") => "assistant",
        Some("system") if record["subtype"] == "compact_boundary" => {
            return Ok(vec![Item::Compaction]);
        }
        Some(_) => return Ok(Vec::new()),
        None => return Err("Missing type".into()),
    };
    if record["isMeta"] == true
        || record["isSidechain"] == true
        || record["isCompactSummary"] == true
    {
        return Ok(Vec::new());
    }
    let content = &record["message"]["content"];
    if let Some(text) = content.as_str() {
        return Ok(claude_text(role, text).into_iter().collect());
    }
    let blocks = content
        .as_array()
        .ok_or_else(|| format!("Missing content in {role} message"))?;
    let progress = role == "assistant" && blocks.iter().any(|block| block["type"] == "tool_use");
    let mut items = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        match block["type"].as_str() {
            Some("text") => {
                let text = block["text"].as_str().unwrap_or("");
                items.extend(if progress {
                    (!text.trim().is_empty()).then(|| Item::Progress {
                        text: text.to_owned(),
                        block: Some(index),
                    })
                } else {
                    claude_text(role, text)
                });
            }
            Some("thinking") => {
                if let Some(text) = block["thinking"].as_str().filter(|t| !t.trim().is_empty()) {
                    items.push(Item::Thought(text.to_owned()));
                }
            }
            Some("tool_use") => {
                let id = block["id"].as_str().unwrap_or_default().to_owned();
                let name = block["name"].as_str().unwrap_or_default();
                let input = &block["input"];
                if id.is_empty() {
                    return Err("Missing id in tool_use".into());
                }
                match name {
                    "Agent" | "Task" => {
                        let text = ["description", "prompt"]
                            .iter()
                            .find_map(|field| input[*field].as_str())
                            .unwrap_or(name)
                            .to_owned();
                        items.push(Item::Subagent {
                            id,
                            text,
                            target: None,
                        });
                    }
                    "AskUserQuestion" => items.extend(questions(id, input, "question", false)),
                    _ => items.push(Item::ToolUse {
                        codex_turn: None,
                        id,
                        command: command(name, input),
                        tool_name: name.to_owned(),
                        tool_kind: tool_kind(name),
                        target: tool_target(name, input),
                        exec_command: false,
                    }),
                }
            }
            Some("tool_result") => {
                let id = block["tool_use_id"]
                    .as_str()
                    .ok_or("Missing tool_use_id in tool_result")?
                    .to_owned();
                let output = text_of(&block["content"]);
                let rejected_text = output.starts_with(CLAUDE_REJECTED_TOOL_USE);
                let outcome = if record["toolDenialBeforeRun"] == true {
                    ToolOutcome::NotExecuted
                } else if rejected_text
                    || record["toolDenialKind"] == "user-rejected"
                    || record["toolUseResult"] == "User rejected tool use"
                {
                    ToolOutcome::Rejected
                } else if record["toolUseResult"]["interrupted"] == true {
                    ToolOutcome::Interrupted
                } else if block["is_error"] == true {
                    ToolOutcome::Failed
                } else {
                    ToolOutcome::Completed
                };
                items.push(Item::ToolResult {
                    id,
                    output: if rejected_text { String::new() } else { output },
                    outcome,
                });
            }
            Some(kind) if CLAUDE_IGNORED_BLOCKS.contains(&kind) => {}
            other => items.push(Item::Unknown(format!(
                "Unknown content block {}",
                other.unwrap_or("(untyped)")
            ))),
        }
    }
    Ok(items)
}

const CLAUDE_REJECTED_TOOL_USE: &str = "The user doesn't want to proceed with this tool use.";

const CODEX_INJECTED: &[&str] = &[
    "# AGENTS.md instructions",
    "<environment_context>",
    "<user_instructions>",
];
const CODEX_IGNORED_ITEMS: &[&str] = &[
    "additional_tools",
    "configuration_update",
    "web_search_call",
    "tool_search_call",
    "tool_search_output",
];

pub fn codex(record: &Value) -> Parsed {
    match record["type"].as_str() {
        Some("compacted") => return Ok(vec![Item::Compaction]),
        Some("response_item") => {}
        Some("event_msg") => return codex_event(record),
        Some(_) => return Ok(Vec::new()),
        None => return Err("Missing type".into()),
    }
    let payload = &record["payload"];
    let call_id = || {
        payload["call_id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "Missing call_id in tool call".to_owned())
    };
    match payload["type"].as_str() {
        Some("message") => {
            let text = payload["content"]
                .as_array()
                .ok_or("Missing content in message")?
                .iter()
                .filter(|part| matches!(part["type"].as_str(), Some("input_text" | "output_text")))
                .filter_map(|part| part["text"].as_str())
                .collect::<String>();
            match payload["role"].as_str() {
                Some("user") => {
                    let kinds = &payload["internal_chat_message_metadata_passthrough"]["content_item_kinds"];
                    let injected = match kinds.as_array() {
                        Some(kinds) => !kinds.iter().any(|kind| kind == "user.text"),
                        None => CODEX_INJECTED
                            .iter()
                            .any(|p| text.trim_start().starts_with(p)),
                    };
                    Ok(if injected {
                        Vec::new()
                    } else {
                        text_item("user", &text).into_iter().collect()
                    })
                }
                Some("assistant") => Ok(assistant_text(&text, payload["phase"] == "commentary")
                    .into_iter()
                    .collect()),
                _ => Ok(Vec::new()),
            }
        }
        Some("reasoning") => {
            let text = payload["summary"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            Ok(if text.trim().is_empty() {
                Vec::new()
            } else {
                vec![Item::Thought(text)]
            })
        }
        Some("function_call") => {
            let id = call_id()?;
            let name = payload["name"]
                .as_str()
                .ok_or("Missing name in function_call")?;
            let args = payload["arguments"]
                .as_str()
                .and_then(|a| serde_json::from_str::<Value>(a).ok())
                .unwrap_or(Value::Null);
            Ok(match name {
                "spawn_agent" | "followup_task" => {
                    let target = args[if name == "spawn_agent" {
                        "task_name"
                    } else {
                        "target"
                    }]
                    .as_str()
                    .filter(|s| !s.is_empty());
                    let text = target
                        .or_else(|| args["message"].as_str())
                        .unwrap_or(name)
                        .to_owned();
                    vec![Item::Subagent {
                        id,
                        text,
                        target: target.map(str::to_owned),
                    }]
                }
                "request_user_input_async" => questions(id, &args, "title", true),
                "request_user_input" => questions(id, &args, "question", false),
                "send_message_to_user_async" => {
                    text_item("assistant", args["message"].as_str().unwrap_or_default())
                        .into_iter()
                        .collect()
                }
                _ => {
                    let (command, exec_command) = codex_tool_use(name, &args);
                    vec![Item::ToolUse {
                        codex_turn: codex_turn(
                            &payload["internal_chat_message_metadata_passthrough"],
                        ),
                        id,
                        target: tool_target(name, &args),
                        tool_name: name.to_owned(),
                        tool_kind: tool_kind(name),
                        command,
                        exec_command,
                    }]
                }
            })
        }
        Some("custom_tool_call") => {
            let id = call_id()?;
            let name = payload["name"]
                .as_str()
                .ok_or("Missing name in custom_tool_call")?;
            let input = payload["input"].as_str().unwrap_or_default().trim();
            let (command, exec_command) = if name == "exec" {
                match exec_command(input) {
                    Some(cmd) => (cmd, true),
                    None => (input.to_owned(), false),
                }
            } else if input.is_empty() {
                (name.to_owned(), false)
            } else {
                (format!("{name} {input}"), false)
            };
            Ok(vec![Item::ToolUse {
                codex_turn: codex_turn(&payload["internal_chat_message_metadata_passthrough"]),
                id,
                target: custom_target(name, input, &command),
                tool_name: name.to_owned(),
                tool_kind: tool_kind(name),
                command,
                exec_command,
            }])
        }
        Some("function_call_output" | "custom_tool_call_output") => {
            let result = &payload["output"];
            let output = if result.is_object() {
                text_of(result.get("content").unwrap_or(&result["output"]))
            } else {
                text_of(result)
            };
            let outcome = codex_outcome(payload, &output);
            Ok(vec![Item::ToolResult {
                id: call_id()?,
                output,
                outcome,
            }])
        }
        Some(kind) if CODEX_IGNORED_ITEMS.contains(&kind) => Ok(Vec::new()),
        Some("agent_message") => Ok(codex_report(payload).into_iter().collect()),
        Some(kind) => Ok(vec![Item::Unknown(format!("Unknown response_item {kind}"))]),
        None => Err("Missing type in response_item".into()),
    }
}

pub fn update_codex_task_turn(current: &mut Option<String>, record: &Value) {
    let payload = &record["payload"];
    match (record["type"].as_str(), payload["type"].as_str()) {
        (Some("event_msg"), Some("task_started")) | (Some("turn_context"), _) => {
            *current = codex_turn(payload);
        }
        (Some("event_msg"), Some("task_complete" | "turn_aborted"))
            if current.as_deref() == payload["turn_id"].as_str() =>
        {
            *current = None;
        }
        _ => {}
    }
}

fn structured_outcome(result: &Value) -> Option<ToolOutcome> {
    let status = result["status"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match status.as_str() {
        "rejected" | "denied" | "declined" => return Some(ToolOutcome::Rejected),
        "interrupted" | "aborted" | "cancelled" | "canceled" => {
            return Some(ToolOutcome::Interrupted);
        }
        "failed" | "error" => return Some(ToolOutcome::Failed),
        _ => {}
    }
    if result["is_error"] == true || result["isError"] == true || result["success"] == false {
        return Some(ToolOutcome::Failed);
    }
    if let Some(code) = result["exit_code"]
        .as_i64()
        .or_else(|| result["metadata"]["exit_code"].as_i64())
    {
        return Some(exit_outcome(code));
    }
    (result["success"] == true || result["isError"] == false || result["is_error"] == false)
        .then_some(ToolOutcome::Completed)
}

fn exit_outcome(code: i64) -> ToolOutcome {
    if code == 0 {
        ToolOutcome::Completed
    } else {
        ToolOutcome::Failed
    }
}

fn exit_line(line: &str, prefix: &str) -> Option<ToolOutcome> {
    line.strip_prefix(prefix)?
        .trim_end_matches('.')
        .trim()
        .parse::<i64>()
        .ok()
        .map(exit_outcome)
}

fn codex_outcome(payload: &Value, output: &str) -> ToolOutcome {
    if let Some(outcome) =
        structured_outcome(&payload["output"]).or_else(|| structured_outcome(payload))
    {
        return outcome;
    }
    if codex_aborted_output(output) {
        return ToolOutcome::Interrupted;
    }
    let text = output.trim_start();
    if text.starts_with("Rejected(") || text.starts_with("rejected by user") {
        return ToolOutcome::Rejected;
    }
    if text.starts_with("Script failed") {
        return ToolOutcome::Failed;
    }
    let header = text.lines().next().unwrap_or_default();
    if let Some((tool, detail)) = header.split_once(" failed: ")
        && !tool.is_empty()
        && tool
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
    {
        return if detail.starts_with("CreateProcess { message: \"Rejected(") {
            ToolOutcome::Rejected
        } else {
            ToolOutcome::Failed
        };
    }
    let envelope = text
        .split_once("\nOutput:")
        .filter(|_| text.starts_with("Script completed\n"));
    let body = envelope.map_or(text, |(_, body)| body).trim();
    if body.starts_with('{')
        && let Ok(object) = serde_json::from_str::<Value>(body)
    {
        return structured_outcome(&object).unwrap_or(ToolOutcome::Completed);
    }
    text.lines()
        .take_while(|line| !matches!(*line, "Output:" | "Final output:"))
        .find_map(|line| {
            exit_line(line, "Process exited with code ").or_else(|| exit_line(line, "Exit code: "))
        })
        .unwrap_or(ToolOutcome::Completed)
}

fn agy_outcome(record: &Value, output: &str) -> ToolOutcome {
    structured_outcome(record)
        .or_else(|| {
            exit_line(
                output.trim_start().lines().next()?,
                "Command exited with code ",
            )
        })
        .unwrap_or(ToolOutcome::Completed)
}

pub fn codex_aborted_output(output: &str) -> bool {
    let text = output.trim();
    text == "aborted by user"
        || text
            .strip_prefix("aborted by user after ")
            .is_some_and(|rest| !rest.contains('\n'))
}

fn codex_event(record: &Value) -> Parsed {
    match record["payload"]["type"].as_str() {
        Some("item_completed") if record["payload"]["item"]["type"] == "SubAgentActivity" => {
            let payload = &record["payload"];
            let item = &payload["item"];
            let Some(path) = item["agent_path"].as_str().filter(|s| !s.is_empty()) else {
                return Ok(Vec::new());
            };
            let started = payload["started_at_ms"].as_i64();
            let completed = payload["completed_at_ms"].as_i64();
            let (started_ms, completed_ms) = match item["kind"].as_str() {
                Some("started" | "interacted") => (started.or(completed), None),
                Some("completed") => (started, completed),
                _ => return Ok(Vec::new()),
            };
            Ok(vec![Item::SubagentActivity {
                interacted: item["kind"] == "interacted",
                path: agent_path(path),
                thread_id: item["agent_thread_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                started_ms,
                completed_ms,
            }])
        }
        Some("item_completed") if record["payload"]["item"]["type"] == "CommandExecution" => {
            let item = &record["payload"]["item"];
            let command =
                codex_completed_command(item).ok_or("Missing command in CommandExecution")?;
            Ok(vec![Item::CommandResult {
                codex_turn: codex_turn(&record["payload"]),
                command,
                output: item["aggregated_output"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                process_id: json_id(&item["process_id"]),
                outcome: structured_outcome(item).unwrap_or(ToolOutcome::Completed),
            }])
        }
        Some("turn_aborted") if record["payload"]["reason"] == "interrupted" => {
            Ok(vec![Item::Interrupted(InterruptScope::PendingAndRunning)])
        }
        _ => Ok(Vec::new()),
    }
}

fn codex_turn(metadata: &Value) -> Option<String> {
    metadata["turn_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

fn json_id(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_i64().map(|value| value.to_string()))
}

fn codex_completed_command(item: &Value) -> Option<String> {
    let parts = item["command"]
        .as_array()
        .map(|parts| parts.iter().filter_map(Value::as_str).collect::<Vec<_>>());
    if let Some(parts) = parts.as_deref() {
        if let Some(index) = parts
            .iter()
            .position(|part| matches!(*part, "-c" | "-lc" | "-ec"))
            && let Some(command) = parts.get(index + 1).filter(|command| !command.is_empty())
        {
            return Some((*command).to_owned());
        }
        if parts.len() == 1 {
            return parts.first().map(|part| (*part).to_owned());
        }
    }
    item["parsed_cmd"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|parsed| parsed["cmd"].as_str())
        .map(str::to_owned)
        .filter(|command| !command.is_empty())
}

pub fn agent_path(target: &str) -> String {
    if target.starts_with('/') {
        target.to_owned()
    } else {
        format!("/root/{target}")
    }
}

fn codex_report(payload: &Value) -> Option<Item> {
    let sender = payload["author"].as_str()?;
    let text = payload["content"]
        .as_array()?
        .iter()
        .filter(|part| part["type"] == "input_text")
        .filter_map(|part| part["text"].as_str())
        .collect::<String>();
    let rest = text.strip_prefix("Message Type: FINAL_ANSWER\n")?;
    let (_, result) = rest.split_once("Payload:\n")?;
    Some(Item::SubagentReport {
        sender: agent_path(sender),
        text: result.trim().to_owned(),
    })
}

fn codex_tool_use(name: &str, args: &Value) -> (String, bool) {
    let command = codex_command(name, args);
    let exec = match name {
        "exec_command" => args["cmd"].as_str().is_some(),
        "shell_command" => args["command"].as_str().is_some() || args["cmd"].as_str().is_some(),
        "shell" | "local_shell" | "container.exec" => {
            args["command"].as_array().is_some()
                || args["command"].as_str().is_some()
                || args["cmd"].as_str().is_some()
        }
        "exec" => exec_command(args.as_str().unwrap_or_default()).is_some(),
        _ => false,
    };
    (command, exec)
}

fn codex_command(name: &str, args: &Value) -> String {
    if let Some(cmd) = args["cmd"].as_str() {
        return cmd.to_owned();
    }
    if let Some(parts) = args["command"].as_array() {
        return parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ");
    }
    if let Some(cmd) = args["command"].as_str() {
        return cmd.to_owned();
    }
    if name == "exec"
        && let Some(cmd) = exec_command(args.as_str().unwrap_or_default())
    {
        return cmd;
    }
    match args.as_object() {
        Some(fields) if !fields.is_empty() => format!("{name} {args}"),
        _ => name.to_owned(),
    }
}

fn exec_command(input: &str) -> Option<String> {
    if input.matches("tools.exec_command(").count() != 1 {
        return None;
    }
    let start = input.find("tools.exec_command(")? + "tools.exec_command(".len();
    let property = find_js_property(&input[start..], "cmd")? + start;
    let value = input[property..].trim_start();
    let (command, _, interpolated) = js_string(value)?;
    if interpolated {
        return None;
    }
    (!command.is_empty()).then_some(command)
}

fn find_js_property(input: &str, name: &str) -> Option<usize> {
    for (index, _) in input.match_indices(name) {
        let before = input[..index].chars().next_back();
        let after = input[index + name.len()..].chars().next();
        if before.is_some_and(|char| char.is_ascii_alphanumeric() || char == '_')
            || after.is_some_and(|char| char.is_ascii_alphanumeric() || char == '_')
        {
            continue;
        }
        let rest = input[index + name.len()..].trim_start();
        let Some(value) = rest.strip_prefix(':').map(str::trim_start) else {
            continue;
        };
        return Some(input.len() - value.len());
    }
    None
}

fn js_string(input: &str) -> Option<(String, usize, bool)> {
    let quote = input.chars().next()?;
    if !matches!(quote, '\'' | '"' | '`') {
        return None;
    }
    let mut output = String::new();
    let mut interpolated = false;
    let mut chars = input[quote.len_utf8()..].char_indices();
    while let Some((offset, char)) = chars.next() {
        if char == quote {
            return Some((output, offset + quote.len_utf8() + 1, interpolated));
        }
        if quote == '`' && char == '$' && chars.clone().next().is_some_and(|(_, next)| next == '{')
        {
            interpolated = true;
        }
        if char != '\\' {
            output.push(char);
            continue;
        }
        let (_, escaped) = chars.next()?;
        match escaped {
            'n' => output.push('\n'),
            'r' => output.push('\r'),
            't' => output.push('\t'),
            'b' => output.push('\u{0008}'),
            'f' => output.push('\u{000c}'),
            'v' => output.push('\u{000b}'),
            '0' => output.push('\0'),
            '\\' => output.push('\\'),
            '\'' => output.push('\''),
            '"' => output.push('"'),
            '`' => output.push('`'),
            'u' => {
                let mut hex = String::new();
                for _ in 0..4 {
                    hex.push(chars.next()?.1);
                }
                output.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            other => {
                output.push(other);
            }
        }
    }
    None
}

pub fn agy(record: &Value, key: &str) -> Parsed {
    let kind = record["type"].as_str().ok_or("Missing type")?;
    if !record["step_index"].is_u64() {
        return Err("Missing step_index".into());
    }
    let text = |field: &str| -> Result<Option<&str>, String> {
        match &record[field] {
            Value::Null => Ok(None),
            Value::String(text) => Ok(Some(text.as_str())),
            _ => Err(format!("{kind} field {field} must be text")),
        }
    };
    match kind {
        "USER_INPUT" => {
            let content = text("content")?.ok_or("Missing content in USER_INPUT")?;
            Ok(text_item("user", agy_request(content))
                .into_iter()
                .collect())
        }
        "PLANNER_RESPONSE" => {
            let mut items = Vec::new();
            if let Some(thinking) = text("thinking")?.filter(|t| !t.trim().is_empty()) {
                items.push(Item::Thought(thinking.to_owned()));
            }
            let calls = match &record["tool_calls"] {
                Value::Null => &[][..],
                Value::Array(calls) => calls.as_slice(),
                _ => return Err("tool_calls must be an array".into()),
            };
            items.extend(assistant_text(
                text("content")?.unwrap_or_default(),
                !calls.is_empty(),
            ));
            for (index, call) in calls.iter().enumerate() {
                let name = call["name"].as_str().ok_or("Missing name in tool call")?;
                let args = &call["args"];
                let id = format!("{key}/{index}");
                match name {
                    "invoke_subagent" => {
                        items.push(Item::Subagent {
                            id,
                            target: None,
                            text: ["Prompt", "TypeName"]
                                .iter()
                                .find_map(|field| args[*field].as_str())
                                .unwrap_or(name)
                                .to_owned(),
                        });
                    }
                    "ask_question" => {
                        items.extend(questions(id, args, "question", false));
                    }
                    _ => items.push(Item::ToolUse {
                        codex_turn: None,
                        id,
                        command: agy_command(name, args),
                        tool_name: name.to_owned(),
                        tool_kind: tool_kind(name),
                        target: tool_target(name, args),
                        exec_command: false,
                    }),
                }
            }
            Ok(items)
        }
        "GENERIC" => {
            let output = text("content")?.unwrap_or_default();
            if record["status"] == "RUNNING" {
                return Ok(agy_background(output)
                    .map(|task| Item::Background { task })
                    .into_iter()
                    .collect());
            }
            Ok(vec![Item::NextToolResult {
                output: output.to_owned(),
                outcome: agy_outcome(record, output),
            }])
        }
        "CHECKPOINT" => Ok(vec![Item::Compaction]),
        "SYSTEM_MESSAGE" => Ok(text("content")?
            .and_then(agy_task_result)
            .into_iter()
            .collect()),
        _ => Ok(Vec::new()),
    }
}

fn agy_background(content: &str) -> Option<String> {
    content.lines().find_map(|line| {
        line.strip_prefix("Tool is running as a background task with task id: ")
            .map(|task| task.trim().to_owned())
            .filter(|task| !task.is_empty())
    })
}

fn agy_task_result(content: &str) -> Option<Item> {
    let message = content.split_once("[Message] ")?.1;
    let sender = message
        .split_once(" sender=")?
        .1
        .split_whitespace()
        .next()?;
    let (result, finished_result) =
        if let Some((_, result)) = message.split_once(" finished with result:\n") {
            (result, true)
        } else if let Some((_, result)) = message.split_once(" content=") {
            (result, false)
        } else {
            return None;
        };
    let result = result
        .trim_end()
        .strip_suffix("</SYSTEM_MESSAGE>")
        .unwrap_or(result)
        .trim_end();
    let output = if finished_result {
        match result.rsplit_once('\n') {
            Some((output, log)) if log.starts_with("Log: ") => output,
            _ => result,
        }
    } else {
        result
    };
    Some(Item::ToolResult {
        id: sender.to_owned(),
        output: output.trim_end().to_owned(),
        outcome: agy_outcome(&Value::Null, output),
    })
}

fn agy_request(content: &str) -> &str {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";
    match (content.find(OPEN), content.rfind(CLOSE)) {
        (Some(start), Some(end)) if start + OPEN.len() <= end => {
            content[start + OPEN.len()..end].trim()
        }
        _ => content,
    }
}

fn agy_command(name: &str, args: &Value) -> String {
    if let Some(command) = args["CommandLine"].as_str() {
        return command.to_owned();
    }
    ["Path", "query", "ToolName", "TaskId"]
        .iter()
        .find_map(|field| args[*field].as_str())
        .map_or_else(|| name.to_owned(), |detail| format!("{name} {detail}"))
}

fn questions(id: String, input: &Value, field: &str, send_text: bool) -> Vec<Item> {
    let mut items: Vec<_> = input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|question| {
            let text = question[field].as_str()?.to_owned();
            let options = question["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|option| option.as_str().or(option["label"].as_str()))
                .map(str::to_owned)
                .collect();
            Some(Item::Question {
                text,
                options,
                send_text,
            })
        })
        .collect();
    if !items.is_empty() {
        items.push(Item::Awaiting { id, send_text });
    }
    items
}

pub fn options(text: &str) -> (String, Vec<String>) {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let Some(start) = lines.iter().rposition(|line| line.trim() == "Options:") else {
        return (text.to_owned(), Vec::new());
    };
    let options: Option<Vec<String>> = lines[start + 1..]
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            line.trim()
                .strip_prefix("- ")
                .map(|option| option.trim().to_owned())
                .filter(|option| !option.is_empty())
        })
        .collect();
    match options {
        Some(options) if !options.is_empty() => {
            (lines[..start].join("\n").trim_end().to_owned(), options)
        }
        _ => (text.to_owned(), Vec::new()),
    }
}

fn claude_paste(text: &str) -> Option<&str> {
    let wrapper = text.trim().strip_prefix("<pasted_content id=\"")?;
    let (id, rest) = wrapper.split_once("\">\n")?;
    if id.len() != 4 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let (body, closing) = rest.rsplit_once("\n</pasted_content id=\"")?;
    (closing.strip_suffix("\">") == Some(id)).then_some(body)
}

fn claude_text(role: &str, text: &str) -> Option<Item> {
    let text = if role == "user" {
        claude_paste(text).unwrap_or(text)
    } else {
        text
    };
    if role == "user" && text.trim() == "[Request interrupted by user for tool use]" {
        return Some(Item::Interrupted(InterruptScope::IncludeFinished));
    }
    text_item(role, text)
}

fn assistant_text(text: &str, progress: bool) -> Option<Item> {
    if progress {
        (!text.trim().is_empty()).then(|| Item::Progress {
            text: text.to_owned(),
            block: None,
        })
    } else {
        text_item("assistant", text)
    }
}

fn text_item(role: &str, text: &str) -> Option<Item> {
    if text.trim().is_empty() {
        return None;
    }
    Some(if role == "user" {
        Item::User(text.to_owned())
    } else {
        Item::Manager(text.to_owned())
    })
}

fn tool_kind(name: &str) -> ToolKind {
    match name
        .strip_prefix("functions.")
        .unwrap_or(name)
        .to_ascii_lowercase()
        .as_str()
    {
        "read" | "read_file" | "view_file" | "view_file_outline" | "view_code_item"
        | "list_dir" | "ls" | "view_image" => ToolKind::Read,
        "edit"
        | "multiedit"
        | "write"
        | "notebookedit"
        | "apply_patch"
        | "write_file"
        | "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "edit_file" => ToolKind::Edit,
        "grep" | "glob" | "grep_search" | "search_files" | "find_by_name" | "search_in_files" => {
            ToolKind::Search
        }
        "bash" | "repl" | "exec" | "exec_command" | "shell_command" | "shell" | "local_shell"
        | "container.exec" | "run_command" | "write_stdin" | "command_status" => ToolKind::Command,
        "webfetch" | "websearch" | "web_search" | "search_web" | "read_url_content"
        | "open_url" | "web.run" | "web__run" => ToolKind::Web,
        "task" | "agent" | "invoke_subagent" | "spawn_agent" | "send_message" | "wait_agent"
        | "close_agent" | "resume_agent" => ToolKind::Subagent,
        "enterplanmode" | "exitplanmode" | "update_plan" | "update_steps" | "todowrite"
        | "task_boundary" => ToolKind::Plan,
        name if name.starts_with("mcp_") || name.starts_with("mcp.") => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}

fn short_target(text: &str) -> Option<String> {
    let line = text.trim().lines().next()?.trim();
    Some(line[..line.floor_char_boundary(256)].to_owned())
}

pub fn tool_target(name: &str, args: &Value) -> Option<String> {
    if let Some(input) = args.as_str() {
        return custom_target(name, input, &codex_command(name, args));
    }
    if let Some(parts) = args["command"].as_array() {
        return short_target(
            &parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    [
        "command",
        "cmd",
        "CommandLine",
        "code",
        "pattern",
        "query",
        "Query",
        "SearchTerm",
        "SearchQuery",
        "url",
        "URL",
        "Url",
        "file_path",
        "path",
        "Path",
        "AbsolutePath",
        "TargetFile",
        "DirectoryPath",
        "SearchPath",
        "task_name",
        "explanation",
        "ToolName",
        "TaskId",
        "description",
    ]
    .iter()
    .find_map(|key| args[*key].as_str().and_then(short_target))
}

fn custom_target(name: &str, input: &str, command: &str) -> Option<String> {
    match name {
        "apply_patch" => input.lines().find_map(|line| {
            ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
                .iter()
                .find_map(|prefix| line.strip_prefix(prefix).and_then(short_target))
        }),
        "exec" if !input.trim().is_empty() => short_target(command),
        _ => short_target(input),
    }
}

fn command(name: &str, input: &Value) -> String {
    if name == "Bash"
        && let Some(command) = input["command"].as_str()
    {
        return command.to_owned();
    }
    [
        "command",
        "code",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
    ]
    .iter()
    .find_map(|field| input[*field].as_str())
    .map_or_else(|| name.to_owned(), |detail| format!("{name} {detail}"))
}

fn text_of(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_owned();
    }
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn source(text: &str) -> Source {
    let text = text.trim_start();
    if text.starts_with("<hc>") || text.starts_with("<hc ") {
        Source::HcNotice
    } else if text.starts_with("<troupe>") || text.starts_with("<troupe ") {
        Source::Forwarded
    } else {
        Source::User
    }
}

pub struct CommandOutput {
    pub head: String,
    pub tail: Option<String>,
    pub omitted_bytes: u32,
}

pub fn command_output(output: &str) -> CommandOutput {
    if output.len() <= COMMAND_LIMIT {
        return CommandOutput {
            head: output.to_owned(),
            tail: None,
            omitted_bytes: 0,
        };
    }
    let head_end = output.floor_char_boundary(COMMAND_EDGE);
    let tail_start = output.ceil_char_boundary(output.len() - COMMAND_EDGE);
    CommandOutput {
        head: output[..head_end].to_owned(),
        tail: Some(output[tail_start..].to_owned()),
        omitted_bytes: (tail_start - head_end) as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_user_paste_unwraps_only_matching_ids_before_classifying_input() {
        let repair = "Strip matching <pasted_content> wrappers in crates/trp/src/cli_parsers/transcript.rs before classifying Claude user text";
        for (body, expected_source) in [
            (
                "Inspect\n\n[Attached file a]\n[Attached image b]".to_owned(),
                Source::User,
            ),
            ("x".repeat(801), Source::User),
            (
                "<troupe>\none\ntwo\n</troupe>".to_owned(),
                Source::Forwarded,
            ),
            ("<hc>\none\ntwo\n</hc>".to_owned(), Source::HcNotice),
        ] {
            let wrapped = format!(
                "\n\n<pasted_content id=\"0afe\">\n{body}\n</pasted_content id=\"0afe\">\n"
            );
            for content in [json!(wrapped), json!([{"type":"text","text":wrapped}])] {
                let items = claude(&json!({"type":"user","message":{"content":content}})).unwrap();
                assert_eq!(items, vec![Item::User(body.clone())], "{repair}");
                let Item::User(parsed) = &items[0] else {
                    unreachable!()
                };
                assert_eq!(source(parsed), expected_source, "{repair}");
            }
            assert_eq!(
                claude_text("assistant", &wrapped),
                Some(Item::Manager(wrapped)),
                "{repair}"
            );
        }
        for (opening, closing) in [
            ("000a", "000b"),
            ("BEEF", "BEEF"),
            ("000", "000"),
            ("0000f", "0000f"),
        ] {
            let literal = format!(
                "<pasted_content id=\"{opening}\">\nbody\n</pasted_content id=\"{closing}\">"
            );
            assert_eq!(
                claude_text("user", &literal),
                Some(Item::User(literal)),
                "{repair}"
            );
        }
    }

    #[test]
    fn reads_claude_messages_tools_and_thoughts() {
        let user = json!({"type":"user","uuid":"u1","message":{"role":"user","content":"hello"}});
        let assistant = json!({"type":"assistant","uuid":"a1","message":{"role":"assistant","content":[
            {"type":"thinking","thinking":"plan"},
            {"type":"thinking","thinking":"","signature":"x"},
            {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}},
            {"type":"tool_use","id":"t2","name":"Read","input":{"file_path":"/a"}},
            {"type":"tool_use","id":"t3","name":"Agent","input":{"description":"Research","prompt":"..."}},
            {"type":"text","text":"done"}]}});
        let result = json!({"type":"user","uuid":"r1","message":{"role":"user","content":[
            {"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}]}});
        assert_eq!(claude(&user).unwrap(), vec![Item::User("hello".into())]);
        assert_eq!(
            claude(&assistant).unwrap(),
            vec![
                Item::Thought("plan".into()),
                Item::ToolUse {
                    codex_turn: None,
                    id: "t1".into(),
                    tool_name: "Bash".into(),
                    tool_kind: ToolKind::Command,
                    target: Some("ls".into()),
                    command: "ls".into(),
                    exec_command: false,
                },
                Item::ToolUse {
                    codex_turn: None,
                    id: "t2".into(),
                    tool_name: "Read".into(),
                    tool_kind: ToolKind::Read,
                    target: Some("/a".into()),
                    command: "Read /a".into(),
                    exec_command: false,
                },
                Item::Subagent {
                    id: "t3".into(),
                    target: None,
                    text: "Research".into()
                },
                Item::Progress {
                    text: "done".into(),
                    block: Some(5)
                },
            ]
        );
        assert_eq!(
            claude(&result).unwrap(),
            vec![Item::ToolResult {
                id: "t1".into(),
                output: "a\nb".into(),
                outcome: ToolOutcome::Completed,
            }]
        );
    }

    #[test]
    fn skips_meta_sidechain_summary_and_other_record_types() {
        for record in [
            json!({"type":"user","isMeta":true,"message":{"role":"user","content":"caveat"}}),
            json!({"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":"x"}}),
            json!({"type":"user","isCompactSummary":true,"message":{"role":"user","content":"summary"}}),
            json!({"type":"system","subtype":"turn_duration","durationMs":3}),
            json!({"type":"file-history-snapshot","snapshot":{}}),
            json!({"type":"assistant","message":{"role":"assistant","content":[
                {"type":"redacted_thinking","data":"x"},{"type":"server_tool_use","id":"s"}]}}),
        ] {
            assert_eq!(claude(&record).unwrap(), vec![], "{record}");
        }
    }

    #[test]
    fn claude_compaction_and_question_tool() {
        let boundary = json!({"type":"system","subtype":"compact_boundary","content":"Conversation compacted"});
        assert_eq!(claude(&boundary).unwrap(), vec![Item::Compaction]);
        let ask = json!({"type":"assistant","message":{"role":"assistant","content":[
            {"type":"tool_use","id":"q1","name":"AskUserQuestion","input":{"questions":[
                {"question":"Which comes first?","header":"Order","multiSelect":false,"options":[
                    {"label":"Fix the build first","description":"a"},{"label":"Write docs first","description":"b"}]}]}}]}});
        assert_eq!(
            claude(&ask).unwrap(),
            vec![
                Item::Question {
                    text: "Which comes first?".into(),
                    options: vec!["Fix the build first".into(), "Write docs first".into()],
                    send_text: false
                },
                Item::Awaiting {
                    id: "q1".into(),
                    send_text: false
                }
            ]
        );
    }

    #[test]
    fn claude_records_it_cannot_read_are_reported() {
        for record in [
            json!({"kind":"user","message":{"content":"hi"}}),
            json!({"type":"user","message":{"role":"user","content":{"text":"hi"}}}),
        ] {
            assert!(claude(&record).is_err(), "{record}");
        }
        assert_eq!(
            claude(&json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"hologram"}]}}))
                .unwrap(),
            [Item::Unknown("Unknown content block hologram".into())]
        );
        assert!(parse(&Cli::Claude, &json!("text"), "k").is_err());
    }

    fn codex_item(payload: Value) -> Value {
        json!({"timestamp":"2026-11-27T02:46:06.559Z","ordinal":3,"type":"response_item","payload":payload})
    }

    #[test]
    fn tool_targets_and_kinds_are_stable_across_cli_argument_shapes() {
        for (name, args, kind, target) in [
            (
                "Read",
                json!({"file_path":"file.rs"}),
                ToolKind::Read,
                "file.rs",
            ),
            (
                "replace_file_content",
                json!({"TargetFile":"file.rs","ReplacementContent":"large"}),
                ToolKind::Edit,
                "file.rs",
            ),
            (
                "Grep",
                json!({"path":".","pattern":"needle"}),
                ToolKind::Search,
                "needle",
            ),
            (
                "WebFetch",
                json!({"url":"https://example.com"}),
                ToolKind::Web,
                "https://example.com",
            ),
            (
                "exec_command",
                json!({"cmd":"echo first\necho second"}),
                ToolKind::Command,
                "echo first",
            ),
            (
                "send_message",
                json!({"task_name":"worker"}),
                ToolKind::Subagent,
                "worker",
            ),
            (
                "update_plan",
                json!({"description":"Check the build"}),
                ToolKind::Plan,
                "Check the build",
            ),
            (
                "mcp__server__lookup",
                json!({"query":"entry"}),
                ToolKind::Mcp,
                "entry",
            ),
            (
                "unknown",
                json!({"url":"https://example.com"}),
                ToolKind::Other,
                "https://example.com",
            ),
        ] {
            assert_eq!(tool_kind(name), kind);
            assert_eq!(tool_target(name, &args).as_deref(), Some(target));
        }
        let patch = "*** Begin Patch\n*** Update File: dir/file.rs\n@@\n-old\n+new\n*** End Patch";
        assert_eq!(
            custom_target("apply_patch", patch, "").as_deref(),
            Some("dir/file.rs")
        );
        assert_eq!(tool_target("unknown", &json!({"data":"secret"})), None);
    }

    #[test]
    fn agy_write_file_and_update_steps_use_edit_and_plan_kinds() {
        let record = json!({"type":"PLANNER_RESPONSE","step_index":4,"tool_calls":[
            {"name":"write_file","args":{"Path":"src/lib.rs"}},
            {"name":"update_steps","args":{"Steps":["Run tests"]}}]});
        let calls = agy(&record, "tools").unwrap();
        assert!(
            matches!(&calls[0], Item::ToolUse { tool_kind: ToolKind::Edit, target: Some(path), .. } if path == "src/lib.rs")
        );
        assert!(matches!(
            &calls[1],
            Item::ToolUse {
                tool_kind: ToolKind::Plan,
                ..
            }
        ));
    }

    #[test]
    fn errors_use_cli_result_signals() {
        let record = json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"t","is_error":true,"content":"read failed"}]}});
        assert!(matches!(
            claude(&record).unwrap().as_slice(),
            [Item::ToolResult {
                outcome: ToolOutcome::Failed,
                ..
            }]
        ));
        for (result, outcome) in [
            (
                json!({"isError":true,"content":[{"text":"problem"}]}),
                ToolOutcome::Failed,
            ),
            (json!({"status":"rejected"}), ToolOutcome::Rejected),
            (
                json!({"exit_code":0,"output":"Error: harmless\nProcess exited with code 2"}),
                ToolOutcome::Completed,
            ),
            (
                json!(
                    r#"exec_command failed: CreateProcess { message: "Rejected(rejected by user)" }"#
                ),
                ToolOutcome::Rejected,
            ),
            (
                json!({"metadata":{"exit_code":17},"output":"error"})
                    .to_string()
                    .into(),
                ToolOutcome::Failed,
            ),
            (
                json!([{"type":"input_text","text":"Script completed\nWall time 1 second\nOutput:\n"},
                    {"type":"input_text","text":r#"{"chunk_id":"c","exit_code":1,"output":"warning"}"#}]),
                ToolOutcome::Failed,
            ),
            (
                json!("Chunk ID: x\nWall time: 1s\nProcess exited with code 2\nOutput:\nerr"),
                ToolOutcome::Failed,
            ),
            (
                json!("Process exited with code 0\nOutput:\nProcess exited with code 7"),
                ToolOutcome::Completed,
            ),
        ] {
            let record =
                codex_item(json!({"type":"function_call_output","call_id":"t","output":result}));
            assert!(
                matches!(codex(&record).unwrap().as_slice(),
                [Item::ToolResult {outcome: actual, ..}] if *actual == outcome),
                "{result}"
            );
        }
        let record = json!({"type":"event_msg","payload":{"type":"item_completed","item":{
            "type":"CommandExecution","command":["/bin/sh","-c","false"],"exit_code":1}}});
        assert!(matches!(
            codex(&record).unwrap().as_slice(),
            [Item::CommandResult {
                outcome: ToolOutcome::Failed,
                ..
            }]
        ));
        for (status, content, outcome) in [
            ("ERROR", "cannot open file", ToolOutcome::Failed),
            (
                "DONE",
                "Command exited with code 0.\n\nError: simulated warning",
                ToolOutcome::Completed,
            ),
            (
                "DONE",
                "Command exited with code 1.\n\nOutput",
                ToolOutcome::Failed,
            ),
            ("REJECTED", "user denied", ToolOutcome::Rejected),
        ] {
            let result = json!({"step_index":4,"type":"GENERIC","status":status,"content":content});
            assert!(matches!(agy(&result,"k").unwrap().as_slice(),
                [Item::NextToolResult {outcome: actual, ..}] if *actual == outcome));
        }
        assert!(matches!(
            agy_task_result(
                "[Message] time sender=task priority=HIGH content=Task finished with result:\nCommand exited with code 23.\n\nLog: f"
            ),
            Some(Item::ToolResult {
                outcome: ToolOutcome::Failed,
                ..
            })
        ));
    }

    #[test]
    fn reads_codex_rollout_messages_tools_and_subagents() {
        let user = codex_item(
            json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Run checks"}],
            "internal_chat_message_metadata_passthrough":{"content_item_kinds":["user.text"]}}),
        );
        let injected = codex_item(
            json!({"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions\n<INSTRUCTIONS>x"}],
            "internal_chat_message_metadata_passthrough":{"content_item_kinds":["agents_md.instructions","environments.environment_context"]}}),
        );
        let legacy = codex_item(
            json!({"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n</environment_context>"}]}),
        );
        let developer = codex_item(
            json!({"type":"message","role":"developer","content":[{"type":"input_text","text":"rules"}]}),
        );
        let reply = codex_item(
            json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok","annotations":[]}]}),
        );
        let empty = codex_item(
            json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":""}]}),
        );
        let exec = codex_item(
            json!({"type":"custom_tool_call","call_id":"call_1","name":"exec",
            "input":"text(await tools.exec_command({cmd:\"make check\"}))\n"}),
        );
        let output = codex_item(json!({"type":"custom_tool_call_output","call_id":"call_1",
            "output":[{"type":"input_text","text":"Script completed\n"},{"type":"input_text","text":"done"}]}));
        let spawn = codex_item(
            json!({"type":"function_call","call_id":"call_2","name":"spawn_agent",
            "arguments":"{\"task_name\":\"Research\",\"message\":\"...\"}"}),
        );
        let wait = codex_item(
            json!({"type":"function_call","call_id":"call_3","name":"wait","arguments":"{\"cell_id\":\"5\"}"}),
        );
        let waited = codex_item(
            json!({"type":"function_call_output","call_id":"call_3","output":"still running"}),
        );
        let reasoning =
            codex_item(json!({"type":"reasoning","summary":[],"encrypted_content":"gAAA"}));
        let summary = codex_item(
            json!({"type":"reasoning","summary":[{"type":"summary_text","text":"Check logs first"}]}),
        );
        assert_eq!(codex(&user).unwrap(), vec![Item::User("Run checks".into())]);
        for record in [&injected, &legacy, &developer, &empty, &reasoning] {
            assert_eq!(codex(record).unwrap(), vec![], "{record}");
        }
        assert_eq!(codex(&reply).unwrap(), vec![Item::Manager("ok".into())]);
        assert_eq!(
            codex(&exec).unwrap(),
            vec![Item::ToolUse {
                codex_turn: None,
                id: "call_1".into(),
                tool_name: "exec".into(),
                tool_kind: ToolKind::Command,
                target: Some("make check".into()),
                command: "make check".into(),
                exec_command: true,
            }]
        );
        assert_eq!(
            codex(&output).unwrap(),
            vec![Item::ToolResult {
                id: "call_1".into(),
                output: "Script completed\n\ndone".into(),
                outcome: ToolOutcome::Completed,
            }]
        );
        assert_eq!(
            codex(&spawn).unwrap(),
            vec![Item::Subagent {
                id: "call_2".into(),
                target: Some("Research".into()),
                text: "Research".into()
            }]
        );
        assert_eq!(
            codex(&wait).unwrap(),
            vec![Item::ToolUse {
                codex_turn: None,
                id: "call_3".into(),
                tool_name: "wait".into(),
                tool_kind: ToolKind::Other,
                target: None,
                command: "wait {\"cell_id\":\"5\"}".into(),
                exec_command: false,
            }]
        );
        assert_eq!(
            codex(&waited).unwrap(),
            vec![Item::ToolResult {
                id: "call_3".into(),
                output: "still running".into(),
                outcome: ToolOutcome::Completed,
            }]
        );
        assert_eq!(
            codex(&summary).unwrap(),
            vec![Item::Thought("Check logs first".into())]
        );
    }

    #[test]
    fn reads_codex_completed_commands_after_an_interrupted_turn() {
        let event = json!({
            "type":"event_msg",
            "payload":{"type":"item_completed","item":{
                "type":"CommandExecution",
                "command":["/bin/bash","-lc","rg -n TODO . | head -80"],
                "parsed_cmd":[{"type":"unknown","cmd":"sh /var/tmp/hb.sh CX2 40"}],
                "aggregated_output":"CX2 DONE\n",
                "status":"completed"
            }}
        });
        assert_eq!(
            codex(&event).unwrap(),
            vec![Item::CommandResult {
                codex_turn: None,
                command: "rg -n TODO . | head -80".into(),
                output: "CX2 DONE\n".into(),
                process_id: None,
                outcome: ToolOutcome::Completed,
            }]
        );
    }

    #[test]
    fn reads_codex_user_aborted_tool_outputs_and_turn_aborted_events() {
        let after = codex_item(json!({
            "type":"custom_tool_call_output",
            "call_id":"call_1",
            "output":"aborted by user after 9.1s"
        }));
        assert_eq!(
            codex(&after).unwrap(),
            vec![Item::ToolResult {
                id: "call_1".into(),
                output: "aborted by user after 9.1s".into(),
                outcome: ToolOutcome::Interrupted,
            }]
        );
        let bare = codex_item(json!({
            "type":"function_call_output",
            "call_id":"call_2",
            "output":"aborted by user"
        }));
        assert_eq!(
            codex(&bare).unwrap(),
            vec![Item::ToolResult {
                id: "call_2".into(),
                output: "aborted by user".into(),
                outcome: ToolOutcome::Interrupted,
            }]
        );
        let multiline = codex_item(json!({
            "type":"function_call_output",
            "call_id":"call_3",
            "output":"aborted by user after 9.1s\nnext line"
        }));
        assert_eq!(
            codex(&multiline).unwrap(),
            vec![Item::ToolResult {
                id: "call_3".into(),
                output: "aborted by user after 9.1s\nnext line".into(),
                outcome: ToolOutcome::Completed,
            }]
        );
        let interrupted_turn = json!({
            "type":"event_msg",
            "payload":{"type":"turn_aborted","reason":"interrupted"}
        });
        assert_eq!(
            codex(&interrupted_turn).unwrap(),
            vec![Item::Interrupted(InterruptScope::PendingAndRunning)]
        );
        let replaced_turn = json!({
            "type":"event_msg",
            "payload":{"type":"turn_aborted","reason":"replaced"}
        });
        assert_eq!(codex(&replaced_turn).unwrap(), vec![]);
    }

    #[test]
    fn codex_exec_commands_keep_multiline_backticks_and_multiple_calls_safe() {
        let record = |input: &str| {
            codex(&codex_item(json!({
                "type":"custom_tool_call",
                "call_id":"call_1",
                "name":"exec",
                "input":input
            })))
            .unwrap()
        };
        assert_eq!(
            record("text(await tools.exec_command({cmd:\"python3 - <<'PY'\\nprint(1)\\nPY\"}))"),
            vec![Item::ToolUse {
                codex_turn: None,
                id: "call_1".into(),
                tool_name: "exec".into(),
                tool_kind: ToolKind::Command,
                target: Some("python3 - <<'PY'".into()),
                command: "python3 - <<'PY'\nprint(1)\nPY".into(),
                exec_command: true,
            }]
        );
        assert_eq!(
            record("text(await tools.exec_command({cmd:`ls \"a b\"`}))"),
            vec![Item::ToolUse {
                codex_turn: None,
                id: "call_1".into(),
                tool_name: "exec".into(),
                tool_kind: ToolKind::Command,
                target: Some("ls \"a b\"".into()),
                command: "ls \"a b\"".into(),
                exec_command: true,
            }]
        );
        let interpolated = r#"text(await tools.exec_command({cmd:`ls ${dir}`}))"#;
        assert_eq!(
            record(interpolated),
            vec![Item::ToolUse {
                codex_turn: None,
                id: "call_1".into(),
                tool_name: "exec".into(),
                tool_kind: ToolKind::Command,
                target: Some(interpolated.into()),
                command: interpolated.into(),
                exec_command: false,
            }]
        );
        assert_eq!(
            record(r#"text(await tools.exec_command({cmd:"echo \$HOME"}))"#),
            vec![Item::ToolUse {
                codex_turn: None,
                id: "call_1".into(),
                tool_name: "exec".into(),
                tool_kind: ToolKind::Command,
                target: Some("echo $HOME".into()),
                command: "echo $HOME".into(),
                exec_command: true,
            }]
        );
        assert_eq!(
            record("text(await tools.exec_command({cmd :  \"printf ok\"}))"),
            vec![Item::ToolUse {
                codex_turn: None,
                id: "call_1".into(),
                tool_name: "exec".into(),
                tool_kind: ToolKind::Command,
                target: Some("printf ok".into()),
                command: "printf ok".into(),
                exec_command: true,
            }]
        );
        let multiple = record(
            "text(await tools.exec_command({cmd:\"make build\"})); text(await tools.exec_command({cmd:\"make test\"}))",
        );
        assert_eq!(
            multiple,
            vec![Item::ToolUse {
                codex_turn: None,
                id: "call_1".into(),
                tool_name: "exec".into(),
                tool_kind: ToolKind::Command,
                target: Some("text(await tools.exec_command({cmd:\"make build\"})); text(await tools.exec_command({cmd:\"make test\"}))".into()),
                command: "text(await tools.exec_command({cmd:\"make build\"})); text(await tools.exec_command({cmd:\"make test\"}))".into(),
                exec_command: false,
            }]
        );
    }

    #[test]
    fn codex_marks_only_shell_command_calls_as_exec_command() {
        for (payload, expected_command, expected_exec) in [
            (
                json!({"type":"custom_tool_call","call_id":"c1","name":"apply_patch","input":"*** Begin Patch\n*** End Patch"}),
                "apply_patch *** Begin Patch\n*** End Patch",
                false,
            ),
            (
                json!({"type":"custom_tool_call","call_id":"c1b","name":"apply_patch","input":"*** Begin Patch\n+text(await tools.exec_command({cmd:\"ls\"}))\n*** End Patch"}),
                "apply_patch *** Begin Patch\n+text(await tools.exec_command({cmd:\"ls\"}))\n*** End Patch",
                false,
            ),
            (
                json!({"type":"custom_tool_call","call_id":"c1c","name":"noop","input":""}),
                "noop",
                false,
            ),
            (
                json!({"type":"custom_tool_call","call_id":"c1d","name":"exec","input":"text(await tools.write_stdin({session_id:50090,chars:\"\",yield_time_ms:40000}))"}),
                "text(await tools.write_stdin({session_id:50090,chars:\"\",yield_time_ms:40000}))",
                false,
            ),
            (
                json!({"type":"custom_tool_call","call_id":"c1e","name":"exec","input":"text(await tools.exec_command({cmd:\"make check\"}))"}),
                "make check",
                true,
            ),
            (
                json!({"type":"function_call","call_id":"c2","name":"mcp__linear__get_issue","arguments":"{\"cmd\":\"ENG-104\"}"}),
                "ENG-104",
                false,
            ),
            (
                json!({"type":"function_call","call_id":"c3","name":"exec_command","arguments":"{\"cmd\":\"git status\"}"}),
                "git status",
                true,
            ),
            (
                json!({"type":"function_call","call_id":"c4","name":"shell_command","arguments":"{\"command\":\"cargo test\"}"}),
                "cargo test",
                true,
            ),
            (
                json!({"type":"function_call","call_id":"c5","name":"shell","arguments":"{\"command\":[\"ls\",\"-la\"]}"}),
                "ls -la",
                true,
            ),
        ] {
            let parsed = codex(&codex_item(payload.clone())).unwrap();
            let [
                Item::ToolUse {
                    id,
                    command,
                    exec_command,
                    tool_name,
                    ..
                },
            ] = parsed.as_slice()
            else {
                panic!("expected a tool call for {payload}");
            };
            assert_eq!(tool_name, payload["name"].as_str().unwrap());
            assert_eq!(id, payload["call_id"].as_str().unwrap());
            assert_eq!(command, expected_command);
            assert_eq!(*exec_command, expected_exec);
        }
    }

    #[test]
    fn records_a_claude_permission_denial_before_execution() {
        let record = json!({
            "type":"user",
            "toolDenialBeforeRun":true,
            "message":{"role":"user","content":[{"type":"tool_result",
                "tool_use_id":"t1","content":"The user doesn't want to proceed","is_error":true}]}
        });
        assert_eq!(
            claude(&record).unwrap(),
            vec![Item::ToolResult {
                id: "t1".into(),
                output: "The user doesn't want to proceed".into(),
                outcome: ToolOutcome::NotExecuted,
            }]
        );
        let rejected = json!({
            "type":"user",
            "toolDenialKind":"user-rejected",
            "toolUseResult":"User rejected tool use",
            "message":{"role":"user","content":[{"type":"tool_result",
                "tool_use_id":"t2","content":"The user doesn't want to proceed with this tool use. STOP","is_error":true}]}
        });
        assert_eq!(
            claude(&rejected).unwrap(),
            vec![Item::ToolResult {
                id: "t2".into(),
                output: String::new(),
                outcome: ToolOutcome::Rejected,
            }]
        );
        let partial = json!({
            "type":"user",
            "toolUseResult":{"stdout":"Partial","stderr":"","interrupted":true},
            "message":{"role":"user","content":[{"type":"tool_result",
                "tool_use_id":"t3","content":"Partial"}]}
        });
        assert_eq!(
            claude(&partial).unwrap(),
            vec![Item::ToolResult {
                id: "t3".into(),
                output: "Partial".into(),
                outcome: ToolOutcome::Interrupted,
            }]
        );
    }

    #[test]
    fn codex_question_tools_compaction_and_metadata() {
        let async_ask = codex_item(
            json!({"type":"function_call","call_id":"c","name":"request_user_input_async",
            "arguments":"{\"questions\":[{\"title\":\"Cats or dogs?\",\"options\":[\"Cats\",\"Dogs\"]}]}"}),
        );
        let plan_ask = codex_item(
            json!({"type":"function_call","call_id":"d","name":"request_user_input",
            "arguments":"{\"questions\":[{\"header\":\"Season\",\"id\":\"season\",\"question\":\"Spring or fall?\",\"options\":[{\"label\":\"Spring\",\"description\":\"a\"},{\"label\":\"Fall\",\"description\":\"b\"}]}]}"}),
        );
        let notice = codex_item(
            json!({"type":"function_call","call_id":"e","name":"send_message_to_user_async",
            "arguments":"{\"message\":\"Progress: halfway\"}"}),
        );
        assert_eq!(
            codex(&async_ask).unwrap(),
            vec![
                Item::Question {
                    text: "Cats or dogs?".into(),
                    options: vec!["Cats".into(), "Dogs".into()],
                    send_text: true
                },
                Item::Awaiting {
                    id: "c".into(),
                    send_text: true
                }
            ]
        );
        assert_eq!(
            codex(&plan_ask).unwrap(),
            vec![
                Item::Question {
                    text: "Spring or fall?".into(),
                    options: vec!["Spring".into(), "Fall".into()],
                    send_text: false
                },
                Item::Awaiting {
                    id: "d".into(),
                    send_text: false
                }
            ]
        );
        assert_eq!(
            codex(&notice).unwrap(),
            vec![Item::Manager("Progress: halfway".into())]
        );
        let compacted = json!({"timestamp":"t","type":"compacted","payload":{"message":"","replacement_history":[]}});
        assert_eq!(codex(&compacted).unwrap(), vec![Item::Compaction]);
        for record in [
            json!({"timestamp":"t","type":"event_msg","payload":{"type":"context_compacted"}}),
            json!({"timestamp":"t","type":"event_msg","payload":{"type":"token_count"}}),
            json!({"timestamp":"t","type":"session_meta","payload":{}}),
            json!({"timestamp":"t","type":"turn_context","payload":{}}),
            codex_item(json!({"type":"additional_tools","tools":[]})),
            json!({"timestamp":"t","type":"response_turn","payload":{"type":"message"}}),
            codex_item(
                json!({"type":"agent_message","message":"Take a look","phase":"commentary"}),
            ),
            codex_item(json!({"type":"tool_search_call","call_id":"q","arguments":{"query":"x"}})),
        ] {
            assert_eq!(codex(&record).unwrap(), vec![], "{record}");
        }
        assert_eq!(
            codex(&codex_item(json!({"type":"hologram"}))).unwrap(),
            vec![Item::Unknown("Unknown response_item hologram".into())]
        );
        let report = codex_item(
            json!({"type":"agent_message","author":"/root/spec","recipient":"/root",
            "content":[{"type":"input_text","text":"Message Type: FINAL_ANSWER\nTask name: /root\nSender: /root/spec\nPayload:\nNo questions\n"}]}),
        );
        assert_eq!(
            codex(&report).unwrap(),
            vec![Item::SubagentReport {
                sender: "/root/spec".into(),
                text: "No questions".into()
            }]
        );
        let progress = codex_item(
            json!({"type":"agent_message","author":"/root/spec","recipient":"/root",
            "content":[{"type":"input_text","text":"Message Type: MESSAGE\nTask name: /root\nSender: /root/spec\nPayload:\n"}]}),
        );
        assert_eq!(codex(&progress).unwrap(), vec![]);
        for record in [
            json!({"timestamp":"t","kind":"response_item","payload":{"type":"message"}}),
            codex_item(json!({"type":"message","role":"assistant","text":"x"})),
            codex_item(json!({"type":"function_call","name":"exec"})),
            codex_item(json!({"payload":"x"})),
        ] {
            assert!(codex(&record).is_err(), "{record}");
        }
    }

    #[test]
    fn reads_agy_steps_and_strips_the_request_wrapper() {
        let user = json!({"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE",
            "created_at":"2026-11-27T02:53:27Z",
            "content":"<USER_REQUEST>\n<hc>t4 exited</hc>\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: x.\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\ny\n</USER_SETTINGS_CHANGE>"});
        assert_eq!(
            agy(&user, "k").unwrap(),
            vec![Item::User("<hc>t4 exited</hc>".into())]
        );
        let plain = json!({"step_index":1,"type":"USER_INPUT","content":"Typed directly"});
        assert_eq!(
            agy(&plain, "k").unwrap(),
            vec![Item::User("Typed directly".into())]
        );
        let planner = json!({"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE",
            "thinking":"Run a command first\n\n","tool_calls":[
                {"name":"run_command","args":{"CommandLine":"make check","WaitMsBeforeAsync":5000}},
                {"name":"read_file","args":{"Path":"/a"}},
                {"name":"invoke_subagent","args":{"Prompt":"Research","Role":"Explorer","TypeName":"explorer"}},
                {"name":"ask_question","args":{"questions":[{"is_multi_select":false,"question":"Which comes first?","options":["A","B"]}]}}]});
        assert_eq!(
            agy(&planner, "k3").unwrap(),
            vec![
                Item::Thought("Run a command first\n\n".into()),
                Item::ToolUse {
                    codex_turn: None,
                    id: "k3/0".into(),
                    tool_name: "run_command".into(),
                    tool_kind: ToolKind::Command,
                    target: Some("make check".into()),
                    command: "make check".into(),
                    exec_command: false,
                },
                Item::ToolUse {
                    codex_turn: None,
                    id: "k3/1".into(),
                    tool_name: "read_file".into(),
                    tool_kind: ToolKind::Read,
                    target: Some("/a".into()),
                    command: "read_file /a".into(),
                    exec_command: false,
                },
                Item::Subagent {
                    id: "k3/2".into(),
                    target: None,
                    text: "Research".into()
                },
                Item::Question {
                    text: "Which comes first?".into(),
                    options: vec!["A".into(), "B".into()],
                    send_text: false
                },
                Item::Awaiting {
                    id: "k3/3".into(),
                    send_text: false
                },
            ]
        );
        let reply = json!({"step_index":5,"type":"PLANNER_RESPONSE","content":"done"});
        assert_eq!(
            agy(&reply, "k").unwrap(),
            vec![Item::Manager("done".into())]
        );
        let in_progress =
            json!({"step_index":4,"type":"GENERIC","status":"RUNNING","content":"Starting..."});
        assert!(agy(&in_progress, "k").unwrap().is_empty());
        let result = json!({"step_index":4,"type":"GENERIC","status":"DONE","content":"Command exited with code 0."});
        assert_eq!(
            agy(&result, "k").unwrap(),
            vec![Item::NextToolResult {
                outcome: ToolOutcome::Completed,
                output: "Command exited with code 0.".into()
            }]
        );
        let system =
            json!({"step_index":6,"source":"SYSTEM","type":"SYSTEM_MESSAGE","content":"Reminder"});
        assert_eq!(agy(&system, "k").unwrap(), vec![]);
        for record in [
            json!({"step":1,"type":"USER_INPUT","content":"x"}),
            json!({"step_index":1,"kind":"USER_INPUT","content":"x"}),
            json!({"step_index":1,"type":"USER_INPUT","content":{"text":"x"}}),
            json!({"step_index":1,"type":"PLANNER_RESPONSE","tool_calls":{"name":"x"}}),
        ] {
            assert!(agy(&record, "k").is_err(), "{record}");
        }
        assert_eq!(
            agy(&json!({"step_index":1,"type":"HOLOGRAM"}), "k").unwrap(),
            vec![]
        );
    }

    #[test]
    fn reads_the_options_block_at_the_end_of_a_reply() {
        assert_eq!(
            options(
                "What should I do first?\n\nOptions:\n- Fix the build first\n- Write docs first\n"
            ),
            (
                "What should I do first?".into(),
                vec![
                    "Fix the build first".to_owned(),
                    "Write docs first".to_owned()
                ]
            )
        );
        for text in [
            "No options",
            "Options:\n- A\nOne more line",
            "Options:\n",
            "Options\n- A",
            "1. A\n2. B",
        ] {
            assert_eq!(options(text), (text.to_owned(), vec![]), "{text}");
        }
    }

    #[test]
    fn tells_sources_apart_by_their_leading_tag() {
        assert_eq!(source("<hc>t3 finished</hc>"), Source::HcNotice);
        assert_eq!(
            source("\n<troupe from=\"rd\">Report</troupe>"),
            Source::Forwarded
        );
        assert_eq!(source("See the <hc> tag"), Source::User);
    }

    #[test]
    fn keeps_32k_at_each_end_of_long_command_output() {
        let output = format!(
            "{}{}{}",
            "a".repeat(32 * 1024),
            "b".repeat(36 * 1024),
            "c".repeat(32 * 1024)
        );
        let kept = command_output(&output);
        assert_eq!(kept.head, "a".repeat(32 * 1024));
        assert_eq!(kept.tail, Some("c".repeat(32 * 1024)));
        assert_eq!(kept.omitted_bytes, 36 * 1024);
        let short = command_output(&"x".repeat(64 * 1024));
        assert_eq!(
            (short.head.len(), short.tail, short.omitted_bytes),
            (64 * 1024, None, 0)
        );
    }

    #[test]
    fn cuts_long_output_on_character_boundaries() {
        let output = "€".repeat(40 * 1024);
        let kept = command_output(&output);
        let tail = kept.tail.unwrap();
        assert!(kept.head.len() <= 32 * 1024 && tail.len() <= 32 * 1024);
        assert_eq!(
            kept.head.len() + tail.len() + kept.omitted_bytes as usize,
            output.len()
        );
    }

    #[test]
    fn agy_request_keeps_a_closing_tag_the_user_typed() {
        assert_eq!(
            agy_request(
                "<USER_REQUEST>\nWrite the </USER_REQUEST> tag\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nx\n</ADDITIONAL_METADATA>"
            ),
            "Write the </USER_REQUEST> tag"
        );
    }
}
