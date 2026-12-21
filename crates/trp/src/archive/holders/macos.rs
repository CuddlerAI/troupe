use super::*;
use rustix::process::kill_process;
use std::{ffi::c_void, process::Command, ptr};

pub(super) type StartTime = String;

fn working_directories(roots: &[PathBuf]) -> Result<HashMap<i32, PathBuf>> {
    let output = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-d", "cwd", "-Fpn"])
        .output()?;
    ensure!(
        output.status.success() || !output.stdout.is_empty(),
        "lsof failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut found = HashMap::new();
    let mut pid = None;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(field) = line.strip_prefix('p') {
            pid = field.parse().ok();
        } else if let Some(cwd) = line.strip_prefix('n').map(Path::new)
            && inside(cwd, roots)
            && let Some(pid) = pid
        {
            found.insert(pid, cwd.to_owned());
        }
    }
    Ok(found)
}

fn pid_list(pids: impl Iterator<Item = i32>) -> String {
    pids.map(|pid| pid.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

pub(super) fn busy(roots: &[PathBuf]) -> Result<Vec<Value>> {
    let mut dirs = working_directories(roots)?;
    dirs.remove(&(std::process::id() as i32));
    if dirs.is_empty() {
        return Ok(Vec::new());
    }
    let pids = pid_list(dirs.keys().copied());
    let starts = process_table(Some(&pids)).unwrap_or_default();
    let mut commands = HashMap::new();
    if let Ok(output) = Command::new("/bin/ps")
        .args(["-ww", "-o", "pid=,command=", "-p", &pids])
        .output()
    {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if let Some((pid, command)) = line.trim_start().split_once(char::is_whitespace)
                && let Ok(pid) = pid.parse::<i32>()
            {
                commands.insert(pid, command_summary(command));
            }
        }
    }
    Ok(dirs
        .into_iter()
        .map(|(pid, cwd)| {
            holder(
                pid,
                &cwd,
                commands.get(&pid).map(String::as_str).unwrap_or(""),
                starts.get(&pid).map(|node| node.started.clone()),
            )
        })
        .collect())
}

unsafe extern "C" {
    fn sysctl(
        name: *mut i32,
        count: u32,
        out: *mut c_void,
        size: *mut usize,
        input: *mut c_void,
        len: usize,
    ) -> i32;
}

fn markers(pid: i32) -> Option<Markers> {
    const CTL_KERN: i32 = 1;
    const KERN_PROCARGS2: i32 = 49;
    let mut name = [CTL_KERN, KERN_PROCARGS2, pid];
    let mut size = 0usize;
    let read = |name: &mut [i32; 3], bytes: *mut c_void, size: &mut usize| unsafe {
        sysctl(name.as_mut_ptr(), 3, bytes, size, ptr::null_mut(), 0)
    };
    if read(&mut name, ptr::null_mut(), &mut size) != 0 || size < size_of::<i32>() {
        return None;
    }
    let mut raw = vec![0u8; size];
    if read(&mut name, raw.as_mut_ptr().cast(), &mut size) != 0 {
        return None;
    }
    Some(Markers::read(darwin_environment(raw.get(..size)?)?))
}

fn process_table(pids: Option<&str>) -> Result<Snapshot> {
    let mut ps = Command::new("/bin/ps");
    ps.env("LC_ALL", "C");
    if let Some(pids) = pids {
        ps.args(["-p", pids, "-o", "pid=,ppid=,state=,lstart="]);
    } else {
        ps.args(["-axo", "pid=,ppid=,state=,lstart="]);
    }
    let output = ps.output()?;
    ensure!(
        output.status.success() || pids.is_some() && output.status.code() == Some(1),
        "ps failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut table = Snapshot::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let (pid, parent, zombie, started) = darwin_ps_row(line)?;
        table.insert(
            pid,
            Process {
                parent,
                started,
                zombie,
                busy: false,
                markers: Markers::default(),
            },
        );
    }
    Ok(table)
}

pub(super) fn snapshot(roots: &[PathBuf]) -> Result<Snapshot> {
    let mut table = process_table(None)?;
    let busy = working_directories(roots)?;
    for (pid, node) in &mut table {
        node.busy = busy.contains_key(pid);
        node.markers = markers(*pid).unwrap_or_default();
    }
    Ok(table)
}

pub(super) fn retain_live(targets: &mut Targets) -> Result<()> {
    if !targets.is_empty() {
        let table = process_table(Some(&pid_list(targets.iter().map(|(pid, _)| *pid))))?;
        targets.retain(|(pid, started)| {
            table
                .get(pid)
                .is_some_and(|node| !node.zombie && node.started == *started)
        });
    }
    Ok(())
}

pub(super) fn signal(pid: Pid, started: &StartTime, signal: Signal) {
    if process_table(Some(&pid.as_raw_pid().to_string())).is_ok_and(|table| {
        table
            .get(&pid.as_raw_pid())
            .is_some_and(|node| !node.zombie && node.started == *started)
    }) {
        let _ = kill_process(pid, signal);
    }
}
