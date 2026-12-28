use super::*;
use proptest::prelude::*;
use proptest::test_runner::{Config as ProptestConfig, TestRunner};
use rusqlite::OptionalExtension;
use std::cell::RefCell;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CliChoice {
    Agy,
    Claude,
    Codex,
}

impl CliChoice {
    fn to_cli(self) -> Cli {
        match self {
            Self::Agy => Cli::Agy,
            Self::Claude => Cli::Claude,
            Self::Codex => Cli::Codex,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Agy => "agy",
            Self::Claude => "claude",
            Self::Codex => "codex",
        }
    }
}

fn cli_choice_strategy() -> impl Strategy<Value = CliChoice> {
    prop_oneof![
        Just(CliChoice::Agy),
        Just(CliChoice::Claude),
        Just(CliChoice::Codex),
    ]
}

fn expected_model_matches(cli: CliChoice, actual: &str, target: &str) -> bool {
    actual == target
        || (cli == CliChoice::Agy
            && match target {
                "gemini-pro-orchestrator-neon" => {
                    matches!(actual, "gemini-4-neon-high" | "gemini-4-hydrogen-high")
                }
                "gemini-pro-orchestrator" => matches!(
                    actual,
                    "gemini-4-carbon-high" | "gemini-4-neon-high" | "gemini-4-hydrogen-high"
                ),
                _ => false,
            })
}

#[test]
fn proptest_role_order_returns_exact_matching_role_slice() {
    let role_strategy = (0u8..4, prop::collection::vec(0u8..5, 1..=5));
    let strategy = (
        prop::collection::vec(role_strategy, 0..=4),
        prop::option::of(0u8..5),
    );
    let mut runner = TestRunner::new(proptest_config(128));
    runner
        .run(&strategy, |(raw_roles, pane_role_idx)| {
            let mut seen = std::collections::BTreeSet::new();
            let mut team_roles = Vec::new();
            let mut roles = Vec::new();
            for (r_idx, order_nums) in raw_roles {
                if !seen.insert(r_idx) {
                    continue;
                }
                let rid = RoleId(format!("role:r{r_idx}"));
                let cli_order: Vec<CliProfileId> = order_nums
                    .into_iter()
                    .map(|p| CliProfileId(format!("profile:p{p}")))
                    .collect();
                team_roles.push(TeamRole {
                    role_id: rid.clone(),
                    count: 1,
                    cli_order,
                    overrides: String::new(),
                    skills: vec![],
                });
                roles.push(Role {
                    id: rid,
                    config: RoleConfig {
                        name: format!("r{r_idx}"),
                        instructions: String::new(),
                        writes_code: true,
                    },
                    source_link: None,
                });
            }
            let team = FrozenTeam {
                project_rules: None,
                team: Team {
                    id: TeamId("team:1".into()),
                    project_id: None,
                    config: TeamConfig {
                        name: "t".into(),
                        roles: team_roles,
                    },
                },
                roles,
                cli_profiles: vec![],
            };
            let pane = Pane {
                id: PaneId("pane:1".into()),
                short_id: ShortId("p1".into()),
                session_id: SessionId("session:1".into()),
                worktree_id: WorktreeId("wt:1".into()),
                name: "rd".into(),
                machine_id: MachineId("machine:m".into()),
                terminal: None,
                role: pane_role_idx.map(|idx| RoleInstance {
                    role_id: RoleId(format!("role:r{idx}")),
                    agent: "rd".into(),
                }),
                state: PaneState::Known {
                    activity: Activity::Idle,
                },
                last_screen: None,
                current_cli_session: None,
                handoff_history: vec![],
                dispatch: None,
                current_profile_id: None,
                automatic_model: true,
                transfer_progress: None,
                seen_at: None,
            };

            let got = role_order(&team, &pane);
            let expected = pane_role_idx.and_then(|idx| {
                let target = RoleId(format!("role:r{idx}"));
                team.team
                    .config
                    .roles
                    .iter()
                    .find(|member| member.role_id == target)
                    .map(|member| member.cli_order.as_slice())
            });
            prop_assert_eq!(got, expected);
            Ok(())
        })
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum SessionField {
    None,
    SameSessionId,
    SameConversationId,
    ForeignSessionId,
    ForeignConversationId,
}

#[derive(Clone, Copy, Debug)]
enum ReportModelKind {
    Missing,
    ExactTarget,
    AgyNeonHigh,
    AgyCarbonHigh,
    AgyHydrogenHigh,
    Unrelated,
}

#[derive(Clone, Copy, Debug)]
struct ReportSpec {
    seq: u64,
    is_hook: bool,
    session_field: SessionField,
    use_agy_field: bool,
    model_kind: ReportModelKind,
}

fn report_spec_strategy() -> impl Strategy<Value = ReportSpec> {
    let session_strategy = prop_oneof![
        Just(SessionField::None),
        Just(SessionField::SameSessionId),
        Just(SessionField::SameConversationId),
        Just(SessionField::ForeignSessionId),
        Just(SessionField::ForeignConversationId),
    ];
    let model_strategy = prop_oneof![
        Just(ReportModelKind::Missing),
        Just(ReportModelKind::ExactTarget),
        Just(ReportModelKind::AgyNeonHigh),
        Just(ReportModelKind::AgyCarbonHigh),
        Just(ReportModelKind::AgyHydrogenHigh),
        Just(ReportModelKind::Unrelated),
    ];
    (
        1u64..=12,
        any::<bool>(),
        session_strategy,
        any::<bool>(),
        model_strategy,
    )
        .prop_map(
            |(seq, is_hook, session_field, use_agy_field, model_kind)| ReportSpec {
                seq,
                is_hook,
                session_field,
                use_agy_field,
                model_kind,
            },
        )
}

fn model_from_kind(kind: ReportModelKind, target: &str) -> Option<&'static str> {
    match kind {
        ReportModelKind::Missing => None,
        ReportModelKind::ExactTarget => match target {
            "gemini-pro-orchestrator-neon" => Some("gemini-pro-orchestrator-neon"),
            "gemini-pro-orchestrator" => Some("gemini-pro-orchestrator"),
            "claude-opus-5-5" => Some("claude-opus-5-5"),
            _ => Some("gpt-6.2-sol"),
        },
        ReportModelKind::AgyNeonHigh => Some("gemini-4-neon-high"),
        ReportModelKind::AgyCarbonHigh => Some("gemini-4-carbon-high"),
        ReportModelKind::AgyHydrogenHigh => Some("gemini-4-hydrogen-high"),
        ReportModelKind::Unrelated => Some("unrelated-model"),
    }
}

fn build_report(spec: ReportSpec, target: &str) -> channels::Report {
    let mut obj = serde_json::Map::new();
    match spec.session_field {
        SessionField::None => {}
        SessionField::SameSessionId => {
            obj.insert("session_id".into(), json!("sess-a"));
        }
        SessionField::SameConversationId => {
            obj.insert("conversationId".into(), json!("sess-a"));
        }
        SessionField::ForeignSessionId => {
            obj.insert("session_id".into(), json!("sess-foreign"));
        }
        SessionField::ForeignConversationId => {
            obj.insert("conversationId".into(), json!("sess-foreign"));
        }
    }
    if let Some(m) = model_from_kind(spec.model_kind, target) {
        let key = if spec.use_agy_field {
            "modelName"
        } else {
            "model"
        };
        obj.insert(key.into(), json!(m));
    }
    channels::Report {
        seq: spec.seq,
        kind: if spec.is_hook {
            "hook".into()
        } else {
            "statusline".into()
        },
        data: Value::Object(obj),
    }
}

