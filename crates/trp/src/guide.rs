use anyhow::{Result, bail, ensure};
use serde::Serialize;
use troupe_contract::domain::{BuiltInGuide, BuiltInGuideReference};

const GUIDE_HELP: &str = "trp guide list [--json]
trp guide get TOPIC [--references | --reference NAME | --full] [--json]";

struct ReferenceSpec {
    name: &'static str,
    title: &'static str,
    content: &'static str,
}

struct GuideSpec {
    topic: &'static str,
    title: &'static str,
    summary: &'static str,
    stub: &'static str,
    references: &'static [ReferenceSpec],
}

const MANAGER_WORKFLOW_STUB: &str = r#"# Manager Workflow

Coordinate Sessions, board items, on-demand Roles, dispatches, and verifications in Troupe.

## Repository and Session Discipline
- Use the Session directory as your working directory for Git Projects; treat the Project repository as read-only.
- Always pass `git -C <repository-directory>` and `gh ... --repo <hosted-repository>` explicitly.
- Run `git -C <repository-directory> fetch origin` and inspect `origin/<integration-branch>` before reading code.
- Read `CLAUDE.md`, `AGENTS.md`, or `.agents/AGENTS.md` on the integration branch for Project conventions.
- In a plain non-Git directory Project, work directly in the Project directory and keep Session, task, and result files in the Session directory.

## Asking the User to Choose
- End your reply with a separate paragraph whose first line is `Options:`.
- Put each choice on its own line prefixed with `- `, phrased as a direct user reply.
- The user's selection arrives back verbatim as the next message.

## Board Subtask Tracking
- Link tickets, PRs, prototypes and reports to the corresponding subtask using HTTPS as soon as they are available.
- Create a subtask: `trp item create <item-id> --title <title> --op <operation-id>`
- Create and link in one step: add `--url <https-url> [--kind ticket|pr|doc|report] [--provider <name>] [--external-id <ref>] [--label <label>]`.
- Upsert or link later: `trp item upsert <item-id> --op <operation-id> ...` or `trp item link <item-id> --url <https-url> --op <operation-id>`.
- Update state or description: `trp item update <item-id> --state planned|inProgress|blocked|done --expected-version <n> --op <operation-id>`.
- Close a completed subtask: `trp item close <item-id> --op <operation-id>`.
- Use a fresh `--op` ID for every distinct change and reuse the same `--op` ID only when retrying that exact call.

## Worktree, On-Demand Roles, and Dispatch Loop
1. Start a Worktree when ready to execute: `trp worktree start --name <name> [--team <team>]`.
2. Start Roles on demand with `trp pane add <role>`, or let `trp agent prompt <role> <text>` launch the first instance automatically and wait for readiness.
3. Dispatch work and capture the returned `dispatch:<id>`:
   `trp agent prompt <agent> <text> [--repo <owner/repo> --pr <number>] [--item <item-id>] [--after-dispatch <id>] [--summary <text>]`
4. Wait for child Role updates with `trp wait`.
5. Roles report back via `trp report <result> [--file <path>] [--dispatch <id>]`, forwarded as `<troupe from="<agent>">`.
6. Verify every report explicitly:
   - Accept the report, including a review requesting changes: `trp pane ok <agent> --dispatch <id>`
   - Request rework: `trp pane fail <agent> --dispatch <id> --reason <reason>`

## When to Load Detailed References
- Role blocked on a confirmation prompt or permission dialog:
  `trp guide get manager-workflow --reference confirmation-prompts`
- Multi-dispatch disambiguation, `--after-dispatch` retry chains, or repeated-failure fallback:
  `trp guide get manager-workflow --reference dispatch-retry-chain`
- Submitting conclusion files, archiving, or abandoning a Worktree:
  `trp guide get worktree-lifecycle`
- Maintaining Project settings or Project Home Widgets:
  `trp guide get widget-dashboard`
- Moving Roles across Machines, cross-CLI Handoff, or recovery:
  `trp guide get handoff-and-recovery`"#;

const CONFIRMATION_PROMPTS_REF: &str = r#"# Answering Role Confirmation Prompts

## Authorization Rule
- Read the Role's blocked prompt carefully before taking action.
- Answer a confirmation prompt only when the Role definition explicitly permits the Manager to answer that prompt.
- Leave every other permission prompt, product choice, or destructive confirmation to the user.

## Sending Keys with `trp pane answer`
- Command: `trp pane answer <agent> <key>...`
- Pass herdr-core key names separated by spaces, for example:
  - `trp pane answer rd enter`
  - `trp pane answer rd y enter`
  - `trp pane answer reviewer esc`
  - `trp pane answer reviewer 2 enter`
- `enter` is never appended automatically; include it explicitly when the prompt requires confirmation.

## Timing, Hold Window, and Codex Questions
- The control plane checks that the target Pane is currently blocked and awaiting confirmation before sending keys.
- Repeated answers while the Role status has not changed are rejected during the 3-second (`3000 ms`) hold window.
- If the prompt remains visible after answering, wait at least 3 seconds and inspect the updated status before sending another answer.
- For Codex collapsed question prompts, the control plane automatically prepends `shift+left` before your keys so the prompt expands before selecting an option.
- If the control plane reports uncertain delivery, do not resend blindly; check the Pane state first."#;

const DISPATCH_RETRY_CHAIN_REF: &str = r#"# Dispatch Verification and Retry Chains

## Capturing and Matching Dispatch IDs
- Every successful `trp agent prompt` prints a `dispatch:<id>` identifier; store it alongside the board item.
- Attach context at dispatch time when available:
  - `--item <item-id>` binds the dispatch to a board subtask in this Session.
  - `--summary <text>` records a short summary for board history.
  - `--repo <owner/repo> --pr <number>` targets a pull request review (accepted only for Reviewer Roles, with PR number >= 1).
- The control plane validates `--item`, `--after-dispatch`, and `--repo`/`--pr` before creating dormant Role Panes or `git worktree` directories.

## Delivery PRs
- Coding Roles register delivery with `trp report <result> --pr <number> [--supersedes <old-pr>]`. Links in report text remain references.
- Managers can use `trp delivery register --pr <number>` or `trp delivery supersede <old-pr> --by <new-pr>`. Only replace an unmerged PR. Hosting verification determines merge status and the actual target branch.

## Explicit Verification
- Reviewers use `trp report <result> --dispatch <id> --verdict approved|changes-requested [--repo <owner/repo>] [--pr <number>] [--head <40-hex-sha>]`. Use the assigned repository, PR and HEAD. Omitted fields inherit the review target.
- Call `trp pane ok <agent> --dispatch <id>` to acknowledge receipt and reset the failure count. This confirms the pending verdict, including requests for changes. A missing verdict is unknown.
- To supply or override a Reviewer verdict, add `--verdict approved|changes-requested [--repo <owner/repo>] [--pr <number>] [--head <40-hex-sha>]` to `trp pane ok`. Approval applies to the reviewed HEAD. Only a verified merge completes the PR.
- Call `trp pane fail <agent> --dispatch <id> --reason <reason>` with a non-empty reason when the reporting Role must redo the assignment. This invalidates a pending verdict.
- When multiple dispatches are active or recent on one Pane, match the report to its exact `dispatch:<id>` before verifying.

