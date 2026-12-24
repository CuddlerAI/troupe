use super::{skills, *};
use crate::{
    config::{Desired, conflict_overrides, installs},
    hc::Peer,
    skill_pack as pack,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};
use troupe_contract::{
    config::Cli,
    domain::{
        Connection, Machine, SkillConflictDiffKind, SkillConflictDiffLine,
        SkillConflictDiffLineKind, SkillConflictInspectResult, SkillConflictItem,
        SkillConflictPath, SkillConflictPathKind, SkillConflictResolution,
        SkillConflictResolveResult, SkillConflictRestoreResult, SkillSync,
    },
    ids::{MachineId, MachineProfileId, SkillPackId},
    params::{InspectSkillConflicts, ResolveSkillConflicts, RestoreSkillConflictBackup},
};

type Shared = Rc<RefCell<State>>;

const MAX_DIFF_LINES: usize = 250;
const MAX_DIFF_BYTES: usize = 65_536;
const MAX_PREVIEW_INPUT_BYTES: usize = 65_536;
const DIFF_CONTEXT_LINES: usize = 3;
const MAX_LCS_CELLS: usize = 2_000_000;

struct OnlineTarget {
    canonical_id: MachineId,
    core: String,
    machine: Option<Machine>,
}

fn valid_backup_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn resolve_online_machine(
    state: &State,
    requested: &MachineId,
) -> std::result::Result<OnlineTarget, Fault> {
    let machines = state.store.machines()?;
    let requested_core = requested.0.strip_prefix("machine:");
    if let Some(machine) = machines.into_iter().find(|m| {
        &m.id == requested
            || requested_core.is_some_and(|core| m.hc_machine_id.as_deref() == Some(core))
    }) {
        if matches!(machine.connection, Connection::Offline) {
            return Err(Fault::invalid(format!(
                "Machine {} is offline. Bring it online before inspecting or resolving Skill conflicts.",
                machine.config.name
            )));
        }
        let Some(core) = machine.hc_machine_id.clone() else {
            return Err(Fault::invalid(format!(
                "Machine {} is not connected to hc.",
                machine.config.name
            )));
        };
        return Ok(OnlineTarget {
            canonical_id: machine.id.clone(),
            core,
            machine: Some(machine),
        });
    }
    let is_local = state.control_machine.as_ref() == Some(requested)
        || skills::remembered_local(state)?
            .is_some_and(|core| requested_core == Some(core.as_str()));
    if is_local && let Some(core) = requested_core {
        return Ok(OnlineTarget {
            canonical_id: requested.clone(),
            core: core.to_owned(),
            machine: None,
        });
    }
    Err(Fault::invalid(format!("Unknown Machine {}", requested.0)))
}

fn desired_for_target(s: &State, target: &OnlineTarget) -> Result<Vec<Desired>> {
    match &target.machine {
        Some(machine) => skills::required_on(s, &target.canonical_id.0, Some(machine)),
        None => Ok(s.accepted.all_skills()),
    }
}

async fn connect_target(target: &OnlineTarget) -> Result<(Peer, Option<String>)> {
    if let Some(machine) = &target.machine {
        return skills::connect(machine).await;
    }
    let mut peer = Peer::bounded(Duration::from_secs(10)).await?;
    peer.set_io_timeout(Duration::from_secs(skills::SYNC_LIMIT + 30));
    Ok((peer, None))
}

fn format_epoch_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02} UTC")
}

fn shorten_home(path: &str, home: &str) -> String {
    if home.is_empty() {
        return path.to_owned();
    }
    let home = home.trim_end_matches('/');
    if path == home {
        return "~".to_owned();
    }
    if let Some(rest) = path.strip_prefix(home)
        && rest.starts_with('/')
    {
        return format!("~{rest}");
    }
    path.to_owned()
}

fn shell_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\"'\"'"))
}

fn shell_path_arg(raw: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    if !home.is_empty()
        && let Some(rest) = raw.strip_prefix(home)
        && rest.starts_with('/')
        && !rest.contains(['"', '$', '`', '\\', '\n'])
    {
        return format!("\"$HOME{rest}\"");
    }
    shell_quote(raw)
}

struct ManualConflictPath {
    cli: Cli,
    skill: String,
    raw_path: String,
    is_symlink: bool,
}

fn cli_slug(cli: &Cli) -> &'static str {
    match cli {
        Cli::Claude => "claude",
        Cli::Codex => "codex",
        Cli::Agy => "agy",
    }
}

fn build_manual_command(paths: &[ManualConflictPath], home: &str) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let mut unique: Vec<&ManualConflictPath> = Vec::new();
    let mut seen = BTreeSet::new();
    for entry in paths {
        if seen.insert(entry.raw_path.as_str()) {
            unique.push(entry);
        }
    }
    unique.sort_by_key(|entry| !entry.is_symlink);
    let mut moves = Vec::with_capacity(unique.len());
    for (idx, entry) in unique.iter().enumerate() {
        let src = shell_path_arg(&entry.raw_path, home);
        let dest_name = format!("{}-{}-{}", idx + 1, cli_slug(&entry.cli), entry.skill);
        moves.push(format!("mv {src} \"$backup/{dest_name}\""));
    }
    let joined = moves.join(" && \\\n  ");
    format!(
        "backup=\"$HOME/.local/share/troupe/conflict-backups/$(date +%Y%m%d-%H%M%S)\" && mkdir -p \"$backup\" && chmod 700 \"$backup\" && \\\n  {joined}"
    )
}

