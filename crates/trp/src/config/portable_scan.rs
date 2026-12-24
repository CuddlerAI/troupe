use std::collections::BTreeSet;

pub(crate) fn absolute_path_spans(text: &str) -> Vec<(usize, usize, String)> {
    let bytes = text.as_bytes();
    let mut paths = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let boundary = index == 0
            || (!bytes[index - 1].is_ascii_alphanumeric()
                && !matches!(
                    bytes[index - 1],
                    b'/' | b'\\' | b'.' | b':' | b'<' | b'>' | b'~' | b'_' | b'-'
                ));
        let absolute = bytes[index] == b'/' && boundary && bytes.get(index + 1) != Some(&b'/');
        let home = bytes[index] == b'~' && bytes.get(index + 1) == Some(&b'/') && boundary;
        let windows = index + 2 < bytes.len()
            && bytes[index].is_ascii_alphabetic()
            && bytes[index + 1] == b':'
            && matches!(bytes[index + 2], b'\\' | b'/')
            && boundary;
        if !absolute && !home && !windows {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len()
            && !bytes[index].is_ascii_whitespace()
            && bytes[index].is_ascii()
            && !b"`\"'<>".contains(&bytes[index])
        {
            index += 1;
        }
        let mut end = index;
        while end > start && b".,;:!?)]}".contains(&bytes[end - 1]) {
            end -= 1;
        }
        let path = &text[start..end];
        let first_component = path
            .strip_prefix('/')
            .unwrap_or(path)
            .split('/')
            .next()
            .unwrap_or("");
        if path.len() > 1
            && path != "~/"
            && !(path[1..].find('/').is_none() && is_slash_command(first_component))
        {
            paths.push((start, end, path.to_owned()));
        }
    }
    paths
}

fn is_slash_command(component: &str) -> bool {
    matches!(
        component,
        "compact"
            | "execute"
            | "help"
            | "implement"
            | "implement-spec"
            | "model"
            | "plan"
            | "review"
            | "setup"
            | "to-tickets"
            | "wayfinder"
            | "grill-with-docs"
            | "to-spec"
            | "loop"
            | "code-review"
            | "fast"
            | "karpathy-guidelines"
    )
}

pub(crate) fn absolute_paths(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut seen = BTreeSet::new();
    for (_, _, path) in absolute_path_spans(text) {
        if seen.insert(path.clone()) {
            paths.push(path);
        }
    }
    paths
}