## Chaining Retries and Automatic Fallback
- When reassigning or retrying a failed or superseded dispatch, pass `--after-dispatch <previous-id>` so board events link the attempts in sequence.
- Under automatic model selection, 2 consecutive `trp pane fail` verifications at the same CLI Profile level trigger an automatic switch to the next level in the Role's Team CLI order.
- The switch waits until the Pane is `idle` or `done` and at least 10 seconds have elapsed since the user's last keypress in that Pane."#;

const WORKTREE_LIFECYCLE_STUB: &str = r#"# Worktree Lifecycle

Manage a Worktree from start through delivery, archival, or abandonment.

## Session and Worktree Phases
- A Session starts as `draft` until bound to a Worktree (`executing`).
- In V1, each Session binds to at most one Worktree permanently.
- Delivery transitions the Session to `delivered`; abandoning transitions it to `abandoning`.
- Archival completes the lifecycle (`archived`), releasing terminals, directories, and clean branches while preserving read-only conversation history and result files.

## Starting a Worktree
- Run `trp worktree start --name <name> [--team <team>]` as Manager.
- Starting a Worktree freezes the Team roster, Role definitions, CLI Profiles, and Role Skill snapshots for `claude`, `agy`, and `codex` Panes.
- Coding Roles (`writesCode: true`) receive isolated `git worktree` directories and `troupe/<agent>/<session>-<name>` branches.
- Read-only Roles run in their Pane directories without creating a `git worktree` or branch.
- Plain non-Git Projects run directly in the Project directory while storing Session files under the Session directory.

## Delivering Results
- Announce completion with `trp deliver --file <path> [--file <path>]...`.
- Paths resolve relative to the Manager's working directory and must point to existing, non-empty, readable regular files; files outside the Session directory are accepted and synced as `delivered/<hash>-<basename>` (by contrast, `trp report --file` for Roles is restricted to files inside the Role's Session directory).
- `trp deliver` can be called again while the Session is `executing` or `delivered` to refresh submitted result files before archival.
- The control plane syncs authoritative copies of delivered files, marks the Session `delivered`, and recovers any secondary Machine delivery branches that do not yet have pull requests.

## Archiving Accepted Work
- For Git Projects, run `trp archive` only if the user explicitly requests archival or the control plane sends a delivery PR check notice. First verify that all delivery PRs are merged or closed. Never treat approval to merge a PR, the merge itself, or acceptance of the work as an archival request.
- Use `gh ... --repo <hosted-repository>` when checking GitHub. Check both the primary Machine and any secondary development Machines for uncommitted edits or unpushed commits before archiving.
- For plain directories, run `trp archive` only if the user explicitly requests archival. First verify that all deliverables are complete. Never treat acceptance of the work as an archival request. Archival preserves all user files in a plain directory.

## Abandoning Unfinished Work
- Run `trp worktree abandon` at the user's request to enter `abandoning` and start cleanup.
- If the control plane asks you to close delivery PRs first, close remaining open delivery PRs for this Worktree, keep remote branches, and confirm with `trp worktree abandon --prs-closed`.
- Dirty `git worktree` checkouts and unpushed commits are preserved as `leftovers` rather than force-deleted.
- In plain non-Git directories, `trp worktree abandon` skips PR checks and preserves all user files.

## When to Load Detailed References
- Archival preflight checks, pipeline steps, offline Machine waits, and busy process holders:
  `trp guide get worktree-lifecycle --reference archive-checklist`
- Abandoning with open PRs, dirty working trees, unpushed commits, and leftover retention:
  `trp guide get worktree-lifecycle --reference abandon-cleanup`
- Cross-Machine Handoff leftovers or recovery before archival:
  `trp guide get handoff-and-recovery`"#;

const ARCHIVE_CHECKLIST_REF: &str = r#"# Archive Preflight and Blocker Checklist

## Preconditions
- `trp archive` is accepted only when the Session phase is `delivered`.
- Verify that all conclusion files were submitted via `trp deliver --file <path>`.
- For Git Projects, run `trp archive` only if the user explicitly requests archival or the control plane sends a delivery PR check notice. First verify that all delivery PRs are merged or closed. Never treat approval to merge a PR, the merge itself, or acceptance of the work as an archival request.
- For plain directories, run `trp archive` only if the user explicitly requests archival. First verify that all deliverables are complete. Never treat acceptance of the work as an archival request. Archival preserves all user files in a plain directory.

## Hosting Verification
- When Project hosting credentials are `ready`, the control plane probes every Worktree branch and blocks `preflight` if any delivery PR is still `open`.
- When the Worktree has Git branches and hosting credentials are missing or not `ready`, a user archival request blocks at `preflight`. The control plane sends the Manager a delivery PR check notice to verify all delivery PRs are merged or closed before running `trp archive`.

## Archival Pipeline Steps
The control plane executes archival sequentially across 9 stages:
1. `preflight`: check offline takeovers, PR status, and Git cleanliness across primary and secondary Machines.
2. `copyFiles`: copy retained conclusion and artifact files into the archive record.
3. `stopManager`: stop the Manager terminal (or defer cleanup debt if its Machine is offline).
4. `readConversation`: finalize the archived conversation record.
5. `saveScreens`: capture final terminal screen snapshots.
6. `stopTerminals`: stop remaining Role and shell terminals.
7. `checkDirectories`: inspect Worktree directories for external processes holding them open.
8. `cleanup`: remove clean `git worktree` checkouts, `troupe/*` local branches, and temporary runtime directories.
9. `finalize`: persist the read-only `ArchiveRecord` and set the Session phase to `archived`.

## Common Archival Blockers
- If any delivery PR is open, wait until all are merged or closed. Retry `trp archive` only if the preconditions still hold.
- Uncommitted changes, unpushed commits, or unmerged branches in a `git worktree`: commit/push/merge or handle with the user before retrying.
- Offline takeover or offline required Machine: archival reports `waitingMachineId` until the Machine reconnects.
- Busy directory holders (`checkDirectories`): stop the listed PIDs or let the user confirm holder termination in the UI before retrying."#;

const ABANDON_CLEANUP_REF: &str = r#"# Abandon Workflow and Cleanup Retention

## Initiating Abandonment
- Run `trp worktree abandon` when the user asks to cancel or abandon an active Worktree.
- The Session transitions immediately to `abandoning` and the control plane begins cleanup from `preflight`.
- Withdrawing a Worktree from the UI follows the same abandonment rules.

## Closing Open Delivery PRs
- If hosting access is `ready` on the control plane, `preflight` automatically attempts to close open delivery PRs for the Worktree's branches.
- If hosting access is not `ready` and the Worktree created Git branches, archival pauses at `preflight` and instructs the Manager:
  1. Identify and close all remaining open delivery PRs for this Worktree using `gh ... --repo <hosted-repository>`.
  2. Keep the remote branches intact; do not delete them during abandon.
  3. Confirm closure by running `trp worktree abandon --prs-closed`.
