mod build_info;
mod cli_parsers;
mod cli_rewind;
pub(crate) use cli_parsers::{agy, claude, codex};
pub(crate) use trp::{hook, transcript};
mod archive;
pub mod board;
mod config;
pub(crate) mod control;
mod conversation_files;
mod custom_collect;
mod db;
mod delivery_probe;
mod doc_body;
mod doc_cli;
mod doc_control;
mod explorer;
mod guide;
mod hc;
mod hook_body;
mod machine;
mod model_default;
mod plugin;
mod plugin_env;
mod plugin_probe;
mod prepare;
mod project_branches;
mod project_collect;
mod protocol;
mod relay_process;
#[path = "control/repository_sync/local.rs"]
mod repository_git;
mod retirement;
mod role_cli;
mod runtime_store;
mod service;
mod skill_discovery;
mod skill_pack;
mod sync;

use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    io::{self, Read, Seek, Write},
    os::unix::{fs::DirBuilderExt, net::UnixStream},
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
};

const HELP: &str = "trp control                     Run the control plane
trp project-collect --hosting REQUEST                  Read hosting metrics on the primary Machine
trp project-collect REPOSITORY BRANCH [--head-only]   Read Git metrics without a checkout
trp project-collect REPOSITORY --custom SPEC MODES    Run a controlled Widget collector
trp exec-with-env --env-file PATH --allow VAR... -- COMMAND [ARG...]
trp project get | set-branch BRANCH --expected-revision REV | set-team --json FILE|- --expected-revision REV
trp project export-config init|update              Export the Project's shareable .troupe/ files
trp project check-config DIRECTORY                Check a candidate .troupe/ directory before sharing
trp widget schema | list | get ID | refresh [ID]
trp widget upsert --json FILE|- --expected-revision REV [--pin]
trp widget delete ID --expected-revision REV | layout --json FILE|- --expected-revision REV
trp widget export [--widget ID] | import --file FILE [--overwrite] --expected-revision REV
trp worktree start --name NAME [--team TEAM]    Start a Worktree as Manager
trp item create|upsert|link|update|close ITEM --op ID [options]
trp agent prompt AGENT TEXT [--repo OWNER/REPO --pr NUMBER] [--item ITEM] [--after-dispatch ID] [--summary TEXT]    Dispatch as Manager
trp wait                        Wait for changes in roles
trp report RESULT [--file PATH] [--dispatch ID] [--verdict approved|changes-requested] [--repo OWNER/REPO] [--pr N] [--head SHA] [--supersedes OLD_PR]  Report to the Manager
trp pane fail AGENT --dispatch ID --reason REASON
trp pane ok AGENT --dispatch ID [--verdict approved|changes-requested] [--repo OWNER/REPO] [--pr N] [--head SHA]
trp pane answer AGENT OPTION... Answer a role's confirmation with hc key names
trp pane add ROLE               Add a role Pane to the current Worktree as Manager
trp pane move AGENT --machine MACHINE  Switch a Role to a CLI Profile on another Machine
trp delivery register --pr NUMBER
trp delivery supersede OLD --by NEW
trp deliver --file PATH [--file PATH]...  Announce delivery with conclusion files as Manager
trp worktree abandon [--prs-closed] Abandon the current Worktree as Manager
trp archive                     Start archiving the current Worktree as Manager
trp guide list [--json]         List built-in collaboration guides
trp guide get TOPIC [--references | --reference NAME | --full] [--json]  Read a built-in guide
trp version                     Query the control plane via the Pane doc
trp hook | trp statusline       Report CLI data via the Pane doc
trp transcript read PATH --from POSITION --max BYTES
trp control connect             Connect a client over stdio
trp control install             Install the launchd or systemd user service
trp control status --json       Inspect the local control service
trp control restart             Restart the managed control service
trp control upgrade [--confirm-channel]   Upgrade a running control plane
trp control uninstall           Remove the user service and keep all data
trp machine add <hostname>        Log in and register a Machine in hc";

const REPORT_HELP: &str = "trp report RESULT [--file PATH] [--dispatch ID] [--verdict approved|changes-requested] [--repo OWNER/REPO] [--pr N] [--head SHA] [--supersedes OLD_PR]  Report to the Manager";

#[cfg(feature = "test-support")]
fn test_timeout_secs(variable: &str, default: u64) -> u64 {
    parse_test_timeout_secs(env::var(variable).ok().as_deref(), default)
}

#[cfg(feature = "test-support")]
fn parse_test_timeout_secs(raw: Option<&str>, default: u64) -> u64 {
    raw.and_then(|value| value.parse().ok())
        .filter(|seconds| (1..=2).contains(seconds))
        .unwrap_or(default)
}

