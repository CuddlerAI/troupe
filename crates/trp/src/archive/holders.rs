use anyhow::{Context, Result, ensure};
use rustix::process::{Pid, Signal};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(not(target_os = "macos"))]
#[path = "holders/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "holders/macos.rs"]
mod platform;

fn roots(directories: &[&str]) -> Vec<PathBuf> {
    directories
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.canonicalize().unwrap_or(p))
        .collect()
}

fn inside(cwd: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| cwd.starts_with(root))
}

fn command_summary(command: &str) -> String {
    let mut chars: Vec<char> = Vec::new();
    let mut space = false;
    for c in command.chars() {
        if c.is_control() || c.is_whitespace() {
            space = !chars.is_empty();
        } else {
            if space {
                chars.push(' ');
                space = false;
            }
            chars.push(c);
            if chars.len() > 80 {
                chars.truncate(77);
                chars.extend(['.'; 3]);
                break;
            }
        }
    }
    chars.into_iter().collect()
}

fn holder(pid: i32, cwd: &Path, command: &str, started: Option<String>) -> Value {
    let mut value = json!({"pid":pid,"cwd":cwd.to_string_lossy()});
    if !command.is_empty() {
        value["command"] = json!(command);
    }
    if let Some(started) = started {
        value["started"] = json!(started);
    }
    value
}

pub(super) fn busy(directories: &[&str]) -> Result<Vec<Value>> {
    platform::busy(&roots(directories))
}

#[derive(Default)]
struct Markers {
    session: Option<Vec<u8>>,
    pane: Option<Vec<u8>>,
}

impl Markers {
    fn read(env: &[u8]) -> Self {
        let mut markers = Self::default();
        for entry in env.split(|b| *b == 0) {
            if let Some(value) = entry.strip_prefix(b"TROUPE_SESSION=") {
                markers.session = Some(value.to_vec());
            } else if let Some(value) = entry.strip_prefix(b"TROUPE_PANE=")
                && !value.is_empty()
            {
                markers.pane = Some(value.to_vec());
            }
        }
        markers
    }
}

#[cfg(any(target_os = "macos", test))]
fn darwin_ps_row(line: &str) -> Result<(i32, i32, bool, String)> {
    let mut fields = line.split_ascii_whitespace();
    let pid = fields.next().context("ps omitted pid")?.parse()?;
    let parent = fields.next().context("ps omitted ppid")?.parse()?;
    let zombie = fields.next().context("ps omitted state")?.starts_with('Z');
    let started = fields.collect::<Vec<_>>();
    ensure!(started.len() == 5, "ps omitted complete start time");
    Ok((pid, parent, zombie, started.join(" ")))
}

#[cfg(any(target_os = "macos", test))]
fn darwin_environment(raw: &[u8]) -> Option<&[u8]> {
    let (argc, strings) = raw.split_at_checked(size_of::<i32>())?;
    let argc = usize::try_from(i32::from_ne_bytes(argc.try_into().ok()?)).ok()?;
    if argc == 0 {
        return None;
    }
    let path_end = strings.iter().position(|b| *b == 0)?;
    let after_path = &strings[path_end..];
    let mut rest = &after_path[after_path.iter().position(|b| *b != 0)?..];
    for _ in 0..argc {
        rest = &rest[rest.iter().position(|b| *b == 0)? + 1..];
    }
    if rest.first() == Some(&0) {
        return Some(&[]);
    }
    let end = rest
        .windows(2)
        .position(|bytes| bytes == [0, 0])
        .or_else(|| rest.iter().rposition(|b| *b == 0))
        .unwrap_or(0);
    Some(&rest[..end])
}

struct Process {
    parent: i32,
    started: platform::StartTime,
    zombie: bool,
    busy: bool,
    markers: Markers,
}

type Snapshot = HashMap<i32, Process>;
type Children = HashMap<i32, Vec<i32>>;
type Targets = Vec<(i32, platform::StartTime)>;

fn descendants(
    seeds: impl IntoIterator<Item = i32>,
    children: &Children,
    include: impl Fn(i32) -> bool,
) -> HashSet<i32> {
    let mut pending: Vec<_> = seeds.into_iter().collect();
    let mut found = HashSet::new();
    while let Some(pid) = pending.pop() {
        if include(pid)
            && found.insert(pid)
            && let Some(next) = children.get(&pid)
        {
            pending.extend(next);
        }
    }
    found
}

