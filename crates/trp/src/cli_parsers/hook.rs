use serde_json::{Map, Value, json};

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
        ],
    );
    let event = event_name(&input).unwrap_or("");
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
