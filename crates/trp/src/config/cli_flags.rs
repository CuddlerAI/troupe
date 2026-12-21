use crate::control::Fault;
use troupe_contract::config::Cli;

pub(crate) struct ValidatedFlags<'a> {
    pub codex_profile: Option<&'a str>,
}

pub(crate) fn valid_codex_profile(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

pub(crate) fn validate<'a>(
    cli: &Cli,
    model: &str,
    flags: &'a [String],
) -> Result<ValidatedFlags<'a>, Fault> {
    if model.trim().is_empty() {
        return Err(Fault::invalid("model cannot be empty".into()));
    }
    let mut codex_profile = None;
    let mut args = flags.iter().map(String::as_str).enumerate();
    while let Some((index, arg)) = args.next() {
        if arg.trim().is_empty() || arg.chars().any(char::is_control) {
            return Err(Fault::invalid(format!(
                "flags[{index}] cannot be empty or contain control characters"
            )));
        }
        let key = arg.split_once('=').map_or(arg, |(key, _)| key);
        if key == "--model" {
            return Err(Fault::invalid(
                "Use the model field instead of --model".into(),
            ));
        }
        let managed = match cli {
            Cli::Codex => {
                if arg.starts_with("-C") || key == "--cd" {
                    let option = if key == "--cd" { "--cd" } else { "-C" };
                    return Err(Fault::invalid(format!(
                        "The Pane sets the codex working directory. Remove {option}."
                    )));
                }
                if arg.starts_with("-m") {
                    return Err(Fault::invalid("Use the model field instead of -m".into()));
                }
                let name = match arg {
                    "-p" | "--profile" => Some(args.next().map_or("", |(_, value)| value)),
                    _ => arg
                        .strip_prefix("--profile=")
                        .or_else(|| arg.strip_prefix("-p="))
                        .or_else(|| arg.strip_prefix("-p")),
                };
                if let Some(name) = name {
                    if codex_profile.is_some() {
                        return Err(Fault::invalid(format!(
                            "Duplicate -p/--profile in flags[{index}]. Keep one Codex profile."
                        )));
                    }
                    if !valid_codex_profile(name) {
                        return Err(Fault::invalid(format!(
                            "The -p/--profile name in flags[{index}] must contain 1 to 64 ASCII letters, digits, underscores or hyphens and cannot start with a hyphen"
                        )));
                    }
                    codex_profile = Some(name);
                }
                key == "--no-daemon"
            }
            Cli::Claude => matches!(
                key,
                "--settings" | "--append-system-prompt-file" | "-r" | "--resume"
            ),
            Cli::Agy => matches!(key, "--settings" | "--conversation" | "-r" | "--resume"),
        };
        if managed {
            return Err(Fault::invalid(format!(
                "Troupe manages {key}. Remove it from flags."
            )));
        }
    }
    Ok(ValidatedFlags { codex_profile })
}
