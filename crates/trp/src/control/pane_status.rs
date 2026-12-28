use super::*;
use rusqlite::OptionalExtension;
use std::collections::HashSet;
use tokio::time::{Instant, sleep};

const RETRY: Duration = Duration::from_millis(500);

fn blocked(record: &Value) -> Activity {
    let reason = match record["kind"].as_str() {
        Some("permission") => BlockedReason::Permission,
        Some("auth") => BlockedReason::Auth,
        _ if record["state"] == "error" || record["kind"] == "error" => BlockedReason::Error,
        _ => BlockedReason::Question,
    };
    let mut actions = vec![RecoveryAction::OpenTerminal];
    if matches!(reason, BlockedReason::Auth) {
        actions.push(RecoveryAction::NextLevel);
    }
    Activity::Blocked {
        reason,
        message: record["msg"].as_str().unwrap_or("").into(),
        actions,
        quota_exhausted: None,
    }
}

pub(super) struct CodexQuestion {
    pub(super) prompt: String,
    pub(super) title: Option<String>,
    pub(super) options: Vec<String>,
    pub(super) collapsed: bool,
}

fn question_count(text: &str) -> Option<&str> {
    let count = text.split(" · ").next()?.trim();
    let (number, word) = count.split_once(' ')?;
    (!number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
        && matches!(word.to_ascii_lowercase().as_str(), "question" | "questions"))
    .then_some(count)
}

pub(super) fn codex_question_state(screen: &str) -> Option<CodexQuestion> {
    fn option(line: &str) -> Option<&str> {
        let text = line
            .trim()
            .strip_prefix("• ")
            .or_else(|| line.trim().strip_prefix("› "))
            .unwrap_or_else(|| line.trim());
        if let Some((number, option)) = text.split_once(". ")
            && !number.is_empty()
            && number.chars().all(|c| c.is_ascii_digit())
        {
            return (!option.is_empty()).then_some(option);
        }
        text.starts_with('•')
            .then_some(text.trim_start_matches('•').trim())
            .filter(|text| !text.is_empty())
            .or_else(|| (!text.is_empty() && line.trim().starts_with("• ")).then_some(text))
    }

    let lines: Vec<_> = screen.lines().collect();
    if let Some(answer_hint) = lines.iter().rposition(|line| {
        let line = line.to_ascii_lowercase();
        line.contains("shift+") && line.contains("to answer")
    }) {
        let active = lines[..answer_hint]
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, line)| {
                let count = line.trim().strip_prefix("? ").and_then(question_count)?;
                Some((index, count))
            });
        if let Some((active, count)) = active {
            let asked = lines[..active]
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, line)| {
                    let title = line.trim().strip_prefix("? ")?.trim();
                    (!title.is_empty() && !title.eq_ignore_ascii_case("for shortcuts"))
                        .then_some((index, title))
                });
            let (title, options, prompt) = asked
                .map(|(index, title)| {
                    let mut options = Vec::new();
                    let mut cursor = index + 1;
                    while cursor < active {
                        let line = lines[cursor];
                        if line.trim().is_empty() {
                            if !options.is_empty() {
                                break;
                            }
                            cursor += 1;
                            continue;
                        }
                        let Some(option) = option(line) else { break };
                        options.push(option.to_owned());
                        cursor += 1;
                    }
                    let prompt = if options.is_empty() {
                        title.to_owned()
                    } else {
                        format!("{title} ({})", options.join(" · "))
                    };
                    (Some(title.to_owned()), options, prompt)
                })
                .unwrap_or_else(|| (None, Vec::new(), count.to_owned()));
            return Some(CodexQuestion {
                prompt,
                title,
                options,
                collapsed: true,
            });
        }
    }
    let footer = lines
        .iter()
        .rposition(|line| line.to_ascii_lowercase().contains("enter submit"));
    if let Some(footer) = footer {
        let mut cursor = footer;
        while cursor > 0 && lines[cursor - 1].trim().is_empty() {
            cursor -= 1;
        }
        let mut options = Vec::new();
        while cursor > 0 {
            let Some(text) = option(lines[cursor - 1]) else {
                break;
            };
            options.push(text.to_owned());
            cursor -= 1;
        }
        if !options.is_empty() {
            options.reverse();
            if options.len() > 1
                && options
                    .last()
                    .is_some_and(|text| text.eq_ignore_ascii_case("other"))
            {
                options.pop();
            }
            while cursor > 0 && lines[cursor - 1].trim().is_empty() {
                cursor -= 1;
            }
            let prompt = lines.get(cursor.wrapping_sub(1))?.trim();
            let prompt = prompt.strip_prefix("? ").unwrap_or(prompt).trim();
            if !prompt.is_empty() && !prompt.eq_ignore_ascii_case("for shortcuts") {
                return Some(CodexQuestion {
                    prompt: format!("{prompt} ({})", options.join(" · ")),
                    title: Some(prompt.to_owned()),
                    options,
                    collapsed: false,
                });
            }
        }
    }

    None
}

#[derive(Debug, PartialEq, Eq)]
enum Notification {
    Send,
    Suppress,
}

enum StateUpdate {
    Status(Notification),
    Finished,
    CleanRoleExit,
}

impl StateUpdate {
    fn is_finished(&self) -> bool {
        matches!(self, Self::Finished | Self::CleanRoleExit)
    }
}

struct CodexScreenChange {
    activity: Activity,
    notification: Notification,
}

fn is_codex(record: &Value) -> bool {
    record["app"] == "codex" || record["status"]["app"] == "codex"
}

fn known_activity(state: &Value) -> Option<&Value> {
    state
        .get("activity")
        .or_else(|| state.get("lastKnown"))
        .filter(|value| !value.is_null())
}

pub(super) fn auth_blocked(state: &Value) -> bool {
    known_activity(state).is_some_and(|a| a["kind"] == "blocked" && a["reason"] == "auth")
}

pub(super) fn initial_auth(record: &Value) -> bool {
    record["state"] == "live"
        && record["turn"] == 0
        && record["status"]["state"] == "blocked"
        && record["status"]["kind"] == "auth"
}

pub(super) fn board_block_edge(
    tx: &rusqlite::Transaction,
    session: &SessionId,
    actor: &str,
    previous: &Value,
    next: &Value,
) -> Result<()> {
    use troupe_contract::board::{BoardEventKind, BoardFact};

    if next["kind"] != "known" && next["kind"] != "closed" {
        return Ok(());
    }
    let was_blocked = if previous["kind"] == "switching" {
        tx.query_row(
            "SELECT kind='blocked' FROM board_events WHERE session_id=?
             AND kind IN ('blocked','unblocked') AND json_extract(payload_json,'$.from')=?
             ORDER BY rev DESC LIMIT 1",
            params![session.0, actor],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false)
    } else {
        known_activity(previous).is_some_and(|activity| activity["kind"] == "blocked")
    };
    let activity = &next["activity"];
    let blocked = activity["kind"] == "blocked";
    if blocked == was_blocked || !crate::board::writable(tx, session)? {
        return Ok(());
    }
    let (kind, title) = if blocked {
        (BoardEventKind::Blocked, "Waiting for input")
    } else {
        (BoardEventKind::Unblocked, "Block cleared")
    };
    let mut fact = BoardFact::new(kind, title);
    fact.from = Some(actor.to_owned());
    fact.to = Some(actor.to_owned());
    fact.packet = activity["reason"].as_str().map(str::to_owned);
    fact.detail = activity["message"].as_str().map(str::to_owned);
    let sequence = crate::db::latest_from(tx)?;
    crate::board::append(
        tx,
        session,
        &format!("pane-state:{actor}:{sequence}"),
        |_| Ok(fact),
    )?;
    Ok(())
}

fn is_question(activity: &Value) -> bool {
    activity["kind"] == "blocked" && activity["reason"] == "question"
}

fn holds_codex_question(record: &Value, prior: &Value) -> bool {
    is_codex(record) && known_activity(prior).is_some_and(is_question)
}

fn question_blocked(prompt: String) -> Activity {
    Activity::Blocked {
        reason: BlockedReason::Question,
        message: prompt,
        actions: vec![RecoveryAction::OpenTerminal],
        quota_exhausted: None,
    }
}

fn is_ordered_subsequence<A: AsRef<str>, B: AsRef<str>>(subset: &[A], superset: &[B]) -> bool {
    let mut rest = superset;
    for item in subset {
        let item = item.as_ref();
        let Some(pos) = rest.iter().position(|candidate| candidate.as_ref() == item) else {
            return false;
        };
        rest = &rest[pos + 1..];
    }
    true
}

fn compatible_options<A: AsRef<str>, B: AsRef<str>>(previous: &[A], current: &[B]) -> bool {
    previous.is_empty() || is_ordered_subsequence(current, previous)
}

fn same_question(previous: &CodexQuestion, current: &CodexQuestion) -> bool {
    match (&previous.title, &current.title) {
        (Some(old), Some(new)) => {
            old == new && compatible_options(&previous.options, &current.options)
        }
        _ => true,
    }
}

fn has_balanced_options(options: &str) -> bool {
    if options.is_empty() {
        return false;
    }
    let mut depth = 1usize;
    for ch in options.chars() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 1
}

fn stored_options<'a>(message: &'a str, title: &str) -> Option<Vec<&'a str>> {
    if message == title {
        return Some(Vec::new());
    }
    let options = message
        .strip_prefix(title)?
        .strip_prefix(" (")?
        .strip_suffix(')')?;
    has_balanced_options(options).then(|| options.split(" · ").collect())
}

fn matched_stored_options(message: &str, question: &CodexQuestion) -> Option<Vec<String>> {
    let title = question.title.as_deref()?;
    if message == question.prompt {
        return Some(question.options.clone());
    }
    let stored = stored_options(message, title)?;
    compatible_options(&stored, &question.options).then(|| {
        if stored.len() > question.options.len() {
            stored.into_iter().map(str::to_owned).collect()
        } else {
            question.options.clone()
        }
    })
}

fn restore_if_unknown(state: &Value, activity: &Value) -> Option<CodexScreenChange> {
    (state["kind"] != "known").then(|| CodexScreenChange {
        activity: question_blocked(activity["message"].as_str().unwrap_or("").to_owned()),
        notification: Notification::Suppress,
    })
}

fn track_question(
    tracked: &mut Option<CodexQuestion>,
    question: CodexQuestion,
    notification: Notification,
) -> CodexScreenChange {
    let prompt = question.prompt.clone();
    *tracked = Some(question);
    CodexScreenChange {
        activity: question_blocked(prompt),
        notification,
    }
}

fn codex_screen_activity(
    state: &Value,
    tracked: &mut Option<CodexQuestion>,
    question: Option<CodexQuestion>,
) -> Option<CodexScreenChange> {
    let activity = known_activity(state);
    let asking = activity.is_some_and(is_question);
    let Some(mut question) = question else {
        *tracked = None;
        return asking.then_some(CodexScreenChange {
            activity: Activity::Working,
            notification: Notification::Suppress,
        });
    };
    let Some(activity) = activity.filter(|_| asking) else {
        return Some(track_question(tracked, question, Notification::Send));
    };
    if let Some(previous) = tracked.as_mut() {
        if same_question(previous, &question) {
            if previous.title.is_none() && question.title.is_some() {
                return Some(track_question(tracked, question, Notification::Suppress));
            }
            if previous.options.is_empty() && !question.options.is_empty() {
                previous.options = question.options;
            }
            return restore_if_unknown(state, activity);
        }
        return Some(track_question(tracked, question, Notification::Send));
    }
    if question.title.is_none() {
        return restore_if_unknown(state, activity);
    }
    let message = activity["message"].as_str();
    if let Some(options) = message.and_then(|m| matched_stored_options(m, &question)) {
        question.options = options;
        *tracked = Some(question);
        return restore_if_unknown(state, activity);
    }
    let notification = if message.and_then(question_count).is_some() {
        Notification::Suppress
    } else {
        Notification::Send
    };
    Some(track_question(tracked, question, notification))
}

#[cfg(test)]
mod question_tests {
    use super::{
        CodexQuestion, Notification, PaneState, codex_question_state, codex_screen_activity,
        holds_codex_question, known_activity,
    };
    use serde_json::{Value, json};

    fn codex_question(screen: &str) -> Option<String> {
        codex_question_state(screen).map(|question| question.prompt)
    }

    fn known_state(activity: Value) -> Value {
        json!({"kind":"known","activity":activity})
    }

    fn offline_state(last_known: Value) -> Value {
        json!({"kind":"unknown","reason":"offline","lastKnown":last_known,"lastLines":[]})
    }

    struct QuestionReplay {
        state: Value,
        tracked: Option<CodexQuestion>,
        notified: Vec<Value>,
    }

    impl QuestionReplay {
        fn new() -> Self {
            Self {
                state: known_state(json!({"kind":"working"})),
                tracked: None,
                notified: Vec::new(),
            }
        }

        fn step(&mut self, screen: &str) {
            if let Some(next) =
                codex_screen_activity(&self.state, &mut self.tracked, codex_question_state(screen))
            {
                let next_state = json!(PaneState::Known {
                    activity: next.activity,
                });
                if next.notification == Notification::Send && next_state != self.state {
                    self.notified
                        .push(next_state["activity"]["message"].clone());
                }
                self.state = next_state;
            }
        }

        fn run(frames: &[&str]) -> Self {
            let mut replay = Self::new();
            for screen in frames {
                replay.step(screen);
            }
            replay
        }
    }

