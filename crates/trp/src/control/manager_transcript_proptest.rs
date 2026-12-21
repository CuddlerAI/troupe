use super::tests::*;
use super::*;
use proptest::prelude::*;
use proptest::test_runner::{Config as ProptestConfig, TestRunner};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

const COMMANDS: [&str; 2] = ["make check", "cargo test"];
const RESULT_PREFIX: &str = "RESULT:";

fn proptest_config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(cases)
    }
}

fn reset_fixture(store: &mut crate::db::Store, cli: Cli) -> Transcript {
    let tx = store.db.transaction().unwrap();
    crate::db::clear_test_tables(&tx).unwrap();
    let transcript = seed_transcript(&tx, cli);
    tx.commit().unwrap();
    transcript
}

fn completion_event(
    command: &str,
    turn_id: Option<&str>,
    process_id: Option<i64>,
    output: &str,
) -> String {
    let raw = codex_command_event_for(command, process_id, output);
    let Some(turn_id) = turn_id else {
        return raw;
    };
    let mut event: Value = serde_json::from_str(&raw).unwrap();
    event["payload"]["turn_id"] = json!(turn_id);
    event.to_string() + "\n"
}

fn completed_output_with_pid(id: &str, pid: i64, output: &str) -> String {
    codex_item(json!({
        "type":"custom_tool_call_output",
        "call_id":id,
        "output":[
            {"type":"input_text","text":"Script completed\nWall time 1.2 seconds\nOutput:\n"},
            {"type":"input_text","text":json!({
                "chunk_id":"5cfba1",
                "wall_time_seconds":1.0,
                "session_id":pid,
                "original_token_count":14,
                "output":output
            }).to_string()}
        ]
    }))
}

fn unrelated_turn(
    store: &mut crate::db::Store,
    t: &Transcript,
    tag: &str,
    codex_turn_id: Option<&str>,
) {
    let mut lines = Vec::new();
    if let Some(turn_id) = codex_turn_id {
        lines.push(task_started(turn_id));
    }
    lines.extend([
        codex_user(&format!("gap-user-{tag}")),
        codex_exec(&format!("gap-{tag}"), "ls"),
        codex_item(json!({
            "type":"custom_tool_call_output",
            "call_id":format!("gap-{tag}"),
            "output":format!("files-{tag}\n")
        })),
        codex_say(&format!("gap-say-{tag}")),
    ]);
    codex_turn(store, t, &lines);
}

fn assert_no_wrong_owner_attribution(db: &Connection) -> Result<(), TestCaseError> {
    let mut started = BTreeMap::new();
    for (turn, entry) in entries_with_turns(db) {
        if entry["kind"] != "command" {
            continue;
        }
        let step = entry["stepId"].as_str().unwrap().to_owned();
        let identity = (
            turn,
            entry["toolName"].clone(),
            entry["toolKind"].clone(),
            entry["target"].clone(),
            entry["startedAt"].clone(),
        );
        if entry["running"] == true {
            prop_assert_eq!(&entry["head"], "");
            prop_assert!(entry["startedAt"].is_string() && entry["finishedAt"].is_null());
            prop_assert!(started.insert(step, identity).is_none());
            continue;
        }
        prop_assert!(
            entry["interrupted"] != true || entry["failed"] != true,
            "User interruption must set interrupted: true and clear failed: true. Clear rejected after Esc and ignore late Claude rejections for that step: {}",
            entry
        );
        prop_assert!(entry["finishedAt"].is_string());
        prop_assert_eq!(started.get(&step), Some(&identity));
        let Some(head) = entry["head"].as_str() else {
            continue;
        };
        if let Some(rest) = head.strip_prefix(RESULT_PREFIX) {
            let owner = rest.trim_end();
            prop_assert_eq!(
                entry["stepId"].as_str(),
                Some(owner),
                "wrong owner attribution in entry={}",
                entry
            );
        }
    }
    Ok(())
}

