use super::*;
use proptest::prelude::*;
use proptest::test_runner::{Config as ProptestConfig, TestRunner};
use std::collections::{BTreeMap, BTreeSet};
use troupe_contract::config::Cli;
use troupe_contract::domain::{Activity, ConversationState, PaneState, Session};

fn proptest_config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(cases)
    }
}

fn open_db() -> RefCell<Connection> {
    RefCell::new(crate::db::test_connection().unwrap())
}

fn codex_item(payload: Value) -> String {
    json!({"type": "response_item", "payload": payload}).to_string() + "\n"
}

fn codex_user(text: &str) -> String {
    codex_item(json!({
        "type": "message",
        "role": "user",
        "content": [{"type": "input_text", "text": text}]
    }))
}

fn codex_exec(id: &str, command: &str) -> String {
    let cmd = serde_json::to_string(command).unwrap();
    codex_item(json!({
        "type": "custom_tool_call",
        "call_id": id,
        "name": "exec",
        "input": format!("text(await tools.exec_command({{cmd:{cmd}}}))")
    }))
}

fn codex_running_output(id: &str, cell: u32, process_id: i64) -> String {
    let output = format!(
        "Script running with cell ID {cell}\n{}",
        json!({"session_id": process_id})
    );
    codex_item(json!({
        "type": "custom_tool_call_output",
        "call_id": id,
        "output": output
    }))
}

fn codex_call_done_output(id: &str, output: &str) -> String {
    codex_item(json!({
        "type": "custom_tool_call_output",
        "call_id": id,
        "output": output
    }))
}

fn codex_command_completion(command: &str, process_id: i64, output: &str) -> String {
    let item = json!({
        "type": "CommandExecution",
        "command": ["/bin/bash", "-lc", command],
        "parsed_cmd": [{"type": "unknown", "cmd": command}],
        "process_id": process_id,
        "aggregated_output": output
    });
    json!({"type": "event_msg", "payload": {"type": "item_completed", "item": item}}).to_string()
        + "\n"
}

fn codex_transcript() -> manager_transcript::Transcript {
    manager_transcript::Transcript {
        session: "session:s".into(),
        path: "p".into(),
        cli: Cli::Codex,
    }
}

