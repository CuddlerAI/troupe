pub(crate) mod board;
use crate::{
    hc::{self, Entry, Notice, Peer},
    hook,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::{
    env,
    fs::{File, OpenOptions},
    io::{self, Seek, Write},
    time::Duration,
};
use tokio::time::timeout;

pub fn run(cmd: &str) -> Result<()> {
    let started = std::time::Instant::now();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if cmd == "version" {
        let result = rt.block_on(async {
            timeout(Duration::from_secs(30), request("control.info", json!({})))
                .await
                .context("timed out waiting for the control plane")?
        })?;
        println!("{}", result);
    } else if cmd == "statusline"
        && env::var_os("TRP_FORWARDING_STATUSLINE").is_none()
        && let Some(command) = crate::claude::status_command()?
    {
        use std::os::unix::process::CommandExt;
        let mut raw = tempfile::tempfile()?;
        let mut captured = false;
        let result = rt.block_on(report(cmd, || {
            io::copy(&mut io::stdin().lock(), &mut raw)?;
            raw.rewind()?;
            captured = true;
            read_hook_fields(cmd, &raw)
        }));
        if let Err(error) = &result {
            let _ = log_skip(cmd, error);
        }
        let mut formatter = std::process::Command::new("sh");
        formatter
            .args(["-c", &command])
            .env("TRP_FORWARDING_STATUSLINE", "1");
        if captured {
            raw.rewind()?;
            formatter.stdin(raw);
        }
        if result.is_ok() {
            return Err(formatter.exec().into());
        }
        let mut child = formatter.process_group(0).spawn()?;
        while child.try_wait()?.is_none() {
            if started.elapsed() >= Duration::from_millis(450) {
                if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
                    let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
                }
                child.wait()?;
                break;
            }
            #[allow(clippy::disallowed_methods)]
            std::thread::sleep(Duration::from_millis(2));
        }
    } else {
        rt.block_on(async {
            if let Err(error) = report(cmd, || read_hook_fields(cmd, io::stdin().lock())).await {
                let _ = log_skip(cmd, &error);
            }
        });
    }
    Ok(())
}
fn log_skip(cmd: &str, error: &anyhow::Error) -> Result<()> {
    let root = hc::state_home()?.join("troupe");
    crate::private_dir(&root)?;
    writeln!(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(root.join("trp.log"))?,
        "trp {cmd}: report could not be delivered: {error:#}"
    )?;
    Ok(())
}
fn read_hook_fields(cmd: &str, input: impl io::Read) -> Result<Value> {
    Ok(hook::fields(cmd, serde_json::from_reader(input)?))
}
async fn report(cmd: &str, read_fields: impl FnOnce() -> Result<Value>) -> Result<()> {
    let offline = Duration::from_millis(400);
    let deadline = tokio::time::Instant::now() + offline;
    let mut peer = tokio::time::timeout_at(deadline, Peer::connect()).await??;
    let pane = hc::pane()?;
    let name = hc::doc_name(&crate::control_namespace()?, &pane, 'h');
    let token = env::var("TROUPE_TOKEN")?;
    let mut doc = tokio::time::timeout_at(deadline, peer.get(&name, None)).await??;
    peer.set_io_timeout(offline);
    let data = read_fields()?;
    if data["is_subagent"] == true {
        return Ok(());
    }
    let entry = Entry {
        seq: u64::MAX,
        token,
        request_id: None,
        slot: None,
        body_ref: None,
        kind: cmd.into(),
        data,
    };
    if serde_json::to_vec(&entry)?.len() > 32 * 1024 {
        return crate::hook_body::append(&pane, &mut peer, &name, entry).await;
    }
    peer.append(&name, None, &mut doc, &entry).await
}
fn reserve_request(pane: &str, commands: &hc::Doc) -> Result<(File, u8)> {
    let dir = hc::state_home()?
        .join("troupe/requests")
        .join(crate::control_namespace()?)
        .join(pane);
    crate::private_dir(&dir)?;
    let mut slots = std::array::from_fn::<_, { hc::WINDOW }, _>(|i| i as u8);
    slots.sort_by_key(|slot| {
        commands
            .entries()
            .iter()
            .rev()
            .find(|e| e.slot == Some(*slot))
            .map_or(0, |e| e.seq)
    });
    for slot in slots {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(slot.to_string()))?;
        match file.try_lock() {
            Ok(()) => return Ok((file, slot)),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(e) => return Err(e.into()),
        }
    }
    bail!("this Pane or Manager Session already has 20 pending requests")
}
async fn request(method: &str, input: Value) -> Result<Value> {
    request_tracked(method, input, &mut None).await
}

