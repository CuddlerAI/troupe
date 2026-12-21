use anyhow::Result;
use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
};
use troupe_contract::domain::SshConfigHost;

fn split_ssh_directive(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let boundary = trimmed.find(|c: char| c.is_ascii_whitespace() || c == '=')?;
    let key = &trimmed[..boundary];
    let rest = trimmed[boundary..].trim_start();
    let value = rest.strip_prefix('=').map_or(rest, str::trim_start).trim();
    (!key.is_empty() && !value.is_empty()).then_some((key, value))
}

fn clean_ssh_token(token: &str) -> &str {
    token
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(token)
}

fn first_ssh_value(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"').unwrap_or(rest.len());
        let inner = rest[..end].trim();
        return (!inner.is_empty()).then(|| inner.to_owned());
    }
    let token = trimmed.split_whitespace().next()?;
    if token.starts_with('#') {
        return None;
    }
    let cleaned = clean_ssh_token(token);
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

fn parse_ssh_config(content: &str) -> Vec<SshConfigHost> {
    let mut hosts: Vec<SshConfigHost> = Vec::new();
    let mut indices: HashMap<String, usize> = HashMap::new();
    let mut active: Vec<usize> = Vec::new();
    for line in content.lines() {
        let Some((key, value)) = split_ssh_directive(line) else {
            continue;
        };
        match key.to_ascii_lowercase().as_str() {
            "match" => {
                active.clear();
            }
            "host" => {
                active.clear();
                for token in value.split_whitespace() {
                    if token.starts_with('#') {
                        break;
                    }
                    let pattern = clean_ssh_token(token);
                    if pattern.is_empty() || pattern.contains(['*', '?', '!']) {
                        continue;
                    }
                    let idx = match indices.get(pattern) {
                        Some(&existing) => existing,
                        None => {
                            let next = hosts.len();
                            hosts.push(SshConfigHost {
                                host: pattern.to_owned(),
                                hostname: None,
                                user: None,
                            });
                            indices.insert(pattern.to_owned(), next);
                            next
                        }
                    };
                    if !active.contains(&idx) {
                        active.push(idx);
                    }
                }
            }
            "hostname" => {
                if let Some(val) = first_ssh_value(value) {
                    for &idx in &active {
                        if hosts[idx].hostname.is_none() {
                            hosts[idx].hostname = Some(val.clone());
                        }
                    }
                }
            }
            "user" => {
                if let Some(val) = first_ssh_value(value) {
                    for &idx in &active {
                        if hosts[idx].user.is_none() {
                            hosts[idx].user = Some(val.clone());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    hosts
}

fn list_ssh_config_from(path: &Path) -> Result<Vec<SshConfigHost>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(parse_ssh_config(&content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

pub fn list_ssh_config() -> Result<Vec<SshConfigHost>> {
    let Some(home) = env::var_os("HOME") else {
        return Ok(Vec::new());
    };
    list_ssh_config_from(&PathBuf::from(home).join(".ssh/config"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_config_parser_extracts_concrete_hosts_and_skips_wildcards_match_and_secrets() {
        let content = r#"
# Top comment
Host *
    User default-user
    IdentityFile ~/.ssh/id_secret_key
    PasswordAuthentication yes

Host gpu-box
    HostName 198.51.100.10
    User alice
    IdentityFile ~/.ssh/id_rsa_private
    ProxyCommand ssh jump nc %h %p

Host gpu-1 gpu-2 *.internal !excluded ?single # inline comment
    HostName = 203.0.113.20
    User=bob

Match host prod-* exec "test -f /tmp/x"
    HostName 10.9.9.9
    User match-user

Host gpu-box
    HostName 198.51.100.99
    User ignored-duplicate

Host "dev-mac"
    hostname "192.0.2.50"
"#;
        let hosts = parse_ssh_config(content);
        assert_eq!(
            hosts,
            vec![
                SshConfigHost {
                    host: "gpu-box".into(),
                    hostname: Some("198.51.100.10".into()),
                    user: Some("alice".into()),
                },
                SshConfigHost {
                    host: "gpu-1".into(),
                    hostname: Some("203.0.113.20".into()),
                    user: Some("bob".into()),
                },
                SshConfigHost {
                    host: "gpu-2".into(),
                    hostname: Some("203.0.113.20".into()),
                    user: Some("bob".into()),
                },
                SshConfigHost {
                    host: "dev-mac".into(),
                    hostname: Some("192.0.2.50".into()),
                    user: None,
                },
            ]
        );
        let serialized = serde_json::to_string(&hosts).unwrap();
        assert!(!serialized.contains("id_secret_key"));
        assert!(!serialized.contains("id_rsa_private"));
        assert!(!serialized.contains("ProxyCommand"));
        assert!(!serialized.contains("match-user"));
    }

    #[test]
    fn ssh_config_missing_file_returns_empty() {
        let dir = tempfile::tempdir().unwrap();
        let hosts = list_ssh_config_from(&dir.path().join("missing-config")).unwrap();
        assert!(hosts.is_empty());
    }
}