fn decode_b64_string(encoded: &str) -> Result<String> {
    if encoded.is_empty() {
        return Ok(String::new());
    }
    let bytes = STANDARD.decode(encoded)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_cli(raw: &str) -> Option<Cli> {
    match raw {
        "claude" => Some(Cli::Claude),
        "codex" => Some(Cli::Codex),
        "agy" => Some(Cli::Agy),
        _ => None,
    }
}

struct RawInspectedPath {
    cli: Cli,
    raw_path: String,
    kind: SkillConflictPathKind,
    symlink_target: Option<String>,
    managed_by_troupe: bool,
    modified_at: Option<String>,
}

enum RawLocalMd {
    Ok {
        path: String,
        modified_at: Option<String>,
        bytes: Vec<u8>,
        total_bytes: Option<u64>,
        sha256: Option<String>,
    },
    Unreadable {
        path: String,
    },
    Missing,
}

struct ParsedInspect {
    home: String,
    paths: BTreeMap<String, Vec<RawInspectedPath>>,
    local_md: BTreeMap<String, RawLocalMd>,
}

fn parse_inspect_output(stdout: &str) -> Result<ParsedInspect> {
    let mut home = String::new();
    let mut paths: BTreeMap<String, Vec<RawInspectedPath>> = BTreeMap::new();
    let mut local_md: BTreeMap<String, RawLocalMd> = BTreeMap::new();
    for line in stdout.lines() {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.first().copied() {
            Some("BASE") if fields.len() >= 4 => {
                home = decode_b64_string(fields[2])?;
            }
            Some("PATH") if fields.len() >= 8 => {
                let skill = fields[1].to_owned();
                let Some(cli) = parse_cli(fields[2]) else {
                    continue;
                };
                let kind = match fields[3] {
                    "dir" => SkillConflictPathKind::Dir,
                    "symlink" => SkillConflictPathKind::Symlink,
                    _ => SkillConflictPathKind::File,
                };
                let managed_by_troupe = fields[4] == "1";
                let modified_at = fields[5].parse::<i64>().ok().map(format_epoch_utc);
                let raw_path = decode_b64_string(fields[6])?;
                let target_str = decode_b64_string(fields[7])?;
                let symlink_target = (kind == SkillConflictPathKind::Symlink
                    && !target_str.is_empty())
                .then_some(target_str);
                paths.entry(skill).or_default().push(RawInspectedPath {
                    cli,
                    raw_path,
                    kind,
                    symlink_target,
                    managed_by_troupe,
                    modified_at,
                });
            }
            Some("LOCAL_MD") if fields.len() >= 6 => {
                let skill = fields[1].to_owned();
                let entry = match fields[2] {
                    "ok" => RawLocalMd::Ok {
                        path: decode_b64_string(fields[3])?,
                        modified_at: fields[4].parse::<i64>().ok().map(format_epoch_utc),
                        bytes: if fields[5].is_empty() {
                            Vec::new()
                        } else {
                            STANDARD.decode(fields[5])?
                        },
                        total_bytes: fields.get(6).and_then(|raw| raw.trim().parse::<u64>().ok()),
                        sha256: fields
                            .get(7)
                            .map(|raw| raw.trim())
                            .filter(|raw| !raw.is_empty())
                            .map(str::to_ascii_lowercase),
                    },
                    "unreadable" => RawLocalMd::Unreadable {
                        path: decode_b64_string(fields[3])?,
                    },
                    _ => RawLocalMd::Missing,
                };
                local_md.insert(skill, entry);
            }
            _ => {}
        }
    }
    Ok(ParsedInspect {
        home,
        paths,
        local_md,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

fn line_ops(a: &[&str], b: &[&str]) -> Vec<EditOp> {
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut ops = Vec::with_capacity(a.len() + b.len());
    for i in 0..prefix {
        ops.push(EditOp::Equal(i, i));
    }
    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];
    let n = a_mid.len();
    let m = b_mid.len();
    if n == 0 {
        for j in 0..m {
            ops.push(EditOp::Insert(prefix + j));
        }
    } else if m == 0 {
        for i in 0..n {
            ops.push(EditOp::Delete(prefix + i));
        }
    } else if n.saturating_mul(m) > MAX_LCS_CELLS {
        for i in 0..n {
            ops.push(EditOp::Delete(prefix + i));
        }
        for j in 0..m {
            ops.push(EditOp::Insert(prefix + j));
        }
    } else {
        let cols = m + 1;
        let mut dp = vec![0u32; (n + 1) * cols];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i * cols + j] = if a_mid[i] == b_mid[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < n && j < m {
            if a_mid[i] == b_mid[j] {
                ops.push(EditOp::Equal(prefix + i, prefix + j));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                ops.push(EditOp::Delete(prefix + i));
                i += 1;
            } else {
                ops.push(EditOp::Insert(prefix + j));
                j += 1;
            }
        }
        while i < n {
            ops.push(EditOp::Delete(prefix + i));
            i += 1;
        }
        while j < m {
            ops.push(EditOp::Insert(prefix + j));
            j += 1;
        }
    }
    let a_tail = a.len() - suffix;
    let b_tail = b.len() - suffix;
    for k in 0..suffix {
        ops.push(EditOp::Equal(a_tail + k, b_tail + k));
    }
    ops
}

fn split_normalized_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn decode_utf8_prefix(
    bytes: &[u8],
    was_truncated: bool,
) -> std::result::Result<&str, std::str::Utf8Error> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(err) if was_truncated && err.error_len().is_none() => {
            std::str::from_utf8(&bytes[..err.valid_up_to()])
        }
        Err(err) => Err(err),
    }
}

fn utf8_prefix(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

fn cap_diff_lines(
    lines: Vec<SkillConflictDiffLine>,
    input_truncated: bool,
) -> (Vec<SkillConflictDiffLine>, bool) {
    let mut truncated = input_truncated;
    let mut bounded = lines;
    if bounded.len() > MAX_DIFF_LINES {
        bounded.truncate(MAX_DIFF_LINES - 1);
        truncated = true;
    }
    let total_bytes: usize = bounded.iter().map(|l| l.text.len()).sum();
    let needs_trailer = truncated || total_bytes > MAX_DIFF_BYTES;
    if !needs_trailer {
        return (bounded, false);
    }
    truncated = true;
    let trailer = SkillConflictDiffLine {
        kind: SkillConflictDiffLineKind::Meta,
        text: "... truncated (exceeded 250 lines or 64 KiB diff limit) ...".into(),
    };
    let budget = MAX_DIFF_BYTES.saturating_sub(trailer.text.len());
    let max_kept = MAX_DIFF_LINES.saturating_sub(1);
    let mut kept = Vec::new();
    let mut used = 0usize;
    for mut line in bounded {
        if kept.len() >= max_kept {
            break;
        }
        if used + line.text.len() <= budget {
            used += line.text.len();
            kept.push(line);
            continue;
        }
        let remaining = budget.saturating_sub(used);
        if remaining > 4 {
            let (prefix, _) = utf8_prefix(&line.text, remaining - 3);
            line.text = format!("{prefix}...");
            kept.push(line);
        }
        break;
    }
    kept.push(trailer);
    (kept, truncated)
}

fn build_diff_from_bytes(
    local_bytes: &[u8],
    local_total_bytes: Option<u64>,
    local_sha256: Option<&str>,
    pack_bytes: &[u8],
    local_label: &str,
    pack_name: &str,
    short_commit: &str,
) -> (
    SkillConflictDiffKind,
    String,
    Vec<SkillConflictDiffLine>,
    bool,
) {
    let local_truncated = local_total_bytes.is_some_and(|total| total > local_bytes.len() as u64);
    let local_text = match decode_utf8_prefix(local_bytes, local_truncated) {
        Ok(text) => text,
        Err(_) => {
            return (
                SkillConflictDiffKind::Unreadable,
                "Local SKILL.md is binary or not valid UTF-8".into(),
                Vec::new(),
                false,
            );
        }
    };
    let pack_text = match std::str::from_utf8(pack_bytes) {
        Ok(text) => text,
        Err(_) => {
            return (
                SkillConflictDiffKind::Unreadable,
                "Pinned Pack SKILL.md is not valid UTF-8".into(),
                Vec::new(),
                false,
            );
        }
    };

    if local_truncated {
        let pack_sha = sha256_hex(pack_bytes);
        let exact_same = local_sha256.is_some_and(|sha| sha == pack_sha)
            && local_total_bytes == Some(pack_bytes.len() as u64);
        if exact_same {
            return (
                SkillConflictDiffKind::Identical,
                format!("Identical to Pack {pack_name} @{short_commit}"),
                vec![
                    SkillConflictDiffLine {
                        kind: SkillConflictDiffLineKind::Meta,
                        text: format!(
                            "@@ Identical content (matches Pack {pack_name} @{short_commit}) @@"
                        ),
                    },
                    SkillConflictDiffLine {
                        kind: SkillConflictDiffLineKind::Context,
                        text: "  No differences between local copy and pinned Pack revision."
                            .into(),
                    },
                ],
                false,
            );
        }
    } else if split_normalized_lines(local_text) == split_normalized_lines(pack_text) {
        return (
            SkillConflictDiffKind::Identical,
            format!("Identical to Pack {pack_name} @{short_commit}"),
            vec![
                SkillConflictDiffLine {
                    kind: SkillConflictDiffLineKind::Meta,
                    text: format!(
                        "@@ Identical content (matches Pack {pack_name} @{short_commit}) @@"
                    ),
                },
                SkillConflictDiffLine {
                    kind: SkillConflictDiffLineKind::Context,
                    text: "  No differences between local copy and pinned Pack revision.".into(),
                },
            ],
            false,
        );
    }

    let (pack_preview, pack_truncated) = utf8_prefix(pack_text, MAX_PREVIEW_INPUT_BYTES);
    let input_truncated = local_truncated || pack_truncated;
    if split_normalized_lines(local_text) == split_normalized_lines(pack_preview) && input_truncated
    {
        let lines = vec![
            SkillConflictDiffLine {
                kind: SkillConflictDiffLineKind::Meta,
                text: format!("@@ local ({local_label}) vs Pack {pack_name} @{short_commit} @@"),
            },
            SkillConflictDiffLine {
                kind: SkillConflictDiffLineKind::Meta,
                text: "... differences occur beyond the 64 KiB preview limit ...".into(),
            },
        ];
        return (
            SkillConflictDiffKind::Changed,
            format!("Changed beyond first 64 KiB vs Pack @{short_commit}"),
            lines,
            true,
        );
    }

    build_diff_inner(
        local_text,
        pack_preview,
        local_label,
        pack_name,
        short_commit,
        input_truncated,
    )
}

#[cfg(test)]
fn build_diff(
    local_text: &str,
    pack_text: &str,
    local_label: &str,
    pack_name: &str,
    short_commit: &str,
) -> (
    SkillConflictDiffKind,
    String,
    Vec<SkillConflictDiffLine>,
    bool,
) {
    build_diff_from_bytes(
        local_text.as_bytes(),
        Some(local_text.len() as u64),
        None,
        pack_text.as_bytes(),
        local_label,
        pack_name,
        short_commit,
    )
}

fn build_diff_inner(
    local_text: &str,
    pack_text: &str,
    local_label: &str,
    pack_name: &str,
    short_commit: &str,
    input_truncated: bool,
) -> (
    SkillConflictDiffKind,
    String,
    Vec<SkillConflictDiffLine>,
    bool,
) {
    let a = split_normalized_lines(local_text);
    let b = split_normalized_lines(pack_text);
    if a == b && !input_truncated {
        return (
            SkillConflictDiffKind::Identical,
            format!("Identical to Pack {pack_name} @{short_commit}"),
            vec![
                SkillConflictDiffLine {
                    kind: SkillConflictDiffLineKind::Meta,
                    text: format!(
                        "@@ Identical content (matches Pack {pack_name} @{short_commit}) @@"
                    ),
                },
                SkillConflictDiffLine {
                    kind: SkillConflictDiffLineKind::Context,
                    text: "  No differences between local copy and pinned Pack revision.".into(),
                },
            ],
            false,
        );
    }
    let ops = line_ops(&a, &b);
    let mut added = 0usize;
    let mut removed = 0usize;
    for op in &ops {
        match op {
            EditOp::Insert(_) => added += 1,
            EditOp::Delete(_) => removed += 1,
            EditOp::Equal(_, _) => {}
        }
    }
    let mut lines = Vec::new();
    lines.push(SkillConflictDiffLine {
        kind: SkillConflictDiffLineKind::Meta,
        text: format!("@@ local ({local_label}) vs Pack {pack_name} @{short_commit} @@"),
    });

    let mut change_indices = Vec::new();
    for (idx, op) in ops.iter().enumerate() {
        if !matches!(op, EditOp::Equal(_, _)) {
            change_indices.push(idx);
        }
    }
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(DIFF_CONTEXT_LINES);
        let end = (idx + DIFF_CONTEXT_LINES + 1).min(ops.len());
        if let Some(last) = ranges.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            ranges.push((start, end));
        }
    }

    for (start, end) in ranges {
        let mut old_start = None;
        let mut new_start = None;
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        for op in &ops[start..end] {
            match *op {
                EditOp::Equal(i, j) => {
                    old_start.get_or_insert(i + 1);
                    new_start.get_or_insert(j + 1);
                    old_count += 1;
                    new_count += 1;
                }
                EditOp::Delete(i) => {
                    old_start.get_or_insert(i + 1);
                    old_count += 1;
                }
                EditOp::Insert(j) => {
                    new_start.get_or_insert(j + 1);
                    new_count += 1;
                }
            }
        }
        let os = old_start.unwrap_or(1);
        let ns = new_start.unwrap_or(1);
        lines.push(SkillConflictDiffLine {
            kind: SkillConflictDiffLineKind::Meta,
            text: format!("@@ -{os},{old_count} +{ns},{new_count} @@"),
        });
        for op in &ops[start..end] {
            match *op {
                EditOp::Equal(i, _) => lines.push(SkillConflictDiffLine {
                    kind: SkillConflictDiffLineKind::Context,
                    text: format!("  {}", a[i]),
                }),
                EditOp::Delete(i) => lines.push(SkillConflictDiffLine {
                    kind: SkillConflictDiffLineKind::Del,
                    text: format!("- {}", a[i]),
                }),
                EditOp::Insert(j) => lines.push(SkillConflictDiffLine {
                    kind: SkillConflictDiffLineKind::Add,
                    text: format!("+ {}", b[j]),
                }),
            }
        }
    }

    let (lines, truncated) = cap_diff_lines(lines, input_truncated);
    let summary = format!("+{added} / -{removed} lines vs Pack @{short_commit}");
    (SkillConflictDiffKind::Changed, summary, lines, truncated)
}