pub(crate) fn repo_personal_paths(text: &str) -> Vec<String> {
    static PATH: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
        regex_lite::Regex::new(
            r#"(?x)(?:^|[^\w./\\~-])(
                (?:
                    /(?:Users|home)/[^/\s`"'<>;,|)]+
                    | [A-Za-z]:[\\/]
                    | \\\\[^\\/\s]+\\[^\\/\s`"'<>;,|)]+
                )
                [^\s`"'<>;,|)]*
            )"#,
        )
        .unwrap()
    });
    let mut seen = BTreeSet::new();
    PATH.captures_iter(text)
        .map(|capture| {
            capture[1]
                .trim_end_matches(['.', ':', '!', '?', ']', '}'])
                .to_owned()
        })
        .filter(|path| seen.insert(path.clone()))
        .collect()
}

pub(crate) fn contains_credentials(text: &str) -> bool {
    text.lines().any(line_has_credentials)
}

fn line_has_credentials(line: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "github_pat_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "glpat-",
        "sk-proj-",
        "sk-ant-",
        "sk-",
        "AIza",
        "xoxb-",
        "xoxp-",
        "xoxs-",
        "AKIA",
        "ASIA",
    ];
    for prefix in PREFIXES {
        let mut offset = 0;
        while offset < line.len() {
            let Some(found) = line[offset..].find(prefix) else {
                break;
            };
            let index = offset + found;
            if !credential_boundary(line, index) {
                offset = index + prefix.len();
                continue;
            }
            let matched = PREFIXES
                .iter()
                .find(|other| line[index..].starts_with(**other))
                .unwrap();
            let end = secret_end(line, index + matched.len());
            let suffix = &line[index + matched.len()..end];
            let valid = if matches!(*matched, "AKIA" | "ASIA") {
                suffix.len() == 16
                    && suffix
                        .bytes()
                        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            } else {
                suffix.len() > 3
            };
            if valid {
                return true;
            }
            offset = end.max(index + matched.len());
        }
    }
    if let Some(begin) = line.find("-----BEGIN ")
        && line[begin..]
            .to_ascii_uppercase()
            .contains("PRIVATE KEY-----")
    {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    for auth in ["authorization: bearer", "authorization: basic"] {
        if lower.contains(auth) {
            return true;
        }
    }
    for scheme in ["http://", "https://", "ssh://"] {
        let mut offset = 0;
        while let Some(found) = lower[offset..].find(scheme) {
            let start = offset + found + scheme.len();
            let end = line[start..]
                .find(['/', '?', '#', ' ', '\t'])
                .map_or(line.len(), |index| start + index);
            let authority = &line[start..end];
            if authority
                .find(':')
                .is_some_and(|colon| authority[colon + 1..].contains('@'))
            {
                return true;
            }
            offset = start;
        }
    }
    for delimiter in ['=', ':'] {
        let mut offset = 0;
        while let Some(found) = line[offset..].find(delimiter) {
            let index = offset + found;
            let Some(key) = key_name(line, index) else {
                offset = index + 1;
                continue;
            };
            let upper = key.to_ascii_uppercase();
            let explicit = upper == "API_KEY"
                || upper == "PRIVATE_KEY"
                || upper.ends_with("_TOKEN")
                || upper.ends_with("_SECRET")
                || upper.ends_with("_API_KEY")
                || upper.ends_with("_PASSWORD")
                || upper.ends_with("_PRIVATE_KEY");
            let bare = matches!(upper.as_str(), "TOKEN" | "SECRET" | "PASSWORD");
            let sensitive =
                explicit || (bare && (delimiter == '=' || bare_key_position(&line[..index], &key)));
            let value = first_value_token(&line[index + 1..]);
            let placeholder = value.is_empty()
                || value.starts_with('<')
                || value.starts_with('$')
                || value.eq_ignore_ascii_case("example")
                || value.to_ascii_lowercase().starts_with("example-");
            if sensitive && value.len() >= 8 && !placeholder {
                return true;
            }
            offset = index + 1;
        }
    }
    false
}

fn credential_boundary(line: &str, index: usize) -> bool {
    index == 0
        || line[..index]
            .chars()
            .next_back()
            .is_some_and(|character| !character.is_ascii_alphanumeric() && character != '_')
}

fn key_name(line: &str, index: usize) -> Option<String> {
    let prefix = line[..index].trim_end();
    if prefix.is_empty() {
        return None;
    }
    if let Some(quote) = prefix.chars().next_back()
        && matches!(quote, '"' | '\'')
    {
        let opening = prefix[..prefix.len() - quote.len_utf8()].rfind(quote)?;
        let key = prefix[opening + quote.len_utf8()..prefix.len() - quote.len_utf8()].trim();
        return (!key.is_empty()).then(|| key.to_owned());
    }
    let end = prefix.len();
    let start = prefix
        .char_indices()
        .rev()
        .take_while(|(_, character)| character.is_ascii_alphanumeric() || *character == '_')
        .last()
        .map_or(end, |(position, _)| position);
    (start < end).then(|| prefix[start..end].to_owned())
}

fn first_value_token(value: &str) -> &str {
    let value = value.trim_start();
    if let Some(quote) = value.chars().next()
        && matches!(quote, '"' | '\'')
    {
        let start = quote.len_utf8();
        return value[start..]
            .find(quote)
            .map_or(&value[start..], |end| &value[start..start + end]);
    }
    value
        .split(|character: char| character.is_ascii_whitespace() || matches!(character, '#' | ';'))
        .next()
        .unwrap_or("")
}

fn bare_key_position(prefix: &str, key: &str) -> bool {
    let prefix = prefix.trim();
    prefix.ends_with(['"', '\''])
        || prefix == key
        || prefix
            .strip_prefix('-')
            .is_some_and(|item| item.starts_with(char::is_whitespace) && item.trim_start() == key)
}

fn secret_end(line: &str, start: usize) -> usize {
    line[start..]
        .find(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '_' | '-'))
        .map_or(line.len(), |index| start + index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn general_scan_ignores_model_but_keeps_portability_hints() {
        assert_eq!(
            absolute_paths("/model /tmp ~/.cargo/bin /opt/tool /model/file"),
            ["/tmp", "~/.cargo/bin", "/opt/tool", "/model/file"]
        );
    }
}
