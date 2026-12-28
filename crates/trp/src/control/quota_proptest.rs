use super::*;
use proptest::prelude::*;
use proptest::test_runner::{Config as ProptestConfig, TestRunner};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use troupe_contract::config::{CliProfileConfig, RoleConfig, TeamConfig, TeamRole};

fn proptest_config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(cases)
    }
}

fn open_store() -> RefCell<crate::db::Store> {
    RefCell::new(crate::db::Store::open_test_in_memory().unwrap())
}

fn reset_store(store: &mut crate::db::Store) {
    crate::db::reset_test_connection(&mut store.db);
}

fn reset_shared_state(state: &Shared) {
    let mut s = state.borrow_mut();
    crate::db::reset_test_connection(&mut s.store.db);
}

fn valid_session() -> Session {
    Session {
        id: SessionId("session:1".into()),
        manager_id: ManagerId("manager:1".into()),
        name: "s1".into(),
        phase: SessionPhase::Executing,
        team_id: TeamId("team:1".into()),
        worktree_id: Some(WorktreeId("wt:1".into())),
        manager_short_id: ShortId("m1".into()),
        manual_profile_id: None,
        manager_machine_id: None,
        manager_terminal: None,
        transfer_progress: None,
        conversation_state: ConversationState::Ready,
        queued_messages: vec![],
        queue_paused: false,
        context_usage: None,
        quota_limit: None,
        reply_started_at: None,
        last_activity_at: None,
        manager_state: PaneState::Known {
            activity: Activity::Idle,
        },
        current_profile_id: None,
        cli_sessions: vec![],
    }
}

#[tokio::test]
async fn one_owner_error_does_not_block_other_or_expired_returns() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let state = crate::control::test_state(dir.path())?;
    let now = unix_ms();
    {
        let s = state.borrow();
        for (owner, pinned, reset, expiry) in [
            ("session:broken", false, now - 3, now + 1000),
            ("session:pinned", true, now - 2, now + 1000),
            ("session:expired", false, now - RESUME_WINDOW - 1, now - 1),
        ] {
            let mut session = valid_session();
            session.id = SessionId(owner.into());
            session.manual_profile_id = pinned.then(|| CliProfileId("profile".into()));
            s.store.db.execute(
                "INSERT INTO runtime_entities(id,kind,value) VALUES(?,'session',?)",
                params![owner, serde_json::to_string(&session)?],
            )?;
            s.store.db.execute(
                "INSERT INTO quota_returns VALUES(?,'profile',?,?)",
                params![owner, reset, expiry],
            )?;
        }
    }
    return_to_recovered_profiles(&state, now).await?;
    let s = state.borrow();
    let owners = s
        .store
        .db
        .prepare("SELECT owner FROM quota_returns")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(owners, ["session:broken"]);
    let profile = CliProfileId("profile".into());
    remember_return(
        &s.store.db,
        "session:broken",
        &profile,
        Some(unix_ms() + RESUME_WINDOW + 60_000),
    )?;
    assert_eq!(
        s.store
            .db
            .query_row("SELECT count(*) FROM quota_returns", [], |row| row
                .get::<_, usize>(0))?,
        0
    );
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum PlacementKind {
    MessageOnly,
    DetailsOnly,
    Split,
}

#[test]
fn proptest_claude_limit_and_reported_limit_classify_own_quota_vs_throttling() {
    let own_phrases = prop_oneof![
        Just("You've hit your limit"),
        Just("Usage limit reached"),
        Just("Limit reached, resets soon"),
        Just("All accounts have exhausted their quota"),
    ];
    let non_own_phrases = prop_oneof![
        Just("API Error: Rate limit reached\n429 Too Many Requests"),
        Just("Temporary overloaded error"),
        Just(""),
        Just("Limit reached without reset info"),
    ];
    let model_hint = prop_oneof![Just(""), Just(" Opus"), Just(" sonnet"), Just(" Haiku"),];
    let window_hint = prop_oneof![
        Just(""),
        Just(" session"),
        Just(" 5-hour"),
        Just(" five-hour"),
        Just(" weekly"),
        Just(" 7-day"),
        Just(" seven-day"),
    ];
    let reset_hint = prop_oneof![
        Just((None, "")),
        Just((Some(1_738_425_600_000i64), "|1738425600")),
        Just((Some(1_800_000_000_000i64), "|1800000000 UTC")),
        Just((None, "|not-a-number")),
    ];
    let event_name = prop_oneof![
        3 => Just("StopFailure"),
        1 => Just("Stop"),
        1 => Just("PostToolUse"),
    ];
    let error_kind = prop_oneof![
        3 => Just("rate_limit"),
        1 => Just("authentication_failed"),
        1 => Just("server_error"),
    ];
    let placement_strategy = prop_oneof![
        Just(PlacementKind::MessageOnly),
        Just(PlacementKind::DetailsOnly),
        Just(PlacementKind::Split),
    ];
    let strategy = (
        any::<bool>(),
        own_phrases,
        non_own_phrases,
        model_hint,
        window_hint,
        reset_hint,
        any::<bool>(),
        event_name,
        error_kind,
        placement_strategy,
    );

    let mut runner = TestRunner::new(proptest_config(200));
    runner
        .run(
            &strategy,
            |(
                is_own,
                own,
                non_own,
                model_tok,
                window_tok,
                (expected_resets, reset_suffix),
                uppercase,
                event,
                err,
                placement,
            )| {
                let base = if is_own { own } else { non_own };
                let mut text = format!("{base}{model_tok}{window_tok}{reset_suffix}");
                if uppercase {
                    text = text.to_uppercase();
                }

                let expected_limit = if is_own {
                    let expected_model = matches!(model_tok, " Opus" | " sonnet");
                    let expected_window = match window_tok {
                        " session" | " 5-hour" | " five-hour" => Some("five_hour"),
                        " weekly" | " 7-day" | " seven-day" => Some("seven_day"),
                        _ => None,
                    };
                    Some(Limit {
                        model: expected_model,
                        window: expected_window,
                        resets_ms: expected_resets,
                    })
                } else {
                    None
                };

                let parsed = claude_limit(&text);
                prop_assert_eq!(&parsed, &expected_limit);

                let (msg, details) = match placement {
                    PlacementKind::MessageOnly => (text.clone(), String::new()),
                    PlacementKind::DetailsOnly => (String::new(), text.clone()),
                    PlacementKind::Split => {
                        let tail = format!("{model_tok}{window_tok}{reset_suffix}");
                        if uppercase {
                            (base.to_uppercase(), tail.to_uppercase())
                        } else {
                            (base.to_owned(), tail)
                        }
                    }
                };
                let body = json!({
                    "hook_event_name": event,
                    "error": err,
                    "last_assistant_message": msg,
                    "error_details": details,
                });
                let reported = reported_limit(&body);
                if event == "StopFailure" && err == "rate_limit" {
                    prop_assert_eq!(reported, expected_limit);
                } else {
                    prop_assert_eq!(reported, None);
                }
                Ok(())
            },
        )
        .unwrap();
}