- Passing `--prs-closed` resumes cleanup and marks previously open delivery branches as `closed`.

## Safe Retention of Dirty or Unpushed Work
- Abandonment never force-deletes dirty `git worktree` directories or unpushed local commits.
- Clean checkouts and merged/empty `troupe/*` branches are removed normally.
- Any checkout with uncommitted modifications or unpushed commits is retained on disk and recorded under archive `leftovers` (or `wakeLeftovers`) so the user can inspect or explicitly delete it later after confirmation.

## Plain Non-Git Directories
- Plain directories have no Git branches or PR checks.
- `trp worktree abandon` transitions the Session to `abandoning`, stops Troupe terminals, and archives the Session while preserving every user file in the plain directory."#;

const WIDGET_DASHBOARD_STUB: &str = r#"# Widget Dashboard

Maintain Project Home settings, integration branch, Team roster, custom Widgets, and portable templates.

## Inspect Before Writing
- Always run `trp project get` first to read the current Project, `managerId`, dashboard `revision`, `integrationBranch`, `teamId`, `teams`, `roles`, `cliProfiles`, `widgets`, and `layout`.
- Every configuration write requires `--expected-revision <rev>` matching the current revision.
- On error `1008` (`revisionConflict` with `currentRevision`), re-read with `trp project get`, verify the desired change against the latest state, and re-confirm with the user before retrying.

## Project Settings Commands
- Update integration branch:
  `trp project set-branch <branch> --expected-revision <rev>`
- Update Manager Team roster (reads a JSON array of `TeamRole` entries; use `-` for stdin):
  `trp project set-team --json <file|-> --expected-revision <rev>`

## Widget Read and Refresh Commands
- Inspect schema, required mode fields, and sample payloads:
  `trp widget schema`
- List all built-in and custom Widgets plus layout:
  `trp widget list`
- Inspect one Widget's definition, placement, approval, snapshot, and latest diagnostic:
  `trp widget get <id>`
- Schedule collection (all Widgets or one ID):
  `trp widget refresh [<id>]`

## Widget Write and Template Commands
- Create or update a custom Widget (pass `--pin` to place on the dashboard grid):
  `trp widget upsert --json <file|-> --expected-revision <rev> [--pin]`
- Replace the full dashboard grid layout:
  `trp widget layout --json <file|-> --expected-revision <rev>`
- Delete a custom Widget and its placement:
  `trp widget delete <id> --expected-revision <rev>`
- Export portable template JSON (`schemaVersion: 1`, credentials blocked, local paths stripped):
  `trp widget export [--widget <id>]`
- Import a template (existing Widget IDs skip unless `--overwrite` is supplied):
  `trp widget import --file <path> [--overwrite] --expected-revision <rev>`

## Approval and First-Collection Receipt
- `trp widget upsert` returns `status: "pending_approval"` directly (with `approvalId`, `commandPreview`, and `fingerprint`) whenever it creates a custom collector or changes a collector's command fingerprint; `trp widget refresh` also returns `pending_approval` while approval is still pending.
- `trp widget import` returns `{"status":"ok","revision":...}`; newly imported collectors enter pending approval on Project Home. Inspect them with `trp widget get <id>` or `trp widget refresh [<id>]` and ask the user to approve the command on Project Home.
- After approval or rejection, the control plane delivers a `<troupe from="collector">` receipt to this Session (`status: collected|failed|rejected`) with summary or failure diagnostics for follow-up fixes.

## When to Load Detailed References
- Exact `WidgetPayload` JSON shapes for all 6 modes, collector working modes (`L0`/`L1`/`L2`), grid constraints, and failure diagnostics:
  `trp guide get widget-dashboard --reference widget-schema-examples`
- General Manager coordination and user option prompts:
  `trp guide get manager-workflow`"#;

const WIDGET_SCHEMA_EXAMPLES_REF: &str = r#"# Widget Payload Schema, Collector Modes, and Examples

## Health Status and Display Modes
- Every `WidgetPayload` requires `"status"`: `"ok"`, `"warn"`, `"error"`, or `"neutral"`, with optional `"badge"` and `"note"`.
- Each mode declared in a Widget's `modes` array requires the matching payload section:
  - `kpi` -> `"kpi": { "headline": "3", "sub": "optional" }`
  - `progress` -> `"progress": { "items": [{ "label": "Checks", "cur": 3, "max": 4, "tone": "ok" }] }`
  - `line` -> `"series": { "unit": "optional", "points": [{ "x": "Mon", "y": 3 }, { "x": "Tue", "y": 4 }] }`
  - `bar` -> `"series": { "unit": "optional", "points": [{ "x": "Mon", "y": 3 }, { "x": "Tue", "y": 4 }] }`
  - `table` -> `"table": { "columns": ["Check"], "rows": [["Build"]] }`
  - `heatmap` -> `"heatmap": { "cols": ["Mon"], "rows": [{ "name": "Build", "vals": [1] }] }`

## Registration Example (`trp widget upsert --json - --expected-revision <rev> --pin`)
```json
{
  "id": "quality",
  "title": "Quality",
  "modes": ["kpi"],
  "collector": {
    "workingMode": "L2",
    "command": "./quality-report",
    "args": ["--json"],
    "envAllowlist": []
  },
  "placement": { "w": 2, "h": 1 }
}
```
- `placement` is accepted only when `--pin` is passed; without coordinates, the control plane picks the first open slot.
- `collector.workingMode` must be `"L0"`, `"L1"`, or `"L2"`. `L2` collectors execute in the Project working directory only on approval trials or manual `trp widget refresh` and reject `"autoRefresh": true`.

## Dashboard Grid Rules (`trp widget layout`)
- Each placement entry has `{ "widgetId", "mode", "x", "y", "w", "h" }`.
- The grid has 4 columns: `x` in `0..=3`, `w` in `1..=4` with `x + w <= 4`, and `h` in `1..=2`.
- Every `widgetId` must exist, `mode` must be in that Widget's `modes`, and tiles cannot overlap or duplicate IDs.

## Diagnostics and Validation Errors
- Schema validation errors return structured `fieldErrors[].path` entries so you can correct the exact field.
- Runtime collector failures preserve the last good snapshot and record a diagnostic with `kind` (`timeout`, `non_zero_exit`, `invalid_json`, `schema_mismatch`, `credential_blocked`), `exitCode`, redacted `stderrTail`, `missingFields`, and `truncated`."#;

const HANDOFF_AND_RECOVERY_STUB: &str = r#"# Handoff and Recovery

Handle cross-CLI Handoff, automatic level fallback, Machine moves, blocked Panes, and Skill mounting.

## How Handoff Works
- Handoff transfers ongoing work when a Manager or Role switches CLI providers (`claude`, `codex`, `agy`) or moves across Machines.
- The control plane constructs the Handoff file from Session files, Git state, and conversation history and delivers it to the target Machine.
- If the outgoing CLI is still responsive, Troupe asks it only to fill in `## Handoff note` and confirm with `trp report`; otherwise Troupe proceeds without waiting indefinitely.