async fn request_tracked(
    method: &str,
    input: Value,
    cleanup: &mut Option<(String, Entry)>,
) -> Result<Value> {
    let mut peer = Peer::connect().await.inspect_err(|error| {
        let _ = log_skip(method, error);
    })?;
    let pane = hc::pane()?;
    let token = env::var("TROUPE_TOKEN")?;
    let name = hc::doc_name(&crate::control_namespace()?, &pane, 'c');
    let mut doc = peer.get(&name, None).await?;
    let (_reservation, slot) = reserve_request(&pane, &doc)?;
    let request_id = trp::channels::random_id()?;
    let mut entry = Entry {
        seq: 0,
        token: token.clone(),
        request_id: Some(request_id.clone()),
        slot: Some(slot),
        body_ref: None,
        kind: "request".into(),
        data: json!({"method":method,"input":input}),
    };
    if board::command_name(&entry.data["method"]).is_some() {
        anyhow::ensure!(doc.accepts(&entry)?, "doc launch retired");
        entry.data["acceptBodyRef"] = json!(true);
        *cleanup = Some((
            name.clone(),
            Entry {
                data: Value::Null,
                ..entry.clone()
            },
        ));
        crate::doc_body::pack(&mut peer, None, &name, &mut entry, true).await?;
        if entry.body_ref.is_none() {
            *cleanup = None;
        }
    }
    loop {
        peer.append(&name, None, &mut doc, &entry).await?;
        let value = read_reply(&mut peer, &pane, &entry).await?;
        if entry.data["method"] != "session.wait" {
            return Ok(value);
        }
        entry.data = json!({"method":"session.claim","input":{"request":request_id}});
        entry.request_id = Some(trp::channels::random_id()?);
    }
}
async fn read_reply(peer: &mut Peer, pane: &str, entry: &Entry) -> Result<Value> {
    let name = hc::doc_name(&crate::control_namespace()?, pane, 'r');
    let mut sub = Peer::subscribe(&name).await?;
    loop {
        let doc = peer.get(&name, None).await?;
        if let Some(e) = doc.entries().iter().find(|e| {
            e.token == entry.token && e.kind == "reply" && e.request_id == entry.request_id
        }) {
            let data = crate::doc_body::unpack(peer, None, &name, e).await?;
            if let Some(error) = data.get("error") {
                bail!("control reply: {error}")
            }
            return data.get("result").cloned().context("missing reply result");
        }
        loop {
            match sub.notification().await? {
                Notice::Refresh => break,
                Notice::Changed {
                    name: other,
                    on: None,
                } if other == name => break,
                _ => {}
            }
        }
    }
}

pub fn worktree_start(args: &[&str]) -> Result<()> {
    let mut name = None;
    let mut team = None;
    for pair in args.chunks(2) {
        match pair {
            ["--name", v] if name.is_none() => name = Some(*v),
            ["--team", v] if team.is_none() => team = Some(*v),
            _ => bail!("expected worktree start --name NAME [--team TEAM]"),
        }
    }
    let input = json!({"name":name.context("--name is required")?,"team":team});
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(async {
        timeout(Duration::from_secs(30), request("worktree.start", input))
            .await
            .context("timed out waiting for Worktree ID")?
    })?;
    println!("{}", result.as_str().context("missing Worktree ID")?);
    Ok(())
}

pub fn pane_add(role: &str) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(async {
        timeout(
            Duration::from_secs(120),
            request("pane.add", json!({"role":role})),
        )
        .await
        .context("timed out waiting for the new Pane")?
    })?;
    println!("{}", result.as_str().context("missing agent name")?);
    Ok(())
}

pub fn pane_move(agent: &str, machine: &str) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(async {
        timeout(
            Duration::from_secs(120),
            request("pane.move", json!({"agent":agent,"machineId":machine})),
        )
        .await
        .context("timed out waiting for the Pane move")?
    })?;
    println!("{}", result);
    Ok(())
}

pub fn deliver(args: &[&str]) -> Result<()> {
    let files = delivered_files(&env::current_dir()?, args)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(async {
        timeout(
            Duration::from_secs(60),
            request("worktree.deliver", json!({"files":files})),
        )
        .await
        .context("timed out waiting for delivery")?
    })?;
    println!("{}", result["id"].as_str().context("missing Worktree ID")?);
    Ok(())
}

pub fn archive(method: &str, input: Value) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(async {
        timeout(Duration::from_secs(60), request(method, input))
            .await
            .context("timed out waiting for archive")?
    })?;
    println!("{}", result.as_str().context("missing Worktree ID")?);
    Ok(())
}

fn options<'a>(
    args: &'a [&str],
    allowed: &[&str],
) -> Result<std::collections::HashMap<&'a str, &'a str>> {
    let mut options = std::collections::HashMap::new();
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            bail!("missing value for {}", pair[0]);
        };
        if !allowed.contains(flag) || options.insert(*flag, *value).is_some() {
            bail!("unknown or repeated option {flag}");
        }
    }
    Ok(options)
}

