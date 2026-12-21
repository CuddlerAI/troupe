use anyhow::{Context, Result, ensure};
use std::{env, ffi::OsString, os::unix::process::CommandExt, path::Path, process::Command};

fn user_shell() -> OsString {
    env::var_os("SHELL")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            if Path::new("/bin/bash").is_file() {
                "/bin/bash".into()
            } else {
                "/bin/sh".into()
            }
        })
}

pub fn login(command: &[&str], args: &[&str]) -> Result<()> {
    Err(Command::new(user_shell())
        .args(["-lic", r#"cd -- "$1" && shift && exec "$@""#, "trp"])
        .arg(env::current_dir()?)
        .arg(env::current_exe()?)
        .args(command)
        .args(args)
        .exec()
        .into())
}

fn belongs_to_project(repo: &std::path::Path, path: &std::path::Path) -> Result<bool> {
    let root = std::path::PathBuf::from(crate::prepare::git_value(
        path,
        &["rev-parse", "--show-toplevel"],
    )?)
    .canonicalize()?;
    let repo = repo.canonicalize()?;
    if root == repo {
        return Ok(true);
    }
    Ok(std::path::PathBuf::from(crate::prepare::git_value(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?)
    .canonicalize()?
        == std::path::PathBuf::from(crate::prepare::git_value(
            &repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?)
        .canonicalize()?)
}

pub fn reviewer_directory(repo: &std::path::Path, path: &std::path::Path) -> Result<()> {
    let probe = crate::prepare::repository_git(path)
        .args(["rev-parse", "--git-dir"])
        .output()?;
    ensure!(
        !probe.status.success() || !belongs_to_project(repo, path)?,
        "Reviewer Pane must be outside the Project Git working tree"
    );
    if !probe.status.success() {
        let diagnostic = String::from_utf8_lossy(&probe.stderr);
        ensure!(
            diagnostic.starts_with("fatal: not a git repository (or any parent")
                || diagnostic.starts_with("fatal: not a git repository (or any of the parent"),
            "Cannot verify Reviewer Pane directory ownership: {diagnostic}"
        );
    }
    Ok(())
}

fn prepare_codex(repo: &std::path::Path, args: &[&str]) -> Result<()> {
    let profile = codex_profile(args)?;
    if env::var("TRP_LAUNCH_READONLY").as_deref() == Ok("1") {
        let cwd = env::current_dir()?;
        let probe = crate::prepare::repository_git(&cwd)
            .args(["rev-parse", "--git-dir"])
            .output()?;
        if probe.status.success() {
            ensure!(
                !belongs_to_project(repo, &cwd)?,
                "Expected a Project Git worktree or separate Pane directory"
            );
        } else {
            let diagnostic = String::from_utf8_lossy(&probe.stderr);
            ensure!(
                diagnostic.starts_with("fatal: not a git repository (or any parent")
                    || diagnostic.starts_with("fatal: not a git repository (or any of the parent"),
                "Cannot verify working directory ownership: {diagnostic}"
            );
        }
    }
    crate::codex::prepare_hook_trust(profile.as_deref().unwrap_or(""))
}

fn codex_profile(args: &[&str]) -> Result<Option<String>> {
    let mut profile = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if matches!(*arg, "-p" | "--profile") {
            let name = args.next().context("Missing codex profile name")?;
            ensure!(
                !name.is_empty() && !name.starts_with('-'),
                "Invalid codex profile name"
            );
            profile = Some((*name).to_string());
        } else if let Some(name) = arg.strip_prefix("--profile=") {
            ensure!(!name.is_empty(), "Invalid codex profile name");
            profile = Some(name.to_string());
        } else if let Some(name) = arg.strip_prefix("-p=").or_else(|| arg.strip_prefix("-p")) {
            ensure!(!name.is_empty(), "Invalid codex profile name");
            profile = Some(name.to_string());
        }
    }
    Ok(profile)
}

pub fn start(cli: &str, args: &[&str], options: &[&str], login_shell: bool) -> Result<()> {
    let shell = user_shell();
    let name = std::path::Path::new(&shell)
        .file_name()
        .and_then(|s| s.to_str());
    if !matches!(name, Some("bash" | "zsh")) {
        if login_shell {
            let mut command = vec!["role-binary", cli];
            command.extend_from_slice(options);
            command.push("--");
            return login(&command, args);
        }
        return execute(cli, args, options, false);
    }
    let mut child = Command::new(shell);
    for name in [
        "PANE",
        "SESSION",
        "TOKEN",
        "GLOBAL_HOOKS",
        "READONLY",
        "CONTROL_ID",
    ] {
        let value = env::var_os(format!("TRP_LAUNCH_{name}"));
        if matches!(name, "PANE" | "SESSION" | "TOKEN") {
            ensure!(value.is_some(), "missing launch environment");
        }
        child.env(format!("TRP_ROLE_{name}"), value.unwrap_or_default());
    }
    child.env("TRP_ROLE_CWD", env::current_dir()?);
    child.env("TRP_ROLE_PROGRAM", env::current_exe()?);
    child.env("TRP_ROLE_TOOL", cli);
    child.env("TRP_ROLE_OPTIONS", options.len().to_string());
    let launch_args = options
        .iter()
        .copied()
        .chain(["--"])
        .chain(args.iter().copied());
    child.env(
        "TRP_ROLE_ARGC",
        (options.len() + 1 + args.len()).to_string(),
    );
    for (index, value) in launch_args.enumerate() {
        child.env(format!("TRP_ROLE_ARG_{index}"), value);
    }
    Err(child
        .args(["-lic", include_str!("role_cli.sh"), "trp"])
        .exec()
        .into())
}

pub fn execute(cli: &str, args: &[&str], options: &[&str], function: bool) -> Result<()> {
    use std::{
        fs::OpenOptions,
        io::Write,
        os::unix::{ffi::OsStrExt, fs::FileTypeExt},
    };

    let args = if cli == "codex" {
        let (repo, args) = args.split_first().context("Missing Project directory")?;
        prepare_codex(std::path::Path::new(repo), args)?;
        args
    } else {
        args
    };
    ensure!(
        cli != "claude" || !rustix::process::geteuid().is_root(),
        "Cannot launch Claude as root"
    );
    let mut child = Command::new(cli);
    crate::plugin_env::configure(&mut child, options)?;
    for name in [
        "CLAUDECODE",
        "CODEX_THREAD_ID",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_PREFIX",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CEILING_DIRECTORIES",
    ] {
        child.env_remove(name);
    }
    for (name, _) in env::vars_os() {
        let s = name.to_string_lossy();
        if s.starts_with("TRP_LAUNCH_") || s.starts_with("HERDR_") || s.starts_with("ORCA_") {
            child.env_remove(name);
        }
    }
    for (source, name) in [
        ("TRP_LAUNCH_PANE", "TROUPE_PANE"),
        ("TRP_LAUNCH_SESSION", "TROUPE_SESSION"),
        ("TRP_LAUNCH_TOKEN", "TROUPE_TOKEN"),
    ] {
        child
            .env(
                name,
                env::var_os(source).context("missing launch environment")?,
            )
            .env_remove(source);
    }
    if let Some(id) = env::var_os("TRP_LAUNCH_CONTROL_ID") {
        child.env("TROUPE_CONTROL_ID", id);
    }
    child
        .env_remove("TROUPE_AGY_GLOBAL_HOOKS")
        .env_remove("TRP_LAUNCH_GLOBAL_HOOKS")
        .env_remove("TRP_LAUNCH_READONLY");
    if cli == "agy" && env::var("TRP_LAUNCH_GLOBAL_HOOKS").as_deref() == Ok("1") {
        child.env("TROUPE_AGY_GLOBAL_HOOKS", "1");
    }
    child.env("TROUPE_LAUNCHED", "1");
    match cli {
        "claude" => {
            child.env("DISABLE_AUTOUPDATER", "1");
        }
        "agy" => {
            child
                .env("AGY_CLI_OSC7501", "on")
                .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
        }
        _ => {}
    }
    if function {
        let path = "/dev/fd/3";
        ensure!(
            std::fs::metadata(path)?.file_type().is_fifo(),
            "Missing Role launch pipe"
        );
        let mut pipe = OpenOptions::new().write(true).open(path)?;
        for (key, value) in child.get_envs() {
            ensure!(
                key.to_str().is_some_and(crate::plugin::identifier),
                "Cannot pass an invalid variable name to the Role shell"
            );
            pipe.write_all(key.as_bytes())?;
            if let Some(value) = value {
                pipe.write_all(b"=")?;
                pipe.write_all(value.as_bytes())?;
            }
            pipe.write_all(&[0])?;
        }
        pipe.write_all(&[0])?;
        return Ok(());
    }
    Err(child.args(args).exec().into())
}

pub fn probe_login(action: &str, args: &[&str]) -> Result<()> {
    Err(Command::new("/bin/sh")
        .args(["-c", r#"exec 3>&1; exec "$@" >/dev/null 2>&1"#, "trp"])
        .arg(user_shell())
        .args([
            "-lic",
            r#"cd -- "$1" && shift && exec "$@" >&3 3>&-"#,
            "trp",
        ])
        .arg(env::current_dir()?)
        .arg(env::current_exe()?)
        .arg(action)
        .args(args)
        .exec()
        .into())
}
