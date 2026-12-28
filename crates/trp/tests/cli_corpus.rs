use serde_json::{Value, json};
use troupe_contract::{config::Cli, conversation::ToolKind};
use trp::{
    hook,
    transcript::{self, Item, ToolOutcome},
};

fn items(cli: Cli, sample: &str) -> Vec<Item> {
    sample
        .lines()
        .flat_map(|line| {
            let record: Value = serde_json::from_str(line).unwrap();
            let key = transcript::key(&record, line.as_bytes());
            transcript::parse(&cli, &record, &key).unwrap()
        })
        .collect()
}

#[test]
fn cli_corpus_claude_denial_before_execution() {
    assert_eq!(
        items(
            Cli::Claude,
            include_str!("fixtures/claude/denied-before-execution.jsonl"),
        ),
        [
            Item::User("Request".into()),
            Item::ToolUse {
                codex_turn: None,
                id: "tool".into(),
                command: "echo fixture".into(),
                exec_command: false,
                tool_name: "Bash".into(),
                tool_kind: ToolKind::Command,
                target: Some("echo fixture".into()),
            },
            Item::ToolResult {
                id: "tool".into(),
                output: String::new(),
                outcome: ToolOutcome::NotExecuted,
            },
        ],
    );
}

#[test]
fn cli_corpus_two_turns_preserve_message_order_and_strip_metadata() {
    for (cli, sample) in [
        (Cli::Codex, include_str!("fixtures/codex/two-turns.jsonl")),
        (Cli::Agy, include_str!("fixtures/agy/wrapped-turns.jsonl")),
    ] {
        assert_eq!(
            items(cli, sample),
            [
                Item::User("First request".into()),
                Item::Manager("First reply".into()),
                Item::User("Second request".into()),
                Item::Manager("Second reply".into()),
            ],
        );
    }
}

#[test]
fn cli_corpus_hook_callbacks_keep_the_event_and_its_fields() {
    for (sample, event, expected) in [
        (
            include_str!("fixtures/claude/permission-request.json"),
            "PermissionRequest",
            json!({"hook_event_name":"PermissionRequest", "session_id":"session",
                "transcript_path":"/fixture/transcript.jsonl", "tool_name":"Bash", "command":"echo fixture"}),
        ),
        (
            include_str!("fixtures/codex/stop.json"),
            "Stop",
            json!({"hook_event_name":"Stop", "session_id":"session", "model":"gpt-6.2-sol",
                "transcript_path":"/fixture/transcript.jsonl", "last_assistant_message":"Reply"}),
        ),
        (
            include_str!("fixtures/agy/pre-tool-use.json"),
            "PreToolUse",
            json!({"hookEventName":"PreToolUse", "conversationId":"session", "lastUserInput":"Request",
                "transcriptPath":"/fixture/transcript.jsonl", "modelName":"gemini-3.8-flash-medium",
                "tool_name":"run_command", "tool_use_id":"tool", "target":"echo fixture"}),
        ),
    ] {
        let fields = hook::fields("hook", serde_json::from_str(sample).unwrap());
        assert_eq!(hook::event_name(&fields), Some(event));
        assert_eq!(fields, expected, "{event}");
    }
}

#[test]
fn cli_corpus_codex_rollout_ownership_requires_one_complete_bounded_header() {
    use hook::CodexHeader;
    let parent = include_bytes!("fixtures/codex/parent-rollout.jsonl");
    let child = include_bytes!("fixtures/codex/child-rollout.jsonl");
    let owner = "11111111-1111-4111-8111-111111111111".to_owned();
    assert_eq!(hook::codex_header(parent), CodexHeader::Main(owner.clone()));
    assert_eq!(hook::codex_header(child), CodexHeader::Child(Some(owner)));
    assert_eq!(
        hook::codex_header(child.trim_ascii_end()),
        CodexHeader::Pending
    );
    assert_eq!(hook::codex_header(b"{broken\n"), CodexHeader::Invalid);
    let mut header = vec![b' '; transcript::READ_LIMIT - child.len()];
    header.extend_from_slice(child);
    assert!(matches!(hook::codex_header(&header), CodexHeader::Child(_)));
    header.insert(0, b' ');
    assert_eq!(hook::codex_header(&header), CodexHeader::Invalid);
}