#[test]
fn proptest_confirmed_hook_filters_and_matches_by_cli_session_and_sequence() {
    let target_strategy = prop_oneof![
        Just("gemini-pro-orchestrator-neon"),
        Just("gemini-pro-orchestrator"),
        Just("claude-opus-5-5"),
        Just("gpt-6.2-sol"),
    ];
    let strategy = (
        cli_choice_strategy(),
        target_strategy,
        1u64..=8,
        any::<bool>(),
        prop::collection::vec(report_spec_strategy(), 0..=10),
    );
    let mut runner = TestRunner::new(proptest_config(200));
    runner
        .run(&strategy, |(cli_choice, target, after, has_session, specs)| {
            let cli = cli_choice.as_str();
            let pane = Pane {
                id: PaneId("pane:1".into()),
                short_id: ShortId("p1".into()),
                session_id: SessionId("session:1".into()),
                worktree_id: WorktreeId("wt:1".into()),
                name: "rd".into(),
                machine_id: MachineId("machine:m".into()),
                terminal: None,
                role: None,
                state: PaneState::Known {
                    activity: Activity::Idle,
                },
                last_screen: None,
                current_cli_session: has_session.then(|| CliSession {
                    cli: cli_choice.to_cli(),
                    session_id: "sess-a".into(),
                    flags: Vec::new(),
                }),
                handoff_history: vec![],
                dispatch: None,
                current_profile_id: None,
                automatic_model: true,
                transfer_progress: None,
                seen_at: None,
            };

            let reports: Vec<channels::Report> =
                specs.iter().map(|s| build_report(*s, target)).collect();
            let actual = confirmed_hook(&reports, pane.current_cli_session.as_ref(), after, cli, target);

            let want_field = if cli_choice == CliChoice::Agy {
                "modelName"
            } else {
                "model"
            };
            let first_deciding = reports.iter().find_map(|r| {
                if r.seq <= after || r.kind != "hook" {
                    return None;
                }
                let report_sess = r.data["session_id"]
                    .as_str()
                    .or(r.data["conversationId"].as_str());
                if has_session && report_sess.is_some_and(|s| s != "sess-a") {
                    return None;
                }
                r.data[want_field].as_str()
            });

            match first_deciding {
                None => prop_assert_eq!(actual.as_ref().ok().copied(), Some(false)),
                Some(model) => {
                    if expected_model_matches(cli_choice, model, target) {
                        prop_assert_eq!(actual.as_ref().ok().copied(), Some(true));
                    } else {
                        prop_assert!(actual.is_err());
                    }
                }
            }

            let mut padded = vec![
                channels::Report {
                    seq: after,
                    kind: "hook".into(),
                    data: json!({"model": "wrong", "modelName": "wrong", "session_id": "sess-a"}),
                },
                channels::Report {
                    seq: after + 100,
                    kind: "statusline".into(),
                    data: json!({"model": "wrong", "modelName": "wrong"}),
                },
            ];
            if has_session {
                padded.push(channels::Report {
                    seq: after + 101,
                    kind: "hook".into(),
                    data: json!({
                        "session_id": "sess-other",
                        "model": "wrong",
                        "modelName": "wrong"
                    }),
                });
                padded.push(channels::Report {
                    seq: after + 102,
                    kind: "hook".into(),
                    data: json!({
                        "conversationId": "sess-other",
                        "model": "wrong",
                        "modelName": "wrong"
                    }),
                });
            }
            padded.extend(reports);
            let padded_actual = confirmed_hook(&padded, pane.current_cli_session.as_ref(), after, cli, target);
            prop_assert_eq!(
                padded_actual.as_ref().ok().copied(),
                actual.as_ref().ok().copied()
            );
            prop_assert_eq!(padded_actual.is_err(), actual.is_err());
            Ok(())
        })
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum AgyScreenCase {
    DirectValid { prefix: u8, model_idx: usize },
    OrchestratorDetailed { prefix: u8, orch_idx: usize },
    OrchestratorAlias { prefix: u8, orch_idx: usize },
    OrchestratorDetailedFooterMismatch,
    OrchestratorAliasNonOrchFooter,
    CancelledAfterConfirm { cancel_with_exit: bool },
    UnanchoredEcho,
    MismatchedFooter,
    FooterWithoutDot,
}

const DIRECT_AGY_MODELS: [(&str, &str, &str); 3] = [
    (
        "Gemini 4 Neon · High",
        "Gemini 4 Neon (High)",
        "gemini-4-neon-high",
    ),
    (
        "Gemini 4 Carbon · High",
        "Gemini 4 Carbon (High)",
        "gemini-4-carbon-high",
    ),
    (
        "Gemini 4 Argon · Low",
        "Gemini 4 Argon (Low)",
        "gemini-4-argon-low",
    ),
];

const ORCH_AGY_MODELS: [(&str, &str, &str, &str); 3] = [
    (
        "Orchestrator · Gemini 4 Neon",
        "Orchestrator: Gemini 4 Neon plans, Hydrogen executes",
        "Orchestrator (Neon)",
        "gemini-pro-orchestrator-neon",
    ),
    (
        "Orchestrator · Gemini 4 Carbon",
        "Orchestrator: Gemini 4 Carbon plans, Neon executes",
        "Orchestrator (Carbon)",
        "gemini-pro-orchestrator",
    ),
    (
        "Orchestrator · Gemini 4 Argon",
        "Orchestrator: Gemini 4 Argon plans, Neon executes",
        "Orchestrator (Argon)",
        "gemini-pro-orchestrator-argon",
    ),
];

fn footer_prefix(prefix: u8) -> &'static str {
    match prefix % 3 {
        0 => "auto · ",
        1 => "plan · ",
        _ => "",
    }
}

fn agy_screen_case_strategy() -> impl Strategy<Value = AgyScreenCase> {
    prop_oneof![
        3 => (0u8..3, 0usize..DIRECT_AGY_MODELS.len())
            .prop_map(|(prefix, model_idx)| AgyScreenCase::DirectValid { prefix, model_idx }),
        3 => (0u8..3, 0usize..ORCH_AGY_MODELS.len())
            .prop_map(|(prefix, orch_idx)| AgyScreenCase::OrchestratorDetailed { prefix, orch_idx }),
        2 => (0u8..3, 0usize..ORCH_AGY_MODELS.len())
            .prop_map(|(prefix, orch_idx)| AgyScreenCase::OrchestratorAlias { prefix, orch_idx }),
        2 => Just(AgyScreenCase::OrchestratorDetailedFooterMismatch),
        2 => Just(AgyScreenCase::OrchestratorAliasNonOrchFooter),
        2 => any::<bool>().prop_map(|cancel_with_exit| AgyScreenCase::CancelledAfterConfirm {
            cancel_with_exit
        }),
        1 => Just(AgyScreenCase::UnanchoredEcho),
        2 => Just(AgyScreenCase::MismatchedFooter),
        1 => Just(AgyScreenCase::FooterWithoutDot),
    ]
}