enum Scope<'a> {
    Session(&'a [u8]),
    Confirmed(&'a HashSet<(i32, String)>),
}

fn stop_targets(snapshot: &Snapshot, own: i32, excluded: &[i32], scope: Scope<'_>) -> Targets {
    let mut children = Children::new();
    for (&pid, process) in snapshot {
        children.entry(process.parent).or_default().push(pid);
    }
    let mut protected = descendants(excluded.iter().copied(), &children, |_| true);
    let mut ancestors = HashSet::new();
    let mut ancestor = own;
    while ancestor > 1 && ancestors.insert(ancestor) {
        let Some(node) = snapshot.get(&ancestor) else {
            break;
        };
        ancestor = node.parent;
    }
    protected.extend(ancestors);
    protected.extend([0, 1]);
    let protected_panes: HashSet<_> = protected
        .iter()
        .filter_map(|pid| snapshot.get(pid)?.markers.pane.as_deref())
        .collect();
    let protected_pane = |p: &Process| {
        p.markers
            .pane
            .as_deref()
            .is_some_and(|pane| protected_panes.contains(pane))
    };
    let belongs = |mut pid: i32, process: &Process| {
        if let Scope::Confirmed(confirmed) = scope
            && !confirmed.contains(&(pid, process.started.to_string()))
        {
            return false;
        }
        let mut seen = HashSet::new();
        let mut nearest_owner = None;
        while !protected.contains(&pid) && seen.insert(pid) {
            let Some(node) = snapshot.get(&pid) else {
                break;
            };
            if protected_pane(node) {
                return false;
            }
            nearest_owner = nearest_owner.or(node.markers.session.as_deref());
            pid = node.parent;
        }
        match scope {
            Scope::Session(session) => nearest_owner == Some(session),
            Scope::Confirmed(_) => true,
        }
    };
    let seeds = snapshot.iter().filter_map(|(&pid, node)| {
        (node.busy && !node.zombie && belongs(pid, node)).then_some(pid)
    });
    descendants(seeds, &children, |pid| {
        let node = &snapshot[&pid];
        !protected.contains(&pid)
            && !protected_pane(node)
            && match scope {
                Scope::Session(session) => node
                    .markers
                    .session
                    .as_deref()
                    .is_none_or(|owner| owner == session),
                Scope::Confirmed(_) => !node.zombie,
            }
    })
    .into_iter()
    .filter_map(|pid| {
        let node = &snapshot[&pid];
        (!node.zombie).then(|| (pid, node.started.to_owned()))
    })
    .collect()
}

fn signal_and_wait(targets: &mut Targets, signal: Signal, timeout: Duration) -> Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    platform::retain_live(targets)?;
    for (pid, started) in targets.iter() {
        if let Some(pid) = Pid::from_raw(*pid) {
            platform::signal(pid, started, signal);
        }
    }
    let deadline = Instant::now() + timeout;
    while !targets.is_empty() {
        platform::retain_live(targets)?;
        if targets.is_empty() || Instant::now() >= deadline {
            break;
        }
        #[allow(clippy::disallowed_methods)]
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

pub fn reap(args: &[&str]) -> Result<()> {
    let ["--session", session, options @ ..] = args else {
        anyhow::bail!("archive-reap requires --session");
    };
    ensure!(
        session.len() == 32 && session.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid session number"
    );
    let mut excluded = Vec::new();
    let mut rest = options;
    while let ["--exclude-pid", pid, next @ ..] = rest {
        let pid: i32 = pid.parse().context("invalid excluded pid")?;
        ensure!(pid > 0, "invalid excluded pid");
        excluded.push(pid);
        rest = next;
    }
    let ["--", directories @ ..] = rest else {
        anyhow::bail!("archive-reap requires -- before directories")
    };
    ensure!(
        !directories.is_empty() && directories.iter().all(|dir| Path::new(dir).is_absolute()),
        "archive-reap requires absolute directories"
    );
    let snapshot = platform::snapshot(&roots(directories))?;
    stop(stop_targets(
        &snapshot,
        std::process::id() as i32,
        &excluded,
        Scope::Session(session.as_bytes()),
    ))
}

fn stop(mut remaining: Targets) -> Result<()> {
    signal_and_wait(&mut remaining, Signal::TERM, Duration::from_millis(1500))?;
    signal_and_wait(&mut remaining, Signal::KILL, Duration::from_secs(1))
}

struct StopOptions<'a> {
    confirmed: HashSet<(i32, String)>,
    excluded: Vec<i32>,
    directories: &'a [&'a str],
}

