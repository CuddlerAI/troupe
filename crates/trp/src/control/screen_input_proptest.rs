use super::super::{hot_switch, pane_status, quota};
use super::empty_input;
use proptest::prelude::*;

fn dirty_line() -> impl Strategy<Value = String> {
    (
        prop::collection::vec(any::<u8>(), 0..256),
        prop::sample::select(&["\x1b", "\x1b[", "\x1b[31;", "\x1b]7501;", "\x1b]0;\x07"]),
        prop_oneof![0..128usize, 65536usize..65568],
    )
        .prop_map(|(mut bytes, escape, padding)| {
            bytes.extend_from_slice(b"\xe2\x82");
            let text = String::from_utf8_lossy(&bytes).replace(['\r', '\n'], " ");
            format!("{}{escape}{text}", "x".repeat(padding))
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn dirty_frames_preserve_the_last_prompt_and_complete_question(
        noise in dirty_line(),
        width in 10..68usize,
    ) {
        let border = "─".repeat(width);
        for (cli, marker) in [("claude", "❯"), ("codex", "›"), ("codex", "»"), ("agy", ">")] {
            let idle = format!("{noise}\n{border}\n{marker} \n{border}");
            prop_assert!(empty_input(&idle, None, Some(cli)));
            let draft = format!("{border}\n{marker} {noise}\n{border}");
            prop_assert!(!empty_input(&draft, None, Some(cli)));
        }
        let placeholder = "Auto mode: edits & safe commands auto-approved (shift+tab to cycle)";
        let prefix = &placeholder[..width - 5];
        let clipped = format!("{border}\n> {prefix}...\n{border}");
        prop_assert_eq!(empty_input(&clipped, None, Some("agy")), prefix.len() >= 9);
        let damaged = format!("{border}\n> {prefix}{noise}...\n{border}");
        prop_assert!(!empty_input(&damaged, None, Some("agy")));

        let title = format!("Pick {noise}?");
        let option = format!("Choice {noise}!");
        let form = format!("? {title}\n› 1. {option}\n2. Other");
        let expanded = format!("{form}\nEnter submit");
        let collapsed = format!("{form}\n? 1 question · 5s\nshift+tab to answer");
        for (frame, is_collapsed) in [(&expanded, false), (&collapsed, true)] {
            let question = pane_status::codex_question_state(frame).unwrap();
            prop_assert_eq!(question.collapsed, is_collapsed);
            prop_assert_eq!(question.title.as_ref(), Some(&title));
            prop_assert_eq!(question.options.first(), Some(&option));
        }

        let echo = format!("> /model\n⎿  Model set to broken-{noise}\nplan · Gemini · High");
        prop_assert!(hot_switch::agy_screen_selection(&echo).is_none());
        prop_assert_eq!(hot_switch::model_echo_count(&echo, "agy", "gemini-high"), 0);
        let echo = format!("Model changed to wrong-{noise}\nModel changed to wanted {noise}");
        prop_assert_eq!(hot_switch::model_echo_count(&echo, "codex", "wanted"), 1);
    }

    #[test]
    fn dirty_quota_line_is_visible_only_inside_the_last_thirty_rows(noise in dirty_line()) {
        let alert = format!("quota exceeded {noise}!");
        let mut frame = format!("stale usage limit\n{alert}\n{}", "working\n".repeat(29));
        let matched = quota::screen_line(&frame);
        prop_assert_eq!(matched.as_ref(), Some(&alert));
        frame.push_str("working");
        prop_assert!(quota::screen_line(&frame).is_none());
    }

    #[test]
    fn incomplete_frames_with_interleaved_controls_are_safe_to_observe(
        pieces in prop::collection::vec(prop_oneof![
            prop::collection::vec(any::<u8>(), 0..64),
            prop::sample::select(&["\n❯ ", "\n› ", "\n» ", "\n> ", "\n──────────\n", "\n? 1 question · ",
                "\nshift+tab to answer", "\n? Title\n1. ", "\nEnter submit", "\n> /model\n⎿  Model set to ",
                "\nplan · ", "quota exceeded", "\x1b]7501;", "\x1b[" ]).prop_map(|text| text.as_bytes().to_vec()),
        ], 0..32),
    ) {
        let bytes = pieces.concat();
        let frame = String::from_utf8_lossy(&bytes);
        for cli in ["claude", "codex", "agy"] {
            empty_input(&frame, None, Some(cli));
            prop_assert!(hot_switch::model_echo_count(&frame, cli, "wanted") <= frame.lines().count());
        }
        if let Some(question) = pane_status::codex_question_state(&frame) {
            prop_assert!(!question.prompt.is_empty());
        }
        if let Some(line) = quota::screen_line(&frame) {
            prop_assert!(frame.trim_end().lines().rev().take(30).any(|row| row.trim() == line));
        }
        if let Some(model) = hot_switch::agy_screen_selection(&frame) {
            prop_assert!(!model.is_empty());
        }
    }
}