fn aggregate_status(
    installed: Option<&(String, [u8; 3])>,
    override_mode: Option<&str>,
    desired_revision: &str,
) -> SkillSync {
    let Some((revision, states)) = installed else {
        return SkillSync::Missing;
    };
    if states.contains(&1) {
        return if override_mode == Some("keep_local") {
            SkillSync::UsingLocal
        } else {
            SkillSync::Conflict
        };
    }
    if revision != desired_revision {
        return SkillSync::Outdated;
    }
    if states.contains(&2) {
        return SkillSync::SyncedGlobal;
    }
    SkillSync::Synced
}

fn cli_list_from_states(states: [u8; 3], match_state: u8) -> Vec<Cli> {
    let mut out = Vec::new();
    if states[0] == match_state {
        out.push(Cli::Claude);
    }
    if states[1] == match_state {
        out.push(Cli::Codex);
    }
    if states[2] == match_state {
        out.push(Cli::Agy);
    }
    out
}

pub(super) async fn inspect(
    state: &Shared,
    input: InspectSkillConflicts,
) -> std::result::Result<Value, Fault> {
    struct InspectCandidate {
        desired: Desired,
        pack_name: String,
        pack_commit: Option<String>,
        current_status: SkillSync,
        fallback_clis: Vec<Cli>,
    }

    struct PreparedInspect {
        target: OnlineTarget,
        data: PathBuf,
        profile_id: Option<MachineProfileId>,
        profile_name: Option<String>,
        profile_shared_machines: u32,
        entries: Vec<InspectCandidate>,
    }

    let prepared = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        let target = resolve_online_machine(&s, &input.machine_id)?;
        let desired = match &target.machine {
            Some(machine) => s
                .accepted
                .machine_skills(machine.config.profile_id.as_ref().map(|p| p.0.as_str())),
            None => s.accepted.all_skills(),
        };
        let installed = installs(&s.store.db, &target.canonical_id.0)?;
        let overrides = conflict_overrides(&s.store.db, &target.canonical_id.0)?;

        let profile_id = target
            .machine
            .as_ref()
            .and_then(|m| m.config.profile_id.clone());
        let profile_name = profile_id.as_ref().and_then(|pid| {
            s.accepted
                .machine_profile_config(&pid.0)
                .ok()
                .map(|cfg| cfg.name)
        });
        let profile_shared_machines = match &profile_id {
            Some(pid) => s
                .store
                .machines()?
                .into_iter()
                .filter(|m| m.config.profile_id.as_ref() == Some(pid))
                .count() as u32,
            None => 0,
        };

        let desired_by_name: BTreeMap<String, Desired> = desired
            .iter()
            .map(|d| (d.name.clone(), d.clone()))
            .collect();
        let selected: Vec<Desired> = match input.skills.filter(|list| !list.is_empty()) {
            Some(requested) => {
                let mut seen = BTreeSet::new();
                let mut out = Vec::new();
                for name in requested {
                    if !pack::valid_name(&name) {
                        return Err(Fault::invalid(format!("Invalid Skill name {name}")));
                    }
                    if !seen.insert(name.clone()) {
                        continue;
                    }
                    let Some(item) = desired_by_name.get(&name) else {
                        return Err(Fault::invalid(format!(
                            "Skill {name} is not assigned to Machine {}",
                            target.canonical_id.0
                        )));
                    };
                    out.push(item.clone());
                }
                out
            }
            None => desired
                .into_iter()
                .filter(|d| {
                    let row = installed.get(&d.name);
                    let mode = overrides.get(&d.name).map(String::as_str);
                    aggregate_status(row, mode, &d.revision) == SkillSync::Conflict
                })
                .collect(),
        };

        let mut entries = Vec::with_capacity(selected.len());
        for item in selected {
            let pack_name = s
                .accepted
                .skill_pack_name(&item.pack)
                .unwrap_or_else(|| item.pack.clone());
            let pack_commit = s
                .accepted
                .skill_pack_config(&item.pack)
                .ok()
                .and_then(|cfg| cfg.locked_commit);
            let row = installed.get(&item.name);
            let mode = overrides.get(&item.name).map(String::as_str);
            let status = aggregate_status(row, mode, &item.revision);
            let fallback_clis = row
                .map(|(_, states)| {
                    let c = cli_list_from_states(*states, 1);
                    if !c.is_empty() {
                        c
                    } else {
                        cli_list_from_states(*states, 2)
                    }
                })
                .unwrap_or_default();
            entries.push(InspectCandidate {
                desired: item,
                pack_name,
                pack_commit,
                current_status: status,
                fallback_clis,
            });
        }

        PreparedInspect {
            target,
            data: s.data.clone(),
            profile_id,
            profile_name,
            profile_shared_machines,
            entries,
        }
    };

    if prepared.entries.is_empty() {
        return Ok(json!(SkillConflictInspectResult {
            machine_id: prepared.target.canonical_id,
            profile_id: prepared.profile_id,
            profile_name: prepared.profile_name,
            profile_shared_machines: prepared.profile_shared_machines,
            items: Vec::new(),
            manual_command: String::new(),
        }));
    }

    let skill_names: Vec<String> = prepared
        .entries
        .iter()
        .map(|entry| entry.desired.name.clone())
        .collect();
    let (mut peer, on) = connect_target(&prepared.target).await?;
    let stdout = skills::remote(
        &mut peer,
        on.as_deref(),
        skills::script(include_str!("skills_inspect_conflict.sh"), skill_names),
        60,
    )
    .await?;
    let mut parsed = parse_inspect_output(&stdout)?;

    let mut manual_paths = Vec::new();
    let mut items = Vec::with_capacity(prepared.entries.len());

    for InspectCandidate {
        desired,
        pack_name,
        pack_commit,
        current_status,
        fallback_clis,
    } in prepared.entries
    {
        let raw_paths = parsed.paths.remove(&desired.name).unwrap_or_default();
        let mut clis = Vec::new();
        let mut paths = Vec::with_capacity(raw_paths.len());
        for p in &raw_paths {
            if !p.managed_by_troupe {
                manual_paths.push(ManualConflictPath {
                    cli: p.cli.clone(),
                    skill: desired.name.clone(),
                    raw_path: p.raw_path.clone(),
                    is_symlink: p.kind == SkillConflictPathKind::Symlink,
                });
                if !clis.contains(&p.cli) {
                    clis.push(p.cli.clone());
                }
            }
            paths.push(SkillConflictPath {
                cli: p.cli.clone(),
                path: shorten_home(&p.raw_path, &parsed.home),
                kind: p.kind,
                symlink_target: p.symlink_target.clone(),
                managed_by_troupe: p.managed_by_troupe,
                modified_at: p.modified_at.clone(),
            });
        }
        if clis.is_empty() {
            for p in &raw_paths {
                if !clis.contains(&p.cli) {
                    clis.push(p.cli.clone());
                }
            }
        }
        if clis.is_empty() {
            clis = fallback_clis;
        }

        let short_commit: String = pack_commit
            .as_deref()
            .unwrap_or(&desired.revision)
            .chars()
            .take(7)
            .collect();
        let repo = pack::repository(&prepared.data, &desired.pack);
        let pack_md = pack::read_skill_manifest_local(&repo, &desired.revision).await;

        let (diff_kind, diff_summary, diff_lines, diff_truncated) =
            match parsed.local_md.remove(&desired.name) {
                Some(RawLocalMd::Ok {
                    path,
                    modified_at,
                    bytes,
                    total_bytes,
                    sha256,
                }) => {
                    let display_path = shorten_home(&path, &parsed.home);
                    let local_label = match modified_at {
                        Some(ts) => format!("{display_path}, {ts}"),
                        None => display_path,
                    };
                    match pack_md {
                        Ok(pack_bytes) => build_diff_from_bytes(
                            &bytes,
                            total_bytes,
                            sha256.as_deref(),
                            &pack_bytes,
                            &local_label,
                            &pack_name,
                            &short_commit,
                        ),
                        Err(_) => (
                            SkillConflictDiffKind::Unreadable,
                            "Pinned Pack SKILL.md could not be read from local cache".into(),
                            Vec::new(),
                            false,
                        ),
                    }
                }
                Some(RawLocalMd::Unreadable { path }) => (
                    SkillConflictDiffKind::Unreadable,
                    format!(
                        "Local {} could not be read",
                        shorten_home(&path, &parsed.home)
                    ),
                    Vec::new(),
                    false,
                ),
                Some(RawLocalMd::Missing) | None => (
                    SkillConflictDiffKind::MissingLocal,
                    if paths.iter().all(|p| p.managed_by_troupe) && !paths.is_empty() {
                        "Currently linked to Troupe global copy".into()
                    } else {
                        "No local SKILL.md found in colliding path".into()
                    },
                    Vec::new(),
                    false,
                ),
            };

        items.push(SkillConflictItem {
            skill: desired.name,
            pack_id: SkillPackId(desired.pack),
            pack_name,
            pack_commit,
            clis,
            paths,
            diff_kind,
            diff_summary,
            diff_lines,
            diff_truncated,
            recommended: SkillConflictResolution::SyncGlobal,
            current_status,
        });
    }

    let manual_command = build_manual_command(&manual_paths, &parsed.home);
    Ok(json!(SkillConflictInspectResult {
        machine_id: prepared.target.canonical_id,
        profile_id: prepared.profile_id,
        profile_name: prepared.profile_name,
        profile_shared_machines: prepared.profile_shared_machines,
        items,
        manual_command,
    }))
}