    macro_rules! frame {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/codex_question/", $name))
        };
    }

    const ASTRA: [&str; 6] = [
        frame!("astra-collapsed.txt"),
        frame!("astra-countdown-20s.txt"),
        frame!("astra-countdown-19s.txt"),
        frame!("astra-countdown-1s.txt"),
        frame!("astra-countdown-ended.txt"),
        frame!("astra-answered.txt"),
    ];
    const SOL: [&str; 6] = [
        frame!("sol-collapsed.txt"),
        frame!("sol-countdown-20s.txt"),
        frame!("sol-countdown-15s.txt"),
        frame!("sol-expanded.txt"),
        frame!("sol-answered.txt"),
        frame!("sol-answered-done.txt"),
    ];

    #[test]
    fn real_codex_countdown_and_expanded_frames_are_the_same_question() {
        for (frames, last) in [(&ASTRA, 4), (&SOL, 3)] {
            for screen in &frames[..=last] {
                let question = codex_question_state(screen).expect(screen);
                assert_eq!(question.title.as_deref(), Some("Which option?"), "{screen}");
            }
        }
        for screen in ASTRA[..5].iter().chain(&SOL[..3]) {
            let question = codex_question_state(screen).unwrap();
            assert!(question.collapsed, "{screen}");
            assert_eq!(question.prompt, "Which option? (A · B)");
        }
        let expanded = codex_question_state(SOL[3]).unwrap();
        assert!(!expanded.collapsed);
        assert_eq!(expanded.prompt, "Which option? (A · B)");
        for screen in [ASTRA[5], SOL[4], SOL[5]] {
            assert!(codex_question_state(screen).is_none(), "{screen}");
        }
    }

    #[test]
    fn real_codex_question_frames_notify_once_and_stay_working_after_answer() {
        for frames in [ASTRA, SOL] {
            let replay = QuestionReplay::run(&frames);
            assert_eq!(replay.notified, [json!("Which option? (A · B)")]);
            assert_eq!(replay.state["activity"]["kind"], "working");
            assert!(replay.tracked.is_none());
        }
        let restarted = known_state(
            json!({"kind":"blocked","reason":"question","message":"Which option? (A · B)"}),
        );
        let mut tracked = codex_question_state(ASTRA[0]);
        let answered =
            codex_screen_activity(&restarted, &mut tracked, codex_question_state(SOL[4])).unwrap();
        assert_eq!(json!(answered.activity), json!({"kind":"working"}));
        assert_eq!(answered.notification, Notification::Suppress);
        assert!(tracked.is_none());

        let mut tracked = None;
        assert!(
            codex_screen_activity(
                &restarted,
                &mut tracked,
                codex_question_state("? 1 question\n  shift+← to answer")
            )
            .is_none()
        );
        assert!(tracked.is_none());
        assert!(
            codex_screen_activity(&restarted, &mut tracked, codex_question_state(SOL[3])).is_none()
        );
        assert_eq!(
            tracked.as_ref().and_then(|q| q.title.as_deref()),
            Some("Which option?")
        );
        assert!(
            codex_screen_activity(
                &restarted,
                &mut tracked,
                codex_question_state("? 1 question · 20s\n  shift+← to answer")
            )
            .is_none()
        );

        let title_only = "? Which option?\n\n? 1 question\n  shift+← to answer";
        let mut tracked = None;
        assert!(
            codex_screen_activity(&restarted, &mut tracked, codex_question_state(title_only))
                .is_none()
        );
        assert_eq!(
            tracked.as_ref().and_then(|q| q.title.as_deref()),
            Some("Which option?")
        );
        let same_title_new_options =
            "? Which option?\n\n  • C\n  • D\n\n? 1 question\n  shift+← to answer";
        let replaced_after_title_only = codex_screen_activity(
            &restarted,
            &mut tracked,
            codex_question_state(same_title_new_options),
        )
        .unwrap();
        assert_eq!(replaced_after_title_only.notification, Notification::Send);
        assert_eq!(
            json!(replaced_after_title_only.activity)["message"],
            "Which option? (C · D)"
        );

        for screen in [
            same_title_new_options,
            "? Which option?\n\n  • C\n  • D\n\n  enter submit   ^] skip",
            "? Which option?\n\n  • A\n  • C\n\n  enter submit   ^] skip",
            "? Which option?\n\n  • B\n  • A\n\n  enter submit   ^] skip",
            "? Which option?\n\n  • A\n  • B\n  • C\n\n  enter submit   ^] skip",
        ] {
            let mut tracked = None;
            let changed =
                codex_screen_activity(&restarted, &mut tracked, codex_question_state(screen))
                    .unwrap();
            assert_eq!(changed.notification, Notification::Send, "{screen}");
        }

        let partial_options = "? Which option?\n\n  • A\n\n  enter submit   ^] skip";
        let mut tracked = None;
        assert!(
            codex_screen_activity(
                &restarted,
                &mut tracked,
                codex_question_state(partial_options)
            )
            .is_none()
        );
        assert_eq!(
            tracked.as_ref().and_then(|q| q.title.as_deref()),
            Some("Which option?")
        );

        let smiley_stored = known_state(
            json!({"kind":"blocked","reason":"question","message":"Which option? (Keep :) · Cancel)"}),
        );
        let smiley_screen =
            "? Which option?\n\n  • Keep :)\n  • Cancel\n\n  enter submit   ^] skip";
        let mut tracked = None;
        assert!(
            codex_screen_activity(
                &smiley_stored,
                &mut tracked,
                codex_question_state(smiley_screen)
            )
            .is_none()
        );

        let deploy_title_only =
            known_state(json!({"kind":"blocked","reason":"question","message":"Deploy (prod)"}));
        for deploy_new in [
            "? Deploy\n\n  • Staging\n  • Dev\n\n  enter submit   ^] skip",
            "? Deploy\n\n  • prod\n  • staging\n\n  enter submit   ^] skip",
        ] {
            let mut tracked = None;
            let deploy_changed = codex_screen_activity(
                &deploy_title_only,
                &mut tracked,
                codex_question_state(deploy_new),
            )
            .unwrap();
            assert_eq!(
                deploy_changed.notification,
                Notification::Send,
                "{deploy_new}"
            );
        }

        let legacy_other = known_state(
            json!({"kind":"blocked","reason":"question","message":"Which option? (A · B · Other)"}),
        );
        let mut tracked = None;
        assert!(
            codex_screen_activity(&legacy_other, &mut tracked, codex_question_state(SOL[3]))
                .is_none()
        );
        assert_eq!(
            tracked.as_ref().and_then(|q| q.title.as_deref()),
            Some("Which option?")
        );

        let prefix_title = "? Which option\n\n? 1 question\n  shift+← to answer";
        let mut tracked = None;
        let prefix =
            codex_screen_activity(&restarted, &mut tracked, codex_question_state(prefix_title))
                .unwrap();
        assert_eq!(prefix.notification, Notification::Send);
        assert_eq!(json!(prefix.activity)["message"], "Which option");

        for malformed in [
            "Which option? (A",
            "Which option? ()",
            "Which option? (A (B)",
        ] {
            let stored =
                known_state(json!({"kind":"blocked","reason":"question","message":malformed}));
            let mut tracked = None;
            let changed =
                codex_screen_activity(&stored, &mut tracked, codex_question_state(title_only))
                    .unwrap();
            assert_eq!(changed.notification, Notification::Send, "{malformed}");
        }

        let parenthetical_stored = known_state(
            json!({"kind":"blocked","reason":"question","message":"Deploy (prod) (Yes · No)"}),
        );
        let different_short_title = "? Deploy\n\n? 1 question\n  shift+← to answer";
        let mut tracked = None;
        let different = codex_screen_activity(
            &parenthetical_stored,
            &mut tracked,
            codex_question_state(different_short_title),
        )
        .unwrap();
        assert_eq!(different.notification, Notification::Send);
        assert_eq!(json!(different.activity)["message"], "Deploy");

        let same_parenthetical_title = "? Deploy (prod)\n\n? 1 question\n  shift+← to answer";
        let mut tracked = None;
        assert!(
            codex_screen_activity(
                &parenthetical_stored,
                &mut tracked,
                codex_question_state(same_parenthetical_title)
            )
            .is_none()
        );
        assert_eq!(
            tracked.as_ref().and_then(|q| q.title.as_deref()),
            Some("Deploy (prod)")
        );

        let nested_option_parens = known_state(
            json!({"kind":"blocked","reason":"question","message":"Which option? (Plan A (recommended) · Plan B)"}),
        );
        let mut tracked = None;
        assert!(
            codex_screen_activity(
                &nested_option_parens,
                &mut tracked,
                codex_question_state(title_only)
            )
            .is_none()
        );

        let restarted_title_only =
            known_state(json!({"kind":"blocked","reason":"question","message":"Which option?"}));
        let mut tracked = None;
        assert!(
            codex_screen_activity(
                &restarted_title_only,
                &mut tracked,
                codex_question_state(SOL[3])
            )
            .is_none()
        );
        assert_eq!(
            tracked.as_ref().and_then(|q| q.title.as_deref()),
            Some("Which option?")
        );

        let restarted_titleless =
            known_state(json!({"kind":"blocked","reason":"question","message":"1 question"}));
        let mut tracked = None;
        let resolved = codex_screen_activity(
            &restarted_titleless,
            &mut tracked,
            codex_question_state(ASTRA[0]),
        )
        .unwrap();
        assert_eq!(resolved.notification, Notification::Suppress);
        assert_eq!(json!(resolved.activity)["message"], "Which option? (A · B)");
        assert_eq!(
            tracked.as_ref().and_then(|q| q.title.as_deref()),
            Some("Which option?")
        );

        let next_screen = "? Next step?\n\n  • C\n  • D\n\n  enter submit   ^] skip";
        let mut tracked = None;
        let next =
            codex_screen_activity(&restarted, &mut tracked, codex_question_state(next_screen))
                .unwrap();
        assert_eq!(next.notification, Notification::Send);
        assert_eq!(json!(next.activity)["message"], "Next step? (C · D)");

        let working = known_state(json!({"kind":"working"}));
        let reentered =
            codex_screen_activity(&working, &mut tracked, codex_question_state(next_screen))
                .unwrap();
        assert_eq!(reentered.notification, Notification::Send);
        assert_eq!(json!(reentered.activity)["message"], "Next step? (C · D)");
    }

    #[test]
    fn offline_codex_question_restores_without_renotifying() {
        let offline = offline_state(
            json!({"kind":"blocked","reason":"question","message":"Which option? (A · B)"}),
        );

        let mut tracked = codex_question_state(ASTRA[0]);
        let restored =
            codex_screen_activity(&offline, &mut tracked, codex_question_state(SOL[3])).unwrap();
        assert_eq!(restored.notification, Notification::Suppress);
        assert_eq!(json!(restored.activity)["reason"], "question");
        assert_eq!(json!(restored.activity)["message"], "Which option? (A · B)");

        let title_only = "? Which option?\n\n? 1 question\n  shift+← to answer";
        let mut tracked = None;
        let restored_title_only =
            codex_screen_activity(&offline, &mut tracked, codex_question_state(title_only))
                .unwrap();
        assert_eq!(restored_title_only.notification, Notification::Suppress);
        assert_eq!(
            json!(restored_title_only.activity)["message"],
            "Which option? (A · B)"
        );
        assert_eq!(
            tracked.as_ref().and_then(|q| q.title.as_deref()),
            Some("Which option?")
        );

        let mut tracked = None;
        let restored_titleless = codex_screen_activity(
            &offline,
            &mut tracked,
            codex_question_state("? 1 question\n  shift+← to answer"),
        )
        .unwrap();
        assert_eq!(restored_titleless.notification, Notification::Suppress);
        assert_eq!(
            json!(restored_titleless.activity)["message"],
            "Which option? (A · B)"
        );
        assert!(tracked.is_none());

        let offline_titleless =
            offline_state(json!({"kind":"blocked","reason":"question","message":"1 question"}));
        let mut tracked = None;
        let resolved = codex_screen_activity(
            &offline_titleless,
            &mut tracked,
            codex_question_state(ASTRA[0]),
        )
        .unwrap();
        assert_eq!(resolved.notification, Notification::Suppress);
        assert_eq!(json!(resolved.activity)["message"], "Which option? (A · B)");

        let mut tracked = codex_question_state(ASTRA[0]);
        let answered =
            codex_screen_activity(&offline, &mut tracked, codex_question_state(SOL[4])).unwrap();
        assert_eq!(json!(answered.activity), json!({"kind":"working"}));
        assert_eq!(answered.notification, Notification::Suppress);
        assert!(tracked.is_none());

        let next_screen = "? Next step?\n\n  • C\n  • D\n\n  enter submit   ^] skip";
        let mut tracked = codex_question_state(ASTRA[0]);
        let next = codex_screen_activity(&offline, &mut tracked, codex_question_state(next_screen))
            .unwrap();
        assert_eq!(next.notification, Notification::Send);
        assert_eq!(json!(next.activity)["message"], "Next step? (C · D)");

        let same_title_new_options =
            "? Which option?\n\n  • C\n  • D\n\n? 1 question\n  shift+← to answer";
        let mut tracked = codex_question_state(ASTRA[0]);
        let same_title_next = codex_screen_activity(
            &offline,
            &mut tracked,
            codex_question_state(same_title_new_options),
        )
        .unwrap();
        assert_eq!(same_title_next.notification, Notification::Send);
        assert_eq!(
            json!(same_title_next.activity)["message"],
            "Which option? (C · D)"
        );

        let stalled = json!({"kind":"unknown","reason":"stalled","lastKnown":{"kind":"working"},"lastLines":[]});
        let mut tracked = None;
        assert!(codex_screen_activity(&stalled, &mut tracked, None).is_none());
    }

    #[test]
    fn holds_codex_question_only_for_codex_question_state() {
        let question = known_state(
            json!({"kind":"blocked","reason":"question","message":"Which option? (A · B)"}),
        );
        let permission =
            known_state(json!({"kind":"blocked","reason":"permission","message":"Allow?"}));
        let working = known_state(json!({"kind":"working"}));
        let offline_question = offline_state(
            json!({"kind":"blocked","reason":"question","message":"Which option? (A · B)"}),
        );
        let offline_working = offline_state(json!({"kind":"working"}));
        let offline_none = offline_state(Value::Null);

        assert!(known_activity(&offline_none).is_none());
        assert!(holds_codex_question(&json!({"app":"codex"}), &question));
        assert!(holds_codex_question(
            &json!({"status":{"app":"codex"}}),
            &question
        ));
        assert!(holds_codex_question(
            &json!({"app":"codex"}),
            &offline_question
        ));
        assert!(!holds_codex_question(
            &json!({"app":"claude-code"}),
            &question
        ));
        assert!(!holds_codex_question(
            &json!({"app":"claude-code"}),
            &offline_question
        ));
        assert!(!holds_codex_question(&json!({"app":"codex"}), &permission));
        assert!(!holds_codex_question(&json!({"app":"codex"}), &working));
        assert!(!holds_codex_question(
            &json!({"app":"codex"}),
            &offline_working
        ));
        assert!(!holds_codex_question(
            &json!({"app":"codex"}),
            &offline_none
        ));
    }

    #[test]
    fn titleless_collapsed_question_updates_prompt_when_title_appears_without_renotifying() {
        let mut replay = QuestionReplay::new();

        replay.step("? 1 question\n  shift+← to answer");
        assert_eq!(replay.state["activity"]["message"], "1 question");
        assert_eq!(replay.notified, [json!("1 question")]);

        replay.step("? 2 questions · 5s\n  shift+← to answer");
        assert_eq!(replay.state["activity"]["message"], "1 question");
        assert_eq!(replay.notified, [json!("1 question")]);

        replay.step(ASTRA[0]);
        assert_eq!(replay.state["activity"]["message"], "Which option? (A · B)");
        assert_eq!(replay.notified, [json!("1 question")]);

        replay.step(ASTRA[1]);
        assert_eq!(replay.state["activity"]["message"], "Which option? (A · B)");
        assert_eq!(replay.notified, [json!("1 question")]);

        replay.step("? 1 question · 20s\n  shift+← to answer");
        assert_eq!(replay.state["activity"]["message"], "Which option? (A · B)");
        assert_eq!(replay.notified, [json!("1 question")]);

        replay.step("? Next step?\n\n  • C\n  • D\n\n  enter submit   ^] skip");
        assert_eq!(replay.state["activity"]["message"], "Next step? (C · D)");
        assert_eq!(
            replay.notified,
            [json!("1 question"), json!("Next step? (C · D)")]
        );
    }

    #[test]
    fn collapsed_title_without_options_matches_same_title_with_options() {
        let title_only = "? Which option?\n\n? 1 question\n  shift+← to answer";
        assert_eq!(codex_question(title_only).as_deref(), Some("Which option?"));
        let mut replay = QuestionReplay::run(&[title_only, ASTRA[0], SOL[3]]);
        assert_eq!(replay.state["activity"]["message"], "Which option?");
        assert_eq!(replay.notified, [json!("Which option?")]);
        replay.step("? Which option?\n\n  • C\n  • D\n\n? 1 question\n  shift+← to answer");
        assert_eq!(replay.state["activity"]["message"], "Which option? (C · D)");
        assert_eq!(
            replay.notified,
            [json!("Which option?"), json!("Which option? (C · D)")]
        );
    }

    #[test]
    fn codex_question_requires_submit_hint_and_options() {
        let screen = "? Which option?\n\n  • A\n  • B\n\n  enter submit   ^] skip";
        assert_eq!(
            codex_question(screen).as_deref(),
            Some("Which option? (A · B)")
        );
        assert_eq!(codex_question("? for shortcuts\n  enter submit"), None);
        assert_eq!(codex_question("? Which option?\n  enter confirm"), None);
        assert_eq!(codex_question("? Which option?\n  • A\n  • B"), None);
        assert_eq!(
            codex_question("? 1 question\n  shift+← to answer").as_deref(),
            Some("1 question")
        );
        assert_eq!(
            codex_question("? 1 question · 20s\n  shift+← to answer").as_deref(),
            Some("1 question")
        );
        let plural = codex_question_state("? 2 questions · 5s\n  shift+← to answer").unwrap();
        assert!(plural.collapsed);
        assert_eq!(plural.title, None);
        assert_eq!(plural.prompt, "2 questions");
        let plural_titled = codex_question_state(
            "? Which option?\n\n  • A\n  • B\n\n? 2 questions · 5s\n  shift+← to answer",
        )
        .unwrap();
        assert!(plural_titled.collapsed);
        assert_eq!(plural_titled.title.as_deref(), Some("Which option?"));
        assert_eq!(plural_titled.prompt, "Which option? (A · B)");
        assert_eq!(
            codex_question("? 1 questionnaire\n  shift+← to answer"),
            None
        );
        assert_eq!(
            codex_question("? two questions · 5s\n  shift+← to answer"),
            None
        );
        assert_eq!(
            codex_question("? for shortcuts\n? 1 question\n  shift+← to answer").as_deref(),
            Some("1 question")
        );
        let queued = "› previous\n\n? Which option?\n\n  • A\n  • B\n\nQueued follow-up inputs\n\n  Which option?\n  › 1. A\n    2. B\n    3. Other\n\n  enter submit   ^] skip";
        assert_eq!(
            codex_question(queued).as_deref(),
            Some("Which option? (A · B)")
        );
        let only_other = "  Which option?\n  › 1. Other\n\n  enter submit   ^] skip";
        assert_eq!(
            codex_question(only_other).as_deref(),
            Some("Which option? (Other)")
        );
        let answered = "? Which option?\n\n  • A\n  • B\n\n• Ran ls\n• trp report done";
        assert_eq!(codex_question(answered), None);
    }
}