#[cfg(feature = "test-support")]
#[test]
fn test_timeout_overrides_accept_only_one_or_two_seconds() {
    for raw in [None, Some(""), Some("0"), Some("3"), Some("abc")] {
        assert_eq!(parse_test_timeout_secs(raw, 15), 15, "raw={raw:?}");
    }
    assert_eq!(parse_test_timeout_secs(Some("1"), 60), 1);
    assert_eq!(parse_test_timeout_secs(Some("2"), 60), 2);
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["control", "relay", data, machine, line] => {
            return relay_process::run(Path::new(data), machine, line);
        }
        ["control", "relay", ..] => {
            eprintln!("trp relay expects <data-directory> <Machine-ID> <command>");
            return ExitCode::from(255);
        }
        _ => {}
    }
    let result = match words.as_slice() {
        [] | ["--help" | "-h"] | ["control", "--help" | "-h"] => {
            println!("{HELP}");
            Ok(())
        }
        [cmd @ ("hook" | "statusline" | "version")] => doc_cli::run(cmd),
        [group @ ("project" | "widget"), action, args @ ..] => {
            doc_cli::board::run(group, action, args)
        }
        ["wait"] => doc_cli::dispatch_command("session.wait", serde_json::json!({})),
        ["report", "--help" | "-h"] => {
            println!("{REPORT_HELP}");
            Ok(())
        }
        ["report", result, args @ ..] if !result.starts_with('-') => {
            doc_cli::report_result(result, args)
        }
        ["report", ..] => Err(anyhow::anyhow!(REPORT_HELP)),
        ["item", "--help" | "-h"] => doc_cli::item_help(None),
        [
            "item",
            action @ ("create" | "upsert" | "link" | "update" | "close"),
            id,
            args @ ..,
        ] => doc_cli::item(action, id, args),
        ["pane", "fail", agent, "--dispatch", id, "--reason", reason] => doc_cli::dispatch_command(
            "pane.fail",
            serde_json::json!({"agent":agent,"dispatch":id,"reason":reason}),
        ),
        ["pane", "ok", agent, args @ ..] => doc_cli::confirm(agent, args),
        ["pane", "answer", agent, option @ ..] if !option.is_empty() => doc_cli::dispatch_command(
            "pane.answer",
            serde_json::json!({"agent":agent,"option":option.join(" ")}),
        ),
        ["agent", "prompt", agent, text, review @ ..] => doc_cli::agent_prompt(agent, text, review),
        ["pane", "add", role] => doc_cli::pane_add(role),
        ["pane", "move", agent, "--machine", machine] => doc_cli::pane_move(agent, machine),
        ["worktree", "start", args @ ..] => doc_cli::worktree_start(args),
        ["delivery", "register", "--pr", number] => {
            number.parse::<u32>().map_err(Into::into).and_then(|pr| {
                doc_cli::dispatch_command("delivery.register", serde_json::json!({"pr":pr}))
            })
        }
        ["delivery", "supersede", old, "--by", by] => old
            .parse::<u32>()
            .and_then(|old| Ok((old, by.parse::<u32>()?)))
            .map_err(Into::into)
            .and_then(|(old, by)| {
                doc_cli::dispatch_command(
                    "delivery.supersede",
                    serde_json::json!({"old":old,"by":by}),
                )
            }),
        ["deliver", args @ ..] => doc_cli::deliver(args),
        ["archive"] => doc_cli::archive("worktree.archive", serde_json::json!({})),
        ["worktree", "abandon"] => doc_cli::archive("worktree.abandon", serde_json::json!({})),
        ["worktree", "abandon", "--prs-closed"] => {
            doc_cli::archive("worktree.abandon", serde_json::json!({"prsClosed":true}))
        }
        ["guide", args @ ..] => guide::run(args),
        ["reconcile-preparation", plan] => prepare::reconcile(plan),
        ["project-branches", repo, input] => project_branches::run(Path::new(repo), input),
        ["project-collect", "--hosting", request] => project_collect::run_hosting(request),
        ["project-collect", repository, branch] => {
            project_collect::run(Path::new(repository), branch, false)
        }
        ["project-collect", repository, branch, "--head-only"] => {
            project_collect::run(Path::new(repository), branch, true)
        }
        ["project-collect", repository, "--custom", spec, modes] => {
            custom_collect::run(Path::new(repository), spec, modes)
        }
        ["sync", args @ ..] => sync::run(args),
        ["repository-sync", args @ ..] => repository_git::run(args),
        ["archive-check", input] => archive::check(input),
        ["archive-discard", scope, path, id, head] => archive::discard(scope, path, id, head, None),
        ["archive-discard", scope, path, id, head, branch] => {
            archive::discard(scope, path, id, head, Some(branch))
        }
        ["archive-remove", input] => archive::remove(input),
        ["retain-checkout", repo, directory, branch, id] => {
            archive::retain_checkout(repo, directory, branch, id).map(|item| println!("{item}"))
        }
        ["archive-reap", args @ ..] => archive::reap(args),
        ["archive-stop-holders", args @ ..] => archive::stop_holders(args),
        ["archive-busy", directories @ ..] => archive::processes(directories),
        ["archive-files", directory, delivered @ ..] => archive::conclusions(directory, delivered),
        ["archive-draft", directory, output] => archive::draft_file(directory, output),
        ["archive-project", input] => archive::project(input),
        [
            action @ ("probe-delivery" | "probe-delivery-prs" | "close-delivery"
            | "close-delivery-prs"),
            host,
            repository,
            branches @ ..,
        ] => delivery_probe::delivery(host, repository, branches, action),
        ["conclusion-files", paths @ ..] => delivery_probe::files(paths),
        ["probe-hosting", github, gitlab] => plugin_probe::hosting(github, gitlab),
        [
            "probe-login",
            action @ ("exec-with-env" | "check-env" | "probe-hosting" | "probe-delivery"
            | "probe-delivery-prs" | "close-delivery" | "close-delivery-prs"),
            args @ ..,
        ] => role_cli::probe_login(action, args),
        ["model-default", cli, args @ ..] => role_cli::login(&["model-default-run", cli], args),
        ["model-default-run", cli, args @ ..] => model_default::run(cli, args),
        ["probe-mcp", endpoint] => plugin_probe::mcp(endpoint),
        ["exec-with-env", args @ ..] => plugin_env::run(args),
        ["check-env", args @ ..] => plugin_env::check(args),
        ["agy-register", args @ ..] => role_cli::login(&["agy-register-quiet"], args),
        ["agy-register-quiet", args @ ..] => plugin::register(args),
        ["plugin-login", args @ ..] => {
            let sep = args
                .iter()
                .position(|arg| *arg == "--")
                .unwrap_or(args.len());
            match &args[sep..] {
                [
                    "--",
                    "trp",
                    "role-exec",
                    cli @ ("claude" | "agy" | "codex"),
                    argv @ ..,
                ] => role_cli::start(cli, argv, &args[..sep], true),
                _ => role_cli::login(&["exec-with-env"], args),
            }
        }
        ["plugin-oauth", cli @ ("claude" | "codex"), name, url] => {
            role_cli::login(&["oauth-login-run", cli], &[name, url])
        }
        ["oauth-login-run", cli @ ("claude" | "codex"), name, url] => plugin::oauth(cli, name, url),
        ["plugin-inventory", cli @ ("claude" | "codex" | "agy")] => {
            role_cli::login(&["plugin-inventory-run"], &[cli])
        }
        ["plugin-inventory-run", cli @ ("claude" | "codex" | "agy")] => plugin::inventory(cli),
        ["oauth-registered", args @ ..] => role_cli::login(&["oauth-registered-run"], args),
        ["oauth-registered-run", name] => plugin::claude_registered(Some(name)),
        ["oauth-registered-run"] => plugin::claude_registered(None),
        ["oauth-register", name, url] => role_cli::login(&["oauth-register-run"], &[name, url]),
        ["oauth-register-run", name, url] => plugin::register_oauth(name, url),
        [
            "plugin-remove",
            cli @ ("claude" | "codex" | "agy"),
            names @ ..,
        ] => role_cli::login(&["plugin-remove-run", cli], names),
        [
            "plugin-remove-run",
            cli @ ("claude" | "codex" | "agy"),
            name,
        ] => plugin::remove(cli, Some(name), None),
        [
            "plugin-remove-run",
            cli @ ("claude" | "codex" | "agy"),
            name,
            revision,
        ] => plugin::remove(cli, Some(name), Some(revision)),
        ["plugin-remove-run", cli @ ("claude" | "codex" | "agy")] => {
            plugin::remove(cli, None, None)
        }
        [action @ ("claude-login" | "claude-exec"), args @ ..] => {
            role_cli::start("claude", args, &[], *action == "claude-login")
        }
        [
            action @ ("role-login" | "role-exec"),
            cli @ ("claude" | "codex" | "agy"),
            args @ ..,
        ] => role_cli::start(cli, args, &[], *action == "role-login"),
        [
            action @ ("role-binary" | "role-function-env"),
            cli @ ("claude" | "codex" | "agy"),
            rest @ ..,
        ] => match rest.iter().position(|arg| *arg == "--") {
            Some(sep) => role_cli::execute(
                cli,
                &rest[sep + 1..],
                &rest[..sep],
                *action == "role-function-env",
            ),
            None => Err(anyhow::anyhow!("Missing Role argument separator")),
        },
        ["check-reviewer-directory", repo, cwd] => {
            role_cli::reviewer_directory(Path::new(repo), Path::new(cwd))
        }
        ["codex-revert", thread, turn] => role_cli::login(&["codex-revert-run"], &[thread, turn]),
        ["codex-revert-run", thread, turn] => {
            cli_rewind::codex(thread, turn).and_then(cli_rewind::print)
        }
        ["claude-fork-jsonl", path, previous] => {
            cli_rewind::fork(Path::new(path), previous).and_then(cli_rewind::print)
        }
        ["rewind-context", id] => cli_rewind::install_context(id),
        ["rewind-cleanup", kind, id] => cli_rewind::cleanup(kind, id),
        ["agy-prepare", args @ ..] => role_cli::login(&["agy-config"], args),
        [
            "agy-config",
            cwd,
            role,
            kind @ ("gitWorktree" | "pane" | "plain"),
        ] => agy::prepare(Path::new(cwd), Path::new(role), kind),
        ["codex-prepare", args @ ..] => role_cli::login(&["codex-config"], args),
        ["codex-config", repo, cwd, profile] => codex::prepare(repo, cwd, profile),
        ["codex-trust", "remove", config, path] => codex::remove(config, path),
        ["claude-trust", action, path] => role_cli::login(&["claude-trust-run", action, path], &[]),
        ["claude-trust-run", action, path] => claude::trust(action, path),
        ["conclusion-path", mode @ ("read" | "write"), root, relative] => {
            prepare::conclusion_path(mode, Path::new(root), Path::new(relative))
        }
        ["send-manager-notice", data, session] => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(control::send_notice(Path::new(data), session))),
        ["explorer", payload] => explorer::run(payload),
        ["list-conversation-files", repo, args @ ..] => {
            conversation_files::run(Path::new(repo), args)
        }
        ["list-conversation-skills", cli, repo] => skill_discovery::run(cli, Path::new(repo)),
        ["list-conversation-skills", cli, repo, "--effective"] => {
            skill_discovery::run_effective(cli, Path::new(repo))
        }
        ["repo-config", dir] => config::repo::files::cli(Path::new(dir), None, false, None),
        ["repo-config", dir, "--status", branch] => {
            control::repo_config_status_cli(Path::new(dir), branch)
        }
        ["repo-config", dir, "--file", file] => {
            config::repo::files::cli(Path::new(dir), Some(Path::new(file)), false, None)
        }
        ["repo-config", dir, "--file", file, "--create"] => {
            config::repo::files::cli(Path::new(dir), Some(Path::new(file)), true, None)
        }
        ["repo-config", dir, "--remove", expected] => {
            config::repo::files::cli(Path::new(dir), None, false, Some(expected))
        }
        ["probe-directory", dir, project] => {
            prepare::probe_directory_cli(Path::new(dir), project, true)
        }
        ["probe-directory", dir, project, "--skip-repo-config"] => {
            prepare::probe_directory_cli(Path::new(dir), project, false)
        }
        ["list-directories"] => prepare::list_directories_cli(None, None),
        ["list-directories", "--query", query] => prepare::list_directories_cli(None, Some(query)),
        ["list-directories", path] => prepare::list_directories_cli(Some(Path::new(path)), None),
        ["list-directories", path, "--query", query] => {
            prepare::list_directories_cli(Some(Path::new(path)), Some(query))
        }
        ["create-directory", parent, name] => {
            prepare::create_directory_cli(Path::new(parent), name)
        }
        ["check-control-id", id] => validate_control_id(id),
        ["prepare-worktree", plan] => prepare::run(plan),
        ["read-preparation", number, project, offset] => prepare::read(number, project, offset),
        ["retire-docs", pane, through] => retirement::run(pane, through),
        ["read-hook", pane, id, offset] => control_namespace()
            .and_then(|control_id| hook_body::read(pane, id, offset, &control_id)),
        ["read-hook", pane, id, offset, control_id] => {
            hook_body::read(pane, id, offset, control_id)
        }
        ["transcript", "read", path, "--from", from, "--max", max] => {
            read_transcript(Path::new(path), from, max)
        }
        ["--version"] => {
            println!("trp {}", build_info::version());
            Ok(())
        }
        ["--build-info"] => serde_json::to_string(&build_info::identity())
            .map(|json| println!("{json}"))
            .map_err(Into::into),
        ["machine", "add", host] => machine::interactive_add(host),
        ["machine", "binary", target] => machine::write_binary(target, None),
        ["machine", "binary", target, "--for-build", build] => {
            machine::write_binary(target, Some(build))
        }
        ["machine", "cache-binary", target, sha256] => machine::cache_binary(target, sha256),
        ["control"] | ["control", "serve"] => Paths::resolve().and_then(|p| {
            private_dir(&p.config)?;
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let restart =
                tokio::task::LocalSet::new().block_on(&rt, control::serve(&p.data, &p.config))?;
            drop(rt);
            if restart {
                use std::os::unix::process::CommandExt;
                return Err(std::process::Command::new(p.data.join("bin/trp"))
                    .arg("control")
                    .exec()
                    .into());
            }
            Ok(())
        }),
        ["control", "connect"] => Paths::resolve().and_then(|p| connect(&p.data)),
        ["control", "upgrade"] | ["control", "upgrade", "--confirm-channel"] => Paths::resolve()
            .and_then(|p| {
                service::upgrade(&p, args.last().is_some_and(|s| s == "--confirm-channel"))
            }),
        ["control", "status", "--json"] => Paths::resolve().and_then(|p| service::status(&p)),
        ["control", "restart"] => Paths::resolve().and_then(|p| service::restart(&p)),
        ["control", "install"] => Paths::resolve().and_then(|p| service::install(&p)),
        ["control", "uninstall"] => Paths::resolve().and_then(|p| service::uninstall(&p)),
        _ => {
            eprintln!("{HELP}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("trp: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn read_transcript(path: &Path, from: &str, max: &str) -> Result<()> {
    let from: u64 = from.parse().context("invalid transcript offset")?;
    let max: usize = max.parse().context("invalid transcript limit")?;
    ensure!(
        max > 0 && max <= transcript::READ_LIMIT,
        "invalid transcript limit"
    );
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("open transcript {}", path.display()));
        }
    };
    file.seek(io::SeekFrom::Start(from))?;
    let mut bytes = Vec::with_capacity(max);
    file.take(max as u64).read_to_end(&mut bytes)?;
    io::stdout().write_all(&bytes)?;
    Ok(())
}