fn generate_backup_id(db: &rusqlite::Connection) -> Result<String> {
    let stamp: String = db.query_row("SELECT strftime('%Y%m%d-%H%M%S','now')", [], |r| r.get(0))?;
    let suffix: String = trp::channels::random_id()?.chars().take(8).collect();
    Ok(format!("{stamp}-{suffix}"))
}

fn invalidate_effective_cache(state: &mut State, core: &str) {
    state
        .effective_skill_cache
        .retain(|(cached_core, _, _), _| cached_core != core);
}

pub(super) async fn resolve(
    state: &Shared,
    input: ResolveSkillConflicts,
) -> std::result::Result<Value, Fault> {
    if input.decisions.is_empty() {
        return Err(Fault::invalid(
            "At least one Skill conflict resolution decision is required.".into(),
        ));
    }
    let mut seen = BTreeSet::new();
    for decision in &input.decisions {
        if !pack::valid_name(&decision.skill) {
            return Err(Fault::invalid(format!(
                "Invalid Skill name {}",
                decision.skill
            )));
        }
        if !seen.insert(decision.skill.as_str()) {
            return Err(Fault::invalid(format!(
                "Duplicate resolution decision for Skill {}",
                decision.skill
            )));
        }
    }

    let core = {
        let s = state.borrow();
        let target = resolve_online_machine(&s, &input.machine_id)?;
        if input
            .decisions
            .iter()
            .any(|d| d.resolution == SkillConflictResolution::RemoveFromProfile)
            && target
                .machine
                .as_ref()
                .and_then(|m| m.config.profile_id.as_ref())
                .is_none()
        {
            return Err(Fault::invalid(
                "Machine has no Machine Profile assigned; cannot remove skills from profile."
                    .into(),
            ));
        }
        target.core
    };

    let lock = state.borrow().skill_sync.operations.for_key(&core);
    let _guard = lock.lock().await;

    let (target, desired_before, generated_backup_id) = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        let target = resolve_online_machine(&s, &input.machine_id)?;
        if target.core != core {
            return Err(Fault::invalid(
                "Machine registration changed during Skill conflict resolution.".into(),
            ));
        }
        let desired = desired_for_target(&s, &target)?;
        let desired_names: BTreeSet<&str> = desired.iter().map(|d| d.name.as_str()).collect();
        for decision in &input.decisions {
            if decision.resolution == SkillConflictResolution::SyncGlobal
                && !desired_names.contains(decision.skill.as_str())
            {
                return Err(Fault::invalid(format!(
                    "Skill {} is not assigned to Machine {}",
                    decision.skill, target.canonical_id.0
                )));
            }
        }
        if input
            .decisions
            .iter()
            .any(|d| d.resolution == SkillConflictResolution::RemoveFromProfile)
        {
            let Some(profile_id) = target
                .machine
                .as_ref()
                .and_then(|m| m.config.profile_id.as_ref())
            else {
                return Err(Fault::invalid(
                    "Machine has no Machine Profile assigned; cannot remove skills from profile."
                        .into(),
                ));
            };
            let _ = s.accepted.machine_profile_config(&profile_id.0)?;
        }
        let backup_id = generate_backup_id(&s.store.db)?;
        (target, desired, backup_id)
    };

    let mut synced_global = Vec::new();
    let mut troupe_only = Vec::new();
    let mut kept_local = Vec::new();
    let mut removed_from_profile = Vec::new();
    let mut script_pairs: Vec<String> = Vec::new();

    for decision in &input.decisions {
        match decision.resolution {
            SkillConflictResolution::SyncGlobal => {
                synced_global.push(decision.skill.clone());
                script_pairs.push("sync_global".into());
                script_pairs.push(decision.skill.clone());
            }
            SkillConflictResolution::TroupeOnly => {
                troupe_only.push(decision.skill.clone());
                script_pairs.push("troupe_only".into());
                script_pairs.push(decision.skill.clone());
            }
            SkillConflictResolution::KeepLocal => {
                kept_local.push(decision.skill.clone());
                script_pairs.push("keep_local".into());
                script_pairs.push(decision.skill.clone());
            }
            SkillConflictResolution::RemoveFromProfile => {
                removed_from_profile.push(decision.skill.clone());
            }
        }
    }

    let (mut peer, on) = connect_target(&target).await?;

    if !synced_global.is_empty() {
        skills::push(
            state,
            &target.canonical_id.0,
            &mut peer,
            on.as_deref(),
            &desired_before,
        )
        .await?;
    }

    let (backup_id, backup_path) = if !script_pairs.is_empty() {
        let mut args = vec![generated_backup_id.clone()];
        args.extend(script_pairs);
        let stdout = skills::remote(
            &mut peer,
            on.as_deref(),
            skills::script(include_str!("skills_resolve_conflict.sh"), args),
            skills::SYNC_LIMIT,
        )
        .await
        .map_err(|error| Fault::invalid(format!("{error:#}")))?;
        let mut created_path: Option<String> = None;
        for line in stdout.lines() {
            if let Some(rest) = line.strip_prefix("BACKUP\t")
                && !rest.is_empty()
            {
                created_path = Some(rest.to_owned());
            }
        }
        match created_path {
            Some(path) => (Some(generated_backup_id), Some(path)),
            None => (None, None),
        }
    } else {
        (None, None)
    };

    let with_backup_context = |mut err: Fault| -> Fault {
        if let (Some(id), Some(path)) = (backup_id.as_deref(), backup_path.as_deref()) {
            err.message = format!(
                "{} (backup created: backupId={id}, backupPath={path}; restore with skillConflict.restoreBackup)",
                err.message
            );
        }
        err
    };

    let updated_desired = (|| -> std::result::Result<Vec<Desired>, Fault> {
        let mut s = state.borrow_mut();
        s.read_config()?;
        if !removed_from_profile.is_empty()
            && let Some(profile_id) = target
                .machine
                .as_ref()
                .and_then(|m| m.config.profile_id.as_ref())
        {
            let mut config = s.accepted.machine_profile_config(&profile_id.0)?;
            let remove_set: BTreeSet<&str> =
                removed_from_profile.iter().map(String::as_str).collect();
            config
                .skills
                .retain(|sel| !remove_set.contains(sel.skill.as_str()));
            let mut catalog = s.accepted.clone();
            catalog.run(
                Kind::MachineProfile,
                "update",
                &json!({"id": profile_id.0, "config": config}),
            )?;
            s.publish_config(catalog)?;
        }
        let tx = s.store.db.transaction()?;
        for skill in &synced_global {
            tx.execute(
                "INSERT OR REPLACE INTO skill_conflict_overrides(machine,skill,mode) VALUES(?1,?2,'sync_global')",
                [&target.canonical_id.0, skill],
            )?;
        }
        for skill in &kept_local {
            tx.execute(
                "INSERT OR REPLACE INTO skill_conflict_overrides(machine,skill,mode) VALUES(?1,?2,'keep_local')",
                [&target.canonical_id.0, skill],
            )?;
        }
        for skill in troupe_only.iter().chain(&removed_from_profile) {
            tx.execute(
                "DELETE FROM skill_conflict_overrides WHERE machine=?1 AND skill=?2",
                [&target.canonical_id.0, skill],
            )?;
        }
        tx.commit()?;
        invalidate_effective_cache(&mut s, &target.core);
        let refreshed_target = OnlineTarget {
            canonical_id: target.canonical_id.clone(),
            core: target.core.clone(),
            machine: s
                .store
                .machines()?
                .into_iter()
                .find(|m| m.id == target.canonical_id),
        };
        Ok(desired_for_target(&s, &refreshed_target)?)
    })()
    .map_err(with_backup_context)?;

    let sync_result = skills::push(
        state,
        &target.canonical_id.0,
        &mut peer,
        on.as_deref(),
        &updated_desired,
    )
    .await;
    let failure = sync_result.as_ref().err().map(|e| format!("{e:#}"));
    skills::record(&mut state.borrow_mut(), &target.canonical_id.0, sync_result);
    if let Some(message) = failure {
        return Err(with_backup_context(
            anyhow::anyhow!("Skill sync failed: {message}").into(),
        ));
    }

    Ok(json!(SkillConflictResolveResult {
        machine_id: target.canonical_id,
        backup_id,
        backup_path,
        synced_global,
        troupe_only,
        kept_local,
        removed_from_profile,
    }))
}