fn suspected_quota(line: &str, first: RecoveryAction) -> Activity {
    Activity::Blocked {
        reason: BlockedReason::Error,
        message: super::quota::suspected(line),
        actions: vec![first, RecoveryAction::NextLevel],
        quota_exhausted: Some(QuotaExhausted { resets_at: None }),
    }
}

fn observed_quota_notice(
    message: String,
    resets_at: Option<String>,
    previous: Option<QuotaLimitNotice>,
) -> QuotaLimitNotice {
    let (window, previous_reset) = previous
        .map(|notice| (notice.window, notice.resets_at))
        .unwrap_or_default();
    QuotaLimitNotice {
        message,
        resets_at: resets_at.or(previous_reset),
        window,
    }
}

pub(super) async fn source_activity(id: &PaneId, terminal: &Terminal) -> Result<Activity> {
    let mut peer = Peer::bounded(RPC_TIMEOUT).await?;
    let record = peer
        .call("terminal.get", json!({"terminal": terminal.hc_terminal_id}))
        .await?;
    ensure!(
        record["labels"]["troupe-pane"] == id.0 && record["state"] != "finished",
        "The source terminal is no longer running this Pane"
    );
    observed(&record)
        .or_else(|| (record["status"]["state"] == "done").then_some(Activity::Done))
        .context("The source terminal has no activity status")
}

pub(super) fn blocking_status(record: &Value) -> Option<&Value> {
    let root = &record["status"];
    if root["state"] == "blocked" || root["state"] == "error" {
        return Some(root);
    }
    record["records"]
        .as_object()
        .and_then(|rows| rows.values().find(|row| row["state"] == "blocked"))
}

fn observed(record: &Value) -> Option<Activity> {
    if let Some(status) = blocking_status(record) {
        return Some(blocked(status));
    }
    match record["status"]["state"].as_str()? {
        "working" => Some(Activity::Working),
        "idle" => Some(Activity::Idle),
        _ => None,
    }
}

const SETTLE: Duration = Duration::from_millis(1500);
const IDLE_GRACE: Duration = Duration::from_secs(10);
const STARTUP: Duration = Duration::from_secs(15);
const SAMPLE: Duration = Duration::from_secs(30);
const STALLED: Duration = Duration::from_secs(120);
const OFFLINE: Duration = Duration::from_secs(10);

fn stalled_limit() -> Duration {
    std::env::var("TROUPE_STALLED_SECS")
        .ok()
        .and_then(|seconds| seconds.parse().ok())
        .map(Duration::from_secs)
        .unwrap_or(STALLED)
}

pub(super) fn startup_auth_grace() -> Duration {
    std::env::var("TROUPE_STARTUP_AUTH_GRACE_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(10))
}
const PROBE_AFTER: Duration = Duration::from_secs(6);
const RPC_TIMEOUT: Duration = Duration::from_secs(2);
const LAST_LINES: usize = 20;

pub(super) enum Owner {
    Manager(SessionId),
    Role(PaneId),
}
impl Owner {
    fn id(&self) -> &str {
        match self {
            Self::Manager(id) => &id.0,
            Self::Role(id) => &id.0,
        }
    }
    fn label(&self) -> &'static str {
        match self {
            Self::Manager(_) => "troupe-session",
            Self::Role(_) => "troupe-pane",
        }
    }
    fn resource(&self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Manager(_) => ("session", "managerTerminal", "managerState"),
            Self::Role(_) => ("pane", "terminal", "state"),
        }
    }
}

pub(super) fn record_stop(state: &Shared, id: &str, addr: &str, closing: bool) -> Result<()> {
    record_stop_in(&state.borrow().store.db, id, addr, closing)
}

pub(super) fn record_stop_in(
    db: &rusqlite::Connection,
    id: &str,
    addr: &str,
    closing: bool,
) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO terminal_stops(owner,terminal,requested_ms,closing) VALUES(?,?,?,?)",
        params![id, addr, unix_ms() as i64, closing],
    )?;
    Ok(())
}

pub(super) fn manager(state: &Shared, session: &Session) {
    if let Some(t) = &session.manager_terminal {
        start(
            state,
            Owner::Manager(session.id.clone()),
            t.clone(),
            &session.manager_short_id,
        );
    }
}

pub(super) fn recover(state: &Shared) -> Result<()> {
    for session in store::list::<Session>(&state.borrow().store.db, "session")? {
        manager(state, &session);
    }
    for p in store::list::<Pane>(&state.borrow().store.db, "pane")? {
        if let Some(t) = p.terminal
            && p.role.is_some()
        {
            watch(state, Owner::Role(p.id), t, &p.short_id, true)
        }
    }
    let state = state.clone();
    tokio::task::spawn_local(async move {
        let mut changes = state.borrow().changes.subscribe();
        let mut ci_only = HashSet::new();
        loop {
            let deadline = match summarize(&state, &mut ci_only) {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("Worktree status: {e:#}");
                    Some(RETRY)
                }
            };
            match deadline {
                Some(delay) => {
                    let _ = tokio::time::timeout(delay, changes.changed()).await;
                }
                None => {
                    if changes.changed().await.is_err() {
                        return;
                    }
                }
            }
        }
    });
    Ok(())
}

enum StartupAuth {
    Initial,
    Pending(Instant),
    Confirmed,
    Settled,
}

impl StartupAuth {
    fn cancel_pending(&mut self) {
        if matches!(self, Self::Pending(_)) {
            *self = Self::Initial;
        }
    }

    fn due_at(&self, now: Instant) -> bool {
        matches!(self, Self::Pending(deadline) if now >= *deadline)
    }
}

struct Watch {
    owner: Owner,
    terminal: Terminal,
    short: String,
    root: String,
    startup_auth: StartupAuth,
    done_since: Option<Instant>,
    last_change: Instant,
    last_sample: Option<Instant>,
    screen: Option<String>,
    question: Option<CodexQuestion>,
    hook: i64,
    stalled: bool,
    recovering: bool,
    quota: Option<String>,
    quota_checked: bool,
}

pub(super) fn start(state: &Shared, owner: Owner, terminal: Terminal, short: &ShortId) {
    watch(state, owner, terminal, short, false);
}

fn watch(state: &Shared, owner: Owner, terminal: Terminal, short: &ShortId, recovering: bool) {
    let state = state.clone();
    let short = short.0.clone();
    tokio::task::spawn_local(async move {
        let key = (owner.id().to_owned(), terminal.hc_terminal_id.clone());
        if !state.borrow_mut().status_watches.insert(key.clone()) {
            return;
        }
        let mut watch = Watch {
            owner,
            terminal,
            short,
            root: String::new(),
            startup_auth: StartupAuth::Initial,
            done_since: None,
            last_change: Instant::now(),
            last_sample: None,
            screen: None,
            question: None,
            hook: 0,
            stalled: false,
            recovering,
            quota: None,
            quota_checked: false,
        };
        let mut last = Instant::now();
        while let Some(current) = watch.current(&state).ok().flatten() {
            match watch.listen(&state, &mut last, &current).await {
                Ok(()) => break,
                Err(_) => {
                    watch.startup_auth.cancel_pending();
                    if watch.missing_online(&state).await.unwrap_or(false)
                        && watch.current(&state).ok().flatten().is_some()
                    {
                        if let Err(e) = watch.stopped(&state, true) {
                            eprintln!("Checking exited terminal: {e}");
                        }
                        break;
                    }
                    let registered = state
                        .borrow()
                        .store
                        .hc_machine(&watch.terminal.machine_id.0);
                    if registered
                        .is_ok_and(|machine| watch.offline(&state, machine.is_some(), last))
                    {
                        let _ = watch.unknown(&state, UnknownReason::Offline, vec![]);
                    }
                    sleep(RETRY).await;
                }
            }
        }
        state.borrow_mut().status_watches.remove(&key);
    });
}
impl Watch {
    async fn missing_online(&self, state: &Shared) -> Result<bool> {
        let core = identity(&state.borrow(), &self.terminal.machine_id)?;
        let mut peer = Peer::bounded(RPC_TIMEOUT).await?;
        let on = route(&mut peer, &core).await?;
        peer.get("trp.health", on.as_deref()).await?;
        let addr = &self.terminal.hc_terminal_id;
        let label = self.owner.label();
        match peer.call("terminal.get", json!({"terminal":addr})).await {
            Ok(row) => Ok(row["labels"][label] != self.owner.id()),
            Err(e) => Ok(crate::hc::kind(&e) == Some("not_found")),
        }
    }

    fn stopped(&self, state: &Shared, missing: bool) -> Result<()> {
        if self.current(state)?.is_none() {
            return Ok(());
        }
        let message = if matches!(self.owner, Owner::Manager(_)) {
            "Manager stopped"
        } else if missing {
            "Terminal exited"
        } else {
            "User stopped terminal"
        };
        let next = PaneState::Known {
            activity: Activity::Blocked {
                reason: BlockedReason::Error,
                message: message.into(),
                actions: vec![RecoveryAction::Resume],
                quota_exhausted: None,
            },
        };
        if let Owner::Role(id) = &self.owner
            && panes::finish_interrupted_close(state, id, &self.terminal)?
        {
            return Ok(());
        }
        if missing
            && let Owner::Role(id) = &self.owner
            && launch::failure::cleanup_pending(&state.borrow().store.db, &id.0)?
        {
            return Ok(());
        }
        self.apply(state, next, StateUpdate::Finished)?;
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        match &self.owner {
            Owner::Role(id) => {
                let update = format!(
                    "UPDATE pane_launches SET delivery=?1,launch_generation=launch_generation+1 WHERE pane=?2 AND delivery IN {}",
                    launch::Delivery::sql_in(launch::Delivery::is_active_launch)
                );
                tx.execute(&update, params![launch::Delivery::Failed, id.0])?;
                if missing {
                    let mut pane: Pane = store::get(&tx, "pane", &id.0)?;
                    pane.terminal = None;
                    store::put(&tx, "pane", &id.0, &pane)?;
                }
            }
            Owner::Manager(id) => {
                let mut session: Session = store::get(&tx, "session", &id.0)?;
                manager_transcript::stop_conversation(&tx, &mut session)?;
                store::put(&tx, "session", &id.0, &session)?;
            }
        }
        tx.commit()?;
        publish(&s)
    }