fn connect(data: &Path) -> Result<()> {
    let mut socket =
        UnixStream::connect(data.join("control.sock")).context("connect to trp control")?;
    let mut input = socket.try_clone()?;
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut input);
        let _ = input.shutdown(std::net::Shutdown::Write);
    });
    let mut stdout = io::stdout().lock();
    let mut buf = [0u8; 16384];
    loop {
        let n = socket.read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        stdout.write_all(&buf[..n])?;
        stdout.flush()?;
    }
}

fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    Ok(())
}

fn directory_lock(data: &Path) -> Result<fs::File> {
    private_dir(data)?;
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(data.join("control.lock"))?;
    file.try_lock()
        .context("another control plane owns this data directory")?;
    Ok(file)
}

struct Paths {
    data: PathBuf,
    config: PathBuf,
    units: PathBuf,
}

fn absolute_env(name: &str) -> Result<Option<PathBuf>> {
    let Some(value) = env::var_os(name) else {
        return Ok(None);
    };
    let path = PathBuf::from(value);
    ensure!(path.is_absolute(), "{name} must be an absolute path");
    Ok(Some(path))
}

fn machine_data() -> Result<PathBuf> {
    let home = PathBuf::from(env::var_os("HOME").context("HOME is unset")?);
    Ok(env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local/share"))
        .join("troupe"))
}

fn control_namespace() -> Result<String> {
    let id = env::var("TROUPE_CONTROL_ID").unwrap_or_default();
    validate_control_id(&id)?;
    Ok(id)
}

fn validate_control_id(id: &str) -> Result<()> {
    ensure!(
        id.is_empty() || (id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())),
        "invalid control ID"
    );
    Ok(())
}

impl Paths {
    fn resolve() -> Result<Self> {
        let home = PathBuf::from(env::var_os("HOME").context("HOME is unset")?);
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let data = machine_data()?;
        Ok(Self {
            data: absolute_env("TROUPE_DATA_DIR")?.unwrap_or(data),
            config: absolute_env("TROUPE_CONFIG_DIR")?.unwrap_or_else(|| config.join("troupe")),
            units: config.join("systemd/user"),
        })
    }
}