impl<'a> StopOptions<'a> {
    fn parse(mut args: &'a [&'a str]) -> Result<Self> {
        let mut confirmed = HashSet::new();
        let mut excluded = Vec::new();
        loop {
            match args {
                ["--target", target, rest @ ..] => {
                    let (pid, started) = target
                        .split_once(':')
                        .context("expected --target PID:STARTED")?;
                    let pid: i32 = pid.parse().context("invalid target pid")?;
                    ensure!(
                        pid > 0 && !started.trim().is_empty(),
                        "expected a positive pid and a nonempty start time"
                    );
                    confirmed.insert((pid, started.to_owned()));
                    args = rest;
                }
                ["--exclude-pid", pid, rest @ ..] => {
                    let pid: i32 = pid.parse().context("invalid excluded pid")?;
                    ensure!(pid > 0, "invalid excluded pid");
                    excluded.push(pid);
                    args = rest;
                }
                ["--", directories @ ..] => {
                    ensure!(
                        !confirmed.is_empty(),
                        "archive-stop-holders requires at least one --target"
                    );
                    ensure!(
                        !directories.is_empty()
                            && directories.iter().all(|dir| Path::new(dir).is_absolute()),
                        "archive-stop-holders requires absolute directories"
                    );
                    return Ok(Self {
                        confirmed,
                        excluded,
                        directories,
                    });
                }
                _ => anyhow::bail!(
                    "expected --target PID:STARTED, --exclude-pid PID or -- before directories"
                ),
            }
        }
    }
}