    fn offline(&self, state: &Shared, registered: bool, last_terminal_contact: Instant) -> bool {
        let machine_contact = state
            .borrow()
            .last_machine_success
            .get(&self.terminal.machine_id.0)
            .copied();
        disconnected(registered, machine_contact, last_terminal_contact)
    }
    fn current(&self, state: &Shared) -> Result<Option<Value>> {
        if state.borrow().rewinds.contains(&self.short) {
            return Ok(None);
        }
        let (resource, t, _) = self.owner.resource();
        let raw = state
            .borrow()
            .store
            .db
            .query_row(
                "SELECT value FROM runtime_entities WHERE kind=? AND id=?",
                params![resource, self.owner.id()],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        let Some(raw) = raw else { return Ok(None) };
        let row: Value = serde_json::from_str(&raw)?;
        Ok((row[t]["hcTerminalId"] == self.terminal.hc_terminal_id
            && row[t]["machineId"] == self.terminal.machine_id.0)
            .then_some(row))
    }

    async fn listen(&mut self, state: &Shared, last: &mut Instant, current: &Value) -> Result<()> {
        let addr = &self.terminal.hc_terminal_id;
        let mut events = Peer::bounded(RPC_TIMEOUT).await?;
        let registered = state
            .borrow()
            .store
            .hc_machine(&self.terminal.machine_id.0)?
            .is_some();
        let core = identity(&state.borrow(), &self.terminal.machine_id)?;
        let on = if registered {
            None
        } else {
            route(&mut events, &core).await?
        };
        if !registered {
            events.get("trp.health", on.as_deref()).await?;
            *last = Instant::now();
        }
        let mut probed = Instant::now();
        let snapshot = events
            .call("events.subscribe", json!({"terminal":addr}))
            .await?;
        let mut record = snapshot["terminals"]
            .as_array()
            .and_then(|v| v.first())
            .cloned()
            .context("Terminal offline")?;
        let (_, _, field) = self.owner.resource();
        let label = self.owner.label();
        ensure!(
            record["labels"][label] == self.owner.id(),
            "Terminal identity changed"
        );
        if self.current(state)?.is_none() {
            return Ok(());
        }
        if self.recovering
            && let Owner::Role(id) = &self.owner
        {
            self.recovering = false;
            let delivery: Option<launch::Delivery> = state
                .borrow()
                .store
                .db
                .query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [&id.0],
                    |r| r.get(0),
                )
                .optional()?;
            match delivery {
                Some(launch::Delivery::Sent | launch::Delivery::Sending) => {
                    let update = format!(
                        "UPDATE pane_launches SET delivery=?1 WHERE pane=?2 AND delivery IN {}",
                        launch::Delivery::sql_in(launch::Delivery::completes_on_watch_recovery)
                    );
                    state
                        .borrow()
                        .store
                        .db
                        .execute(&update, params![launch::Delivery::Complete, id.0])?;
                }
                Some(launch::Delivery::Pending)
                    if record["reason"] != "killed"
                        && (record["state"] != "finished"
                            || record["reported"] != true
                            || record["exit_code"] == 0) =>
                {
                    launch::spawn(state, id.clone())
                }
                Some(
                    launch::Delivery::Pending
                    | launch::Delivery::Checking
                    | launch::Delivery::CheckingScreen
                    | launch::Delivery::Stopping
                    | launch::Delivery::Failed
                    | launch::Delivery::Complete,
                )
                | None => {}
            }
        }
        let created = record["created_ms"].as_u64().unwrap_or_default();
        let initial = current[field]["activity"]["kind"].as_str();
        let terminal = serde_json::to_string(&self.terminal)?;
        let mut turn = record["turn"].as_u64();
        if record["status"]["state"] == "done" {
            let was_busy = self.root.is_empty() && matches!(initial, Some("working" | "blocked"));
            let new_turn = if let (Owner::Role(pane), Some(turn)) = (&self.owner, turn) {
                state.borrow().store.db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pane_launches WHERE pane=? AND observed_terminal=? AND observed_turn<?)",
                    params![pane.0, terminal, turn], |row| row.get::<_, bool>(0),
                )?
            } else {
                false
            };
            if was_busy || new_turn {
                self.done_since = Some(Instant::now());
            }
        }
        let mut tick = tokio::time::interval(RETRY);
        let stalled_after = stalled_limit();
        let mut startup_sampled = false;
        let mut previous_offline = false;
        let model_terminal = self.terminal.hc_terminal_id.clone();
        let mut confirmation = Box::pin(hot_switch::wait_for_agy_confirmation(&model_terminal));
        let mut check_model = true;
        let mut fresh = true;
        loop {
            let Some(current) = self.current(state)? else {
                return Ok(());
            };
            let now = Instant::now();
            if fresh && record["state"] == "finished" {
                let abnormal = record["exit_code"].as_i64().is_some_and(|code| code != 0)
                    || record["signal"].as_i64().is_some();
                let quota = if abnormal {
                    self.quota_line().await
                } else {
                    None
                };
                self.exit(state, &record, quota)?;
                return Ok(());
            }
            if !registered && last.elapsed() >= PROBE_AFTER && probed.elapsed() >= RPC_TIMEOUT {
                probed = now;
                let probe = async {
                    let mut peer = Peer::bounded(RPC_TIMEOUT).await?;
                    peer.get("trp.health", on.as_deref()).await
                };
                if probe.await.is_ok() {
                    *last = Instant::now();
                }
            }
            let offline = self.offline(state, registered, *last);
            if previous_offline && !offline {
                anyhow::bail!("refresh Terminal after reconnect");
            }
            let watch_model = !offline
                && current["currentCliSession"]["cli"] == "agy"
                && current["state"]["kind"] == "known";
            if watch_model
                && (check_model || fresh && record["status"]["state"].as_str() != Some(&self.root))
                && let Owner::Role(id) = &self.owner
                && let Ok(screen) = self
                    .read_screen_with_history(hot_switch::AGY_SCREEN_HISTORY_LINES)
                    .await
            {
                hot_switch::observe_agy_screen(state, id, &self.terminal, &screen)?;
                check_model = false;
            }
            if offline
                || matches!(
                    current[field]["kind"].as_str(),
                    Some("switching" | "closed")
                )
            {
                self.startup_auth.cancel_pending();
            }
            if offline {
                if !previous_offline {
                    self.unknown(state, UnknownReason::Offline, vec![])?;
                }
            } else if fresh || self.startup_auth.due_at(now) {
                self.check_quota(&record).await;
                let Some(current) = self.current(state)? else {
                    return Ok(());
                };
                self.signal(state, &record, &current)?;
                if !matches!(self.startup_auth, StartupAuth::Pending(_))
                    && let (Owner::Role(pane), Some(turn)) = (&self.owner, turn.take())
                {
                    let settled = self.done_since.is_none()
                        && matches!(self.root.as_str(), "idle" | "done")
                        && !(self.root == "idle" && auth_blocked(&current[field]))
                        && !matches!(observed(&record), Some(Activity::Blocked { .. }));
                    launch::observe_turn(
                        &state.borrow().store.db,
                        &pane.0,
                        &terminal,
                        turn,
                        settled,
                    )?;
                }
            }
            previous_offline = offline;
            if !offline {
                if self.done_since.is_some_and(|s| s.elapsed() >= SETTLE)
                    && !matches!(observed(&record), Some(Activity::Blocked { .. }))
                    && !super::quota::held(&current[self.owner.resource().2]["activity"])
                {
                    self.done_since = None;
                    self.known(state, Activity::Done)?;
                }
                if !startup_sampled
                    && record["reported"] != true
                    && unix_ms().saturating_sub(created) >= STARTUP.as_millis() as u64
                {
                    let screen = self.read_screen().await?;
                    self.unknown_or_quota(state, UnknownReason::Startup, &screen)?;
                    startup_sampled = true;
                }
                if self.root == "working" && matches!(observed(&record), Some(Activity::Working)) {
                    let (seq, data): (i64,Option<String>)=state.borrow().store.db.query_row(
                        "SELECT coalesce(max(seq),0),data FROM doc_reports WHERE short=? AND kind='hook'",[&self.short],|r|Ok((r.get(0)?,r.get(1)?)))?;
                    if seq != self.hook {
                        self.hook = seq;
                        self.last_change = now;
                        if self.stalled {
                            self.stalled = false;
                            self.known(state, Activity::Working)?;
                        }
                        if let Some(raw) = data {
                            let body: Value = serde_json::from_str(&raw)?;
                            if matches!(
                                body["hook_event_name"]
                                    .as_str()
                                    .or(body["hookEventName"].as_str()),
                                Some("Stop" | "PermissionRequest" | "Interrupt")
                            ) {
                                eprintln!(
                                    "signal.disagreement owner={} hookSeq={seq} osc=working",
                                    self.owner.id()
                                );
                            }
                        }
                    }
                    let codex = is_codex(&record);
                    let sample_interval = if self.stalled || codex {
                        RETRY
                    } else {
                        SAMPLE.min(stalled_after)
                    };
                    if self
                        .last_sample
                        .is_none_or(|s| s.elapsed() >= sample_interval)
                    {
                        let screen = self.read_screen().await?;
                        let question = codex.then(|| codex_question_state(&screen)).flatten();
                        let has_question = question.is_some();
                        if codex {
                            let field = self.owner.resource().2;
                            let current_state = self
                                .current(state)?
                                .map(|row| row[field].clone())
                                .unwrap_or_default();
                            if let Some(next) =
                                codex_screen_activity(&current_state, &mut self.question, question)
                            {
                                self.apply(
                                    state,
                                    PaneState::Known {
                                        activity: next.activity,
                                    },
                                    StateUpdate::Status(next.notification),
                                )?;
                            }
                        }
                        if self.screen.as_ref().is_none_or(|old| old != &screen) {
                            self.last_change = now;
                            if self.stalled {
                                self.stalled = false;
                                self.known(state, Activity::Working)?;
                            }
                        } else if !has_question
                            && !self.stalled
                            && self.last_change.elapsed() >= stalled_after
                        {
                            self.stalled = true;
                            self.unknown_or_quota(state, UnknownReason::Stalled, &screen)?;
                        }
                        self.screen = Some(screen);
                        self.last_sample = Some(now);
                    }
                }
            }
            fresh = false;
            tokio::select! {
                _=tick.tick()=>{},
                matched=&mut confirmation, if watch_model && !matches!(record["status"]["state"].as_str(), Some("blocked" | "error")) =>{
                    confirmation.set(hot_switch::wait_for_agy_confirmation(&model_terminal));
                    check_model = matched;
                }
                ev=events.next_event()=> {
                    let ev=ev?;
                    let p=&ev["params"];
                    match (ev["method"].as_str(),p["type"].as_str()) {
                        (Some("event"), Some("status"))=>{
                            if let Some(app) = p["data"].get("app") {
                                record["app"] = app.clone();
                            }
                            record["records"]=p["data"]["records"].clone();
                            record["status"]=p["data"]["status"].clone();
                            record["reported"]=p["data"]["reported"].clone();
                            fresh=true;
                        }
                        (Some("event"),Some("turn"))=>{
                            record["turn"]=p["data"]["turn"].clone();
                            turn=p["data"]["turn"].as_u64();
                            fresh=true;
                        }
                        (Some("event"),Some("finished"))=>{
                            let reported = record["reported"] == true || p["data"]["reported"] == true;
                            let created_ms = record["created_ms"].take();
                            record=p["data"].clone();
                            if record["created_ms"].is_null() {
                                record["created_ms"] = created_ms;
                            }
                            record["reported"]=json!(reported);
                            record["state"]=json!("finished");
                            fresh=true;
                        }
                        (Some("event"),Some("lost"|"removed"))=>anyhow::bail!("Terminal no longer available"),
                        (Some("missed"),_)=>anyhow::bail!("missed Terminal event"),
                        _=>{}
                    }
                    if matches!(p["type"].as_str(), Some("status"|"finished"|"output")) {
                        *last=Instant::now();
                        if registered {state.borrow_mut().last_machine_success.insert(self.terminal.machine_id.0.clone(),*last);}
                    }
                }
            }
        }
    }

    async fn read_screen(&self) -> Result<String> {
        self.read_screen_with_history(0).await
    }
    async fn read_screen_with_history(&self, lines: usize) -> Result<String> {
        let mut peer = Peer::bounded(RPC_TIMEOUT).await?;
        let screen = peer
            .call(
                "terminal.read",
                json!({"terminal":self.terminal.hc_terminal_id,"source":"screen","lines":lines}),
            )
            .await?;
        Ok(screen["text"]
            .as_str()
            .context("missing screen")?
            .trim_end_matches('\n')
            .to_owned())
    }
}

pub(super) fn agy_app(record: &Value) -> bool {
    record["app"] == "antigravity" || record["status"]["app"] == "antigravity"
}

impl Owner {
    pub(super) fn is_agy(&self, state: &State, record: &Value, current: &Value) -> Result<bool> {
        if agy_app(record) {
            return Ok(true);
        }
        let db = &state.store.db;
        match self {
            Owner::Role(id) => {
                let pane: Pane = serde_json::from_value(current.clone())?;
                if let Some(cli) = hot_switch::pane_cli(db, &id.0, &pane) {
                    return Ok(cli == Cli::Agy);
                }
            }
            Owner::Manager(id) => {
                if let Some(agy) = db
                    .query_row(
                        "SELECT cli='agy' FROM manager_clis WHERE session=?",
                        [&id.0],
                        |r| r.get(0),
                    )
                    .optional()?
                {
                    return Ok(agy);
                }
            }
        }
        if let Some(cli) = current["currentCliSession"]["cli"].as_str() {
            return Ok(cli == "agy");
        }
        if let Some(profile) = current["currentProfileId"]
            .as_str()
            .and_then(|id| state.accepted.profile(id).ok())
        {
            return Ok(profile.config.cli == Cli::Agy);
        }
        Ok(current["cliSessions"]
            .as_array()
            .and_then(|sessions| sessions.last())
            .is_some_and(|cli| cli["cli"] == "agy"))
    }
}