#[test]
fn proptest_claude_escape_and_tool_results_resolve_to_one_outcome() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Signal {
        Rejected,
        NotExecuted,
        PartialOutput,
        Error,
    }
    use Signal::*;

    let signal = prop_oneof![
        Just(Rejected),
        Just(NotExecuted),
        Just(PartialOutput),
        Just(Error)
    ];
    let store = RefCell::new(crate::db::Store::open_test_in_memory().unwrap());
    let mut runner = TestRunner::new(proptest_config(48));
    runner.run(&(0usize..=2, signal), |(osc_at, signal)| {
        let mut store = store.borrow_mut();
        let t = reset_fixture(&mut store, Cli::Claude);
        let call = json!({"type":"assistant","uuid":"a","message":{"content":[
            {"type":"tool_use","id":"tool","name":"Bash","input":{"command":"make"}}]}});
        let output = match signal {
            PartialOutput => "partial",
            Error => "Exit code 2",
            _ => "",
        };
        let mut result = json!({"type":"user","uuid":"result","message":{"content":[
            {"type":"tool_result","tool_use_id":"tool","content":output,"is_error":signal != PartialOutput}]}});
        match signal {
            Rejected | NotExecuted => {
                result["toolDenialKind"] = json!("user-rejected");
                result["toolUseResult"] = json!("User rejected tool use");
                if signal == NotExecuted {
                    result["toolDenialBeforeRun"] = json!(true);
                }
            }
            PartialOutput => result["toolUseResult"] = json!({"stdout":output,"interrupted":true}),
            Error => {}
        }
        let marker = json!({"type":"user","uuid":"esc","message":{"content":[
            {"type":"text","text":"[Request interrupted by user for tool use]"}]}});
        for (at, line) in [call, result, marker].into_iter().enumerate() {
            feed(&mut store, &t, &(line.to_string() + "\n"), false);
            if at == osc_at {
                super::tests::interrupt_turn(&mut store.db);
            }
        }
        assert_no_wrong_owner_attribution(&store.db)?;
        let end = last_command_entry(&store.db, "tool");
        prop_assert_eq!(
            end["failed"] == true,
            matches!(signal, NotExecuted | Error),
            "Keep pre-execution rejections and tool errors. Clear only Esc failures: {}",
            end
        );
        prop_assert_eq!(end["interrupted"] == true, matches!(signal, Rejected | PartialOutput));
        prop_assert_eq!(end["notExecuted"] == true, signal == NotExecuted);
        prop_assert_eq!(end["head"].as_str(), Some(output));
        Ok(())
    }).unwrap();
}

#[derive(Clone, Debug)]
struct RunningSpec {
    command_idx: usize,
    row_has_pid: bool,
    gap_before: u8,
    same_turn_as_prev: bool,
    interrupted: bool,
    event_has_pid: bool,
    event_arrives: bool,
    arrive_delay: usize,
    order_key: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ModelRunState {
    ActiveInTools,
    StaleCompetitor,
    Resolved,
    Retired,
}

#[derive(Clone, Debug)]
struct ModelRun {
    step_id: String,
    cell: u32,
    command: &'static str,
    row_pid: Option<i64>,
    turn_index: usize,
    interrupted: bool,
    state: ModelRunState,
}

#[derive(Default)]
struct RunningOracle {
    runs: Vec<ModelRun>,
    dropped_counts: BTreeMap<&'static str, usize>,
    dropped_outputs: Vec<String>,
}

impl RunningOracle {
    fn launch(
        &mut self,
        step_id: String,
        cell: u32,
        command: &'static str,
        row_pid: Option<i64>,
        turn_index: usize,
    ) -> usize {
        for run in &mut self.runs {
            if run.command == command
                && run.state == ModelRunState::ActiveInTools
                && run.interrupted
                && run.row_pid.is_none()
            {
                run.state = ModelRunState::StaleCompetitor;
            }
        }
        let index = self.runs.len();
        self.runs.push(ModelRun {
            step_id,
            cell,
            command,
            row_pid,
            turn_index,
            interrupted: false,
            state: ModelRunState::ActiveInTools,
        });
        index
    }

    fn interrupt_turn(&mut self, turn_index: usize) {
        for run in &mut self.runs {
            if run.state == ModelRunState::ActiveInTools && run.turn_index == turn_index {
                run.interrupted = true;
            }
        }
    }

    fn credit_cohort(&mut self, command: &'static str, cohort: &[usize]) {
        if cohort.is_empty() || cohort.iter().any(|&idx| self.runs[idx].row_pid.is_some()) {
            return;
        }
        let dropped = self.dropped_counts.entry(command).or_insert(0);
        *dropped += 1;
        if *dropped >= cohort.len() {
            for &idx in cohort {
                self.runs[idx].state = ModelRunState::Retired;
            }
            self.dropped_counts.remove(command);
        }
    }

