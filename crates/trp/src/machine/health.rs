use super::*;
use semver::Version;
use std::collections::HashSet;
use std::time::Instant;
use troupe_contract::config::Cli;

const BASELINES: [(Cli, &str, &str); 3] = [
    (Cli::Claude, "CLAUDE", "2.1.331"),
    (Cli::Codex, "CODEX", "0.170.0"),
    (Cli::Agy, "AGY", "1.5.16"),
];

const HEALTH_SCRIPT: &str = include_str!("health.sh");

fn health_command(route: Option<&str>) -> Result<Command> {
    let mut cmd = hc()?;
    cmd.arg("exec");
    if let Some(route) = route {
        cmd.args(["--on", route]);
    }
    cmd.args(["--timeout", "30", "--", "sh", "-c", HEALTH_SCRIPT]);
    if route.is_some() {
        cmd.arg("trp");
    } else {
        cmd.arg("trp-control")
            .arg(crate::Paths::resolve()?.data.join("bin/trp"));
    }
    Ok(cmd)
}

pub(crate) fn valid_model_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:@/-".contains(&b))
}

fn valid_level(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(crate) fn parse_models(raw: Option<&str>) -> Vec<DiscoveredModel> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut models = Vec::new();
    for entry in raw.split(';') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let (model_part, levels_part) = entry
            .split_once('|')
            .map_or((entry, None), |(m, l)| (m, Some(l)));
        let model = model_part.trim();
        if !valid_model_id(model) || !seen.insert(model.to_owned()) {
            continue;
        }
        let mut level_seen = HashSet::new();
        let levels = levels_part
            .map(|part| {
                part.split(',')
                    .map(str::trim)
                    .filter(|l| valid_level(l) && level_seen.insert((*l).to_owned()))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        models.push(DiscoveredModel {
            model: model.to_owned(),
            levels,
        });
    }
    models
}

fn version(output: &str) -> Option<Version> {
    output
        .split_whitespace()
        .find_map(|s| Version::parse(s.trim_start_matches('v')).ok())
}

fn read_version(text: &str, minimum: Version) -> (Option<String>, VersionStatus) {
    match version(text) {
        Some(v) if v < minimum => (Some(v.to_string()), VersionStatus::BelowBaseline),
        Some(v) => (Some(v.to_string()), VersionStatus::Supported),
        None if text.is_empty() => (None, VersionStatus::Missing),
        None => (
            Some(text.chars().take(80).collect()),
            VersionStatus::Unknown,
        ),
    }
}

pub(crate) struct HealthProbe {
    hc_version: Option<String>,
    hc_version_status: VersionStatus,
    trp_version: Option<String>,
    cli_health: Vec<CliHealth>,
    tools: Vec<ToolRequirement>,
}

impl HealthProbe {
    pub(super) fn apply(self, machine: &mut Machine) -> Vec<ToolRequirement> {
        let Self {
            hc_version,
            hc_version_status,
            trp_version,
            cli_health,
            tools,
        } = self;
        machine.hc_version = hc_version;
        machine.hc_version_status = hc_version_status;
        machine.trp_version = trp_version;
        machine.cli_health = cli_health;
        tools
    }
}

fn parse_probe(machine: &Machine, data: &str) -> Result<HealthProbe> {
    let mut lines = data.lines();
    let mut row = |key: &str| -> Result<Vec<&str>> {
        let fields: Vec<_> = lines
            .next()
            .context("incomplete health response")?
            .split('\t')
            .collect();
        ensure!(
            fields.first() == Some(&key) && fields.len() >= 2,
            "invalid health response"
        );
        Ok(fields)
    };
    let cli_version = row("hc")?[1];
    let hc_version = match machine.address {
        MachineAddress::Control {} => machine.hc_version.as_deref().unwrap_or(cli_version),
        _ => cli_version,
    };
    let (hc_version, hc_version_status) = read_version(hc_version, Version::parse(HC_MIN)?);
    let mut required = vec![];
    if !matches!(hc_version_status, VersionStatus::Supported) {
        required.push(ToolRequirement {
            tool: Tool::Hc,
            current_version: hc_version.clone(),
            minimum_version: HC_MIN.into(),
        });
    }
    let trp = version(row("trp")?[1]).map(|v| v.to_string());
    let expected = crate::build_info::version();
    if trp.as_deref() != Some(&expected) {
        required.push(ToolRequirement {
            tool: Tool::Trp,
            current_version: trp.clone(),
            minimum_version: expected,
        });
    }
    let mut health = vec![];
    for (cli, key, default) in BASELINES {
        let minimum = env::var(format!("TROUPE_{key}_BASELINE")).unwrap_or_else(|_| default.into());
        let fields = row(&key.to_ascii_lowercase())?;
        let (version, version_status) = read_version(fields[1], Version::parse(&minimum)?);
        let login = match fields.get(2).copied() {
            Some("loggedIn") => LoginStatus::LoggedIn,
            Some("loggedOut") => LoginStatus::LoggedOut,
            _ => LoginStatus::Unknown,
        };
        let models = if matches!(login, LoginStatus::LoggedIn) {
            parse_models(fields.get(3).copied())
        } else {
            Vec::new()
        };
        let mut profiles = Vec::new();
        if cli == Cli::Codex
            && let Some(names) = fields.get(4)
        {
            profiles.extend(
                names
                    .split(',')
                    .filter(|name| crate::config::cli_flags::valid_codex_profile(name))
                    .map(str::to_owned),
            );
            profiles.sort_unstable();
            profiles.dedup();
        }
        health.push(CliHealth {
            cli,
            version,
            version_status,
            login,
            models,
            profiles,
        });
    }
    Ok(HealthProbe {
        hc_version,
        hc_version_status,
        trp_version: trp,
        cli_health: health,
        tools: required,
    })
}

#[cfg(test)]
fn apply_probe(machine: &mut Machine, data: &str) -> Result<Vec<ToolRequirement>> {
    Ok(parse_probe(machine, data)?.apply(machine))
}

pub(super) async fn probe(machine: &Machine, route: Option<&str>) -> Result<HealthProbe> {
    let out = run(&mut health_command(route)?).await?;
    ensure!(
        out.status.success(),
        "health check failed on {}",
        route.unwrap_or("control server")
    );
    let data = std::str::from_utf8(&out.stdout)?;
    parse_probe(machine, data)
}

pub(crate) fn parse_test_model_output(stdout: &str, latency_ms: u64) -> TestModelResult {
    for line in stdout.lines().rev() {
        let line = line.trim();
        if let Some(detail) = line.strip_prefix("OK\t") {
            return TestModelResult {
                ok: true,
                latency_ms,
                detail: Some(detail.trim().to_owned()),
            };
        }
        if let Some(detail) = line.strip_prefix("FAIL\t") {
            return TestModelResult {
                ok: false,
                latency_ms,
                detail: Some(detail.trim().to_owned()),
            };
        }
    }
    TestModelResult {
        ok: false,
        latency_ms,
        detail: Some("unexpected probe output".into()),
    }
}

pub async fn test_model(
    route: Option<&str>,
    cli: &Cli,
    model: &str,
    reasoning: Option<&str>,
    flags: crate::config::cli_flags::ValidatedFlags<'_>,
) -> TestModelResult {
    let cli_name = match cli {
        Cli::Claude => "claude",
        Cli::Codex => "codex",
        Cli::Agy => "agy",
    };
    let mut cmd = match health_command(route) {
        Ok(command) => command,
        Err(error) => {
            return TestModelResult {
                ok: false,
                latency_ms: 0,
                detail: Some(error.to_string()),
            };
        }
    };
    cmd.args([cli_name, model]).args(flags.codex_profile);
    let started = Instant::now();
    let outcome = time::timeout(Duration::from_secs(45), cmd.output()).await;
    let latency_ms = started.elapsed().as_millis() as u64;
    let output = match outcome {
        Ok(Ok(output)) => output,
        Ok(Err(_)) => {
            return TestModelResult {
                ok: false,
                latency_ms,
                detail: Some("failed to run hc exec".into()),
            };
        }
        Err(_) => {
            return TestModelResult {
                ok: false,
                latency_ms,
                detail: Some("model probe timed out".into()),
            };
        }
    };
    if !output.status.success() {
        return TestModelResult {
            ok: false,
            latency_ms,
            detail: Some("hc exec failed".into()),
        };
    }
    let Ok(stdout) = std::str::from_utf8(&output.stdout) else {
        return TestModelResult {
            ok: false,
            latency_ms,
            detail: Some("invalid probe output".into()),
        };
    };
    let mut result = parse_test_model_output(stdout, latency_ms);
    if result.ok
        && let Some(tier) = reasoning.map(str::trim).filter(|t| !t.is_empty())
        && valid_level(tier)
    {
        result.detail = Some(match result.detail {
            Some(detail) => format!("{detail} (reasoning: {tier})"),
            None => format!("reasoning: {tier}"),
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, process::Command};
    use troupe_contract::config::MachineConfig;

    fn sample_machine() -> Machine {
        new(
            MachineId("machine:test".into()),
            NewMachine {
                address: MachineAddress::Ssh {
                    host: "worker".into(),
                },
                config: MachineConfig {
                    name: "Worker".into(),
                    can_sleep: false,
                    profile_id: None,
                },
            },
        )
    }

    fn write_script(path: &std::path::Path, body: &str) {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[cfg(target_os = "linux")]
    fn probe_under_pty(
        home: &std::path::Path,
        shell: &std::path::Path,
        path: &std::ffi::OsStr,
        args: &[&str],
    ) -> std::process::Output {
        Command::new("python3.11")
            .args(["-c", "import os, pty, sys\nos.environ['PATH'] = sys.argv[1]\nsys.exit(os.waitstatus_to_exitcode(pty.spawn(sys.argv[2:])))"])
            .arg(path)
            .args(["/bin/sh", "-c", HEALTH_SCRIPT, "trp"])
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", home)
            .env("TMPDIR", home)
            .env("SHELL", shell)
            .output()
            .unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn interactive_shell_environment_is_loaded_under_a_controlling_terminal() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let tools = dir.path().join("tools");
        let cli = dir.path().join("login tools");
        fs::create_dir(&tools).unwrap();
        fs::create_dir(&cli).unwrap();
        for tool in ["awk", "head", "mktemp", "rm", "sort", "tail", "tr"] {
            symlink(format!("/usr/bin/{tool}"), tools.join(tool)).unwrap();
        }
        let login_shell = dir.path().join("login-shell");
        write_script(
            &login_shell,
            "#!/bin/sh\nexec /bin/bash --noprofile --rcfile \"$HOME/probe.rc\" -ic \"$2\"\n",
        );
        fs::write(
            dir.path().join("probe.rc"),
            "export PATH=\"$HOME/login tools:$PATH\" HTTPS_PROXY=http://tty.fixture\n",
        )
        .unwrap();
        write_script(
            &cli.join("claude"),
            r#"#!/bin/sh
if ( : </dev/tty ) 2>/dev/null; then exit 1; fi
[ "$HTTPS_PROXY" = http://tty.fixture ] || exit 1
if [ "$1" = --version ]; then echo 2.1.331; else echo '{"loggedIn":true}'; fi
"#,
        );
        let mut results = Vec::new();
        for available in [None, Some("timeout"), Some("setsid")] {
            if let Some(tool) = available {
                symlink(format!("/usr/bin/{tool}"), tools.join(tool)).unwrap();
            }
            let output = probe_under_pty(
                dir.path(),
                &login_shell,
                tools.as_os_str(),
                &["claude", "fixture"],
            );
            assert!(output.status.success(), "{output:?}");
            results.push(String::from_utf8(output.stdout).unwrap().trim().to_owned());
        }
        assert_eq!(
            results, ["OK\tclaude 2.1.331 ready"; 3],
            "health.sh must start the interactive shell in a separate session under a controlling terminal to avoid SIGTTIN during environment capture"
        );
    }

    #[test]
    fn empty_control_status_version_uses_the_probed_hc_version() {
        let mut machine = sample_machine();
        machine.address = MachineAddress::Control {};
        set_control_identity(
            &mut machine,
            &serde_json::json!({"core":{"id":"local"}, "version":""}),
        )
        .unwrap();
        apply_probe(
            &mut machine,
            "hc\t0.1.22\ntrp\t0.1.0\nclaude\t\ncodex\t\nagy\t\n",
        )
        .unwrap();
        assert_eq!(
            machine.hc_version.as_deref(),
            Some("0.1.22"),
            "Use the probed local hc version if the Control status version is empty"
        );
        assert!(matches!(
            machine.hc_version_status,
            VersionStatus::Supported
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn health_and_model_test_run_shell_functions_under_a_controlling_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let startup = r#"sleep 4 &
printf 'startup-credential\n'
printf 'startup-credential\n' >&2
wrap() {
    if ( : </dev/tty ) 2>/dev/null; then return 1; fi
    printf '%s\n' 'http://user:fixture-password@function.fixture' 'repeated-fixture-value'
    if [ "$2" = models ]; then printf '%s\n' function.fixture:8080; fi
    HTTPS_PROXY=http://function.fixture "$HOME/agent" "$@"
}
claude() { wrap claude "$@"; }
codex() { wrap codex "$@"; }
agy() { wrap agy "$@"; }
"#;
        fs::write(dir.path().join(".bashrc"), startup).unwrap();
        write_script(
            &dir.path().join("agent"),
            r#"#!/bin/sh
[ "$HTTPS_PROXY" = http://function.fixture ] || exit 1
case "$*" in
    *--version) echo 2.1.331 ;;
    'claude auth status') echo '{"loggedIn":true}' ;;
    'codex -c check_for_update_on_startup=false login status') echo 'Logged in' >&2 ;;
    'agy models') echo 'fixture-model' ;;
    *) exit 1 ;;
esac
"#,
        );
        let run = |args: &[&str]| {
            let start = Instant::now();
            let output = probe_under_pty(
                dir.path(),
                "/bin/bash".as_ref(),
                "/usr/bin:/bin".as_ref(),
                args,
            );
            assert!(output.status.success());
            assert!(output.stderr.is_empty());
            let stdout = String::from_utf8(output.stdout)
                .unwrap()
                .replace("\r\n", "\n");
            let elapsed = start.elapsed();
            assert!(
                elapsed < Duration::from_secs(6)
                    && !stdout.contains("startup-credential")
                    && !stdout.contains("function.fixture")
                    && !stdout.contains("repeated-fixture-value"),
                "elapsed={elapsed:?}, stdout={stdout:?}"
            );
            stdout
        };
        let stdout = run(&[]);
        assert_eq!(stdout.lines().count(), 5);
        let mut machine = sample_machine();
        apply_probe(&mut machine, &stdout).unwrap();
        assert!(
            machine
                .cli_health
                .iter()
                .all(|cli| matches!(cli.login, LoginStatus::LoggedIn))
        );
        assert_eq!(machine.cli_health[2].models.len(), 1);
        assert_eq!(machine.cli_health[2].models[0].model, "fixture-model");
        assert_eq!(
            run(&["agy", "fixture-model"]),
            "OK\tagy 2.1.331 model fixture-model available\n"
        );
        fs::write(
            dir.path().join(".bash_profile"),
            "login_proxy=fixture\n. \"$HOME/.bashrc\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join(".bashrc"),
            format!("{startup}\nagy() {{ [ \"$login_proxy\" = fixture ] && wrap agy \"$@\"; }}\n"),
        )
        .unwrap();
        assert_eq!(
            run(&["agy", "fixture-model"]),
            "OK\tagy 2.1.331 model fixture-model available\n"
        );
        write_script(
            &dir.path().join("agent"),
            r#"#!/bin/sh
case "$*" in
    'agy --version') echo 2.1.331 ;;
    'agy models') printf 'preamble-only\nfixture-one\tFirst model\navailable-two:2\tSecond model\nfooter-only\n' ;;
esac
"#,
        );
        let stdout = run(&[]);
        assert_eq!(
            stdout.lines().last().unwrap(),
            "agy\t2.1.331\tloggedIn\tfixture-one;available-two:2"
        );
    }

    #[test]
    fn parses_health_with_discovered_models_and_legacy_three_column_output() {
        let mut modern = sample_machine();
        let data = format!(
            "hc\t0.1.22\ntrp\t{}\nclaude\t2.1.331\tloggedIn\tclaude-opus-4-6|medium,high,max;claude-sonnet-4-6|medium,high\ncodex\t0.170.0\tloggedIn\tgpt-6.2-astra|low,high,high;gpt-6.2-astra|max\nagy\t1.5.16\tloggedIn\tgemini-4-neon-high;gemini-4-neon-xhigh;gemini-4-neon-high\n",
            crate::build_info::version()
        );
        let required = apply_probe(&mut modern, &data).unwrap();
        assert!(required.is_empty());
        assert_eq!(
            modern.cli_health[0].models,
            vec![
                DiscoveredModel {
                    model: "claude-opus-4-6".into(),
                    levels: vec!["medium".into(), "high".into(), "max".into()],
                },
                DiscoveredModel {
                    model: "claude-sonnet-4-6".into(),
                    levels: vec!["medium".into(), "high".into()],
                },
            ]
        );
        assert_eq!(
            modern.cli_health[1].models,
            vec![DiscoveredModel {
                model: "gpt-6.2-astra".into(),
                levels: vec!["low".into(), "high".into()],
            }]
        );
        assert_eq!(
            modern.cli_health[2].models,
            vec![
                DiscoveredModel {
                    model: "gemini-4-neon-high".into(),
                    levels: vec![],
                },
                DiscoveredModel {
                    model: "gemini-4-neon-xhigh".into(),
                    levels: vec![],
                },
            ]
        );

        let mut legacy = sample_machine();
        let old_data = format!(
            "hc\t0.1.22\ntrp\t{}\nclaude\t2.1.331\tloggedIn\ncodex\t0.170.0\tloggedOut\nagy\t1.5.16\tunknown\n",
            crate::build_info::version()
        );
        let required = apply_probe(&mut legacy, &old_data).unwrap();
        assert!(required.is_empty());
        assert!(legacy.cli_health.iter().all(|h| h.models.is_empty()));

        let mut malformed = sample_machine();
        let bad_models = format!(
            "hc\t0.1.22\ntrp\t{}\nclaude\t2.1.331\tloggedIn\t[not-valid-json\ncodex\t0.170.0\tloggedIn\t!!!;???\nagy\t1.5.16\tloggedOut\tgemini-4-neon-high\n",
            crate::build_info::version()
        );
        let required = apply_probe(&mut malformed, &bad_models).unwrap();
        assert!(required.is_empty());
        assert!(malformed.cli_health.iter().all(|h| h.models.is_empty()));
    }

    #[test]
    fn parse_probe_filters_codex_profiles_and_clears_them_on_legacy_rows() {
        let mut machine = sample_machine();
        let row = |extra: &str| {
            format!(
                "hc\t0.1.22\ntrp\t0.1.1\nclaude\t2.1.331\tloggedIn\tmodel\tignored\ncodex\t0.178.0\tloggedIn\tmodel{extra}\nagy\t1.5.16\tloggedIn\tmodel\tignored\n"
            )
        };
        let longest = "z".repeat(64);
        let profiles = format!(
            "\twork,dev_1-2,dev_1.2,a.b,.hidden,work,-bad,../bad,a/b,a\\b,a..b, bad,é,,{longest}z,{longest}"
        );
        apply_probe(&mut machine, &row(&profiles)).unwrap();
        let health = serde_json::to_value(&machine.cli_health).unwrap();
        assert_eq!(
            health[1]["profiles"],
            serde_json::json!(["dev_1-2", "work", longest]),
            "Codex profile names require 1 to 64 ASCII letters, digits, underscores or hyphens with no leading hyphen"
        );
        assert!(health[0].get("profiles").is_none() && health[2].get("profiles").is_none());
        for extra in ["", "\t"] {
            apply_probe(&mut machine, &row(extra)).unwrap();
            let codex = serde_json::to_value(&machine.cli_health[1]).unwrap();
            assert!(codex.get("profiles").is_none());
            assert_eq!(codex["models"][0]["model"], "model");
        }
    }

    #[test]
    fn health_script_discovers_only_readable_codex_profiles_and_top_level_models() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let configs = home.join("custom codex");
        fs::create_dir(&configs).unwrap();
        write_script(
            &home.join("codex"),
            r#"#!/bin/sh
case "$*" in
    *--version) echo 0.178.0 ;;
    *"false login status") echo 'Logged in' ;;
    *"false -p work mcp list") exit 0 ;;
    *) exit 1 ;;