impl Watch {
    fn defer_startup_auth(
        &mut self,
        state: &Shared,
        current: &Value,
        record: &Value,
        activity: Option<&Activity>,
        now: Instant,
    ) -> Result<bool> {
        let Some(Activity::Blocked {
            reason: BlockedReason::Auth,
            ..
        }) = activity
        else {
            if record["reported"] == true {
                self.startup_auth = StartupAuth::Settled;
            } else {
                self.startup_auth.cancel_pending();
            }
            return Ok(false);
        };
        let prior = &current[self.owner.resource().2];
        if matches!(prior["kind"].as_str(), Some("switching" | "closed")) {
            self.startup_auth.cancel_pending();
            return Ok(true);
        }
        if matches!(
            self.startup_auth,
            StartupAuth::Settled | StartupAuth::Confirmed
        ) || (matches!(self.owner, Owner::Manager(_)) && !initial_auth(record))
            || auth_blocked(prior)
            || (matches!(self.startup_auth, StartupAuth::Initial)
                && !self.owner.is_agy(&state.borrow(), record, current)?)
        {
            self.startup_auth = StartupAuth::Settled;
            return Ok(false);
        }
        if self.stop_requested(&state.borrow())? {
            self.startup_auth.cancel_pending();
            return Ok(true);
        }
        if matches!(self.startup_auth, StartupAuth::Initial) {
            self.startup_auth = StartupAuth::Pending(now + startup_auth_grace());
        }
        if self.startup_auth.due_at(now) {
            self.startup_auth = StartupAuth::Confirmed;
            return Ok(false);
        }
        Ok(true)
    }

    fn signal(&mut self, state: &Shared, record: &Value, current: &Value) -> Result<()> {
        self.signal_at(state, record, current, Instant::now())
    }

    fn signal_at(
        &mut self,
        state: &Shared,
        record: &Value,
        current: &Value,
        now: Instant,
    ) -> Result<()> {
        let root = record["status"]["state"].as_str().unwrap_or("");
        let was_busy = matches!(self.root.as_str(), "working" | "blocked");
        let (_, _, field) = self.owner.resource();
        let prior = &current[field];
        let activity = observed(record);
        if self.defer_startup_auth(state, current, record, activity.as_ref(), now)? {
            return Ok(());
        }
        let completed = known_activity(prior).is_some_and(|activity| activity["kind"] == "done");
        if root != self.root {
            match root {
                "done" if was_busy => self.done_since = Some(now),
                "working" | "blocked" | "error" => self.done_since = None,
                _ => {}
            }
            self.last_change = now;
            self.last_sample = None;
            self.screen = None;
            self.question = None;
            self.stalled = false;
            self.root = root.to_owned();
        }
        let next = match activity {
            Some(blocked @ Activity::Blocked { .. }) => self.quota_blocked(blocked),
            _ if self.done_since.is_some() => Activity::Working,
            Some(Activity::Working) if self.stalled || holds_codex_question(record, prior) => {
                return Ok(());
            }
            Some(Activity::Working) => Activity::Working,
            _ if completed && !was_busy => Activity::Done,
            Some(Activity::Idle) => Activity::Idle,
            None if root == "done" => Activity::Idle,
            _ => return Ok(()),
        };
        if super::quota::held(&prior["activity"])
            && root != "working"
            && !matches!(next, Activity::Blocked { .. })
        {
            return Ok(());
        }
        self.known(state, next)?;
        if matches!(self.startup_auth, StartupAuth::Confirmed) {
            self.startup_auth = StartupAuth::Settled;
        }
        Ok(())
    }
    async fn check_quota(&mut self, record: &Value) {
        let root = &record["status"];
        let failed =
            root["state"] == "error" || (root["state"] == "blocked" && root["kind"] == "error");
        if !failed {
            self.quota = None;
            self.quota_checked = false;
            return;
        }
        if self.quota_checked {
            return;
        }
        self.quota_checked = true;
        self.quota = self.quota_line().await;
    }
    async fn quota_line(&self) -> Option<String> {
        self.read_screen()
            .await
            .ok()
            .as_deref()
            .and_then(super::quota::screen_line)
    }
    fn quota_blocked(&self, activity: Activity) -> Activity {
        match (&self.quota, activity) {
            (
                Some(line),
                Activity::Blocked {
                    reason: BlockedReason::Error,
                    ..
                },
            ) => suspected_quota(line, RecoveryAction::OpenTerminal),
            (_, activity) => activity,
        }
    }
    fn unknown_or_quota(&self, state: &Shared, reason: UnknownReason, screen: &str) -> Result<()> {
        if let Some(line) = super::quota::screen_line(screen) {
            return self.known(state, suspected_quota(&line, RecoveryAction::OpenTerminal));
        }
        self.unknown(state, reason, tail(screen))
    }
    fn stop_requested(&self, state: &State) -> Result<bool> {
        Ok(state.store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM terminal_stops WHERE owner=? AND terminal=?)",
            params![self.owner.id(), self.terminal.hc_terminal_id],
            |r| r.get(0),
        )?)
    }

    fn exit(&self, state: &Shared, record: &Value, quota: Option<String>) -> Result<()> {
        if self.current(state)?.is_none() {
            return Ok(());
        }
        let s = state.borrow();
        if self.stop_requested(&s)? {
            drop(s);
            if let Owner::Role(id) = &self.owner {
                panes::finish_interrupted_close(state, id, &self.terminal)?;
            }
            return Ok(());
        }
        let killed = record["reason"] == "killed" && record["exit_code"].is_null();
        if let Owner::Role(id) = &self.owner {
            if handoff::asking(&s.store.db, &id.0)? {
                return Ok(());
            }
            let delivery: Option<launch::Delivery> = s
                .store
                .db
                .query_row(
                    "SELECT delivery FROM pane_launches WHERE pane=?",
                    [&id.0],
                    |row| row.get(0),
                )
                .optional()?;
            let clean_exit = record["exit_code"] == 0;
            let ignore_exit = match delivery {
                Some(
                    launch::Delivery::Stopping
                    | launch::Delivery::Failed
                    | launch::Delivery::CheckingScreen,
                ) => true,
                Some(launch::Delivery::Pending) => {
                    !killed
                        && (clean_exit || record["reported"] != true)
                        && !launch::ran_past_startup(record).unwrap_or(false)
                }
                Some(launch::Delivery::Sending) => clean_exit,
                Some(
                    launch::Delivery::Sent
                    | launch::Delivery::Checking
                    | launch::Delivery::Complete,
                )
                | None => false,
            };
            if ignore_exit {
                return Ok(());
            }
        }
        if killed {
            drop(s);
            return self.stopped(state, false);
        }
        if let Owner::Role(id) = &self.owner
            && (record["exit_code"].as_i64().is_some_and(|code| code != 0)
                || record["signal"].as_i64().is_some())
        {
            let message = match (record["exit_code"].as_i64(), record["signal"].as_i64()) {
                (_, Some(signal)) => format!("CLI terminated by signal {signal}"),
                (Some(code), _) => format!("CLI exited (code {code})"),
                _ => "CLI process exited".into(),
            };
            drop(s);
            if let Some(line) = quota {
                return self.apply(
                    state,
                    PaneState::Known {
                        activity: suspected_quota(&line, RecoveryAction::Resume),
                    },
                    StateUpdate::Finished,
                );
            }
            return launch::crash(state, id, message);
        }
        drop(s);
        if let Owner::Manager(id) = &self.owner
            && (record["killed"] == true
                || record["signal"].as_i64().is_some()
                || record["exit_code"].as_i64().is_some_and(|code| code != 0))
        {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            let mut session: Session = store::get(&tx, "session", &id.0)?;
            manager_transcript::stop_conversation(&tx, &mut session)?;
            let advance =
                quota.is_none() && session.manual_profile_id.is_none() && record["killed"] != true;
            let activity = if let Some(line) = quota {
                let activity = suspected_quota(&line, RecoveryAction::Resume);
                session.quota_limit = Some(observed_quota_notice(
                    super::quota::suspected(&line),
                    None,
                    session.quota_limit.take(),
                ));
                activity
            } else {
                Activity::Blocked {
                    reason: BlockedReason::Error,
                    message: "Manager stopped".into(),
                    actions: vec![RecoveryAction::Resume],
                    quota_exhausted: None,
                }
            };
            session.manager_state = PaneState::Known { activity };
            store::put(&tx, "session", &id.0, &session)?;
            tx.commit()?;
            publish(&s)?;
            if advance {
                let state = state.clone();
                let previous = session.current_profile_id.clone();
                let lock = s
                    .session_operations
                    .for_manager(&session.manager_short_id.0);
                tokio::task::spawn_local(async move {
                    let _guard = lock.lock().await;
                    let current =
                        store::get::<Session>(&state.borrow().store.db, "session", &session.id.0);
                    if let Ok(current) = current
                        && current.manager_terminal.is_none()
                        && current.current_profile_id == previous
                        && current.manual_profile_id.is_none()
                        && let Err(fault) =
                            manager_next_level(&state, current.id, SwitchReason::Crash).await
                    {
                        eprintln!("Manager crash recovery: {}", fault.message);
                    }
                });
            }
            return Ok(());
        }
        let code = record["exit_code"].as_i64();
        let message = match (code, record["signal"].as_i64()) {
            (Some(0), _) => "User exited CLI".into(),
            (_, Some(signal)) => format!("CLI terminated by signal {signal}"),
            (Some(code), _) => format!("CLI exited (code {code})"),
            _ => "CLI process exited".into(),
        };
        self.apply(
            state,
            PaneState::Known {
                activity: Activity::Blocked {
                    reason: BlockedReason::Error,
                    message,
                    actions: if code == Some(0) {
                        vec![RecoveryAction::Relaunch]
                    } else {
                        vec![RecoveryAction::Resume, RecoveryAction::NextLevel]
                    },
                    quota_exhausted: None,
                },
            },
            if matches!(self.owner, Owner::Role(_)) && code == Some(0) {
                StateUpdate::CleanRoleExit
            } else {
                StateUpdate::Finished
            },
        )
    }
    fn known(&self, state: &Shared, activity: Activity) -> Result<()> {
        self.apply(
            state,
            PaneState::Known { activity },
            StateUpdate::Status(Notification::Send),
        )
    }
    fn unknown(
        &self,
        state: &Shared,
        reason: UnknownReason,
        last_lines: Vec<String>,
    ) -> Result<()> {
        let Some(current) = self.current(state)? else {
            return Ok(());
        };
        let (_, _, field) = self.owner.resource();
        let prev = &current[field];
        let last_known = known_activity(prev)
            .cloned()
            .map(serde_json::from_value)
            .transpose()?;
        self.apply(
            state,
            PaneState::Unknown {
                reason,
                last_lines,
                last_known,
            },
            StateUpdate::Status(Notification::Send),
        )
    }
    fn apply(&self, state: &Shared, next: PaneState, update: StateUpdate) -> Result<()> {
        let Some(mut current) = self.current(state)? else {
            return Ok(());
        };
        let (resource, _, field) = self.owner.resource();
        let previous = current[field].clone();
        let next = json!(next);
        let signed_in =
            resource == "pane" && next["activity"]["kind"] == "idle" && auth_blocked(&previous);
        let ended = update.is_finished()
            || (!signed_in && matches!(next["activity"]["kind"].as_str(), Some("idle" | "done")));
        let reported_turn = resource == "pane"
            && ended
            && state.borrow().store.db.execute(
                "DELETE FROM pane_turn_reports WHERE pane=?",
                [self.owner.id()],
            )? > 0;
        if (!update.is_finished() && previous["kind"] == "switching") || previous == next {
            return Ok(());
        }
        if resource == "pane"
            && launch::Delivery::has_failed_launch(&state.borrow().store.db, self.owner.id())?
        {
            return Ok(());
        }
        let activity = &next["activity"];
        let was_permission =
            known_activity(&previous).is_some_and(|known| known["reason"] == "permission");
        let permission = activity["reason"] == "permission" && !was_permission;
        let interrupted = resource == "pane"
            && activity["kind"] == "idle"
            && !signed_in
            && matches!(
                previous["activity"]["kind"].as_str(),
                Some("working" | "blocked")
            )
            && self.root == "idle";
        let id = self.owner.id();
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        let reason = match update {
            StateUpdate::Finished | StateUpdate::CleanRoleExit => Some(NoticeReason::Exit),
            StateUpdate::Status(Notification::Suppress) => None,
            StateUpdate::Status(Notification::Send) => {
                if activity["kind"] == "blocked" {
                    Some(NoticeReason::Blocked)
                } else if activity["kind"] == "done" && previous["lastKnown"]["kind"] != "done" {
                    Some(NoticeReason::TurnCompleted)
                } else if interrupted {
                    Some(NoticeReason::Interrupted)
                } else if next["reason"] == "stalled" {
                    Some(NoticeReason::Stalled)
                } else {
                    None
                }
            }
        };
        let real_turn_end = resource == "pane"
            && ended
            && (update.is_finished()
                || known_activity(&previous)
                    .is_some_and(|a| matches!(a["kind"].as_str(), Some("working" | "blocked"))));
        let standby_boot = resource == "pane"
            && (real_turn_end || matches!(reason, Some(NoticeReason::TurnCompleted)))
            && launch::consume_standby_boot(&tx, id)?;
        if let Some(reason) = reason {
            let session_id = if resource == "session" {
                id.to_owned()
            } else {
                current["sessionId"]
                    .as_str()
                    .context("Missing Session")?
                    .to_owned()
            };
            let pane = (resource == "pane").then(|| PaneId(id.to_owned()));
            let message = activity["message"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(match reason {
                    NoticeReason::Exit => "Program exited",
                    NoticeReason::Interrupted => "Turn interrupted",
                    NoticeReason::Stalled => "Screen unchanged for too long",
                    NoticeReason::TurnCompleted => "Task complete",
                    _ => "Waiting for user input",
                });
            let turn_completed = matches!(reason, NoticeReason::TurnCompleted);
            store::event(
                &tx,
                &Event::Notification {
                    reason,
                    session_id: Some(SessionId(session_id.clone())),
                    pane_id: pane,
                    message: message.into(),
                },
            )?;
            if resource == "pane" && !(turn_completed && (reported_turn || standby_boot)) {
                let name = current["name"].as_str().context("Missing Role name")?;
                dispatch::enqueue(&tx, &session_id, &format!("{name} {message}"), false)?;
            }
        }
        if resource == "session" {
            if matches!(self.startup_auth, StartupAuth::Confirmed)
                && next["kind"] == "known"
                && auth_blocked(&next)
            {
                queue::expect_startup_auth(&tx, id)?;
            }
            if activity["quotaExhausted"].is_object() {
                let notice = observed_quota_notice(
                    activity["message"]
                        .as_str()
                        .unwrap_or("Quota exhausted")
                        .into(),
                    activity["quotaExhausted"]["resetsAt"]
                        .as_str()
                        .map(str::to_owned),
                    serde_json::from_value(current["quotaLimit"].take())?,
                );
                current["quotaLimit"] = json!(notice);
            } else if activity["kind"] == "working"
                && known_activity(&previous)
                    .is_some_and(|known| known["quotaExhausted"].is_object())
                && let Some(fields) = current.as_object_mut()
            {
                fields.remove("quotaLimit");
            }
            if matches!(activity["kind"].as_str(), Some("idle" | "done"))
                && known_activity(&previous)
                    .is_some_and(|a| matches!(a["kind"].as_str(), Some("working" | "blocked")))
            {
                tx.execute(
                    "UPDATE manager_turn_notices SET reached_idle=1 WHERE session=?",
                    [id],
                )?;
            } else if activity["kind"] == "working" {
                tx.execute(
                    "DELETE FROM manager_turn_notices WHERE session=? AND reached_idle=1",
                    [id],
                )?;
            }
            if ended && current["conversationState"]["kind"] == "replying" {
                tx.execute(
                    "INSERT OR REPLACE INTO osc_turn_ends VALUES(?,?,?)",
                    params![self.short, id, channels::random_id()?],
                )?;
            } else if activity["kind"] == "working" || activity["kind"] == "blocked" {
                tx.execute("DELETE FROM osc_turn_ends WHERE short=?", [&self.short])?;
            }
            if permission {
                let session: Session = serde_json::from_value(current.clone())?;
                manager_transcript::permission_card(
                    &tx,
                    &session,
                    activity["message"]
                        .as_str()
                        .filter(|text| !text.is_empty())
                        .unwrap_or("Manager is waiting for your confirmation")
                        .into(),
                    true,
                )?;
            } else if was_permission
                && next["kind"] == "known"
                && activity["reason"] != "permission"
            {
                tx.execute("DELETE FROM manager_permission_cards WHERE session=?", [id])?;
            }
        } else {
            store::event(
                &tx,
                &Event::PaneStateChanged {
                    pane_id: PaneId(id.to_owned()),
                    state: serde_json::from_value(next.clone())?,
                },
            )?;
        }
        current[field] = next;
        store::put(&tx, resource, id, &current)?;
        if resource == "pane" && !current["role"].is_null() {
            let session = serde_json::from_value(current["sessionId"].clone())?;
            board_block_edge(&tx, &session, id, &previous, &current[field])?;
        } else if resource == "session" {
            board_block_edge(
                &tx,
                &SessionId(id.into()),
                current["managerId"]
                    .as_str()
                    .context("Session missing Manager")?,
                &previous,
                &current[field],
            )?;
        }
        if real_turn_end {
            dispatch::end_turn(&tx, id)?;
        }
        if matches!(update, StateUpdate::CleanRoleExit) {
            launch::finish_clean_exit(&tx, id)?;
        }
        tx.commit()?;
        publish(&s)
    }
}

