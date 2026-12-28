use super::*;
use proptest::prelude::*;
use proptest::test_runner::{Config as ProptestConfig, TestRunner};
use std::cell::RefCell;
use troupe_contract::config::{CliProfileConfig, RoleConfig, TeamConfig, TeamRole};

fn proptest_config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(cases)
    }
}

#[derive(Clone, Debug)]
struct QuestionTemplate {
    title: &'static str,
    options: &'static [&'static str],
}

const QUESTION_BANK: [QuestionTemplate; 5] = [
    QuestionTemplate {
        title: "Which option?",
        options: &["A", "B", "C"],
    },
    QuestionTemplate {
        title: "Deploy (prod)",
        options: &["Yes", "No"],
    },
    QuestionTemplate {
        title: "Proceed with plan?",
        options: &["Plan A (recommended)", "Plan B", "Cancel"],
    },
    QuestionTemplate {
        title: "Which option?",
        options: &["D", "E"],
    },
    QuestionTemplate {
        title: "Which option?",
        options: &["C", "B", "A"],
    },
];

#[derive(Clone, Debug)]
enum SameQuestionEvent {
    CollapsedFull {
        count: u8,
        countdown: Option<u8>,
    },
    CollapsedTitleOnly {
        count: u8,
        countdown: Option<u8>,
    },
    CollapsedTitleless {
        count: u8,
        countdown: Option<u8>,
    },
    Expanded {
        include_other: bool,
        subset_bits: u8,
    },
    Offline {
        also_restart: bool,
    },
    Stalled {
        also_restart: bool,
    },
    Restart,
    LegacyOtherRestart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EpisodeSeparator {
    Answer,
    Exit,
}

#[derive(Clone, Debug)]
struct EpisodeSpec {
    template_idx: usize,
    start_style: u8,
    events: Vec<SameQuestionEvent>,
    separator: EpisodeSeparator,
}

fn render_collapsed_header(count: u8, countdown: Option<u8>) -> String {
    let noun = if count == 1 { "question" } else { "questions" };
    match countdown {
        Some(secs) => format!("? {count} {noun} · {secs}s\n  shift+← to answer"),
        None => format!("? {count} {noun}\n  shift+← to answer"),
    }
}

fn render_collapsed_full(q: &QuestionTemplate, count: u8, countdown: Option<u8>) -> String {
    let mut out = format!("? {}\n\n", q.title);
    for opt in q.options {
        out.push_str(&format!("  • {opt}\n"));
    }
    out.push('\n');
    out.push_str(&render_collapsed_header(count, countdown));
    out
}

fn render_collapsed_title_only(q: &QuestionTemplate, count: u8, countdown: Option<u8>) -> String {
    format!(
        "? {}\n\n{}",
        q.title,
        render_collapsed_header(count, countdown)
    )
}

fn render_expanded(q: &QuestionTemplate, include_other: bool, subset_bits: u8) -> String {
    let mut selected: Vec<&str> = q
        .options
        .iter()
        .enumerate()
        .filter_map(|(idx, opt)| (((subset_bits >> idx) & 1) == 1).then_some(*opt))
        .collect();
    if selected.is_empty() {
        selected.extend(q.options.iter().copied());
    }
    let mut out = format!("  {}\n", q.title);
    for (idx, opt) in selected.iter().enumerate() {
        let marker = if idx == 0 { "›" } else { " " };
        out.push_str(&format!("  {marker} {}. {opt}\n", idx + 1));
    }
    if include_other {
        out.push_str(&format!("    {}. Other\n", selected.len() + 1));
    }
    out.push_str("\n  enter submit   ^] skip");
    out
}

fn render_answered(q: &QuestionTemplate) -> String {
    let mut out = format!("? {}\n\n", q.title);
    for opt in q.options {
        out.push_str(&format!("  • {opt}\n"));
    }
    out.push_str("\n• Ran cargo test\n• done");
    out
}

fn same_question_event_strategy() -> impl Strategy<Value = SameQuestionEvent> {
    prop_oneof![
        3 => (1u8..=3, prop::option::of(1u8..=20)).prop_map(|(count, countdown)| {
            SameQuestionEvent::CollapsedFull { count, countdown }
        }),
        2 => (1u8..=3, prop::option::of(1u8..=20)).prop_map(|(count, countdown)| {
            SameQuestionEvent::CollapsedTitleOnly { count, countdown }
        }),
        2 => (1u8..=3, prop::option::of(1u8..=20)).prop_map(|(count, countdown)| {
            SameQuestionEvent::CollapsedTitleless { count, countdown }
        }),
        3 => (any::<bool>(), 0u8..8).prop_map(|(include_other, subset_bits)| {
            SameQuestionEvent::Expanded {
                include_other,
                subset_bits,
            }
        }),
        2 => any::<bool>().prop_map(|also_restart| SameQuestionEvent::Offline { also_restart }),
        1 => any::<bool>().prop_map(|also_restart| SameQuestionEvent::Stalled { also_restart }),
        2 => Just(SameQuestionEvent::Restart),
        1 => Just(SameQuestionEvent::LegacyOtherRestart),
    ]
}

fn episode_strategy() -> impl Strategy<Value = EpisodeSpec> {
    (
        0usize..QUESTION_BANK.len(),
        0u8..4,
        prop::collection::vec(same_question_event_strategy(), 1..=10),
        prop_oneof![Just(EpisodeSeparator::Answer), Just(EpisodeSeparator::Exit)],
    )
        .prop_map(
            |(template_idx, start_style, events, separator)| EpisodeSpec {
                template_idx,
                start_style,
                events,
                separator,
            },
        )
}

fn known_json(activity: Value) -> Value {
    json!({"kind": "known", "activity": activity})
}

fn unknown_json(reason: &str, prior: &Value) -> Value {
    let last_known = known_activity(prior).cloned().unwrap_or(Value::Null);
    json!({"kind": "unknown", "reason": reason, "lastKnown": last_known, "lastLines": []})
}

fn apply_screen_step(
    state: &mut Value,
    tracked: &mut Option<CodexQuestion>,
    screen: &str,
    notifications: &mut usize,
) -> Option<Notification> {
    let parsed = codex_question_state(screen);
    let change = codex_screen_activity(state, tracked, parsed);
    if let Some(change) = change {
        let next = json!(PaneState::Known {
            activity: change.activity,
        });
        if change.notification == Notification::Send && next != *state {
            *notifications += 1;
        }
        *state = next;
        return Some(change.notification);
    }
    None
}

#[test]
fn proptest_codex_question_deduplication_across_folding_offline_restart_and_exit() {
    let mut runner = TestRunner::new(proptest_config(160));
    runner
        .run(
            &prop::collection::vec(episode_strategy(), 1..=3),
            |episodes| {
                let mut state = known_json(json!({"kind": "working"}));
                let mut tracked: Option<CodexQuestion> = None;
                let codex_top = json!({"app": "codex"});
                let codex_nested = json!({"status": {"app": "codex"}});
                let claude_record = json!({"app": "claude-code"});
                let agy_record = json!({"status": {"app": "agy"}});

                for episode in episodes {
                    let q = &QUESTION_BANK[episode.template_idx];
                    let full_prompt = format!("{} ({})", q.title, q.options.join(" · "));
                    let mut episode_notifications = 0usize;
                    let mut persisted_full_options = false;

                    let initial_screen = match episode.start_style {
                        0 => {
                            persisted_full_options = true;
                            render_collapsed_full(q, 1, Some(20))
                        }
                        1 => {
                            persisted_full_options = true;
                            render_expanded(q, true, 0b111)
                        }
                        2 => render_collapsed_title_only(q, 1, None),
                        _ => render_collapsed_header(1, Some(15)),
                    };

                    let first_note = apply_screen_step(
                        &mut state,
                        &mut tracked,
                        &initial_screen,
                        &mut episode_notifications,
                    );
                    prop_assert_eq!(first_note, Some(Notification::Send));
                    prop_assert_eq!(episode_notifications, 1);
                    prop_assert!(holds_codex_question(&codex_top, &state));
                    prop_assert!(holds_codex_question(&codex_nested, &state));
                    prop_assert!(!holds_codex_question(&claude_record, &state));
                    prop_assert!(!holds_codex_question(&agy_record, &state));

                    for event in episode.events {
                        let apply_same_question_screen =
                            |state: &mut Value,
                             tracked: &mut Option<CodexQuestion>,
                             screen: &str,
                             notifications: &mut usize|
                             -> Result<(), TestCaseError> {
                                let was_unknown = state["kind"] != "known";
                                let note = apply_screen_step(state, tracked, screen, notifications);
                                prop_assert_ne!(note, Some(Notification::Send));
                                if was_unknown {
                                    prop_assert_eq!(state["kind"].as_str(), Some("known"));
                                }
                                Ok(())
                            };
                        match event {
                            SameQuestionEvent::CollapsedFull { count, countdown } => {
                                let screen = render_collapsed_full(q, count, countdown);
                                apply_same_question_screen(
                                    &mut state,
                                    &mut tracked,
                                    &screen,
                                    &mut episode_notifications,
                                )?;
                                if known_activity(&state).and_then(|a| a["message"].as_str())
                                    == Some(full_prompt.as_str())
                                {
                                    persisted_full_options = true;
                                }
                            }
                            SameQuestionEvent::CollapsedTitleOnly { count, countdown } => {
                                let screen = render_collapsed_title_only(q, count, countdown);
                                apply_same_question_screen(
                                    &mut state,
                                    &mut tracked,
                                    &screen,
                                    &mut episode_notifications,
                                )?;
                            }
                            SameQuestionEvent::CollapsedTitleless { count, countdown } => {
                                let screen = render_collapsed_header(count, countdown);
                                apply_same_question_screen(
                                    &mut state,
                                    &mut tracked,
                                    &screen,
                                    &mut episode_notifications,
                                )?;
                            }
                            SameQuestionEvent::Expanded {
                                include_other,
                                subset_bits,
                            } => {
                                let bits = if persisted_full_options {
                                    subset_bits
                                } else {
                                    0b111
                                };
                                let screen = render_expanded(q, include_other, bits);
                                apply_same_question_screen(
                                    &mut state,
                                    &mut tracked,
                                    &screen,
                                    &mut episode_notifications,
                                )?;
                                if bits == 0b111
                                    && known_activity(&state).and_then(|a| a["message"].as_str())
                                        == Some(full_prompt.as_str())
                                {
                                    persisted_full_options = true;
                                }
                            }
                            SameQuestionEvent::Offline { also_restart } => {
                                state = unknown_json("offline", &state);
                                if also_restart {
                                    tracked = None;
                                }
                            }
                            SameQuestionEvent::Stalled { also_restart } => {
                                state = unknown_json("stalled", &state);
                                if also_restart {
                                    tracked = None;
                                }
                            }
                            SameQuestionEvent::Restart => {
                                tracked = None;
                            }
                            SameQuestionEvent::LegacyOtherRestart => {
                                if persisted_full_options {
                                    let legacy =
                                        format!("{} ({} · Other)", q.title, q.options.join(" · "));
                                    if state["kind"] == "known" {
                                        state["activity"]["message"] = json!(legacy);
                                    } else {
                                        state["lastKnown"]["message"] = json!(legacy);
                                    }
                                    tracked = None;
                                }
                            }
                        }

                        prop_assert_eq!(
                            episode_notifications,
                            1,
                            "same logical question must notify once, state={}",
                            state
                        );
                        prop_assert!(holds_codex_question(&codex_top, &state));
                        prop_assert!(holds_codex_question(&codex_nested, &state));
                        prop_assert!(!holds_codex_question(&claude_record, &state));
                        prop_assert!(!holds_codex_question(&agy_record, &state));
                    }

                    match episode.separator {
                        EpisodeSeparator::Answer => {
                            let answered = render_answered(q);
                            let note = apply_screen_step(
                                &mut state,
                                &mut tracked,
                                &answered,
                                &mut episode_notifications,
                            );
                            prop_assert_eq!(note, Some(Notification::Suppress));
                            prop_assert!(tracked.is_none());
                            prop_assert_eq!(state["kind"].as_str(), Some("known"));
                            prop_assert_eq!(state["activity"]["kind"].as_str(), Some("working"));
                            prop_assert!(!holds_codex_question(&codex_top, &state));
                            prop_assert!(!holds_codex_question(&codex_nested, &state));
                        }
                        EpisodeSeparator::Exit => {
                            state = known_json(json!({
                                "kind": "blocked",
                                "reason": "error",
                                "message": "User exited CLI",
                                "actions": ["relaunch"],
                                "quotaExhausted": null
                            }));
                            let note = apply_screen_step(
                                &mut state,
                                &mut tracked,
                                "shell$ ",
                                &mut episode_notifications,
                            );
                            prop_assert_eq!(note, None);
                            prop_assert!(tracked.is_none());
                            prop_assert!(!holds_codex_question(&codex_top, &state));
                            prop_assert!(!holds_codex_question(&codex_nested, &state));
                        }
                    }
                    prop_assert_eq!(episode_notifications, 1);
                }
                Ok(())
            },
        )
        .unwrap();
}

#[test]
fn proptest_codex_distinct_or_incompatible_question_notifies_again() {
    let mut runner = TestRunner::new(proptest_config(96));
    runner
        .run(
            &(
                0usize..QUESTION_BANK.len(),
                0usize..QUESTION_BANK.len(),
                any::<bool>(),
                any::<bool>(),
            ),
            |(first_idx, second_idx, go_offline, restart)| {
                prop_assume!(first_idx != second_idx);
                let first = &QUESTION_BANK[first_idx];
                let second = &QUESTION_BANK[second_idx];
                let mut state = known_json(json!({"kind": "working"}));
                let mut tracked: Option<CodexQuestion> = None;
                let mut notifications = 0usize;

                let first_screen = render_collapsed_full(first, 1, Some(20));
                apply_screen_step(&mut state, &mut tracked, &first_screen, &mut notifications);
                prop_assert_eq!(notifications, 1);

                if go_offline {
                    state = unknown_json("offline", &state);
                }
                if restart {
                    tracked = None;
                }

                let second_screen = render_expanded(second, false, 0b111);
                let note =
                    apply_screen_step(&mut state, &mut tracked, &second_screen, &mut notifications);
                prop_assert_eq!(note, Some(Notification::Send));
                prop_assert_eq!(notifications, 2);
                prop_assert_eq!(state["kind"].as_str(), Some("known"));
                prop_assert_eq!(state["activity"]["reason"].as_str(), Some("question"));
                Ok(())
            },
        )
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum PreExitState {
    Working,
    Idle,
    Done,
    BlockedQuestion,
    BlockedPermission,
    OfflineWorking,
    OfflineQuestion,
    StalledWorking,
    Switching,
}

impl PreExitState {
    fn into_pane_state(self) -> PaneState {
        match self {
            Self::Working => PaneState::Known {
                activity: Activity::Working,
            },
            Self::Idle => PaneState::Known {
                activity: Activity::Idle,
            },
            Self::Done => PaneState::Known {
                activity: Activity::Done,
            },
            Self::BlockedQuestion => PaneState::Known {
                activity: question_blocked("Which option? (A · B)".into()),
            },
            Self::BlockedPermission => PaneState::Known {
                activity: Activity::Blocked {
                    reason: BlockedReason::Permission,
                    message: "Allow?".into(),
                    actions: vec![RecoveryAction::OpenTerminal],
                    quota_exhausted: None,
                },
            },
            Self::OfflineWorking => PaneState::Unknown {
                reason: UnknownReason::Offline,
                last_known: Some(Activity::Working),
                last_lines: vec![],
            },
            Self::OfflineQuestion => PaneState::Unknown {
                reason: UnknownReason::Offline,
                last_known: Some(question_blocked("Which option? (A · B)".into())),
                last_lines: vec![],
            },
            Self::StalledWorking => PaneState::Unknown {
                reason: UnknownReason::Stalled,
                last_known: Some(Activity::Working),
                last_lines: vec![],
            },
            Self::Switching => PaneState::Switching {
                from: CliProfileId("profile:a".into()),
                to: CliProfileId("profile:b".into()),
                cause: SwitchReason::Manual,
            },
        }
    }
}

fn pre_exit_state_strategy() -> impl Strategy<Value = PreExitState> {
    prop_oneof![
        Just(PreExitState::Working),
        Just(PreExitState::Idle),
        Just(PreExitState::Done),
        Just(PreExitState::BlockedQuestion),
        Just(PreExitState::BlockedPermission),
        Just(PreExitState::OfflineWorking),
        Just(PreExitState::OfflineQuestion),
        Just(PreExitState::StalledWorking),
        Just(PreExitState::Switching),
    ]
}

fn reset_exit_state(state: &Shared) {
    crate::db::reset_test_connection(&mut state.borrow_mut().store.db);
}

#[test]
fn proptest_role_exit_always_clears_turn_reports_standby_and_ends_dispatch_turn() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::control::test_state(dir.path()).unwrap();
    let state_cell = RefCell::new(state);

    let delivery_strategy = prop_oneof![
        Just(launch::Delivery::Pending),
        Just(launch::Delivery::Sent),
        Just(launch::Delivery::Checking),
        Just(launch::Delivery::Complete),
        Just(launch::Delivery::Failed),
    ];
    let strategy = (
        pre_exit_state_strategy(),
        delivery_strategy,
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    );
    let mut runner = TestRunner::new(proptest_config(96));
    runner
        .run(
            &strategy,
            |(
                initial,
                initial_delivery,
                initial_resume,
                has_role,
                has_turn_report,
                has_standby,
                clean_exit,
                has_dispatch,
            )| {
                let state = state_cell.borrow();
                reset_exit_state(&state);

                let pane_id = PaneId("pane:rd".into());
                let terminal = Terminal {
                    machine_id: MachineId("machine:local".into()),
                    hc_terminal_id: "term-1".into(),
                };
                let pane = Pane {
                    id: pane_id.clone(),
                    short_id: ShortId("rd1".into()),
                    session_id: SessionId("session:1".into()),
                    worktree_id: WorktreeId("wt:target".into()),
                    name: "rd".into(),
                    machine_id: terminal.machine_id.clone(),
                    terminal: Some(terminal.clone()),
                    role: has_role.then(|| RoleInstance {
                        role_id: RoleId("role:rd".into()),
                        agent: "rd".into(),
                    }),
                    state: initial.into_pane_state(),
                    last_screen: None,
                    current_cli_session: None,
                    handoff_history: vec![],
                    dispatch: None,
                    current_profile_id: Some(CliProfileId("profile:a".into())),
                    automatic_model: false,
                    transfer_progress: None,
                    seen_at: None,
                };
                let initial_state_json = json!(pane.state);
                let session = build_session(SimplePhase::Executing, SimplePaneState::Known(SimpleActivity::Idle));
                let wt = dummy_worktree();
                {
                    let mut s = state.borrow_mut();
                    let tx = s.store.db.transaction().unwrap();
                    store::put(&tx, "session", "session:1", &session).unwrap();
                    store::put(&tx, "worktree", &wt.id.0, &wt).unwrap();
                    store::put(&tx, "pane", &pane_id.0, &pane).unwrap();
                    tx.execute(
                        "INSERT INTO pane_launches(pane,attempt,delivery,resume,launch_generation,standby_boot_turn) VALUES(?1,1,?2,?3,1,?4)",
                        params![
                            pane_id.0,
                            initial_delivery,
                            initial_resume,
                            has_standby.then_some(0i64)
                        ],
                    )
                    .unwrap();
                    if has_turn_report {
                        tx.execute(
                            "INSERT INTO pane_turn_reports(pane,session) VALUES(?,'session:1')",
                            [&pane_id.0],
                        )
                        .unwrap();
                    }
                    if has_dispatch {
                        tx.execute(
                            "INSERT INTO manager_dispatches(pane,request,status,conclusion) VALUES(?,'req-1','sent','panes/rd/result.md')",
                            [&pane_id.0],
                        )
                        .unwrap();
                    }
                    tx.commit().unwrap();
                }

                let watch = Watch {
                    owner: Owner::Role(pane_id.clone()),
                    terminal,
                    short: "rd1".into(),
                    root: "working".into(),
                    startup_auth: StartupAuth::Initial,
                    done_since: None,
                    last_change: Instant::now(),
                    last_sample: None,
                    screen: None,
                    question: None,
                    hook: 0,
                    stalled: false,
                    recovering: false,
                    quota: None,
                    quota_checked: false,
                };
                let exit_state = PaneState::Known {
                    activity: Activity::Blocked {
                        reason: BlockedReason::Error,
                        message: if clean_exit {
                            "User exited CLI".into()
                        } else {
                            "Terminal exited".into()
                        },
                        actions: vec![if clean_exit {
                            RecoveryAction::Relaunch
                        } else {
                            RecoveryAction::Resume
                        }],
                        quota_exhausted: None,
                    },
                };
                let update = if clean_exit {
                    StateUpdate::CleanRoleExit
                } else {
                    StateUpdate::Finished
                };
                watch.apply(&state, exit_state, update).unwrap();

                let s = state.borrow();
                let turn_reports: i64 = s
                    .store
                    .db
                    .query_row(
                        "SELECT COUNT(*) FROM pane_turn_reports WHERE pane=?",
                        [&pane_id.0],
                        |r| r.get(0),
                    )
                    .unwrap();
                prop_assert_eq!(turn_reports, 0);

                let standby: Option<i64> = s
                    .store
                    .db
                    .query_row(
                        "SELECT standby_boot_turn FROM pane_launches WHERE pane=?",
                        [&pane_id.0],
                        |r| r.get(0),
                    )
                    .unwrap();
                let stored: Value = store::get(&s.store.db, "pane", &pane_id.0).unwrap();
                let exit_events: i64 = s
                    .store
                    .db
                    .query_row(
                        "SELECT COUNT(*) FROM events WHERE json_extract(event,'$.kind')='notification' AND json_extract(event,'$.reason.kind')='exit' AND json_extract(event,'$.paneId')=?",
                        [&pane_id.0],
                        |r| r.get(0),
                    )
                    .unwrap();
                let (delivery, resume, generation): (launch::Delivery, bool, i64) = s
                    .store
                    .db
                    .query_row(
                        "SELECT delivery,resume,launch_generation FROM pane_launches WHERE pane=?",
                        [&pane_id.0],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                    )
                    .unwrap();

                if initial_delivery.is_launch_failed() {
                    prop_assert_eq!(&stored["state"], &initial_state_json);
                    prop_assert_eq!(exit_events, 0);
                    prop_assert_eq!(standby, has_standby.then_some(0i64));
                    prop_assert_eq!(delivery, initial_delivery);
                    prop_assert_eq!(generation, 1);
                    if has_dispatch {
                        let turn_ended: i64 = s
                            .store
                            .db
                            .query_row(
                                "SELECT turn_ended FROM manager_dispatches WHERE pane=? AND request='req-1'",
                                [&pane_id.0],
                                |r| r.get(0),
                            )
                            .unwrap();
                        prop_assert_eq!(turn_ended, 0);
                    }
                    return Ok(());
                }

                prop_assert_eq!(standby, None);
                if has_dispatch {
                    let turn_ended: i64 = s
                        .store
                        .db
                        .query_row(
                            "SELECT turn_ended FROM manager_dispatches WHERE pane=? AND request='req-1'",
                            [&pane_id.0],
                            |r| r.get(0),
                        )
                        .unwrap();
                    prop_assert_eq!(turn_ended, 1);
                }

                prop_assert_eq!(stored["state"]["kind"].as_str(), Some("known"));
                prop_assert_eq!(stored["state"]["activity"]["kind"].as_str(), Some("blocked"));
                prop_assert_eq!(stored["state"]["activity"]["reason"].as_str(), Some("error"));
                let codex_rec = json!({"app": "codex"});
                prop_assert!(!holds_codex_question(&codex_rec, &stored["state"]));
                prop_assert_eq!(exit_events, 1);

                let board_blocked: i64 = s
                    .store
                    .db
                    .query_row(
                        "SELECT COUNT(*) FROM board_events WHERE session_id='session:1' AND kind='blocked' AND json_extract(payload_json,'$.from')=?",
                        [&pane_id.0],
                        |r| r.get(0),
                    )
                    .unwrap();
                let was_already_blocked = matches!(
                    initial,
                    PreExitState::BlockedQuestion
                        | PreExitState::BlockedPermission
                        | PreExitState::OfflineQuestion
                );
                if has_role && !was_already_blocked {
                    prop_assert_eq!(board_blocked, 1);
                } else {
                    prop_assert_eq!(board_blocked, 0);
                }

                if clean_exit && initial_delivery.finishes_on_clean_exit() {
                    prop_assert_eq!(delivery, launch::Delivery::Complete);
                    prop_assert!(!resume);
                    prop_assert_eq!(generation, 2);
                } else {
                    prop_assert_eq!(delivery, initial_delivery);
                    prop_assert_eq!(resume, initial_resume);
                    prop_assert_eq!(generation, 1);
                }
                Ok(())
            },
        )
        .unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SimpleActivity {
    Idle,
    Working,
    Done,
    BlockedPermission,
    BlockedQuestion,
    BlockedAuth,
    BlockedError,
}

impl SimpleActivity {
    fn into_activity(self, tag: &str) -> Activity {
        match self {
            Self::Idle => Activity::Idle,
            Self::Working => Activity::Working,
            Self::Done => Activity::Done,
            Self::BlockedPermission => Activity::Blocked {
                reason: BlockedReason::Permission,
                message: format!("perm-{tag}"),
                actions: vec![RecoveryAction::OpenTerminal],
                quota_exhausted: None,
            },
            Self::BlockedQuestion => Activity::Blocked {
                reason: BlockedReason::Question,
                message: format!("question-{tag}"),
                actions: vec![RecoveryAction::OpenTerminal],
                quota_exhausted: None,
            },
            Self::BlockedAuth => Activity::Blocked {
                reason: BlockedReason::Auth,
                message: format!("auth-{tag}"),
                actions: vec![RecoveryAction::OpenTerminal, RecoveryAction::NextLevel],
                quota_exhausted: None,
            },
            Self::BlockedError => Activity::Blocked {
                reason: BlockedReason::Error,
                message: format!("err-{tag}"),
                actions: vec![RecoveryAction::Relaunch],
                quota_exhausted: None,
            },
        }
    }

    fn is_blocked(self) -> bool {
        matches!(
            self,
            Self::BlockedPermission
                | Self::BlockedQuestion
                | Self::BlockedAuth
                | Self::BlockedError
        )
    }
}

#[derive(Clone, Copy, Debug)]
enum SimplePaneState {
    Known(SimpleActivity),
    UnknownOffline(Option<SimpleActivity>),
    UnknownStalled(Option<SimpleActivity>),
    Switching,
    Closed,
}

impl SimplePaneState {
    fn into_pane_state(self, tag: &str) -> PaneState {
        match self {
            Self::Known(a) => PaneState::Known {
                activity: a.into_activity(tag),
            },
            Self::UnknownOffline(last) => PaneState::Unknown {
                reason: UnknownReason::Offline,
                last_known: last.map(|a| a.into_activity(tag)),
                last_lines: vec![],
            },
            Self::UnknownStalled(last) => PaneState::Unknown {
                reason: UnknownReason::Stalled,
                last_known: last.map(|a| a.into_activity(tag)),
                last_lines: vec![],
            },
            Self::Switching => PaneState::Switching {
                from: CliProfileId("profile:1".into()),
                to: CliProfileId("profile:2".into()),
                cause: SwitchReason::Manual,
            },
            Self::Closed => PaneState::Closed,
        }
    }

    fn known(self) -> Option<SimpleActivity> {
        match self {
            Self::Known(a) => Some(a),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PaneSpec {
    same_worktree: bool,
    has_role: bool,
    state: SimplePaneState,
}

#[derive(Clone, Copy, Debug)]
enum SimplePhase {
    Draft,
    Executing,
    Abandoning,
    Delivered,
    Archived,
}

impl SimplePhase {
    fn into_phase(self) -> SessionPhase {
        match self {
            Self::Draft => SessionPhase::Draft,
            Self::Executing => SessionPhase::Executing,
            Self::Abandoning => SessionPhase::Abandoning,
            Self::Delivered => SessionPhase::Delivered,
            Self::Archived => SessionPhase::Archived,
        }
    }
}

fn simple_activity_strategy() -> impl Strategy<Value = SimpleActivity> {
    prop_oneof![
        3 => Just(SimpleActivity::Idle),
        3 => Just(SimpleActivity::Working),
        3 => Just(SimpleActivity::Done),
        1 => Just(SimpleActivity::BlockedPermission),
        1 => Just(SimpleActivity::BlockedQuestion),
        1 => Just(SimpleActivity::BlockedAuth),
        1 => Just(SimpleActivity::BlockedError),
    ]
}

fn simple_pane_state_strategy() -> impl Strategy<Value = SimplePaneState> {
    prop_oneof![
        6 => simple_activity_strategy().prop_map(SimplePaneState::Known),
        1 => prop::option::of(simple_activity_strategy()).prop_map(SimplePaneState::UnknownOffline),
        1 => prop::option::of(simple_activity_strategy()).prop_map(SimplePaneState::UnknownStalled),
        1 => Just(SimplePaneState::Switching),
        1 => Just(SimplePaneState::Closed),
    ]
}

fn pane_spec_strategy() -> impl Strategy<Value = PaneSpec> {
    (
        prop_oneof![3 => Just(true), 1 => Just(false)],
        prop_oneof![3 => Just(true), 1 => Just(false)],
        simple_pane_state_strategy(),
    )
        .prop_map(|(same_worktree, has_role, state)| PaneSpec {
            same_worktree,
            has_role,
            state,
        })
}

fn simple_phase_strategy() -> impl Strategy<Value = SimplePhase> {
    prop_oneof![
        Just(SimplePhase::Draft),
        Just(SimplePhase::Executing),
        Just(SimplePhase::Abandoning),
        Just(SimplePhase::Delivered),
        Just(SimplePhase::Archived),
    ]
}

pub(super) fn dummy_worktree() -> Worktree {
    let profile_id = CliProfileId("profile:1".into());
    let role_id = RoleId("role:rd".into());
    Worktree {
        id: WorktreeId("wt:target".into()),
        session_id: SessionId("session:1".into()),
        name: "wt".into(),
        primary_machine_id: MachineId("machine:local".into()),
        frozen_team: FrozenTeam {
            project_rules: None,
            team: Team {
                id: TeamId("team:1".into()),
                project_id: None,
                config: TeamConfig {
                    name: "team".into(),
                    roles: vec![TeamRole {
                        role_id: role_id.clone(),
                        count: 1,
                        cli_order: vec![profile_id.clone()],
                        overrides: String::new(),
                        skills: vec![],
                    }],
                },
            },
            roles: vec![Role {
                id: role_id,
                config: RoleConfig {
                    name: "rd".into(),
                    instructions: String::new(),
                    writes_code: true,
                },
                source_link: None,
            }],
            cli_profiles: vec![CliProfile {
                id: profile_id,
                config: CliProfileConfig {
                    name: "p1".into(),
                    cli: Cli::Codex,
                    model: "m1".into(),
                    reasoning: None,
                    flags: vec![],
                    machine_id: None,
                },
            }],
        },
        added_roles: vec![],
        activity: Activity::Idle,
        seen_at: None,
        prepare_terminal: None,
        layout: None,
        delivery_branches: vec![],
        wake_leftovers: vec![],
        archive_progress: ArchiveProgress::NotStarted,
    }
}

fn build_session(phase: SimplePhase, manager_state: SimplePaneState) -> Session {
    Session {
        id: SessionId("session:1".into()),
        manager_id: ManagerId("manager:1".into()),
        name: "s1".into(),
        phase: phase.into_phase(),
        team_id: TeamId("team:1".into()),
        worktree_id: Some(WorktreeId("wt:target".into())),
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
        manager_state: manager_state.into_pane_state("mgr"),
        current_profile_id: None,
        cli_sessions: vec![],
    }
}

fn build_pane(idx: usize, spec: PaneSpec) -> Pane {
    Pane {
        id: PaneId(format!("pane:{idx}")),
        short_id: ShortId(format!("p{idx}")),
        session_id: SessionId("session:1".into()),
        worktree_id: WorktreeId(if spec.same_worktree {
            "wt:target".into()
        } else {
            "wt:other".into()
        }),
        name: format!("pane-{idx}"),
        machine_id: MachineId("machine:local".into()),
        terminal: None,
        role: spec.has_role.then(|| RoleInstance {
            role_id: RoleId("role:rd".into()),
            agent: format!("rd-{idx}"),
        }),
        state: spec.state.into_pane_state(&format!("p{idx}")),
        last_screen: None,
        current_cli_session: None,
        handoff_history: vec![],
        dispatch: None,
        current_profile_id: None,
        automatic_model: true,
        transfer_progress: None,
        seen_at: None,
    }
}

#[test]
fn proptest_worktree_aggregate_priority_filtering_and_permutation_invariants() {
    let strategy = (
        simple_phase_strategy(),
        simple_pane_state_strategy(),
        prop::collection::vec(pane_spec_strategy(), 0..=8),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    );
    let mut runner = TestRunner::new(proptest_config(200));
    runner
        .run(
            &strategy,
            |(phase, manager_state, specs, asking, hosting_ready, branched)| {
                let wt = dummy_worktree();
                let session = build_session(phase, manager_state);
                let panes: Vec<Pane> = specs
                    .iter()
                    .enumerate()
                    .map(|(i, spec)| build_pane(i, *spec))
                    .collect();

                let (activity, source) =
                    aggregate(&wt, &session, panes.iter(), asking, hosting_ready, branched)
                        .unwrap();

                let relevant_known: Vec<(SimpleActivity, String)> = manager_state
                    .known()
                    .map(|a| (a, "mgr".to_owned()))
                    .into_iter()
                    .chain(specs.iter().enumerate().filter_map(|(i, spec)| {
                        (spec.same_worktree && spec.has_role)
                            .then(|| spec.state.known().map(|a| (a, format!("p{i}"))))
                            .flatten()
                    }))
                    .collect();

                let first_blocked = relevant_known.iter().find(|(a, _)| a.is_blocked());
                let any_working = relevant_known
                    .iter()
                    .any(|(a, _)| *a == SimpleActivity::Working);
                let any_done = relevant_known
                    .iter()
                    .any(|(a, _)| *a == SimpleActivity::Done);

                let (expected_activity, expected_pane_done) =
                    if let Some((blocked, tag)) = first_blocked {
                        (blocked.into_activity(tag), false)
                    } else if asking {
                        (
                            Activity::Blocked {
                                reason: BlockedReason::Question,
                                message:
                                    "All delivery PRs closed. Confirm whether to abandon or rework."
                                        .into(),
                                actions: vec![],
                                quota_exhausted: None,
                            },
                            false,
                        )
                    } else if any_working {
                        (Activity::Working, false)
                    } else if matches!(phase, SimplePhase::Delivered) {
                        (Activity::Done, false)
                    } else if branched && !hosting_ready && any_done {
                        (Activity::Done, true)
                    } else {
                        (Activity::Idle, false)
                    };

                prop_assert_eq!(json!(&activity), json!(&expected_activity));
                prop_assert_eq!(
                    source,
                    if expected_pane_done {
                        ActivitySource::PaneDone
                    } else {
                        ActivitySource::Default
                    }
                );

                let mut noisy_panes: Vec<Pane> = specs
                    .iter()
                    .enumerate()
                    .map(|(i, spec)| build_pane(i, *spec))
                    .collect();
                noisy_panes.push(build_pane(
                    99,
                    PaneSpec {
                        same_worktree: true,
                        has_role: false,
                        state: SimplePaneState::Known(SimpleActivity::BlockedError),
                    },
                ));
                noisy_panes.push(build_pane(
                    100,
                    PaneSpec {
                        same_worktree: false,
                        has_role: true,
                        state: SimplePaneState::Known(SimpleActivity::BlockedPermission),
                    },
                ));
                let (noisy_activity, noisy_source) = aggregate(
                    &wt,
                    &session,
                    noisy_panes.iter(),
                    asking,
                    hosting_ready,
                    branched,
                )
                .unwrap();
                prop_assert_eq!(json!(&noisy_activity), json!(&activity));
                prop_assert_eq!(noisy_source, source);

                let blocked_count = relevant_known
                    .iter()
                    .filter(|(a, _)| a.is_blocked())
                    .count();
                if blocked_count <= 1
                    && !manager_state
                        .known()
                        .is_some_and(SimpleActivity::is_blocked)
                {
                    let (rev_activity, rev_source) = aggregate(
                        &wt,
                        &session,
                        panes.iter().rev(),
                        asking,
                        hosting_ready,
                        branched,
                    )
                    .unwrap();
                    prop_assert_eq!(json!(&rev_activity), json!(&activity));
                    prop_assert_eq!(rev_source, source);
                }
                Ok(())
            },
        )
        .unwrap();
}
