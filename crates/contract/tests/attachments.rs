use serde_json::{from_value, json, to_value};
use troupe_contract::{conversation::ConversationContent, params::ConversationSend};

#[test]
fn user_attachments_round_trip_and_plain_text_history_keeps_its_wire_shape() {
    let plain = json!({"kind":"user","text":"older entry"});
    let message = json!({"kind":"user","text":"","attachments":[{
        "id":"attachment:01","name":"screen.png","kind":"image",
        "mimeType":"image/png","sizeBytes":256,"remotePath":"/session/attachments/01-screen.png"
    }]});
    for wire in [plain, message] {
        let entry = from_value::<ConversationContent>(wire.clone()).unwrap();
        assert_eq!(to_value(entry).unwrap(), wire);
    }

    let old: ConversationSend =
        from_value(json!({"sessionId":"session:1","text":"hello"})).unwrap();
    assert!(old.attachment_ids.is_empty());
    let wire = json!({"sessionId":"session:1","text":"","attachmentIds":["attachment:01"]});
    assert_eq!(
        to_value(from_value::<ConversationSend>(wire.clone()).unwrap()).unwrap(),
        wire
    );
}

#[test]
fn quote_limit_counts_unicode_characters_and_history_retains_the_original_excerpt() {
    use troupe_contract::conversation::{ConversationEntry, ConversationSendMode};
    let quote = json!({"entryId":"one","author":"Manager","excerpt":"€".repeat(2000)});
    let request: ConversationSend =
        from_value(json!({"sessionId":"s","text":"reply","quote":quote})).unwrap();
    assert_eq!(request.mode, ConversationSendMode::Auto);
    assert_eq!(to_value(request.quote).unwrap(), quote);
    let entry = json!({"id":"two","sessionId":"s","turnId":"t","createdAt":"now","content":{"kind":"user","text":"reply","quote":quote}});
    assert_eq!(
        to_value(from_value::<ConversationEntry>(entry.clone()).unwrap()).unwrap(),
        entry
    );
    let too_long = json!({"sessionId":"s","text":"reply","quote":{"author":"Manager","excerpt":"€".repeat(2001)}});
    assert!(from_value::<ConversationSend>(too_long).is_err());
}

#[test]
fn old_session_snapshots_keep_their_shape_and_default_to_an_active_empty_queue() {
    use troupe_contract::domain::Session;
    let wire = json!({
        "id":"session:one","managerId":"manager:one","name":"old","phase":"draft","teamId":"team:one",
        "worktreeId":null,"managerShortId":"s1","managerTerminal":null,"conversationState":{"kind":"ready"},
        "managerState":{"kind":"closed"},"currentProfileId":null,"cliSessions":[]
    });
    let old = from_value::<Session>(wire.clone()).unwrap();
    assert!(old.queued_messages.is_empty() && !old.queue_paused);
    assert!(old.context_usage.is_none() && old.quota_limit.is_none());
    assert_eq!(to_value(old).unwrap(), wire);
}
