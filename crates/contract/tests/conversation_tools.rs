use serde_json::{from_value, json, to_value};
use troupe_contract::conversation::ConversationContent;
use troupe_contract::domain::Session;

#[test]
fn command_history_round_trips_with_and_without_live_tool_fields() {
    let legacy = json!({"kind":"command","stepId":"c1","command":"pwd","head":"","tail":null,"truncated":false,"omittedBytes":0});
    let mut running = legacy.clone();
    running.as_object_mut().unwrap().extend(
        json!({
            "toolName":"Bash","toolKind":"command","target":"pwd",
            "startedAt":"2026-12-09T12:00:00.123Z","running":true
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    let mut failed = running.clone();
    failed.as_object_mut().unwrap().remove("running");
    failed["failed"] = json!(true);
    failed["finishedAt"] = json!("2026-12-09T12:00:01.000Z");
    for wire in [legacy, running, failed] {
        assert_eq!(
            to_value(from_value::<ConversationContent>(wire.clone()).unwrap()).unwrap(),
            wire
        );
    }
}

#[test]
fn session_history_without_reply_started_at_remains_readable() {
    let legacy = json!({
        "id":"session:s", "managerId":"manager:m", "name":"n", "phase":"executing",
        "teamId":"team:t", "worktreeId":null, "managerShortId":"m1", "managerTerminal":null,
        "conversationState":{"kind":"replying"}, "managerState":{"kind":"closed"},
        "currentProfileId":null, "cliSessions":[]
    });
    let session: Session = from_value(legacy.clone())
        .expect("Keep replyStartedAt optional so older Session records can still be opened");
    assert!(
        session.reply_started_at.is_none(),
        "Default a missing replyStartedAt to None"
    );
    assert_eq!(
        to_value(session).unwrap(),
        legacy,
        "Omit an unknown reply start time when serializing a legacy Session"
    );
}