pub fn stop_holders(args: &[&str]) -> Result<()> {
    let options = StopOptions::parse(args)?;
    let snapshot = platform::snapshot(&roots(options.directories))?;
    stop(stop_targets(
        &snapshot,
        std::process::id() as i32,
        &options.excluded,
        Scope::Confirmed(&options.confirmed),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_is_single_line_and_truncated_at_a_character_boundary() {
        assert_eq!(
            command_summary(" \ngit\0\0 ls-remote\t\x07 remote\r"),
            "git ls-remote remote"
        );
        assert_eq!(command_summary(" \n\0"), "");
        assert_eq!(command_summary(&"€".repeat(80)), "€".repeat(80));
        assert_eq!(
            command_summary(&"€".repeat(81)),
            format!("{}...", "€".repeat(77))
        );
    }

    #[test]
    fn darwin_reads_env_after_every_argument_even_with_empty_args() {
        let mut raw = 4i32.to_ne_bytes().to_vec();
        raw.extend(b"/bin/sh\0\0sh\0\0TROUPE_PANE=fake\0TROUPE_SESSION=fake\0TROUPE_PANE=live\0TROUPE_SESSION=real\0\0TROUPE_PANE=tail\0");
        let env = Markers::read(darwin_environment(&raw).unwrap());
        assert_eq!(env.pane.as_deref(), Some(b"live".as_slice()));
        assert_eq!(env.session.as_deref(), Some(b"real".as_slice()));
        assert!(darwin_environment(&raw[..18]).is_none());
        let markers = Markers::read(b"unrelated=value\0\0TROUPE_PANE=live\0");
        assert_eq!(markers.pane.as_deref(), Some(b"live".as_slice()));
    }

    #[test]
    fn darwin_start_time_uses_the_same_format_for_scan_and_signal() {
        assert_eq!(
            darwin_ps_row("   121  23 Z+  Wed Dec  9 01:02:03 2026").unwrap(),
            (121, 23, true, String::from("Wed Dec 9 01:02:03 2026"))
        );
        assert!(!darwin_ps_row("1 0 Ss Wed Dec 9 01:02:03 2026").unwrap().2);
        for line in [
            "",
            "121 23",
            "121 23 R Wed Dec",
            "oops 23 R Wed Dec 9 01:02:03 2026",
        ] {
            assert!(darwin_ps_row(line).is_err(), "{line}");
        }
    }

    #[test]
    fn stop_requires_positive_pids_exact_start_times_and_absolute_roots() {
        for args in [
            vec![],
            vec!["--", "/a"],
            vec!["--target", "3:4", "/a"],
            vec!["--target", "3:4", "--"],
            vec!["--target", "3:4", "--", "/a", "b"],
            vec!["--target", "0:4", "--", "/a"],
            vec!["--target", "-1:4", "--", "/a"],
            vec!["--target", ":4", "--", "/a"],
            vec!["--target", "3:", "--", "/a"],
            vec!["--target", "3:  ", "--", "/a"],
            vec!["--target", "3", "--", "/a"],
            vec!["--target", "3:4", "--exclude-pid", "0", "--", "/a"],
            vec!["--target", "3:4", "--exclude-pid", "-1", "--", "/a"],
            vec!["--target", "3:4", "--other", "10", "--", "/a"],
        ] {
            assert!(StopOptions::parse(&args).is_err(), "{args:?}");
        }
        let options = StopOptions::parse(&[
            "--exclude-pid",
            "1",
            "--target",
            "3:Wed Dec 9 01:02:03 2026",
            "--target",
            "4:567",
            "--",
            "/a",
            "/b",
        ])
        .unwrap();
        assert_eq!(
            options.confirmed,
            HashSet::from([(3, "Wed Dec 9 01:02:03 2026".into()), (4, "567".into())])
        );
        assert_eq!(options.excluded, [1]);
        assert_eq!(options.directories, ["/a", "/b"]);
    }

    #[test]
    fn invalid_reap_scopes_are_rejected_before_scanning_processes() {
        let session = "a".repeat(32);
        for args in [
            vec!["--session", "", "--", "/a"],
            vec!["--session", "wrong", "--", "/a"],
            vec!["--session", &session, "--"],
            vec!["--session", &session, "--", "../a"],
            vec!["--session", &session, "--exclude-pid", "0", "--", "/a"],
            vec!["--session", &session, "--exclude-pid", "-3", "--", "/a"],
            vec!["--session", &session, "/a"],
        ] {
            assert!(reap(&args).is_err(), "{args:?}");
        }
    }

    fn node(parent: i32, busy: bool, env: &[u8]) -> Process {
        Process {
            parent,
            busy,
            markers: Markers::read(env),
            zombie: false,
            started: Default::default(),
        }
    }

    #[test]
    fn targets_include_cleared_children_and_exclude_live_trees_panes_and_foreign_sessions() {
        let session = b"TROUPE_SESSION=right";
        let live = b"TROUPE_SESSION=right\0TROUPE_PANE=live";
        let table = HashMap::from([
            (2, node(1, false, b"")),
            (3, node(2, true, session)),
            (4, node(3, false, b"")),
            (5, node(4, true, b"")),
            (6, node(3, false, b"TROUPE_SESSION=foreign")),
            (7, node(6, true, b"")),
            (8, node(1, false, live)),
            (9, node(8, true, session)),
            (10, node(3, true, live)),
            (11, node(10, true, session)),
            (12, node(1, true, b"XTROUPE_SESSION=right")),
            (13, node(1, true, b"TROUPE_SESSION=right-more")),
            (14, node(1, true, b"")),
            (15, node(1, false, session)),
            (16, node(15, true, b"")),
            (17, node(1, false, session)),
            (
                18,
                Process {
                    zombie: true,
                    ..node(1, true, session)
                },
            ),
            (19, node(2, true, b"")),
        ]);
        let actual: HashSet<_> = stop_targets(&table, 2, &[8], Scope::Session(b"right"))
            .into_iter()
            .map(|(pid, _)| pid)
            .collect();
        assert_eq!(actual, HashSet::from([3, 4, 5, 16]));
    }

    #[test]
    fn confirmed_targets_require_a_live_busy_identity_and_preserve_protected_trees() {
        let pane = b"TROUPE_PANE=protected";
        let mut table = HashMap::from([
            (0, node(0, true, b"")),
            (1, node(0, true, b"")),
            (2, node(1, true, b"")),
            (3, node(2, true, b"")),
            (4, node(1, true, b"")),
            (5, node(4, true, b"")),
            (6, node(1, true, pane)),
            (7, node(6, true, b"")),
            (8, node(1, true, pane)),
            (9, node(8, true, b"")),
            (10, node(1, true, b"")),
            (11, node(10, false, b"")),
            (12, node(11, true, b"")),
            (13, node(1, false, b"")),
            (14, node(1, true, b"")),
            (15, node(1, true, b"")),
            (16, node(10, false, b"")),
            (17, node(10, true, pane)),
            (18, node(17, false, b"")),
        ]);
        for node in table.values_mut() {
            node.started = "123".parse().unwrap();
        }
        table.get_mut(&15).unwrap().zombie = true;
        table.get_mut(&16).unwrap().zombie = true;
        let mut confirmed: HashSet<_> = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 13, 15, 99]
            .into_iter()
            .map(|pid| (pid, "123".to_owned()))
            .collect();
        confirmed.insert((14, "00123".into()));
        let actual: HashSet<_> = stop_targets(&table, 3, &[4, 6], Scope::Confirmed(&confirmed))
            .into_iter()
            .map(|(pid, started)| (pid, started.to_string()))
            .collect();
        assert_eq!(
            actual,
            HashSet::from([(10, "123".into()), (11, "123".into()), (12, "123".into())])
        );
    }

    #[test]
    fn ancestors_above_an_excluded_terminal_still_protect_their_detached_panes() {
        let table = HashMap::from([
            (2, node(1, true, b"TROUPE_SESSION=s\0TROUPE_PANE=ancestor")),
            (3, node(2, false, b"")),
            (4, node(3, false, b"")),
            (5, node(1, true, b"TROUPE_SESSION=s\0TROUPE_PANE=ancestor")),
        ]);
        assert!(stop_targets(&table, 4, &[3], Scope::Session(b"s")).is_empty());
    }
}