esac
"#,
        );
        fs::write(configs.join("config.toml"), "model = 'base'\n").unwrap();
        fs::write(
            configs.join("work.config.toml"),
            "model = 'custom/v1'\nmodel_reasoning_effort = \"deep\" # note\n[model_providers.private]\nmodel = 'private-model'\n",
        ).unwrap();
        fs::write(
            configs.join("dev_2-0.config.toml"),
            "model = 'base'\nmodel_reasoning_effort = 'extra'\n",
        )
        .unwrap();
        fs::write(configs.join("empty.config.toml"), "model = 'bad model'\n").unwrap();
        for (name, model) in [(".hidden", "hidden-model"), ("._work", "appledouble-model")] {
            fs::write(
                configs.join(format!("{name}.config.toml")),
                format!("model = '{model}'\n"),
            )
            .unwrap();
        }
        for name in [
            "-bad",
            "bad..name",
            "dev_1.2",
            "a.b",
            "bad name",
            "é",
            &"a".repeat(65),
        ] {
            fs::write(
                configs.join(format!("{name}.config.toml")),
                "model = 'invalid-file'",
            )
            .unwrap();
        }
        fs::create_dir(configs.join("dir.config.toml")).unwrap();
        std::os::unix::fs::symlink("missing", configs.join("broken.config.toml")).unwrap();
        fs::write(configs.join("target.toml"), "model = 'linked-model'\n").unwrap();
        std::os::unix::fs::symlink("target.toml", configs.join("linked.config.toml")).unwrap();
        let unreadable = configs.join("unreadable.config.toml");
        if !rustix::process::geteuid().is_root() {
            fs::write(&unreadable, "model = 'unreadable-model'\n").unwrap();
            fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
        }
        let mut probe = Command::new("sh");
        probe
            .args(["-c", HEALTH_SCRIPT, "trp-control", "/missing/trp"])
            .env_clear()
            .env("HOME", home)
            .env("TMPDIR", home)
            .env("CODEX_HOME", &configs)
            .env("SHELL", "/bin/false")
            .env("PATH", format!("{}:/usr/bin:/bin", home.display()));
        let output = probe.output();
        if !rustix::process::geteuid().is_root() {
            fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let output = output.unwrap();
        assert!(output.status.success() && output.stderr.is_empty());
        let stdout = String::from_utf8(output.stdout).unwrap();
        let line = stdout.lines().find(|l| l.starts_with("codex\t")).unwrap();
        assert!(
            !line.contains(".hidden")
                && !line.contains("._work")
                && !line.contains("hidden-model")
                && !line.contains("appledouble-model"),
            "Skip hidden .*.config.toml files and their models during Codex profile discovery"
        );
        assert!(
            !line.contains("unreadable"),
            "Skip unreadable files before probing and omit their profiles and models"
        );
        assert_eq!(
            line.split('\t').nth(4),
            Some("dev_2-0,empty,linked,work"),
            "Discover readable files and symlinks to readable files with valid dot-free names only"
        );
        assert!(
            !stdout.contains("private")
                && !stdout.contains("invalid-file")
                && !stdout.contains("bad model")
        );
        let mut machine = sample_machine();
        apply_probe(&mut machine, &stdout).unwrap();
        let codex = serde_json::to_value(&machine.cli_health[1]).unwrap();
        assert_eq!(
            codex["profiles"],
            serde_json::json!(["dev_2-0", "empty", "linked", "work"]),
            "CliHealth.profiles must contain only valid readable visible Codex configurations"
        );
        let models = &machine.cli_health[1].models;
        assert!(
            models.iter().any(|m| m.model == "linked-model"),
            "Discover top-level models through valid symlinks"
        );
        assert!(
            !models.iter().any(|m| matches!(
                m.model.as_str(),
                "hidden-model" | "appledouble-model" | "unreadable-model"
            )),
            "CliHealth.models must exclude models from hidden or unreadable files"
        );
        assert_eq!(models[0].model, "base");
        assert!(models[0].levels.iter().any(|l| l == "extra"));
        let custom = models.iter().find(|m| m.model == "custom/v1").unwrap();
        assert!(custom.levels.iter().any(|l| l == "deep"));
        assert!(models.iter().any(|m| m.model == "gpt-5.4"));
        let tested = probe.args(["codex", "custom/v1", "work"]).output().unwrap();
        assert_eq!(tested.stdout, b"OK\tcodex 0.178.0 ready (profile: work)\n");
    }

    #[test]
    fn health_script_discovers_models_without_leaking_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let nvm = dir.path().join(".nvm/versions/node");
        let node_latest = nvm.join("v22.10.0/bin");
        let node_older = nvm.join("v22.9.0/bin");
        let profile_bin = dir.path().join("profile tools");
        for path in [&node_latest, &node_older, &profile_bin] {
            fs::create_dir_all(path).unwrap();
        }
        fs::write(
            dir.path().join(".bashrc"),
            r#"echo startup-secret
echo startup-secret >&2
export PATH="$HOME/profile tools:$PATH" https_proxy='http://fixture:password=a@proxy'
export UNRELATED_SECRET=account
"#,
        )
        .unwrap();
        fs::write(
            dir.path().join(".bash_profile"),
            "export HTTP_PROXY=http://login.fixture\n",
        )
        .unwrap();
        write_script(&node_older.join("codex"), "#!/bin/sh\nexit 1\n");
        let codex_home = dir.path().join(".codex");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(&codex_home).unwrap();
        write_script(
            &bin.join("bash"),
            r#"#!/bin/sh
case "$1" in
    -lic) rc="$HOME/.bash_profile" ;;
    -ic) rc="$HOME/.bashrc" ;;