    fn deliver_event(&mut self, owner_idx: usize, event_pid: Option<i64>) {
        let command = self.runs[owner_idx].command;
        let output = format!("{RESULT_PREFIX}{}\n", self.runs[owner_idx].step_id);
        if let Some(pid) = event_pid
            && let Some(matched) = self.runs.iter().position(|run| {
                run.command == command
                    && run.state == ModelRunState::ActiveInTools
                    && run.row_pid == Some(pid)
            })
        {
            assert_eq!(matched, owner_idx);
            self.runs[matched].state = ModelRunState::Resolved;
            return;
        }
        let candidates: Vec<usize> = self
            .runs
            .iter()
            .enumerate()
            .filter_map(|(idx, run)| {
                let unresolved = matches!(
                    run.state,
                    ModelRunState::ActiveInTools | ModelRunState::StaleCompetitor
                );
                let allowed = event_pid.is_none() || run.row_pid.is_none();
                (run.command == command && unresolved && allowed).then_some(idx)
            })
            .collect();
        let has_active = candidates
            .iter()
            .any(|&idx| self.runs[idx].state == ModelRunState::ActiveInTools);
        if !has_active {
            self.dropped_outputs.push(output);
            if !candidates.is_empty() {
                self.credit_cohort(command, &candidates);
            }
            return;
        }
        if candidates.len() == 1 {
            let only = candidates[0];
            assert_eq!(only, owner_idx);
            self.runs[only].state = ModelRunState::Resolved;
            return;
        }
        self.dropped_outputs.push(output);
        self.credit_cohort(command, &candidates);
    }
}

fn running_spec_strategy() -> impl Strategy<Value = RunningSpec> {
    (
        0usize..COMMANDS.len(),
        prop_oneof![2 => Just(false), 1 => Just(true)],
        0u8..=2,
        prop_oneof![3 => Just(false), 1 => Just(true)],
        prop_oneof![3 => Just(false), 1 => Just(true)],
        prop_oneof![3 => Just(true), 1 => Just(false)],
        prop_oneof![4 => Just(true), 1 => Just(false)],
        prop_oneof![3 => Just(usize::MAX), 1 => 0usize..=5],
        any::<u32>(),
    )
        .prop_map(
            |(
                command_idx,
                row_has_pid,
                gap_before,
                same_turn_as_prev,
                interrupted,
                event_has_pid,
                event_arrives,
                arrive_delay,
                order_key,
            )| RunningSpec {
                command_idx,
                row_has_pid,
                gap_before,
                same_turn_as_prev,
                interrupted,
                event_has_pid,
                event_arrives,
                arrive_delay,
                order_key,
            },
        )
}

#[test]
fn proptest_running_cohort_attribution_with_shuffled_late_events() {
    let store = RefCell::new(crate::db::Store::open_test_in_memory().unwrap());
    let strategy = (
        prop::collection::vec(running_spec_strategy(), 2..=6),
        any::<bool>(),
    );
    let mut runner = TestRunner::new(proptest_config(128));
    runner
        .run(&strategy, |(specs, follow_up)| {
            let mut store = store.borrow_mut();
            let t = reset_fixture(&mut store, Cli::Codex);
            let mut oracle = RunningOracle::default();
            let mut scheduled: BTreeMap<usize, Vec<(u32, usize, Option<i64>)>> = BTreeMap::new();
            let mut turn_counter = 0usize;
            let mut gap_counter = 0usize;
            let mut prev_interrupted = true;
            let total = specs.len();

            for (idx, spec) in specs.iter().enumerate() {
                let command = COMMANDS[spec.command_idx];
                let step_id = format!("r{idx}");
                let cell = (idx + 1) as u32;
                let true_pid = 6000 + idx as i64;
                let row_pid = spec.row_has_pid.then_some(true_pid);

                for _ in 0..spec.gap_before {
                    gap_counter += 1;
                    turn_counter += 1;
                    unrelated_turn(&mut store, &t, &format!("p1-{gap_counter}"), None);
                    prev_interrupted = false;
                }

                let reuse_turn =
                    spec.gap_before == 0 && spec.same_turn_as_prev && !prev_interrupted;
                if reuse_turn {
                    feed(
                        &mut store,
                        &t,
                        &[
                            codex_exec(&step_id, command),
                            codex_running_output(&step_id, cell, row_pid),
                        ]
                        .concat(),
                        false,
                    );
                } else {
                    turn_counter += 1;
                    codex_turn(
                        &mut store,
                        &t,
                        &[
                            codex_user(&format!("prompt-{idx}")),
                            codex_exec(&step_id, command),
                            codex_running_output(&step_id, cell, row_pid),
                        ],
                    );
                }

                let run_idx = oracle.launch(step_id.clone(), cell, command, row_pid, turn_counter);

                if spec.interrupted {
                    codex_interrupt(&mut store);
                    oracle.interrupt_turn(turn_counter);
                    prev_interrupted = true;
                } else {
                    feed(&mut store, &t, &codex_say(&format!("bg-{idx}")), false);
                    prev_interrupted = false;
                }

                if spec.event_arrives {
                    let arrive_step = idx.saturating_add(spec.arrive_delay).min(total);
                    let event_pid = spec.event_has_pid.then_some(true_pid);
                    scheduled.entry(arrive_step).or_default().push((
                        spec.order_key,
                        run_idx,
                        event_pid,
                    ));
                }

                if let Some(mut bucket) = scheduled.remove(&idx) {
                    bucket.sort_by_key(|&(key, run_idx, _)| (key, run_idx));
                    for (_, owner_idx, event_pid) in bucket {
                        let owner = &oracle.runs[owner_idx];
                        let line = completion_event(
                            owner.command,
                            None,
                            event_pid,
                            &format!("{RESULT_PREFIX}{}\n", owner.step_id),
                        );
                        feed(&mut store, &t, &line, false);
                        oracle.deliver_event(owner_idx, event_pid);
                    }
                }
            }

            if let Some(mut late) = scheduled.remove(&total) {
                late.sort_by_key(|&(key, run_idx, _)| (key, run_idx));
                for (_, owner_idx, event_pid) in late {
                    let owner = &oracle.runs[owner_idx];
                    let line = completion_event(
                        owner.command,
                        None,
                        event_pid,
                        &format!("{RESULT_PREFIX}{}\n", owner.step_id),
                    );
                    feed(&mut store, &t, &line, false);
                    oracle.deliver_event(owner_idx, event_pid);
                }
            }

            if follow_up {
                gap_counter += 1;
                turn_counter += 1;
                unrelated_turn(&mut store, &t, &format!("p1-tail-{gap_counter}"), None);
                turn_counter += 1;
                let step_id = "follow".to_owned();
                let cell = (total + 1) as u32;
                let follow_pid = 7999;
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        codex_user("follow-prompt"),
                        codex_exec(&step_id, COMMANDS[0]),
                        codex_running_output(&step_id, cell, None),
                        codex_say("follow-bg"),
                    ],
                );
                let run_idx = oracle.launch(step_id.clone(), cell, COMMANDS[0], None, turn_counter);
                let line = completion_event(
                    COMMANDS[0],
                    None,
                    Some(follow_pid),
                    &format!("{RESULT_PREFIX}{step_id}\n"),
                );
                feed(&mut store, &t, &line, false);
                oracle.deliver_event(run_idx, Some(follow_pid));
            }

            assert_no_wrong_owner_attribution(&store.db)?;
            let all_entries = entries(&store.db);

            for dropped in &oracle.dropped_outputs {
                prop_assert!(
                    !all_entries
                        .iter()
                        .any(|entry| entry["head"] == dropped.as_str()),
                    "dropped event output {} overwrote a row; entries={:?}",
                    dropped,
                    all_entries
                );
            }

            for run in &oracle.runs {
                let expected_done = format!("{RESULT_PREFIX}{}\n", run.step_id);
                let step_entries: Vec<&Value> = all_entries
                    .iter()
                    .filter(|entry| entry["kind"] == "command" && entry["stepId"] == run.step_id)
                    .collect();
                let last = *step_entries.last().unwrap();
                if run.state == ModelRunState::Resolved {
                    prop_assert_eq!(
                        last["head"].as_str(),
                        Some(expected_done.as_str()),
                        "resolved run {} expected {}; got {}",
                        run.step_id,
                        expected_done,
                        last
                    );
                    prop_assert_eq!(last.get("interrupted"), None);
                } else {
                    let prefix = format!("Script running with cell ID {}", run.cell);
                    prop_assert!(
                        last["head"]
                            .as_str()
                            .is_some_and(|head| head.starts_with(&prefix)),
                        "unresolved run {} expected prefix {}; got {}",
                        run.step_id,
                        prefix,
                        last
                    );
                    prop_assert!(
                        !step_entries.iter().any(|entry| {
                            entry["head"]
                                .as_str()
                                .is_some_and(|head| head.starts_with(RESULT_PREFIX))
                        }),
                        "unresolved run {} unexpectedly got result entry: {:?}",
                        run.step_id,
                        step_entries
                    );
                    if run.interrupted {
                        prop_assert_eq!(last["interrupted"].as_bool(), Some(true));
                    } else {
                        prop_assert_eq!(last.get("interrupted"), None);
                    }
                }
            }
            Ok(())
        })
        .unwrap();
}

