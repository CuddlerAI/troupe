use std::collections::BTreeMap;

use troupe_contract::domain::{PortableTeamTemplate, PublishFinding};

pub struct ScanReport {
    pub credentials: Vec<PublishFinding>,
    pub absolute_paths: Vec<PublishFinding>,
}

pub fn replace_paths(text: &str, replacements: &BTreeMap<String, String>) -> String {
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end, path) in crate::config::absolute_path_spans(text) {
        if let Some(replacement) = replacements.get(&path) {
            output.push_str(&text[cursor..start]);
            output.push_str(replacement);
            cursor = end;
        }
    }
    output.push_str(&text[cursor..]);
    output
}

pub fn scan_template(template: &PortableTeamTemplate) -> ScanReport {
    let mut report = ScanReport {
        credentials: Vec::new(),
        absolute_paths: Vec::new(),
    };
    scan_field(&mut report, "team", "name", &template.name);
    if let Some(description) = &template.description {
        scan_field(&mut report, "team", "description", description);
    }
    for role in &template.role_definitions {
        let object = format!("role:{}", role.slug);
        scan_field(&mut report, &object, "name", &role.name);
        scan_field(&mut report, &object, "instructions", &role.instructions);
    }
    for member in &template.roles {
        let object = format!("teamRole:{}", member.role_slug);
        scan_field(&mut report, &object, "overrides", &member.overrides);
        for skill in &member.skills {
            scan_field(&mut report, &object, "skill.sourceUrl", &skill.source_url);
            scan_field(&mut report, &object, "skill.name", &skill.skill);
        }
    }
    for doc in &template.docs {
        scan_field(&mut report, "team", "doc", doc);
    }
    report
}

pub fn contains_credentials(text: &str) -> bool {
    let mut findings = Vec::new();
    for line in text.lines() {
        scan_credentials(&mut findings, "", "", line, None);
        if !findings.is_empty() {
            return true;
        }
    }
    false
}

pub fn redact_template(template: &mut PortableTeamTemplate) {
    template.name = redact_text(&template.name);
    template.description = template.description.take().map(|text| redact_text(&text));
    for role in &mut template.role_definitions {
        role.name = redact_text(&role.name);
        role.instructions = redact_text(&role.instructions);
    }
    for member in &mut template.roles {
        member.overrides = redact_text(&member.overrides);
        for skill in &mut member.skills {
            skill.source_url = redact_text(&skill.source_url);
            skill.skill = redact_text(&skill.skill);
        }
    }
}

fn redact_text(text: &str) -> String {
    text.lines()
        .map(|line| {
            let mut findings = Vec::new();
            scan_credentials(&mut findings, "", "", line, None);
            if findings.is_empty() {
                line.to_owned()
            } else {
                "[REDACTED CREDENTIAL]".into()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn scan_field(report: &mut ScanReport, object: &str, field: &str, text: &str) {
    for (line_number, line) in text.lines().enumerate() {
        let line_number = Some((line_number + 1) as u32);
        scan_credentials(&mut report.credentials, object, field, line, line_number);
        for path in crate::config::absolute_paths(line) {
            report.absolute_paths.push(PublishFinding {
                kind: "absolutePath".into(),
                object: object.into(),
                field: field.into(),
                line: line_number,
                summary: redact_path(&path),
            });
        }
    }
}

fn scan_credentials(
    findings: &mut Vec<PublishFinding>,
    object: &str,
    field: &str,
    line: &str,
    line_number: Option<u32>,
) {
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
    let mut prefixes = PREFIXES.to_vec();
    prefixes.sort_by_key(|prefix| std::cmp::Reverse(prefix.len()));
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
            let Some(matched) = prefixes
                .iter()
                .find(|candidate| line[index..].starts_with(**candidate))
            else {
                offset = index + prefix.len();
                continue;
            };
            if *matched != *prefix {
                offset = index + matched.len();
                continue;
            }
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
                findings.push(PublishFinding {
                    kind: "credential".into(),
                    object: object.into(),
                    field: field.into(),
                    line: line_number,
                    summary: format!("{matched}****...****"),
                });
            }
            offset = end.max(index + matched.len());
        }
    }
    if let Some(begin) = line.find("-----BEGIN ")
        && line[begin..]
            .to_ascii_uppercase()
            .contains("PRIVATE KEY-----")
    {
        findings.push(PublishFinding {
            kind: "privateKey".into(),
            object: object.into(),
            field: field.into(),
            line: line_number,
            summary: "private-key-block".into(),
        });
    }
    let lower = line.to_ascii_lowercase();
    for auth in ["authorization: bearer", "authorization: basic"] {
        if lower.contains(auth) {
            findings.push(PublishFinding {
                kind: "authorizationHeader".into(),
                object: object.into(),
                field: field.into(),
                line: line_number,
                summary: format!("{auth}: ****...****"),
            });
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
                findings.push(PublishFinding {
                    kind: "urlCredential".into(),
                    object: object.into(),
                    field: field.into(),
                    line: line_number,
                    summary: "url-user:****@host".into(),
                });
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
                findings.push(PublishFinding {
                    kind: "sensitiveAssignment".into(),
                    object: object.into(),
                    field: field.into(),
                    line: line_number,
                    summary: format!("{key}=****...****"),
                });
            }
            offset = index + 1;
        }
    }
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

fn redact_path(path: &str) -> String {
    let mut findings = Vec::new();
    scan_credentials(&mut findings, "", "", path, None);
    if findings.is_empty() {
        return path.to_owned();
    }
    let mut output = path.to_owned();
    let mut spans = Vec::new();
    const PREFIXES: &[&str] = &[
        "github_pat_",
        "sk-proj-",
        "sk-ant-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "glpat-",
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
        while let Some(found) = path[offset..].find(prefix) {
            let index = offset + found;
            if credential_boundary(path, index) {
                let end = secret_end(path, index + prefix.len());
                spans.push((index, end));
                offset = end.max(index + prefix.len());
            } else {
                offset = index + prefix.len();
            }
        }
    }
    spans.sort_unstable_by_key(|(start, end)| (*start, std::cmp::Reverse(*end)));
    let mut selected = Vec::new();
    for (start, end) in spans {
        if selected
            .last()
            .is_some_and(|(_, previous_end)| *previous_end > start)
        {
            continue;
        }
        selected.push((start, end));
    }
    for (start, end) in selected.into_iter().rev() {
        output.replace_range(start..end, "****...****");
    }
    if output == path {
        "[REDACTED PATH]".into()
    } else {
        output
    }
}

fn secret_end(line: &str, start: usize) -> usize {
    line[start..]
        .find(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '_' | '-'))
        .map_or(line.len(), |index| start + index)
}