## Automatic Fallback Triggers
When automatic model selection is enabled, Troupe advances to the next CLI Profile in the Team order on:
- `rateLimit`: CLI quota exhausted.
- `crash`: 2 crashes within 10 minutes for a Role Pane; for a Manager, the first abnormal exit (non-zero exit or signal, excluding `hc kill`) advances immediately.
- `repeatedFailure`: 2 consecutive `trp pane fail` verifications at the same level.
- `launchFailed`: 2 startup failures at the current level.
- `repeatedError`: 2 reported errors within 15 minutes.
- `verificationFailed`: in-place model switch verification failed.
- Manual switches (`manual`) pause automatic fallback until `returnToAutomatic` is chosen.

## Moving a Role Across Machines
- Command: `trp pane move <agent> --machine <machine-id>`
- Requires a Git Project (cross-Machine moves are rejected in plain non-Git directories and during archival) and an online target Machine with an eligible CLI Profile in the Role's order.
- Cross-Machine transfers report `transferProgress.stage` in order:
  `syncRepository` -> `transferChanges` -> `verifyTarget` -> `startTarget` -> `cleanupSource`.
- Coding Roles transfer their branch and uncommitted changes; after takeover, the control plane rechecks source commit, index, and working tree fingerprints before cleaning up the source directory.

## Blocked Panes and Offline Recovery
- Blocked reasons (`BlockedReason`): `permission`, `question`, `auth`, `error`.
- Recovery actions (`RecoveryAction`): `openTerminal`, `retryPrepare`, `abandon`, `resume`, `nextLevel`, `relaunch`, `move`, `returnToAutomatic`.
- Offline coding Roles wait by default to protect unsynced work; taking over an offline coding Role requires explicit user confirmation and retains source directories in `wakeLeftovers` until verified cleanup.
- Read-only Roles and Managers can switch directly to online target Machines; takeover invalidates the previous token and stops the old terminal when its Machine reconnects.
- If a cross-Machine transfer pauses with `pauseReason`, resolve the blocker (such as CLI sign-in) and retry or relaunch.
- Manual CLI Profile selection pauses automatic fallback until `returnToAutomatic` is chosen (`session.resumeAutomatic` for Managers or `pane.resumeAutomatic` for Roles).

## When to Load Detailed References
- Per-CLI Skill mounting, frozen Worktree snapshots, and Codex budgeted index / conflict rules:
  `trp guide get handoff-and-recovery --reference codex-isolated-skills`
- Archival cleanup of `wakeLeftovers` and offline Machine waits:
  `trp guide get worktree-lifecycle --reference archive-checklist`
- Confirmation prompts and dispatch retry verification:
  `trp guide get manager-workflow`"#;

const CODEX_ISOLATED_SKILLS_REF: &str = r#"# Per-CLI Skill Mounting and Codex Behavior

## Syncing and Freezing Skills
- The control plane syncs enabled Skill Pack revisions to each Machine under `$XDG_DATA_HOME/troupe/skills` (default `~/.local/share/troupe/skills`) with revision markers in `skill-revisions/`.
- When a Worktree starts, Troupe freezes each Role's resolved Skill set for `claude`, `agy`, and `codex` so mid-task Skill Pack updates or deletions do not drift their mounted Pane copies.
- Before launching or handing off a Manager or Role on a Machine, Troupe runs Skill synchronization and repairs missing frozen copies for `claude`, `agy`, and `codex`.

## Per-CLI Discovery and Isolated Mount Behavior
- `claude`: discovers `<project>/.claude/skills` and `~/.claude/skills`. Troupe copies each Role's selected Skills into `<pane-dir>/troupe/.claude/skills` and passes `<pane-dir>/troupe` via `--add-dir`; Troupe never writes to `~/.claude/skills`.
- `agy`: discovers `<project>/.agents/skills`, `~/.gemini/config/skills`, `~/.gemini/antigravity-cli/builtin/skills`, and `~/.agents/skills`. Troupe copies each Role's selected Skills into `<pane-dir>/troupe/.agents/skills` and passes `<pane-dir>/troupe` via `--add-dir`; Troupe never writes to `~/.gemini/config/skills`.
- `codex`: discovers `<project>/.codex/skills`, `<project>/.agents/skills`, `${CODEX_HOME:-~/.codex}/skills`, and `~/.agents/skills`. Troupe copies each Role's selected (or Manager's synced) frozen Skills into `<pane-dir>/troupe/.agents/skills/<name>` (`chmod -R u+w`) and no longer creates machine-wide `~/.agents/skills/troupe-*` symlinks; sync and Machine removal only safely reclaim legacy `troupe-*` symlinks pointing into `$XDG_DATA_HOME/troupe/skills/*` without touching user files or other symlinks.
- On Codex Manager and Role launch as well as cross-CLI Handoff into Codex, Troupe reads the mounted `<mount-dir>/.agents/skills/*/SKILL.md` headers and appends a `## Assigned Troupe Skills` index (capped at a 12,000-character budget) to `developer_instructions` and `role.md`: auto-triggered Skills (`disable-model-invocation` absent or `false`) are listed first with descriptions, manual-only Skills (`disable-model-invocation: true`) follow with name and `SKILL.md` path only, overflow prints the omitted count plus the mount directory path, and the index instructs Codex to read `SKILL.md` before following a matching Skill. Handoff out of Codex clears this index section.

## Completion Order vs Runtime Name Conflicts
- Slash-command `/` completion (`conversation.suggestions`) merges discovered names in order: Project repository Skills > enabled Skill Packs > user global directories.
- Runtime name-conflict rules differ by CLI and are reported in Skill installation status:
  - `claude`: keeps the user's `~/.claude/skills/<name>` under its original name and exposes the Troupe mounted copy as `troupe:<name>` (flagged as a conflict).
  - `agy`: the Troupe mounted copy under `--add-dir <pane-dir>/troupe` overrides the user's `~/.gemini/config/skills/<name>` (flagged as a conflict).
  - `codex`: if `~/.agents/skills/<name>` or `${CODEX_HOME:-~/.codex}/skills/<name>` exists, Troupe never writes to user global directories and reports a coexistence conflict in Skill installation status.

## Handoff Warnings and Offline Removal
- If a frozen Role Skill is missing or unavailable on a target Machine during launch or Handoff, Troupe surfaces an unavailable-Skill warning in the Session rather than silently dropping it.
- Removing an offline Machine leaves synced files on disk and reports residual paths (`~/.local/share/troupe/skills`, `~/.local/share/troupe/skill-revisions`, `~/.local/share/troupe/uploads`, `~/.agents/skills/troupe-*`, and Troupe-managed global symlinks under `~/.claude/skills/*`, `~/.agents/skills/*`, `${CODEX_HOME:-~/.codex}/skills/*`, `~/.gemini/config/skills/*`) for manual cleanup."#;