pub(super) async fn restore_backup(
    state: &Shared,
    input: RestoreSkillConflictBackup,
) -> std::result::Result<Value, Fault> {
    if !valid_backup_id(&input.backup_id) {
        return Err(Fault::invalid(format!(
            "Invalid backup ID {}",
            input.backup_id
        )));
    }
    let core = {
        let s = state.borrow();
        resolve_online_machine(&s, &input.machine_id)?.core
    };
    let lock = state.borrow().skill_sync.operations.for_key(&core);
    let _guard = lock.lock().await;

    let target = {
        let mut s = state.borrow_mut();
        s.read_config()?;
        let target = resolve_online_machine(&s, &input.machine_id)?;
        if target.core != core {
            return Err(Fault::invalid(
                "Machine registration changed during Skill conflict backup restore.".into(),
            ));
        }
        target
    };

    let (mut peer, on) = connect_target(&target).await?;
    let stdout = skills::remote(
        &mut peer,
        on.as_deref(),
        skills::script(
            include_str!("skills_restore_conflict.sh"),
            [input.backup_id.clone()],
        ),
        skills::SYNC_LIMIT,
    )
    .await
    .map_err(|error| Fault::invalid(format!("{error:#}")))?;

    let mut restored_paths = Vec::new();
    let mut restored_skill_set = BTreeSet::new();
    for line in stdout.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.first().copied() == Some("RESTORED") && fields.len() >= 3 {
            restored_skill_set.insert(fields[1].to_owned());
            restored_paths.push(fields[2].to_owned());
        }
    }
    let restored_skills: Vec<String> = restored_skill_set.into_iter().collect();

    let desired = {
        let mut s = state.borrow_mut();
        let tx = s.store.db.transaction()?;
        for skill in &restored_skills {
            tx.execute(
                "DELETE FROM skill_conflict_overrides WHERE machine=?1 AND skill=?2",
                [&target.canonical_id.0, skill],
            )?;
        }
        tx.commit()?;
        invalidate_effective_cache(&mut s, &target.core);
        s.read_config()?;
        let refreshed_target = OnlineTarget {
            canonical_id: target.canonical_id.clone(),
            core: target.core.clone(),
            machine: s
                .store
                .machines()?
                .into_iter()
                .find(|m| m.id == target.canonical_id),
        };
        desired_for_target(&s, &refreshed_target)?
    };

    let sync_result = skills::push(
        state,
        &target.canonical_id.0,
        &mut peer,
        on.as_deref(),
        &desired,
    )
    .await;
    let failure = sync_result.as_ref().err().map(|e| format!("{e:#}"));
    skills::record(&mut state.borrow_mut(), &target.canonical_id.0, sync_result);
    if let Some(message) = failure {
        return Err(anyhow::anyhow!("Skill sync failed: {message}").into());
    }

    Ok(json!(SkillConflictRestoreResult {
        machine_id: target.canonical_id,
        backup_id: input.backup_id,
        restored_paths,
        restored_skills,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_id_validation_blocks_traversal_and_control_chars() {
        assert!(valid_backup_id("20261223-194500-a1b2c3d4"));
        assert!(valid_backup_id("backup_01"));
        assert!(!valid_backup_id(""));
        assert!(!valid_backup_id("../etc"));
        assert!(!valid_backup_id("a/b"));
        assert!(!valid_backup_id("a..b"));
        assert!(!valid_backup_id("backup id"));
        assert!(!valid_backup_id("backup\nid"));
        assert!(!valid_backup_id("backup\0id"));
    }

    #[test]
    fn build_diff_reports_identical_changed_and_truncation() {
        let (kind, summary, lines, truncated) = build_diff(
            "line 1\r\nline 2\r\n",
            "line 1\nline 2\n",
            "~/.agents/skills/demo/SKILL.md",
            "skills",
            "6634aff",
        );
        assert_eq!(kind, SkillConflictDiffKind::Identical);
        assert!(summary.contains("Identical"));
        assert!(!truncated);
        assert_eq!(lines.len(), 2);

        let (kind, summary, lines, truncated) = build_diff(
            "a\nb\nc\nd\n",
            "a\nb-new\nc\nd\ne\n",
            "~/.agents/skills/demo/SKILL.md",
            "skills",
            "6634aff",
        );
        assert_eq!(kind, SkillConflictDiffKind::Changed);
        assert!(summary.contains("+2 / -1"));
        assert!(!truncated);
        assert!(
            lines
                .iter()
                .any(|l| l.kind == SkillConflictDiffLineKind::Del && l.text == "- b")
        );
        assert!(
            lines
                .iter()
                .any(|l| l.kind == SkillConflictDiffLineKind::Add && l.text == "+ b-new")
        );

        let big_local = (0..320)
            .map(|i| format!("old-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let big_pack = (0..320)
            .map(|i| format!("new-{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (kind, _, lines, truncated) = build_diff(
            &big_local,
            &big_pack,
            "~/.agents/skills/big/SKILL.md",
            "skills",
            "6634aff",
        );
        assert_eq!(kind, SkillConflictDiffKind::Changed);
        assert!(truncated);
        assert_eq!(lines.len(), MAX_DIFF_LINES);
        assert!(lines.last().unwrap().text.contains("truncated"));
    }

    #[test]
    fn format_epoch_and_manual_command_quote_paths_safely() {
        assert_eq!(format_epoch_utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(format_epoch_utc(1_766_519_520), "2025-12-23 19:52 UTC");
        let cmd = build_manual_command(
            &[
                ManualConflictPath {
                    cli: Cli::Codex,
                    skill: "implement".into(),
                    raw_path: "/home/alice/.agents/skills/implement".into(),
                    is_symlink: false,
                },
                ManualConflictPath {
                    cli: Cli::Claude,
                    skill: "implement".into(),
                    raw_path: "/home/alice/.claude/skills/implement".into(),
                    is_symlink: true,
                },
                ManualConflictPath {
                    cli: Cli::Codex,
                    skill: "implement".into(),
                    raw_path: "/home/alice/.agents/skills/implement".into(),
                    is_symlink: false,
                },
                ManualConflictPath {
                    cli: Cli::Agy,
                    skill: "custom".into(),
                    raw_path: "/opt/custom dir/it's/skill".into(),
                    is_symlink: false,
                },
            ],
            "/home/alice",
        );
        assert!(cmd.contains("\"$HOME/.agents/skills/implement\""));
        assert!(cmd.contains("\"$HOME/.claude/skills/implement\""));
        assert!(cmd.contains("'/opt/custom dir/it'\"'\"'s/skill'"));
        assert_eq!(cmd.matches("$HOME/.agents/skills/implement").count(), 1);
        assert!(
            cmd.find("$HOME/.claude/skills/implement").unwrap()
                < cmd.find("$HOME/.agents/skills/implement").unwrap(),
            "Symlinks must be moved before real directories: {cmd}"
        );
    }

    #[test]
    fn manual_command_executes_cleanly_on_multi_cli_same_name_symlinks_and_external_dotfiles() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let external = dir.path().join("dotfiles/ext");
        std::fs::create_dir_all(&external).unwrap();
        std::fs::write(external.join("SKILL.md"), "external dotfiles content\n").unwrap();

        for rel in [
            ".claude/skills/same-name",
            ".agents/skills/same-name",
            ".gemini/config/skills/same-name",
            ".agents/skills/linked",
        ] {
            let p = home.join(rel);
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("SKILL.md"), format!("content for {rel}\n")).unwrap();
        }
        std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
        std::fs::create_dir_all(home.join(".gemini/config/skills")).unwrap();
        std::os::unix::fs::symlink(
            "../../.agents/skills/linked",
            home.join(".claude/skills/linked"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            home.join(".agents/skills/linked"),
            home.join(".gemini/config/skills/linked"),
        )
        .unwrap();
        std::os::unix::fs::symlink(&external, home.join(".claude/skills/ext")).unwrap();

        let paths = vec![
            ManualConflictPath {
                cli: Cli::Claude,
                skill: "same-name".into(),
                raw_path: home
                    .join(".claude/skills/same-name")
                    .to_string_lossy()
                    .into_owned(),
                is_symlink: false,
            },
            ManualConflictPath {
                cli: Cli::Codex,
                skill: "same-name".into(),
                raw_path: home
                    .join(".agents/skills/same-name")
                    .to_string_lossy()
                    .into_owned(),
                is_symlink: false,
            },
            ManualConflictPath {
                cli: Cli::Agy,
                skill: "same-name".into(),
                raw_path: home
                    .join(".gemini/config/skills/same-name")
                    .to_string_lossy()
                    .into_owned(),
                is_symlink: false,
            },
            ManualConflictPath {
                cli: Cli::Codex,
                skill: "linked".into(),
                raw_path: home
                    .join(".agents/skills/linked")
                    .to_string_lossy()
                    .into_owned(),
                is_symlink: false,
            },
            ManualConflictPath {
                cli: Cli::Claude,
                skill: "linked".into(),
                raw_path: home
                    .join(".claude/skills/linked")
                    .to_string_lossy()
                    .into_owned(),
                is_symlink: true,
            },
            ManualConflictPath {
                cli: Cli::Agy,
                skill: "linked".into(),
                raw_path: home
                    .join(".gemini/config/skills/linked")
                    .to_string_lossy()
                    .into_owned(),
                is_symlink: true,
            },
            ManualConflictPath {
                cli: Cli::Claude,
                skill: "ext".into(),
                raw_path: home
                    .join(".claude/skills/ext")
                    .to_string_lossy()
                    .into_owned(),
                is_symlink: true,
            },
        ];
        let cmd = build_manual_command(&paths, &home.to_string_lossy());
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(&cmd)
            .env("HOME", &home)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "manual_command failed: stdout={} stderr={}\ncmd={cmd}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        for entry in &paths {
            assert!(
                std::fs::symlink_metadata(&entry.raw_path).is_err(),
                "Colliding path must be cleared: {}",
                entry.raw_path
            );
        }
        assert_eq!(
            std::fs::read_to_string(external.join("SKILL.md")).unwrap(),
            "external dotfiles content\n",
            "External dotfiles target directory must remain intact"
        );
    }

    #[test]
    fn inspect_script_and_diff_handle_over_64kib_utf8_boundary_identical_tail_diff_and_single_line_cap()
     {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let skill_dir = home.join(".agents/skills/utf8-big");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let mut content = "a".repeat(65_535);
        content.push_str("\u{4e2d}\u{6587}\u{7ed3}\u{5c3e}\n");
        std::fs::write(skill_dir.join("SKILL.md"), &content).unwrap();

        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(include_str!("skills_inspect_conflict.sh"))
            .arg("sh")
            .arg("utf8-big")
            .env("HOME", &home)
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("CODEX_HOME", home.join(".codex"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "inspect script failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !home.join(".local/share/troupe").exists(),
            "Read-only inspect script must not create $base directory"
        );
        let parsed = parse_inspect_output(&String::from_utf8(output.stdout).unwrap()).unwrap();
        let Some(RawLocalMd::Ok {
            bytes,
            total_bytes,
            sha256,
            ..
        }) = parsed.local_md.get("utf8-big")
        else {
            panic!("expected RawLocalMd::Ok");
        };
        assert_eq!(*total_bytes, Some(content.len() as u64));
        assert!(bytes.len() == 65_536 && std::str::from_utf8(bytes).is_err());

        let (kind, _, _, truncated) = build_diff_from_bytes(
            bytes,
            *total_bytes,
            sha256.as_deref(),
            content.as_bytes(),
            "~/.agents/skills/utf8-big/SKILL.md",
            "Pack",
            "abc1234",
        );
        assert_eq!(kind, SkillConflictDiffKind::Identical);
        assert!(!truncated);

        let mut tail_changed = content.clone();
        tail_changed.push_str("extra tail line\n");
        let (kind, summary, lines, truncated) = build_diff_from_bytes(
            bytes,
            *total_bytes,
            sha256.as_deref(),
            tail_changed.as_bytes(),
            "~/.agents/skills/utf8-big/SKILL.md",
            "Pack",
            "abc1234",
        );
        assert_eq!(kind, SkillConflictDiffKind::Changed);
        assert!(truncated);
        assert!(summary.contains("64 KiB"), "{summary}");
        assert!(!lines.is_empty());

        let binary = [0xff_u8, 0xfe, 0x00, 0x01];
        let (kind, _, _, _) = build_diff_from_bytes(
            &binary,
            Some(binary.len() as u64),
            None,
            b"valid pack\n",
            "~/.agents/skills/bin/SKILL.md",
            "Pack",
            "abc1234",
        );
        assert_eq!(kind, SkillConflictDiffKind::Unreadable);

        let huge_line_local = format!("x{}\n", "a".repeat(80_000));
        let huge_line_pack = format!("y{}\n", "b".repeat(80_000));
        let (kind, _, lines, truncated) = build_diff_from_bytes(
            &huge_line_local.as_bytes()[..65_536],
            Some(huge_line_local.len() as u64),
            Some(&sha256_hex(huge_line_local.as_bytes())),
            huge_line_pack.as_bytes(),
            "~/.agents/skills/huge/SKILL.md",
            "Pack",
            "abc1234",
        );
        assert_eq!(kind, SkillConflictDiffKind::Changed);
        assert!(truncated);
        assert!(lines.len() <= MAX_DIFF_LINES);
        let diff_bytes: usize = lines.iter().map(|l| l.text.len()).sum();
        assert!(
            diff_bytes <= MAX_DIFF_BYTES,
            "diff_lines bytes {diff_bytes} exceeded {MAX_DIFF_BYTES}"
        );
    }

    #[test]
    fn resolve_script_preflight_blocks_partial_mutations_and_filters_cli_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let xdg = home.join(".local/share");
        let skills_root = xdg.join("troupe/skills");
        std::fs::create_dir_all(skills_root.join("okskill")).unwrap();
        std::fs::write(skills_root.join("okskill/SKILL.md"), "pack ok\n").unwrap();

        let ok_local = home.join(".claude/skills/okskill");
        let bad_local = home.join(".claude/skills/badskill");
        std::fs::create_dir_all(&ok_local).unwrap();
        std::fs::create_dir_all(&bad_local).unwrap();
        std::fs::write(ok_local.join("SKILL.md"), "local ok\n").unwrap();
        std::fs::write(bad_local.join("SKILL.md"), "local bad\n").unwrap();

        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(include_str!("skills_resolve_conflict.sh"))
            .arg("sh")
            .arg("bkp-missing-second")
            .arg("sync_global")
            .arg("okskill")
            .arg("sync_global")
            .arg("badskill")
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &xdg)
            .env("CODEX_HOME", home.join(".codex"))
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert_eq!(
            std::fs::read_to_string(ok_local.join("SKILL.md")).unwrap(),
            "local ok\n",
            "First skill must remain untouched when preflight fails on second skill"
        );
        assert_eq!(
            std::fs::read_to_string(bad_local.join("SKILL.md")).unwrap(),
            "local bad\n",
            "Second skill must remain untouched when preflight fails"
        );
        assert!(
            !xdg.join("troupe/conflict-backups/bkp-missing-second")
                .exists(),
            "Preflight failure must not create backup directory"
        );

        std::fs::create_dir_all(skills_root.join("ctlskill")).unwrap();
        std::os::unix::fs::symlink("/tmp/bad\ttarget", home.join(".claude/skills/ctlskill"))
            .unwrap();
        let ctl_out = std::process::Command::new("sh")
            .arg("-c")
            .arg(include_str!("skills_resolve_conflict.sh"))
            .arg("sh")
            .arg("bkp-ctl")
            .arg("sync_global")
            .arg("okskill")
            .arg("sync_global")
            .arg("ctlskill")
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &xdg)
            .env("CODEX_HOME", home.join(".codex"))
            .output()
            .unwrap();
        assert!(!ctl_out.status.success());
        assert_eq!(
            std::fs::read_to_string(ok_local.join("SKILL.md")).unwrap(),
            "local ok\n"
        );
        assert!(std::fs::symlink_metadata(home.join(".claude/skills/ctlskill")).is_ok());
        assert!(!xdg.join("troupe/conflict-backups/bkp-ctl").exists());

        let solo_out = std::process::Command::new("sh")
            .arg("-c")
            .arg(include_str!("skills_resolve_conflict.sh"))
            .arg("sh")
            .arg("bkp-solo")
            .arg("sync_global")
            .arg("okskill")
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &xdg)
            .env("CODEX_HOME", home.join(".codex"))
            .output()
            .unwrap();
        assert!(
            solo_out.status.success(),
            "solo sync_global failed: {}",
            String::from_utf8_lossy(&solo_out.stderr)
        );
        assert_eq!(
            std::fs::read_link(home.join(".claude/skills/okskill")).unwrap(),
            skills_root.join("okskill")
        );
        assert!(
            !home.join(".agents").exists() && !home.join(".gemini").exists(),
            "Single-CLI host must not create unused ~/.agents or ~/.gemini directories"
        );

        let keep_reject = std::process::Command::new("sh")
            .arg("-c")
            .arg(include_str!("skills_resolve_conflict.sh"))
            .arg("sh")
            .arg("bkp-keep-invalid")
            .arg("keep_local")
            .arg("okskill")
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &xdg)
            .env("CODEX_HOME", home.join(".codex"))
            .output()
            .unwrap();
        assert!(!keep_reject.status.success());
        assert!(
            String::from_utf8_lossy(&keep_reject.stderr).contains("no local non-Troupe copy"),
            "{}",
            String::from_utf8_lossy(&keep_reject.stderr)
        );
        assert_eq!(
            std::fs::read_link(home.join(".claude/skills/okskill")).unwrap(),
            skills_root.join("okskill"),
            "Rejected keep_local must leave existing Troupe symlink intact"
        );

        let custom_codex = dir.path().join("custom-codex");
        std::fs::create_dir_all(custom_codex.join("skills/cxskill")).unwrap();
        std::fs::write(custom_codex.join("skills/cxskill/SKILL.md"), "local cx\n").unwrap();
        std::fs::create_dir_all(skills_root.join("cxskill")).unwrap();
        let cx_out = std::process::Command::new("sh")
            .arg("-c")
            .arg(include_str!("skills_resolve_conflict.sh"))
            .arg("sh")
            .arg("bkp-cx")
            .arg("sync_global")
            .arg("cxskill")
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &xdg)
            .env("CODEX_HOME", &custom_codex)
            .output()
            .unwrap();
        assert!(
            cx_out.status.success(),
            "custom CODEX_HOME sync_global failed: {}",
            String::from_utf8_lossy(&cx_out.stderr)
        );
        assert_eq!(
            std::fs::read_link(custom_codex.join("skills/cxskill")).unwrap(),
            skills_root.join("cxskill")
        );
        assert!(
            !home.join(".agents/skills/cxskill").exists(),
            "Custom CODEX_HOME link must not double-link ~/.agents/skills"
        );
    }
}
