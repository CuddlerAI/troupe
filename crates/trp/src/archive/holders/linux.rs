use super::*;
use rustix::io::Errno;
use rustix::process::{PidfdFlags, kill_process, pidfd_open, pidfd_send_signal};
use std::fs;

pub(super) type StartTime = u64;

fn walk(mut visit: impl FnMut(i32, &Path)) -> Result<()> {
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        if let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse().ok())
        {
            visit(pid, &entry.path());
        }
    }
    Ok(())
}

fn command(dir: &Path) -> String {
    let raw = fs::read(dir.join("cmdline")).unwrap_or_default();
    let summary = command_summary(&String::from_utf8_lossy(&raw));
    if summary.is_empty() {
        command_summary(&String::from_utf8_lossy(
            &fs::read(dir.join("comm")).unwrap_or_default(),
        ))
    } else {
        summary
    }
}

pub(super) fn busy(roots: &[PathBuf]) -> Result<Vec<Value>> {
    let mut found = Vec::new();
    walk(|pid, dir| {
        if pid != std::process::id() as i32
            && let Ok(cwd) = fs::read_link(dir.join("cwd"))
            && inside(&cwd, roots)
        {
            let started = stat(dir).map(|stat| stat.started.to_string());
            found.push(holder(pid, &cwd, &command(dir), started));
        }
    })?;
    Ok(found)
}

struct Stat {
    parent: i32,
    zombie: bool,
    started: StartTime,
}

fn parse_stat(raw: &str) -> Option<Stat> {
    let mut fields = raw[raw.rfind(')')? + 1..].split_ascii_whitespace();
    let zombie = fields.next()? == "Z";
    let parent = fields.next()?.parse().ok()?;
    let started = fields.nth(17)?.parse().ok()?;
    Some(Stat {
        parent,
        zombie,
        started,
    })
}

fn stat(directory: &Path) -> Option<Stat> {
    parse_stat(&String::from_utf8_lossy(
        &fs::read(directory.join("stat")).ok()?,
    ))
}

pub(super) fn snapshot(roots: &[PathBuf]) -> Result<Snapshot> {
    let mut table = Snapshot::new();
    walk(|pid, dir| {
        if let Some(stat) = stat(dir) {
            table.insert(
                pid,
                Process {
                    parent: stat.parent,
                    started: stat.started,
                    zombie: stat.zombie,
                    busy: fs::read_link(dir.join("cwd")).is_ok_and(|cwd| inside(&cwd, roots)),
                    markers: fs::read(dir.join("environ"))
                        .map_or_else(|_| Markers::default(), |env| Markers::read(&env)),
                },
            );
        }
    })?;
    Ok(table)
}

fn live(pid: i32, started: StartTime) -> bool {
    stat(&Path::new("/proc").join(pid.to_string()))
        .is_some_and(|now| !now.zombie && now.started == started)
}

pub(super) fn retain_live(targets: &mut Targets) -> Result<()> {
    targets.retain(|(pid, started)| live(*pid, *started));
    Ok(())
}

pub(super) fn signal(pid: Pid, started: &StartTime, signal: Signal) {
    match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(fd) if live(pid.as_raw_pid(), *started) => {
            let _ = pidfd_send_signal(fd, signal);
        }
        Err(Errno::NOSYS) if live(pid.as_raw_pid(), *started) => {
            let _ = kill_process(pid, signal);
        }
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stat_uses_field_22_after_the_last_closing_parenthesis() {
        let raw = "809 (sh ) el) Z 12 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 54321 23 24";
        let parsed = parse_stat(raw).unwrap();
        assert_eq!(
            (parsed.parent, parsed.zombie, parsed.started),
            (12, true, 54321)
        );
        assert!(parse_stat(&raw.replace("54321", "invalid")).is_none());
        assert!(parse_stat("809 (name) Z 12").is_none());
    }
}