fn feed_transcript(db: &mut Connection, chunk: &str) {
    if chunk.is_empty() {
        return;
    }
    let t = codex_transcript();
    let cur = manager_transcript::cursor(db, &t).unwrap();
    manager_transcript::store(db, &t, &cur, chunk.as_bytes(), false).unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConvKind {
    Ready,
    Replying,
    TerminalFallback,
    Stopped,
}

impl ConvKind {
    fn to_json(self) -> Value {
        match self {
            Self::Ready => json!({"kind": "ready"}),
            Self::Replying => json!({"kind": "replying"}),
            Self::TerminalFallback => json!({"kind": "terminalFallback", "reason": "err"}),
            Self::Stopped => json!({"kind": "stopped"}),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MgrStateKind {
    Idle,
    Working,
    Done,
    BlockedPermission,
    BlockedExited,
    OfflineIdle,
    Switching,
    Closed,
}

impl MgrStateKind {
    fn to_json(self) -> Value {
        match self {
            Self::Idle => json!({"kind": "known", "activity": {"kind": "idle"}}),
            Self::Working => json!({"kind": "known", "activity": {"kind": "working"}}),
            Self::Done => json!({"kind": "known", "activity": {"kind": "done"}}),
            Self::BlockedPermission => json!({
                "kind": "known",
                "activity": {
                    "kind": "blocked",
                    "reason": "permission",
                    "message": "allow?",
                    "actions": ["openTerminal"],
                    "quotaExhausted": null
                }
            }),
            Self::BlockedExited => json!({
                "kind": "known",
                "activity": {
                    "kind": "blocked",
                    "reason": "error",
                    "message": "User exited CLI",
                    "actions": ["relaunch"],
                    "quotaExhausted": null
                }
            }),
            Self::OfflineIdle => json!({
                "kind": "unknown",
                "reason": "offline",
                "lastKnown": {"kind": "idle"},
                "lastLines": []
            }),
            Self::Switching => json!({
                "kind": "switching",
                "from": "profile:a",
                "to": "profile:b",
                "cause": "manual"
            }),
            Self::Closed => json!({"kind": "closed"}),
        }
    }

    fn is_idle(self) -> bool {
        matches!(self, Self::Idle)
    }

    fn is_stopped(self) -> bool {
        matches!(self, Self::BlockedExited | Self::Closed)
    }
}

fn seed_session(db: &mut Connection, conv: ConvKind, mgr: MgrStateKind, osc_token: Option<&str>) {
    let session: Session = serde_json::from_value(json!({
        "id": "session:s",
        "managerId": "manager:m",
        "name": "n",
        "phase": "executing",
        "teamId": "team:t",
        "worktreeId": null,
        "managerShortId": "m1",
        "managerTerminal": {"machineId": "machine:a", "hcTerminalId": "t1"},
        "conversationState": conv.to_json(),
        "managerState": mgr.to_json(),
        "currentProfileId": null,
        "cliSessions": []
    }))
    .unwrap();
    let tx = db.transaction().unwrap();
    crate::runtime_store::put(&tx, "session", "session:s", &session).unwrap();
    tx.execute(
        "INSERT INTO doc_owners(kind,owner,short) VALUES('session','session:s','m1')",
        [],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO manager_clis(session,cli) VALUES('session:s','codex')",
        [],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO transcript_cursors(session,path,cli) VALUES('session:s','p','codex')",
        [],
    )
    .unwrap();
    tx.execute("INSERT INTO manager_turns(session) VALUES('session:s')", [])
        .unwrap();
    if let Some(tok) = osc_token {
        tx.execute(
            "INSERT INTO osc_turn_ends(short,session,token) VALUES('m1','session:s',?)",
            [tok],
        )
        .unwrap();
    }
    tx.commit().unwrap();
}

fn apply_stop_hook_and_finish(db: &mut Connection) {
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let body = json!({
        "hook_event_name": "Stop",
        "session_id": "codex-1",
        "fullyIdle": true
    });
    manager_transcript::hook(&tx, "m1", &body).unwrap();
    manager_transcript::finish_turn(&tx, "session:s", true).unwrap();
    tx.commit().unwrap();
}

fn conv_strategy() -> impl Strategy<Value = ConvKind> {
    prop_oneof![
        Just(ConvKind::Ready),
        Just(ConvKind::Replying),
        Just(ConvKind::TerminalFallback),
        Just(ConvKind::Stopped),
    ]
}

fn mgr_state_strategy() -> impl Strategy<Value = MgrStateKind> {
    prop_oneof![
        Just(MgrStateKind::Idle),
        Just(MgrStateKind::Working),
        Just(MgrStateKind::Done),
        Just(MgrStateKind::BlockedPermission),
        Just(MgrStateKind::BlockedExited),
        Just(MgrStateKind::OfflineIdle),
        Just(MgrStateKind::Switching),
        Just(MgrStateKind::Closed),
    ]
}

#[test]
fn proptest_osc_turn_predicates_match_token_and_session_states() {
    let db = open_db();
    let tok_strategy = prop_oneof![Just(None), Just(Some("tok-1")), Just(Some("tok-2"))];
    let query_strategy = prop_oneof![Just("tok-1"), Just("tok-2")];
    let strategy = (
        tok_strategy,
        query_strategy,
        conv_strategy(),
        mgr_state_strategy(),
    );
    let mut runner = TestRunner::new(proptest_config(128));
    runner
        .run(&strategy, |(stored_tok, query_tok, conv, mgr)| {
            crate::db::reset_test_connection(&mut db.borrow_mut());
            seed_session(&mut db.borrow_mut(), conv, mgr, stored_tok);

            let replying =
                osc_turn_is_replying(&db.borrow(), "m1", "session:s", query_tok).unwrap();
            let idle = osc_turn_is_idle(&db.borrow(), "m1", "session:s", query_tok).unwrap();

            let expected_replying = stored_tok == Some(query_tok) && conv == ConvKind::Replying;
            let expected_idle = expected_replying && mgr.is_idle();
            prop_assert_eq!(replying, expected_replying);
            prop_assert_eq!(idle, expected_idle);
            if idle {
                prop_assert!(replying);
            }
            Ok(())
        })
        .unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialHook {
    None,
    NonEnding,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitEffect {
    None,
    NonEndingHook,
    LateStopHook,
    ResolveCurrentTools,
    ManagerBecomesWorking,
    NewerTurnReplacesToken,
}

#[derive(Clone, Copy, Debug)]
struct WaitStep {
    wake: OscWait,
    effect: WaitEffect,
}

fn wait_step_strategy() -> impl Strategy<Value = WaitStep> {
    let hook_effect = prop_oneof![
        3 => Just(WaitEffect::None),
        2 => Just(WaitEffect::NonEndingHook),
        2 => Just(WaitEffect::LateStopHook),
        1 => Just(WaitEffect::ManagerBecomesWorking),
        1 => Just(WaitEffect::NewerTurnReplacesToken),
    ];
    let tick_effect = prop_oneof![
        3 => Just(WaitEffect::None),
        2 => Just(WaitEffect::ResolveCurrentTools),
        1 => Just(WaitEffect::NonEndingHook),
        2 => Just(WaitEffect::LateStopHook),
        1 => Just(WaitEffect::ManagerBecomesWorking),
        1 => Just(WaitEffect::NewerTurnReplacesToken),
    ];
    prop_oneof![
        hook_effect.prop_map(|effect| WaitStep {
            wake: OscWait::Hook,
            effect,
        }),
        tick_effect.prop_map(|effect| WaitStep {
            wake: OscWait::Tick,
            effect,
        }),
    ]
}

#[test]
fn proptest_catch_up_and_complete_osc_turn_interleaved_hooks_and_transcripts() {
    let db = open_db();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();

    let initial_hook_strategy = prop_oneof![
        3 => Just(InitialHook::None),
        1 => Just(InitialHook::NonEnding),
        2 => Just(InitialHook::Stop),
    ];
    let mgr_strategy = prop_oneof![
        5 => Just(MgrStateKind::Idle),
        2 => Just(MgrStateKind::Done),
        1 => Just(MgrStateKind::BlockedExited),
        1 => Just(MgrStateKind::Closed),
    ];
    let read_err_strategy = prop_oneof![
        6 => Just(None),
        1 => (1u8..=5).prop_map(Some),
    ];
    let strategy = (
        mgr_strategy,
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        initial_hook_strategy,
        prop::collection::vec(wait_step_strategy(), 0..=8),
        read_err_strategy,
    );

    let mut runner = TestRunner::new(proptest_config(160));
    runner
        .run(
            &strategy,
            |(
                mgr,
                has_transcript_turn_row,
                has_curr_running,
                late_first_read_running,
                has_curr_pending,
                pending_is_awaiting,
                initial_hook,
                wait_steps,
                err_on_read,
            )| {
                crate::db::reset_test_connection(&mut db.borrow_mut());
                seed_session(
                    &mut db.borrow_mut(),
                    ConvKind::Replying,
                    mgr,
                    Some("tok-2"),
                );

                if has_transcript_turn_row {
                    let mut seed_chunk = String::new();
                    seed_chunk.push_str(&codex_user("prompt-1"));
                    seed_chunk.push_str(&codex_exec("prev_run", "make bg1"));
                    seed_chunk.push_str(&codex_running_output("prev_run", 1, 6001));
                    seed_chunk.push_str(&codex_user("prompt-2"));
                    if has_curr_running && !late_first_read_running {
                        seed_chunk.push_str(&codex_exec("curr_run", "make curr"));
                        seed_chunk.push_str(&codex_running_output("curr_run", 2, 6002));
                    }
                    if has_curr_pending {
                        seed_chunk.push_str(&codex_exec("curr_pend", "cargo test"));
                    }
                    feed_transcript(&mut db.borrow_mut(), &seed_chunk);
                    if has_curr_pending && pending_is_awaiting {
                        db.borrow()
                            .execute(
                                "UPDATE transcript_tools SET kind='awaiting_call_output' WHERE session='session:s' AND tool='curr_pend'",
                                [],
                            )
                            .unwrap();
                    }
                    let conn = db.borrow();
                    conn.execute(
                        "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,hook_background,result,exec_command)
                         VALUES
                           ('session:s','prev_bg','turn-1','make bg2','finished',1,0,'Script running with cell ID 9',1),
                           ('session:s','prev_hbg','turn-1','make bg3','finished',0,1,'Script running with cell ID 10',1)",
                        [],
                    )
                    .unwrap();
                } else {
                    let conn = db.borrow();
                    conn.execute(
                        "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,hook_background,result,exec_command)
                         VALUES
                           ('session:s','prev_bg','turn-1','make bg2','finished',1,0,'Script running with cell ID 9',1),
                           ('session:s','prev_hbg','turn-1','make bg3','finished',0,1,'Script running with cell ID 10',1),
                           ('session:s','curr_done','turn-2','echo ok','finished',0,0,'ok',1)",
                        [],
                    )
                    .unwrap();
                    if has_curr_running && !late_first_read_running {
                        conn.execute(
                            "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,hook_background,result,exec_command)
                             VALUES('session:s','curr_run','turn-2','make curr','finished',0,0,'Script running with cell ID 2',1)",
                            [],
                        )
                        .unwrap();
                    }
                    if has_curr_pending {
                        let kind = if pending_is_awaiting {
                            "awaiting_call_output"
                        } else {
                            "command"
                        };
                        conn.execute(
                            "INSERT INTO transcript_tools(session,tool,turn,command,kind,background,hook_background,result,exec_command)
                             VALUES('session:s','curr_pend','turn-2','cargo test',?,0,0,NULL,1)",
                            [kind],
                        )
                        .unwrap();
                    }
                }

                let hook_calls = Cell::new(0usize);
                let read_calls = Cell::new(0u8);
                let wait_calls = Cell::new(0usize);
                let tick_wakes = Cell::new(0u8);
                let any_hook_returned_true = Cell::new(false);
                let resolved_tools = Cell::new(false);
                let pending_hook_effect = Cell::new(WaitEffect::None);
                let pending_read_effect = Cell::new(WaitEffect::None);
                let stop_hook_applied = Cell::new(false);
                let token_replaced = Cell::new(false);
                let became_working = Cell::new(false);

                let catch_up_res = rt.block_on(async {
                    let mut waiter = || {
                        let idx = wait_calls.get();
                        wait_calls.set(idx + 1);
                        let step = wait_steps.get(idx).copied().unwrap_or(WaitStep {
                            wake: OscWait::Tick,
                            effect: WaitEffect::None,
                        });
                        match step.effect {
                            WaitEffect::ManagerBecomesWorking => {
                                let mut conn = db.borrow_mut();
                                let tx = conn.transaction().unwrap();
                                let mut session: Session =
                                    crate::runtime_store::get(&tx, "session", "session:s").unwrap();
                                session.manager_state = PaneState::Known {
                                    activity: Activity::Working,
                                };
                                crate::runtime_store::put(&tx, "session", "session:s", &session)
                                    .unwrap();
                                tx.execute("DELETE FROM osc_turn_ends WHERE short='m1'", [])
                                    .unwrap();
                                tx.commit().unwrap();
                                became_working.set(true);
                            }
                            WaitEffect::NewerTurnReplacesToken => {
                                let mut conn = db.borrow_mut();
                                let tx = conn.transaction().unwrap();
                                tx.execute(
                                    "INSERT OR REPLACE INTO osc_turn_ends(short,session,token) VALUES('m1','session:s','tok-3')",
                                    [],
                                )
                                .unwrap();
                                tx.execute(
                                    "INSERT OR REPLACE INTO transcript_turns(session,turn) VALUES('session:s','turn-3')",
                                    [],
                                )
                                .unwrap();
                                tx.execute(
                                    "INSERT OR IGNORE INTO transcript_tools(session,tool,turn,command,kind,background,hook_background,result,exec_command)
                                     VALUES('session:s','next_cmd','turn-3','echo next','command',0,0,NULL,1)",
                                    [],
                                )
                                .unwrap();
                                tx.commit().unwrap();
                                token_replaced.set(true);
                            }
                            WaitEffect::NonEndingHook | WaitEffect::LateStopHook => {
                                pending_hook_effect.set(step.effect);
                            }
                            WaitEffect::ResolveCurrentTools => {
                                pending_read_effect.set(step.effect);
                            }
                            WaitEffect::None => {}
                        }
                        let wake = step.wake;
                        if wake == OscWait::Tick {
                            tick_wakes.set(tick_wakes.get() + 1);
                        }
                        async move { Ok(wake) }
                    };

                    catch_up_osc_turn(
                        &db,
                        "m1",
                        "session:s",
                        "tok-2",
                        || {
                            let call = hook_calls.get();
                            hook_calls.set(call + 1);
                            let mut read_any = false;
                            if call == 0 {
                                match initial_hook {
                                    InitialHook::None => {}
                                    InitialHook::NonEnding => read_any = true,
                                    InitialHook::Stop => {
                                        apply_stop_hook_and_finish(&mut db.borrow_mut());
                                        stop_hook_applied.set(true);
                                        read_any = true;
                                    }
                                }
                            } else {
                                match pending_hook_effect.replace(WaitEffect::None) {
                                    WaitEffect::NonEndingHook => read_any = true,
                                    WaitEffect::LateStopHook => {
                                        apply_stop_hook_and_finish(&mut db.borrow_mut());
                                        stop_hook_applied.set(true);
                                        read_any = true;
                                    }
                                    _ => {}
                                }
                            }
                            if read_any {
                                any_hook_returned_true.set(true);
                            }
                            async move { Ok(read_any) }
                        },
                        || {
                            let n = read_calls.get() + 1;
                            read_calls.set(n);
                            let res = if err_on_read == Some(n) {
                                Err(anyhow::anyhow!("transcript read failed"))
                            } else {
                                if n == 1 && has_curr_running && late_first_read_running {
                                    if has_transcript_turn_row {
                                        let chunk = [
                                            codex_exec("curr_run", "make curr"),
                                            codex_running_output("curr_run", 2, 6002),
                                        ]
                                        .concat();
                                        feed_transcript(&mut db.borrow_mut(), &chunk);
                                    } else {
                                        db.borrow()
                                            .execute(
                                                "INSERT OR IGNORE INTO transcript_tools(session,tool,turn,command,kind,background,hook_background,result,exec_command)
                                                 VALUES('session:s','curr_run','turn-2','make curr','finished',0,0,'Script running with cell ID 2',1)",
                                                [],
                                            )
                                            .unwrap();
                                    }
                                }
                                if pending_read_effect.replace(WaitEffect::None)
                                    == WaitEffect::ResolveCurrentTools
                                {
                                    if has_transcript_turn_row {
                                        let mut chunk = String::new();
                                        if has_curr_pending {
                                            chunk.push_str(&codex_call_done_output(
                                                "curr_pend",
                                                "RESULT:curr_pend\n",
                                            ));
                                        }
                                        if has_curr_running {
                                            chunk.push_str(&codex_command_completion(
                                                "make curr",
                                                6002,
                                                "RESULT:curr_run\n",
                                            ));
                                        }
                                        feed_transcript(&mut db.borrow_mut(), &chunk);
                                    } else {
                                        db.borrow()
                                            .execute(
                                                "DELETE FROM transcript_tools WHERE session='session:s' AND tool IN ('curr_pend','curr_run')",
                                                [],
                                            )
                                            .unwrap();
                                    }
                                    resolved_tools.set(true);
                                }
                                Ok(())
                            };
                            async move { res }
                        },
                        &mut waiter,
                    )
                    .await
                    .unwrap()
                });

                let outcome = complete_osc_turn(
                    &mut db.borrow_mut(),
                    "m1",
                    "session:s",
                    "tok-2",
                    &catch_up_res.read,
                )
                .unwrap();

                prop_assert!(read_calls.get() <= RECHECKS + 1);
                prop_assert_eq!(catch_up_res.hook_read, any_hook_returned_true.get());
                let should_wait = initial_hook != InitialHook::Stop
                    && mgr.is_idle()
                    && err_on_read != Some(1)
                    && (has_curr_running || has_curr_pending);
                if initial_hook == InitialHook::Stop {
                    prop_assert!(catch_up_res.hook_read);
                    prop_assert_eq!(read_calls.get(), 0);
                    prop_assert_eq!(wait_calls.get(), 0);
                    prop_assert_eq!(outcome, OscTurnEnd::None);
                }
                if should_wait {
                    prop_assert!(wait_calls.get() >= 1);
                    if !stop_hook_applied.get()
                        && !resolved_tools.get()
                        && !became_working.get()
                        && !token_replaced.get()
                        && catch_up_res.read.is_ok()
                    {
                        prop_assert_eq!(tick_wakes.get(), RECHECKS);
                        prop_assert_eq!(read_calls.get(), RECHECKS + 1);
                    }
                } else {
                    prop_assert_eq!(wait_calls.get(), 0);
                    prop_assert!(read_calls.get() <= 1);
                }

                let conn = db.borrow();
                let protected_tools: &[&str] = if has_transcript_turn_row {
                    &["prev_run", "prev_bg", "prev_hbg"]
                } else {
                    &["prev_bg", "prev_hbg"]
                };
                for prev_tool in protected_tools {
                    let kind: String = conn
                        .query_row(
                            "SELECT kind FROM transcript_tools WHERE session='session:s' AND tool=?",
                            [prev_tool],
                            |r| r.get(0),
                        )
                        .unwrap();
                    prop_assert_ne!(
                        kind.as_str(),
                        "interrupted",
                        "previous-turn background tool {} was falsely interrupted",
                        prev_tool
                    );
                }

                if stop_hook_applied.get() {
                    prop_assert!(catch_up_res.hook_read);
                    if !token_replaced.get() {
                        prop_assert_eq!(outcome, OscTurnEnd::None);
                    }
                    if has_curr_running {
                        let row: Option<(String, i64)> = conn
                            .query_row(
                                "SELECT kind,background FROM transcript_tools WHERE session='session:s' AND tool='curr_run'",
                                [],
                                |r| Ok((r.get(0)?, r.get(1)?)),
                            )
                            .optional()
                            .unwrap();
                        if let Some((kind, bg)) = row {
                            prop_assert_ne!(kind.as_str(), "interrupted");
                            prop_assert_eq!(bg, 1);
                        }
                    }
                }

                if token_replaced.get() {
                    prop_assert_eq!(outcome, OscTurnEnd::None);
                    let newer_tok: Option<String> = conn
                        .query_row(
                            "SELECT token FROM osc_turn_ends WHERE short='m1'",
                            [],
                            |r| r.get(0),
                        )
                        .optional()
                        .unwrap();
                    prop_assert_eq!(newer_tok.as_deref(), Some("tok-3"));
                    let next_kind: String = conn
                        .query_row(
                            "SELECT kind FROM transcript_tools WHERE session='session:s' AND tool='next_cmd'",
                            [],
                            |r| r.get(0),
                        )
                        .unwrap();
                    prop_assert_eq!(next_kind.as_str(), "command");
                } else if became_working.get() {
                    prop_assert_eq!(outcome, OscTurnEnd::None);
                    let stored: Session =
                        crate::runtime_store::get(&conn, "session", "session:s").unwrap();
                    prop_assert!(matches!(
                        stored.conversation_state,
                        ConversationState::Replying
                    ));
                    for tool in ["curr_run", "curr_pend"] {
                        let kind: Option<String> = conn
                            .query_row(
                                "SELECT kind FROM transcript_tools WHERE session='session:s' AND tool=?",
                                [tool],
                                |r| r.get(0),
                            )
                            .optional()
                            .unwrap();
                        prop_assert_ne!(kind.as_deref(), Some("interrupted"));
                    }
                } else {
                    let left_osc: i64 = conn
                        .query_row(
                            "SELECT COUNT(*) FROM osc_turn_ends WHERE short='m1'",
                            [],
                            |r| r.get(0),
                        )
                        .unwrap();
                    prop_assert_eq!(left_osc, 0);

                    let stored: Session =
                        crate::runtime_store::get(&conn, "session", "session:s").unwrap();
                    if stop_hook_applied.get() {
                        prop_assert!(matches!(stored.conversation_state, ConversationState::Ready));
                        prop_assert_eq!(outcome, OscTurnEnd::None);
                    } else if catch_up_res.read.is_err() {
                        prop_assert_eq!(outcome, OscTurnEnd::Ended { recheck: false });
                        prop_assert!(
                            matches!(
                                stored.conversation_state,
                                ConversationState::TerminalFallback { .. }
                            ),
                            "expected TerminalFallback, got {:?}",
                            stored.conversation_state
                        );
                        prop_assert!(stored.reply_started_at.is_none());
                        let interrupted_count: i64 = conn
                            .query_row(
                                "SELECT COUNT(*) FROM transcript_tools WHERE session='session:s' AND kind='interrupted'",
                                [],
                                |r| r.get(0),
                            )
                            .unwrap();
                        prop_assert_eq!(interrupted_count, 0);
                    } else {
                        prop_assert_eq!(
                            outcome,
                            OscTurnEnd::Ended {
                                recheck: mgr.is_idle()
                            }
                        );
                        prop_assert!(matches!(stored.conversation_state, ConversationState::Ready));
                        if mgr.is_stopped() {
                            let interrupted_count: i64 = conn
                                .query_row(
                                    "SELECT COUNT(*) FROM transcript_tools WHERE session='session:s' AND kind='interrupted'",
                                    [],
                                    |r| r.get(0),
                                )
                                .unwrap();
                            prop_assert_eq!(interrupted_count, 0);
                        } else if mgr == MgrStateKind::Done && !resolved_tools.get() {
                            if has_curr_running {
                                let (kind, bg): (String, i64) = conn
                                    .query_row(
                                        "SELECT kind,background FROM transcript_tools WHERE session='session:s' AND tool='curr_run'",
                                        [],
                                        |r| Ok((r.get(0)?, r.get(1)?)),
                                    )
                                    .unwrap();
                                prop_assert_eq!(kind.as_str(), "finished");
                                prop_assert_eq!(bg, 1);
                            }
                        } else if mgr.is_idle() && !resolved_tools.get() {
                            if has_curr_running {
                                let kind: String = conn
                                    .query_row(
                                        "SELECT kind FROM transcript_tools WHERE session='session:s' AND tool='curr_run'",
                                        [],
                                        |r| r.get(0),
                                    )
                                    .unwrap();
                                prop_assert_eq!(kind.as_str(), "interrupted");
                            }
                            if has_curr_pending {
                                let kind: String = conn
                                    .query_row(
                                        "SELECT kind FROM transcript_tools WHERE session='session:s' AND tool='curr_pend'",
                                        [],
                                        |r| r.get(0),
                                    )
                                    .unwrap();
                                let expected_kind = if pending_is_awaiting {
                                    "event_completed"
                                } else {
                                    "interrupted"
                                };
                                prop_assert_eq!(kind.as_str(), expected_kind);
                            }
                        }
                    }
                }
                Ok(())
            },
        )
        .unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnEndMode {
    StopBeforeOsc,
    OscIdleThenLateStop,
    OscDone,
    OscIdleRealInterrupt,
}

#[derive(Clone, Copy, Debug)]
struct TurnSpec {
    mode: TurnEndMode,
    late_curr_transcript: bool,
    late_prior_completion: bool,
}

fn turn_spec_strategy() -> impl Strategy<Value = TurnSpec> {
    let mode = prop_oneof![
        Just(TurnEndMode::StopBeforeOsc),
        Just(TurnEndMode::OscIdleThenLateStop),
        Just(TurnEndMode::OscDone),
        Just(TurnEndMode::OscIdleRealInterrupt),
    ];
    (mode, any::<bool>(), any::<bool>()).prop_map(
        |(mode, late_curr_transcript, late_prior_completion)| TurnSpec {
            mode,
            late_curr_transcript,
            late_prior_completion,
        },
    )
}

#[test]
fn proptest_multi_turn_sequences_preserve_prior_turn_status_and_reject_stale_tokens() {
    let db = open_db();
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let mut runner = TestRunner::new(proptest_config(96));
    runner
        .run(
            &(prop::collection::vec(turn_spec_strategy(), 2..=4), any::<bool>()),
            |(turns, replay_stale_token)| {
                crate::db::reset_test_connection(&mut db.borrow_mut());
                seed_session(&mut db.borrow_mut(), ConvKind::Ready, MgrStateKind::Idle, None);

                let mut normal_tools: BTreeSet<String> = BTreeSet::new();
                let mut completed_prior: BTreeSet<String> = BTreeSet::new();
                let mut prior_runs: Vec<(String, String, i64)> = Vec::new();
                let mut prior_tokens: Vec<String> = Vec::new();

                for (idx, spec) in turns.into_iter().enumerate() {
                    let turn_num = idx + 1;
                    let token = format!("tok-{turn_num}");
                    let tool = format!("run-{turn_num}");
                    let cmd = format!("make task-{turn_num}");
                    let pid = 7000 + turn_num as i64;
                    let mgr = match spec.mode {
                        TurnEndMode::OscDone => MgrStateKind::Done,
                        _ => MgrStateKind::Idle,
                    };

                    {
                        let mut conn = db.borrow_mut();
                        let tx = conn.transaction().unwrap();
                        manager_transcript::hook(
                            &tx,
                            "m1",
                            &json!({"hook_event_name": "UserPromptSubmit", "session_id": "codex-1"}),
                        )
                        .unwrap();
                        let mut session: Session =
                            crate::runtime_store::get(&tx, "session", "session:s").unwrap();
                        session.manager_state = serde_json::from_value(mgr.to_json()).unwrap();
                        crate::runtime_store::put(&tx, "session", "session:s", &session).unwrap();
                        tx.execute(
                            "INSERT OR REPLACE INTO osc_turn_ends(short,session,token) VALUES('m1','session:s',?)",
                            [&token],
                        )
                        .unwrap();
                        tx.commit().unwrap();
                    }

                    let turn_lines = [
                        codex_user(&format!("prompt-{turn_num}")),
                        codex_exec(&tool, &cmd),
                        codex_running_output(&tool, turn_num as u32, pid),
                    ]
                    .concat();

                    let deliver_late_curr =
                        spec.late_curr_transcript && spec.mode != TurnEndMode::StopBeforeOsc;
                    if !deliver_late_curr {
                        feed_transcript(&mut db.borrow_mut(), &turn_lines);
                    }

                    let late_prior_target = if spec.late_prior_completion {
                        prior_runs
                            .iter()
                            .find(|(older_tool, _, _)| !completed_prior.contains(older_tool))
                            .cloned()
                    } else {
                        None
                    };

                    if replay_stale_token && let Some(stale) = prior_tokens.first() {
                        let stale_out = complete_osc_turn(
                            &mut db.borrow_mut(),
                            "m1",
                            "session:s",
                            stale,
                            &Ok(()),
                        )
                        .unwrap();
                        prop_assert_eq!(stale_out, OscTurnEnd::None);
                        prop_assert!(
                            osc_turn_is_replying(&db.borrow(), "m1", "session:s", &token).unwrap()
                        );
                    }

                    let hook_step = Cell::new(0u8);
                    let catch_up_step = Cell::new(0u8);
                    let late_prior_delivered = Cell::new(false);
                    let catch_up_res = rt.block_on(async {
                        let mut waited = 0u8;
                        let mut waiter = || {
                            waited += 1;
                            let wake =
                                if spec.mode == TurnEndMode::OscIdleThenLateStop && waited == 1 {
                                    OscWait::Hook
                                } else {
                                    OscWait::Tick
                                };
                            async move { Ok(wake) }
                        };
                        catch_up_osc_turn(
                            &db,
                            "m1",
                            "session:s",
                            &token,
                            || {
                                let n = hook_step.get();
                                hook_step.set(n + 1);
                                let should_stop = (spec.mode == TurnEndMode::StopBeforeOsc
                                    && n == 0)
                                    || (spec.mode == TurnEndMode::OscIdleThenLateStop && n == 1);
                                if should_stop {
                                    apply_stop_hook_and_finish(&mut db.borrow_mut());
                                }
                                async move { Ok(should_stop) }
                            },
                            || {
                                let n = catch_up_step.get();
                                catch_up_step.set(n + 1);
                                if n == 0 {
                                    let mut chunk = String::new();
                                    if deliver_late_curr {
                                        chunk.push_str(&turn_lines);
                                    }
                                    if let Some((ref older_tool, ref older_cmd, older_pid)) =
                                        late_prior_target
                                    {
                                        chunk.push_str(&codex_command_completion(
                                            older_cmd,
                                            older_pid,
                                            &format!("RESULT:{older_tool}\n"),
                                        ));
                                        late_prior_delivered.set(true);
                                    }
                                    feed_transcript(&mut db.borrow_mut(), &chunk);
                                }
                                async { Ok(()) }
                            },
                            &mut waiter,
                        )
                        .await
                        .unwrap()
                    });

                    let outcome = complete_osc_turn(
                        &mut db.borrow_mut(),
                        "m1",
                        "session:s",
                        &token,
                        &catch_up_res.read,
                    )
                    .unwrap();

                    let delivered_prior = if late_prior_delivered.get() {
                        late_prior_target.as_ref().map(|(older_tool, _, _)| {
                            completed_prior.insert(older_tool.clone());
                            older_tool.clone()
                        })
                    } else {
                        None
                    };

                    let conn = db.borrow();
                    let entries: Vec<Value> = conn
                        .prepare(
                            "SELECT entry FROM conversation_entries WHERE session='session:s' ORDER BY position",
                        )
                        .unwrap()
                        .query_map([], |r| {
                            let raw: String = r.get(0)?;
                            Ok(serde_json::from_str(&raw).unwrap())
                        })
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();

                    let mut latest_by_step: BTreeMap<String, Value> = BTreeMap::new();
                    for entry in &entries {
                        let content = &entry["content"];
                        if content["kind"] != "command" {
                            continue;
                        }
                        if let Some(step_id) = content["stepId"].as_str() {
                            if let Some(head) = content["head"].as_str()
                                && let Some(rest) = head.strip_prefix("RESULT:")
                            {
                                prop_assert_eq!(
                                    step_id,
                                    rest.trim_end(),
                                    "cross-turn misattribution in entry={}",
                                    entry
                                );
                            }
                            latest_by_step.insert(step_id.to_owned(), content.clone());
                        }
                    }

                    if let Some(ref older_tool) = delivered_prior {
                        let expected_head = format!("RESULT:{older_tool}");
                        let got_head = latest_by_step
                            .get(older_tool)
                            .and_then(|c| c["head"].as_str());
                        prop_assert!(
                            got_head.is_some_and(|h| h.contains(&expected_head)),
                            "late completion for {} must be attributed to {}, got {:?}",
                            older_tool,
                            older_tool,
                            got_head
                        );
                    }

                    for older in &normal_tools {
                        if let Some(last) = latest_by_step.get(older) {
                            prop_assert_ne!(
                                last["interrupted"].as_bool(),
                                Some(true),
                                "earlier normal-turn tool {} falsely interrupted during turn {}",
                                older,
                                turn_num
                            );
                        }
                    }

                    let curr_row: Option<(String, i64)> = conn
                        .query_row(
                            "SELECT kind,background FROM transcript_tools WHERE session='session:s' AND tool=?",
                            [&tool],
                            |r| Ok((r.get(0)?, r.get(1)?)),
                        )
                        .optional()
                        .unwrap();
                    match spec.mode {
                        TurnEndMode::StopBeforeOsc | TurnEndMode::OscIdleThenLateStop => {
                            prop_assert_eq!(outcome, OscTurnEnd::None);
                            prop_assert_eq!(curr_row, Some(("finished".into(), 1)));
                            normal_tools.insert(tool.clone());
                        }
                        TurnEndMode::OscDone => {
                            prop_assert_eq!(outcome, OscTurnEnd::Ended { recheck: false });
                            prop_assert_eq!(curr_row, Some(("finished".into(), 1)));
                            normal_tools.insert(tool.clone());
                        }
                        TurnEndMode::OscIdleRealInterrupt => {
                            prop_assert_eq!(outcome, OscTurnEnd::Ended { recheck: true });
                            prop_assert_eq!(curr_row, Some(("interrupted".into(), 0)));
                            if let Some(last) = latest_by_step.get(&tool) {
                                prop_assert_eq!(last["interrupted"].as_bool(), Some(true));
                            }
                        }
                    }

                    prior_runs.push((tool, cmd, pid));
                    prior_tokens.push(token);
                }
                Ok(())
            },
        )
        .unwrap();
}
