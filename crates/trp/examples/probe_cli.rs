use anyhow::{Result, anyhow, ensure};
use serde::Deserialize;
use serde_json::Value;
use troupe_contract::config::Cli;
use trp::{hook, transcript};

#[derive(Deserialize)]
struct Capture {
    screen: String,
    hooks: Vec<Value>,
    transcript: Vec<Value>,
}

fn main() -> Result<()> {
    let cli = match std::env::args().nth(1).as_deref() {
        Some("claude") => Cli::Claude,
        Some("codex") => Cli::Codex,
        Some("agy") => Cli::Agy,
        _ => anyhow::bail!("expected claude, codex or agy"),
    };
    let capture: Capture =
        serde_json::from_reader(std::io::stdin().lock()).map_err(|_| anyhow!("invalid capture"))?;
    serde_json::to_writer(std::io::stdout().lock(), &verify_turn(&cli, capture)?)?;
    Ok(())
}

fn verify_turn(cli: &Cli, capture: Capture) -> Result<[usize; 2]> {
    let name = match cli {
        Cli::Claude => "claude",
        Cli::Codex => "codex",
        Cli::Agy => "agy",
    };
    ensure!(
        !capture.screen.trim().is_empty()
            && trp::screen::empty_input(&capture.screen, None, Some(name)),
        "screen did not contain a ready input"
    );
    let mut events = Vec::new();
    for raw in capture.hooks {
        let fields = hook::fields("hook", raw);
        let event = hook::event_name(&fields).ok_or_else(|| anyhow!("unrecognized hook event"))?;
        if *cli == Cli::Agy && event == "Stop" {
            ensure!(fields["fullyIdle"].is_boolean(), "invalid Stop fullyIdle");
        }
        events.push(event.to_owned());
    }
    ensure!(
        events.first().is_some_and(|name| name == "SessionStart")
            && events.iter().any(|name| name == "Stop"),
        "missing session start or stop"
    );
    dialogue_records(cli, &capture.transcript)
}

fn dialogue_records(cli: &Cli, records: &[Value]) -> Result<[usize; 2]> {
    let mut indices = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let items = transcript::parse(cli, record, &index.to_string())
            .map_err(|_| anyhow!("invalid transcript record at line {}", index + 1))?;
        for item in items {
            let expected = match item {
                transcript::Item::User(text) => {
                    indices.is_empty() && text.trim() == "Reply with exactly PROBE_OK."
                }
                transcript::Item::Manager(text) => indices.len() == 1 && text.trim() == "PROBE_OK",
                _ => continue,
            };
            ensure!(
                expected,
                "unexpected dialogue message at transcript line {}",
                index + 1
            );
            indices.push(index);
        }
    }
    indices
        .try_into()
        .map_err(|_| anyhow!("incomplete transcript dialogue"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dialogue_records_skip_injected_codex_context_and_claude_metadata() -> Result<()> {
        let prompt = "Reply with exactly PROBE_OK.";
        let private = "PRIVATE_VALUE";
        let user = |text: &str| {
            json!({"type":"response_item","payload":{"type":"message","role":"user",
            "content":[{"type":"input_text","text":text}]}})
        };
        let mut injected = user(private);
        injected["payload"]["internal_chat_message_metadata_passthrough"] =
            json!({"content_item_kinds":[private]});
        let records = [
            injected,
            user(&format!("<environment_context>{private}")),
            user(prompt),
            json!({"type":"response_item","payload":{"type":"message","role":"assistant",
                "content":[{"type":"output_text","text":"PROBE_OK"}]}}),
        ];
        assert_eq!(dialogue_records(&Cli::Codex, &records)?, [2, 3]);
        let mut records: Vec<_> = ["isMeta", "isSidechain", "isCompactSummary"]
            .iter()
            .map(|flag| json!({"type":"user", *flag:true, "message":{"content":private}}))
            .collect();
        records.extend([
            json!({"type":"user","message":{"content":prompt}}),
            json!({"type":"assistant","message":{"content":"PROBE_OK"}}),
        ]);
        assert_eq!(dialogue_records(&Cli::Claude, &records)?, [3, 4]);
        Ok(())
    }

    #[test]
    fn unexpected_missing_or_repeated_messages_fail_without_echoing_text() {
        let user = json!({"type":"user","message":{"content":"Reply with exactly PROBE_OK."}});
        let reply = json!({"type":"assistant","message":{"content":"PROBE_OK"}});
        let private = json!({"type":"user","message":{"content":"PRIVATE_VALUE"}});
        for records in [
            vec![],
            vec![user.clone()],
            vec![reply.clone(), user.clone()],
            vec![private.clone(), user.clone(), reply.clone()],
            vec![user.clone(), user.clone(), reply.clone()],
            vec![user.clone(), reply.clone(), private],
            vec![user, reply.clone(), reply],
        ] {
            let error = dialogue_records(&Cli::Claude, &records).unwrap_err();
            assert!(!error.to_string().contains("PRIVATE_VALUE"));
        }
    }

    #[test]
    fn exported_probe_turns_replay_through_current_parsers() -> Result<()> {
        let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let mut replayed = 0;
        for (name, cli) in [
            ("agy", Cli::Agy),
            ("claude", Cli::Claude),
            ("codex", Cli::Codex),
        ] {
            let path = fixtures.join(name).join("probe-turn.json");
            match std::fs::File::open(path) {
                Ok(file) => {
                    verify_turn(&cli, serde_json::from_reader(file)?)?;
                    replayed += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        ensure!(replayed > 0, "missing exported probe corpus");
        Ok(())
    }
}