pub fn item_help(action: Option<&str>) -> Result<()> {
    println!("Manage board items in the current Manager Session.\nUsage:");
    for (name, options, example) in [
        (
            "create",
            "--title TEXT [fields] [link]",
            "--title Fix --url https://linear.app/team/issue/ABC-1",
        ),
        (
            "upsert",
            "[fields] [link]",
            "--title Fix --state inProgress",
        ),
        (
            "link",
            "--url HTTPS_URL [metadata]",
            "--url https://github.com/team/project/pull/7",
        ),
        ("update", "fields", "--state blocked --description Waiting"),
        ("close", "", "--expected-version 3"),
    ] {
        if action.is_none_or(|a| a == name) {
            let separator = if options.is_empty() { "" } else { " " };
            println!("  trp item {name} ITEM --op ID [--expected-version N]{separator}{options}");
            println!("  Example: trp item {name} ABC-1 --op {name}-1 {example}");
        }
    }
    println!(
        "Use a new --op ID per change and reuse it for retries. --expected-version checks the current version (0 for a new item)."
    );
    if !matches!(action, Some("link" | "close")) {
        println!(
            "fields: --title TEXT, --description TEXT, --state planned|inProgress|blocked|done"
        );
        println!(
            "Creating an item requires a title. Updating an item requires at least one change."
        );
    }
    if !matches!(action, Some("update" | "close")) {
        println!(
            "link: --url HTTPS_URL [metadata]\nmetadata: [--kind ticket|pr|doc|report] [--provider NAME] [--external-id REF] [--label TEXT]\nMissing metadata is inferred from the URL and Project settings."
        );
    }
    println!("  -h, --help  Show this help");
    Ok(())
}

pub fn item(action: &str, id: &str, args: &[&str]) -> Result<()> {
    if matches!(id, "--help" | "-h") || args.iter().any(|arg| matches!(*arg, "--help" | "-h")) {
        return item_help(Some(action));
    }
    let opts = options(
        args,
        &[
            "--op",
            "--expected-version",
            "--title",
            "--description",
            "--state",
            "--provider",
            "--external-id",
            "--label",
            "--url",
            "--kind",
        ],
    )?;
    let mut input =
        json!({"itemId":id,"operationId":opts.get("--op").context("--op ID is required")?});
    if let Some(version) = opts.get("--expected-version") {
        input["expectedVersion"] = json!(version.parse::<u32>()?);
    }
    for (flag, key) in [
        ("--title", "title"),
        ("--description", "description"),
        ("--state", "state"),
    ] {
        if let Some(value) = opts.get(flag) {
            input[key] = json!(value);
        }
    }
    for (flag, key) in [
        ("--provider", "provider"),
        ("--external-id", "externalId"),
        ("--label", "label"),
        ("--url", "url"),
        ("--kind", "kind"),
    ] {
        if let Some(value) = opts.get(flag) {
            input["link"][key] = json!(value);
        }
    }
    dispatch_command(&format!("item.{action}"), input)
}