#[test]
fn proptest_agy_screen_selection_handles_valid_orchestrator_cancel_and_noise() {
    let strategy = (
        agy_screen_case_strategy(),
        0usize..4,
        0usize..4,
        any::<bool>(),
    );
    let mut runner = TestRunner::new(proptest_config(180));
    runner
        .run(
            &strategy,
            |(case, lead_noise, mid_noise, include_stale_prior)| {
                let mut lines: Vec<String> = Vec::new();
                for i in 0..lead_noise {
                    lines.push(format!("output line {i}"));
                }
                if include_stale_prior {
                    lines.push("> /model".into());
                    lines.push("⎿  Model set to Gemini 4 Argon (Low)".into());
                    lines.push("earlier turn".into());
                }

                let expected: Option<&str> = match case {
                    AgyScreenCase::DirectValid { prefix, model_idx } => {
                        let (footer_sel, echo_label, slug) = DIRECT_AGY_MODELS[model_idx];
                        lines.push("> /model".into());
                        lines.push(format!("⎿  Model set to {echo_label}"));
                        for i in 0..mid_noise {
                            lines.push(format!("work step {i}"));
                        }
                        lines.push(format!("~/repo  {}{}", footer_prefix(prefix), footer_sel));
                        Some(slug)
                    }
                    AgyScreenCase::OrchestratorDetailed { prefix, orch_idx } => {
                        let (footer_sel, detailed_echo, _, canonical) = ORCH_AGY_MODELS[orch_idx];
                        lines.push("> /model".into());
                        lines.push(format!("⎿  Model set to {detailed_echo}"));
                        for i in 0..mid_noise {
                            lines.push(format!("work step {i}"));
                        }
                        lines.push(format!("~/repo  {}{}", footer_prefix(prefix), footer_sel));
                        Some(canonical)
                    }
                    AgyScreenCase::OrchestratorAlias { prefix, orch_idx } => {
                        let (footer_sel, _, alias_echo, canonical) = ORCH_AGY_MODELS[orch_idx];
                        lines.push("> /model".into());
                        lines.push(format!("⎿  Model set to {alias_echo}"));
                        for i in 0..mid_noise {
                            lines.push(format!("work step {i}"));
                        }
                        lines.push(format!("~/repo  {}{}", footer_prefix(prefix), footer_sel));
                        Some(canonical)
                    }
                    AgyScreenCase::OrchestratorDetailedFooterMismatch => {
                        lines.push("> /model".into());
                        lines.push(
                            "⎿  Model set to Orchestrator: Gemini 4 Neon plans, Hydrogen executes"
                                .into(),
                        );
                        lines.push("~/repo  auto · Orchestrator · Gemini 4 Carbon".into());
                        None
                    }
                    AgyScreenCase::OrchestratorAliasNonOrchFooter => {
                        lines.push("> /model".into());
                        lines.push("⎿  Model set to Orchestrator (Neon)".into());
                        lines.push("~/repo  auto · Gemini 4 Neon · High".into());
                        None
                    }
                    AgyScreenCase::CancelledAfterConfirm { cancel_with_exit } => {
                        lines.push("> /model".into());
                        lines.push("⎿  Model set to Gemini 4 Neon (High)".into());
                        lines.push("> /model".into());
                        if cancel_with_exit {
                            lines.push("⎿  Exited /model".into());
                        }
                        lines.push("~/repo  auto · Gemini 4 Neon · High".into());
                        None
                    }
                    AgyScreenCase::UnanchoredEcho => {
                        lines.push("Assistant wrote:".into());
                        lines.push("⎿  Model set to Gemini 4 Neon (High)".into());
                        lines.push("~/repo  auto · Gemini 4 Neon · High".into());
                        None
                    }
                    AgyScreenCase::MismatchedFooter => {
                        lines.push("> /model".into());
                        lines.push("⎿  Model set to Gemini 4 Carbon (High)".into());
                        lines.push("~/repo  auto · Gemini 4 Neon · High".into());
                        None
                    }
                    AgyScreenCase::FooterWithoutDot => {
                        lines.push("> /model".into());
                        lines.push("⎿  Model set to Gemini 4 Neon (High)".into());
                        lines.push("~/repo  plain-footer".into());
                        None
                    }
                };

                let screen = lines.join("\n");
                let got = agy_screen_selection(&screen);
                prop_assert_eq!(got.as_deref(), expected);
                Ok(())
            },
        )
        .unwrap();
}