fn disconnected(
    registered: bool,
    machine_contact: Option<Instant>,
    terminal_contact: Instant,
) -> bool {
    if registered {
        machine_contact.is_some_and(|last| last.elapsed() >= OFFLINE)
    } else {
        terminal_contact.elapsed() >= OFFLINE
    }
}

fn tail(screen: &str) -> Vec<String> {
    let mut lines: Vec<_> = screen
        .trim_end()
        .lines()
        .rev()
        .take(LAST_LINES)
        .map(str::to_owned)
        .collect();
    lines.reverse();
    lines
}
fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(super) fn seen(state: &Shared, input: Seen) -> Result<Value, Fault> {
    let (kind, id) = match input.target {
        SeenTarget::Pane { pane_id } => ("pane", pane_id.0),
        SeenTarget::Worktree { worktree_id } => ("worktree", worktree_id.0),
    };
    let mut s = state.borrow_mut();
    let tx = s.store.db.transaction()?;
    let mut row: Value = store::get(&tx, kind, &id)?;
    let received_at: Option<String> = tx
        .query_row(
            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE julianday(?) IS NOT NULL",
            [&input.at],
            |r| r.get(0),
        )
        .optional()?;
    let received_at = received_at.ok_or_else(|| Fault::invalid("Invalid seen time".into()))?;
    if kind == "pane" && row["state"]["activity"]["kind"] == "done" {
        let state = PaneState::Known {
            activity: Activity::Idle,
        };
        row["state"] = json!(&state);
        store::event(
            &tx,
            &Event::PaneStateChanged {
                pane_id: PaneId(id.clone()),
                state,
            },
        )?;
    }
    row["seenAt"] = json!(received_at);
    store::put(&tx, kind, &id, &row)?;
    tx.commit()?;
    publish(&s)?;
    Ok(Value::Null)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivitySource {
    Default,
    CiOnly,
    PaneDone,
}

fn aggregate<'a>(
    wt: &Worktree,
    session: &'a Session,
    panes: impl Iterator<Item = &'a Pane>,
    asking: bool,
    hosting_ready: bool,
    branched: bool,
) -> Result<(Activity, ActivitySource)> {
    let mut working = false;
    let mut done = false;
    for state in std::iter::once(&session.manager_state).chain(
        panes
            .filter(|p| p.role.is_some() && p.worktree_id == wt.id)
            .map(|p| &p.state),
    ) {
        if let PaneState::Known { activity } = state {
            match activity {
                Activity::Blocked { .. } => {
                    return Ok((
                        serde_json::from_value(json!(activity))?,
                        ActivitySource::Default,
                    ));
                }
                Activity::Working => working = true,
                Activity::Done => done = true,
                Activity::Idle => {}
            }
        }
    }
    if asking {
        return Ok((
            Activity::Blocked {
                reason: BlockedReason::Question,
                message: "All delivery PRs closed. Confirm whether to abandon or rework.".into(),
                actions: vec![],
                quota_exhausted: None,
            },
            ActivitySource::Default,
        ));
    }
    if working {
        return Ok((Activity::Working, ActivitySource::Default));
    }
    if wt.delivery_branches.iter().any(|pr| {
        matches!(pr.state, PullRequestState::Open) && pr.ci_status == Some(CiStatus::Running)
    }) {
        return Ok((Activity::Working, ActivitySource::CiOnly));
    }
    if matches!(session.phase, SessionPhase::Delivered) {
        return Ok((Activity::Done, ActivitySource::Default));
    }
    if branched && !hosting_ready && done {
        return Ok((Activity::Done, ActivitySource::PaneDone));
    }
    Ok((Activity::Idle, ActivitySource::Default))
}