#[derive(Clone, Copy, Debug)]
enum EarlierKind {
    RunningNoPid { interrupted: bool },
    RunningWithPid { interrupted: bool },
    InterruptedForeground,
}

#[derive(Clone, Debug)]
struct EarlierRunSpec {
    kind: EarlierKind,
    gap_before: u8,
    event_has_pid: bool,
    order_key: u32,
}

fn earlier_run_strategy() -> impl Strategy<Value = EarlierRunSpec> {
    let kind = prop_oneof![
        3 => any::<bool>().prop_map(|interrupted| EarlierKind::RunningNoPid { interrupted }),
        1 => any::<bool>().prop_map(|interrupted| EarlierKind::RunningWithPid { interrupted }),
        2 => Just(EarlierKind::InterruptedForeground),
    ];
    (kind, 0u8..=1, any::<bool>(), any::<u32>()).prop_map(
        |(kind, gap_before, event_has_pid, order_key)| EarlierRunSpec {
            kind,
            gap_before,
            event_has_pid,
            order_key,
        },
    )
}

#[test]
fn proptest_running_or_interrupted_rows_with_foreground_retry_attribution() {
    let store = RefCell::new(crate::db::Store::open_test_in_memory().unwrap());
    let last_kind_strategy = prop_oneof![
        2 => any::<bool>().prop_map(|interrupted| EarlierKind::RunningNoPid { interrupted }),
        2 => Just(EarlierKind::InterruptedForeground),
    ];
    let strategy = (
        prop::collection::vec(earlier_run_strategy(), 0..=3),
        last_kind_strategy,
        0u8..=2,
        any::<bool>(),
        any::<bool>(),
        any::<u32>(),
    );
    let mut runner = TestRunner::new(proptest_config(128));
    runner
        .run(
            &strategy,
            |(prefix, last_kind, gap_before_fg, last_event_has_pid, fg_completes, fg_order)| {
                let mut store = store.borrow_mut();
                let t = reset_fixture(&mut store, Cli::Codex);
                let mut earlier = prefix;
                earlier.push(EarlierRunSpec {
                    kind: last_kind,
                    gap_before: 0,
                    event_has_pid: last_event_has_pid,
                    order_key: fg_order ^ 0x5555_5555,
                });

                let mut gap_counter = 0usize;
                for (idx, spec) in earlier.iter().enumerate() {
                    for _ in 0..spec.gap_before {
                        gap_counter += 1;
                        unrelated_turn(&mut store, &t, &format!("p2-{gap_counter}"), None);
                    }
                    let step_id = format!("e{idx}");
                    let cell = (idx + 1) as u32;
                    let pid = 6200 + idx as i64;
                    match spec.kind {
                        EarlierKind::RunningNoPid { interrupted } => {
                            codex_turn(
                                &mut store,
                                &t,
                                &[
                                    codex_user(&format!("e-user-{idx}")),
                                    codex_exec(&step_id, COMMANDS[0]),
                                    codex_running_output(&step_id, cell, None),
                                ],
                            );
                            if interrupted {
                                codex_interrupt(&mut store);
                            } else {
                                feed(&mut store, &t, &codex_say(&format!("e-bg-{idx}")), false);
                            }
                        }
                        EarlierKind::RunningWithPid { interrupted } => {
                            codex_turn(
                                &mut store,
                                &t,
                                &[
                                    codex_user(&format!("e-user-{idx}")),
                                    codex_exec(&step_id, COMMANDS[0]),
                                    codex_running_output(&step_id, cell, Some(pid)),
                                ],
                            );
                            if interrupted {
                                codex_interrupt(&mut store);
                            } else {
                                feed(&mut store, &t, &codex_say(&format!("e-bg-{idx}")), false);
                            }
                        }
                        EarlierKind::InterruptedForeground => {
                            codex_turn(
                                &mut store,
                                &t,
                                &[
                                    codex_user(&format!("e-user-{idx}")),
                                    codex_exec(&step_id, COMMANDS[0]),
                                ],
                            );
                            codex_interrupt(&mut store);
                        }
                    }
                }

                for _ in 0..gap_before_fg {
                    gap_counter += 1;
                    unrelated_turn(&mut store, &t, &format!("p2-fg-{gap_counter}"), None);
                }

                let fg_step = "fg";
                let fg_pid = 7705i64;
                codex_turn(
                    &mut store,
                    &t,
                    &[codex_user("fg-user"), codex_exec(fg_step, COMMANDS[0])],
                );

                if gap_before_fg == 0 {
                    let mut late_events: Vec<(u32, usize, Option<i64>, String)> = Vec::new();
                    let last_idx = earlier.len() - 1;
                    let mut pid_matched_indices = BTreeSet::new();
                    let mut dropped_outputs = Vec::new();

                    for (idx, spec) in earlier.iter().enumerate() {
                        let pid = 6200 + idx as i64;
                        let out = format!("{RESULT_PREFIX}e{idx}\n");
                        match spec.kind {
                            EarlierKind::RunningWithPid { .. } => {
                                late_events.push((spec.order_key, idx, Some(pid), out));
                                pid_matched_indices.insert(idx);
                            }
                            EarlierKind::RunningNoPid { .. } => {
                                let event_pid = spec.event_has_pid.then_some(pid);
                                late_events.push((spec.order_key, idx, event_pid, out.clone()));
                                dropped_outputs.push(out);
                            }
                            EarlierKind::InterruptedForeground if idx == last_idx => {
                                let event_pid = spec.event_has_pid.then_some(pid);
                                late_events.push((spec.order_key, idx, event_pid, out.clone()));
                                dropped_outputs.push(out);
                            }
                            EarlierKind::InterruptedForeground => {}
                        }
                    }

                    late_events.sort_by_key(|(key, idx, _, _)| (*key, *idx));
                    let has_earlier_no_pid_running = earlier
                        .iter()
                        .any(|spec| matches!(spec.kind, EarlierKind::RunningNoPid { .. }));
                    let mut command_entry_after_last = false;
                    let mut fg_awaiting_call_output = false;
                    let last_is_interrupted_fg =
                        matches!(earlier[last_idx].kind, EarlierKind::InterruptedForeground);
                    for (_, idx, event_pid, out) in late_events {
                        if pid_matched_indices.contains(&idx) {
                            command_entry_after_last = true;
                        } else if last_is_interrupted_fg
                            && !has_earlier_no_pid_running
                            && command_entry_after_last
                        {
                            fg_awaiting_call_output = true;
                        }
                        let line = completion_event(COMMANDS[0], None, event_pid, &out);
                        feed(&mut store, &t, &line, false);
                    }

                    if fg_completes {
                        feed(
                            &mut store,
                            &t,
                            &[
                                completed_output_with_pid(fg_step, fg_pid, "FG PARTIAL\n"),
                                completion_event(
                                    COMMANDS[0],
                                    None,
                                    Some(fg_pid),
                                    &format!("{RESULT_PREFIX}{fg_step}\n"),
                                ),
                            ]
                            .concat(),
                            false,
                        );
                    }

                    assert_no_wrong_owner_attribution(&store.db)?;
                    let all_entries = entries(&store.db);

                    for dropped in &dropped_outputs {
                        prop_assert!(
                            !all_entries.iter().any(|entry| entry["head"] == dropped.as_str()),
                            "adjacent late event {} overwrote a row; entries={:?}",
                            dropped,
                            all_entries
                        );
                    }

                    for (idx, spec) in earlier.iter().enumerate() {
                        let step_id = format!("e{idx}");
                        let last = last_command_entry(&store.db, &step_id);
                        if pid_matched_indices.contains(&idx) {
                            let expected = format!("{RESULT_PREFIX}{step_id}\n");
                            prop_assert_eq!(last["head"].as_str(), Some(expected.as_str()));
                        } else {
                            match spec.kind {
                                EarlierKind::RunningNoPid { interrupted } => {
                                    let prefix = format!("Script running with cell ID {}", idx + 1);
                                    prop_assert!(
                                        last["head"]
                                            .as_str()
                                            .is_some_and(|head| head.starts_with(&prefix)),
                                        "earlier {} overwritten: {}",
                                        step_id,
                                        last
                                    );
                                    if interrupted {
                                        prop_assert_eq!(last["interrupted"].as_bool(), Some(true));
                                    }
                                }
                                EarlierKind::InterruptedForeground => {
                                    prop_assert_eq!(last["interrupted"].as_bool(), Some(true));
                                    prop_assert_eq!(last["head"].as_str(), Some(""));
                                }
                                EarlierKind::RunningWithPid { .. } => unreachable!(),
                            }
                        }
                    }

                    let fg_entries: Vec<&Value> = all_entries
                        .iter()
                        .filter(|entry| entry["kind"] == "command" && entry["stepId"] == fg_step && entry["running"] != true)
                        .collect();
                    if fg_completes {
                        let fg_head = fg_entries.last().unwrap()["head"].as_str();
                        if fg_awaiting_call_output {
                            prop_assert!(
                                fg_head.is_some_and(|head| head.contains("FG PARTIAL")),
                                "fg expected its own call output after awaiting_call_output; got {:?}",
                                fg_head
                            );
                        } else {
                            let expected = format!("{RESULT_PREFIX}{fg_step}\n");
                            prop_assert_eq!(fg_head, Some(expected.as_str()));
                        }
                    } else {
                        prop_assert!(
                            fg_entries.is_empty(),
                            "pending adjacent fg should not receive ambiguous late event: {:?}",
                            fg_entries
                        );
                    }
                } else {
                    let mut events: Vec<(u32, usize, i64, String)> = Vec::new();
                    let mut pid_matched_indices = BTreeSet::new();
                    for (idx, spec) in earlier.iter().enumerate() {
                        if matches!(spec.kind, EarlierKind::RunningWithPid { .. }) {
                            let pid = 6200 + idx as i64;
                            events.push((
                                spec.order_key,
                                idx,
                                pid,
                                format!("{RESULT_PREFIX}e{idx}\n"),
                            ));
                            pid_matched_indices.insert(idx);
                        }
                    }
                    events.push((
                        fg_order,
                        earlier.len(),
                        fg_pid,
                        format!("{RESULT_PREFIX}{fg_step}\n"),
                    ));
                    events.sort_by_key(|(key, idx, _, _)| (*key, *idx));

                    for (_, _, pid, out) in events {
                        let line = completion_event(COMMANDS[0], None, Some(pid), &out);
                        feed(&mut store, &t, &line, false);
                    }

                    assert_no_wrong_owner_attribution(&store.db)?;
                    let expected_fg = format!("{RESULT_PREFIX}{fg_step}\n");
                    let fg_last = last_command_entry(&store.db, fg_step);
                    prop_assert_eq!(fg_last["head"].as_str(), Some(expected_fg.as_str()));
                    for (idx, spec) in earlier.iter().enumerate() {
                        let step_id = format!("e{idx}");
                        let last = last_command_entry(&store.db, &step_id);
                        if pid_matched_indices.contains(&idx) {
                            let expected = format!("{RESULT_PREFIX}{step_id}\n");
                            prop_assert_eq!(last["head"].as_str(), Some(expected.as_str()));
                        } else {
                            match spec.kind {
                                EarlierKind::RunningNoPid { interrupted } => {
                                    let prefix = format!("Script running with cell ID {}", idx + 1);
                                    prop_assert!(
                                        last["head"]
                                            .as_str()
                                            .is_some_and(|head| head.starts_with(&prefix))
                                    );
                                    if interrupted {
                                        prop_assert_eq!(last["interrupted"].as_bool(), Some(true));
                                    }
                                }
                                EarlierKind::InterruptedForeground => {
                                    prop_assert_eq!(last["interrupted"].as_bool(), Some(true));
                                    prop_assert_eq!(last["head"].as_str(), Some(""));
                                }
                                EarlierKind::RunningWithPid { .. } => unreachable!(),
                            }
                        }
                    }
                }
                Ok(())
            },
        )
        .unwrap();
}