pub fn agent_prompt(agent: &str, text: &str, args: &[&str]) -> Result<()> {
    let opts = options(
        args,
        &["--repo", "--pr", "--item", "--after-dispatch", "--summary"],
    )?;
    let review = match (opts.get("--repo"), opts.get("--pr")) {
        (None, None) => Value::Null,
        (Some(repository), Some(number)) => {
            json!({"repository":repository,"number":number.parse::<u32>()?})
        }
        _ => bail!("expected --repo OWNER/REPO and --pr NUMBER together"),
    };
    let mut input = json!({"agent":agent,"text":text,"review":review});
    for (flag, key) in [
        ("--item", "item"),
        ("--after-dispatch", "afterDispatch"),
        ("--summary", "summary"),
    ] {
        if let Some(value) = opts.get(flag) {
            input[key] = json!(value);
        }
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(async {
        timeout(Duration::from_secs(120), request("agent.prompt", input))
            .await
            .context("timed out waiting for dispatch")?
    })?;
    println!("{}", result.as_str().context("missing dispatch ID")?);
    Ok(())
}

fn review_options(input: &mut Value, opts: &std::collections::HashMap<&str, &str>) -> Result<()> {
    for key in ["repo", "head", "dispatch"] {
        if let Some(value) = opts.get(format!("--{key}").as_str()) {
            input[key] = json!(value);
        }
    }
    if let Some(value) = opts.get("--verdict") {
        input["verdict"] = match *value {
            "approved" => json!("approved"),
            "changes-requested" => json!("changesRequested"),
            _ => bail!("expected --verdict approved or changes-requested"),
        };
    }
    for (flag, key) in [("--pr", "pr"), ("--supersedes", "supersedes")] {
        if let Some(value) = opts.get(flag) {
            input[key] = json!(
                value
                    .parse::<u32>()
                    .with_context(|| format!("invalid {flag} number"))?
            );
        }
    }
    Ok(())
}

pub fn confirm(agent: &str, args: &[&str]) -> Result<()> {
    let opts = options(
        args,
        &["--dispatch", "--verdict", "--repo", "--pr", "--head"],
    )?;
    opts.get("--dispatch").context("expected --dispatch ID")?;
    let mut input = json!({"agent":agent});
    review_options(&mut input, &opts)?;
    dispatch_command("pane.ok", input)
}

pub fn report_result(result: &str, args: &[&str]) -> Result<()> {
    let opts = options(
        args,
        &[
            "--file",
            "--dispatch",
            "--verdict",
            "--repo",
            "--pr",
            "--head",
            "--supersedes",
        ],
    )?;
    let mut input = json!({"result":result});
    review_options(&mut input, &opts)?;
    if let Some(file) = opts.get("--file") {
        let path = from_working_directory(&env::current_dir()?, file);
        input["file"] = json!(
            path.to_str()
                .context("conclusion file path must be UTF-8")?
        );
    }
    dispatch_command("agent.report", input)
}

fn delivered_files(cwd: &std::path::Path, args: &[&str]) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for pair in args.chunks(2) {
        match pair {
            ["--file", path] => files.push(
                from_working_directory(cwd, path)
                    .to_str()
                    .context("conclusion file path must be UTF-8")?
                    .to_owned(),
            ),
            _ => bail!("expected deliver --file PATH [--file PATH]..."),
        }
    }
    if files.is_empty() {
        bail!("--file is required");
    }
    Ok(files)
}

fn from_working_directory(cwd: &std::path::Path, file: &str) -> std::path::PathBuf {
    let mut resolved = std::path::PathBuf::new();
    for part in cwd.join(file).components() {
        match part {
            std::path::Component::ParentDir => {
                resolved.pop();
            }
            std::path::Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

fn default_command_timeout_secs(method: &str) -> u64 {
    if method == "session.wait" { 3600 } else { 60 }
}

pub fn dispatch_command(method: &str, input: Value) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let seconds = default_command_timeout_secs(method);
    #[cfg(feature = "test-support")]
    let seconds = crate::test_timeout_secs("TROUPE_TEST_CONTROL_TIMEOUT_SECS", seconds);
    let result = rt.block_on(async {
        let mut cleanup = None;
        let response = timeout(
            Duration::from_secs(seconds),
            request_tracked(method, input, &mut cleanup),
        )
        .await;
        if let Some((channel, entry)) = cleanup {
            let _ = timeout(Duration::from_secs(1), async {
                let mut peer = Peer::connect().await?;
                crate::doc_body::release_request(&mut peer, &channel, &entry).await
            })
            .await;
        }
        response.context("timed out waiting for control reply")?
    })?;
    if !result.is_null() {
        println!("{result}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "hook_input_proptest.rs"]
mod dirty_input;

#[cfg(test)]
mod tests {
    use super::{default_command_timeout_secs, delivered_files, from_working_directory};
    use std::path::Path;

    #[test]
    fn default_command_timeouts_reserve_an_hour_only_for_session_wait() {
        assert_eq!(default_command_timeout_secs("session.wait"), 3600);
        assert_eq!(default_command_timeout_secs("agent.report"), 60);
    }

    #[test]
    fn report_file_is_resolved_against_the_working_directory() {
        let cwd = Path::new("/s/panes/rd");
        for (file, expected) in [
            ("result.md", "/s/panes/rd/result.md"),
            ("./result.md", "/s/panes/rd/result.md"),
            ("notes/result.md", "/s/panes/rd/notes/result.md"),
            ("../rd/result.md", "/s/panes/rd/result.md"),
            ("../../handoff-rd-1.md", "/s/handoff-rd-1.md"),
            ("/s/panes/rd/result.md", "/s/panes/rd/result.md"),
        ] {
            assert_eq!(
                from_working_directory(cwd, file),
                Path::new(expected),
                "{file}"
            );
        }
    }

    #[test]
    fn delivered_files_resolve_dot_segments_like_report() {
        assert_eq!(
            delivered_files(
                Path::new("/s/manager"),
                &["--file", "./result.md", "--file", "../rd/notes.md"]
            )
            .unwrap(),
            ["/s/manager/result.md", "/s/rd/notes.md"]
        );
        assert!(delivered_files(Path::new("/s/manager"), &[]).is_err());
    }
}