#[test]
fn proptest_sync_agy_switch_echoes_enforces_monotonic_lowering_and_zero_cleanup() {
    let store_cell = open_store();
    let step_strategy = (0usize..=5, any::<bool>());
    let strategy = (
        prop::option::of(1usize..=5),
        prop::collection::vec(step_strategy, 1..=10),
    );
    let mut runner = TestRunner::new(proptest_config(128));
    runner
        .run(&strategy, |(initial_count, steps)| {
            let mut store = store_cell.borrow_mut();
            reset_store(&mut store);
            let id = PaneId("pane:1".into());
            {
                let tx = store.db.transaction().unwrap();
                tx.execute(
                    "INSERT INTO pane_launches(pane,attempt,delivery,agy_switch_model,agy_switch_echoes)
                     VALUES('pane:1',1,?,'gemini-pro-orchestrator-neon',?)",
                    params![launch::Delivery::Complete, initial_count],
                )
                .unwrap();
                tx.commit().unwrap();
            }

            let mut model_switch_model: Option<String> =
                Some("gemini-pro-orchestrator-neon".into());
            let mut model_echoes: Option<usize> = initial_count;

            for (count, lower_only) in steps {
                let tx = store.db.transaction().unwrap();
                let changed =
                    sync_agy_switch_echoes(&tx, &id, model_echoes, count, lower_only).unwrap();
                tx.commit().unwrap();

                let expected_changed = if count == 0 {
                    model_switch_model = None;
                    model_echoes = None;
                    true
                } else if lower_only {
                    if model_echoes.is_none_or(|prev| count < prev) {
                        model_echoes = Some(count);
                        true
                    } else {
                        false
                    }
                } else if model_echoes != Some(count) {
                    model_echoes = Some(count);
                    true
                } else {
                    false
                };

                prop_assert_eq!(changed, expected_changed);
                let (db_model, db_echoes): (Option<String>, Option<usize>) = store
                    .db
                    .query_row(
                        "SELECT agy_switch_model,agy_switch_echoes FROM pane_launches WHERE pane='pane:1'",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap();
                prop_assert_eq!(&db_model, &model_switch_model);
                prop_assert_eq!(db_echoes, model_echoes);
                if count == 0 {
                    prop_assert!(db_model.is_none());
                    prop_assert!(db_echoes.is_none());
                }
            }
            Ok(())
        })
        .unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingSwitchMode {
    None,
    InProgressNoEcho,
    AwaitingHookUntouched,
    AwaitingHookUserTyped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PaneStateChoice {
    KnownIdle,
    Switching,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelChoice {
    Primary,
    AgyNeonWorker,
    AgyCarbonWorker,
    Secondary,
    Unlisted,
}

#[derive(Clone, Copy, Debug)]
struct ObserveSetup {
    cli: CliChoice,
    agy_primary_orchestrator: bool,
    agy_switch_target_orchestrator: bool,
    attempt: i64,
    delivery: launch::Delivery,
    started_ms: i64,
    gen_matches: bool,
    has_terminal: bool,
    has_cli_session: bool,
    pane_state: PaneStateChoice,
    agy_manual_flag: bool,
    pending_switch_mode: PendingSwitchMode,
}

#[derive(Clone, Copy, Debug)]
enum ObserveHook {
    SessionStart {
        model_choice: ModelChoice,
        foreign_session: bool,
    },
    Stop {
        model_choice: ModelChoice,
        foreign_session: bool,
    },
    PostModelSwitch {
        model_choice: ModelChoice,
        requested_secondary: bool,
    },
    Statusline {
        model_choice: ModelChoice,
    },
}

fn model_choice_strategy() -> impl Strategy<Value = ModelChoice> {
    prop_oneof![
        Just(ModelChoice::Primary),
        Just(ModelChoice::AgyNeonWorker),
        Just(ModelChoice::AgyCarbonWorker),
        Just(ModelChoice::Secondary),
        Just(ModelChoice::Unlisted),
    ]
}

fn observe_setup_strategy() -> impl Strategy<Value = ObserveSetup> {
    let delivery_strategy = prop_oneof![
        Just(launch::Delivery::Pending),
        Just(launch::Delivery::Sent),
        Just(launch::Delivery::Complete),
        Just(launch::Delivery::Stopping),
        Just(launch::Delivery::Failed),
    ];
    let state_strategy = prop_oneof![
        5 => Just(PaneStateChoice::KnownIdle),
        1 => Just(PaneStateChoice::Switching),
        1 => Just(PaneStateChoice::Closed),
    ];
    let switch_mode_strategy = prop_oneof![
        3 => Just(PendingSwitchMode::None),
        2 => Just(PendingSwitchMode::InProgressNoEcho),
        2 => Just(PendingSwitchMode::AwaitingHookUntouched),
        2 => Just(PendingSwitchMode::AwaitingHookUserTyped),
    ];
    (
        cli_choice_strategy(),
        any::<bool>(),
        any::<bool>(),
        1i64..=2,
        delivery_strategy,
        prop_oneof![Just(0i64), Just(1000i64)],
        prop_oneof![4 => Just(true), 1 => Just(false)],
        prop_oneof![4 => Just(true), 1 => Just(false)],
        prop_oneof![3 => Just(true), 1 => Just(false)],
        state_strategy,
        any::<bool>(),
        switch_mode_strategy,
    )
        .prop_map(
            |(
                cli,
                agy_primary_orchestrator,
                agy_switch_target_orchestrator,
                attempt,
                delivery,
                started_ms,
                gen_matches,
                has_terminal,
                has_cli_session,
                pane_state,
                agy_manual_flag,
                pending_switch_mode,
            )| ObserveSetup {
                cli,
                agy_primary_orchestrator,
                agy_switch_target_orchestrator,
                attempt,
                delivery,
                started_ms,
                gen_matches,
                has_terminal,
                has_cli_session,
                pane_state,
                agy_manual_flag,
                pending_switch_mode,
            },
        )
}

fn observe_hook_strategy() -> impl Strategy<Value = ObserveHook> {
    prop_oneof![
        3 => (model_choice_strategy(), any::<bool>()).prop_map(|(model_choice, foreign_session)| {
            ObserveHook::SessionStart {
                model_choice,
                foreign_session,
            }
        }),
        4 => (model_choice_strategy(), any::<bool>()).prop_map(|(model_choice, foreign_session)| {
            ObserveHook::Stop {
                model_choice,
                foreign_session,
            }
        }),
        2 => (model_choice_strategy(), any::<bool>()).prop_map(
            |(model_choice, requested_secondary)| ObserveHook::PostModelSwitch {
                model_choice,
                requested_secondary,
            },
        ),
        1 => model_choice_strategy().prop_map(|model_choice| ObserveHook::Statusline {
            model_choice
        }),
    ]
}

fn pick_model(
    cli: CliChoice,
    primary_model: &'static str,
    secondary_model: &'static str,
    choice: ModelChoice,
) -> &'static str {
    match choice {
        ModelChoice::Primary => primary_model,
        ModelChoice::AgyNeonWorker => match cli {
            CliChoice::Agy => "gemini-4-neon-high",
            CliChoice::Claude => "claude-haiku-4-5",
            CliChoice::Codex => "gpt-6.2-mini",
        },
        ModelChoice::AgyCarbonWorker => match cli {
            CliChoice::Agy => "gemini-4-carbon-high",
            CliChoice::Claude => "claude-opus-5-5",
            CliChoice::Codex => "gpt-6.2-sol",
        },
        ModelChoice::Secondary => secondary_model,
        ModelChoice::Unlisted => "unlisted-custom-model",
    }
}

fn board_outcomes(db: &rusqlite::Connection) -> Vec<(String, Option<String>)> {
    db.prepare(
        "SELECT kind, json_extract(payload_json, '$.detail')
         FROM board_events
         WHERE session_id='session:1' AND kind IN ('handoffCompleted','handoffFailed')
         ORDER BY rev ASC",
    )
    .unwrap()
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

#[test]
fn proptest_observe_preserves_launch_hot_switch_agy_and_manual_invariants() {
    let store_cell = open_store();
    let strategy = (
        observe_setup_strategy(),
        prop::collection::vec(observe_hook_strategy(), 1..=5),
    );
    let mut runner = TestRunner::new(proptest_config(220));
    runner
        .run(&strategy, |(setup, hooks)| {
            let mut store = store_cell.borrow_mut();
            reset_store(&mut store);

            let cli = setup.cli.to_cli();
            let cli_str = setup.cli.as_str();
            let primary_model = match setup.cli {
                CliChoice::Agy if setup.agy_primary_orchestrator => "gemini-pro-orchestrator-neon",
                CliChoice::Agy => "gemini-4-neon-high",
                CliChoice::Claude => "claude-opus-5-5",
                CliChoice::Codex => "gpt-6.2-sol",
            };
            let secondary_model = match setup.cli {
                CliChoice::Agy
                    if setup.agy_switch_target_orchestrator && setup.agy_primary_orchestrator =>
                {
                    "gemini-pro-orchestrator"
                }
                CliChoice::Agy if setup.agy_switch_target_orchestrator => {
                    "gemini-pro-orchestrator-neon"
                }
                CliChoice::Agy => "gemini-4-argon-high",
                CliChoice::Claude => "claude-haiku-4-5",
                CliChoice::Codex => "gpt-6.2-mini",
            };
            prop_assert_ne!(primary_model, secondary_model);

            let delivery = setup.delivery;
            let primary = CliProfileId("profile:primary".into());
            let secondary = CliProfileId("profile:secondary".into());
            let role_id = RoleId("role:rd".into());
            let session = valid_session();
            let wt = Worktree {
                id: WorktreeId("wt:1".into()),
                session_id: SessionId("session:1".into()),
                name: "w1".into(),
                primary_machine_id: MachineId("machine:m".into()),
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
                                cli_order: vec![primary.clone(), secondary.clone()],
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
                            id: primary.clone(),
                            config: CliProfileConfig {
                                name: "primary".into(),
                                cli: cli.clone(),
                                model: primary_model.into(),
                                reasoning: None,
                                flags: vec![],
                                machine_id: None,
                            },
                        },
                        CliProfile {
                            id: secondary.clone(),
                            config: CliProfileConfig {
                                name: "secondary".into(),
                                cli: cli.clone(),
                                model: secondary_model.into(),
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
            let pane_state = match setup.pane_state {
                PaneStateChoice::KnownIdle => PaneState::Known {
                    activity: Activity::Idle,
                },
                PaneStateChoice::Switching => PaneState::Switching {
                    from: primary.clone(),
                    to: secondary.clone(),
                    cause: SwitchReason::Manual,
                },
                PaneStateChoice::Closed => PaneState::Closed,
            };
            let pane = Pane {
                id: PaneId("pane:1".into()),
                short_id: ShortId("p1".into()),
                session_id: SessionId("session:1".into()),
                worktree_id: WorktreeId("wt:1".into()),
                name: "rd".into(),
                machine_id: MachineId("machine:m".into()),
                terminal: setup.has_terminal.then(|| Terminal {
                    machine_id: MachineId("machine:m".into()),
                    hc_terminal_id: "t1".into(),
                }),
                role: Some(RoleInstance {
                    role_id,
                    agent: "rd".into(),
                }),
                state: pane_state,
                last_screen: None,
                current_cli_session: setup.has_cli_session.then(|| CliSession {
                    cli: cli.clone(),
                    session_id: "sess-curr".into(),
                    flags: Vec::new(),
                }),
                handoff_history: vec![],
                dispatch: None,
                current_profile_id: Some(primary.clone()),
                automatic_model: true,
                transfer_progress: None,
                seen_at: None,
            };

            let touched_ms = if setup.pending_switch_mode == PendingSwitchMode::AwaitingHookUserTyped
            {
                2000i64
            } else {
                1000i64
            };
            let repeated_failure_json =
                serde_json::to_string(&SwitchReason::RepeatedFailure).unwrap();
            {
                let tx = store.db.transaction().unwrap();
                store::put(&tx, "session", "session:1", &session).unwrap();
                store::put(&tx, "worktree", "wt:1", &wt).unwrap();
                store::put(&tx, "pane", "pane:1", &pane).unwrap();
                tx.execute(
                    "INSERT INTO doc_owners(kind,owner,short) VALUES('pane','pane:1','p1')",
                    [],
                )
                .unwrap();
                let hook_gen = if setup.gen_matches { 1 } else { 0 };
                let manual_val = setup.agy_manual_flag.then_some("gemini-pro-orchestrator");
                tx.execute(
                    "INSERT INTO pane_launches(pane,attempt,started_ms,delivery,observed_model,launch_generation,hook_generation,profile_index,hook_profile,touched_ms,pending_level,pending_cause,agy_manual_model)
                     VALUES('pane:1',?,?,?, ?,1,?,0,0,?,0,?,?)",
                    params![
                        setup.attempt,
                        setup.started_ms,
                        delivery,
                        primary_model,
                        hook_gen,
                        touched_ms,
                        repeated_failure_json,
                        manual_val
                    ],
                )
                .unwrap();
                tx.execute(
                    "INSERT INTO manager_dispatches(pane,request,status,conclusion,failures) VALUES('pane:1','req-1','sent','out.md',2)",
                    [],
                )
                .unwrap();
                if setup.pending_switch_mode != PendingSwitchMode::None {
                    let (hook_after, touch_at_echo): (Option<i64>, Option<i64>) =
                        match setup.pending_switch_mode {
                            PendingSwitchMode::InProgressNoEcho => (None, None),
                            _ => (Some(1), Some(1500)),
                        };
                    tx.execute(
                        "INSERT INTO pane_model_switches(pane,machine,cli,terminal,model,target,level,hook_after,touch_at_echo)
                         VALUES('pane:1','machine:m',?,'t1',?,'profile:secondary',1,?,?)",
                        params![cli_str, secondary_model, hook_after, touch_at_echo],
                    )
                    .unwrap();
                    handoff::record_start(
                        &tx,
                        &pane,
                        "hot-switch:pane:1:1",
                        "hotSwitch",
                        Some("profile:primary"),
                        "profile:secondary",
                        Some("manual"),
                    )
                    .unwrap();
                }
                tx.commit().unwrap();
            }

            let order = [primary.clone(), secondary.clone()];
            for hook in hooks {
                let before_pane: Pane = store::get(&store.db, "pane", "pane:1").unwrap();
                let (before_obs, before_idx, before_hook_prof): (Option<String>, usize, usize) =
                    store
                        .db
                        .query_row(
                            "SELECT observed_model,profile_index,hook_profile FROM pane_launches WHERE pane='pane:1'",
                            [],
                            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                        )
                        .unwrap();
                let before_switch: Option<(Option<i64>, Option<i64>)> = store
                    .db
                    .query_row(
                        "SELECT hook_after,touch_at_echo FROM pane_model_switches WHERE pane='pane:1'",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .unwrap();
                let before_outcomes = board_outcomes(&store.db);

                let (body, hook_model, requested_model) = match hook {
                    ObserveHook::SessionStart {
                        model_choice,
                        foreign_session,
                    } => {
                        let m = pick_model(setup.cli, primary_model, secondary_model, model_choice);
                        let sid = if foreign_session {
                            "sess-new"
                        } else {
                            "sess-curr"
                        };
                        let payload = if setup.cli == CliChoice::Agy {
                            json!({"hookEventName": "SessionStart", "conversationId": sid, "modelName": m})
                        } else {
                            json!({"hook_event_name": "SessionStart", "session_id": sid, "model": m})
                        };
                        (payload, m, None)
                    }
                    ObserveHook::Stop {
                        model_choice,
                        foreign_session,
                    } => {
                        let m = pick_model(setup.cli, primary_model, secondary_model, model_choice);
                        let sid = if foreign_session {
                            "sess-foreign"
                        } else {
                            "sess-curr"
                        };
                        let payload = if setup.cli == CliChoice::Agy {
                            json!({"hookEventName": "Stop", "conversationId": sid, "modelName": m})
                        } else {
                            json!({"hook_event_name": "Stop", "session_id": sid, "model": m})
                        };
                        (payload, m, None)
                    }
                    ObserveHook::PostModelSwitch {
                        model_choice,
                        requested_secondary,
                    } => {
                        let m = pick_model(setup.cli, primary_model, secondary_model, model_choice);
                        let req = requested_secondary.then_some(secondary_model);
                        let payload = if let Some(req_model) = req {
                            json!({
                                "hook_event_name": "PostModelSwitch",
                                "session_id": "sess-curr",
                                "to_model": m,
                                "requested_model": req_model
                            })
                        } else {
                            json!({
                                "hook_event_name": "PostModelSwitch",
                                "session_id": "sess-curr",
                                "to_model": m
                            })
                        };
                        (payload, m, req)
                    }
                    ObserveHook::Statusline { model_choice } => {
                        let m = pick_model(setup.cli, primary_model, secondary_model, model_choice);
                        (
                            json!({"session_id": "sess-curr", "model": {"id": m}}),
                            m,
                            None,
                        )
                    }
                };

                {
                    let tx = store.db.transaction().unwrap();
                    observe(&tx, "p1", &body).unwrap();
                    tx.commit().unwrap();
                }

                let after_pane: Pane = store::get(&store.db, "pane", "pane:1").unwrap();
                let (after_obs, after_idx, after_hook_prof, pending_lvl, pending_cause): (
                    Option<String>,
                    usize,
                    usize,
                    Option<usize>,
                    Option<String>,
                ) = store
                    .db
                    .query_row(
                        "SELECT observed_model,profile_index,hook_profile,pending_level,pending_cause FROM pane_launches WHERE pane='pane:1'",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                    )
                    .unwrap();
                let after_failures: i64 = store
                    .db
                    .query_row(
                        "SELECT failures FROM manager_dispatches WHERE pane='pane:1'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                let after_switch: Option<(Option<i64>, Option<i64>)> = store
                    .db
                    .query_row(
                        "SELECT hook_after,touch_at_echo FROM pane_model_switches WHERE pane='pane:1'",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()
                    .unwrap();
                let after_outcomes = board_outcomes(&store.db);

                prop_assert!(after_idx < order.len());
                prop_assert!(after_hook_prof < order.len());

                let inactive_launch = !setup.gen_matches
                    || delivery.is_launch_failed()
                    || matches!(before_pane.state, PaneState::Closed);
                if inactive_launch {
                    prop_assert_eq!(after_obs, before_obs);
                    prop_assert_eq!(after_pane.automatic_model, before_pane.automatic_model);
                    prop_assert_eq!(
                        &after_pane.current_profile_id,
                        &before_pane.current_profile_id
                    );
                    prop_assert_eq!(after_idx, before_idx);
                    prop_assert_eq!(after_hook_prof, before_hook_prof);
                    prop_assert_eq!(after_switch, before_switch);
                    prop_assert_eq!(after_outcomes, before_outcomes);
                    continue;
                }

                let is_launching = delivery == launch::Delivery::Pending
                    && setup.started_ms > 0
                    && (!setup.has_terminal
                        || matches!(hook, ObserveHook::SessionStart { .. }));
                if is_launching {
                    prop_assert_eq!(after_obs.as_deref(), Some(hook_model));
                    prop_assert_eq!(after_pane.automatic_model, before_pane.automatic_model);
                    prop_assert_eq!(
                        &after_pane.current_profile_id,
                        &before_pane.current_profile_id
                    );
                    prop_assert_eq!(after_idx, before_idx);
                    prop_assert_eq!(after_hook_prof, before_hook_prof);
                    prop_assert_eq!(after_switch, before_switch);
                    prop_assert_eq!(after_outcomes, before_outcomes);
                    continue;
                }

                if !setup.has_terminal {
                    prop_assert_eq!(after_obs, before_obs);
                    prop_assert_eq!(after_pane.automatic_model, before_pane.automatic_model);
                    prop_assert_eq!(after_outcomes, before_outcomes);
                    continue;
                }

                let is_foreign = setup.has_cli_session
                    && matches!(
                        hook,
                        ObserveHook::SessionStart {
                            foreign_session: true,
                            ..
                        } | ObserveHook::Stop {
                            foreign_session: true,
                            ..
                        }
                    );
                if is_foreign {
                    prop_assert_eq!(after_obs, before_obs);
                    prop_assert_eq!(after_pane.automatic_model, before_pane.automatic_model);
                    prop_assert_eq!(
                        &after_pane.current_profile_id,
                        &before_pane.current_profile_id
                    );
                    prop_assert_eq!(after_idx, before_idx);
                    prop_assert_eq!(after_hook_prof, before_hook_prof);
                    prop_assert_eq!(after_switch, before_switch);
                    prop_assert_eq!(after_outcomes, before_outcomes);
                    continue;
                }

                prop_assert_eq!(after_obs.as_deref(), Some(hook_model));

                let current_profile_model = match before_pane.current_profile_id.as_ref() {
                    Some(id) if id == &primary => Some(primary_model),
                    Some(id) if id == &secondary => Some(secondary_model),
                    _ => None,
                };
                let current_cli =
                    if setup.has_cli_session || before_pane.current_profile_id.is_some() {
                        Some(setup.cli)
                    } else {
                        None
                    };
                let current_orch_matches = current_cli == Some(CliChoice::Agy)
                    && current_profile_model.is_some_and(|pm| {
                        expected_model_matches(CliChoice::Agy, hook_model, pm)
                            && pm.starts_with("gemini-pro-orchestrator")
                    });
                let expected_manual_profile = if current_cli == Some(setup.cli) {
                    let matches_prof = |prof_model: &str| {
                        expected_model_matches(setup.cli, hook_model, prof_model)
                            || requested_model == Some(prof_model)
                    };
                    if matches_prof(primary_model) {
                        Some((0usize, &primary))
                    } else if matches_prof(secondary_model) {
                        Some((1usize, &secondary))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let is_post = matches!(hook, ObserveHook::PostModelSwitch { .. });

                if before_switch.is_none() {
                    let blocked_by_agy_manual =
                        setup.agy_manual_flag && current_cli == Some(CliChoice::Agy);
                    let ignored_switching =
                        matches!(before_pane.state, PaneState::Switching { .. });
                    let unchanged_model =
                        !is_post && before_obs.as_deref().is_none_or(|p| p == hook_model);
                    if ignored_switching
                        || unchanged_model
                        || blocked_by_agy_manual
                        || current_orch_matches
                    {
                        prop_assert_eq!(after_pane.automatic_model, before_pane.automatic_model);
                        prop_assert_eq!(
                            &after_pane.current_profile_id,
                            &before_pane.current_profile_id
                        );
                        prop_assert_eq!(after_idx, before_idx);
                        prop_assert_eq!(after_hook_prof, before_hook_prof);
                    } else {
                        prop_assert!(!after_pane.automatic_model);
                        prop_assert!(pending_lvl.is_none());
                        prop_assert!(pending_cause.is_none());
                        prop_assert_eq!(after_failures, 0);
                        prop_assert_eq!(
                            after_pane.current_profile_id.as_ref(),
                            expected_manual_profile.map(|(_, id)| id)
                        );
                        if let Some((expected_pos, _)) = expected_manual_profile {
                            prop_assert_eq!(after_idx, expected_pos);
                            prop_assert_eq!(after_hook_prof, expected_pos);
                        } else {
                            prop_assert_eq!(after_idx, before_idx);
                            prop_assert_eq!(after_hook_prof, before_hook_prof);
                        }
                    }
                    prop_assert_eq!(after_outcomes, before_outcomes);
                } else if let Some((Some(_), Some(_))) = before_switch {
                    let has_top_model = !matches!(
                        hook,
                        ObserveHook::PostModelSwitch { .. } | ObserveHook::Statusline { .. }
                    );
                    if has_top_model {
                        let matches_target =
                            expected_model_matches(setup.cli, hook_model, secondary_model);
                        if matches_target {
                            prop_assert!(after_switch.is_none());
                            prop_assert_eq!(after_pane.automatic_model, before_pane.automatic_model);
                            prop_assert_eq!(
                                &after_pane.current_profile_id,
                                &before_pane.current_profile_id
                            );
                            prop_assert_eq!(after_idx, before_idx);
                            prop_assert_eq!(after_hook_prof, before_hook_prof);
                            prop_assert_eq!(after_outcomes.len(), before_outcomes.len() + 1);
                            prop_assert_eq!(
                                after_outcomes.last().map(|(k, _)| k.as_str()),
                                Some("handoffCompleted")
                            );
                        } else if setup.pending_switch_mode
                            == PendingSwitchMode::AwaitingHookUserTyped
                        {
                            prop_assert!(after_switch.is_none());
                            prop_assert!(!after_pane.automatic_model);
                            prop_assert!(pending_lvl.is_none());
                            prop_assert!(pending_cause.is_none());
                            prop_assert_eq!(after_failures, 0);
                            prop_assert_eq!(after_outcomes.len(), before_outcomes.len() + 1);
                            let (outcome_kind, outcome_detail) = after_outcomes.last().unwrap();
                            prop_assert_eq!(outcome_kind.as_str(), "handoffFailed");
                            prop_assert!(
                                outcome_detail
                                    .as_deref()
                                    .is_some_and(|d| d.contains("Hook reported a different model"))
                            );
                            if current_orch_matches {
                                prop_assert_eq!(
                                    &after_pane.current_profile_id,
                                    &before_pane.current_profile_id
                                );
                                prop_assert_eq!(after_idx, before_idx);
                                prop_assert_eq!(after_hook_prof, before_hook_prof);
                            } else {
                                prop_assert_eq!(
                                    after_pane.current_profile_id.as_ref(),
                                    expected_manual_profile.map(|(_, id)| id)
                                );
                                if let Some((expected_pos, _)) = expected_manual_profile {
                                    prop_assert_eq!(after_idx, expected_pos);
                                    prop_assert_eq!(after_hook_prof, expected_pos);
                                } else {
                                    prop_assert_eq!(after_idx, before_idx);
                                    prop_assert_eq!(after_hook_prof, before_hook_prof);
                                }
                            }
                        } else {
                            prop_assert_eq!(after_switch, Some((Some(1), None)));
                            prop_assert_eq!(after_pane.automatic_model, before_pane.automatic_model);
                            prop_assert_eq!(
                                &after_pane.current_profile_id,
                                &before_pane.current_profile_id
                            );
                            prop_assert_eq!(after_idx, before_idx);
                            prop_assert_eq!(after_hook_prof, before_hook_prof);
                            prop_assert_eq!(after_outcomes, before_outcomes);
                        }
                    } else {
                        prop_assert_eq!(after_switch, before_switch);
                        prop_assert_eq!(after_pane.automatic_model, before_pane.automatic_model);
                        prop_assert_eq!(
                            &after_pane.current_profile_id,
                            &before_pane.current_profile_id
                        );
                        prop_assert_eq!(after_idx, before_idx);
                        prop_assert_eq!(after_hook_prof, before_hook_prof);
                        prop_assert_eq!(after_outcomes, before_outcomes);
                    }
                } else {
                    prop_assert_eq!(after_switch, before_switch);
                    prop_assert_eq!(after_pane.automatic_model, before_pane.automatic_model);
                    prop_assert_eq!(
                        &after_pane.current_profile_id,
                        &before_pane.current_profile_id
                    );
                    prop_assert_eq!(after_idx, before_idx);
                    prop_assert_eq!(after_hook_prof, before_hook_prof);
                    prop_assert_eq!(after_outcomes, before_outcomes);
                }
            }
            Ok(())
        })
        .unwrap();
}

fn reset_shared(state: &Shared) {
    let mut s = state.borrow_mut();
    crate::db::reset_test_connection(&mut s.store.db);
}

fn seed_agy_screen_state(
    state: &Shared,
    switch_model: Option<&str>,
    switch_echoes: Option<usize>,
) -> Terminal {
    let primary = CliProfileId("profile:primary".into());
    let secondary = CliProfileId("profile:secondary".into());
    let role_id = RoleId("role:rd".into());
    let terminal = Terminal {
        machine_id: MachineId("machine:m".into()),
        hc_terminal_id: "t1".into(),
    };
    let session = valid_session();
    let wt = Worktree {
        id: WorktreeId("wt:1".into()),
        session_id: SessionId("session:1".into()),
        name: "w1".into(),
        primary_machine_id: MachineId("machine:m".into()),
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
                        cli_order: vec![primary.clone(), secondary.clone()],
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
                    id: primary.clone(),
                    config: CliProfileConfig {
                        name: "orch".into(),
                        cli: Cli::Agy,
                        model: "gemini-pro-orchestrator-neon".into(),
                        reasoning: None,
                        flags: vec![],
                        machine_id: None,
                    },
                },
                CliProfile {
                    id: secondary.clone(),
                    config: CliProfileConfig {
                        name: "neon".into(),
                        cli: Cli::Agy,
                        model: "gemini-4-neon-high".into(),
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
        machine_id: MachineId("machine:m".into()),
        terminal: Some(terminal.clone()),
        role: Some(RoleInstance {
            role_id,
            agent: "rd".into(),
        }),
        state: PaneState::Known {
            activity: Activity::Idle,
        },
        last_screen: None,
        current_cli_session: Some(CliSession {
            cli: Cli::Agy,
            session_id: "conv-1".into(),
            flags: Vec::new(),
        }),
        handoff_history: vec![],
        dispatch: None,
        current_profile_id: Some(primary),
        automatic_model: true,
        transfer_progress: None,
        seen_at: None,
    };
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction().unwrap();
    store::put(&tx, "session", "session:1", &session).unwrap();
    store::put(&tx, "worktree", "wt:1", &wt).unwrap();
    store::put(&tx, "pane", "pane:1", &pane).unwrap();
    tx.execute(
        "INSERT INTO pane_launches(pane,attempt,delivery,profile_index,hook_profile,agy_switch_model,agy_switch_echoes)
         VALUES('pane:1',1,?,0,0,?,?)",
        params![launch::Delivery::Complete, switch_model, switch_echoes],
    )
    .unwrap();
    tx.commit().unwrap();
    terminal
}

#[derive(Clone, Copy, Debug)]
enum AgyScreenStep {
    SwitchEchoesOnly { count: usize },
    SwitchModelSelected { echoes: usize },
    ManualOtherModel,
    ManualUnlistedModel,
}

fn agy_screen_step_strategy() -> impl Strategy<Value = AgyScreenStep> {
    prop_oneof![
        3 => (0usize..=3).prop_map(|count| AgyScreenStep::SwitchEchoesOnly { count }),
        3 => (1usize..=4).prop_map(|echoes| AgyScreenStep::SwitchModelSelected { echoes }),
        2 => Just(AgyScreenStep::ManualOtherModel),
        1 => Just(AgyScreenStep::ManualUnlistedModel),
    ]
}

#[test]
fn proptest_observe_agy_screen_distinguishes_hot_switch_echo_from_manual_reselection() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::control::test_state(dir.path()).unwrap();
    let state_cell = RefCell::new(state);
    let strategy = (
        1usize..=3,
        prop::collection::vec(agy_screen_step_strategy(), 1..=6),
    );
    let mut runner = TestRunner::new(proptest_config(128));
    runner
        .run(&strategy, |(initial_echoes, steps)| {
            let state = state_cell.borrow();
            reset_shared(&state);
            let terminal = seed_agy_screen_state(
                &state,
                Some("gemini-pro-orchestrator-neon"),
                Some(initial_echoes),
            );
            let id = PaneId("pane:1".into());

            let mut switched: Option<String> = Some("gemini-pro-orchestrator-neon".into());
            let mut prev_count: Option<usize> = Some(initial_echoes);
            let mut manual: Option<String> = None;
            let mut automatic = true;

            for step in steps {
                let screen = match step {
                    AgyScreenStep::SwitchEchoesOnly { count } => {
                        let mut lines = Vec::new();
                        for _ in 0..count {
                            lines.push("⎿  Model set to Orchestrator (Neon)".to_owned());
                        }
                        lines.push("~/repo  plain-footer".to_owned());
                        lines.join("\n")
                    }
                    AgyScreenStep::SwitchModelSelected { echoes } => {
                        let mut lines = Vec::new();
                        for _ in 0..echoes {
                            lines.push("> /model".to_owned());
                            lines.push("⎿  Model set to Orchestrator (Neon)".to_owned());
                        }
                        lines.push("~/repo  auto · Orchestrator · Gemini 4 Neon".to_owned());
                        lines.join("\n")
                    }
                    AgyScreenStep::ManualOtherModel => [
                        "> /model",
                        "⎿  Model set to Gemini 4 Neon (High)",
                        "~/repo  auto · Gemini 4 Neon · High",
                    ]
                    .join("\n"),
                    AgyScreenStep::ManualUnlistedModel => [
                        "> /model",
                        "⎿  Model set to Gemini 4 Argon (Low)",
                        "~/repo  auto · Gemini 4 Argon · Low",
                    ]
                    .join("\n"),
                };

                observe_agy_screen(&state, &id, &terminal, &screen).unwrap();

                match step {
                    AgyScreenStep::SwitchEchoesOnly { count } => {
                        if switched.is_some() {
                            if count == 0 {
                                switched = None;
                                prev_count = None;
                            } else if prev_count.is_none_or(|p| count < p) {
                                prev_count = Some(count);
                            }
                        }
                    }
                    AgyScreenStep::SwitchModelSelected { echoes } => {
                        let model = "gemini-pro-orchestrator-neon";
                        if switched.as_deref() == Some(model)
                            && prev_count.is_none_or(|p| echoes <= p)
                        {
                            prev_count = Some(echoes);
                        } else if manual.as_deref() != Some(model) {
                            manual = Some(model.into());
                            switched = None;
                            prev_count = None;
                            automatic = false;
                        }
                    }
                    AgyScreenStep::ManualOtherModel => {
                        let model = "gemini-4-neon-high";
                        if manual.as_deref() != Some(model) {
                            manual = Some(model.into());
                            switched = None;
                            prev_count = None;
                            automatic = false;
                        }
                    }
                    AgyScreenStep::ManualUnlistedModel => {
                        let model = "gemini-4-argon-low";
                        if manual.as_deref() != Some(model) {
                            manual = Some(model.into());
                            switched = None;
                            prev_count = None;
                            automatic = false;
                        }
                    }
                }

                let s = state.borrow();
                let pane: Pane = store::get(&s.store.db, "pane", &id.0).unwrap();
                let (db_manual, db_switch, db_echoes, db_idx): (
                    Option<String>,
                    Option<String>,
                    Option<usize>,
                    usize,
                ) = s
                    .store
                    .db
                    .query_row(
                        "SELECT agy_manual_model,agy_switch_model,agy_switch_echoes,profile_index FROM pane_launches WHERE pane='pane:1'",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .unwrap();
                prop_assert_eq!(pane.automatic_model, automatic);
                prop_assert_eq!(db_manual, manual.clone());
                prop_assert_eq!(db_switch, switched.clone());
                prop_assert_eq!(db_echoes, prev_count);
                prop_assert!(db_idx < 2);
                match manual.as_deref() {
                    Some("gemini-pro-orchestrator-neon") => {
                        prop_assert_eq!(
                            pane.current_profile_id,
                            Some(CliProfileId("profile:primary".into()))
                        );
                        prop_assert_eq!(db_idx, 0);
                    }
                    Some("gemini-4-neon-high") => {
                        prop_assert_eq!(
                            pane.current_profile_id,
                            Some(CliProfileId("profile:secondary".into()))
                        );
                        prop_assert_eq!(db_idx, 1);
                    }
                    Some("gemini-4-argon-low") => {
                        prop_assert_eq!(pane.current_profile_id, None);
                    }
                    _ => {}
                }
            }
            Ok(())
        })
        .unwrap();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingActivity {
    Idle,
    Done,
    Working,
    Blocked,
}

#[test]
fn proptest_pending_selects_only_eligible_unfrozen_idle_panes_on_repeated_failures() {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::control::test_state(dir.path()).unwrap();
    let state_cell = RefCell::new(state);

    let activity_strategy = prop_oneof![
        Just(PendingActivity::Idle),
        Just(PendingActivity::Done),
        Just(PendingActivity::Working),
        Just(PendingActivity::Blocked),
    ];
    let strategy = (
        0usize..2,
        0usize..2,
        0i64..=4,
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        activity_strategy,
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    );
    let mut runner = TestRunner::new(proptest_config(160));
    runner
        .run(
            &strategy,
            |(
                profile_idx,
                failure_level,
                failures,
                has_pending_cause,
                pending_level_matches,
                automatic_model,
                activity_choice,
                recently_touched,
                switch_in_flight,
                archive_frozen,
            )| {
                let state = state_cell.borrow();
                reset_shared(&state);
                let _ = seed_agy_screen_state(&state, None, None);

                let activity = match activity_choice {
                    PendingActivity::Idle => Activity::Idle,
                    PendingActivity::Done => Activity::Done,
                    PendingActivity::Working => Activity::Working,
                    PendingActivity::Blocked => Activity::Blocked {
                        reason: BlockedReason::Permission,
                        message: "wait".into(),
                        actions: vec![RecoveryAction::OpenTerminal],
                        quota_exhausted: None,
                    },
                };
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64;
                let touched_ms = if recently_touched {
                    now_ms
                } else {
                    now_ms - KEYPRESS_GUARD_MS - 60_000
                };
                let pending_level = has_pending_cause.then_some(if pending_level_matches {
                    profile_idx
                } else {
                    1 - profile_idx
                });
                let rate_limit_json = serde_json::to_string(&SwitchReason::RateLimit).unwrap();
                let pending_cause = has_pending_cause.then_some(rate_limit_json.as_str());

                {
                    let mut s = state.borrow_mut();
                    let tx = s.store.db.transaction().unwrap();
                    let mut wt: Worktree = store::get(&tx, "worktree", "wt:1").unwrap();
                    if archive_frozen {
                        wt.archive_progress = ArchiveProgress::Running {
                            step: ArchiveStep::StopTerminals,
                        };
                    }
                    store::put(&tx, "worktree", "wt:1", &wt).unwrap();

                    let mut pane: Pane = store::get(&tx, "pane", "pane:1").unwrap();
                    pane.automatic_model = automatic_model;
                    pane.state = PaneState::Known { activity };
                    store::put(&tx, "pane", "pane:1", &pane).unwrap();

                    tx.execute(
                        "UPDATE pane_launches SET profile_index=?,touched_ms=?,pending_level=?,pending_cause=? WHERE pane='pane:1'",
                        params![profile_idx, touched_ms, pending_level, pending_cause],
                    )
                    .unwrap();
                    tx.execute(
                        "INSERT INTO manager_dispatches(pane,request,status,conclusion,failure_level,failures)
                         VALUES('pane:1','req-1','sent','out.md',?,?)",
                        params![failure_level, failures],
                    )
                    .unwrap();
                    if switch_in_flight {
                        tx.execute(
                            "INSERT INTO pane_model_switches(pane,machine,cli,terminal,model,target,level)
                             VALUES('pane:1','machine:m','agy','t1','gemini-4-neon-high','profile:secondary',1)",
                            [],
                        )
                        .unwrap();
                    }
                    tx.commit().unwrap();
                }

                let ready = pending(&state).unwrap();
                let trigger_by_cause = has_pending_cause && pending_level_matches;
                let trigger_by_failures =
                    failure_level == profile_idx && failures >= FAILURE_LIMIT;
                let idle_or_done = matches!(
                    activity_choice,
                    PendingActivity::Idle | PendingActivity::Done
                );
                let expected = (trigger_by_cause || trigger_by_failures)
                    && automatic_model
                    && idle_or_done
                    && !recently_touched
                    && !switch_in_flight
                    && !archive_frozen;

                prop_assert_eq!(ready.contains(&PaneId("pane:1".into())), expected);
                Ok(())
            },
        )
        .unwrap();
}