esac
exec /bin/bash --noprofile --rcfile "$rc" -ic "$2"
"#,
        );
        fs::write(
            codex_home.join("config.toml"),
            "model = \"gpt-6.2-astra\" # default\nmodel_reasoning_effort = 'thorough'\napi_key = \"sk-secret-value\"\n[auth]\ntoken = \"top-secret-token\"\nmodel = \"wrong-section-model\"\n",
        )
        .unwrap();
        write_script(
            &bin.join("herdr-core"),
            "#!/bin/sh\necho 'herdr-core 0.1.22'\n",
        );
        write_script(
            &bin.join("trp"),
            &format!("#!/bin/sh\necho 'trp {}'\n", crate::build_info::version()),
        );
        write_script(
            &bin.join("claude"),
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '2.1.331'; exit 0; fi\necho '{\"loggedIn\":true,\"email\":\"hidden@example.com\"}'\n",
        );
        write_script(
            &node_latest.join("codex"),
            "#!/bin/sh\ncase \" $* \" in\n  *' --version '*) echo 'codex-cli 0.170.0' ;;\n  *' login status '*) echo 'Logged in using ChatGPT' >&2 ;;\nesac\n",
        );
        write_script(
            &profile_bin.join("agy"),
            "#!/bin/sh\n[ \"$HTTP_PROXY\" = 'http://login.fixture' ] && [ \"$https_proxy\" = 'http://fixture:password=a@proxy' ] && [ -z \"$UNRELATED_SECRET\" ] || exit 1\nif [ \"$1\" = --version ]; then echo '1.5.16'; exit 0; fi\nprintf 'Fetching available models...\\n' >&2\nprintf '\\rFetching...\\rgemini-4-neon-high\\tGemini 4 Neon (High)\\nMODEL\\tNAME\\n---\\t---\\ngemini-4-neon-high\\tDuplicate\\nclaude-opus-5-5-high\\tClaude Opus 5.5 (High)\\n\\n'\n",
        );
        let run_probe = |args: &[&str]| {
            Command::new("sh")
                .args(["-c", HEALTH_SCRIPT, "trp"])
                .args(args)
                .env_clear()
                .env("SHELL", bin.join("bash"))
                .env("HTTP_PROXY", "http://inherited.fixture")
                .env("https_proxy", "http://inherited.fixture")
                .env("TMPDIR", dir.path())
                .env("HOME", dir.path())
                .env("CODEX_HOME", &codex_home)
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .output()
                .unwrap()
        };
        let out = run_probe(&[]);
        assert!(out.stderr.is_empty());
        for (cli, model) in [("agy", "gemini-4-neon-high"), ("codex", "gpt-6.2-astra")] {
            let test = run_probe(&[cli, model]);
            assert!(test.stderr.is_empty());
            let detail = String::from_utf8(test.stdout).unwrap();
            assert!(detail.starts_with("OK\t"), "{detail}");
            assert!(!detail.contains("password=a") && !detail.contains("startup-secret"));
        }
        assert!(out.status.success(), "{:?}", out);
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(!stdout.contains("password=a") && !stdout.contains("startup-secret"));
        assert!(!stdout.contains("sk-secret-value"), "{stdout}");
        assert!(!stdout.contains("top-secret-token"), "{stdout}");
        assert!(!stdout.contains("hidden@example.com"), "{stdout}");
        assert!(!stdout.contains("wrong-section-model"), "{stdout}");
        let mut machine = sample_machine();
        let required = apply_probe(&mut machine, &stdout).unwrap();
        assert!(required.is_empty());
        assert_eq!(machine.cli_health[0].models.len(), 3);
        assert_eq!(machine.cli_health[0].models[0].model, "claude-opus-4-6");
        assert_eq!(
            machine.cli_health[0].models[0].levels,
            vec!["medium", "high", "max"]
        );
        assert_eq!(machine.cli_health[1].models[0].model, "gpt-6.2-astra");
        assert_eq!(
            machine.cli_health[1].models[0].levels,
            vec!["low", "medium", "high", "xhigh", "max", "ultra", "thorough"]
        );
        assert!(
            machine.cli_health[1]
                .models
                .iter()
                .any(|m| m.model == "gpt-5.4")
        );
        assert_eq!(
            machine.cli_health[2].models,
            vec![
                DiscoveredModel {
                    model: "gemini-4-neon-high".into(),
                    levels: vec![],
                },
                DiscoveredModel {
                    model: "claude-opus-5-5-high".into(),
                    levels: vec![],
                },
            ]
        );
    }

    #[test]
    fn test_model_reports_missing_codex_before_missing_profile() {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            "command() {{ if [ \"$*\" = '-v codex' ]; then return 1; fi; builtin command \"$@\"; }}\n{HEALTH_SCRIPT}"
        );
        let out = Command::new("/bin/bash")
            .args(["-c", &script, "trp", "codex", "model", "missing"])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("SHELL", "/bin/false")
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        assert_eq!(
            out.stdout, b"FAIL\tcodex not installed\n",
            "Report missing Codex before checking profile files"
        );
    }

    #[test]
    fn test_model_rejects_version_output_from_a_timed_out_cli() {
        let dir = tempfile::tempdir().unwrap();
        write_script(
            &dir.path().join("codex"),
            "#!/bin/sh\ncase \" $* \" in *' --version '*) echo 1.2.3; exec sleep 60 ;; *) echo 'Logged in' ;; esac\n",
        );
        let out = Command::new("sh")
            .args([
                "-c",
                &HEALTH_SCRIPT.replace("run_cli 5 ", "run_cli 1 "),
                "trp",
                "codex",
                "gpt-5.4",
            ])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("SHELL", "/bin/false")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"FAIL\tcodex version check failed\n");
    }

    fn probe_codex(
        home: &std::path::Path,
        shell: &std::path::Path,
        path: &std::ffi::OsStr,
    ) -> String {
        let out = Command::new("/bin/sh")
            .args(["-c", HEALTH_SCRIPT, "trp", "codex", "gpt-5.4"])
            .env_clear()
            .env("HOME", home)
            .env("TMPDIR", home)
            .env("SHELL", shell)
            .env("PATH", path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn codex_uses_node_from_the_interactive_shell_path() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let active = home.join(".nvm/versions/node/v22.17.1/bin");
        fs::create_dir_all(&active).unwrap();
        fs::write(
            home.join(".bashrc"),
            "export PATH=\"$HOME/.nvm/versions/node/v22.17.1/bin:$PATH\"\n",
        )
        .unwrap();
        write_script(
            &home.join("bash"),
            "#!/bin/sh\nif [ \"$1\" = -ic ]; then . \"$HOME/.bashrc\"; fi\nexec /bin/sh -c \"$2\"\n",
        );
        write_script(&active.join("codex"), "#!/usr/bin/env node\n");
        write_script(
            &active.join("node"),
            "#!/bin/sh\ncase \" $* \" in *' --version '*) echo 1.2.3 ;; *) echo 'Logged in' ;; esac\n",
        );
        write_script(&home.join("node"), "#!/bin/sh\nexit 1\n");
        let path = env::join_paths([
            home,
            std::path::Path::new("/usr/bin"),
            std::path::Path::new("/bin"),
        ])
        .unwrap();
        let result = probe_codex(home, &home.join("bash"), &path);
        assert_eq!(
            result, "OK\tcodex 1.2.3 ready\n",
            "Prefer Node selected by the interactive shell over older versions in the initial PATH"
        );
    }

    #[test]
    fn codex_falls_back_to_an_older_installed_nvm_bin() {
        let dir = tempfile::tempdir().unwrap();
        let nodes = dir.path().join(".nvm/versions/node");
        fs::create_dir_all(nodes.join("v24.0.0/bin")).unwrap();
        for (version, release) in [("v22.9.0", "1.2.0"), ("v22.17.1", "1.2.3")] {
            let bin = nodes.join(version).join("bin");
            fs::create_dir_all(&bin).unwrap();
            write_script(
                &bin.join("codex"),
                &format!(
                    "#!/bin/sh\ncase \" $* \" in *' --version '*) echo {release} ;; *) echo 'Logged in' ;; esac\n"
                ),
            );
        }
        let result = probe_codex(dir.path(), "/bin/false".as_ref(), "/usr/bin:/bin".as_ref());
        assert_eq!(
            result, "OK\tcodex 1.2.3 ready\n",
            "Search all nvm bin directories in descending version order when a newer version lacks the CLI"
        );
    }

    #[test]
    fn gtimeout_is_discovered_in_supplemented_tool_directories() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let bin = home.join(".local/bin");
        fs::create_dir_all(&bin).unwrap();
        for tool in ["mktemp", "rm", "awk", "sort", "tail", "head", "tr"] {
            std::os::unix::fs::symlink(format!("/usr/bin/{tool}"), home.join(tool)).unwrap();
        }
        write_script(
            &bin.join("gtimeout"),
            "#!/bin/sh\nprintf '%s\\n' \"$3\" >> \"$HOME/limits\"\nshift 3\nexec \"$@\"\n",
        );
        write_script(
            &bin.join("codex"),
            "#!/bin/sh\ncase \" $* \" in *' --version '*) echo 1.2.3 ;; *) echo 'Logged in' ;; esac\n",
        );
        let result = probe_codex(home, "/bin/false".as_ref(), home.as_os_str());
        assert_eq!(result, "OK\tcodex 1.2.3 ready\n");
        assert_eq!(
            fs::read_to_string(home.join("limits")).unwrap_or_default(),
            "3\n5\n8\n",
            "Use gtimeout from supplemental directories to bound shell startup and CLI probes"
        );
    }

    #[test]
    fn stalled_cli_checks_leave_other_health_results_available() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join(".bashrc"),
            "claude() { if [ \"$1\" = --version ]; then echo 1.2.3; else sleep 60; fi; }\n",
        )
        .unwrap();
        write_script(
            &dir.path().join("agy"),
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '1.2.3'; else exec sleep 60; fi\n",
        );
        write_script(
            &dir.path().join("codex"),
            "#!/bin/sh\ncase \" $* \" in *' --version '*) echo 1.2.3 ;; *) echo 'Logged in' >&2 ;; esac\n",
        );
        let start = Instant::now();
        let out = Command::new("sh")
            .args([
                "-c",
                &HEALTH_SCRIPT
                    .replace("run_cli 8 ", "run_cli 1 ")
                    .replace("run_cli 15 ", "run_cli 1 "),
            ])
            .env_clear()
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("SHELL", "/bin/bash")
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .output()
            .unwrap();
        assert!(out.status.success() && start.elapsed() < Duration::from_secs(30));
        let mut machine = sample_machine();
        apply_probe(&mut machine, std::str::from_utf8(&out.stdout).unwrap()).unwrap();
        assert_eq!(machine.cli_health[0].version.as_deref(), Some("1.2.3"));
        assert!(matches!(machine.cli_health[0].login, LoginStatus::Unknown));
        assert!(matches!(machine.cli_health[1].login, LoginStatus::LoggedIn));
        assert!(matches!(machine.cli_health[2].login, LoginStatus::Unknown));
    }

    #[test]
    fn parse_test_model_output_handles_ok_fail_and_unexpected() {
        let ok = parse_test_model_output("OK\tcodex 0.170.0 ready\n", 42);
        assert!(ok.ok);
        assert_eq!(ok.latency_ms, 42);
        assert_eq!(ok.detail.as_deref(), Some("codex 0.170.0 ready"));

        let fail = parse_test_model_output("FAIL\tmodel missing\n", 15);
        assert!(!fail.ok);
        assert_eq!(fail.latency_ms, 15);
        assert_eq!(fail.detail.as_deref(), Some("model missing"));

        let bad = parse_test_model_output("random output", 7);
        assert!(!bad.ok);
        assert_eq!(bad.detail.as_deref(), Some("unexpected probe output"));
    }

    #[test]
    fn agy_health_and_test_model_ignore_stderr_warnings_and_table_headers() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        write_script(
            &bin.join("herdr-core"),
            "#!/bin/sh\necho 'herdr-core 0.1.22'\n",
        );
        write_script(
            &bin.join("trp"),
            &format!("#!/bin/sh\necho 'trp {}'\n", crate::build_info::version()),
        );
        write_script(
            &bin.join("agy"),
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '1.5.24'; exit 0; fi\nprintf 'Fetching available models...\\nWarning: cache stale\\n' >&2\nprintf 'MODEL\\tNAME\\n---\\t---\\ngemini-4-neon-high\\tGemini 4 Neon (High)\\n'\n",
        );
        let path = format!("{}:/usr/bin:/bin", bin.display());
        let out = Command::new("sh")
            .args(["-c", include_str!("health.sh")])
            .env("HOME", dir.path())
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
        let stdout = String::from_utf8(out.stdout).unwrap();
        let mut machine = sample_machine();
        apply_probe(&mut machine, &stdout).unwrap();
        let agy_models: Vec<&str> = machine.cli_health[2]
            .models
            .iter()
            .map(|m| m.model.as_str())
            .collect();
        assert_eq!(
            agy_models,
            vec!["gemini-4-neon-high"],
            "health.sh collected stderr warnings or headers as agy models: {stdout}"
        );

        for bogus in ["Fetching", "MODEL", "Warning:"] {
            let probe = Command::new("sh")
                .args(["-c", HEALTH_SCRIPT, "trp", "agy", bogus])
                .env("HOME", dir.path())
                .env("PATH", &path)
                .output()
                .unwrap();
            assert!(probe.status.success(), "{:?}", probe);
            let out = String::from_utf8(probe.stdout).unwrap();
            let parsed = parse_test_model_output(&out, 1);
            assert!(
                !parsed.ok,
                "Model test accepted invalid agy model {bogus}: {out}"
            );
        }

        let valid = Command::new("sh")
            .args(["-c", HEALTH_SCRIPT, "trp", "agy", "gemini-4-neon-high"])
            .env("HOME", dir.path())
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(valid.status.success(), "{:?}", valid);
        let valid_out = String::from_utf8(valid.stdout).unwrap();
        let valid_parsed = parse_test_model_output(&valid_out, 1);
        assert!(valid_parsed.ok, "{valid_out}");

        write_script(
            &bin.join("agy"),
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '1.5.24'; exit 0; fi\nprintf 'Error: not logged in\\n' >&2\nexit 1\n",
        );
        let out_fail = Command::new("sh")
            .args(["-c", include_str!("health.sh")])
            .env("HOME", dir.path())
            .env("PATH", &path)
            .output()
            .unwrap();
        let stdout_fail = String::from_utf8(out_fail.stdout).unwrap();
        let mut machine_fail = sample_machine();
        apply_probe(&mut machine_fail, &stdout_fail).unwrap();
        assert!(matches!(
            machine_fail.cli_health[2].login,
            LoginStatus::LoggedOut
        ));
        assert!(machine_fail.cli_health[2].models.is_empty());

        let probe_fail = Command::new("sh")
            .args(["-c", HEALTH_SCRIPT, "trp", "agy", "gemini-4-neon-high"])
            .env("HOME", dir.path())
            .env("PATH", &path)
            .output()
            .unwrap();
        let fail_out = String::from_utf8(probe_fail.stdout).unwrap();
        let fail_parsed = parse_test_model_output(&fail_out, 1);
        assert!(!fail_parsed.ok);
        assert_eq!(fail_parsed.detail.as_deref(), Some("agy is not logged in"));
    }
}