const GUIDES: &[GuideSpec] = &[
    GuideSpec {
        topic: "manager-workflow",
        title: "Manager Workflow",
        summary: "Coordinate Sessions, board items, on-demand Roles, dispatches, verification, and confirmation prompts.",
        stub: MANAGER_WORKFLOW_STUB,
        references: &[
            ReferenceSpec {
                name: "confirmation-prompts",
                title: "Answering Role Confirmation Prompts",
                content: CONFIRMATION_PROMPTS_REF,
            },
            ReferenceSpec {
                name: "dispatch-retry-chain",
                title: "Dispatch Verification and Retry Chains",
                content: DISPATCH_RETRY_CHAIN_REF,
            },
        ],
    },
    GuideSpec {
        topic: "worktree-lifecycle",
        title: "Worktree Lifecycle",
        summary: "Start Worktrees, deliver conclusion files, complete archival preflight, and safely abandon unfinished work.",
        stub: WORKTREE_LIFECYCLE_STUB,
        references: &[
            ReferenceSpec {
                name: "archive-checklist",
                title: "Archive Preflight and Blocker Checklist",
                content: ARCHIVE_CHECKLIST_REF,
            },
            ReferenceSpec {
                name: "abandon-cleanup",
                title: "Abandon Workflow and Cleanup Retention",
                content: ABANDON_CLEANUP_REF,
            },
        ],
    },
    GuideSpec {
        topic: "widget-dashboard",
        title: "Widget Dashboard",
        summary: "Inspect and update Project settings, custom Widgets, dashboard layouts, approvals, and portable templates.",
        stub: WIDGET_DASHBOARD_STUB,
        references: &[ReferenceSpec {
            name: "widget-schema-examples",
            title: "Widget Payload Schema, Collector Modes, and Examples",
            content: WIDGET_SCHEMA_EXAMPLES_REF,
        }],
    },
    GuideSpec {
        topic: "handoff-and-recovery",
        title: "Handoff and Recovery",
        summary: "Handle cross-CLI Handoff, fallback levels, cross-Machine Role moves, recovery actions, and Skill mounting.",
        stub: HANDOFF_AND_RECOVERY_STUB,
        references: &[ReferenceSpec {
            name: "codex-isolated-skills",
            title: "Per-CLI Skill Mounting and Codex Behavior",
            content: CODEX_ISOLATED_SKILLS_REF,
        }],
    },
    GuideSpec {
        topic: "troupe-config",
        title: "Share Project Configuration",
        summary: "Run the built-in troupe-config Skill with init or update to prepare a .troupe/ pull request for the user to merge.",
        stub: include_str!("../defaults/skills/troupe-config/SKILL.md"),
        references: &[ReferenceSpec {
            name: "reconcile",
            title: "Reconcile Managed Configuration",
            content: include_str!("../defaults/skills/troupe-config/references/reconcile.md"),
        }],
    },
];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GuideSummary {
    topic: String,
    title: String,
    summary: String,
    stub_lines: u32,
    stub_tokens: u32,
    full_tokens: u32,
    references: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceSummary {
    name: String,
    title: String,
    tokens: u32,
}

#[derive(Serialize)]
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum GuideGetOutput {
    Stub {
        topic: String,
        title: String,
        summary: String,
        stub_lines: u32,
        stub_tokens: u32,
        full_tokens: u32,
        content: String,
        references: Vec<String>,
    },
    References {
        topic: String,
        title: String,
        references: Vec<ReferenceSummary>,
    },
    Reference {
        topic: String,
        title: String,
        reference: String,
        reference_title: String,
        tokens: u32,
        content: String,
    },
    Full {
        topic: String,
        title: String,
        summary: String,
        stub_lines: u32,
        stub_tokens: u32,
        full_tokens: u32,
        content: String,
        stub_content: String,
        references: Vec<BuiltInGuideReference>,
    },
}

#[derive(PartialEq, Eq)]
enum GetMode<'a> {
    Stub,
    References,
    Reference(&'a str),
    Full,
}

fn set_mode<'a>(mode: &mut Option<GetMode<'a>>, next: GetMode<'a>) -> Result<()> {
    ensure!(
        mode.is_none(),
        "Choose at most one of --references, --reference, or --full"
    );
    *mode = Some(next);
    Ok(())
}

fn estimate_tokens(text: &str) -> u32 {
    text.chars().count().div_ceil(4) as u32
}

fn line_count(text: &str) -> u32 {
    text.lines().count() as u32
}

fn full_content(guide: &GuideSpec) -> String {
    let mut out = String::from(guide.stub.trim_end());
    for reference in guide.references {
        out.push_str("\n\n---\n\n");
        out.push_str(reference.content.trim_end());
    }
    out
}

fn normalize_reference(raw: &str) -> &str {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix("./").unwrap_or(trimmed);
    let stripped = stripped.strip_prefix("references/").unwrap_or(stripped);
    stripped.strip_suffix(".md").unwrap_or(stripped)
}

fn topic_names() -> String {
    GUIDES
        .iter()
        .map(|guide| guide.topic)
        .collect::<Vec<_>>()
        .join(", ")
}

fn reference_names(guide: &GuideSpec) -> String {
    guide
        .references
        .iter()
        .map(|reference| reference.name)
        .collect::<Vec<_>>()
        .join(", ")
}

fn find_guide(topic: &str) -> Result<&'static GuideSpec> {
    GUIDES
        .iter()
        .find(|guide| guide.topic == topic)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Unknown guide topic '{topic}'. Available topics: {}",
                topic_names()
            )
        })
}

fn find_reference(guide: &'static GuideSpec, raw: &str) -> Result<&'static ReferenceSpec> {
    let normalized = normalize_reference(raw);
    ensure!(
        !normalized.is_empty(),
        "Missing value for --reference. Available references in '{}': {}",
        guide.topic,
        reference_names(guide)
    );
    guide
        .references
        .iter()
        .find(|reference| reference.name == normalized)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "Unknown reference '{raw}' in topic '{}'. Available references: {}",
                guide.topic,
                reference_names(guide)
            )
        })
}

fn to_contract(guide: &GuideSpec) -> BuiltInGuide {
    let stub = guide.stub.trim_end();
    let full = full_content(guide);
    BuiltInGuide {
        topic: guide.topic.to_owned(),
        title: guide.title.to_owned(),
        summary: guide.summary.to_owned(),
        stub_lines: line_count(stub),
        stub_tokens: estimate_tokens(stub),
        full_tokens: estimate_tokens(&full),
        stub_content: stub.to_owned(),
        references: guide
            .references
            .iter()
            .map(|reference| {
                let content = reference.content.trim_end();
                BuiltInGuideReference {
                    name: reference.name.to_owned(),
                    title: reference.title.to_owned(),
                    tokens: estimate_tokens(content),
                    content: content.to_owned(),
                }
            })
            .collect(),
    }
}

pub fn snapshot_guides() -> Vec<BuiltInGuide> {
    GUIDES.iter().map(to_contract).collect()
}