#[derive(Clone, Debug)]
struct TurnBucketRunSpec {
    bucket_idx: usize,
    row_has_pid: bool,
    gap_before: u8,
    event_has_pid: bool,
    event_arrives: bool,
    order_key: u32,
}

#[derive(Clone, Copy, Debug)]
enum TurnEventMode {
    Numbered,
    Turnless,
}

fn turn_bucket_run_strategy() -> impl Strategy<Value = TurnBucketRunSpec> {
    (
        0usize..3,
        prop_oneof![3 => Just(false), 1 => Just(true)],
        0u8..=1,
        prop_oneof![3 => Just(true), 1 => Just(false)],
        prop_oneof![4 => Just(true), 1 => Just(false)],
        any::<u32>(),
    )
        .prop_map(
            |(bucket_idx, row_has_pid, gap_before, event_has_pid, event_arrives, order_key)| {
                TurnBucketRunSpec {
                    bucket_idx,
                    row_has_pid,
                    gap_before,
                    event_has_pid,
                    event_arrives,
                    order_key,
                }
            },
        )
}

#[test]
fn proptest_codex_turn_id_and_turnless_running_row_attribution() {
    let store = RefCell::new(crate::db::Store::open_test_in_memory().unwrap());
    let strategy = (
        prop::collection::vec(turn_bucket_run_strategy(), 2..=6),
        prop_oneof![Just(TurnEventMode::Numbered), Just(TurnEventMode::Turnless)],
    );
    let mut runner = TestRunner::new(proptest_config(96));
    runner
        .run(&strategy, |(specs, mode)| {
            let mut store = store.borrow_mut();
            let t = reset_fixture(&mut store, Cli::Codex);
            let mut gap_counter = 0usize;

            struct BucketRun {
                step_id: String,
                cell: u32,
                bucket: String,
                row_pid: Option<i64>,
                resolved: bool,
                retired: bool,
            }

            let mut runs = Vec::new();
            let mut arriving = Vec::new();

            for (idx, spec) in specs.iter().enumerate() {
                for _ in 0..spec.gap_before {
                    gap_counter += 1;
                    let gap_turn = format!("G{gap_counter}");
                    unrelated_turn(
                        &mut store,
                        &t,
                        &format!("p3-{gap_counter}"),
                        Some(&gap_turn),
                    );
                }
                let step_id = format!("t{idx}");
                let cell = (idx + 1) as u32;
                let bucket = format!("T{}", spec.bucket_idx);
                let true_pid = 6500 + idx as i64;
                let row_pid = spec.row_has_pid.then_some(true_pid);
                codex_turn(
                    &mut store,
                    &t,
                    &[
                        task_started(&bucket),
                        codex_user(&format!("tb-user-{idx}")),
                        codex_exec(&step_id, COMMANDS[0]),
                        codex_running_output(&step_id, cell, row_pid),
                        codex_say(&format!("tb-bg-{idx}")),
                    ],
                );
                runs.push(BucketRun {
                    step_id: step_id.clone(),
                    cell,
                    bucket: bucket.clone(),
                    row_pid,
                    resolved: false,
                    retired: false,
                });
                if spec.event_arrives {
                    let event_pid = spec.event_has_pid.then_some(true_pid);
                    arriving.push((spec.order_key, idx, event_pid));
                }
            }

            arriving.sort_by_key(|&(key, idx, _)| (key, idx));
            let mut dropped_by_bucket: BTreeMap<String, usize> = BTreeMap::new();
            let mut dropped_outputs = Vec::new();

            for (_, owner_idx, event_pid) in arriving {
                let owner_step = runs[owner_idx].step_id.clone();
                let owner_bucket = runs[owner_idx].bucket.clone();
                let out = format!("{RESULT_PREFIX}{owner_step}\n");
                let turn_header = match mode {
                    TurnEventMode::Numbered => Some(owner_bucket.as_str()),
                    TurnEventMode::Turnless => None,
                };
                let line = completion_event(COMMANDS[0], turn_header, event_pid, &out);
                feed(&mut store, &t, &line, false);

                let target_bucket = match mode {
                    TurnEventMode::Numbered => Some(owner_bucket),
                    TurnEventMode::Turnless => {
                        let mut exact = BTreeSet::new();
                        let mut possible = BTreeSet::new();
                        for run in &runs {
                            if run.resolved || run.retired {
                                continue;
                            }
                            match (event_pid, run.row_pid) {
                                (Some(pid), Some(stored)) if pid == stored => {
                                    exact.insert(run.bucket.clone());
                                }
                                (Some(_), Some(_)) => {}
                                _ => {
                                    possible.insert(run.bucket.clone());
                                }
                            }
                        }
                        let selected = if exact.is_empty() { possible } else { exact };
                        if selected.len() == 1 {
                            selected.into_iter().next()
                        } else {
                            None
                        }
                    }
                };

                let Some(bucket) = target_bucket else {
                    dropped_outputs.push(out);
                    continue;
                };

                if let Some(pid) = event_pid
                    && let Some(matched) = runs.iter().position(|run| {
                        !run.resolved
                            && !run.retired
                            && run.bucket == bucket
                            && run.row_pid == Some(pid)
                    })
                {
                    assert_eq!(matched, owner_idx);
                    runs[matched].resolved = true;
                    continue;
                }

                let cohort: Vec<usize> = runs
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, run)| {
                        let active = !run.resolved && !run.retired && run.bucket == bucket;
                        let allowed = event_pid.is_none() || run.row_pid.is_none();
                        (active && allowed).then_some(idx)
                    })
                    .collect();

                if cohort.len() == 1 {
                    let only = cohort[0];
                    assert_eq!(only, owner_idx);
                    runs[only].resolved = true;
                } else {
                    dropped_outputs.push(out);
                    if !cohort.is_empty() && cohort.iter().all(|&idx| runs[idx].row_pid.is_none()) {
                        let count = dropped_by_bucket.entry(bucket.clone()).or_insert(0);
                        *count += 1;
                        if *count >= cohort.len() {
                            for &idx in &cohort {
                                runs[idx].retired = true;
                            }
                            dropped_by_bucket.remove(&bucket);
                        }
                    }
                }
            }

            assert_no_wrong_owner_attribution(&store.db)?;
            let all_entries = entries(&store.db);

            for dropped in &dropped_outputs {
                prop_assert!(
                    !all_entries
                        .iter()
                        .any(|entry| entry["head"] == dropped.as_str()),
                    "dropped event {} overwrote a row; mode={:?}, entries={:?}",
                    dropped,
                    mode,
                    all_entries
                );
            }

            for run in &runs {
                let last = last_command_entry(&store.db, &run.step_id);
                if run.resolved {
                    let expected = format!("{RESULT_PREFIX}{}\n", run.step_id);
                    prop_assert_eq!(
                        last["head"].as_str(),
                        Some(expected.as_str()),
                        "mode={:?}, run={}",
                        mode,
                        run.step_id
                    );
                } else {
                    let prefix = format!("Script running with cell ID {}", run.cell);
                    prop_assert!(
                        last["head"]
                            .as_str()
                            .is_some_and(|head| head.starts_with(&prefix)),
                        "mode={:?}, unresolved run {} overwritten: {}",
                        mode,
                        run.step_id,
                        last
                    );
                }
            }
            Ok(())
        })
        .unwrap();
}