fn reworking(db: &rusqlite::Connection, wt: &Worktree, panes: &[Pane]) -> Result<bool> {
    let working: Vec<&str> = panes
        .iter()
        .filter(|p| p.role.is_some() && p.worktree_id == wt.id)
        .filter(|p| {
            matches!(
                p.state,
                PaneState::Known {
                    activity: Activity::Working
                }
            )
        })
        .map(|p| p.id.0.as_str())
        .collect();
    let row: Option<(String, bool)> = db
        .query_row(
            "SELECT busy,started FROM delivery_rework WHERE worktree=?",
            [&wt.id.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let (busy, started) = match row {
        None => (working.clone(), false),
        Some((_, true)) => return Ok(true),
        Some((busy, false)) => {
            let busy: Vec<String> = serde_json::from_str(&busy)?;
            let started = working.iter().any(|p| !busy.iter().any(|b| b == p));
            let still: Vec<&str> = working
                .iter()
                .copied()
                .filter(|p| busy.iter().any(|b| b == p))
                .collect();
            (still, started)
        }
    };
    db.execute(
        "INSERT OR REPLACE INTO delivery_rework(worktree,busy,started) VALUES(?,?,?)",
        params![wt.id.0, json!(busy).to_string(), started],
    )?;
    Ok(started)
}

fn summarize(state: &Shared, previous_ci_only: &mut HashSet<String>) -> Result<Option<Duration>> {
    let mut ci_only = HashSet::new();
    let mut s = state.borrow_mut();
    let mut deadline = None;
    let now = unix_ms() as i64;
    let panes = store::list::<Pane>(&s.store.db, "pane")?;
    let mut changed = false;
    for mut wt in store::list::<Worktree>(&s.store.db, "worktree")? {
        if super::archive::frozen(&s.store.db, &wt)? {
            continue;
        }
        let prepared: Option<(bool, Option<i64>, bool)> = s
            .store
            .db
            .query_row(
                "SELECT status_ready,idle_since,json_array_length(plan,'$.agents')>0 AND coalesce(json_extract(plan,'$.plain_directory'),0)=0 FROM preparations WHERE id=?",
                [&wt.id.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((true, since, branched)) = prepared else {
            continue;
        };
        let session: Session = store::get(&s.store.db, "session", &wt.session_id.0)?;
        let hosting_ready = if !branched {
            false
        } else {
            let project: String = s.store.db.query_row(
                "SELECT project FROM session_locations WHERE id=?",
                [&wt.session_id.0],
                |r| r.get(0),
            )?;
            s.accepted
                .project(&project)
                .is_ok_and(|p| matches!(p.hosting_access, Health::Ready))
        };
        let closed = hosting_ready
            && matches!(session.phase, SessionPhase::Executing)
            && !wt.delivery_branches.is_empty()
            && wt
                .delivery_branches
                .iter()
                .all(|b| matches!(b.state, PullRequestState::Closed));
        let asking = closed && !reworking(&s.store.db, &wt, &panes)?;
        if !closed {
            s.store
                .db
                .execute("DELETE FROM delivery_rework WHERE worktree=?", [&wt.id.0])?;
        }
        let (next, source) =
            aggregate(&wt, &session, panes.iter(), asking, hosting_ready, branched)?;
        if source == ActivitySource::CiOnly {
            ci_only.insert(wt.id.0.clone());
        }
        let waiting = matches!(wt.activity, Activity::Working)
            && !previous_ci_only.contains(&wt.id.0)
            && (source == ActivitySource::PaneDone || matches!(next, Activity::Idle));
        let start = if waiting {
            Some(since.unwrap_or(now))
        } else {
            None
        };
        let remaining = start
            .map(|t| (t + IDLE_GRACE.as_millis() as i64 - now).max(0) as u64)
            .unwrap_or(0);
        let timer = if remaining > 0 { start } else { None };
        if timer != since {
            s.store.db.execute(
                "UPDATE preparations SET idle_since=? WHERE id=?",
                params![timer, wt.id.0],
            )?;
        }
        if remaining > 0 {
            let d = Duration::from_millis(remaining);
            deadline = Some(deadline.map_or(d, |v: Duration| v.min(d)));
        } else if json!(wt.activity) != json!(next) {
            wt.activity = next;
            let tx = s.store.db.transaction()?;
            store::put(&tx, "worktree", &wt.id.0, &wt)?;
            tx.commit()?;
            changed = true;
        }
    }
    if changed {
        publish(&s)?;
    }
    *previous_ci_only = ci_only;
    Ok(deadline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_ci_works_ahead_of_done_but_never_overrides_blocked() -> Result<()> {
        let mut wt = proptest_pane_status::dummy_worktree();
        let mut session = test_session(&wt.session_id, &wt.id);
        let activity = |wt: &Worktree, session: &Session| -> Result<Activity> {
            Ok(aggregate(wt, session, std::iter::empty(), false, true, true)?.0)
        };
        for (state, ci) in [
            ("open", "running"),
            ("closed", "running"),
            ("merged", "running"),
            ("open", "failed"),
            ("open", "passed"),
        ] {
            wt.delivery_branches = serde_json::from_value(json!([{
                "branch":"rd/fix","prUrl":"https://github.com/team/project/pull/7","state":state,"ciStatus":ci
            }]))?;
            let running = state == "open" && ci == "running";
            session.manager_state = PaneState::Known {
                activity: Activity::Idle,
            };
            session.phase = SessionPhase::Executing;
            assert_eq!(
                json!(activity(&wt, &session)?)["kind"],
                if running { "working" } else { "idle" }
            );
            session.phase = SessionPhase::Delivered;
            assert_eq!(
                json!(activity(&wt, &session)?)["kind"],
                if running { "working" } else { "done" }
            );
            session.manager_state = PaneState::Known {
                activity: blocked(BlockedReason::Question),
            };
            assert!(matches!(activity(&wt, &session)?, Activity::Blocked { .. }));
        }
        Ok(())
    }

    #[test]
    fn delivery_ci_ends_immediately_but_pane_work_keeps_idle_grace() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let mut wt = proptest_pane_status::dummy_worktree();
        let mut session = test_session(&wt.session_id, &wt.id);
        state.borrow().store.db.execute(
            "INSERT INTO worktree_machine_plans(worktree,session,is_primary,plan,status_ready)
             VALUES(?,?,1,'{\"agents\":[]}',1)",
            params![wt.id.0, session.id.0],
        )?;
        let mut ci_only = HashSet::new();
        let mut observe =
            |ci: Option<&str>, manager: Activity| -> Result<(Value, Option<Duration>)> {
                session.manager_state = PaneState::Known { activity: manager };
                wt.delivery_branches = serde_json::from_value(json!([{
                    "branch":"rd/fix","prUrl":"https://github.com/team/project/pull/7",
                    "state":"open","ciStatus":ci
                }]))?;
                {
                    let mut s = state.borrow_mut();
                    let tx = s.store.db.transaction()?;
                    store::put(&tx, "session", &session.id.0, &session)?;
                    store::put(&tx, "worktree", &wt.id.0, &wt)?;
                    tx.commit()?;
                }
                let deadline = summarize(&state, &mut ci_only)?;
                wt = store::get(&state.borrow().store.db, "worktree", &wt.id.0)?;
                Ok((json!(wt.activity)["kind"].clone(), deadline))
            };
        for result in [Some("failed"), Some("passed"), None] {
            assert_eq!(
                observe(Some("running"), Activity::Idle)?,
                (json!("working"), None)
            );
            assert_eq!(observe(result, Activity::Idle)?, (json!("idle"), None));
        }
        observe(Some("running"), Activity::Idle)?;
        observe(Some("running"), Activity::Working)?;
        assert_eq!(
            observe(None, Activity::Idle)?,
            (json!("working"), Some(IDLE_GRACE))
        );
        Ok(())
    }

    #[test]
    fn default_screen_timing() {
        assert_eq!(SAMPLE, Duration::from_secs(30));
        assert_eq!(STALLED, Duration::from_secs(120));
    }

    #[test]
    fn registered_machine_heartbeat_keeps_a_quiet_terminal_online() {
        let recent = Instant::now();
        let stale = recent - OFFLINE - Duration::from_secs(1);
        assert!(!disconnected(true, Some(recent), stale));
        assert!(disconnected(true, Some(stale), recent));
        assert!(disconnected(false, None, stale));
    }

    fn blocked(reason: BlockedReason) -> Activity {
        Activity::Blocked {
            reason,
            message: "msg".into(),
            actions: vec![],
            quota_exhausted: None,
        }
    }

    fn switching() -> PaneState {
        PaneState::Switching {
            from: CliProfileId("profile:a".into()),
            to: CliProfileId("profile:b".into()),
            cause: SwitchReason::Manual,
        }
    }

    fn offline(last_known: Option<Activity>) -> PaneState {
        PaneState::Unknown {
            reason: UnknownReason::Offline,
            last_known,
            last_lines: vec![],
        }
    }

    fn stalled(last_known: Option<Activity>) -> PaneState {
        PaneState::Unknown {
            reason: UnknownReason::Stalled,
            last_known,
            last_lines: vec![],
        }
    }

    fn startup_watch(state: &Shared, cli: Cli, manager: bool) -> Result<Watch> {
        let mut wt = proptest_pane_status::dummy_worktree();
        wt.frozen_team.cli_profiles[0].config.cli = cli.clone();
        let mut session = test_session(&wt.session_id, &wt.id);
        let terminal = Terminal {
            machine_id: wt.primary_machine_id.clone(),
            hc_terminal_id: "term-1".into(),
        };
        let mut s = state.borrow_mut();
        if manager {
            let profile = s
                .accepted
                .run_without_write(
                    crate::config::Kind::CliProfile,
                    "create",
                    &json!({"name":"startup","cli":cli,"model":"fixture","flags":[]}),
                )
                .unwrap();
            session.current_profile_id = Some(serde_json::from_value(profile["id"].clone())?);
            session.manager_terminal = Some(terminal.clone());
        }
        let tx = s.store.db.transaction()?;
        store::put(&tx, "session", &wt.session_id.0, &session)?;
        let owner = if manager {
            Owner::Manager(session.id)
        } else {
            store::put(&tx, "worktree", &wt.id.0, &wt)?;
            let id = PaneId("pane:rd".into());
            store::put(
                &tx,
                "pane",
                &id.0,
                &json!({
                    "id":id,"shortId":"rd1","sessionId":wt.session_id,"worktreeId":wt.id,
                    "name":"rd","machineId":terminal.machine_id,"terminal":terminal,
                    "role":{"roleId":"role:rd","agent":"rd"},"state":{"kind":"known","activity":{"kind":"idle"}},
                    "currentCliSession":null,"currentProfileId":wt.frozen_team.cli_profiles[0].id,
                    "handoffHistory":[],"automaticModel":false
                }),
            )?;
            Owner::Role(id)
        };
        tx.commit()?;
        Ok(Watch {
            owner,
            terminal,
            short: "rd1".into(),
            root: String::new(),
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
        })
    }

    fn auth_record() -> Value {
        json!({"state":"live","turn":0,"reported":true,"status":{"state":"blocked","kind":"auth","msg":"Sign in required"}})
    }

    fn emit(watch: &mut Watch, state: &Shared, record: &Value) -> Result<Value> {
        emit_at(watch, state, record, Instant::now())
    }

    fn emit_at(watch: &mut Watch, state: &Shared, record: &Value, now: Instant) -> Result<Value> {
        watch.signal_at(state, record, &watch.current(state)?.unwrap(), now)?;
        Ok(watch.current(state)?.unwrap()[watch.owner.resource().2]["activity"].clone())
    }

    fn persist_state(watch: &Watch, state: &Shared, next: PaneState) -> Result<()> {
        let (resource, _, field) = watch.owner.resource();
        let mut current = watch.current(state)?.unwrap();
        current[field] = json!(next);
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        store::put(&tx, resource, watch.owner.id(), &current)?;
        tx.commit()?;
        Ok(())
    }

    fn manager_after_handoff(state: &Shared, cli: Cli) -> Result<Watch> {
        let mut watch = startup_watch(state, cli, true)?;
        persist_state(&watch, state, switching())?;
        let before = state.borrow().store.latest()?;
        for status in ["idle", "working"] {
            emit(
                &mut watch,
                state,
                &json!({"reported":true,"status":{"state":status}}),
            )?;
            assert_eq!(
                watch.current(state)?.unwrap()["managerState"]["kind"],
                "switching"
            );
            assert_eq!(
                state.borrow().store.latest()?,
                before,
                "Track reports during Switching without publishing early"
            );
        }
        persist_state(
            &watch,
            state,
            PaneState::Known {
                activity: Activity::Idle,
            },
        )?;
        Ok(watch)
    }

    #[test]
    fn manager_handoff_debounces_done_after_working_during_switching() -> Result<()> {
        for cli in [Cli::Claude, Cli::Codex, Cli::Agy] {
            let dir = tempfile::tempdir()?;
            let state = crate::control::test_state(dir.path())?;
            let mut watch = manager_after_handoff(&state, cli)?;
            let done = json!({"reported":true,"status":{"state":"done"}});
            assert_eq!(
                emit(&mut watch, &state, &done)?["kind"],
                "working",
                "working during Switching must update Watch.root"
            );
        }
        Ok(())
    }

    #[test]
    fn agy_manager_handoff_reports_auth_immediately_after_switching() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let mut watch = manager_after_handoff(&state, Cli::Agy)?;
        let activity = emit(&mut watch, &state, &auth_record())?;
        assert_eq!(
            activity,
            json!(super::blocked(&auth_record()["status"])),
            "After a non-auth status during Switching, publish subsequent Blocked(Auth) immediately"
        );
        Ok(())
    }

    #[test]
    fn agy_startup_auth_uses_frozen_role_and_manager_profiles_before_hooks() -> Result<()> {
        for manager in [false, true] {
            let dir = tempfile::tempdir()?;
            let state = crate::control::test_state(dir.path())?;
            let mut watch = startup_watch(&state, Cli::Agy, manager)?;
            let before = state.borrow().store.latest()?;
            emit(
                &mut watch,
                &state,
                &json!({"reported":false,"status":{"state":"idle"}}),
            )?;
            assert_eq!(emit(&mut watch, &state, &auth_record())?["kind"], "idle");
            let idle = json!({"reported":true,"status":{"state":"idle"}});
            assert_eq!(emit(&mut watch, &state, &idle)?["kind"], "idle");
            assert_eq!(state.borrow().store.latest()?, before);
            assert_eq!(emit(&mut watch, &state, &auth_record())?["reason"], "auth");
        }
        Ok(())
    }

    #[test]
    fn agy_startup_auth_app_is_recognized_and_other_reports_end_grace() -> Result<()> {
        for status in [
            json!({"state":"working"}),
            json!({"state":"done"}),
            json!({"state":"blocked","kind":"permission"}),
        ] {
            let dir = tempfile::tempdir()?;
            let state = crate::control::test_state(dir.path())?;
            let mut watch = startup_watch(&state, Cli::Codex, false)?;
            let mut auth = auth_record();
            if status["state"] == "done" {
                auth["app"] = json!("antigravity");
            } else {
                auth["status"]["app"] = json!("antigravity");
            }
            assert_eq!(emit(&mut watch, &state, &auth)?["kind"], "idle");
            let next = emit(
                &mut watch,
                &state,
                &json!({"reported":true,"status":status}),
            )?;
            match status["state"].as_str().unwrap() {
                "done" => assert_eq!(next["kind"], "idle"),
                "working" => assert_eq!(next["kind"], "working"),
                _ => assert_eq!(next["reason"], "permission"),
            }
            assert_eq!(emit(&mut watch, &state, &auth)?["reason"], "auth");
        }
        Ok(())
    }

    #[test]
    fn agy_startup_auth_recognizes_the_cli_session_without_a_profile() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let mut watch = startup_watch(&state, Cli::Codex, false)?;
        let mut current = watch.current(&state)?.unwrap();
        current["currentProfileId"] = Value::Null;
        current["currentCliSession"] = json!({"cli":"agy","sessionId":"agy-1"});
        let before = state.borrow().store.latest()?;
        watch.signal(&state, &auth_record(), &current)?;
        assert_eq!(state.borrow().store.latest()?, before);
        Ok(())
    }

    #[test]
    fn manager_startup_auth_prefers_the_current_profile_over_older_cli_sessions() -> Result<()> {
        for has_profile in [true, false] {
            let dir = tempfile::tempdir()?;
            let state = crate::control::test_state(dir.path())?;
            let mut watch = startup_watch(&state, Cli::Codex, true)?;
            let mut current = watch.current(&state)?.unwrap();
            if !has_profile {
                current["currentProfileId"] = Value::Null;
            }
            current["cliSessions"] = json!([{"cli":"agy","sessionId":"old"}]);
            watch.signal(&state, &auth_record(), &current)?;
            let next = watch.current(&state)?.unwrap();
            let activity = &next["managerState"]["activity"];
            if has_profile {
                assert_eq!(
                    activity["reason"], "auth",
                    "Prefer the current Codex profile"
                );
            } else {
                assert_eq!(
                    activity["kind"], "idle",
                    "Fall back to the last agy session only without a profile"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn agy_startup_auth_repeated_reports_share_one_deadline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let mut watch = startup_watch(&state, Cli::Agy, false)?;
        let auth = auth_record();
        let t0 = Instant::now();
        let before = state.borrow().store.latest()?;
        for seconds in [0, 6] {
            let activity = emit_at(&mut watch, &state, &auth, t0 + Duration::from_secs(seconds))?;
            assert_eq!(
                activity["kind"], "idle",
                "Do not persist startup auth blocks during grace period"
            );
            assert_eq!(
                state.borrow().store.latest()?,
                before,
                "Do not publish startup auth events during grace period"
            );
        }
        let blocked = emit_at(&mut watch, &state, &auth, t0 + Duration::from_secs(10))?;
        assert_eq!(
            blocked["reason"], "auth",
            "Repeated reports must preserve the first Blocked(Auth) deadline"
        );
        let confirmed = state.borrow().store.latest()?;
        assert!(confirmed > before, "Publish confirmed auth block");
        assert_eq!(
            emit_at(&mut watch, &state, &auth, t0 + Duration::from_secs(11))?,
            blocked
        );
        assert_eq!(
            state.borrow().store.latest()?,
            confirmed,
            "Do not republish confirmed auth block"
        );
        Ok(())
    }

    #[test]
    fn agy_startup_auth_does_not_publish_after_switch_or_close() -> Result<()> {
        for closing in [false, true] {
            let dir = tempfile::tempdir()?;
            let state = crate::control::test_state(dir.path())?;
            let mut watch = startup_watch(&state, Cli::Agy, false)?;
            let auth = auth_record();
            let t0 = Instant::now();
            assert_eq!(emit_at(&mut watch, &state, &auth, t0)?["kind"], "idle");
            if closing {
                record_stop(
                    &state,
                    watch.owner.id(),
                    &watch.terminal.hc_terminal_id,
                    true,
                )?;
            } else {
                persist_state(&watch, &state, switching())?;
            }
            let prior = watch.current(&state)?.unwrap()["state"].clone();
            let before = state.borrow().store.latest()?;
            emit_at(&mut watch, &state, &auth, t0 + Duration::from_secs(15))?;
            assert_eq!(
                watch.current(&state)?.unwrap()["state"],
                prior,
                "Stale auth timers must preserve Pane state after switch or close request"
            );
            assert_eq!(
                state.borrow().store.latest()?,
                before,
                "Stale auth timers must skip events after switch or close request"
            );
            if !closing {
                persist_state(
                    &watch,
                    &state,
                    PaneState::Known {
                        activity: Activity::Idle,
                    },
                )?;
                let next = emit_at(&mut watch, &state, &auth, t0 + Duration::from_secs(16))?;
                assert_eq!(next["kind"], "idle", "Invalidate auth timer before switch");
            }
        }
        Ok(())
    }

    #[test]
    fn agy_startup_auth_never_delays_other_clis_or_recovered_auth() -> Result<()> {
        let auth = auth_record();
        let confirmed = super::blocked(&auth["status"]);
        for (cli, prior) in [
            (Cli::Claude, None),
            (Cli::Codex, None),
            (
                Cli::Agy,
                Some(PaneState::Known {
                    activity: confirmed.clone(),
                }),
            ),
            (Cli::Agy, Some(offline(Some(confirmed.clone())))),
        ] {
            let dir = tempfile::tempdir()?;
            let state = crate::control::test_state(dir.path())?;
            let mut watch = startup_watch(&state, cli, false)?;
            let already_known = matches!(prior, Some(PaneState::Known { .. }));
            if let Some(prior) = prior {
                persist_state(&watch, &state, prior)?;
            }
            let before = state.borrow().store.latest()?;
            assert_eq!(
                emit(&mut watch, &state, &auth)?,
                json!(confirmed),
                "Immediately persist non-agy and previously confirmed Blocked(Auth) on first report"
            );
            if already_known {
                assert_eq!(
                    state.borrow().store.latest()?,
                    before,
                    "Do not republish confirmed auth block on restart"
                );
                let mut changed = auth.clone();
                changed["status"]["msg"] = json!("Login expired");
                assert_eq!(
                    emit(&mut watch, &state, &changed)?["message"],
                    "Login expired",
                    "Update confirmed auth blocks immediately"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn manager_screen_limit_keeps_details_until_working_after_offline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = crate::control::test_state(dir.path())?;
        let id = SessionId("session:1".into());
        let terminal = Terminal {
            machine_id: MachineId("machine:local".into()),
            hc_terminal_id: "term-1".into(),
        };
        let reset = "2030-01-01T00:00:00Z";
        let notice =
            json!({"message":"Codex usage limit reached","window":"five_hour","resetsAt":reset});
        {
            let mut s = state.borrow_mut();
            let tx = s.store.db.transaction()?;
            store::put(
                &tx,
                "session",
                &id.0,
                &json!({
                    "id":id,"managerId":"manager:1","name":"quota","phase":"executing","teamId":"team:1",
                    "worktreeId":null,"managerShortId":"m1","managerTerminal":terminal,
                    "conversationState":{"kind":"replying"},"managerState":{"kind":"known","activity":{"kind":"working"}},
                    "currentProfileId":"profile:1","cliSessions":[],"quotaLimit":notice
                }),
            )?;
            tx.commit()?;
        }
        let watch = Watch {
            owner: Owner::Manager(id.clone()),
            terminal,
            short: "m1".into(),
            root: String::new(),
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
        let stored = || store::get::<Value>(&state.borrow().store.db, "session", &id.0);
        let expectation = "`pane_status` must preserve existing `quotaLimit` metadata and clear it via `known_activity` after `Unknown`";
        let line = "You've hit your usage limit";
        watch.known(&state, suspected_quota(line, RecoveryAction::OpenTerminal))?;
        let expected = json!({"message":super::super::quota::suspected(line),"window":"five_hour","resetsAt":reset});
        assert_eq!(stored()?["quotaLimit"], expected, "{expectation}");
        watch.unknown(&state, UnknownReason::Offline, vec![])?;
        let offline = stored()?;
        assert_eq!(offline["managerState"]["kind"], "unknown");
        assert!(offline["managerState"]["lastKnown"]["quotaExhausted"].is_object());
        assert_eq!(offline["quotaLimit"], expected, "{expectation}");
        watch.known(&state, Activity::Working)?;
        assert!(stored()?.get("quotaLimit").is_none(), "{expectation}");
        Ok(())
    }

    #[test]
    fn apply_marks_turn_ended_only_on_real_turn_end() -> Result<()> {
        struct Case {
            name: &'static str,
            previous: PaneState,
            next: PaneState,
            update: StateUpdate,
            delivery: &'static str,
            expected_turn_ended: i64,
            expected_state_kind: &'static str,
        }
        let cases = vec![
            Case {
                name: "known_working_to_done",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "known_working_to_idle",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "known_blocked_to_done",
                previous: PaneState::Known {
                    activity: blocked(BlockedReason::Permission),
                },
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "auth_to_idle",
                previous: PaneState::Known {
                    activity: blocked(BlockedReason::Auth),
                },
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 0,
                expected_state_kind: "known",
            },
            Case {
                name: "known_blocked_to_idle",
                previous: PaneState::Known {
                    activity: blocked(BlockedReason::Permission),
                },
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "offline_working_to_done",
                previous: offline(Some(Activity::Working)),
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "offline_working_to_idle",
                previous: offline(Some(Activity::Working)),
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "offline_blocked_to_done",
                previous: offline(Some(blocked(BlockedReason::Permission))),
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "stalled_working_to_done",
                previous: stalled(Some(Activity::Working)),
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "finished_from_idle",
                previous: PaneState::Known {
                    activity: Activity::Idle,
                },
                next: PaneState::Known {
                    activity: blocked(BlockedReason::Error),
                },
                update: StateUpdate::Finished,
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "clean_role_exit_from_working",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: blocked(BlockedReason::Error),
                },
                update: StateUpdate::CleanRoleExit,
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "finished_from_switching",
                previous: switching(),
                next: PaneState::Known {
                    activity: blocked(BlockedReason::Error),
                },
                update: StateUpdate::Finished,
                delivery: "complete",
                expected_turn_ended: 1,
                expected_state_kind: "known",
            },
            Case {
                name: "offline_idle_to_idle",
                previous: offline(Some(Activity::Idle)),
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 0,
                expected_state_kind: "known",
            },
            Case {
                name: "offline_done_to_done",
                previous: offline(Some(Activity::Done)),
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 0,
                expected_state_kind: "known",
            },
            Case {
                name: "offline_done_to_idle",
                previous: offline(Some(Activity::Done)),
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 0,
                expected_state_kind: "known",
            },
            Case {
                name: "offline_without_last_known_to_idle",
                previous: offline(None),
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 0,
                expected_state_kind: "known",
            },
            Case {
                name: "switching_to_idle",
                previous: switching(),
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 0,
                expected_state_kind: "switching",
            },
            Case {
                name: "switching_to_done",
                previous: switching(),
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 0,
                expected_state_kind: "switching",
            },
            Case {
                name: "repeated_idle",
                previous: PaneState::Known {
                    activity: Activity::Idle,
                },
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 0,
                expected_state_kind: "known",
            },
            Case {
                name: "done_to_idle",
                previous: PaneState::Known {
                    activity: Activity::Done,
                },
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 0,
                expected_state_kind: "known",
            },
            Case {
                name: "working_to_blocked",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: blocked(BlockedReason::Permission),
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "complete",
                expected_turn_ended: 0,
                expected_state_kind: "known",
            },
            Case {
                name: "stopping_ignores_working_to_done",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "stopping",
                expected_turn_ended: 0,
                expected_state_kind: "known",
            },
            Case {
                name: "failed_ignores_working_to_done",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                delivery: "failed",
                expected_turn_ended: 0,
                expected_state_kind: "known",
            },
        ];

        for case in cases {
            let dir = tempfile::tempdir()?;
            let state = crate::control::test_state(dir.path())?;
            let pane_id = PaneId("pane:rd".into());
            let terminal = Terminal {
                machine_id: MachineId("machine:local".into()),
                hc_terminal_id: "term-1".into(),
            };
            let pane = Pane {
                id: pane_id.clone(),
                short_id: ShortId("rd1".into()),
                session_id: SessionId("session:1".into()),
                worktree_id: WorktreeId("wt:1".into()),
                name: "rd".into(),
                machine_id: terminal.machine_id.clone(),
                terminal: Some(terminal.clone()),
                role: None,
                state: case.previous,
                last_screen: None,
                current_cli_session: None,
                handoff_history: vec![],
                dispatch: None,
                current_profile_id: Some(CliProfileId("profile:a".into())),
                automatic_model: false,
                transfer_progress: None,
                seen_at: None,
            };
            {
                let mut s = state.borrow_mut();
                let tx = s.store.db.transaction()?;
                let session_row = test_session(&pane.session_id, &pane.worktree_id);
                store::put(&tx, "session", &session_row.id.0, &session_row)?;
                store::put(&tx, "pane", &pane_id.0, &pane)?;
                tx.execute(
                    "INSERT INTO pane_launches(pane,attempt,delivery) VALUES(?,1,?)",
                    params![pane_id.0, case.delivery],
                )?;
                tx.execute(
                    "INSERT INTO manager_dispatches(pane,request,status,conclusion) VALUES(?,'req-1','sent','panes/rd/result-req-1.md')",
                    [&pane_id.0],
                )?;
                tx.commit()?;
            }
            let watch = Watch {
                owner: Owner::Role(pane_id.clone()),
                terminal,
                short: "rd1".into(),
                root: String::new(),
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
            watch.apply(&state, case.next, case.update)?;
            let turn_ended: i64 = state.borrow().store.db.query_row(
                "SELECT turn_ended FROM manager_dispatches WHERE pane=? AND request='req-1'",
                [&pane_id.0],
                |r| r.get(0),
            )?;
            assert_eq!(
                turn_ended, case.expected_turn_ended,
                "case {}: turn_ended expected {}, got {} (pane_status::Watch::apply should mark turn_ended=1 only on real turn end or terminal finish)",
                case.name, case.expected_turn_ended, turn_ended
            );
            let stored: Value = store::get(&state.borrow().store.db, "pane", &pane_id.0)?;
            assert_eq!(
                stored["state"]["kind"].as_str(),
                Some(case.expected_state_kind),
                "case {}: pane state kind mismatch",
                case.name
            );
        }
        Ok(())
    }

    #[test]
    fn apply_suppresses_manager_queue_only_for_standby_boot_turn_completion() -> Result<()> {
        struct Case {
            name: &'static str,
            previous: PaneState,
            next: PaneState,
            update: StateUpdate,
            root: &'static str,
            initial_standby: Option<i64>,
            expected_queue: i64,
            expected_turn_notices: i64,
            expected_standby: Option<i64>,
        }
        let cases = vec![
            Case {
                name: "standby_working_to_done",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "done",
                initial_standby: Some(0),
                expected_queue: 0,
                expected_turn_notices: 1,
                expected_standby: None,
            },
            Case {
                name: "standby_blocked_to_done",
                previous: PaneState::Known {
                    activity: blocked(BlockedReason::Permission),
                },
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "done",
                initial_standby: Some(0),
                expected_queue: 0,
                expected_turn_notices: 1,
                expected_standby: None,
            },
            Case {
                name: "standby_stalled_working_to_done",
                previous: stalled(Some(Activity::Working)),
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "done",
                initial_standby: Some(0),
                expected_queue: 0,
                expected_turn_notices: 1,
                expected_standby: None,
            },
            Case {
                name: "standby_offline_working_to_done",
                previous: offline(Some(Activity::Working)),
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "done",
                initial_standby: Some(0),
                expected_queue: 0,
                expected_turn_notices: 1,
                expected_standby: None,
            },
            Case {
                name: "standby_idle_to_done",
                previous: PaneState::Known {
                    activity: Activity::Idle,
                },
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "done",
                initial_standby: Some(0),
                expected_queue: 0,
                expected_turn_notices: 1,
                expected_standby: None,
            },
            Case {
                name: "standby_offline_idle_to_done",
                previous: offline(Some(Activity::Idle)),
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "done",
                initial_standby: Some(0),
                expected_queue: 0,
                expected_turn_notices: 1,
                expected_standby: None,
            },
            Case {
                name: "non_standby_idle_to_done_enqueues",
                previous: PaneState::Known {
                    activity: Activity::Idle,
                },
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "done",
                initial_standby: None,
                expected_queue: 1,
                expected_turn_notices: 1,
                expected_standby: None,
            },
            Case {
                name: "standby_working_to_blocked_still_notifies_and_keeps_flag",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: blocked(BlockedReason::Permission),
                },
                update: StateUpdate::Status(Notification::Send),
                root: "blocked",
                initial_standby: Some(0),
                expected_queue: 1,
                expected_turn_notices: 0,
                expected_standby: Some(0),
            },
            Case {
                name: "standby_working_to_stalled_still_notifies_and_keeps_flag",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: stalled(Some(Activity::Working)),
                update: StateUpdate::Status(Notification::Send),
                root: "working",
                initial_standby: Some(0),
                expected_queue: 1,
                expected_turn_notices: 0,
                expected_standby: Some(0),
            },
            Case {
                name: "standby_working_to_idle_notifies_interrupted_and_clears_flag",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "idle",
                initial_standby: Some(0),
                expected_queue: 1,
                expected_turn_notices: 0,
                expected_standby: None,
            },
            Case {
                name: "standby_auth_to_idle_keeps_unstarted_turn",
                previous: PaneState::Known {
                    activity: blocked(BlockedReason::Auth),
                },
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "idle",
                initial_standby: Some(0),
                expected_queue: 0,
                expected_turn_notices: 0,
                expected_standby: Some(0),
            },
            Case {
                name: "standby_offline_auth_to_idle_keeps_unstarted_turn",
                previous: offline(Some(blocked(BlockedReason::Auth))),
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "idle",
                initial_standby: Some(0),
                expected_queue: 0,
                expected_turn_notices: 0,
                expected_standby: Some(0),
            },
            Case {
                name: "standby_permission_to_idle_still_interrupts",
                previous: PaneState::Known {
                    activity: blocked(BlockedReason::Permission),
                },
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "idle",
                initial_standby: Some(0),
                expected_queue: 1,
                expected_turn_notices: 0,
                expected_standby: None,
            },
            Case {
                name: "standby_clean_exit_notifies_and_clears_flag",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: blocked(BlockedReason::Error),
                },
                update: StateUpdate::CleanRoleExit,
                root: "working",
                initial_standby: Some(0),
                expected_queue: 1,
                expected_turn_notices: 0,
                expected_standby: None,
            },
            Case {
                name: "standby_repeated_idle_keeps_flag",
                previous: PaneState::Known {
                    activity: Activity::Idle,
                },
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "idle",
                initial_standby: Some(0),
                expected_queue: 0,
                expected_turn_notices: 0,
                expected_standby: Some(0),
            },
            Case {
                name: "standby_offline_idle_to_idle_keeps_flag",
                previous: offline(Some(Activity::Idle)),
                next: PaneState::Known {
                    activity: Activity::Idle,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "idle",
                initial_standby: Some(0),
                expected_queue: 0,
                expected_turn_notices: 0,
                expected_standby: Some(0),
            },
            Case {
                name: "non_standby_working_to_done_enqueues",
                previous: PaneState::Known {
                    activity: Activity::Working,
                },
                next: PaneState::Known {
                    activity: Activity::Done,
                },
                update: StateUpdate::Status(Notification::Send),
                root: "done",
                initial_standby: None,
                expected_queue: 1,
                expected_turn_notices: 1,
                expected_standby: None,
            },
        ];

        for case in cases {
            let dir = tempfile::tempdir()?;
            let state = crate::control::test_state(dir.path())?;
            let pane_id = PaneId("pane:expert".into());
            let terminal = Terminal {
                machine_id: MachineId("machine:local".into()),
                hc_terminal_id: "term-1".into(),
            };
            let pane = Pane {
                id: pane_id.clone(),
                short_id: ShortId("exp1".into()),
                session_id: SessionId("session:1".into()),
                worktree_id: WorktreeId("wt:1".into()),
                name: "expert".into(),
                machine_id: terminal.machine_id.clone(),
                terminal: Some(terminal.clone()),
                role: None,
                state: case.previous,
                last_screen: None,
                current_cli_session: None,
                handoff_history: vec![],
                dispatch: None,
                current_profile_id: Some(CliProfileId("profile:a".into())),
                automatic_model: false,
                transfer_progress: None,
                seen_at: None,
            };
            {
                let mut s = state.borrow_mut();
                let tx = s.store.db.transaction()?;
                let session_row = test_session(&pane.session_id, &pane.worktree_id);
                store::put(&tx, "session", &session_row.id.0, &session_row)?;
                store::put(&tx, "pane", &pane_id.0, &pane)?;
                tx.execute(
                    "INSERT INTO pane_launches(pane,attempt,delivery,standby_boot_turn) VALUES(?1,1,?2,?3)",
                    params![pane_id.0, launch::Delivery::Complete, case.initial_standby],
                )?;
                tx.commit()?;
            }
            let watch = Watch {
                owner: Owner::Role(pane_id.clone()),
                terminal,
                short: "exp1".into(),
                root: case.root.into(),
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
            watch.apply(&state, case.next, case.update)?;
            let s = state.borrow();
            let queue: i64 = s.store.db.query_row(
                "SELECT count(*) FROM manager_queue WHERE session='session:1'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(
                queue, case.expected_queue,
                "case {}: manager_queue",
                case.name
            );
            let turn_notices: i64 = s.store.db.query_row(
                "SELECT count(*) FROM events WHERE json_extract(event,'$.kind')='notification'
                 AND json_extract(event,'$.reason.kind')='turnCompleted' AND json_extract(event,'$.paneId')=?",
                [&pane_id.0],
                |r| r.get(0),
            )?;
            assert_eq!(
                turn_notices, case.expected_turn_notices,
                "case {}: turnCompleted event",
                case.name
            );
            let standby: Option<i64> = s.store.db.query_row(
                "SELECT standby_boot_turn FROM pane_launches WHERE pane=?",
                [&pane_id.0],
                |r| r.get(0),
            )?;
            assert_eq!(
                standby, case.expected_standby,
                "case {}: standby_boot_turn",
                case.name
            );
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "pane_status_proptest.rs"]
mod proptest_pane_status;