#[test]
fn proptest_screen_line_respects_trailing_thirty_line_window() {
    let quota_phrases = prop_oneof![
        Just("■ You've hit your usage limit. Try again at 3:05 PM."),
        Just("✕ You have exhausted your capacity on this model. Your quota will reset after 2h."),
        Just("Error: RESOURCE_EXHAUSTED"),
        Just("Quota exceeded for project"),
        Just("You exceeded your current quota, please check billing"),
        prop::sample::select(CLI_QUOTA_MESSAGES.to_vec()),
    ];
    let benign_lines = prop_oneof![
        Just("let quota = rows;"),
        Just("Quota table"),
        Just("error: cannot connect"),
        Just("running cargo test"),
        Just("Rate limit retry in 2s"),
    ];
    let strategy = (
        prop::option::of(quota_phrases),
        0usize..15,
        0usize..42,
        0usize..4,
        0usize..4,
        benign_lines,
    );

    let mut runner = TestRunner::new(proptest_config(200));
    runner
        .run(
            &strategy,
            |(quota_phrase, before, after, indent, trailing_blanks, benign)| {
                let mut lines: Vec<String> = (0..before).map(|i| format!("{benign} {i}")).collect();
                if let Some(phrase) = quota_phrase {
                    lines.push(format!(
                        "{}{phrase}{}",
                        " ".repeat(indent),
                        " ".repeat(indent)
                    ));
                }
                for i in 0..after {
                    lines.push(format!("{benign} tail-{i}"));
                }
                let mut screen = lines.join("\n");
                screen.push_str(&"\n".repeat(trailing_blanks));

                let got = screen_line(&screen);
                match quota_phrase {
                    Some(phrase) if after < SCREEN_LINES => {
                        prop_assert_eq!(got.as_deref(), Some(phrase));
                    }
                    _ => {
                        prop_assert_eq!(got, None);
                    }
                }
                Ok(())
            },
        )
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum WindowKind {
    None,
    FiveHour,
    SevenDay,
}

#[derive(Clone, Copy, Debug)]
enum DirectResetMode {
    None,
    Future,
    Past,
}

#[derive(Clone, Copy, Debug)]
enum ScopeChoice {
    CliWide,
    FirstModel,
    SecondModel,
}

#[derive(Clone, Copy, Debug)]
enum QuotaOp {
    InsertStatusline {
        five_hour_future: bool,
        five_hour_full: bool,
        seven_day_future: bool,
        seven_day_full: bool,
    },
    RecordLimit {
        machine_idx: usize,
        cli_idx: usize,
        model_idx: usize,
        model_scoped: bool,
        window_kind: WindowKind,
        direct_reset_mode: DirectResetMode,
    },
    ExpireRow {
        machine_idx: usize,
        cli_idx: usize,
        scope_choice: ScopeChoice,
    },
    ExpireAll,
}

fn quota_op_strategy() -> impl Strategy<Value = QuotaOp> {
    let window_strategy = prop_oneof![
        Just(WindowKind::None),
        Just(WindowKind::FiveHour),
        Just(WindowKind::SevenDay),
    ];
    let direct_reset_strategy = prop_oneof![
        Just(DirectResetMode::None),
        Just(DirectResetMode::Future),
        Just(DirectResetMode::Past),
    ];
    let scope_strategy = prop_oneof![
        Just(ScopeChoice::CliWide),
        Just(ScopeChoice::FirstModel),
        Just(ScopeChoice::SecondModel),
    ];
    prop_oneof![
        2 => (any::<bool>(), any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
            |(five_hour_future, five_hour_full, seven_day_future, seven_day_full)| {
                QuotaOp::InsertStatusline {
                    five_hour_future,
                    five_hour_full,
                    seven_day_future,
                    seven_day_full,
                }
            },
        ),
        5 => (
            0usize..2,
            0usize..3,
            0usize..2,
            any::<bool>(),
            window_strategy,
            direct_reset_strategy,
        )
            .prop_map(
                |(machine_idx, cli_idx, model_idx, model_scoped, window_kind, direct_reset_mode)| {
                    QuotaOp::RecordLimit {
                        machine_idx,
                        cli_idx,
                        model_idx,
                        model_scoped,
                        window_kind,
                        direct_reset_mode,
                    }
                },
            ),
        3 => (0usize..2, 0usize..3, scope_strategy).prop_map(
            |(machine_idx, cli_idx, scope_choice)| QuotaOp::ExpireRow {
                machine_idx,
                cli_idx,
                scope_choice,
            },
        ),
        1 => Just(QuotaOp::ExpireAll),
    ]
}

fn test_profile(cli_idx: usize, model_idx: usize) -> CliProfileConfig {
    let cli = match cli_idx {
        0 => Cli::Claude,
        1 => Cli::Codex,
        _ => Cli::Agy,
    };
    let model = match (cli_idx, model_idx) {
        (0, 0) => "claude-opus-5-5",
        (0, _) => "claude-sonnet-4-5",
        (1, 0) => "gpt-6.2-sol",
        (1, _) => "gpt-6.2-mini",
        (_, 0) => "gemini-4-neon-high",
        (_, _) => "gemini-4-argon-high",
    };
    CliProfileConfig {
        name: format!("{}-{model}", cli_name(&cli)),
        cli,
        model: model.into(),
        reasoning: None,
        flags: vec![],
        machine_id: None,
    }
}

#[test]
fn proptest_record_and_exhausted_enforce_scope_isolation_reset_fallback_and_cooldown() {
    let store_cell = open_store();
    let machines = [MachineId("machine:a".into()), MachineId("machine:b".into())];
    let mut runner = TestRunner::new(proptest_config(128));
    runner
        .run(&prop::collection::vec(quota_op_strategy(), 1..=12), |ops| {
            let mut store = store_cell.borrow_mut();
            reset_store(&mut store);

            let mut active: BTreeMap<(String, String, String), Option<i64>> = BTreeMap::new();
            let mut statusline_seq = 0u64;
            let mut latest_status: Option<(i64, f64, i64, f64)> = None;

            for op in ops {
                let now_ms = unix_ms();
                let now_secs = now_ms / 1000;
                match op {
                    QuotaOp::InsertStatusline {
                        five_hour_future,
                        five_hour_full,
                        seven_day_future,
                        seven_day_full,
                    } => {
                        statusline_seq += 1;
                        let five_secs = if five_hour_future {
                            now_secs + 1800
                        } else {
                            now_secs - 60
                        };
                        let seven_secs = if seven_day_future {
                            now_secs + 7200
                        } else {
                            now_secs - 120
                        };
                        let five_used = if five_hour_full { 100.0 } else { 40.0 };
                        let seven_used = if seven_day_full { 100.0 } else { 55.0 };
                        let payload = json!({
                            "rate_limits": {
                                "five_hour": {
                                    "used_percentage": five_used,
                                    "resets_at": five_secs
                                },
                                "seven_day": {
                                    "used_percentage": seven_used,
                                    "resets_at": seven_secs
                                }
                            }
                        });
                        store
                            .db
                            .execute(
                                "INSERT INTO doc_reports(short,seq,kind,data) VALUES('p1',?,'statusline',?)",
                                params![statusline_seq, payload.to_string()],
                            )
                            .unwrap();
                        latest_status = Some((five_secs, five_used, seven_secs, seven_used));
                    }
                    QuotaOp::RecordLimit {
                        machine_idx,
                        cli_idx,
                        model_idx,
                        model_scoped,
                        window_kind,
                        direct_reset_mode,
                    } => {
                        let machine = &machines[machine_idx];
                        let profile = test_profile(cli_idx, model_idx);
                        let window = match window_kind {
                            WindowKind::None => None,
                            WindowKind::FiveHour => Some("five_hour"),
                            WindowKind::SevenDay => Some("seven_day"),
                        };
                        let direct_resets = match direct_reset_mode {
                            DirectResetMode::None => None,
                            DirectResetMode::Future => Some(now_ms + 300_000),
                            DirectResetMode::Past => Some(now_ms - 60_000),
                        };
                        let limit = Limit {
                            model: model_scoped,
                            window,
                            resets_ms: direct_resets,
                        };
                        let before_ms = unix_ms();
                        record(&store.db, "p1", machine, &profile, &limit).unwrap();
                        let after_ms = unix_ms();

                        let reported_ms = direct_resets.or_else(|| {
                            let (five_s, five_u, seven_s, seven_u) = latest_status?;
                            let secs = match window {
                                Some("five_hour") => Some(five_s),
                                Some("seven_day") => Some(seven_s),
                                _ => [(five_u, five_s), (seven_u, seven_s)]
                                    .into_iter()
                                    .filter(|(u, _)| *u >= 100.0)
                                    .map(|(_, s)| s)
                                    .max(),
                            }?;
                            Some(secs * 1000)
                        });
                        let expected_resets = reported_ms.filter(|at| *at > after_ms);
                        let scope = if model_scoped {
                            profile.model.clone()
                        } else {
                            String::new()
                        };
                        let key = (
                            machine.0.clone(),
                            cli_name(&profile.cli).to_owned(),
                            scope.clone(),
                        );
                        active.insert(key, expected_resets);

                        let (stored_until, stored_resets): (i64, Option<i64>) = store
                            .db
                            .query_row(
                                "SELECT until_ms,resets_ms FROM cli_quota WHERE machine=? AND cli=? AND scope=?",
                                params![machine.0, cli_name(&profile.cli), scope],
                                |r| Ok((r.get(0)?, r.get(1)?)),
                            )
                            .unwrap();
                        prop_assert_eq!(stored_resets, expected_resets);
                        if let Some(at) = expected_resets {
                            prop_assert_eq!(stored_until, at);
                        } else {
                            let low = before_ms.min(after_ms) + UNKNOWN_RESET;
                            let high = before_ms.max(after_ms) + UNKNOWN_RESET;
                            prop_assert!(stored_until >= low && stored_until <= high);
                        }
                    }
                    QuotaOp::ExpireRow {
                        machine_idx,
                        cli_idx,
                        scope_choice,
                    } => {
                        let machine = &machines[machine_idx];
                        let p0 = test_profile(cli_idx, 0);
                        let p1 = test_profile(cli_idx, 1);
                        let scope = match scope_choice {
                            ScopeChoice::CliWide => String::new(),
                            ScopeChoice::FirstModel => p0.model.clone(),
                            ScopeChoice::SecondModel => p1.model.clone(),
                        };
                        let cname = cli_name(&p0.cli).to_owned();
                        store
                            .db
                            .execute(
                                "UPDATE cli_quota SET until_ms=? WHERE machine=? AND cli=? AND scope=?",
                                params![now_ms - 1_000, machine.0, cname, scope],
                            )
                            .unwrap();
                        active.remove(&(machine.0.clone(), cname, scope));
                    }
                    QuotaOp::ExpireAll => {
                        store
                            .db
                            .execute("UPDATE cli_quota SET until_ms=?", [now_ms - 1_000])
                            .unwrap();
                        active.clear();
                    }
                }

                for machine in &machines {
                    for cli_idx in 0..3 {
                        for model_idx in 0..2 {
                            let profile = test_profile(cli_idx, model_idx);
                            let cname = cli_name(&profile.cli).to_owned();
                            let expected = active.contains_key(&(
                                machine.0.clone(),
                                cname.clone(),
                                String::new(),
                            )) || active.contains_key(&(
                                machine.0.clone(),
                                cname.clone(),
                                profile.model.clone(),
                            ));
                            prop_assert_eq!(
                                exhausted(&store.db, machine, &profile),
                                expected,
                                "mismatch for machine={} cli={} model={}",
                                machine.0,
                                cli_name(&profile.cli),
                                profile.model
                            );
                            let expected_known = {
                                let matching: Vec<Option<i64>> = [
                                    active.get(&(machine.0.clone(), cname.clone(), String::new())),
                                    active.get(&(machine.0.clone(), cname, profile.model.clone())),
                                ]
                                .into_iter()
                                .flatten()
                                .copied()
                                .collect();
                                if matching.is_empty() {
                                    None
                                } else if matching.iter().any(Option::is_none) {
                                    Some(None)
                                } else {
                                    Some(matching.into_iter().flatten().max())
                                }
                            };
                            prop_assert_eq!(
                                known_reset(&store.db, machine, &profile).unwrap(),
                                expected_known
                            );
                        }
                    }
                }
                let expired_left: i64 = store
                    .db
                    .query_row(
                        "SELECT COUNT(*) FROM cli_quota WHERE until_ms<=?",
                        [unix_ms() - 100],
                        |r| r.get(0),
                    )
                    .unwrap();
                prop_assert_eq!(expired_left, 0);
            }
            Ok(())
        })
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum SessionHookKind {
    OwnQuotaLimit,
    Throttling429,
    AuthFailure,
    StopFullyIdle,
    StopNotIdle,
    PostToolUse,
}

#[derive(Clone, Copy, Debug)]
enum SessionNoteOp {
    EnqueueNotice {
        target_other_session: bool,
        awaiting_prompt: bool,
    },
    DeliverHook {
        kind: SessionHookKind,
        duplicate_prev_seq: bool,
    },
}

fn session_note_op_strategy() -> impl Strategy<Value = SessionNoteOp> {
    let hook_kind_strategy = prop_oneof![
        Just(SessionHookKind::OwnQuotaLimit),
        Just(SessionHookKind::Throttling429),
        Just(SessionHookKind::AuthFailure),
        Just(SessionHookKind::StopFullyIdle),
        Just(SessionHookKind::StopNotIdle),
        Just(SessionHookKind::PostToolUse),
    ];
    prop_oneof![
        3 => (any::<bool>(), any::<bool>()).prop_map(|(target_other_session, awaiting_prompt)| {
            SessionNoteOp::EnqueueNotice {
                target_other_session,
                awaiting_prompt,
            }
        }),
        4 => (hook_kind_strategy, any::<bool>()).prop_map(|(kind, duplicate_prev_seq)| {
            SessionNoteOp::DeliverHook {
                kind,
                duplicate_prev_seq,
            }
        }),
    ]
}

#[test]
fn proptest_session_note_preserves_awaiting_prompt_and_moves_notices_on_quota_limit() {
    let store_cell = open_store();
    let mut runner = TestRunner::new(proptest_config(160));
    runner
        .run(
            &prop::collection::vec(session_note_op_strategy(), 1..=14),
            |ops| {
                let mut store = store_cell.borrow_mut();
                reset_store(&mut store);
                store
                    .db
                    .execute(
                        "INSERT INTO doc_owners(kind,owner,short) VALUES('session','session:1','m1'),('session','session:2','m2')",
                        [],
                    )
                    .unwrap();

                let mut next_notice_seq = 0i64;
                let mut hook_seq = 0u64;
                let mut s1_notices: BTreeMap<i64, bool> = BTreeMap::new();
                let mut s2_notices: BTreeMap<i64, bool> = BTreeMap::new();
                let mut s1_queue: BTreeSet<i64> = BTreeSet::new();
                let mut s1_signals: BTreeSet<u64> = BTreeSet::new();

                for op in ops {
                    match op {
                        SessionNoteOp::EnqueueNotice {
                            target_other_session,
                            awaiting_prompt,
                        } => {
                            next_notice_seq += 1;
                            let sid = if target_other_session {
                                "session:2"
                            } else {
                                "session:1"
                            };
                            store
                                .db
                                .execute(
                                    "INSERT INTO manager_turn_notices(sequence,session,event,message,report,reached_idle,awaiting_prompt)
                                     VALUES(?,?,'turnCompleted','done',0,0,?)",
                                    params![next_notice_seq, sid, i64::from(awaiting_prompt)],
                                )
                                .unwrap();
                            if target_other_session {
                                s2_notices.insert(next_notice_seq, awaiting_prompt);
                            } else {
                                s1_notices.insert(next_notice_seq, awaiting_prompt);
                            }
                        }
                        SessionNoteOp::DeliverHook {
                            kind,
                            duplicate_prev_seq,
                        } => {
                            let seq = if duplicate_prev_seq && hook_seq > 0 {
                                hook_seq
                            } else {
                                hook_seq += 1;
                                hook_seq
                            };
                            let body = match kind {
                                SessionHookKind::OwnQuotaLimit => json!({
                                    "hook_event_name": "StopFailure",
                                    "error": "rate_limit",
                                    "last_assistant_message": "You've hit your session limit · resets 3pm"
                                }),
                                SessionHookKind::Throttling429 => json!({
                                    "hook_event_name": "StopFailure",
                                    "error": "rate_limit",
                                    "last_assistant_message": "API Error: Rate limit reached\n429 Too Many Requests"
                                }),
                                SessionHookKind::AuthFailure => json!({
                                    "hook_event_name": "StopFailure",
                                    "error": "authentication_failed",
                                    "last_assistant_message": "login expired"
                                }),
                                SessionHookKind::StopFullyIdle => json!({
                                    "hook_event_name": "Stop",
                                    "fullyIdle": true
                                }),
                                SessionHookKind::StopNotIdle => json!({
                                    "hook_event_name": "Stop",
                                    "fullyIdle": false
                                }),
                                SessionHookKind::PostToolUse => json!({
                                    "hook_event_name": "PostToolUse",
                                    "tool_name": "Bash"
                                }),
                            };
                            note(&store.db, "m1", seq, &body).unwrap();
                            match kind {
                                SessionHookKind::OwnQuotaLimit => {
                                    for notice_seq in s1_notices.keys() {
                                        s1_queue.insert(*notice_seq);
                                    }
                                    s1_notices.clear();
                                    s1_signals.insert(seq);
                                }
                                SessionHookKind::StopFullyIdle => {
                                    s1_notices.retain(|_, awaiting| *awaiting);
                                }
                                _ => {}
                            }
                        }
                    }

                    let db_s1_notices: BTreeMap<i64, bool> = store
                        .db
                        .prepare("SELECT sequence,awaiting_prompt FROM manager_turn_notices WHERE session='session:1'")
                        .unwrap()
                        .query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();
                    let db_s2_notices: BTreeMap<i64, bool> = store
                        .db
                        .prepare("SELECT sequence,awaiting_prompt FROM manager_turn_notices WHERE session='session:2'")
                        .unwrap()
                        .query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();
                    let db_s1_queue: BTreeSet<i64> = store
                        .db
                        .prepare("SELECT sequence FROM manager_queue WHERE session='session:1'")
                        .unwrap()
                        .query_map([], |r| r.get(0))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();
                    let db_s1_signals: BTreeSet<u64> = store
                        .db
                        .prepare("SELECT seq FROM manager_signals WHERE session='session:1'")
                        .unwrap()
                        .query_map([], |r| r.get(0))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();

                    prop_assert_eq!(db_s1_notices, s1_notices.clone());
                    prop_assert_eq!(db_s2_notices, s2_notices.clone());
                    prop_assert_eq!(db_s1_queue, s1_queue.clone());
                    prop_assert_eq!(db_s1_signals, s1_signals.clone());
                }
                Ok(())
            },
        )
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum PaneHookKind {
    OpusLimit,
    SessionLimit,
    StopFullyIdle,
    AuthFailure,
}

#[derive(Clone, Copy, Debug)]
enum HookMachineChoice {
    None,
    OldMachine,
    CurrentMachine,
}

#[derive(Clone, Copy, Debug)]
enum PaneQuotaOp {
    NoteHook {
        body_kind: PaneHookKind,
        mirror_in_doc_reports: bool,
    },
    SetHookSource {
        machine_choice: HookMachineChoice,
        hook_profile: usize,
        generation_matches: bool,
    },
    ClearQuotaAndRestore,
    InsertOrphanSignal,
}

fn pane_quota_op_strategy() -> impl Strategy<Value = PaneQuotaOp> {
    let body_strategy = prop_oneof![
        Just(PaneHookKind::OpusLimit),
        Just(PaneHookKind::SessionLimit),
        Just(PaneHookKind::StopFullyIdle),
        Just(PaneHookKind::AuthFailure),
    ];
    let machine_strategy = prop_oneof![
        Just(HookMachineChoice::None),
        Just(HookMachineChoice::OldMachine),
        Just(HookMachineChoice::CurrentMachine),
    ];
    prop_oneof![
        4 => (body_strategy, any::<bool>()).prop_map(|(body_kind, mirror_in_doc_reports)| {
            PaneQuotaOp::NoteHook {
                body_kind,
                mirror_in_doc_reports,
            }
        }),
        3 => (machine_strategy, 0usize..2, any::<bool>()).prop_map(
            |(machine_choice, hook_profile, generation_matches)| PaneQuotaOp::SetHookSource {
                machine_choice,
                hook_profile,
                generation_matches,
            },
        ),
        2 => Just(PaneQuotaOp::ClearQuotaAndRestore),
        1 => Just(PaneQuotaOp::InsertOrphanSignal),
    ]
}

fn seed_pane_quota_fixture(store: &mut crate::db::Store) {
    let p0_id = CliProfileId("profile:claude".into());
    let p1_id = CliProfileId("profile:codex".into());
    let role_id = RoleId("role:rd".into());
    let session = valid_session();
    let wt = Worktree {
        id: WorktreeId("wt:1".into()),
        session_id: SessionId("session:1".into()),
        name: "w1".into(),
        primary_machine_id: MachineId("machine:curr".into()),
        frozen_team: FrozenTeam {
            project_rules: None,
            team: Team {
                id: TeamId("team:1".into()),
                project_id: None,
                config: TeamConfig {
                    name: "t".into(),
                    roles: vec![TeamRole {
                        role_id: role_id.clone(),
                        count: 1,
                        cli_order: vec![p0_id.clone(), p1_id.clone()],
                        overrides: String::new(),
                        skills: vec![],
                    }],
                },
            },
            roles: vec![Role {
                id: role_id.clone(),
                config: RoleConfig {
                    name: "rd".into(),
                    instructions: String::new(),
                    writes_code: true,
                },
                source_link: None,
            }],
            cli_profiles: vec![
                CliProfile {
                    id: p0_id,
                    config: CliProfileConfig {
                        name: "claude-opus".into(),
                        cli: Cli::Claude,
                        model: "claude-opus-5-5".into(),
                        reasoning: None,
                        flags: vec![],
                        machine_id: None,
                    },
                },
                CliProfile {
                    id: p1_id.clone(),
                    config: CliProfileConfig {
                        name: "codex-sol".into(),
                        cli: Cli::Codex,
                        model: "gpt-6.2-sol".into(),
                        reasoning: None,
                        flags: vec![],
                        machine_id: None,
                    },
                },
            ],
        },
        added_roles: vec![],
        activity: Activity::Idle,
        seen_at: None,
        prepare_terminal: None,
        layout: None,
        delivery_branches: vec![],
        wake_leftovers: vec![],
        archive_progress: ArchiveProgress::NotStarted,
    };
    let pane = Pane {
        id: PaneId("pane:1".into()),
        short_id: ShortId("p1".into()),
        session_id: SessionId("session:1".into()),
        worktree_id: WorktreeId("wt:1".into()),
        name: "rd".into(),
        machine_id: MachineId("machine:curr".into()),
        terminal: Some(Terminal {
            machine_id: MachineId("machine:curr".into()),
            hc_terminal_id: "t1".into(),
        }),
        role: Some(RoleInstance {
            role_id,
            agent: "rd".into(),
        }),
        state: PaneState::Known {
            activity: Activity::Working,
        },
        last_screen: None,
        current_cli_session: None,
        handoff_history: vec![],
        dispatch: None,
        current_profile_id: Some(p1_id),
        automatic_model: true,
        transfer_progress: None,
        seen_at: None,
    };
    let tx = store.db.transaction().unwrap();
    store::put(&tx, "session", "session:1", &session).unwrap();
    store::put(&tx, "worktree", "wt:1", &wt).unwrap();
    store::put(&tx, "pane", "pane:1", &pane).unwrap();
    tx.execute(
        "INSERT INTO doc_owners(kind,owner,short,generation) VALUES('pane','pane:1','p1',3)",
        [],
    )
    .unwrap();
    tx.execute(
        "INSERT INTO pane_launches(pane,attempt,delivery,profile_index,launch_generation,hook_generation,hook_machine,hook_profile)
         VALUES('pane:1',1,?,1,1,1,'machine:old',0)",
        params![launch::Delivery::Complete],
    )
    .unwrap();
    tx.commit().unwrap();
}

#[test]
fn proptest_pane_note_and_restore_pending_reports_attribute_source_and_replay_idempotently() {
    let store_cell = open_store();
    let mut runner = TestRunner::new(proptest_config(140));
    runner
        .run(
            &prop::collection::vec(pane_quota_op_strategy(), 1..=10),
            |ops| {
                let mut store = store_cell.borrow_mut();
                reset_store(&mut store);
                seed_pane_quota_fixture(&mut store);

                let mut hook_machine: Option<&'static str> = Some("machine:old");
                let mut hook_profile = 0usize;
                let mut launch_gen = 1i64;
                let mut seq = 0u64;
                let mut expected_quota: BTreeSet<(String, String, String)> = BTreeSet::new();
                let mut queued_signals: BTreeMap<u64, (bool, Option<bool>, usize)> =
                    BTreeMap::new();

                for op in ops {
                    match op {
                        PaneQuotaOp::SetHookSource {
                            machine_choice,
                            hook_profile: next_profile,
                            generation_matches,
                        } => {
                            hook_machine = match machine_choice {
                                HookMachineChoice::None => None,
                                HookMachineChoice::OldMachine => Some("machine:old"),
                                HookMachineChoice::CurrentMachine => Some("machine:curr"),
                            };
                            hook_profile = next_profile;
                            launch_gen = if generation_matches { 1 } else { 2 };
                            store
                                .db
                                .execute(
                                    "UPDATE pane_launches SET hook_machine=?,hook_profile=?,launch_generation=? WHERE pane='pane:1'",
                                    params![hook_machine, hook_profile, launch_gen],
                                )
                                .unwrap();
                        }
                        PaneQuotaOp::NoteHook {
                            body_kind,
                            mirror_in_doc_reports,
                        } => {
                            seq += 1;
                            let (body, limit_scope): (Value, Option<bool>) = match body_kind {
                                PaneHookKind::OpusLimit => (
                                    json!({
                                        "hook_event_name": "StopFailure",
                                        "error": "rate_limit",
                                        "last_assistant_message": "You've hit your Opus limit · resets 5pm"
                                    }),
                                    Some(true),
                                ),
                                PaneHookKind::SessionLimit => (
                                    json!({
                                        "hook_event_name": "StopFailure",
                                        "error": "rate_limit",
                                        "last_assistant_message": "You've hit your session limit · resets 3pm"
                                    }),
                                    Some(false),
                                ),
                                PaneHookKind::StopFullyIdle => (
                                    json!({
                                        "hook_event_name": "Stop",
                                        "fullyIdle": true
                                    }),
                                    None,
                                ),
                                PaneHookKind::AuthFailure => (
                                    json!({
                                        "hook_event_name": "StopFailure",
                                        "error": "authentication_failed"
                                    }),
                                    None,
                                ),
                            };
                            if mirror_in_doc_reports {
                                store
                                    .db
                                    .execute(
                                        "INSERT INTO doc_reports(short,seq,kind,data) VALUES('p1',?,'hook',?)",
                                        params![seq, body.to_string()],
                                    )
                                    .unwrap();
                            }

                            note(&store.db, "p1", seq, &body).unwrap();

                            if let (Some(model_scoped), Some(machine)) = (limit_scope, hook_machine)
                            {
                                let (cli_s, model_s) = if hook_profile == 0 {
                                    ("claude", "claude-opus-5-5")
                                } else {
                                    ("codex", "gpt-6.2-sol")
                                };
                                let scope = if model_scoped { model_s } else { "" };
                                expected_quota.insert((
                                    machine.to_owned(),
                                    cli_s.to_owned(),
                                    scope.to_owned(),
                                ));
                            }

                            if launch_gen == 1 {
                                queued_signals.insert(
                                    seq,
                                    (mirror_in_doc_reports, limit_scope, hook_profile),
                                );
                            }
                        }
                        PaneQuotaOp::InsertOrphanSignal => {
                            seq += 1;
                            let body = json!({
                                "hook_event_name": "StopFailure",
                                "error": "rate_limit",
                                "last_assistant_message": "You've hit your Opus limit · resets 5pm"
                            });
                            store
                                .db
                                .execute(
                                    "INSERT INTO pane_signals(pane,seq,body,doc_generation,profile_index) VALUES('pane:1',?,?,3,?)",
                                    params![seq, body.to_string(), hook_profile],
                                )
                                .unwrap();
                            queued_signals.insert(seq, (false, Some(true), hook_profile));
                        }
                        PaneQuotaOp::ClearQuotaAndRestore => {
                            store.db.execute("DELETE FROM cli_quota", []).unwrap();
                            expected_quota.clear();

                            restore_pending_reports(&store.db).unwrap();
                            let after_first: Vec<(String, String, String)> = store
                                .db
                                .prepare("SELECT machine,cli,scope FROM cli_quota ORDER BY 1,2,3")
                                .unwrap()
                                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                                .unwrap()
                                .collect::<rusqlite::Result<_>>()
                                .unwrap();
                            restore_pending_reports(&store.db).unwrap();
                            let after_second: Vec<(String, String, String)> = store
                                .db
                                .prepare("SELECT machine,cli,scope FROM cli_quota ORDER BY 1,2,3")
                                .unwrap()
                                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                                .unwrap()
                                .collect::<rusqlite::Result<_>>()
                                .unwrap();
                            prop_assert_eq!(after_first, after_second);

                            if let Some(machine) = hook_machine {
                                let (cli_s, model_s) = if hook_profile == 0 {
                                    ("claude", "claude-opus-5-5")
                                } else {
                                    ("codex", "gpt-6.2-sol")
                                };
                                for (mirrored, limit_scope, _) in queued_signals.values() {
                                    if *mirrored
                                        && let Some(model_scoped) = limit_scope
                                    {
                                        let scope = if *model_scoped { model_s } else { "" };
                                        expected_quota.insert((
                                            machine.to_owned(),
                                            cli_s.to_owned(),
                                            scope.to_owned(),
                                        ));
                                    }
                                }
                            }
                            for (mirrored, _, recorded_profile) in queued_signals.values_mut() {
                                if *mirrored && hook_machine.is_some() && launch_gen == 1 {
                                    *recorded_profile = hook_profile;
                                }
                            }
                        }
                    }

                    let actual_quota: BTreeSet<(String, String, String)> = store
                        .db
                        .prepare("SELECT machine,cli,scope FROM cli_quota")
                        .unwrap()
                        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();
                    prop_assert_eq!(actual_quota, expected_quota.clone());

                    let actual_signals: BTreeMap<u64, (i64, usize)> = store
                        .db
                        .prepare(
                            "SELECT seq,doc_generation,profile_index FROM pane_signals WHERE pane='pane:1'",
                        )
                        .unwrap()
                        .query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))
                        .unwrap()
                        .collect::<rusqlite::Result<_>>()
                        .unwrap();
                    let expected_signals: BTreeMap<u64, (i64, usize)> = queued_signals
                        .iter()
                        .map(|(&s, &(_, _, prof))| (s, (3, prof)))
                        .collect();
                    prop_assert_eq!(actual_signals, expected_signals);
                }
                Ok(())
            },
        )
        .unwrap();
}

fn expected_hold_schedule(
    db: &Connection,
    machine: &MachineId,
    profiles: &[(CliProfileId, CliProfileConfig)],
    start_idx: usize,
) -> (bool, Option<i64>) {
    let mut any = false;
    let mut earliest: Option<i64> = None;
    for (_, cfg) in profiles.iter().skip(start_idx) {
        let mut stmt = db
            .prepare(
                "SELECT resets_ms FROM cli_quota WHERE machine=? AND cli=? AND (scope='' OR scope=?)",
            )
            .unwrap();
        let rows: Vec<Option<i64>> = stmt
            .query_map(params![machine.0, cli_name(&cfg.cli), cfg.model], |r| {
                r.get::<_, Option<i64>>(0)
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        if rows.is_empty() {
            continue;
        }
        any = true;
        if !rows.iter().any(Option::is_none)
            && let Some(profile_reset) = rows.into_iter().flatten().max()
        {
            earliest = Some(earliest.map_or(profile_reset, |e| e.min(profile_reset)));
        }
    }
    (any, earliest)
}

#[derive(Clone, Copy, Debug)]
enum EscalationStep {
    ExhaustLevel {
        level_idx: usize,
        model_scoped: bool,
        reset_offset_mins: Option<i64>,
    },
    ExhaustAllRemaining {
        model_scoped: bool,
        with_known_resets: bool,
    },
    ExpireLevel {
        level_idx: usize,
    },
    Advance {
        cause_rate_limit: bool,
        archive_frozen: bool,
    },
}

fn escalation_step_strategy() -> impl Strategy<Value = EscalationStep> {
    prop_oneof![
        3 => (0usize..4, any::<bool>(), prop::option::of(1i64..=60)).prop_map(
            |(level_idx, model_scoped, reset_offset_mins)| EscalationStep::ExhaustLevel {
                level_idx,
                model_scoped,
                reset_offset_mins,
            },
        ),
        2 => (any::<bool>(), any::<bool>()).prop_map(|(model_scoped, with_known_resets)| {
            EscalationStep::ExhaustAllRemaining {
                model_scoped,
                with_known_resets,
            }
        }),
        2 => (0usize..4).prop_map(|level_idx| EscalationStep::ExpireLevel { level_idx }),
        3 => (any::<bool>(), any::<bool>()).prop_map(|(cause_rate_limit, archive_frozen)| {
            EscalationStep::Advance {
                cause_rate_limit,
                archive_frozen,
            }
        }),
    ]
}

fn four_level_profiles() -> [(CliProfileId, CliProfileConfig); 4] {
    [
        (
            CliProfileId("profile:0".into()),
            CliProfileConfig {
                name: "claude-opus".into(),
                cli: Cli::Claude,
                model: "claude-opus-5-5".into(),
                reasoning: None,
                flags: vec![],
                machine_id: None,
            },
        ),
        (
            CliProfileId("profile:1".into()),
            CliProfileConfig {
                name: "claude-sonnet".into(),
                cli: Cli::Claude,
                model: "claude-sonnet-4-5".into(),
                reasoning: None,
                flags: vec![],
                machine_id: None,
            },
        ),
        (
            CliProfileId("profile:2".into()),
            CliProfileConfig {
                name: "codex-sol".into(),
                cli: Cli::Codex,
                model: "gpt-6.2-sol".into(),
                reasoning: None,
                flags: vec![],
                machine_id: None,
            },
        ),
        (
            CliProfileId("profile:3".into()),
            CliProfileConfig {
                name: "agy-neon".into(),
                cli: Cli::Agy,
                model: "gemini-4-neon-high".into(),
                reasoning: None,
                flags: vec![],
                machine_id: None,
            },
        ),
    ]
}

#[test]
fn proptest_multi_step_quota_escalation_and_hold_monotonicity() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::control::test_state(dir.path()).unwrap();
    let state_cell = RefCell::new(state);
    let profiles = four_level_profiles();
    let order: Vec<CliProfileId> = profiles.iter().map(|(id, _)| id.clone()).collect();
    let machine = MachineId("machine:local".into());
    let pane_id = PaneId("pane:esc".into());

    let mut runner = TestRunner::new(proptest_config(160));
    runner
        .run(
            &prop::collection::vec(escalation_step_strategy(), 1..=10),
            |steps| {
                let state = state_cell.borrow();
                reset_shared_state(&state);

                let role_id = RoleId("role:rd".into());
                let session = valid_session();
                let wt = Worktree {
                    id: WorktreeId("wt:1".into()),
                    session_id: SessionId("session:1".into()),
                    name: "w1".into(),
                    primary_machine_id: machine.clone(),
                    frozen_team: FrozenTeam {
                        project_rules: None,
                        team: Team {
                            id: TeamId("team:1".into()),
                            project_id: None,
                            config: TeamConfig {
                                name: "t".into(),
                                roles: vec![TeamRole {
                                    role_id: role_id.clone(),
                                    count: 1,
                                    cli_order: order.clone(),
                                    overrides: String::new(),
                                    skills: vec![],
                                }],
                            },
                        },
                        roles: vec![Role {
                            id: role_id.clone(),
                            config: RoleConfig {
                                name: "rd".into(),
                                instructions: String::new(),
                                writes_code: true,
                            },
                            source_link: None,
                        }],
                        cli_profiles: profiles
                            .iter()
                            .map(|(id, cfg)| CliProfile {
                                id: id.clone(),
                                config: cfg.clone(),
                            })
                            .collect(),
                    },
                    added_roles: vec![],
                    activity: Activity::Working,
                    seen_at: None,
                    prepare_terminal: None,
                    layout: None,
                    delivery_branches: vec![],
                    wake_leftovers: vec![],
                    archive_progress: ArchiveProgress::NotStarted,
                };
                let pane = Pane {
                    id: pane_id.clone(),
                    short_id: ShortId("p1".into()),
                    session_id: SessionId("session:1".into()),
                    worktree_id: WorktreeId("wt:1".into()),
                    name: "rd".into(),
                    machine_id: machine.clone(),
                    terminal: Some(Terminal {
                        machine_id: machine.clone(),
                        hc_terminal_id: "t1".into(),
                    }),
                    role: Some(RoleInstance {
                        role_id,
                        agent: "rd".into(),
                    }),
                    state: PaneState::Known {
                        activity: Activity::Working,
                    },
                    last_screen: None,
                    current_cli_session: None,
                    handoff_history: vec![],
                    dispatch: None,
                    current_profile_id: Some(order[0].clone()),
                    automatic_model: true,
                    transfer_progress: None,
                    seen_at: None,
                };
                {
                    let mut s = state.borrow_mut();
                    let tx = s.store.db.transaction().unwrap();
                    store::put(&tx, "session", "session:1", &session).unwrap();
                    store::put(&tx, "worktree", "wt:1", &wt).unwrap();
                    store::put(&tx, "pane", &pane_id.0, &pane).unwrap();
                    tx.execute(
                        "INSERT INTO pane_launches(pane,attempt,delivery,profile_index,launch_generation,hook_generation,agy_manual_model)
                         VALUES(?,1,?,0,1,1,'stale-model')",
                        params![pane_id.0, launch::Delivery::Complete],
                    )
                    .unwrap();
                    tx.commit().unwrap();
                }

                let mut prev_index = 0usize;
                for step in steps {
                    match step {
                        EscalationStep::ExhaustLevel {
                            level_idx,
                            model_scoped,
                            reset_offset_mins,
                        } => {
                            let now_ms = unix_ms();
                            let limit = Limit {
                                model: model_scoped,
                                window: None,
                                resets_ms: reset_offset_mins.map(|m| now_ms + m * 60_000),
                            };
                            let s = state.borrow();
                            record(&s.store.db, "p1", &machine, &profiles[level_idx].1, &limit)
                                .unwrap();
                        }
                        EscalationStep::ExhaustAllRemaining {
                            model_scoped,
                            with_known_resets,
                        } => {
                            let now_ms = unix_ms();
                            let s = state.borrow();
                            for (offset, (_, cfg)) in profiles.iter().enumerate().skip(prev_index) {
                                let limit = Limit {
                                    model: model_scoped,
                                    window: None,
                                    resets_ms: with_known_resets
                                        .then_some(now_ms + ((5 - offset) as i64) * 180_000),
                                };
                                record(&s.store.db, "p1", &machine, cfg, &limit).unwrap();
                            }
                        }
                        EscalationStep::ExpireLevel { level_idx } => {
                            let cfg = &profiles[level_idx].1;
                            let s = state.borrow();
                            s.store
                                .db
                                .execute(
                                    "UPDATE cli_quota SET until_ms=? WHERE machine=? AND cli=? AND (scope='' OR scope=?)",
                                    params![unix_ms() - 1_000, machine.0, cli_name(&cfg.cli), cfg.model],
                                )
                                .unwrap();
                        }
                        EscalationStep::Advance {
                            cause_rate_limit,
                            archive_frozen,
                        } => {
                            {
                                let mut s = state.borrow_mut();
                                let tx = s.store.db.transaction().unwrap();
                                let mut w: Worktree = store::get(&tx, "worktree", "wt:1").unwrap();
                                w.archive_progress = if archive_frozen {
                                    ArchiveProgress::Running {
                                        step: ArchiveStep::StopTerminals,
                                    }
                                } else {
                                    ArchiveProgress::NotStarted
                                };
                                store::put(&tx, "worktree", "wt:1", &w).unwrap();
                                tx.commit().unwrap();
                            }

                            let expected_next = ((prev_index + 1)..order.len()).find(|&idx| {
                                !exhausted(&state.borrow().store.db, &machine, &profiles[idx].1)
                            });
                            prop_assert_eq!(
                                launch::next_index(&state, &pane_id).unwrap(),
                                expected_next
                            );

                            let cause = if cause_rate_limit {
                                SwitchReason::RateLimit
                            } else {
                                SwitchReason::RepeatedError
                            };
                            let before_gen: i64 = state
                                .borrow()
                                .store
                                .db
                                .query_row(
                                    "SELECT launch_generation FROM pane_launches WHERE pane=?",
                                    [&pane_id.0],
                                    |r| r.get(0),
                                )
                                .unwrap();
                            let advanced =
                                launch::advance_after_failure(&state, &pane_id, cause, false)
                                    .unwrap();
                            if !archive_frozen
                                && let Some(next_idx) = expected_next
                            {
                                prop_assert!(advanced);
                                let s = state.borrow();
                                let (new_idx, new_gen, manual): (usize, i64, Option<String>) = s
                                    .store
                                    .db
                                    .query_row(
                                        "SELECT profile_index,launch_generation,agy_manual_model FROM pane_launches WHERE pane=?",
                                        [&pane_id.0],
                                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                                    )
                                    .unwrap();
                                let updated_pane: Pane =
                                    store::get(&s.store.db, "pane", &pane_id.0).unwrap();
                                prop_assert!(new_idx > prev_index);
                                prop_assert_eq!(new_idx, next_idx);
                                prop_assert!(new_idx < order.len());
                                prop_assert_eq!(
                                    updated_pane.current_profile_id,
                                    Some(order[new_idx].clone())
                                );
                                prop_assert!(new_gen > before_gen);
                                prop_assert!(manual.is_none());
                                prop_assert!(
                                    !exhausted(&s.store.db, &machine, &profiles[new_idx].1)
                                );
                                prev_index = new_idx;
                            } else {
                                prop_assert!(!advanced);
                                let (expected_any, expected_earliest) = expected_hold_schedule(
                                    &state.borrow().store.db,
                                    &machine,
                                    &profiles,
                                    prev_index,
                                );
                                hold(&state, &pane_id).unwrap();
                                let s = state.borrow();
                                let (held_idx, held_gen, delivery, quota_resume_ms): (
                                    usize,
                                    i64,
                                    launch::Delivery,
                                    i64,
                                ) = s
                                    .store
                                    .db
                                    .query_row(
                                        "SELECT profile_index,launch_generation,delivery,quota_resume_ms FROM pane_launches WHERE pane=?",
                                        [&pane_id.0],
                                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                                    )
                                    .unwrap();
                                let held_pane: Pane =
                                    store::get(&s.store.db, "pane", &pane_id.0).unwrap();
                                prop_assert_eq!(held_idx, prev_index);
                                prop_assert!(held_gen > before_gen);
                                prop_assert_eq!(delivery, launch::Delivery::Failed);
                                prop_assert_eq!(quota_resume_ms, expected_earliest.unwrap_or(0));
                                prop_assert!(held_pane.terminal.is_none());
                                let (msg, quota_exhausted) = match &held_pane.state {
                                    PaneState::Known {
                                        activity:
                                            Activity::Blocked {
                                                reason: BlockedReason::Error,
                                                message,
                                                quota_exhausted,
                                                ..
                                            },
                                    } => (message.as_str(), quota_exhausted.as_ref()),
                                    other => {
                                        prop_assert!(
                                            false,
                                            "hold must put pane in Blocked(Error), got {:?}",
                                            other
                                        );
                                        unreachable!()
                                    }
                                };
                                let expected_resets_at = expected_earliest
                                    .map(|at| rfc3339(&s.store.db, at).unwrap());
                                if expected_any {
                                    prop_assert_eq!(
                                        quota_exhausted.map(|q| q.resets_at.as_deref()),
                                        Some(expected_resets_at.as_deref())
                                    );
                                } else {
                                    prop_assert!(quota_exhausted.is_none());
                                }
                                let switch_suppressed = archive_frozen && expected_next.is_some();
                                let expected_msg = match (
                                    switch_suppressed,
                                    archive_frozen,
                                    expected_any,
                                    expected_earliest,
                                ) {
                                    (true, _, _, _) => "Automatic fallback disabled during archival",
                                    (_, false, true, Some(_)) => {
                                        "All configured models have reached their usage limits. Work will resume after the reset."
                                    }
                                    (_, _, true, _) => "All configured models have reached their usage limits.",
                                    (_, _, false, _) => "No CLI available in the configured order",
                                };
                                prop_assert_eq!(msg, expected_msg);
                            }
                        }
                    }
                }
                Ok(())
            },
        )
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum NonWaitingReason {
    ManualModel,
    HasTerminal,
    BlockedWithoutQuota,
    IdleActivity,
}

#[derive(Clone, Copy, Debug)]
enum ResumeDueScenario {
    ArchiveFrozen {
        initial_resume_ms: i64,
    },
    NotWaiting {
        reason: NonWaitingReason,
    },
    WindowExpired {
        extra_ms: i64,
    },
    StillAllExhausted {
        current_index: usize,
        elapsed_ms: i64,
        level_resets: [Option<i64>; 4],
    },
}

fn resume_due_scenario_strategy() -> impl Strategy<Value = ResumeDueScenario> {
    let non_waiting_strategy = prop_oneof![
        Just(NonWaitingReason::ManualModel),
        Just(NonWaitingReason::HasTerminal),
        Just(NonWaitingReason::BlockedWithoutQuota),
        Just(NonWaitingReason::IdleActivity),
    ];
    let level_resets_strategy = (
        prop::option::of(1i64..=30),
        prop::option::of(1i64..=30),
        prop::option::of(1i64..=30),
        prop::option::of(1i64..=30),
    )
        .prop_map(|(a, b, c, d)| [a, b, c, d]);
    prop_oneof![
        2 => (1_000i64..=10_000_000i64)
            .prop_map(|initial_resume_ms| ResumeDueScenario::ArchiveFrozen { initial_resume_ms }),
        3 => non_waiting_strategy.prop_map(|reason| ResumeDueScenario::NotWaiting { reason }),
        3 => (1i64..=3_600_000i64).prop_map(|extra_ms| ResumeDueScenario::WindowExpired { extra_ms }),
        4 => (
            0usize..4,
            prop_oneof![
                Just(0i64),
                1i64..=RESUME_WINDOW,
                Just(RESUME_WINDOW),
            ],
            level_resets_strategy,
        )
            .prop_map(|(current_index, elapsed_ms, level_resets)| {
                ResumeDueScenario::StillAllExhausted {
                    current_index,
                    elapsed_ms,
                    level_resets,
                }
            }),
    ]
}

#[test]
fn proptest_resume_due_handles_archive_freeze_window_expiry_and_rehold() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::control::test_state(dir.path()).unwrap();
    let state_cell = RefCell::new(state);
    let profiles = four_level_profiles();
    let order: Vec<CliProfileId> = profiles.iter().map(|(id, _)| id.clone()).collect();
    let machine = MachineId("machine:local".into());
    let pane_id = PaneId("pane:resume".into());

    let mut runner = TestRunner::new(proptest_config(160));
    runner
        .run(&resume_due_scenario_strategy(), |scenario| {
            let state = state_cell.borrow();
            reset_shared_state(&state);

            let now_ms = unix_ms();
            let (archive_frozen, automatic_model, has_terminal, pane_state, current_index, at_ms) =
                match scenario {
                    ResumeDueScenario::ArchiveFrozen { initial_resume_ms } => (
                        true,
                        true,
                        false,
                        PaneState::Known {
                            activity: Activity::Blocked {
                                reason: BlockedReason::Error,
                                message: "All configured models have reached their usage limits. Work will resume after the reset.".into(),
                                actions: vec![RecoveryAction::Relaunch],
                                quota_exhausted: Some(QuotaExhausted { resets_at: None }),
                            },
                        },
                        0usize,
                        initial_resume_ms,
                    ),
                    ResumeDueScenario::NotWaiting { reason } => {
                        let (auto, term, st) = match reason {
                            NonWaitingReason::ManualModel => (
                                false,
                                false,
                                PaneState::Known {
                                    activity: Activity::Blocked {
                                        reason: BlockedReason::Error,
                                        message: "manual-held".into(),
                                        actions: vec![RecoveryAction::Relaunch],
                                        quota_exhausted: Some(QuotaExhausted { resets_at: None }),
                                    },
                                },
                            ),
                            NonWaitingReason::HasTerminal => (
                                true,
                                true,
                                PaneState::Known {
                                    activity: Activity::Blocked {
                                        reason: BlockedReason::Error,
                                        message: "term-held".into(),
                                        actions: vec![RecoveryAction::Relaunch],
                                        quota_exhausted: Some(QuotaExhausted { resets_at: None }),
                                    },
                                },
                            ),
                            NonWaitingReason::BlockedWithoutQuota => (
                                true,
                                false,
                                PaneState::Known {
                                    activity: Activity::Blocked {
                                        reason: BlockedReason::Error,
                                        message: "other-error".into(),
                                        actions: vec![RecoveryAction::Relaunch],
                                        quota_exhausted: None,
                                    },
                                },
                            ),
                            NonWaitingReason::IdleActivity => (
                                true,
                                false,
                                PaneState::Known {
                                    activity: Activity::Idle,
                                },
                            ),
                        };
                        (false, auto, term, st, 0usize, now_ms - 1_000)
                    }
                    ResumeDueScenario::WindowExpired { extra_ms } => (
                        false,
                        true,
                        false,
                        PaneState::Known {
                            activity: Activity::Blocked {
                                reason: BlockedReason::Error,
                                message: "All configured models have reached their usage limits. Work will resume after the reset.".into(),
                                actions: vec![RecoveryAction::Relaunch],
                                quota_exhausted: Some(QuotaExhausted { resets_at: None }),
                            },
                        },
                        0usize,
                        now_ms - RESUME_WINDOW - extra_ms,
                    ),
                    ResumeDueScenario::StillAllExhausted {
                        current_index,
                        elapsed_ms,
                        ..
                    } => (
                        false,
                        true,
                        false,
                        PaneState::Known {
                            activity: Activity::Blocked {
                                reason: BlockedReason::Error,
                                message: "All configured models have reached their usage limits. Work will resume after the reset.".into(),
                                actions: vec![RecoveryAction::Relaunch],
                                quota_exhausted: Some(QuotaExhausted { resets_at: None }),
                            },
                        },
                        current_index,
                        now_ms - elapsed_ms,
                    ),
                };

            let role_id = RoleId("role:rd".into());
            let session = valid_session();
            let wt = Worktree {
                id: WorktreeId("wt:1".into()),
                session_id: SessionId("session:1".into()),
                name: "w1".into(),
                primary_machine_id: machine.clone(),
                frozen_team: FrozenTeam {
                    project_rules: None,
                    team: Team {
                        id: TeamId("team:1".into()),
                        project_id: None,
                        config: TeamConfig {
                            name: "t".into(),
                            roles: vec![TeamRole {
                                role_id: role_id.clone(),
                                count: 1,
                                cli_order: order.clone(),
                                overrides: String::new(),
                                skills: vec![],
                            }],
                        },
                    },
                    roles: vec![Role {
                        id: role_id.clone(),
                        config: RoleConfig {
                            name: "rd".into(),
                            instructions: String::new(),
                            writes_code: true,
                        },
                        source_link: None,
                    }],
                    cli_profiles: profiles
                        .iter()
                        .map(|(id, cfg)| CliProfile {
                            id: id.clone(),
                            config: cfg.clone(),
                        })
                        .collect(),
                },
                added_roles: vec![],
                activity: Activity::Working,
                seen_at: None,
                prepare_terminal: None,
                layout: None,
                delivery_branches: vec![],
                wake_leftovers: vec![],
                archive_progress: if archive_frozen {
                    ArchiveProgress::Running {
                        step: ArchiveStep::StopTerminals,
                    }
                } else {
                    ArchiveProgress::NotStarted
                },
            };
            let initial_pane_state_json = json!(pane_state);
            let pane = Pane {
                id: pane_id.clone(),
                short_id: ShortId("p1".into()),
                session_id: SessionId("session:1".into()),
                worktree_id: WorktreeId("wt:1".into()),
                name: "rd".into(),
                machine_id: machine.clone(),
                terminal: has_terminal.then(|| Terminal {
                    machine_id: machine.clone(),
                    hc_terminal_id: "t1".into(),
                }),
                role: Some(RoleInstance {
                    role_id,
                    agent: "rd".into(),
                }),
                state: pane_state,
                last_screen: None,
                current_cli_session: None,
                handoff_history: vec![],
                dispatch: None,
                current_profile_id: Some(order[current_index].clone()),
                automatic_model,
                transfer_progress: None,
                seen_at: None,
            };

            {
                let mut s = state.borrow_mut();
                let tx = s.store.db.transaction().unwrap();
                store::put(&tx, "session", "session:1", &session).unwrap();
                store::put(&tx, "worktree", "wt:1", &wt).unwrap();
                store::put(&tx, "pane", &pane_id.0, &pane).unwrap();
                tx.execute(
                    "INSERT INTO pane_launches(pane,attempt,delivery,profile_index,launch_generation,hook_generation,quota_resume_ms)
                     VALUES(?,1,?,?,5,5,?)",
                    params![pane_id.0, launch::Delivery::Failed, current_index, at_ms],
                )
                .unwrap();
                tx.commit().unwrap();
            }

            if let ResumeDueScenario::StillAllExhausted {
                current_index,
                level_resets,
                ..
            } = scenario
            {
                let s = state.borrow();
                for idx in current_index..profiles.len() {
                    let limit = Limit {
                        model: true,
                        window: None,
                        resets_ms: level_resets[idx].map(|mins| now_ms + mins * 60_000),
                    };
                    record(&s.store.db, "p1", &machine, &profiles[idx].1, &limit).unwrap();
                }
            }

            let expected_rehold = match scenario {
                ResumeDueScenario::StillAllExhausted { current_index, .. } => Some(
                    expected_hold_schedule(&state.borrow().store.db, &machine, &profiles, current_index),
                ),
                _ => None,
            };

            resume_due(&state, pane_id.clone(), at_ms, now_ms).unwrap();

            let s = state.borrow();
            let (after_resume_ms, after_gen, after_idx): (i64, i64, usize) = s
                .store
                .db
                .query_row(
                    "SELECT quota_resume_ms,launch_generation,profile_index FROM pane_launches WHERE pane=?",
                    [&pane_id.0],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            let after_pane: Pane = store::get(&s.store.db, "pane", &pane_id.0).unwrap();
            prop_assert_eq!(after_idx, current_index);

            match scenario {
                ResumeDueScenario::ArchiveFrozen { .. } => {
                    prop_assert_eq!(after_resume_ms, now_ms + ARCHIVE_RETRY_MS);
                    prop_assert_eq!(after_gen, 5);
                    prop_assert_eq!(json!(after_pane.state), initial_pane_state_json);
                }
                ResumeDueScenario::NotWaiting { .. } => {
                    prop_assert_eq!(after_resume_ms, 0);
                    prop_assert_eq!(after_gen, 5);
                    prop_assert_eq!(json!(after_pane.state), initial_pane_state_json);
                }
                ResumeDueScenario::WindowExpired { .. } => {
                    prop_assert_eq!(after_resume_ms, 0);
                    prop_assert_eq!(after_gen, 5);
                    let msg = match &after_pane.state {
                        PaneState::Known {
                            activity:
                                Activity::Blocked {
                                    message,
                                    quota_exhausted: Some(_),
                                    ..
                                },
                        } => message.as_str(),
                        other => {
                            prop_assert!(false, "expected Blocked with quota_exhausted, got {:?}", other);
                            unreachable!()
                        }
                    };
                    prop_assert_eq!(msg, "Quota reset over 24 hours ago. No automatic resume.");
                }
                ResumeDueScenario::StillAllExhausted { .. } => {
                    let (expected_any, expected_earliest) = expected_rehold.unwrap();
                    prop_assert!(expected_any);
                    prop_assert_eq!(after_resume_ms, expected_earliest.unwrap_or(0));
                    prop_assert_eq!(after_gen, 6);
                    let (msg, qe) = match &after_pane.state {
                        PaneState::Known {
                            activity:
                                Activity::Blocked {
                                    reason: BlockedReason::Error,
                                    message,
                                    quota_exhausted,
                                    ..
                                },
                        } => (message.as_str(), quota_exhausted.as_ref()),
                        other => {
                            prop_assert!(false, "expected re-held Blocked(Error), got {:?}", other);
                            unreachable!()
                        }
                    };
                    let expected_resets_at =
                        expected_earliest.map(|at| rfc3339(&s.store.db, at).unwrap());
                    prop_assert_eq!(
                        qe.map(|q| q.resets_at.as_deref()),
                        Some(expected_resets_at.as_deref())
                    );
                    let expected_msg = if expected_earliest.is_some() {
                        "All configured models have reached their usage limits. Work will resume after the reset."
                    } else {
                        "All configured models have reached their usage limits."
                    };
                    prop_assert_eq!(msg, expected_msg);
                }
            }
            Ok(())
        })
        .unwrap();
}