fn render_list(as_json: bool) -> Result<String> {
    let items: Vec<GuideSummary> = GUIDES
        .iter()
        .map(|guide| {
            let built = to_contract(guide);
            GuideSummary {
                topic: built.topic,
                title: built.title,
                summary: built.summary,
                stub_lines: built.stub_lines,
                stub_tokens: built.stub_tokens,
                full_tokens: built.full_tokens,
                references: built.references.into_iter().map(|r| r.name).collect(),
            }
        })
        .collect();
    if as_json {
        return Ok(serde_json::to_string(&items)?);
    }
    let mut lines = Vec::new();
    for item in items {
        let refs = if item.references.is_empty() {
            "none".to_owned()
        } else {
            item.references.join(", ")
        };
        lines.push(format!(
            "{}  {} ({} lines, ~{} tok stub / ~{} tok full)",
            item.topic, item.title, item.stub_lines, item.stub_tokens, item.full_tokens
        ));
        lines.push(format!("  {}", item.summary));
        lines.push(format!("  references: {refs}"));
    }
    Ok(lines.join("\n"))
}

fn render_get(topic: &str, args: &[&str]) -> Result<String> {
    let mut mode: Option<GetMode<'_>> = None;
    let mut as_json = false;
    let mut index = 0;
    while index < args.len() {
        match args[index] {
            "--json" => {
                ensure!(!as_json, "Repeated flag --json");
                as_json = true;
                index += 1;
            }
            "--references" => {
                set_mode(&mut mode, GetMode::References)?;
                index += 1;
            }
            "--full" => {
                set_mode(&mut mode, GetMode::Full)?;
                index += 1;
            }
            "--reference" => {
                let name = args
                    .get(index + 1)
                    .copied()
                    .filter(|value| !value.starts_with('-') && !value.trim().is_empty())
                    .ok_or_else(|| anyhow::anyhow!("Missing value for --reference"))?;
                set_mode(&mut mode, GetMode::Reference(name))?;
                index += 2;
            }
            flag if let Some(name) = flag.strip_prefix("--reference=") => {
                ensure!(!name.trim().is_empty(), "Missing value for --reference");
                set_mode(&mut mode, GetMode::Reference(name))?;
                index += 1;
            }
            "--help" | "-h" => return Ok(GUIDE_HELP.to_owned()),
            other => bail!("Unknown option '{other}' for trp guide get. Usage:\n{GUIDE_HELP}"),
        }
    }
    let guide = find_guide(topic)?;
    let built = to_contract(guide);
    match mode.unwrap_or(GetMode::Stub) {
        GetMode::Stub => {
            if as_json {
                let references = built.references.into_iter().map(|r| r.name).collect();
                Ok(serde_json::to_string(&GuideGetOutput::Stub {
                    topic: built.topic,
                    title: built.title,
                    summary: built.summary,
                    stub_lines: built.stub_lines,
                    stub_tokens: built.stub_tokens,
                    full_tokens: built.full_tokens,
                    content: built.stub_content,
                    references,
                })?)
            } else {
                Ok(built.stub_content)
            }
        }
        GetMode::References => {
            let references: Vec<ReferenceSummary> = built
                .references
                .into_iter()
                .map(|r| ReferenceSummary {
                    name: r.name,
                    title: r.title,
                    tokens: r.tokens,
                })
                .collect();
            if as_json {
                Ok(serde_json::to_string(&GuideGetOutput::References {
                    topic: built.topic,
                    title: built.title,
                    references,
                })?)
            } else {
                Ok(references
                    .into_iter()
                    .map(|r| format!("{}\t{}\t~{} tok", r.name, r.title, r.tokens))
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
        }
        GetMode::Reference(raw_name) => {
            let reference = find_reference(guide, raw_name)?;
            let content = reference.content.trim_end().to_owned();
            let tokens = estimate_tokens(&content);
            if as_json {
                Ok(serde_json::to_string(&GuideGetOutput::Reference {
                    topic: built.topic,
                    title: built.title,
                    reference: reference.name.to_owned(),
                    reference_title: reference.title.to_owned(),
                    tokens,
                    content,
                })?)
            } else {
                Ok(content)
            }
        }
        GetMode::Full => {
            let full = full_content(guide);
            if as_json {
                Ok(serde_json::to_string(&GuideGetOutput::Full {
                    topic: built.topic,
                    title: built.title,
                    summary: built.summary,
                    stub_lines: built.stub_lines,
                    stub_tokens: built.stub_tokens,
                    full_tokens: built.full_tokens,
                    content: full,
                    stub_content: built.stub_content,
                    references: built.references,
                })?)
            } else {
                Ok(full)
            }
        }
    }
}

fn parse_list(args: &[&str]) -> Result<String> {
    let mut as_json = false;
    for arg in args {
        match *arg {
            "--json" => {
                ensure!(!as_json, "Repeated flag --json");
                as_json = true;
            }
            "--help" | "-h" => return Ok(GUIDE_HELP.to_owned()),
            other => bail!("Unknown option '{other}' for trp guide list. Usage:\n{GUIDE_HELP}"),
        }
    }
    render_list(as_json)
}

pub fn render(args: &[&str]) -> Result<String> {
    match args {
        [] | ["--help" | "-h"] => Ok(GUIDE_HELP.to_owned()),
        ["list", rest @ ..] => parse_list(rest),
        ["get", "--help" | "-h"] => Ok(GUIDE_HELP.to_owned()),
        ["get"] => bail!(
            "Missing guide topic for trp guide get. Available topics: {}",
            topic_names()
        ),
        ["get", topic, ..] if topic.starts_with('-') => bail!(
            "Expected guide topic before option '{topic}'. Available topics: {}",
            topic_names()
        ),
        ["get", topic, rest @ ..] => render_get(topic, rest),
        [other, ..] => bail!("Unknown guide subcommand '{other}'. Usage:\n{GUIDE_HELP}"),
    }
}

pub fn run(args: &[&str]) -> Result<()> {
    println!("{}", render(args)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex_lite::Regex;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use troupe_contract::{events::ResumeData, ids::Sequence};

    const STUB_MIN_LINES: u32 = 40;
    const STUB_MAX_LINES: u32 = 80;
    const STUB_MAX_BYTES: usize = 4096;

    fn extract_guide_links(text: &str) -> Vec<(String, Option<String>)> {
        let pattern =
            Regex::new(r"trp guide get ([a-z0-9-]+)(?: --reference(?:=| )([a-zA-Z0-9._/-]+))?")
                .unwrap();
        pattern
            .captures_iter(text)
            .map(|cap| {
                (
                    cap[1].to_owned(),
                    cap.get(2).map(|matched| matched.as_str().to_owned()),
                )
            })
            .collect()
    }

    fn extract_bare_references(text: &str) -> Vec<String> {
        let pattern = Regex::new(r"--reference(?:=| )([a-zA-Z0-9._/-]+)").unwrap();
        pattern
            .captures_iter(text)
            .map(|cap| cap[1].to_owned())
            .collect()
    }

    fn assert_links_valid(
        source: &str,
        text: &str,
        own_topic: Option<&str>,
    ) -> BTreeSet<&'static str> {
        let mut own_refs_seen = BTreeSet::new();
        for (target_topic, target_ref) in extract_guide_links(text) {
            let target = find_guide(&target_topic)
                .unwrap_or_else(|error| panic!("Dead topic link in '{source}': {error}"));
            if let Some(ref_name) = target_ref {
                let resolved = find_reference(target, &ref_name)
                    .unwrap_or_else(|error| panic!("Dead reference link in '{source}': {error}"));
                if own_topic == Some(target.topic) {
                    own_refs_seen.insert(resolved.name);
                }
            }
        }
        for raw_ref in extract_bare_references(text) {
            let exists_anywhere = GUIDES
                .iter()
                .any(|candidate| find_reference(candidate, &raw_ref).is_ok());
            assert!(
                exists_anywhere,
                "Dead --reference '{raw_ref}' in '{source}'"
            );
        }
        own_refs_seen
    }

    #[test]
    fn built_in_guides_have_expected_topics_and_references() {
        let actual: Vec<(&str, Vec<&str>)> = GUIDES
            .iter()
            .map(|guide| {
                (
                    guide.topic,
                    guide.references.iter().map(|r| r.name).collect(),
                )
            })
            .collect();
        assert_eq!(
            actual,
            vec![
                (
                    "manager-workflow",
                    vec!["confirmation-prompts", "dispatch-retry-chain"]
                ),
                (
                    "worktree-lifecycle",
                    vec!["archive-checklist", "abandon-cleanup"]
                ),
                ("widget-dashboard", vec!["widget-schema-examples"]),
                ("handoff-and-recovery", vec!["codex-isolated-skills"]),
                ("troupe-config", vec!["reconcile"]),
            ]
        );
    }

    #[test]
    fn stubs_stay_within_line_and_size_budgets() {
        for guide in snapshot_guides() {
            assert!(
                (STUB_MIN_LINES..=STUB_MAX_LINES).contains(&guide.stub_lines),
                "Guide '{}' stub has {} lines, expected {}..={}",
                guide.topic,
                guide.stub_lines,
                STUB_MIN_LINES,
                STUB_MAX_LINES
            );
            assert!(
                guide.stub_content.len() <= STUB_MAX_BYTES,
                "Guide '{}' stub is {} bytes, exceeds {} byte budget",
                guide.topic,
                guide.stub_content.len(),
                STUB_MAX_BYTES
            );
            assert!(
                guide.stub_tokens > 0,
                "Guide '{}' stub_tokens must be positive",
                guide.topic
            );
            assert!(
                guide.full_tokens > guide.stub_tokens,
                "Guide '{}' full_tokens ({}) must exceed stub_tokens ({})",
                guide.topic,
                guide.full_tokens,
                guide.stub_tokens
            );
            assert!(!guide.references.is_empty());
            for reference in &guide.references {
                assert!(!reference.content.trim().is_empty());
                assert!(reference.tokens > 0);
            }
        }
    }

    #[test]
    fn all_guide_and_reference_links_resolve_with_zero_dead_or_orphan_references() {
        for guide in GUIDES {
            let own_refs_seen = assert_links_valid(guide.topic, guide.stub, Some(guide.topic));
            for reference in guide.references {
                assert!(
                    own_refs_seen.contains(reference.name),
                    "Reference '{}' in topic '{}' is not linked from its stub",
                    reference.name,
                    guide.topic
                );
                assert_links_valid(
                    &format!("{}/{}", guide.topic, reference.name),
                    reference.content,
                    None,
                );
            }
        }
    }

    #[test]
    fn manager_default_prompts_reference_valid_guides_and_preserve_core_constraints() {
        let git_prompt = include_str!("../defaults/manager.md");
        let plain_prompt = include_str!("../defaults/manager_plain.md");
        let https_linking_rule = "Link tickets, PRs, prototypes and reports to the corresponding subtask using HTTPS as soon as they are available.";
        assert!(
            MANAGER_WORKFLOW_STUB.contains(https_linking_rule),
            "manager-workflow stub missing required HTTPS subtask-linking instruction"
        );
        for (label, prompt) in [
            ("manager.md", git_prompt),
            ("manager_plain.md", plain_prompt),
        ] {
            assert!(
                prompt.contains("trp guide"),
                "{label} must route on-demand lookups through trp guide"
            );
            assert!(
                prompt.contains(https_linking_rule),
                "{label} missing required HTTPS subtask-linking instruction"
            );
            assert!(
                !prompt.contains("branch workflows"),
                "{label} must use unambiguous routing phrasing instead of 'branch workflows'"
            );
            let links = extract_guide_links(prompt);
            assert!(
                !links.is_empty(),
                "{label} must include concrete trp guide get links"
            );
            assert_links_valid(label, prompt, None);
        }
        let git_links = extract_guide_links(git_prompt);
        assert!(
            git_links.contains(&("widget-dashboard".to_owned(), None)),
            "manager.md must route to widget-dashboard stub (trp guide get widget-dashboard) so pending_approval/export/import rules remain reachable"
        );
        for required in [
            "You are the Manager launched by Troupe. Global team management instructions do not apply here.",
            "git -C",
            "gh",
            "--repo",
            "fetch",
            "integration",
            "read-only",
            "Options:",
            "trp archive",
            "trp worktree abandon",
        ] {
            assert!(
                git_prompt.contains(required),
                "manager.md missing required instruction '{required}'"
            );
        }
        assert!(
            plain_prompt.contains("Archival preserves all user files in a plain directory."),
            "manager_plain.md must retain plain-directory preservation rule"
        );
    }

    #[test]
    fn archival_instructions_require_an_explicit_request_or_control_plane_notice() {
        let git = concat!(
            "run `trp archive` only if the user explicitly requests archival or the control plane sends a delivery PR check notice. ",
            "First verify that all delivery PRs are merged or closed. ",
            "Never treat approval to merge a PR, the merge itself, or acceptance of the work as an archival request."
        );
        let plain = concat!(
            "run `trp archive` only if the user explicitly requests archival. ",
            "First verify that all deliverables are complete. ",
            "Never treat acceptance of the work as an archival request."
        );
        let guide_rules = [("For Git Projects", git), ("For plain directories", plain)];
        for (label, text, rules) in [
            (
                "manager.md",
                include_str!("../defaults/manager.md"),
                &[("After delivery", git)][..],
            ),
            (
                "manager_plain.md",
                include_str!("../defaults/manager_plain.md"),
                &[("After delivery", plain)][..],
            ),
            ("worktree-lifecycle", WORKTREE_LIFECYCLE_STUB, &guide_rules),
            ("archive-checklist", ARCHIVE_CHECKLIST_REF, &guide_rules),
        ] {
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(
                !text
                    .to_ascii_lowercase()
                    .contains("wait for user acceptance or a delivery pr check notice"),
                "{label} treats acceptance as permission to archive. Remove the old instruction and require an explicit archival request or, for Git Projects only, a delivery PR check notice from the control plane."
            );
            for (scope, rule) in rules {
                assert!(
                    text.contains(&format!("{scope}, {rule}")),
                    "{label} must distinguish archival permission from acceptance and verify delivery first. Restore this rule: {scope}, {rule}"
                );
            }
        }
    }

    #[test]
    fn raw_resume_snapshot_includes_built_in_guides() -> Result<()> {
        let raw = crate::db::RawResume::Snapshot {
            latest: Sequence("1".into()),
            import_links_problem: None,
            control_machine_id: None,
            machines: vec![],
            sessions: vec![],
            worktrees: vec![],
            panes: vec![],
            project_terminals: vec![],
            archives: vec![],
            unrecognized_terminals: vec![],
        };
        let bytes = raw.serialize(None, Vec::new())?;
        let decoded: ResumeData = serde_json::from_slice(&bytes)?;
        let ResumeData::Snapshot { snapshot, .. } = decoded else {
            panic!("expected Snapshot variant");
        };
        assert_eq!(snapshot.built_in_guides, snapshot_guides());
        Ok(())
    }

    #[test]
    fn cli_list_and_get_outputs_match_contract_and_support_reference_paths() -> Result<()> {
        let listed: Value = serde_json::from_str(&render(&["list", "--json"])?)?;
        let items = listed.as_array().unwrap();
        let snapshot = snapshot_guides();
        assert_eq!(items.len(), snapshot.len());
        for (item, guide) in items.iter().zip(&snapshot) {
            assert_eq!(item["topic"], guide.topic);
            assert_eq!(item["title"], guide.title);
            assert_eq!(item["summary"], guide.summary);
            assert_eq!(item["stubLines"], guide.stub_lines);
            assert_eq!(item["stubTokens"], guide.stub_tokens);
            assert_eq!(item["fullTokens"], guide.full_tokens);
            let ref_names: Vec<&str> = guide.references.iter().map(|r| r.name.as_str()).collect();
            assert_eq!(item["references"], json!(ref_names));

            let stub_text = render(&["get", &guide.topic])?;
            assert_eq!(stub_text, guide.stub_content);

            let stub_json: Value =
                serde_json::from_str(&render(&["get", &guide.topic, "--json"])?)?;
            assert_eq!(stub_json["mode"], "stub");
            assert_eq!(stub_json["content"], guide.stub_content);
            assert_eq!(stub_json["stubLines"], guide.stub_lines);
            assert_eq!(stub_json["stubTokens"], guide.stub_tokens);
            assert_eq!(stub_json["fullTokens"], guide.full_tokens);

            let refs_json: Value =
                serde_json::from_str(&render(&["get", &guide.topic, "--references", "--json"])?)?;
            assert_eq!(refs_json["mode"], "references");
            assert_eq!(
                refs_json["references"].as_array().unwrap().len(),
                guide.references.len()
            );

            for reference in &guide.references {
                let bare = render(&["get", &guide.topic, "--reference", &reference.name])?;
                let md_suffix = format!("{}.md", reference.name);
                let with_md = render(&["get", &guide.topic, "--reference", &md_suffix])?;
                let dir_prefix = format!("references/{}", reference.name);
                let with_dir = render(&["get", &guide.topic, "--reference", &dir_prefix])?;
                let prefixed_path = format!("references/{}.md", reference.name);
                let with_path = render(&["get", &guide.topic, "--reference", &prefixed_path])?;
                let equals_form = format!("--reference={}", reference.name);
                let with_equals = render(&["get", &guide.topic, &equals_form])?;
                assert_eq!(bare, reference.content);
                assert_eq!(with_md, reference.content);
                assert_eq!(with_dir, reference.content);
                assert_eq!(with_path, reference.content);
                assert_eq!(with_equals, reference.content);

                let ref_json: Value = serde_json::from_str(&render(&[
                    "get",
                    &guide.topic,
                    "--json",
                    "--reference",
                    &prefixed_path,
                ])?)?;
                assert_eq!(ref_json["mode"], "reference");
                assert_eq!(ref_json["reference"], reference.name);
                assert_eq!(ref_json["referenceTitle"], reference.title);
                assert_eq!(ref_json["tokens"], reference.tokens);
                assert_eq!(ref_json["content"], reference.content);
            }

            let full_text = render(&["get", &guide.topic, "--full"])?;
            assert!(full_text.starts_with(&guide.stub_content));
            for reference in &guide.references {
                assert!(full_text.contains(&reference.content));
            }
            let full_json: Value =
                serde_json::from_str(&render(&["get", &guide.topic, "--full", "--json"])?)?;
            assert_eq!(full_json["mode"], "full");
            assert_eq!(full_json["content"], full_text);
            assert_eq!(full_json["stubContent"], guide.stub_content);
            assert_eq!(full_json["references"], json!(guide.references));
        }
        assert!(render(&["list"])?.contains("manager-workflow"));
        assert!(
            render(&["get", "worktree-lifecycle", "--references"])?.contains("archive-checklist")
        );
        assert!(render(&[])?.contains("trp guide list"));
        assert!(render(&["--help"])?.contains("trp guide get"));
        Ok(())
    }

    #[test]
    fn invalid_guide_invocations_fail_with_clear_diagnostics() {
        let cases: &[(&[&str], &str)] = &[
            (&["get"], "Missing guide topic"),
            (
                &["get", "--json", "manager-workflow"],
                "Expected guide topic",
            ),
            (&["get", "nonexistent-topic"], "Unknown guide topic"),
            (
                &["get", "worktree-lifecycle", "--reference", "missing-ref"],
                "Unknown reference",
            ),
            (
                &["get", "worktree-lifecycle", "--reference", ""],
                "Missing value for --reference",
            ),
            (
                &["get", "worktree-lifecycle", "--reference="],
                "Missing value for --reference",
            ),
            (
                &[
                    "get",
                    "worktree-lifecycle",
                    "--reference",
                    "../references/archive-checklist.md",
                ],
                "Unknown reference",
            ),
            (
                &["get", "worktree-lifecycle", "--reference"],
                "Missing value for --reference",
            ),
            (
                &["get", "worktree-lifecycle", "--full", "--references"],
                "Choose at most one",
            ),
            (
                &[
                    "get",
                    "worktree-lifecycle",
                    "--full",
                    "--reference",
                    "archive-checklist",
                ],
                "Choose at most one",
            ),
            (
                &["get", "worktree-lifecycle", "--json", "--json"],
                "Repeated flag --json",
            ),
            (&["list", "--json", "--json"], "Repeated flag --json"),
            (&["get", "worktree-lifecycle", "--bogus"], "Unknown option"),
            (&["list", "--bogus"], "Unknown option"),
            (&["unknown-subcommand"], "Unknown guide subcommand"),
        ];
        for (args, expected) in cases {
            let error = render(args)
                .expect_err(&format!("expected error for args {args:?}"))
                .to_string();
            assert!(
                error.contains(expected),
                "args={args:?}: expected '{expected}' in '{error}'"
            );
        }
    }
}
