const CODEX_EMPTY_PLACEHOLDER: &str = "Ask Codex to do anything";

const AGY_MODE_PLACEHOLDERS: &[&str] = &[
    "Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
    "Plan mode: research & plan only (shift+tab to cycle)",
    "Accept-edits mode: file edits auto-approved (shift+tab to cycle)",
    "Best-of-N mode: parallel arms, /model to pick models (shift+tab to cycle)",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputPrompt {
    Codex,
    Claude,
    Agy,
}

fn prompt_line_width(text: &str) -> usize {
    2 + text.chars().count()
}

fn horizontal_rule_width(line: &str) -> Option<usize> {
    let trimmed = line.trim_end();
    let width = trimmed.chars().count();
    (width >= 10 && trimmed.chars().all(|c| c == '─')).then_some(width)
}

fn prompt_on_line<'a>(line: &'a str, cli: Option<&str>) -> Option<(InputPrompt, &'a str)> {
    match cli {
        Some("codex") => line
            .strip_prefix(['›', '»'])
            .map(|rest| (InputPrompt::Codex, rest)),
        Some("claude") => line
            .strip_prefix('❯')
            .map(|rest| (InputPrompt::Claude, rest)),
        Some("agy") => line.strip_prefix('>').map(|rest| (InputPrompt::Agy, rest)),
        _ => line
            .strip_prefix(['›', '»'])
            .map(|rest| (InputPrompt::Codex, rest))
            .or_else(|| {
                line.strip_prefix('❯')
                    .map(|rest| (InputPrompt::Claude, rest))
            })
            .or_else(|| line.strip_prefix('>').map(|rest| (InputPrompt::Agy, rest))),
    }
}

fn is_truncated_agy_placeholder(text: &str, box_width: Option<usize>) -> bool {
    let Some(prefix) = text.strip_suffix("...") else {
        return false;
    };
    let truncated_width = prompt_line_width(text);
    AGY_MODE_PLACEHOLDERS.iter().any(|placeholder| {
        if prefix.len() >= placeholder.len() || !placeholder.starts_with(prefix) {
            return false;
        }
        if let Some(width) = box_width {
            width <= prompt_line_width(placeholder)
                && prefix.len() >= 9
                && truncated_width <= width
                && truncated_width + 2 >= width
        } else {
            prefix
                .split_once(": ")
                .is_some_and(|(_, tail)| tail.trim().len() >= 4)
        }
    })
}

fn agy_empty_input(lines: &[&str], index: usize, draft: &str) -> bool {
    let open_width = index
        .checked_sub(1)
        .and_then(|i| horizontal_rule_width(lines[i]));
    let close = lines[index + 1..]
        .iter()
        .position(|line| {
            horizontal_rule_width(line)
                .is_some_and(|width| open_width.is_none_or(|expected| width == expected))
        })
        .map(|offset| index + 1 + offset);
    let has_continuation = match close {
        Some(close) => !lines[index + 1..close].is_empty(),
        None => lines[index + 1..]
            .iter()
            .any(|line| !line.trim().is_empty() && !line.starts_with("? for shortcuts")),
    };
    if has_continuation {
        return false;
    }
    if draft.is_empty() {
        return true;
    }
    let Some(text) = lines[index].trim_end().strip_prefix("> ") else {
        return false;
    };
    if AGY_MODE_PLACEHOLDERS.contains(&text) {
        return true;
    }
    let box_width = close
        .and_then(|i| horizontal_rule_width(lines[i]))
        .or(open_width);
    is_truncated_agy_placeholder(text, box_width)
}

pub fn empty_input(screen: &str, previous: Option<&str>, cli: Option<&str>) -> bool {
    let lines: Vec<_> = screen.lines().collect();
    let found = lines.iter().enumerate().rev().find_map(|(index, line)| {
        prompt_on_line(line, cli).map(|(prompt, rest)| (index, prompt, rest))
    });
    if let Some((index, prompt, rest)) = found {
        let draft = rest.trim();
        return match prompt {
            InputPrompt::Codex => draft.is_empty() || draft == CODEX_EMPTY_PLACEHOLDER,
            InputPrompt::Claude => draft.is_empty(),
            InputPrompt::Agy => agy_empty_input(&lines, index, draft),
        };
    }
    screen.trim().is_empty()
        || previous
            .is_some_and(|text| screen.trim_end().lines().next_back() == text.lines().next_back())
}
