use super::tests::{codex_say, entries, fixture_for};
use super::{Cli, cursor, store_chunk};
use proptest::prelude::*;
use proptest::test_runner::TestRunner;
use serde_json::{Value, json};
use std::cell::RefCell;
use trp::transcript::{Item, READ_LIMIT, parse};

#[test]
fn dirty_jsonl_recovers_at_newline_and_keeps_the_unfinished_record() {
    for cli in [Cli::Claude, Cli::Codex, Cli::Agy] {
        let message = match cli {
            Cli::Claude => json!({"type":"assistant","message":{"content":"complete"}}).to_string(),
            Cli::Codex => codex_say("complete").trim_end().to_owned(),
            Cli::Agy => {
                json!({"type":"PLANNER_RESPONSE","step_index":2,"content":"complete"}).to_string()
            }
        };
        let (_dir, store, transcript) = fixture_for(cli);
        let db = RefCell::new(store.db);
        let cases = (
            prop::collection::vec(any::<u8>(), 0..96),
            1..message.len(),
            prop_oneof![0..96usize, 65536usize..65600],
        );
        TestRunner::new(ProptestConfig::with_cases(24))
            .run(&cases, |(noise, cut, length)| {
                let mut db = db.borrow_mut();
                let tx = db.transaction().unwrap();
                let mut dirty = message.as_bytes()[..cut].to_vec();
                dirty.extend_from_slice(b"\n{\"text\":\"");
                dirty.extend(noise.into_iter().filter(|&byte| byte != b'\n'));
                dirty.extend_from_slice(b"\xf0\x9f\"}\n");
                let wrong = json!({"nested":[null,{}, "x".repeat(length)]});
                let record = match transcript.cli {
                    Cli::Claude => json!({"type":"assistant","message":{"content":wrong}}),
                    Cli::Codex => {
                        json!({"type":"response_item","payload":{"type":"message","content":wrong}})
                    }
                    Cli::Agy => {
                        json!({"type":"PLANNER_RESPONSE","step_index":1,"tool_calls":wrong})
                    }
                };
                serde_json::to_writer(&mut dirty, &record).unwrap();
                dirty.push(b'\n');
                let complete_lines = dirty.len() as u64;
                dirty.extend_from_slice(&message.as_bytes()[..cut]);
                let before = cursor(&tx, &transcript).unwrap();
                let consumed = store_chunk(&tx, &transcript, &before, &dirty, false)
                    .unwrap()
                    .expect("active transcript");
                prop_assert_eq!(consumed, complete_lines);
                let after = cursor(&tx, &transcript).unwrap();
                prop_assert_eq!(after.offset, complete_lines);
                let valid = format!("{message}\n");
                let consumed = store_chunk(&tx, &transcript, &after, valid.as_bytes(), false)
                    .unwrap()
                    .expect("active transcript");
                prop_assert_eq!(consumed, valid.len() as u64);
                let content = entries(&tx);
                prop_assert_eq!(
                    content.last(),
                    Some(&json!({"kind":"manager","text":"complete","options":[]}))
                );
                prop_assert!(
                    content[..content.len() - 1]
                        .iter()
                        .all(|item| item["kind"] == "unrecognized")
                );
                Ok(())
            })
            .unwrap();
    }
}

fn question_record(cli: &Cli, args: &Value) -> Value {
    match cli {
        Cli::Claude => json!({"type":"assistant","message":{"content":[{
            "type":"tool_use","id":"q","name":"AskUserQuestion","input":args
        }]}}),
        Cli::Codex => json!({"type":"response_item","payload":{
            "type":"function_call","call_id":"q","name":"request_user_input","arguments":args.to_string()
        }}),
        Cli::Agy => json!({"type":"PLANNER_RESPONSE","step_index":0,
            "tool_calls":[{"name":"ask_question","args":args}]}),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn nested_questions_keep_only_string_options(
        noise in prop::collection::vec(any::<u8>(), 0..96),
        padding in prop_oneof![0..96usize, 65536usize..65600],
        wrong in prop::sample::select(vec![Value::Null, json!({}), json!([]), json!(1)]),
    ) {
        let label = format!("{}\x1b]7501;{}", "€".repeat(padding/3), String::from_utf8_lossy(&noise));
        let args = json!({"questions":[null,{},{"question":wrong},{
            "question":"Choose", "options":[null,{},[],{"label":wrong},{"label":label},"plain"]
        }]});
        for cli in [Cli::Claude, Cli::Codex, Cli::Agy] {
            let empty = question_record(&cli, &json!({"questions":wrong}));
            prop_assert!(parse(&cli, &empty, "row").unwrap().is_empty());
            let record = question_record(&cli, &args);
            let expected = vec![
                Item::Question { text: "Choose".into(), options: vec![label.clone(), "plain".into()], send_text: false },
                Item::Awaiting { id: if cli == Cli::Agy { "row/0" } else { "q" }.into(), send_text: false },
            ];
            prop_assert_eq!(parse(&cli, &record, "row").unwrap(), expected);
        }
    }
}

#[test]
fn full_chunk_skips_oversized_line_through_the_next_newline() {
    let (_dir, mut store, transcript) = fixture_for(Cli::Claude);
    let tx = store.db.transaction().unwrap();
    let before = cursor(&tx, &transcript).unwrap();
    let oversized = vec![b'x'; READ_LIMIT];
    let consumed = store_chunk(&tx, &transcript, &before, &oversized, true)
        .unwrap()
        .expect("active transcript");
    assert_eq!(consumed, READ_LIMIT as u64);
    let after = cursor(&tx, &transcript).unwrap();
    assert!(after.skipping);
    assert_eq!(after.offset, consumed);
    let tail = b"{\"type\":\"assistant\",\"message\":{\"content\":\"still oversized\"}}\n{\"type\":\"assistant\",\"message\":{\"content\":\"next\"}}\n";
    assert_eq!(
        store_chunk(&tx, &transcript, &after, tail, false)
            .unwrap()
            .expect("active transcript"),
        tail.len() as u64
    );
    let recovered = cursor(&tx, &transcript).unwrap();
    assert_eq!(recovered.offset, consumed + tail.len() as u64);
    assert!(!recovered.skipping);
    assert_eq!(
        entries(&tx),
        [json!({"kind":"manager","text":"next","options":[]})]
    );
}
