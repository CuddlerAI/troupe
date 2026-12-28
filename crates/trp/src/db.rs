use anyhow::{Context, Result, ensure};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use std::{
    fs,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use troupe_contract::{
    domain::{Connection as Status, EntityKey, Machine, Snapshot},
    events::{Change, Event, EventRecord, ResumeData},
    ids::{MachineId, Sequence},
};

const DAY: i64 = 86400;
const RETAIN_DAYS: i64 = 30;
const MIGRATIONS: &[&str] = &[
    "CREATE TABLE desktops(client TEXT PRIMARY KEY, machine TEXT NOT NULL);
     CREATE TABLE events(sequence INTEGER PRIMARY KEY AUTOINCREMENT, event TEXT NOT NULL, created INTEGER NOT NULL);",
    "CREATE INDEX events_by_date ON events(created);",
    "CREATE TABLE config_index(id TEXT PRIMARY KEY, resource TEXT NOT NULL, fingerprint TEXT NOT NULL);",
    trp::channels::SCHEMA,
    "ALTER TABLE doc_owners ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE doc_routes ADD COLUMN retired_through INTEGER;
     UPDATE doc_routes SET retired_through=COALESCE(
         (SELECT generation FROM doc_owners WHERE doc_owners.short=doc_routes.short),
         9223372036854775807) WHERE token IS NULL;",
    crate::runtime_store::SCHEMA,
    "ALTER TABLE preparations ADD COLUMN terminal_failed INTEGER NOT NULL DEFAULT 0;",
    "CREATE TABLE pane_launches(pane TEXT PRIMARY KEY,attempt INTEGER NOT NULL,started_ms INTEGER NOT NULL DEFAULT 0,delivery TEXT NOT NULL DEFAULT 'pending');
     CREATE TABLE claude_trust(machine TEXT NOT NULL,path TEXT NOT NULL,owner TEXT NOT NULL,PRIMARY KEY(machine,path));",
    "CREATE TABLE manager_dispatches(pane TEXT NOT NULL,request TEXT NOT NULL,status TEXT NOT NULL,PRIMARY KEY(pane,request));",
    "CREATE TABLE codex_trust(machine TEXT NOT NULL,config TEXT NOT NULL,path TEXT NOT NULL,owner TEXT NOT NULL,PRIMARY KEY(machine,config,path,owner));",
    "CREATE TABLE conversation_entries(position INTEGER PRIMARY KEY AUTOINCREMENT, session TEXT NOT NULL, entry TEXT NOT NULL);
     CREATE INDEX conversation_history ON conversation_entries(session,position);
     INSERT INTO conversation_entries(session,entry) SELECT session,entry FROM launch_cards;
     CREATE TABLE pending_manager_inputs(session TEXT PRIMARY KEY, entry TEXT NOT NULL);
     DROP TABLE launch_cards;",
    "CREATE TABLE plugin_checks(plugin TEXT NOT NULL, machine TEXT NOT NULL, cli TEXT NOT NULL, config TEXT NOT NULL, result TEXT NOT NULL, PRIMARY KEY(plugin,machine,cli));
     CREATE TABLE agy_registrations(machine TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY(machine,name));",
    "CREATE TABLE ssh_machines(id TEXT PRIMARY KEY, machine TEXT NOT NULL);
     CREATE UNIQUE INDEX ssh_identity ON ssh_machines(json_extract(machine,'$.hcMachineId'));",
    "CREATE TABLE manager_clis(session TEXT PRIMARY KEY,cli TEXT NOT NULL);
     CREATE TABLE transcript_cursors(session TEXT NOT NULL,path TEXT NOT NULL,offset INTEGER NOT NULL DEFAULT 0,skipping INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(session,path));
     CREATE TABLE transcript_seen(session TEXT NOT NULL,record TEXT NOT NULL,PRIMARY KEY(session,record));
     CREATE TABLE transcript_turns(session TEXT PRIMARY KEY,turn TEXT NOT NULL);
     CREATE TABLE transcript_tools(session TEXT NOT NULL,tool TEXT NOT NULL,turn TEXT NOT NULL,command TEXT NOT NULL,PRIMARY KEY(session,tool));
     CREATE TABLE manager_input_markers(session TEXT NOT NULL,entry TEXT NOT NULL,turn TEXT NOT NULL,text TEXT NOT NULL,PRIMARY KEY(session,entry));",
    "CREATE TABLE skill_pack_revisions(pack TEXT NOT NULL, revision TEXT NOT NULL, skills TEXT NOT NULL, PRIMARY KEY(pack,revision));
     CREATE TABLE skill_pack_updates(pack TEXT PRIMARY KEY, available TEXT NOT NULL);
     CREATE TABLE skill_installs(machine TEXT NOT NULL, skill TEXT NOT NULL, revision TEXT NOT NULL, claude INTEGER NOT NULL, codex INTEGER NOT NULL, agy INTEGER NOT NULL, PRIMARY KEY(machine,skill));",
    "CREATE TABLE worktree_skills(worktree TEXT NOT NULL, role TEXT NOT NULL, skills TEXT NOT NULL, PRIMARY KEY(worktree,role));
     ALTER TABLE pane_launches ADD COLUMN skills_noted INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE transcript_cursors ADD COLUMN cli TEXT NOT NULL DEFAULT 'claude';
     ALTER TABLE transcript_cursors ADD COLUMN unreadable INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE manager_subagents(session TEXT NOT NULL,cli_session TEXT NOT NULL,PRIMARY KEY(session,cli_session));
     ALTER TABLE transcript_tools ADD COLUMN kind TEXT NOT NULL DEFAULT 'command';
     ALTER TABLE transcript_tools ADD COLUMN step TEXT NOT NULL DEFAULT '';
     CREATE TABLE manager_turns(session TEXT PRIMARY KEY);",
    "ALTER TABLE desktops ADD COLUMN route TEXT;",
    "CREATE TABLE oauth_registrations(core TEXT NOT NULL,name TEXT NOT NULL,url TEXT NOT NULL,PRIMARY KEY(core,name));
     ALTER TABLE claude_trust RENAME TO old_claude_trust;
     CREATE TABLE claude_trust(machine TEXT NOT NULL,path TEXT NOT NULL,owner TEXT NOT NULL,PRIMARY KEY(machine,path,owner));
     INSERT INTO claude_trust SELECT * FROM old_claude_trust;
     DROP TABLE old_claude_trust;",
    "CREATE TABLE pending_plugin_cleanup(core TEXT NOT NULL,owner TEXT NOT NULL,work TEXT NOT NULL,PRIMARY KEY(core,owner,work));",
    "ALTER TABLE oauth_registrations ADD COLUMN revision TEXT;
     ALTER TABLE agy_registrations ADD COLUMN revision TEXT;",
    "CREATE TABLE manager_turn_ends(session TEXT PRIMARY KEY,interrupted INTEGER NOT NULL DEFAULT 0);
     ALTER TABLE transcript_tools ADD COLUMN background INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE transcript_tools ADD COLUMN result TEXT;",
    "ALTER TABLE preparations ADD COLUMN status_ready INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE preparations ADD COLUMN idle_since INTEGER;
     UPDATE preparations SET status_ready=1 WHERE id IN (SELECT id FROM runtime_entities WHERE kind='worktree' AND json_extract(value,'$.activity.kind') IN ('idle','done'))
         OR id IN (SELECT json_extract(p.value,'$.worktreeId') FROM pane_launches l JOIN runtime_entities p ON p.id=l.pane);
     ALTER TABLE pane_launches ADD COLUMN relaunch INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE terminal_stops(owner TEXT NOT NULL, terminal TEXT NOT NULL, PRIMARY KEY(owner,terminal));
     CREATE TABLE osc_turn_ends(short TEXT PRIMARY KEY, session TEXT NOT NULL, token TEXT NOT NULL);
     CREATE TABLE manager_permission_cards(session TEXT PRIMARY KEY, terminal TEXT NOT NULL, osc INTEGER NOT NULL);",
    "CREATE TABLE codex_oauth_logins(core TEXT NOT NULL,plugin TEXT NOT NULL,PRIMARY KEY(core,plugin));",
    "ALTER TABLE manager_dispatches ADD COLUMN conclusion TEXT;
     ALTER TABLE manager_dispatches ADD COLUMN failure TEXT;
     ALTER TABLE manager_dispatches ADD COLUMN reported INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE manager_queue(sequence INTEGER PRIMARY KEY, session TEXT NOT NULL, event TEXT NOT NULL, message TEXT NOT NULL, report INTEGER NOT NULL);
     CREATE INDEX manager_queue_session ON manager_queue(session,sequence);
     CREATE TABLE manager_waits(short TEXT NOT NULL, slot INTEGER NOT NULL, session TEXT NOT NULL, request TEXT NOT NULL, reply TEXT, claimed INTEGER NOT NULL DEFAULT 0, expires INTEGER NOT NULL, PRIMARY KEY(short,slot));
     CREATE TABLE role_reports(pane TEXT NOT NULL, request TEXT NOT NULL, PRIMARY KEY(pane,request));
     CREATE TABLE manager_echo(session TEXT PRIMARY KEY, terminal TEXT NOT NULL, message TEXT NOT NULL);
     CREATE TABLE manager_keys(session TEXT PRIMARY KEY, touched INTEGER NOT NULL);",
    "ALTER TABLE role_reports RENAME TO old_role_reports;
     CREATE TABLE role_reports(session TEXT NOT NULL, pane TEXT NOT NULL, request TEXT NOT NULL, PRIMARY KEY(pane,request));
     INSERT INTO role_reports(session,pane,request)
         SELECT s.id,r.pane,r.request FROM old_role_reports r
         JOIN runtime_entities p ON p.kind='pane' AND p.id=r.pane
         JOIN runtime_entities s ON s.kind='session' AND s.id=json_extract(p.value,'$.sessionId');
     DROP TABLE old_role_reports;
     ALTER TABLE manager_keys RENAME COLUMN touched TO touched_ms;
     UPDATE manager_keys SET touched_ms=touched_ms*1000+999;
     DELETE FROM manager_queue WHERE session NOT IN (SELECT id FROM runtime_entities WHERE kind='session');
     DELETE FROM manager_waits WHERE session NOT IN (SELECT id FROM runtime_entities WHERE kind='session');
     DELETE FROM manager_echo WHERE session NOT IN (SELECT id FROM runtime_entities WHERE kind='session');
     DELETE FROM manager_keys WHERE session NOT IN (SELECT id FROM runtime_entities WHERE kind='session');",
    "ALTER TABLE pane_launches ADD COLUMN observed_terminal TEXT;
     ALTER TABLE pane_launches ADD COLUMN observed_turn INTEGER NOT NULL DEFAULT 0;",
    "CREATE TABLE pane_answers(session TEXT NOT NULL, pane TEXT NOT NULL, request TEXT NOT NULL, status TEXT NOT NULL, prompt INTEGER NOT NULL, answered_ms INTEGER NOT NULL, PRIMARY KEY(pane,request));",
    "UPDATE runtime_entities SET value=json_set(value,'$.addedRoles',json('[]')) WHERE kind='worktree';
     UPDATE events SET event=json_set(event,'$.change.entity.value.addedRoles',json('[]'))
         WHERE json_extract(event,'$.kind')='domainChanged' AND json_extract(event,'$.change.operation')='upsert'
           AND json_extract(event,'$.change.entity.resource')='worktree';
     CREATE TABLE pane_requests(request TEXT PRIMARY KEY, pane TEXT NOT NULL);",
    "ALTER TABLE pane_launches ADD COLUMN profile_index INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE pane_launches ADD COLUMN crash_count INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE pane_launches ADD COLUMN last_crash_ms INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE pane_launches ADD COLUMN resume INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE pane_launches ADD COLUMN launch_generation INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE cli_unavailable(machine TEXT NOT NULL, cli TEXT NOT NULL, until_ms INTEGER NOT NULL,
         PRIMARY KEY(machine,cli));
     ALTER TABLE terminal_stops ADD COLUMN requested_ms INTEGER NOT NULL DEFAULT 0;",
    "CREATE TABLE project_hosting(project TEXT PRIMARY KEY, url TEXT NOT NULL, access TEXT NOT NULL);
     CREATE TABLE worktree_deliveries(worktree TEXT PRIMARY KEY, files TEXT NOT NULL);
     CREATE TABLE delivery_rework(worktree TEXT PRIMARY KEY, busy TEXT NOT NULL, started INTEGER NOT NULL);",
    "ALTER TABLE terminal_stops ADD COLUMN closing INTEGER NOT NULL DEFAULT 0;
    CREATE TABLE unmatched_terminals(machine TEXT NOT NULL,address TEXT NOT NULL,created INTEGER NOT NULL,value TEXT NOT NULL,kept INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(machine,address));",
    "CREATE TABLE cli_quota(machine TEXT NOT NULL, cli TEXT NOT NULL, scope TEXT NOT NULL, until_ms INTEGER NOT NULL,
         resets_ms INTEGER, PRIMARY KEY(machine,cli,scope));
     CREATE TABLE pane_signals(pane TEXT NOT NULL, seq INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(pane,seq));
     ALTER TABLE pane_launches ADD COLUMN error_strike_ms INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE pane_launches ADD COLUMN error_strike_level INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE pane_launches ADD COLUMN continue_ms INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE pane_launches ADD COLUMN continue_terminal TEXT;
     ALTER TABLE pane_launches ADD COLUMN quota_resume_ms INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE manager_dispatches ADD COLUMN failure_level INTEGER;
     ALTER TABLE manager_dispatches ADD COLUMN failures INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE dispatch_checks(pane TEXT NOT NULL, request TEXT NOT NULL, PRIMARY KEY(pane,request));
     ALTER TABLE pane_launches ADD COLUMN touched_ms INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE pane_launches ADD COLUMN observed_model TEXT;
     ALTER TABLE pane_launches ADD COLUMN pending_cause TEXT;
     ALTER TABLE pane_launches ADD COLUMN pending_level INTEGER;
     CREATE TABLE pane_model_switches(pane TEXT PRIMARY KEY, machine TEXT NOT NULL, cli TEXT NOT NULL, terminal TEXT NOT NULL,
        model TEXT NOT NULL, saved TEXT, target TEXT NOT NULL, level INTEGER NOT NULL, hook_after INTEGER, touch_at_echo INTEGER);
     CREATE UNIQUE INDEX pane_default_write ON pane_model_switches(machine,cli) WHERE hook_after IS NULL;",
    "CREATE TABLE archive_jobs(worktree TEXT PRIMARY KEY, session TEXT NOT NULL, delivered_at TEXT,
         attempted_at TEXT, notified INTEGER NOT NULL DEFAULT 0, scope TEXT, record TEXT, manager_terminal TEXT, roots TEXT, project_cleaned TEXT);
     CREATE TABLE archive_records(session TEXT PRIMARY KEY, record TEXT NOT NULL);",
    "ALTER TABLE manager_dispatches ADD COLUMN text TEXT;
     ALTER TABLE manager_dispatches ADD COLUMN review TEXT;
     ALTER TABLE pane_launches ADD COLUMN transcript TEXT;
     CREATE TABLE handoffs(owner TEXT PRIMARY KEY, path TEXT NOT NULL, number INTEGER NOT NULL,
         from_profile TEXT, to_profile TEXT NOT NULL, to_index INTEGER NOT NULL, cause TEXT, old_cli TEXT,
         old_session TEXT, transcript TEXT, terminal TEXT, state TEXT NOT NULL, asked_ms INTEGER NOT NULL DEFAULT 0,
         note TEXT, generation INTEGER NOT NULL DEFAULT 0);",
    "CREATE TABLE archive_debts(worktree TEXT NOT NULL, machine TEXT NOT NULL, core TEXT NOT NULL,
        action TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(worktree,machine,action));
     ALTER TABLE archive_jobs ADD COLUMN awaiting_pr_close TEXT;",
    "ALTER TABLE archive_debts ADD COLUMN retry_delay INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE archive_debts ADD COLUMN next_retry INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE archive_debts ADD COLUMN reason TEXT;",
    "CREATE TABLE manager_signals(session TEXT NOT NULL, seq INTEGER NOT NULL, body TEXT NOT NULL,
        PRIMARY KEY(session,seq));",
    "CREATE TABLE manager_turn_notices(sequence INTEGER PRIMARY KEY, session TEXT NOT NULL,
        event TEXT NOT NULL, message TEXT NOT NULL, report INTEGER NOT NULL, reached_idle INTEGER NOT NULL DEFAULT 0, awaiting_prompt INTEGER NOT NULL DEFAULT 0);
     CREATE INDEX manager_turn_notices_session ON manager_turn_notices(session);",
    "ALTER TABLE pane_launches ADD COLUMN launch_error TEXT;",
    "CREATE TABLE failed_launch_stops(pane TEXT NOT NULL, generation INTEGER NOT NULL,
         machine TEXT, started_ms INTEGER NOT NULL, PRIMARY KEY(pane,generation));
     INSERT INTO failed_launch_stops
       SELECT l.pane,l.launch_generation,CASE WHEN l.started_ms>0 THEN json_extract(p.value,'$.machineId') END,
         CAST(unixepoch('subsec')*1000 AS INTEGER)
       FROM pane_launches l JOIN runtime_entities p ON p.id=l.pane WHERE l.delivery='stopping';
     UPDATE runtime_entities SET value=json_set(value,'$.state',json_object('kind','known','activity',
       json_object('kind','blocked','reason','error','message','Stopping terminal after failed Role launch','actions',json_array(),'quotaExhausted',NULL)))
       WHERE kind='pane' AND id IN (SELECT pane FROM failed_launch_stops);
     INSERT INTO events(event,created) SELECT json_object('kind','domainChanged','change',
       json_object('operation','upsert','entity',json_object('resource','pane','value',json(value)))),unixepoch()
       FROM runtime_entities WHERE kind='pane' AND id IN (SELECT pane FROM failed_launch_stops);",
    "CREATE TABLE transcript_stale_runs(session TEXT NOT NULL, tool TEXT NOT NULL, turn TEXT NOT NULL, command TEXT NOT NULL, PRIMARY KEY(session,tool));
     CREATE TABLE transcript_dropped_completions(session TEXT NOT NULL, command TEXT NOT NULL, count INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(session,command));
     ALTER TABLE transcript_tools ADD COLUMN dropped_competition INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE transcript_tools ADD COLUMN codex_turn TEXT NOT NULL DEFAULT '';
     ALTER TABLE transcript_stale_runs ADD COLUMN codex_turn TEXT NOT NULL DEFAULT '';
     CREATE TABLE codex_command_origins(session TEXT NOT NULL, codex_turn TEXT NOT NULL,
        command TEXT NOT NULL, turn TEXT NOT NULL, PRIMARY KEY(session,codex_turn,command,turn));
     ALTER TABLE transcript_dropped_completions RENAME TO old_dropped_completions;
     CREATE TABLE transcript_dropped_completions(session TEXT NOT NULL, command TEXT NOT NULL,
        codex_turn TEXT NOT NULL DEFAULT '', count INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY(session,command,codex_turn));
     INSERT INTO transcript_dropped_completions(session,command,count)
        SELECT session,command,count FROM old_dropped_completions;
     DROP TABLE old_dropped_completions;",
    "ALTER TABLE transcript_cursors ADD COLUMN codex_task_turn TEXT;
     ALTER TABLE codex_command_origins ADD COLUMN from_task INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE transcript_tools ADD COLUMN exec_command INTEGER NOT NULL DEFAULT 0;",
    "UPDATE handoffs SET state='retry' WHERE state='retryMove';
     ALTER TABLE handoffs ADD COLUMN next_cause TEXT;",
    "ALTER TABLE failed_launch_stops ADD COLUMN cli_failed_twice INTEGER NOT NULL DEFAULT 0;",
    PANE_HOOK_SOURCES,
    "CREATE TABLE pane_turn_reports(pane TEXT PRIMARY KEY, session TEXT NOT NULL);",
    "ALTER TABLE transcript_tools ADD COLUMN interrupted_at_ms INTEGER;
     ALTER TABLE transcript_tools ADD COLUMN hook_background INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE manager_turn_ends ADD COLUMN reply TEXT;
     UPDATE transcript_tools SET interrupted_at_ms=CAST(unixepoch('subsec')*1000 AS INTEGER) WHERE kind='interrupted';",
    "ALTER TABLE transcript_stale_runs ADD COLUMN turnless_event_only INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE manager_dispatches ADD COLUMN turn_ended INTEGER NOT NULL DEFAULT 0;",
    "CREATE TABLE manager_launch_prompts(position INTEGER PRIMARY KEY AUTOINCREMENT, session TEXT NOT NULL, kind TEXT NOT NULL, text TEXT NOT NULL, options TEXT NOT NULL, answered INTEGER NOT NULL DEFAULT 0);
     ALTER TABLE manager_permission_cards ADD COLUMN launch INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE manager_launch_fallbacks(session TEXT PRIMARY KEY, reason TEXT NOT NULL);",
    "ALTER TABLE pane_launches ADD COLUMN agy_manual_model TEXT;
     ALTER TABLE pane_launches ADD COLUMN agy_switch_model TEXT;
     ALTER TABLE pane_launches ADD COLUMN agy_switch_echoes INTEGER;
     UPDATE pane_launches SET agy_switch_model=(SELECT model FROM pane_model_switches
         WHERE pane=pane_launches.pane AND cli='agy' AND hook_after IS NOT NULL);
     CREATE TRIGGER clear_agy_selection AFTER UPDATE OF launch_generation ON pane_launches
       WHEN OLD.launch_generation <> NEW.launch_generation
       BEGIN UPDATE pane_launches
         SET agy_manual_model=CASE WHEN NEW.resume=1 AND EXISTS(
               SELECT 1 FROM runtime_entities
               WHERE kind='pane' AND id=NEW.pane AND json_extract(value,'$.automaticModel')=0
             ) THEN agy_manual_model ELSE NULL END,
             agy_switch_model=NULL,
             agy_switch_echoes=NULL
         WHERE pane=NEW.pane; END;",
    "ALTER TABLE pane_launches ADD COLUMN launch_began_ms INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE pane_launches ADD COLUMN first_status_ms INTEGER;
     ALTER TABLE pane_launches ADD COLUMN first_ack_ms INTEGER;
     UPDATE pane_launches SET launch_began_ms=started_ms WHERE delivery IN ('pending','sending','sent');
     CREATE TRIGGER reset_launch_clock AFTER UPDATE OF launch_generation ON pane_launches
       WHEN OLD.launch_generation <> NEW.launch_generation
       BEGIN UPDATE pane_launches SET launch_began_ms=0 WHERE pane=NEW.pane; END;",
    "ALTER TABLE pane_launches ADD COLUMN standby_boot_turn INTEGER;
     CREATE TRIGGER reset_standby_boot_turn AFTER UPDATE OF launch_generation ON pane_launches
       WHEN OLD.launch_generation <> NEW.launch_generation
       BEGIN UPDATE pane_launches SET standby_boot_turn=NULL WHERE pane=NEW.pane; END;",
    "CREATE TABLE manager_message_rules(session TEXT PRIMARY KEY, terminal TEXT NOT NULL, instructions TEXT NOT NULL);
     CREATE TABLE directory_probes(core TEXT NOT NULL, path TEXT NOT NULL, kind TEXT NOT NULL, PRIMARY KEY(core,path));",
    "CREATE TABLE org_registry_revisions(
         registry TEXT NOT NULL, revision TEXT NOT NULL, snapshot TEXT NOT NULL, PRIMARY KEY(registry,revision));
     CREATE TABLE org_registry_updates(
         registry TEXT PRIMARY KEY, available_commit TEXT, last_synced_at TEXT, sync_error TEXT);",
    "CREATE TABLE conversation_attachments(
        id TEXT PRIMARY KEY, session TEXT NOT NULL, name TEXT NOT NULL, mime_type TEXT NOT NULL,
        kind TEXT NOT NULL CHECK(kind IN ('image','file')),
        size_bytes INTEGER NOT NULL CHECK(size_bytes BETWEEN 1 AND 10485760),
        received_bytes INTEGER NOT NULL DEFAULT 0 CHECK(received_bytes BETWEEN 0 AND size_bytes),
        status TEXT NOT NULL CHECK(status IN ('uploading','syncing','ready','deleting')),
        remote_path TEXT NOT NULL DEFAULT '', sent_entry_id TEXT, created_at INTEGER NOT NULL DEFAULT (unixepoch()));
     CREATE INDEX attachments_by_session ON conversation_attachments(session);",
    "CREATE TABLE control_identity(id TEXT PRIMARY KEY CHECK(length(id)=16));
     INSERT INTO control_identity(id) VALUES(lower(hex(randomblob(8))));
     ALTER TABLE doc_routes ADD COLUMN control_id TEXT NOT NULL DEFAULT '';
     ALTER TABLE session_locations ADD COLUMN control_id TEXT NOT NULL DEFAULT '';",
    "CREATE TABLE board_items(
        session_id TEXT NOT NULL, item_id TEXT NOT NULL, position INTEGER NOT NULL,
        title TEXT NOT NULL, state TEXT NOT NULL, version INTEGER NOT NULL,
        links_json TEXT NOT NULL, meta_json TEXT NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
        PRIMARY KEY(session_id,item_id));
     CREATE INDEX board_items_position ON board_items(session_id,position);
     CREATE TABLE board_events(
        session_id TEXT NOT NULL, rev INTEGER NOT NULL CHECK(rev > 0), source_key TEXT NOT NULL,
        kind TEXT NOT NULL, item_id TEXT, dispatch_id TEXT, payload_version INTEGER NOT NULL,
        payload_json TEXT NOT NULL, summary_after_json TEXT NOT NULL, recorded_at TEXT NOT NULL,
        PRIMARY KEY(session_id,rev), UNIQUE(session_id,source_key));
     CREATE INDEX board_events_item ON board_events(session_id,item_id,rev);
     CREATE INDEX board_events_dispatch ON board_events(session_id,dispatch_id);
     ALTER TABLE manager_dispatches ADD COLUMN board_item_id TEXT;
     ALTER TABLE manager_dispatches ADD COLUMN previous_dispatch_id TEXT;",
    "ALTER TABLE pane_answers ADD COLUMN receipt_input TEXT;",
    "ALTER TABLE transcript_tools ADD COLUMN tool_name TEXT;
     ALTER TABLE transcript_tools ADD COLUMN tool_kind TEXT;
     ALTER TABLE transcript_tools ADD COLUMN target TEXT;
     ALTER TABLE transcript_tools ADD COLUMN started_at TEXT;
     ALTER TABLE transcript_tools ADD COLUMN result_failed INTEGER NOT NULL DEFAULT 0;
     UPDATE transcript_tools SET result_failed=1 WHERE kind='rejected';
     ALTER TABLE manager_clis ADD COLUMN transcript_path TEXT;
     UPDATE manager_clis SET transcript_path=(
         SELECT path FROM transcript_cursors c WHERE c.session=manager_clis.session AND c.cli=manager_clis.cli
         ORDER BY c.rowid DESC LIMIT 1);",
    "ALTER TABLE manager_clis ADD COLUMN transcript_stopped INTEGER NOT NULL DEFAULT 0;
     UPDATE manager_clis SET transcript_stopped=1 WHERE session IN (
         SELECT id FROM runtime_entities WHERE kind='session'
         AND (json_extract(value,'$.phase')='archived' OR json_extract(value,'$.conversationState.kind')='stopped'));",
    "CREATE TABLE conversation_queue(id TEXT PRIMARY KEY, session TEXT NOT NULL, position INTEGER NOT NULL,
         message TEXT NOT NULL, submission_id TEXT);
     CREATE INDEX conversation_queue_order ON conversation_queue(session,position);
     CREATE TABLE conversation_queue_state(session TEXT PRIMARY KEY, paused INTEGER NOT NULL DEFAULT 0,
         armed INTEGER NOT NULL DEFAULT 1, blockers TEXT NOT NULL DEFAULT '[]');
     ALTER TABLE manager_permission_cards ADD COLUMN answered INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE conversation_attachments ADD COLUMN queue_id TEXT;",
    "CREATE TABLE project_widget_snapshots(
         id INTEGER PRIMARY KEY, project_id TEXT NOT NULL, widget_id TEXT NOT NULL, collected_at INTEGER NOT NULL,
         commit_sha TEXT, payload TEXT, health_status TEXT NOT NULL, note TEXT, diagnosis TEXT, last_good_id INTEGER);
     CREATE INDEX project_widget_history ON project_widget_snapshots(project_id,widget_id,collected_at DESC,id DESC);
     CREATE TABLE project_pr_cache(
         project_id TEXT NOT NULL, hosting_key TEXT NOT NULL, pr_number INTEGER NOT NULL, metadata TEXT NOT NULL,
         PRIMARY KEY(project_id,hosting_key,pr_number));
     CREATE TABLE project_collector_approvals(
         project_id TEXT NOT NULL, widget_id TEXT NOT NULL, spec_sha256 TEXT NOT NULL, status TEXT NOT NULL,
         command_preview TEXT NOT NULL, session_id TEXT, decided_at INTEGER, PRIMARY KEY(project_id,widget_id));
     CREATE TABLE project_board_undo(
         project_id TEXT NOT NULL, revision INTEGER NOT NULL, snapshot TEXT NOT NULL, PRIMARY KEY(project_id,revision));",
    "ALTER TABLE project_widget_snapshots ADD COLUMN source_key TEXT;",
    "ALTER TABLE project_widget_snapshots ADD COLUMN truncated INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE project_widget_snapshots ADD COLUMN widget_generation INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE project_collector_approvals ADD COLUMN receipt_pending INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE project_collector_approvals ADD COLUMN related_session_ids TEXT NOT NULL DEFAULT '[]';",
    include_str!("db/machine_resources.sql"),
    "ALTER TABLE pane_launches ADD COLUMN moved_profile TEXT;",
    "ALTER TABLE session_locations ADD COLUMN last_handoff_number INTEGER NOT NULL DEFAULT 0;
     UPDATE session_locations SET last_handoff_number=max(
         coalesce((SELECT number FROM handoffs WHERE owner=session_locations.id),0),
         coalesce((SELECT json_array_length(value,'$.cliSessions') FROM runtime_entities
                   WHERE id=session_locations.id AND kind='session'),0));",
    include_str!("db/writer_handoffs.sql"),
    "ALTER TABLE pane_launches ADD COLUMN manual_profile TEXT;
     ALTER TABLE manager_clis ADD COLUMN failure_ms INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE quota_returns(owner TEXT NOT NULL, profile TEXT NOT NULL, resets_ms INTEGER NOT NULL, expires_ms INTEGER NOT NULL, PRIMARY KEY(owner,profile));",
    "CREATE TABLE manager_model_switches(session TEXT PRIMARY KEY, machine TEXT NOT NULL, cli TEXT NOT NULL,
        terminal TEXT NOT NULL, model TEXT NOT NULL, saved TEXT, target TEXT NOT NULL, hook_after INTEGER);",
    "CREATE TABLE offline_takeovers(id TEXT PRIMARY KEY, owner TEXT NOT NULL, machine TEXT NOT NULL,
        terminal TEXT NOT NULL, worktree TEXT, checkout TEXT, leftover TEXT);",
    "CREATE TABLE project_closed(project_id TEXT PRIMARY KEY, closed_at INTEGER NOT NULL);",
    "ALTER TABLE conversation_queue_state ADD COLUMN startup INTEGER NOT NULL DEFAULT 0;",
    "ALTER TABLE handoffs ADD COLUMN source_manual_profile TEXT;
     ALTER TABLE manager_model_switches ADD COLUMN source_manual_profile TEXT;",
    "UPDATE archive_records
     SET record=json_set(record,'$.archivedAt',json_extract(record,'$.boardSummary.archivedAt'))
     WHERE json_valid(record) AND json_extract(record,'$.archivedAt') IS NULL
       AND json_type(record,'$.boardSummary.archivedAt')='text'
       AND trim(json_extract(record,'$.boardSummary.archivedAt'))<>'';",
    "ALTER TABLE pane_launches ADD COLUMN hook_cli TEXT;
     ALTER TABLE pane_launches ADD COLUMN hook_flags TEXT;
     ALTER TABLE manager_clis ADD COLUMN flags TEXT NOT NULL DEFAULT '[]';",
    "CREATE TABLE conversation_rewind_points(
         session TEXT NOT NULL, entry_id TEXT NOT NULL, cli TEXT NOT NULL,
         cli_session_id TEXT, transcript_path TEXT, codex_turn_id TEXT,
         claude_prev_uuid TEXT, claude_user_uuid TEXT, PRIMARY KEY(session,entry_id));
     ALTER TABLE transcript_cursors ADD COLUMN cli_session_id TEXT;",
    "ALTER TABLE manager_clis ADD COLUMN rewind_resume_id TEXT;",
    "DROP TABLE IF EXISTS org_registry_revisions;
     DROP TABLE IF EXISTS org_registry_updates;
     DELETE FROM config_index WHERE resource='orgRegistry';
     DELETE FROM events WHERE json_valid(event) AND json_extract(event,'$.kind')='domainChanged'
         AND (json_extract(event,'$.change.entity.resource')='orgRegistry'
           OR json_extract(event,'$.change.key.resource')='orgRegistry');",
    "CREATE TABLE project_command_approvals (
         project_id TEXT NOT NULL,
         kind TEXT NOT NULL CHECK(kind IN ('prepare', 'cleanup')),
         command_sha256 TEXT NOT NULL,
         command_preview TEXT NOT NULL,
         status TEXT NOT NULL CHECK(status IN ('pending', 'approved', 'rejected')),
         updated_at INTEGER NOT NULL,
         PRIMARY KEY (project_id, kind)
     );",
    "CREATE TABLE skill_conflict_overrides(
         machine TEXT NOT NULL,
         skill TEXT NOT NULL,
         mode TEXT NOT NULL CHECK(mode IN ('keep_local','sync_global')),
         PRIMARY KEY(machine,skill));",
    "CREATE TABLE dispatch_reviews(
       session_id TEXT NOT NULL,
       pane TEXT NOT NULL,
       request TEXT NOT NULL,
       repository TEXT,
       pr_number INTEGER CHECK(pr_number IS NULL OR pr_number > 0),
       pr_url TEXT,
       reviewed_head_sha TEXT,
       verdict TEXT NOT NULL CHECK(verdict IN ('approved','changesRequested','unknown')),
       receipt_state TEXT NOT NULL CHECK(receipt_state IN ('pending','confirmed','invalidated')),
       recorded_by TEXT NOT NULL CHECK(recorded_by IN ('role','manager','system')),
       recorded_at TEXT NOT NULL,
       confirmed_at TEXT,
       PRIMARY KEY(pane, request)
     );
     CREATE INDEX dispatch_reviews_session ON dispatch_reviews(session_id, recorded_at);
     CREATE INDEX dispatch_reviews_pr ON dispatch_reviews(session_id, repository, pr_number);

     CREATE TABLE worktree_observed_branches(
       worktree TEXT NOT NULL,
       branch TEXT NOT NULL,
       pane TEXT,
       observed_at TEXT NOT NULL,
       PRIMARY KEY(worktree, branch)
     );

     CREATE TABLE worktree_delivery_prs(
       worktree TEXT NOT NULL,
       repository TEXT NOT NULL,
       pr_number INTEGER NOT NULL CHECK(pr_number > 0),
       pr_url TEXT NOT NULL,
       branch TEXT,
       target_branch TEXT,
       state TEXT NOT NULL CHECK(state IN ('open','merged','closed','unknown')),
       head_sha TEXT,
       merge_commit_sha TEXT,
       merged_at TEXT,
       closed_at TEXT,
       verified_at TEXT,
       item_id TEXT,
       superseded_by_repo TEXT,
       superseded_by_number INTEGER CHECK(superseded_by_number IS NULL OR superseded_by_number > 0),
       superseded_by_url TEXT,
       updated_at TEXT NOT NULL,
       PRIMARY KEY(worktree, repository, pr_number)
     );
     CREATE INDEX worktree_delivery_prs_state ON worktree_delivery_prs(worktree, state);",
    "ALTER TABLE worktree_delivery_prs ADD COLUMN ci_status TEXT
       CHECK(ci_status IS NULL OR (state='open' AND ci_status IN ('running','failed','passed')));",
    "UPDATE runtime_entities SET value=json_patch(value,json_object('lastActivityAt',COALESCE(
       (SELECT json_extract(entry,'$.createdAt') FROM conversation_entries
        WHERE session=runtime_entities.id ORDER BY position DESC LIMIT 1),
       (SELECT strftime('%Y-%m-%dT%H:%M:%fZ', touched_ms/1000.0, 'unixepoch')
        FROM manager_keys WHERE session=runtime_entities.id)
     ))) WHERE kind='session';",
    CODEX_SESSION_ROLLOUTS,
    "ALTER TABLE transcript_cursors ADD COLUMN codex_verified INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE manager_clis ADD COLUMN awaiting_agy_start INTEGER NOT NULL DEFAULT 0;
     CREATE TABLE codex_agent_paths(session TEXT NOT NULL,thread_id TEXT NOT NULL,path TEXT NOT NULL,PRIMARY KEY(session,thread_id));
     ALTER TABLE transcript_tools ADD COLUMN subagent_completed_ms INTEGER;
     UPDATE transcript_tools SET subagent_completed_ms=subagent_started_ms+subagent_duration_ms
       WHERE kind='subagent' AND subagent_duration_ms IS NOT NULL;",
    "CREATE TABLE pending_codex_hooks(
       short TEXT NOT NULL, token TEXT NOT NULL, seq INTEGER NOT NULL, path TEXT NOT NULL,
       data TEXT NOT NULL, PRIMARY KEY(short,token,seq));
     CREATE TRIGGER clear_pending_codex_hooks AFTER UPDATE OF token ON doc_routes
       WHEN OLD.token IS NOT NEW.token BEGIN
         DELETE FROM pending_codex_hooks WHERE short=OLD.short AND token=OLD.token;
       END;
     ALTER TABLE transcript_tools ADD COLUMN codex_owner TEXT;
     ALTER TABLE transcript_tools ADD COLUMN agent_thread_id TEXT;
     UPDATE transcript_tools SET codex_owner=(
       SELECT cli_session_id FROM transcript_cursors c JOIN manager_clis m USING(session,cli)
       WHERE c.session=transcript_tools.session AND c.cli='codex' AND c.path=m.transcript_path)
       WHERE kind IN ('subagent','subagent_result');
     ALTER TABLE manager_subagents ADD COLUMN confirmed INTEGER NOT NULL DEFAULT 0;
     UPDATE manager_subagents SET confirmed=1 WHERE EXISTS(
       SELECT 1 FROM transcript_tools t WHERE t.session=manager_subagents.session
         AND t.tool=manager_subagents.cli_session AND t.kind IN ('subagent','subagent_result'));
     UPDATE transcript_tools SET background=1 WHERE kind='subagent' AND EXISTS(
       SELECT 1 FROM manager_subagents a WHERE a.session=transcript_tools.session
         AND a.cli_session=transcript_tools.tool AND a.confirmed=1);",
];
const CODEX_SESSION_ROLLOUTS: &str = "CREATE INDEX codex_session_rollouts ON transcript_cursors(session,cli_session_id) WHERE cli='codex';
     ALTER TABLE transcript_tools ADD COLUMN subagent_started_ms INTEGER;
     ALTER TABLE transcript_tools ADD COLUMN subagent_duration_ms INTEGER;";
const PANE_HOOK_SOURCES: &str = "ALTER TABLE pane_launches ADD COLUMN hook_machine TEXT;
     ALTER TABLE pane_launches ADD COLUMN hook_profile INTEGER;
     ALTER TABLE pane_launches ADD COLUMN hook_generation INTEGER;
     UPDATE pane_launches SET hook_machine=(SELECT json_extract(value,'$.machineId') FROM runtime_entities WHERE kind='pane' AND id=pane_launches.pane),
         hook_profile=profile_index,hook_generation=launch_generation
         WHERE started_ms>0 AND attempt>0;
     ALTER TABLE pane_signals ADD COLUMN doc_generation INTEGER;
     ALTER TABLE pane_signals ADD COLUMN profile_index INTEGER;";
const VERSION: i64 = MIGRATIONS.len() as i64;

pub enum RawResume {
    Delta {
        latest: Sequence,
        import_links_problem: Option<String>,
        control_machine_id: Option<MachineId>,
        events: Vec<(i64, String)>,
    },
    Snapshot {
        latest: Sequence,
        import_links_problem: Option<String>,
        control_machine_id: Option<MachineId>,
        machines: Vec<String>,
        sessions: Vec<String>,
        worktrees: Vec<String>,
        panes: Vec<String>,
        project_terminals: Vec<String>,
        archives: Vec<String>,
        unrecognized_terminals: Vec<String>,
    },
}

fn parse_raw<T: serde::de::DeserializeOwned>(rows: Vec<String>) -> Result<Vec<T>> {
    rows.into_iter()
        .map(|row| Ok(serde_json::from_str(&row)?))
        .collect()
}

impl RawResume {
    pub fn serialize(
        self,
        catalog: Option<crate::config::Catalog>,
        skill_pack_imports: Vec<troupe_contract::domain::SkillPackImport>,
    ) -> Result<Vec<u8>> {
        let data = match self {
            RawResume::Delta {
                latest,
                import_links_problem,
                control_machine_id,
                events,
            } => ResumeData::Delta {
                latest,
                import_links_problem,
                control_machine_id,
                events: events
                    .into_iter()
                    .map(|(seq, raw)| {
                        Ok(EventRecord {
                            sequence: Sequence(seq.to_string()),
                            event: serde_json::from_str(&raw)?,
                        })
                    })
                    .collect::<Result<_>>()?,
            },
            RawResume::Snapshot {
                latest,
                import_links_problem,
                control_machine_id,
                machines,
                sessions,
                worktrees,
                panes,
                project_terminals,
                archives,
                unrecognized_terminals,
            } => {
                let mut snapshot = Snapshot {
                    machines: parse_raw(machines)?,
                    sessions: parse_raw(sessions)?,
                    worktrees: parse_raw(worktrees)?,
                    panes: parse_raw(panes)?,
                    project_terminals: parse_raw(project_terminals)?,
                    archives: parse_raw(archives)?,
                    unrecognized_terminals: parse_raw(unrecognized_terminals)?,
                    built_in_guides: crate::guide::snapshot_guides(),
                    skill_pack_imports,
                    ..Snapshot::default()
                };
                if let Some(catalog) = catalog {
                    catalog.fill_snapshot(&mut snapshot)?;
                }
                ResumeData::Snapshot {
                    import_links_problem,
                    control_machine_id,
                    latest,
                    snapshot: Box::new(snapshot),
                }
            }
        };
        Ok(serde_json::to_vec(&data)?)
    }
}

pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

pub fn open_readonly(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(BUSY_TIMEOUT)?;
    Ok(db)
}

pub(crate) fn open_readwrite(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(BUSY_TIMEOUT)?;
    Ok(db)
}

pub(crate) struct WriteDb(Connection);

impl WriteDb {
    pub fn transaction(&mut self) -> rusqlite::Result<Transaction<'_>> {
        self.0
            .transaction_with_behavior(TransactionBehavior::Immediate)
    }
}

impl Deref for WriteDb {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.0
    }
}

impl DerefMut for WriteDb {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.0
    }
}

pub(crate) fn latest_from(db: &Connection) -> Result<i64> {
    Ok(db.query_row(
        "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name='events'),0)",
        [],
        |r| r.get(0),
    )?)
}

fn machines_raw_from(db: &Connection) -> Result<Vec<String>> {
    let mut stmt = db.prepare("SELECT machine FROM (SELECT client AS sort, machine FROM desktops UNION ALL SELECT id, machine FROM ssh_machines) ORDER BY sort")?;
    stmt.query_map([], |r| r.get::<_, String>(0))?
        .map(|r| Ok(r?))
        .collect()
}

fn desktop_route_from(db: &Connection, client: &str) -> Result<Option<(String, String)>> {
    Ok(db
        .query_row(
            "SELECT json_extract(machine,'$.id'),route FROM desktops WHERE client=?1 AND route IS NOT NULL",
            [client],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

fn probing_desktop_from(db: &Connection, client: &str) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT json_extract(machine,'$.id') FROM desktops WHERE client=?1 AND json_extract(machine,'$.setup.kind')='probing'",
            [client],
            |r| r.get(0),
        )
        .optional()?)
}

#[derive(Debug, PartialEq, Eq)]
pub struct DesktopRelayInfo {
    pub route: Option<(String, String)>,
    pub probing_id: Option<String>,
}

pub fn desktop_relay_info_at(path: &Path, client: &str) -> Result<DesktopRelayInfo> {
    let db = open_readonly(path)?;
    Ok(DesktopRelayInfo {
        route: desktop_route_from(&db, client)?,
        probing_id: probing_desktop_from(&db, client)?,
    })
}

pub fn resume_raw_at(
    path: &Path,
    last: Option<i64>,
    import_links_problem: Option<String>,
    control_machine_id: Option<MachineId>,
) -> Result<(i64, RawResume)> {
    let mut db = open_readonly(path)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Deferred)?;
    let high = latest_from(&tx)?;
    let latest = Sequence(high.to_string());
    if let Some(cursor) = last.filter(|&n| n <= high) {
        let mut statement =
            tx.prepare("SELECT sequence,event FROM events WHERE sequence>?1 ORDER BY sequence")?;
        let mut rows = statement.query([cursor])?;
        let mut events = Vec::new();
        let mut expected = cursor;
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            if seq != expected + 1 {
                break;
            }
            events.push((seq, row.get::<_, String>(1)?));
            expected = seq;
        }
        if expected == high {
            return Ok((
                high,
                RawResume::Delta {
                    latest,
                    events,
                    import_links_problem,
                    control_machine_id,
                },
            ));
        }
    }
    Ok((
        high,
        RawResume::Snapshot {
            import_links_problem,
            control_machine_id,
            latest,
            machines: machines_raw_from(&tx)?,
            sessions: crate::runtime_store::raw_list(&tx, "session")?,
            worktrees: crate::runtime_store::raw_list(&tx, "worktree")?,
            panes: crate::runtime_store::raw_list(&tx, "pane")?,
            project_terminals: crate::runtime_store::raw_list(&tx, "project_terminal")?,
            archives: crate::runtime_store::raw_archives(&tx)?,
            unrecognized_terminals: crate::control::unmatched_terminals_raw(&tx)?,
        },
    ))
}

fn set_presence_conn(
    db: &mut Connection,
    client: &str,
    hc: Option<&str>,
    online: bool,
) -> Result<i64> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let row: Option<(String, String, Option<String>)> = tx
        .query_row(
            "SELECT json_extract(machine,'$.id'),json_extract(machine,'$.connection'),json_extract(machine,'$.hcMachineId') FROM desktops WHERE client=?1",
            [client],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    if let Some((id, connection, current_hc)) = row {
        let status_name = if online { "online" } else { "offline" };
        let hc_changed = online && hc.is_some() && hc != current_hc.as_deref();
        if connection != status_name || hc_changed {
            if hc_changed {
                tx.execute(
                    "UPDATE desktops SET machine=json_set(machine,'$.connection',?1,'$.hcMachineId',?2) WHERE client=?3",
                    params![status_name, hc, client],
                )?;
                tx.execute(
                    "INSERT INTO events(event,created) SELECT json_object('kind','domainChanged','change',json_object('operation','upsert','entity',json_object('resource','machine','value',json(machine)))),unixepoch() FROM desktops WHERE client=?1",
                    [client],
                )?;
            } else {
                tx.execute(
                    "UPDATE desktops SET machine=json_set(machine,'$.connection',?1) WHERE client=?2",
                    params![status_name, client],
                )?;
                let event = Event::MachineConnection {
                    machine_id: MachineId(id),
                    status: if online {
                        Status::Online
                    } else {
                        Status::Offline
                    },
                };
                crate::runtime_store::event(&tx, &event)?;
            }
        }
    }
    let latest = latest_from(&tx)?;
    tx.commit()?;
    Ok(latest)
}

pub fn set_presence_at(path: &Path, client: &str, hc: Option<&str>, online: bool) -> Result<i64> {
    let mut db = open_readwrite(path)?;
    set_presence_conn(&mut db, client, hc, online)
}

pub struct Store {
    pub(crate) db: WriteDb,
    path: PathBuf,
}

#[cfg(test)]
fn populate_test_schema(db: &mut Connection) -> Result<()> {
    use rusqlite::backup::{Backup, StepResult};
    use std::sync::{LazyLock, Mutex};

    static TEMPLATE: LazyLock<Mutex<Connection>> = LazyLock::new(|| {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db, 0).unwrap();
        Mutex::new(db)
    });
    db.busy_timeout(BUSY_TIMEOUT)?;
    db.pragma_update(None, "synchronous", "OFF")?;
    {
        let template = TEMPLATE.lock().unwrap();
        let copy = Backup::new(&template, db)?;
        ensure!(
            matches!(copy.step(-1)?, StepResult::Done),
            "incomplete test schema"
        );
    }
    db.execute(
        "UPDATE control_identity SET id=lower(hex(randomblob(8)))",
        [],
    )?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn clear_test_tables(tx: &Transaction<'_>) -> Result<()> {
    let tables = tx
        .prepare_cached(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        )?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    tx.set_prepared_statement_cache_capacity(tables.len() + 2);
    for table in tables {
        tx.prepare_cached(&format!(r#"DELETE FROM "{table}""#))?
            .execute([])?;
    }
    tx.prepare_cached("DELETE FROM sqlite_sequence")?
        .execute([])?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn reset_test_connection(db: &mut Connection) {
    let tx = db.transaction().unwrap();
    clear_test_tables(&tx).unwrap();
    tx.commit().unwrap();
}

#[cfg(test)]
pub(crate) fn test_connection() -> Result<Connection> {
    let mut db = Connection::open_in_memory()?;
    populate_test_schema(&mut db)?;
    Ok(db)
}

#[cfg(test)]
impl Store {
    pub(crate) fn open_test_in_memory() -> Result<Self> {
        Ok(Self {
            db: WriteDb(test_connection()?),
            path: ":memory:".into(),
        })
    }

    pub(crate) fn open_test_file(directory: &Path) -> Result<Self> {
        let path = directory.join("state.sqlite3");
        ensure!(!path.exists(), "test database already exists");
        let mut db = Connection::open(&path)?;
        populate_test_schema(&mut db)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        Ok(Self {
            db: WriteDb(db),
            path,
        })
    }
}

fn version(db: &Connection) -> Result<i64> {
    Ok(db.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

fn migrate(db: &mut Connection, from: i64) -> Result<()> {
    let tx = db.transaction()?;
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(from as usize) {
        tx.execute_batch(sql)?;
        if *sql == PANE_HOOK_SOURCES {
            crate::control::quota::restore_pending_reports(&tx)?;
        }
        if *sql == CODEX_SESSION_ROLLOUTS {
            crate::control::manager_transcript::remove_child_rollouts(&tx)?;
        }
        tx.pragma_update(None, "user_version", index + 1)?;
    }
    tx.commit()?;
    Ok(())
}

fn copy_db(db: &Connection, target: &Path) -> Result<()> {
    db.execute(
        "VACUUM INTO ?1",
        [target.to_str().context("non-UTF8 backup path")?],
    )?;
    Ok(())
}

pub(crate) fn record_directory_kind(
    db: &rusqlite::Connection,
    core: &str,
    path: &Path,
    kind: crate::prepare::DirectoryKind,
) -> Result<()> {
    let kind = match kind {
        crate::prepare::DirectoryKind::Git => "git",
        crate::prepare::DirectoryKind::Plain => "plain",
        crate::prepare::DirectoryKind::Missing => {
            db.execute(
                "DELETE FROM directory_probes WHERE core=? AND path=?",
                params![core, path.to_string_lossy().as_ref()],
            )?;
            return Ok(());
        }
    };
    db.execute(
        "INSERT OR REPLACE INTO directory_probes(core,path,kind) VALUES(?,?,?)",
        params![core, path.to_string_lossy().as_ref(), kind],
    )?;
    Ok(())
}

pub(crate) fn cached_directory_kind(
    db: &rusqlite::Connection,
    core: &str,
    path: &Path,
) -> Result<Option<crate::prepare::DirectoryKind>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT kind FROM directory_probes WHERE core=? AND path=?",
            params![core, path.to_string_lossy().as_ref()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match raw.as_deref() {
        Some("git") => Some(crate::prepare::DirectoryKind::Git),
        Some("plain") => Some(crate::prepare::DirectoryKind::Plain),
        _ => None,
    })
}

pub(crate) fn machine_core(db: &Connection, id: &MachineId) -> Result<Option<String>> {
    let registered: Option<Option<String>> = db.query_row(
        "SELECT json_extract(machine,'$.hcMachineId') FROM ssh_machines WHERE id=?1
         UNION ALL SELECT json_extract(machine,'$.hcMachineId') FROM desktops WHERE json_extract(machine,'$.id')=?1",
        [&id.0], |row| row.get(0),
    ).optional()?;
    Ok(registered.unwrap_or_else(|| id.0.strip_prefix("machine:").map(str::to_owned)))
}

pub fn control_plane_machine(db: &Connection, local: Option<&str>) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT machine FROM skill_installs WHERE (?1 IS NULL OR machine='machine:'||?1)
             AND machine NOT IN (
                 SELECT id FROM ssh_machines
                 UNION ALL SELECT json_extract(machine,'$.id') FROM desktops
                 UNION ALL SELECT 'machine:'||json_extract(machine,'$.hcMachineId') FROM ssh_machines
                     WHERE json_extract(machine,'$.hcMachineId') IS NOT NULL
                 UNION ALL SELECT 'machine:'||json_extract(machine,'$.hcMachineId') FROM desktops
                     WHERE route IS NOT NULL AND json_extract(machine,'$.hcMachineId') IS NOT NULL)
             ORDER BY rowid DESC LIMIT 1",
            [local],
            |r| r.get(0),
        )
        .optional()?)
}

pub fn forget_other_local(db: &Connection, key: &str) -> Result<()> {
    db.execute(
        "DELETE FROM skill_installs WHERE machine<>?1 AND machine NOT IN (
             SELECT id FROM ssh_machines UNION ALL SELECT json_extract(machine,'$.id') FROM desktops)",
        [key],
    )?;
    db.execute(
        "DELETE FROM skill_conflict_overrides WHERE machine<>?1 AND machine NOT IN (
             SELECT id FROM ssh_machines UNION ALL SELECT json_extract(machine,'$.id') FROM desktops)",
        [key],
    )?;
    Ok(())
}

fn config_entity_key(resource: &str, id: String) -> Result<EntityKey> {
    serde_json::from_value(serde_json::json!({"resource": resource, "id": id}))
        .with_context(|| format!("unknown configuration resource {resource}"))
}

impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        let path = directory.join("state.sqlite3");
        let existed = path.exists();
        let mut db = Connection::open(&path)?;
        let from = version(&db)?;
        ensure!(
            (0..=VERSION).contains(&from),
            "unsupported database version {from}"
        );
        if from < VERSION && existed {
            let backups = directory.join("backups");
            fs::create_dir_all(&backups)?;
            let original = tempfile::Builder::new()
                .prefix(&format!("pre-migration-v{from}-"))
                .suffix(".sqlite3")
                .tempfile_in(backups)?;
            copy_db(&db, original.path())?;
            let (_file, backup) = original.keep()?;
            eprintln!("Preserved schema {from} at {}", backup.display());
            let staged = NamedTempFile::new_in(directory)?;
            fs::copy(backup, staged.path())?;
            let mut next = Connection::open(staged.path())?;
            migrate(&mut next, from)?;
            drop(next);
            drop(db);
            staged.persist(&path)?;
            db = Connection::open(&path)?;
        } else if from < VERSION {
            migrate(&mut db, from)?;
        }
        db.busy_timeout(BUSY_TIMEOUT)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        let mut store = Self {
            db: WriteDb(db),
            path,
        };
        if let Err(error) = store.maintain() {
            eprintln!(
                "daily maintenance skipped for {}. The control plane remains available. operation: create daily backup and prune retained files: {error:#}",
                store.path.display()
            );
        }
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn control_id(&self) -> Result<String> {
        Ok(self
            .db
            .query_row("SELECT id FROM control_identity LIMIT 1", [], |row| {
                row.get(0)
            })?)
    }

    pub fn archive_path(&self, number: &str) -> PathBuf {
        self.path
            .with_file_name("archives")
            .join(format!("{number}.tar"))
    }

    pub fn maintain(&mut self) -> Result<()> {
        let day = (SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() / DAY as u64) as i64;
        let backups = self.path.with_file_name("backups");
        fs::create_dir_all(&backups)
            .with_context(|| format!("create backup directory {}", backups.display()))?;
        let today = backups.join(format!("daily-{day}.sqlite3"));
        if !today.exists() {
            let tmp = NamedTempFile::new_in(&backups).with_context(|| {
                format!("create temporary daily backup in {}", backups.display())
            })?;
            copy_db(&self.db, tmp.path()).with_context(|| {
                format!("copy database {} to daily backup", self.path.display())
            })?;
            tmp.persist(&today)
                .with_context(|| format!("install daily backup {}", today.display()))?;
        }
        for entry in fs::read_dir(backups)? {
            let entry = entry?;
            let name = entry.file_name();
            let number = name
                .to_str()
                .and_then(|n| n.strip_prefix("daily-"))
                .and_then(|n| n.strip_suffix(".sqlite3"))
                .and_then(|n| n.parse::<i64>().ok());
            if number.is_some_and(|n| n <= day - 7) {
                fs::remove_file(entry.path())?;
            }
        }
        let now: i64 = self.db.query_row("SELECT unixepoch()", [], |r| r.get(0))?;
        self.db.execute(
            "WITH history AS (
               SELECT id,project_id,widget_id,collected_at,
                      first_value(CASE WHEN collected_at>=?1 THEN last_good_id END) OVER (
                        PARTITION BY project_id,widget_id ORDER BY collected_at DESC,id DESC) AS keep
               FROM project_widget_snapshots
             ), ranked AS (
               SELECT id,collected_at,keep,row_number() OVER (
                 PARTITION BY project_id,widget_id ORDER BY (id IS keep) DESC,collected_at DESC,id DESC
               ) AS position FROM history
             )
             DELETE FROM project_widget_snapshots WHERE id IN (
               SELECT id FROM ranked WHERE position>500 OR (collected_at<?1 AND id IS NOT keep))",
            [now - 180 * DAY],
        )?;
        self.prune_events(now)
    }

    pub(crate) fn prune_events(&mut self, now: i64) -> Result<()> {
        let cutoff = now - DAY * RETAIN_DAYS;
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM events WHERE created <= ?", [cutoff])?;
        let expired = tx.prepare(
            "UPDATE archive_records SET record=json_set(record,'$.boardSummary.eventsPruned',json('true'))
             WHERE json_extract(record,'$.boardSummary.eventsPruned')=0
               AND julianday(json_extract(record,'$.boardSummary.archivedAt')) <= julianday(?1,'unixepoch')
               AND EXISTS (SELECT 1 FROM runtime_entities WHERE id=archive_records.session
                           AND kind='session' AND json_extract(value,'$.phase')='archived')
             RETURNING session",
        )?.query_map([cutoff], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for session in expired {
            tx.execute("DELETE FROM board_events WHERE session_id=?", [session])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn restore_manager_locations(
        &mut self,
        catalog: &crate::config::Catalog,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        let missing = tx.prepare(
            "WITH registered(core,machine) AS (
                SELECT json_extract(machine,'$.hcMachineId'),id FROM ssh_machines
                UNION ALL SELECT json_extract(machine,'$.hcMachineId'),json_extract(machine,'$.id') FROM desktops
             )
             SELECT l.project,l.machine,s.value,
                    (SELECT min(machine) FROM registered WHERE core=l.machine HAVING count(DISTINCT machine)=1)
             FROM session_locations l JOIN runtime_entities s ON s.id=l.id
             WHERE s.kind='session' AND json_extract(s.value,'$.managerMachineId') IS NULL"
        )?.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (project_id, core, raw, registered) in missing {
            let mut machine = registered.map(MachineId);
            if let Ok(project) = catalog.project(&project_id) {
                let primary = project.config.primary_machine_id;
                if machine_core(&tx, &primary)?.as_deref() == Some(&core) {
                    machine = Some(primary);
                }
            }
            if let Some(machine) = machine {
                let mut session: troupe_contract::domain::Session = serde_json::from_str(&raw)?;
                session.manager_machine_id = Some(machine);
                crate::runtime_store::put(&tx, "session", &session.id.0, &session)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn reconcile_config_in(
        tx: &Transaction<'_>,
        catalog: &crate::config::Catalog,
        installed: &[String],
    ) -> Result<()> {
        use serde_json::json;
        use std::{
            collections::{BTreeMap, hash_map::DefaultHasher},
            hash::{Hash, Hasher},
        };
        let mut previous = tx
            .prepare("SELECT id,resource,fingerprint FROM config_index")?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    (r.get::<_, String>(1)?, r.get::<_, String>(2)?),
                ))
            })?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        for row in catalog.entities() {
            let (id, entity) = row?;
            let entity_value = json!(&entity);
            let resource = entity_value["resource"]
                .as_str()
                .context("missing resource")?;
            if resource == "plugin" {
                tx.execute(
                    "DELETE FROM plugin_checks WHERE plugin=? AND config<>?",
                    params![id, entity_value["value"]["config"].to_string()],
                )?;
            }
            let mut hash = DefaultHasher::new();
            entity_value.hash(&mut hash);
            let fingerprint = hash.finish().to_string();
            if previous
                .remove(id)
                .is_some_and(|(_, old)| old == fingerprint)
            {
                continue;
            }
            tx.execute(
                "INSERT OR REPLACE INTO config_index VALUES(?1,?2,?3)",
                params![id, resource, fingerprint],
            )?;
            if !installed.iter().any(|new| new == id) {
                let event = Event::DomainChanged {
                    change: Change::Upsert {
                        entity: Box::new(entity),
                    },
                };
                crate::runtime_store::event(tx, &event)?;
            }
        }
        for (id, (resource, fingerprint)) in previous {
            if resource == "project" && !catalog.complete_scan {
                tx.execute("UPDATE config_index SET fingerprint='' WHERE id=?1", [&id])?;
            } else {
                tx.execute("DELETE FROM config_index WHERE id=?1", [&id])?;
            }
            if resource == "plugin" {
                tx.execute("DELETE FROM plugin_checks WHERE plugin=?", [&id])?;
                tx.execute("DELETE FROM codex_oauth_logins WHERE plugin=?", [&id])?;
            }
            if resource == "project" && catalog.complete_scan {
                tx.execute("DELETE FROM project_hosting WHERE project=?1", [&id])?;
                for table in [
                    "project_closed",
                    "project_board_undo",
                    "project_widget_snapshots",
                    "project_pr_cache",
                    "project_collector_approvals",
                    "project_command_approvals",
                ] {
                    tx.execute(&format!("DELETE FROM {table} WHERE project_id=?1"), [&id])?;
                }
                match fs::remove_file(catalog.project_board_path(&id)) {
                    Ok(()) => (),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                    Err(error) => return Err(error.into()),
                }
            }
            if fingerprint.is_empty() {
                continue;
            }
            let key = config_entity_key(&resource, id)?;
            let event = Event::DomainChanged {
                change: Change::Delete { key },
            };
            crate::runtime_store::event(tx, &event)?;
        }
        Ok(())
    }

    pub fn append_event(&mut self, event: &Event) -> Result<()> {
        self.db.execute(
            "INSERT INTO events(event,created) VALUES(?1,unixepoch())",
            [serde_json::to_string(event)?],
        )?;
        Ok(())
    }

    pub fn latest(&self) -> Result<i64> {
        latest_from(&self.db)
    }

    pub fn raw_record(&self, n: i64) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT event FROM events WHERE sequence=?1", [n], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn machines(&self) -> Result<Vec<Machine>> {
        parse_raw(machines_raw_from(&self.db)?)
    }

    pub fn has_desktop(&self, client: &str) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM desktops WHERE client=?1)",
            [client],
            |r| r.get(0),
        )?)
    }

    pub fn new_machine_id(&self) -> Result<MachineId> {
        Ok(MachineId(self.db.query_row(
            "SELECT 'machine:' || lower(hex(randomblob(16)))",
            [],
            |r| r.get(0),
        )?))
    }

    pub fn hc_machines(&self) -> Result<Vec<Machine>> {
        let mut stmt = self.db.prepare(
            "SELECT machine FROM ssh_machines UNION ALL SELECT machine FROM desktops WHERE route IS NOT NULL",
        )?;
        stmt.query_map([], |r| r.get::<_, String>(0))?
            .map(|r| Ok(serde_json::from_str(&r?)?))
            .collect()
    }

    pub fn hc_machine(&self, id: &str) -> Result<Option<Machine>> {
        let data: Option<String> = self
            .db
            .query_row(
                "SELECT machine FROM ssh_machines WHERE id=?1
                 UNION ALL
                 SELECT machine FROM desktops WHERE route IS NOT NULL AND json_extract(machine,'$.id')=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        data.map(|s| Ok(serde_json::from_str(&s)?)).transpose()
    }

    pub fn desktop(&self, client: &str) -> Result<Option<(Machine, Option<String>)>> {
        let row: Option<(String, Option<String>)> = self
            .db
            .query_row(
                "SELECT machine,route FROM desktops WHERE client=?1",
                [client],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        row.map(|(machine, route)| Ok((serde_json::from_str(&machine)?, route)))
            .transpose()
    }

    pub fn desktop_client(&self, machine: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row(
                "SELECT client FROM desktops WHERE json_extract(machine,'$.id')=?1",
                [machine],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn add_desktop(&mut self, client: &str, machine: &Machine, route: &str) -> Result<()> {
        use troupe_contract::{domain::Entity, events::Change};
        let data = serde_json::to_string(machine)?;
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO desktops(client,machine,route) VALUES(?1,?2,?3)",
            params![client, data, route],
        )?;
        let event = Event::DomainChanged {
            change: Change::Upsert {
                entity: Box::new(Entity::Machine {
                    value: serde_json::from_str(&data)?,
                }),
            },
        };
        crate::runtime_store::event(&tx, &event)?;
        tx.commit()?;
        Ok(())
    }

    pub fn save_machine(&mut self, machine: &Machine) -> Result<()> {
        use troupe_contract::{config::MachineAddress, domain::Entity, events::Change};
        let data = serde_json::to_string(machine)?;
        let tx = self.db.transaction()?;
        let changed = match &machine.address {
            MachineAddress::Control {} | MachineAddress::Ssh { .. } => tx.execute(
                "INSERT INTO ssh_machines(id,machine) VALUES(?1,?2) ON CONFLICT(id) DO UPDATE SET machine=excluded.machine WHERE machine<>excluded.machine",
                params![machine.id.0, data],
            )?,
            MachineAddress::Desktop { client_id } => tx.execute(
                "UPDATE desktops SET machine=?1 WHERE client=?2 AND json_extract(machine,'$.id')=?3 AND machine<>?1",
                params![data, client_id, machine.id.0],
            )?,
        };
        if changed > 0 {
            let event = Event::DomainChanged {
                change: Change::Upsert {
                    entity: Box::new(Entity::Machine {
                        value: serde_json::from_str(&data)?,
                    }),
                },
            };
            crate::runtime_store::event(&tx, &event)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_machine(&mut self, id: MachineId) -> Result<()> {
        use troupe_contract::{domain::EntityKey, events::Change};
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM ssh_machines WHERE id=?1", [&id.0])?;
        tx.execute(
            "DELETE FROM desktops WHERE json_extract(machine,'$.id')=?1",
            [&id.0],
        )?;
        tx.execute("DELETE FROM plugin_checks WHERE machine=?1", [&id.0])?;
        tx.execute(
            "DELETE FROM agy_registrations WHERE machine=?1 AND NOT EXISTS
            (SELECT 1 FROM pending_plugin_cleanup WHERE owner=?1)",
            [&id.0],
        )?;
        let event = Event::DomainChanged {
            change: Change::Delete {
                key: EntityKey::Machine { id },
            },
        };
        crate::runtime_store::event(&tx, &event)?;
        tx.commit()?;
        Ok(())
    }

    pub fn update_tool_health(
        &mut self,
        id: &MachineId,
        tool_health: &[troupe_contract::domain::HostingLogin],
    ) -> Result<()> {
        use troupe_contract::{domain::Entity, events::Change};
        let current: Option<String> = self
            .db
            .query_row(
                "SELECT machine FROM ssh_machines WHERE id=?1
                 UNION ALL
                 SELECT machine FROM desktops WHERE json_extract(machine,'$.id')=?1",
                [&id.0],
                |row| row.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Ok(());
        };
        let mut machine: Machine = serde_json::from_str(&current)?;
        if serde_json::to_value(&machine.tool_health)? == serde_json::to_value(tool_health)? {
            return Ok(());
        }
        machine.tool_health = tool_health.to_vec();
        let data = serde_json::to_string(&machine)?;
        let tx = self.db.transaction()?;
        tx.execute(
            "UPDATE ssh_machines SET machine=?1 WHERE id=?2",
            params![data, id.0],
        )?;
        tx.execute(
            "UPDATE desktops SET machine=?1 WHERE json_extract(machine,'$.id')=?2",
            params![data, id.0],
        )?;
        let event = Event::DomainChanged {
            change: Change::Upsert {
                entity: Box::new(Entity::Machine { value: machine }),
            },
        };
        crate::runtime_store::event(&tx, &event)?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_presence(&mut self, client: &str, hc: Option<&str>, online: bool) -> Result<()> {
        set_presence_conn(&mut self.db, client, hc, online)?;
        Ok(())
    }

    pub fn reset_presence(&mut self) -> Result<()> {
        let clients = self
            .db
            .prepare("SELECT client FROM desktops ORDER BY client")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for client in clients {
            self.set_presence(&client, None, false)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn last_activity_migration_uses_entry_position_then_manager_keys() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("lastActivityAt"))
            .context("Missing Session activity migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute_batch(
            r#"INSERT INTO runtime_entities(id,kind,value) VALUES
               ('s','session','{"id":"s","phase":"archived"}'),
               ('d','session','{"id":"d"}'),('u','session','{"id":"u"}'),
               ('p','pane','{"id":"p"}');
               INSERT INTO manager_keys(session,touched_ms) VALUES ('s',123),('d',1123),('p',500);
               INSERT INTO conversation_entries(session,entry) VALUES
               ('s','{"createdAt":"2026-04-10T10:00:00Z"}'),
               ('s','{"createdAt":"2026-04-09T12:00:00Z"}');"#,
        )?;
        migrate(&mut db, before as i64)?;
        assert_eq!(version(&db)?, VERSION);
        let activity = |id: &str| {
            db.query_row(
                "SELECT json_extract(value,'$.lastActivityAt') FROM runtime_entities WHERE id=?",
                [id],
                |row| row.get::<_, Option<String>>(0),
            )
        };
        assert_eq!(activity("s")?.as_deref(), Some("2026-04-09T12:00:00Z"));
        assert_eq!(activity("d")?.as_deref(), Some("1970-01-01T00:00:01.123Z"));
        assert_eq!(activity("u")?, None);
        assert_eq!(activity("p")?, None);
        Ok(())
    }

    #[test]
    fn maintenance_retains_recent_five_hundred_snapshots_per_widget() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut store = Store::open(directory.path())?;
        store.db.execute_batch(
            "WITH RECURSIVE points(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM points WHERE n<502)
             INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,health_status,commit_sha)
             SELECT 'a','heat',unixepoch(),'neutral',printf('%d',n) FROM points;
             INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,health_status) VALUES
             ('b','heat',unixepoch(),'neutral'),('a','line',unixepoch(),'neutral'),
             ('a','line',unixepoch('now','-181 days'),'neutral');"
        )?;
        store.maintain()?;
        let rows = store.db.prepare(
            "SELECT project_id,widget_id,count(*) FROM project_widget_snapshots GROUP BY project_id,widget_id ORDER BY 1,2"
        )?.query_map([], |r| Ok((r.get::<_,String>(0)?, r.get::<_,String>(1)?, r.get::<_,usize>(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(
            rows,
            vec![
                ("a".into(), "heat".into(), 500),
                ("a".into(), "line".into(), 1),
                ("b".into(), "heat".into(), 1)
            ]
        );
        let oldest: String = store.db.query_row("SELECT commit_sha FROM project_widget_snapshots WHERE widget_id='heat' AND project_id='a' ORDER BY id LIMIT 1", [], |r| r.get(0))?;
        assert_eq!(oldest, "3");
        Ok(())
    }

    #[test]
    fn maintenance_keeps_the_last_good_payload_for_a_failing_collector() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut store = Store::open(directory.path())?;
        store.db.execute_batch(
            "INSERT INTO project_widget_snapshots(id,project_id,widget_id,collected_at,health_status,payload)
             VALUES(1,'project','checks',unixepoch('now','-181 days'),'ok','{}');
             WITH RECURSIVE failures(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM failures WHERE n<501)
             INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,health_status,last_good_id)
             SELECT 'project','checks',unixepoch(),'error',1 FROM failures;",
        )?;
        store.maintain()?;
        let (rows, good): (u32, u32) = store.db.query_row(
            "SELECT count(*),count(payload) FROM project_widget_snapshots",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!((rows, good), (500, 1));
        Ok(())
    }

    #[test]
    fn upgrade_keeps_running_terminals_plans_and_machine_ownership() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE managed_repository_caches"))
            .expect("missing multi-machine migration");
        let dir = tempfile::tempdir()?;
        let db = Connection::open(dir.path().join("state.sqlite3"))?;
        let config = dir.path().join("config");
        let project_doc = "---\n{\"id\":\"project:test\",\"config\":{\"name\":\"Old\",\"primaryMachineId\":\"machine:source\",\"repositories\":[{\"machineId\":\"machine:source\",\"path\":\"/repo\"}],\"prepareCommand\":\"old setup\",\"cleanupCommand\":\"old cleanup\"}}\n---\nExisting rules";
        let profile_doc = r#"{"id":"cli-profile:old","config":{"name":"Old","cli":"codex","model":"m","flags":[]}}"#;
        fs::create_dir_all(config.join("projects"))?;
        fs::create_dir_all(config.join("cli-profiles"))?;
        fs::write(config.join("projects/old.md"), project_doc)?;
        fs::write(config.join("cli-profiles/old.json"), profile_doc)?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute_batch(r#"
            INSERT INTO runtime_entities(id,kind,value) VALUES
              ('s','session','{"id":"s","managerId":"manager:test","name":"Old","phase":"executing","teamId":"team:old","worktreeId":"w","managerShortId":"b","managerTerminal":{"machineId":"machine:manager","hcTerminalId":"t1"},"conversationState":{"kind":"replying"},"managerState":{"kind":"known","activity":{"kind":"working"}},"cliSessions":[{"cli":"codex","sessionId":"resume-1"}]}'),
              ('w','worktree','{"id":"w","name":"task","sessionId":"s","primaryMachineId":"machine:source","prepareTerminal":{"machineId":"machine:source","hcTerminalId":"t2"},"frozenTeam":{"team":{"id":"team:old","config":{"name":"Old","roles":[]}},"roles":[],"cliProfiles":[{"id":"cli-profile:old","config":{"name":"Old","cli":"codex","model":"m","flags":[]}}]},"addedRoles":[],"activity":{"kind":"working"},"deliveryBranches":[],"archiveProgress":{"status":"notStarted"}}'),
              ('p','pane','{"id":"p","sessionId":"s","shortId":"c","worktreeId":"w","name":"renamed","role":{"roleId":"role:rd","agent":"rd"},"machineId":"machine:source","terminal":{"machineId":"machine:source","hcTerminalId":"t3"},"state":{"kind":"known","activity":{"kind":"working"}},"handoffHistory":[],"automaticModel":true}');
            INSERT INTO runtime_entities(id,kind,value)
              SELECT 'with-worktree','session',json_set(value,'$.id','with-worktree','$.worktreeId','old-worktree',
                '$.managerShortId','d','$.managerTerminal',NULL) FROM runtime_entities WHERE id='s';
            INSERT INTO runtime_entities(id,kind,value)
              SELECT 'old-worktree','worktree',json_set(value,'$.id','old-worktree','$.sessionId','with-worktree',
                '$.primaryMachineId','machine:former-primary','$.prepareTerminal',NULL) FROM runtime_entities WHERE id='w';
            INSERT INTO ssh_machines(id,machine) VALUES
              ('machine:registered','{"id":"machine:registered","hcMachineId":"ssh-core"}'),
              ('machine:new-registration','{"id":"machine:new-registration","hcMachineId":"source"}');
            INSERT INTO session_locations(id,project,machine,directory) VALUES
              ('s','project:test','manager-core','/runs/s'),('stopped','project:test','ssh-core','/runs/stopped'),
              ('with-worktree','project:test','source','/runs/with-worktree');
            INSERT INTO preparations(id,session,plan,request_id,attempt,status_ready) VALUES
              ('w','s','{"core":"source-core","number":"abc","project_dir":"Old","integration":"main","name":"task","root":"/wt","repository":"/repo","agents":["rd"],"command":"old setup","cleanup":"old cleanup"}','request',2,1),
              ('old-worktree','with-worktree','{"core":"source"}',NULL,1,0);
            INSERT INTO worktree_resources(worktree,kind,value) VALUES
              ('w','branch','troupe/rd/abc-task'),('w','gitWorktree','/wt/rd-abc-task');
            INSERT INTO archive_debts(worktree,machine,core,action,payload) VALUES
              ('w','machine:offline','remote-core','existing','original');
            "#)?;
        db.execute_batch("INSERT INTO runtime_entities(id,kind,value)
            SELECT 'stopped','session',json_set(value,'$.id','stopped','$.phase','draft','$.managerTerminal',NULL,'$.worktreeId',NULL) FROM runtime_entities WHERE id='s';
            INSERT INTO runtime_entities(id,kind,value) SELECT 'draft','session',json_set(value,'$.id','draft') FROM runtime_entities WHERE id='stopped';
            INSERT INTO session_locations(id,project,machine,directory) VALUES('draft','project:test','source','/runs/draft')")?;
        db.pragma_update(None, "user_version", before)?;
        drop(db);
        let mut store = Store::open(dir.path())?;
        let catalog = crate::config::Catalog::read(&config).unwrap();
        store.restore_manager_locations(&catalog)?;
        let db = &store.db;
        let project = catalog.project("project:test").unwrap();
        let profile = catalog.profile("cli-profile:old").unwrap();
        assert_eq!(
            troupe_contract::config::resolve_profile_machine(
                &profile.config,
                &project.config.primary_machine_id
            )
            .0,
            "machine:source"
        );
        assert_eq!(
            project
                .config
                .commands_for_machine(&project.config.primary_machine_id),
            (Some("old setup"), Some("old cleanup"))
        );
        assert_eq!(
            fs::read_to_string(config.join("projects/old.md"))?,
            project_doc
        );
        assert_eq!(
            fs::read_to_string(config.join("cli-profiles/old.json"))?,
            profile_doc
        );
        let session: troupe_contract::domain::Session =
            crate::runtime_store::get(db, "session", "s")?;
        let worktree: troupe_contract::domain::Worktree =
            crate::runtime_store::get(db, "worktree", "w")?;
        let pane: troupe_contract::domain::Pane = crate::runtime_store::get(db, "pane", "p")?;
        assert_eq!(session.cli_sessions[0].session_id, "resume-1");
        assert_eq!(session.manager_terminal.unwrap().hc_terminal_id, "t1");
        assert_eq!(worktree.prepare_terminal.unwrap().hc_terminal_id, "t2");
        assert_eq!(pane.terminal.unwrap().hc_terminal_id, "t3");
        let backup = fs::read_dir(dir.path().join("backups"))?
            .collect::<std::io::Result<Vec<_>>>()?
            .into_iter()
            .find(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("pre-migration-")
            })
            .unwrap();
        let original = open_readonly(&backup.path())?;
        assert_eq!(version(&original)?, before as i64);
        assert_eq!(
            original.query_row("SELECT attempt FROM preparations WHERE id='w'", [], |r| r
                .get::<_, i32>(
                0
            ))?,
            2
        );
        let text = |query| -> Result<String> { Ok(db.query_row(query, [], |r| r.get(0))?) };
        assert_eq!(
            text(
                "SELECT json_extract(value,'$.managerMachineId') FROM runtime_entities WHERE id='s'"
            )?,
            "machine:manager"
        );
        assert_eq!(
            text(
                "SELECT json_extract(value,'$.managerMachineId') FROM runtime_entities WHERE id='stopped'"
            )?,
            "machine:registered"
        );
        assert_eq!(
            text(
                "SELECT json_extract(value,'$.managerMachineId') FROM runtime_entities WHERE id='with-worktree'"
            )?,
            "machine:former-primary"
        );
        assert_eq!(
            text(
                "SELECT json_extract(value,'$.managerMachineId') FROM runtime_entities WHERE id='draft'"
            )?,
            "machine:source"
        );
        assert_eq!(
            text(
                "SELECT json_extract(plan,'$.cleanup') FROM worktree_machine_plans WHERE worktree='w' AND machine='machine:source' AND prepare_executed"
            )?,
            "old cleanup"
        );
        assert_eq!(
            text(
                "SELECT directory || ' ' || branch FROM pane_machine_checkouts WHERE worktree='w' AND pane='p' AND machine='machine:source'"
            )?,
            "/wt/rd-abc-task troupe/rd/abc-task"
        );
        assert_eq!(
            text("SELECT payload FROM archive_debts WHERE worktree='w'")?,
            "original"
        );
        db.execute("INSERT INTO worktree_machine_plans(worktree,machine,session,repository_source,plan) VALUES('w','machine:worker','s','managed','{}')", [])?;
        db.execute("UPDATE preparations SET attempt=3 WHERE id='w'", [])?;
        assert_eq!(
            db.query_row(
                "SELECT attempt FROM worktree_machine_plans WHERE machine='machine:worker'",
                [],
                |r| r.get::<_, i32>(0)
            )?,
            1
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM preparations WHERE id='w'", [], |r| {
                r.get::<_, i32>(0)
            })?,
            1
        );
        let mut upserts = Vec::new();
        let mut query = db.prepare("SELECT event FROM events ORDER BY sequence")?;
        for raw in query.query_map([], |row| row.get::<_, String>(0))? {
            let Event::DomainChanged {
                change: Change::Upsert { entity },
            } = serde_json::from_str::<Event>(&raw?)?
            else {
                panic!("expected a domain upsert");
            };
            let troupe_contract::domain::Entity::Session { value } = *entity else {
                panic!("expected a Session");
            };
            upserts.push((value.id.0, value.manager_machine_id.unwrap().0));
        }
        upserts.sort();
        assert_eq!(
            upserts,
            [
                ("draft".into(), "machine:source".into()),
                ("s".into(), "machine:manager".into()),
                ("stopped".into(), "machine:registered".into()),
                ("with-worktree".into(), "machine:former-primary".into())
            ]
        );
        db.execute("UPDATE runtime_entities SET value=json_set(value,'$.managerMachineId','machine:second') WHERE id='s'", [])?;
        assert_eq!(
            text(
                "SELECT group_concat(machine, ',' ORDER BY position) FROM session_machine_history WHERE session='s'"
            )?,
            "machine:manager,machine:second"
        );
        Ok(())
    }

    #[test]
    fn upgrade_preserves_orphaned_plans_without_indexing_incomplete_checkouts() -> Result<()> {
        let db = upgrade_machine_resources(
            r#"
            INSERT INTO runtime_entities(id,kind,value) VALUES
              ('rd','pane','{"id":"rd","sessionId":"s","shortId":"c","worktreeId":"orphan","name":"rd","role":{"roleId":"role:rd","agent":"rd"},"machineId":"machine:here","state":{"kind":"known","activity":{"kind":"working"}},"handoffHistory":[],"automaticModel":true}'),
              ('no-repo','worktree','{"id":"no-repo","name":"task","sessionId":"s2","primaryMachineId":"machine:here","frozenTeam":{"team":{"id":"team:old","config":{"name":"Old","roles":[]}},"roles":[],"cliProfiles":[]},"addedRoles":[],"activity":{"kind":"working"},"deliveryBranches":[],"archiveProgress":{"status":"notStarted"}}');
            INSERT INTO runtime_entities(id,kind,value)
              SELECT 'rd2','pane',json_set(value,'$.id','rd2','$.worktreeId','no-repo','$.sessionId','s2') FROM runtime_entities WHERE id='rd';
            INSERT INTO preparations(id,session,plan) VALUES
              ('orphan','s','{"number":"abc","name":"task","root":"/wt","repository":"/repo","agents":["rd"]}');
            INSERT INTO preparations(id,session,plan)
              SELECT 'no-repo','s2',json_remove(plan,'$.repository') FROM preparations WHERE id='orphan';
            INSERT INTO worktree_resources(worktree,kind,value) VALUES
              ('orphan','gitWorktree','/wt/rd-abc-task'),('no-repo','gitWorktree','/wt/rd-abc-task'),
              ('no-repo','reviewWorktree','{"pane":"rd2","path":"/wt/review"}'),('no-repo','gitWorktree','/wt/review'),
              ('no-repo','remoteGitWorktree','{"repository":"/repo","path":"/wt/review"}'),
              ('no-repo','remoteGitWorktree','{"machine":"machine:remote","path":"/wt/review"}'),
              ('no-repo','remoteGitWorktree','{"machine":"machine:remote","repository":"/repo"}');
        "#,
        )?;
        let count = |sql| db.query_row(sql, [], |row| row.get::<_, u32>(0));
        assert_eq!(count("SELECT count(*) FROM preparations")?, 2);
        assert_eq!(
            count(
                "SELECT count(*) FROM worktree_machine_plans WHERE worktree='orphan' AND machine IS NULL AND is_primary=1"
            )?,
            1
        );
        assert_eq!(count("SELECT count(*) FROM worktree_resources")?, 7);
        assert_eq!(count("SELECT count(*) FROM recorded_pane_checkouts")?, 0);
        assert_eq!(count("SELECT count(*) FROM pane_machine_checkouts")?, 0);
        Ok(())
    }

    #[test]
    fn upgrade_does_not_schedule_existing_terminals_for_takeover() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE offline_takeovers"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO terminal_stops(owner,terminal) VALUES('pane:old','worker/old')",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM offline_takeovers", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        assert_eq!(
            db.query_row(
                "SELECT terminal FROM terminal_stops WHERE owner='pane:old'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "worker/old"
        );
        Ok(())
    }

    #[test]
    fn upgrade_recovers_review_checkouts_moved_to_a_different_root() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE managed_repository_caches"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute_batch(r#"
            INSERT INTO worktree_resources(worktree,kind,value) VALUES
              ('w','reviewWorktree','{"pane":"reviewer","path":"/old/root/review[1]"}'),
              ('w','remoteGitWorktree','{"machine":"machine:remote","repository":"/repo","path":"/new/place/review[1]"}'),
              ('w','reviewWorktree','{"pane":"first","path":"/old/a/review"}'),
              ('w','reviewWorktree','{"pane":"second","path":"/old/b/review"}'),
              ('w','remoteGitWorktree','{"machine":"machine:remote","repository":"/repo","path":"/new/place/review"}');
        "#)?;
        migrate(&mut db, before as i64)?;
        let rows = db
            .prepare(
                "SELECT worktree,pane,machine,repository,directory FROM pane_machine_checkouts",
            )?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(
            rows,
            vec![(
                "w".into(),
                "reviewer".into(),
                "machine:remote".into(),
                "/repo".into(),
                "/new/place/review[1]".into()
            )]
        );
        Ok(())
    }

    #[test]
    fn upgrade_recovers_review_moves_after_another_review_was_prepared() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE managed_repository_caches"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute_batch(r#"
            INSERT INTO preparations(id,session,plan) VALUES('w','s','{"number":"abc"}');
            INSERT INTO runtime_entities(id,kind,value) VALUES
              ('p1','pane','{"name":"reviewer","worktreeId":"w"}'),
              ('p2','pane','{"name":"second","worktreeId":"w"}'),
              ('p3','pane','{"name":"reviewer","worktreeId":"w"}');
            INSERT INTO manager_dispatches(pane,request,status,review) VALUES
              ('p1','r1','sent','{"number":7}'),('p1','r2','sent','{"number":9}'),
              ('p2','r3','sent','{"number":7}'),('p3','r4','sent','{"number":9}');
            INSERT INTO worktree_resources(worktree,kind,value) VALUES
              ('w','reviewWorktree','{"pane":"p1","path":"/old/reviewer-abc-pr7-r1"}'),
              ('w','reviewWorktree','{"pane":"p2","path":"/old/second-abc-pr7-r3"}'),
              ('w','remoteGitWorktree','{"machine":"machine:target","repository":"/repo","path":"/new/reviewer-abc-pr7-move"}'),
              ('w','remoteGitWorktree','{"machine":"machine:target","repository":"/repo","path":"/new/reviewer-abc-pr8-move"}'),
              ('w','remoteGitWorktree','{"machine":"machine:target","repository":"/repo","path":"/new/reviewer-abc-pr9-move"}');
        "#)?;
        migrate(&mut db, before as i64)?;
        let rows = db
            .prepare("SELECT pane,machine,repository,directory FROM pane_machine_checkouts")?
            .query_map([], |row| {
                Ok([
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                ])
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(
            rows,
            [[
                "p1",
                "machine:target",
                "/repo",
                "/new/reviewer-abc-pr7-move"
            ]]
        );
        Ok(())
    }

    #[test]
    fn control_identity_survives_restart_and_preserves_old_locations_and_routes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE control_identity"))
            .unwrap();
        {
            let db = Connection::open(dir.path().join("state.sqlite3"))?;
            for sql in &MIGRATIONS[..before] {
                db.execute_batch(sql)?;
            }
            db.pragma_update(None, "user_version", before)?;
            db.execute_batch("INSERT INTO doc_owners(kind,owner,short,generation) VALUES('session','session:old','b',6);
                INSERT INTO doc_routes(short,machine,token) VALUES('b','','legacy-token');
                INSERT INTO doc_routes(short,machine,retired_through) VALUES('b','previous-worker',5);
                INSERT INTO session_locations(id,project,machine,directory) VALUES('session:old','p','local','/runs/old');")?;
        }
        let mut store = Store::open(dir.path())?;
        let id = store.control_id()?;
        assert_eq!(id.len(), 16);
        assert!(id.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let legacy: (String, String) = store.db.query_row(
            "SELECT token,control_id FROM doc_routes WHERE short='b' AND machine=''",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(legacy, ("legacy-token".into(), String::new()));
        let tx = store.db.transaction()?;
        let env = trp::channels::launch(&tx, &troupe_contract::ids::ShortId("b".into()), None)?;
        assert!(env[1].1.starts_with("0000000000000007."));
        assert_eq!(env[2].1, id);
        tx.commit()?;
        drop(store);
        let store = Store::open(dir.path())?;
        assert_eq!(store.control_id()?, id);
        let routes = store
            .db
            .prepare("SELECT machine,token,control_id FROM doc_routes WHERE short='b'")?
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(routes, vec![(String::new(), env[1].1.clone(), id.clone())]);
        let location: (String, String) = store.db.query_row(
            "SELECT control_id,directory FROM session_locations WHERE id='session:old'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(location, (String::new(), "/runs/old".into()));
        assert_ne!(Store::open(tempfile::tempdir()?.path())?.control_id()?, id);
        Ok(())
    }

    #[test]
    fn upgrade_defaults_previous_widget_outputs_to_complete() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("project_widget_snapshots ADD COLUMN truncated"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute_batch("INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,payload,health_status)
                          VALUES('p','checks',42,'{}','ok')")?;
        migrate(&mut db, before as i64)?;
        assert!(!db.query_row(
            "SELECT truncated FROM project_widget_snapshots WHERE widget_id='checks'",
            [],
            |row| row.get::<_, bool>(0)
        )?);
        Ok(())
    }

    #[test]
    fn upgrade_keeps_legacy_collector_history_in_its_original_generation() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN widget_generation"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute_batch("INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,payload,health_status,truncated)
                          VALUES('p','checks',42,'{}','ok',1)")?;
        migrate(&mut db, before as i64)?;
        let (truncated,generation): (bool,u64) = db.query_row(
            "SELECT truncated,widget_generation FROM project_widget_snapshots WHERE widget_id='checks'",
            [], |row| Ok((row.get(0)?,row.get(1)?)))?;
        assert_eq!((truncated, generation), (true, 0));
        Ok(())
    }

    #[test]
    fn upgrade_does_not_send_new_receipts_for_existing_approvals() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN receipt_pending"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO project_collector_approvals(project_id,widget_id,spec_sha256,status,command_preview,session_id)
             VALUES('p','checks','sha','Approved','cmd','session:old')", []
        )?;
        migrate(&mut db, before as i64)?;
        let row: (String, String, bool) = db.query_row(
            "SELECT status,session_id,receipt_pending FROM project_collector_approvals",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(row, ("Approved".into(), "session:old".into(), false));
        Ok(())
    }

    #[test]
    fn upgrade_keeps_the_only_original_recipient_of_a_pending_receipt() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN related_session_ids"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO project_collector_approvals(project_id,widget_id,spec_sha256,status,command_preview,session_id,receipt_pending)
             VALUES('p','checks','sha','Approved','cmd','session:old',1)", []
        )?;
        migrate(&mut db, before as i64)?;
        let row: (String, String, bool) = db.query_row(
            "SELECT session_id,related_session_ids,receipt_pending FROM project_collector_approvals",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(row, ("session:old".into(), "[]".into(), true));
        Ok(())
    }

    #[test]
    fn upgrade_preserves_widget_history_without_guessing_its_source() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN source_key"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,payload,health_status)
             VALUES('p','builtin:change-locality',42,'{}','neutral')", []
        )?;
        migrate(&mut db, before as i64)?;
        let row = db.query_row(
            "SELECT collected_at,payload,source_key FROM project_widget_snapshots",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )?;
        assert_eq!(row, (42, "{}".into(), None));
        Ok(())
    }

    #[test]
    fn upgrade_keeps_existing_projects_open_and_preserves_hosting() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE project_closed"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO project_hosting(project,url,access) VALUES('project:old','url','ready')",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        assert_eq!(
            db.query_row(
                "SELECT access,closed_at FROM project_hosting LEFT JOIN project_closed ON project=project_id",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
            )?,
            ("ready".into(), None)
        );
        db.execute(
            "INSERT INTO project_closed(project_id,closed_at) VALUES('project:old',unixepoch())",
            [],
        )?;
        Ok(())
    }

    #[test]
    fn upgrade_removes_only_codex_children_and_restores_the_main_cursor() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE INDEX codex_session_rollouts"))
            .context("Missing Codex rollout migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        let id = "01a230bf-447f-7682-abef-094bae33617e";
        let main = format!("/remote/rollout-2026-12-01T08-36-11-{id}.jsonl");
        let child =
            "/remote/rollout-2026-12-01T08-37-53-01a230c0-d656-7971-be01-1903f267ca5f.jsonl";
        let unrelated = "/remote/backup-01a230c0-d656-7971-be01-1903f267ca5f.jsonl";
        db.execute(
            "INSERT INTO manager_clis(session,cli,transcript_path) VALUES('s','codex',?)",
            [child],
        )?;
        for (session, cli, path) in [
            ("s", "codex", main.as_str()),
            ("s", "codex", child),
            ("s", "codex", "unknown.jsonl"),
            ("s", "codex", unrelated),
            ("s", "claude", "claude.jsonl"),
            ("other", "codex", child),
        ] {
            db.execute("INSERT INTO transcript_cursors(session,cli,cli_session_id,path,offset) VALUES(?,?,?,?,42)",
                rusqlite::params![session, cli, id, path])?;
        }
        migrate(&mut db, before as i64)?;
        assert_eq!(version(&db)?, VERSION);
        assert_eq!(
            db.query_row(
                "SELECT transcript_path FROM manager_clis WHERE session='s'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            main
        );
        let paths = db
            .prepare("SELECT path FROM transcript_cursors WHERE offset=42 ORDER BY rowid")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(
            paths,
            [
                main.as_str(),
                "unknown.jsonl",
                unrelated,
                "claude.jsonl",
                child
            ]
        );
        Ok(())
    }

    #[test]
    fn upgrade_keeps_pending_dispatches_and_isolates_deferred_hooks_by_launch() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE pending_codex_hooks"))
            .context("Missing deferred hook migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute_batch(
            "INSERT INTO doc_routes(short,machine,token) VALUES('m','','first');
             INSERT INTO manager_clis(session,cli,transcript_path) VALUES('m','codex','main');
             INSERT INTO transcript_cursors(session,path,cli,cli_session_id) VALUES('m','main','codex','thread');
             INSERT INTO transcript_tools(session,tool,turn,command,kind,step,target)
               VALUES('m','call','t','','subagent','spawn','/root/feedback'),
                     ('m','/root/legacy','t','','subagent','old-spawn',NULL);
             INSERT INTO manager_subagents(session,cli_session) VALUES('s','child'),('s','guess');
             INSERT INTO transcript_tools(session,tool,turn,command,kind,step)
               VALUES('s','child','t','','subagent','dispatch');",
        )?;
        migrate(&mut db, before as i64)?;
        assert_eq!(version(&db)?, VERSION);
        assert_eq!(
            db.query_row(
                "SELECT codex_owner FROM transcript_tools WHERE tool='call'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "thread"
        );
        assert_eq!(
            db.query_row(
                "SELECT codex_owner FROM transcript_tools WHERE tool='/root/legacy' AND target IS NULL",
                [],
                |r| r.get::<_, Option<String>>(0),
            )?.as_deref(),
            Some("thread"),
            "Legacy spawn_agent rows stored the agent path in tool"
        );
        let confirmed: String = db.query_row(
            "SELECT cli_session FROM manager_subagents WHERE confirmed=1",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(confirmed, "child");
        assert!(db.query_row(
            "SELECT background FROM transcript_tools WHERE tool='child'",
            [],
            |r| r.get::<_, bool>(0)
        )?);
        db.execute_batch(
            "INSERT INTO pending_codex_hooks(short,token,seq,path,data) VALUES('m','first',7,'rollout','{}');
             UPDATE doc_routes SET hook_seq=8 WHERE short='m';",
        )?;
        assert_eq!(
            db.query_row("SELECT seq FROM pending_codex_hooks", [], |r| r
                .get::<_, i64>(0))?,
            7
        );
        db.execute("UPDATE doc_routes SET token='next' WHERE short='m'", [])?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM pending_codex_hooks", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        Ok(())
    }

    #[test]
    fn upgrade_checks_legacy_codex_headers_without_losing_saved_positions() -> Result<()> {
        use crate::control::manager_transcript::{Transcript, cursor};
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN codex_verified"))
            .context("Missing Codex cursor ownership migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        let t = Transcript {
            session: "s".into(),
            path: "rollout-01a230bf-447f-7682-abef-094bae33617e.jsonl".into(),
            cli: troupe_contract::config::Cli::Codex,
        };
        db.execute("INSERT INTO transcript_cursors(session,path,cli,offset,skipping) VALUES('s',?,'codex',42,1)", [&t.path])?;
        db.execute(
            "INSERT INTO transcript_tools(session,tool,turn,command,kind,subagent_started_ms,subagent_duration_ms)
             VALUES('s','spawn','first','','subagent',1000,3000)",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        assert_eq!(version(&db)?, VERSION);
        let probe = cursor(&db, &t)?;
        assert_eq!(probe.offset, 0);
        assert!(!probe.skipping);
        assert_eq!(
            db.query_row(
                "SELECT offset,skipping FROM transcript_cursors WHERE path=?",
                [&t.path],
                |row| Ok((row.get::<_, u64>(0)?, row.get::<_, bool>(1)?))
            )?,
            (42, true)
        );
        assert_eq!(
            db.query_row(
                "SELECT subagent_completed_ms FROM transcript_tools WHERE tool='spawn'",
                [],
                |row| row.get::<_, Option<i64>>(0)
            )?,
            Some(4000)
        );
        Ok(())
    }

    #[test]
    fn upgrade_adds_inactive_rewind_marker_to_existing_managers() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ALTER TABLE manager_clis ADD COLUMN rewind_resume_id"))
            .context("Missing rewind resume marker migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO manager_clis(session,cli) VALUES('s','claude')",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        assert!(db.query_row(
            "SELECT rewind_resume_id IS NULL FROM manager_clis WHERE session='s'",
            [],
            |row| row.get::<_, bool>(0),
        )?);
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?,
            VERSION
        );
        Ok(())
    }

    #[test]
    fn upgrade_adds_conversation_rewind_points_without_guessing_old_coordinates() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE conversation_rewind_points"))
            .context("Missing conversation rewind migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO conversation_entries(session,entry) VALUES('s','old')",
            [],
        )?;
        db.execute(
            "INSERT INTO transcript_cursors(session,path,offset) VALUES('s','file',42)",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
            VERSION
        );
        assert_eq!(db.query_row("SELECT entry,offset,cli_session_id FROM conversation_entries JOIN transcript_cursors USING(session)", [],
            |r| Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,Option<String>>(2)?)))?, ("old".into(),42,None));
        assert_eq!(
            db.query_row("SELECT count(*) FROM conversation_rewind_points", [], |r| r
                .get::<_, usize>(0))?,
            0
        );
        db.execute(
            "INSERT INTO conversation_rewind_points(session,entry_id,cli) VALUES('s','e','agy')",
            [],
        )?;
        assert_eq!(db.execute("INSERT OR IGNORE INTO conversation_rewind_points(session,entry_id,cli) VALUES('s','e','codex')", [])?,0);
        Ok(())
    }

    #[test]
    fn upgrade_adds_project_board_tables_and_preserves_queued_messages() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE project_widget_snapshots"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute("INSERT INTO conversation_queue(id,session,position,message) VALUES('old','session:s',1,'queued')", [])?;
        migrate(&mut db, before as i64)?;
        db.execute_batch(
            "INSERT INTO project_widget_snapshots(project_id,widget_id,collected_at,health_status) VALUES('a','kpi',1,'neutral');
             INSERT INTO project_pr_cache(project_id,hosting_key,pr_number,metadata) VALUES('a','host',1,'{}');
             INSERT INTO project_collector_approvals(project_id,widget_id,spec_sha256,status,command_preview) VALUES('a','kpi','sha','PendingApproval','cmd');
             INSERT INTO project_board_undo(project_id,revision,snapshot) VALUES('a',0,'{}'),('b',0,'{}');"
        )?;
        assert_eq!(
            db.query_row(
                "SELECT message FROM conversation_queue WHERE id='old'",
                [],
                |row| row.get::<_, String>(0)
            )?,
            "queued"
        );
        Ok(())
    }

    #[test]
    fn upgrade_adds_held_manager_launch_prompts_and_keeps_permission_cards() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE manager_launch_prompts"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO manager_permission_cards(session,terminal,osc) VALUES('session:s','t1',0)",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        db.execute(
            "INSERT INTO manager_launch_prompts(session,kind,text,options) VALUES('session:s','\"permission\"','Bash','[]')",
            [],
        )?;
        let held = db.query_row(
            "SELECT position,kind,answered FROM manager_launch_prompts WHERE session='session:s'",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )?;
        assert_eq!(held, (1, "\"permission\"".into(), false));
        let card = db.query_row(
            "SELECT terminal,osc,launch FROM manager_permission_cards WHERE session='session:s'",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            },
        )?;
        assert_eq!(card, ("t1".into(), false, false));
        db.execute(
            "INSERT INTO manager_launch_fallbacks(session,reason) VALUES('session:s','broken')",
            [],
        )?;
        Ok(())
    }

    #[test]
    fn agy_confirmations_belong_to_one_launch() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN agy_manual_model"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,observed_model) VALUES('review',1,'neon')",
            [],
        )?;
        db.execute("INSERT INTO pane_model_switches(pane,machine,cli,terminal,model,target,level,hook_after) VALUES('review','local','agy','t1','carbon','l1',1,42)",[])?;
        migrate(&mut db, before as i64)?;
        let switched: String = db.query_row(
            "SELECT agy_switch_model FROM pane_launches WHERE pane='review'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(switched, "carbon");
        db.execute(
            "UPDATE pane_launches SET agy_manual_model='carbon',agy_switch_model='neon',agy_switch_echoes=1",
            [],
        )?;
        db.execute(
            "UPDATE pane_launches SET launch_generation=launch_generation+1",
            [],
        )?;
        let cleared:bool=db.query_row(
            "SELECT observed_model='neon' AND agy_manual_model IS NULL AND agy_switch_model IS NULL AND agy_switch_echoes IS NULL FROM pane_launches WHERE pane='review'",
            [], |row| row.get(0),
        )?;
        assert!(cleared);
        Ok(())
    }

    #[test]
    fn agy_manual_selection_survives_manual_resume_but_clears_on_relaunch_and_automatic()
    -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN agy_manual_model"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO runtime_entities(id,kind,value) VALUES('review','pane','{\"automaticModel\":false}')",
            [],
        )?;
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,observed_model) VALUES('review',1,'gemini-4-neon-high')",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        db.execute(
            "UPDATE pane_launches SET agy_manual_model='gemini-pro-orchestrator',agy_switch_model='gemini-pro-orchestrator-neon',agy_switch_echoes=1 WHERE pane='review'",
            [],
        )?;
        db.execute(
            "UPDATE pane_launches SET resume=1,launch_generation=launch_generation+1 WHERE pane='review'",
            [],
        )?;
        let after_manual_resume: (Option<String>, Option<String>, Option<i64>, Option<String>) = db
            .query_row(
                "SELECT agy_manual_model,agy_switch_model,agy_switch_echoes,observed_model FROM pane_launches WHERE pane='review'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
        assert_eq!(
            after_manual_resume,
            (
                Some("gemini-pro-orchestrator".into()),
                None,
                None,
                Some("gemini-4-neon-high".into()),
            )
        );
        db.execute(
            "UPDATE pane_launches SET agy_switch_model='gemini-pro-orchestrator-neon',agy_switch_echoes=2 WHERE pane='review'",
            [],
        )?;
        db.execute(
            "UPDATE pane_launches SET resume=0,launch_generation=launch_generation+1 WHERE pane='review'",
            [],
        )?;
        let after_relaunch: (Option<String>, Option<String>, Option<i64>) = db.query_row(
            "SELECT agy_manual_model,agy_switch_model,agy_switch_echoes FROM pane_launches WHERE pane='review'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(after_relaunch, (None, None, None));
        db.execute(
            "UPDATE runtime_entities SET value='{\"automaticModel\":true}' WHERE id='review' AND kind='pane'",
            [],
        )?;
        db.execute(
            "UPDATE pane_launches SET agy_manual_model='gemini-pro-orchestrator',agy_switch_model='gemini-pro-orchestrator-neon',agy_switch_echoes=1 WHERE pane='review'",
            [],
        )?;
        db.execute(
            "UPDATE pane_launches SET resume=1,launch_generation=launch_generation+1 WHERE pane='review'",
            [],
        )?;
        let after_auto_resume: (Option<String>, Option<String>, Option<i64>) = db.query_row(
            "SELECT agy_manual_model,agy_switch_model,agy_switch_echoes FROM pane_launches WHERE pane='review'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(after_auto_resume, (None, None, None));
        Ok(())
    }

    #[test]
    fn launch_clock_survives_an_upgrade_and_restarts_only_for_a_new_generation() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN launch_began_ms"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,started_ms) VALUES('rd',1,123)",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        let start = || {
            db.query_row(
                "SELECT launch_began_ms FROM pane_launches WHERE pane='rd'",
                [],
                |r| r.get::<_, i64>(0),
            )
        };
        db.execute(
            "UPDATE pane_launches SET attempt=2,started_ms=456 WHERE pane='rd'",
            [],
        )?;
        assert_eq!(start()?, 123);
        db.execute(
            "UPDATE pane_launches SET launch_generation=1 WHERE pane='rd'",
            [],
        )?;
        assert_eq!(start()?, 0);
        Ok(())
    }

    #[test]
    fn existing_checkouts_are_not_treated_as_restored_after_upgrade() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE writer_handoffs"))
            .context("missing writer Handoff migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch)
            VALUES('wt:1','pane:rd','machine:one','/repo','/wt/rd','troupe/rd/task')",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        let (branch, restored): (String, bool) = db.query_row(
            "SELECT branch,restored FROM pane_machine_checkouts WHERE pane='pane:rd'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(branch, "troupe/rd/task");
        assert!(!restored);
        Ok(())
    }

    #[test]
    fn profile_switch_upgrade_preserves_manager_switches_without_source_pins() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ALTER TABLE handoffs ADD COLUMN source_manual_profile"))
            .context("missing Manager switch source migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute_batch("INSERT INTO handoffs(owner,path,number,to_profile,to_index,state) VALUES('manager:1','handoff.md',1,'second',1,'asking');
            INSERT INTO manager_model_switches(session,machine,cli,terminal,model,target) VALUES('manager:2','local','codex','t1','model','third');")?;
        migrate(&mut db, before as i64)?;
        let rows: i64 = db.query_row("SELECT count(*) FROM (
            SELECT owner FROM handoffs WHERE state='asking' AND to_profile='second' AND source_manual_profile IS NULL
            UNION ALL SELECT session FROM manager_model_switches WHERE target='third' AND source_manual_profile IS NULL
        )",[], |r| r.get(0))?;
        assert_eq!(rows, 2);
        Ok(())
    }

    #[test]
    fn upgrade_keeps_legacy_launches_without_a_manual_profile_override() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN moved_profile"))
            .context("missing Pane placement migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,profile_index) VALUES('rd',1,2)",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        let row: (i64, Option<String>) = db.query_row(
            "SELECT profile_index,moved_profile FROM pane_launches WHERE pane='rd'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(row, (2, None));
        Ok(())
    }

    #[test]
    fn standby_boot_turn_migration_defaults_existing_launches_to_null_and_resets_on_new_generation()
    -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN standby_boot_turn"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,started_ms) VALUES('rd',1,123)",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        let standby = |pane: &str| {
            db.query_row(
                "SELECT standby_boot_turn FROM pane_launches WHERE pane=?",
                [pane],
                |r| r.get::<_, Option<i64>>(0),
            )
        };
        assert_eq!(standby("rd")?, None);
        db.execute(
            "UPDATE pane_launches SET standby_boot_turn=0,attempt=2 WHERE pane='rd'",
            [],
        )?;
        assert_eq!(standby("rd")?, Some(0));
        db.execute(
            "UPDATE pane_launches SET launch_generation=launch_generation+1 WHERE pane='rd'",
            [],
        )?;
        assert_eq!(standby("rd")?, None);
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,standby_boot_turn) VALUES('expert',1,0)",
            [],
        )?;
        assert_eq!(standby("expert")?, Some(0));
        Ok(())
    }

    #[test]
    fn existing_launch_keeps_its_delivery_on_upgrade() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN launch_error"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,delivery) VALUES('pane:rd',2,'failed')",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        let row = db.query_row(
            "SELECT delivery,launch_error FROM pane_launches WHERE pane='pane:rd'",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
        )?;
        assert_eq!(row, ("failed".into(), None));
        Ok(())
    }

    #[test]
    fn upgrading_only_restores_signals_from_an_identifiable_launch() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| *sql == PANE_HOOK_SOURCES)
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute_batch(
            r#"INSERT INTO runtime_entities(id,kind,value) VALUES
               ('p','pane','{"machineId":"machine:a"}'),('moving','pane','{"machineId":"machine:b"}');
               INSERT INTO pane_launches(pane,attempt,started_ms,profile_index,launch_generation)
               VALUES('p',1,100,2,3),('moving',0,0,1,4);
               INSERT INTO doc_owners(kind,owner,short,generation) VALUES('pane','p','c',5);
               INSERT INTO doc_reports(short,seq,kind,data) VALUES('c',2,'hook','{"hook_event_name":"Stop"}');
               INSERT INTO pane_signals(pane,seq,body) VALUES
               ('p',1,'{"hook_event_name":"Stop"}'),('p',2,'{"hook_event_name":"Stop"}');"#,
        )?;
        migrate(&mut db, before as i64)?;
        let source: (String, usize, i64) = db.query_row(
            "SELECT hook_machine,hook_profile,hook_generation FROM pane_launches WHERE pane='p'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(source, ("machine:a".into(), 2, 3));
        let pending: (i64, i64) = db.query_row(
            "SELECT seq,doc_generation FROM pane_signals WHERE doc_generation IS NOT NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(pending, (2, 5));
        let moving: Option<String> = db.query_row(
            "SELECT hook_machine FROM pane_launches WHERE pane='moving'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(moving, None);
        Ok(())
    }

    #[test]
    fn upgrading_an_unclassified_stop_does_not_blame_the_cli() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN cli_failed_twice"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute("INSERT INTO failed_launch_stops(pane,generation,machine,started_ms) VALUES('pane:r',1,'machine:m',123)", [])?;
        migrate(&mut db, before as i64)?;
        let confirmed: bool = db.query_row(
            "SELECT cli_failed_twice FROM failed_launch_stops WHERE pane='pane:r' AND generation=1",
            [],
            |r| r.get(0),
        )?;
        assert!(!confirmed);
        Ok(())
    }

    #[test]
    fn upgrade_restores_the_stop_job_for_an_interrupted_launch_failure() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE failed_launch_stops"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO runtime_entities(id,kind,value) VALUES('p','pane',?),('prep','pane',?)",
            [
                json!({"machineId":"machine:rd","state":{"kind":"known","activity":{"kind":"idle"}}}).to_string(),
                json!({"machineId":"machine:rd","state":{"kind":"known","activity":{"kind":"idle"}}}).to_string(),
            ],
        )?;
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,started_ms,delivery,launch_error,launch_generation)
             VALUES('p',2,1000,'stopping','first input failed',3),
                   ('prep',1,0,'stopping','prepare failed',1),
                   ('done',1,1000,'complete',NULL,0)",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        let mut stmt = db.prepare(
            "SELECT json_array(pane,generation,machine,started_ms>0) FROM failed_launch_stops ORDER BY pane",
        )?;
        let jobs: Vec<Value> = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .map(|row| Ok(serde_json::from_str(&row?)?))
            .collect::<Result<_>>()?;
        assert_eq!(
            jobs,
            vec![
                json!(["p", 3, "machine:rd", 1]),
                json!(["prep", 1, null, 1])
            ]
        );
        let count: u32 =
            db.query_row("SELECT count(*) FROM failed_launch_stops", [], |r| r.get(0))?;
        assert_eq!(count, 2);
        let error: String = db.query_row(
            "SELECT launch_error FROM pane_launches WHERE pane='p'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(error, "first input failed");
        let (saved, published): (String,String) = db.query_row(
            "SELECT p.value,json_extract(e.event,'$.change.entity.value') FROM runtime_entities p JOIN events e
            ON json_extract(e.event,'$.change.entity.resource')='pane' WHERE p.id='p' AND json_extract(e.event,'$.kind')='domainChanged'",
            [], |r| Ok((r.get(0)?,r.get(1)?)))?;
        let saved: Value = serde_json::from_str(&saved)?;
        assert_eq!(serde_json::from_str::<Value>(&published)?, saved);
        assert_eq!(
            saved["state"]["activity"],
            json!({"kind":"blocked","reason":"error","message":"Stopping terminal after failed Role launch","actions":[],"quotaExhausted":null})
        );
        Ok(())
    }

    #[test]
    fn existing_cleanup_debts_are_due_immediately_after_upgrade() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN retry_delay"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO archive_debts VALUES('wt','machine','core','To do','payload')",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        let row = db.query_row(
            "SELECT payload,retry_delay,next_retry,reason FROM archive_debts",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            },
        )?;
        assert_eq!(row, ("payload".to_owned(), 0, 0, None));
        Ok(())
    }

    #[test]
    fn archive_time_migration_fills_only_missing_dates_from_frozen_boards() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| {
                sql.contains("$.boardSummary.archivedAt") && sql.contains("$.archivedAt")
            })
            .context("missing archive time migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        let rows = [
            (
                "frozen",
                r#"{"boardSummary":{"archivedAt":"2026-12-17T07:47:00Z"}}"#,
            ),
            (
                "existing",
                r#"{"archivedAt":"2025-01-01","boardSummary":{"archivedAt":"2026-01-01"}}"#,
            ),
            ("legacy", "{}"),
            ("empty", r#"{"boardSummary":{"archivedAt":""}}"#),
            ("number", r#"{"boardSummary":{"archivedAt":42}}"#),
            ("invalid", "{"),
        ];
        for (id, record) in rows {
            db.execute(
                "INSERT INTO archive_records(session,record) VALUES(?,?)",
                [id, record],
            )?;
        }
        migrate(&mut db, before as i64)?;
        for (id, original) in rows {
            let stored: String = db.query_row(
                "SELECT record FROM archive_records WHERE session=?",
                [id],
                |r| r.get(0),
            )?;
            if id == "frozen" {
                let value: serde_json::Value = serde_json::from_str(&stored)?;
                assert_eq!(value["archivedAt"], "2026-12-17T07:47:00Z");
                assert_eq!(value["boardSummary"]["archivedAt"], value["archivedAt"]);
            } else {
                assert_eq!(stored, original, "{id}");
            }
        }
        Ok(())
    }

    #[test]
    fn existing_archives_gain_no_cleanup_debt_on_upgrade() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE archive_debts"))
            .unwrap();
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        db.execute("INSERT INTO archive_records VALUES('session:old','{}')", [])?;
        migrate(&mut db, before as i64)?;
        assert_eq!(
            db.query_row("SELECT count(*) FROM archive_debts", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        assert_eq!(
            db.query_row(
                "SELECT record FROM archive_records WHERE session='session:old'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "{}"
        );
        Ok(())
    }

    #[test]
    fn added_roles_migration_gives_stored_worktrees_and_events_an_empty_list() -> Result<()> {
        let added = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("'$.addedRoles'"))
            .context("addedRoles migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..added] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", added)?;
        let worktree = json!({"id":"wt:old","sessionId":"session:old"});
        db.execute(
            "INSERT INTO runtime_entities VALUES('wt:old','worktree',?)",
            [worktree.to_string()],
        )?;
        let change = json!({"kind":"domainChanged","change":{"operation":"upsert","entity":{"resource":"worktree","value":worktree}}});
        db.execute(
            "INSERT INTO events(event,created) VALUES(?,0)",
            [change.to_string()],
        )?;
        migrate(&mut db, added as i64)?;
        assert_eq!(version(&db)?, VERSION);
        let stored: String = db.query_row(
            "SELECT value FROM runtime_entities WHERE id='wt:old'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(
            serde_json::from_str::<Value>(&stored)?["addedRoles"],
            json!([])
        );
        let event: String = db.query_row("SELECT event FROM events", [], |r| r.get(0))?;
        assert_eq!(
            serde_json::from_str::<Value>(&event)?["change"]["entity"]["value"]["addedRoles"],
            json!([])
        );
        let tables: i64 = db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='pane_requests'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(tables, 1);
        Ok(())
    }
    #[test]
    fn fallback_migration_keeps_pane_requests_and_added_roles() -> Result<()> {
        let fallback = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN profile_index"))
            .context("fallback migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..fallback] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", fallback)?;
        db.execute(
            "INSERT INTO pane_launches(pane,attempt) VALUES('pane:rd',1)",
            [],
        )?;
        db.execute(
            "INSERT INTO pane_requests VALUES('before-upgrade','pane:rd')",
            [],
        )?;
        let worktree = json!({"id":"wt:old","addedRoles":[{"role":{"id":"role:qa"}}]});
        db.execute(
            "INSERT INTO runtime_entities VALUES('wt:old','worktree',?)",
            [worktree.to_string()],
        )?;
        migrate(&mut db, fallback as i64)?;
        assert_eq!(version(&db)?, VERSION);
        let (pane, level): (String, i64) = db.query_row(
            "SELECT r.pane,l.profile_index FROM pane_requests r JOIN pane_launches l ON l.pane=r.pane WHERE r.request='before-upgrade'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!((pane.as_str(), level), ("pane:rd", 0));
        let stored: String = db.query_row(
            "SELECT value FROM runtime_entities WHERE id='wt:old'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(serde_json::from_str::<Value>(&stored)?, worktree);
        Ok(())
    }

    #[test]
    fn upgrading_preserves_stop_requests_and_initializes_unmatched_terminals() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE unmatched_terminals"))
            .context("missing terminal reconciliation migration")?;
        let directory = tempfile::tempdir()?;
        let db = Connection::open(directory.path().join("state.sqlite3"))?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        db.execute(
            "INSERT INTO terminal_stops(owner, terminal, requested_ms) VALUES('pane-a', 't1', 42)",
            [],
        )?;
        drop(db);

        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        let request = store.db.query_row(
            "SELECT requested_ms, closing FROM terminal_stops WHERE owner='pane-a' AND terminal='t1'",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)),
        )?;
        assert_eq!(request, (42, false));
        store.db.execute(
            "INSERT INTO unmatched_terminals(machine,address,created,value) VALUES('local','t2',123,'{}')",
            [],
        )?;
        let kept: bool = store.db.query_row(
            "SELECT kept FROM unmatched_terminals WHERE machine='local' AND address='t2'",
            [],
            |r| r.get(0),
        )?;
        assert!(!kept);
        Ok(())
    }

    #[test]
    fn dispatch_check_migration_keeps_old_dispatches_and_starts_counting_at_zero() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN failure_level"))
            .context("dispatch check migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,profile_index) VALUES('review',1,2)",
            [],
        )?;
        db.execute("INSERT INTO manager_dispatches(pane,request,status,failure) VALUES('review','d','sent','old')", [])?;
        migrate(&mut db, before as i64)?;
        let saved = db.query_row(
            "SELECT failure,failures,failure_level,profile_index,touched_ms,observed_model
            FROM manager_dispatches JOIN pane_launches USING(pane) WHERE request='d'",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )?;
        assert_eq!(saved, ("old".to_owned(), 0, None, 2, 0, None));
        Ok(())
    }

    #[test]
    fn archive_migration_does_not_auto_archive_sessions_delivered_before_the_upgrade() -> Result<()>
    {
        let archive = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE archive_jobs"))
            .context("archive migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..archive] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", archive)?;
        for (id, phase, worktree) in [
            ("session:1", "delivered", json!("wt:1")),
            ("session:2", "executing", json!("wt:2")),
            ("session:3", "delivered", Value::Null),
        ] {
            db.execute(
                "INSERT INTO runtime_entities VALUES(?,'session',?)",
                [
                    id.to_owned(),
                    json!({"id":id,"phase":phase,"worktreeId":worktree}).to_string(),
                ],
            )?;
        }
        migrate(&mut db, archive as i64)?;
        assert_eq!(version(&db)?, VERSION);
        let jobs: i64 = db.query_row("SELECT count(*) FROM archive_jobs", [], |r| r.get(0))?;
        assert_eq!(jobs, 0);
        let delivered: String = db.query_row(
            "SELECT json_extract(value,'$.phase') FROM runtime_entities WHERE id='session:1'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(delivered, "delivered");
        let records: i64 =
            db.query_row("SELECT count(*) FROM archive_records", [], |r| r.get(0))?;
        assert_eq!(records, 0);
        Ok(())
    }

    #[test]
    fn quota_migration_upgrades_an_existing_database_and_keeps_pane_launches() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("state.sqlite3");
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE cli_quota"))
            .context("quota migration missing")?;
        {
            let mut db = Connection::open(&path)?;
            let tx = db.transaction()?;
            for (index, sql) in MIGRATIONS.iter().enumerate().take(before) {
                tx.execute_batch(sql)?;
                tx.pragma_update(None, "user_version", index + 1)?;
            }
            tx.commit()?;
            db.execute(
                "INSERT INTO pane_launches(pane,attempt,profile_index) VALUES('pane:old',1,2)",
                [],
            )?;
            assert_eq!(version(&db)?, before as i64);
        }
        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        let row: (i64, i64, i64, i64, i64, Option<String>) = store.db.query_row(
            "SELECT profile_index,error_strike_ms,error_strike_level,continue_ms,quota_resume_ms,continue_terminal FROM pane_launches WHERE pane='pane:old'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )?;
        assert_eq!(row, (2, 0, 0, 0, 0, None));
        store.db.execute(
            "INSERT INTO cli_quota(machine,cli,scope,until_ms,resets_ms) VALUES('machine:a','claude','',1,NULL)",
            [],
        )?;
        store.db.execute(
            "INSERT INTO pane_signals(pane,seq,body) VALUES('pane:old',3,'{}')",
            [],
        )?;
        Ok(())
    }

    #[test]
    fn handoff_migration_upgrades_an_existing_database_and_keeps_dispatches() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("state.sqlite3");
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE handoffs"))
            .context("handoff migration missing")?;
        {
            let mut db = Connection::open(&path)?;
            let tx = db.transaction()?;
            for (index, sql) in MIGRATIONS.iter().enumerate().take(before) {
                tx.execute_batch(sql)?;
                tx.pragma_update(None, "user_version", index + 1)?;
            }
            tx.commit()?;
            db.execute(
                "INSERT INTO manager_dispatches(pane,request,status,conclusion) VALUES('pane:old','r1','sent','pr-3/review.md')",
                [],
            )?;
            db.execute(
                "INSERT INTO pane_launches(pane,attempt,profile_index) VALUES('pane:old',1,1)",
                [],
            )?;
            assert_eq!(version(&db)?, before as i64);
        }
        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        let dispatch: (String, Option<String>, Option<String>) = store.db.query_row(
            "SELECT conclusion,text,review FROM manager_dispatches WHERE pane='pane:old' AND request='r1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(dispatch, ("pr-3/review.md".into(), None, None));
        let launch: (i64, Option<String>) = store.db.query_row(
            "SELECT profile_index,transcript FROM pane_launches WHERE pane='pane:old'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(launch, (1, None));
        store.db.execute(
            "INSERT INTO handoffs(owner,path,number,to_profile,to_index,state) VALUES('pane:old','/h.md',1,'p',1,'ready')",
            [],
        )?;
        Ok(())
    }

    #[test]
    fn set_presence_updates_hc_machine_id_and_emits_valid_domain_event() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut store = Store::open(directory.path())?;
        let machine = json!({
            "id": "machine:desk",
            "address": {"kind": "desktop", "clientId": "desk"},
            "config": {"name": "Desktop", "canSleep": true},
            "setup": {"kind": "probing"},
            "connection": "offline",
            "hcMachineId": "old-hc",
            "hcVersion": null,
            "hcVersionStatus": "unknown",
            "cliHealth": [],
            "toolHealth": []
        });
        store.db.execute(
            "INSERT INTO desktops(client,machine) VALUES('desk',?1)",
            [machine.to_string()],
        )?;
        assert_eq!(
            desktop_relay_info_at(store.path(), "desk")?,
            DesktopRelayInfo {
                route: None,
                probing_id: Some("machine:desk".to_owned()),
            }
        );

        store.set_presence("desk", Some("new-hc"), true)?;
        let raw = store
            .raw_record(store.latest()?)?
            .context("missing event")?;
        let event: Event = serde_json::from_str(&raw)?;
        match event {
            Event::DomainChanged {
                change: troupe_contract::events::Change::Upsert { entity },
            } => match *entity {
                troupe_contract::domain::Entity::Machine { value } => {
                    assert_eq!(value.id.0, "machine:desk");
                    assert_eq!(value.hc_machine_id.as_deref(), Some("new-hc"));
                    assert!(matches!(value.connection, Status::Online));
                }
                other => panic!("unexpected entity: {other:?}"),
            },
            other => panic!("unexpected event: {other:?}"),
        }

        store.set_presence("desk", None, false)?;
        let raw_offline = store
            .raw_record(store.latest()?)?
            .context("missing offline event")?;
        let offline_event: Event = serde_json::from_str(&raw_offline)?;
        assert!(matches!(
            offline_event,
            Event::MachineConnection {
                machine_id: MachineId(ref id),
                status: Status::Offline,
            } if id == "machine:desk"
        ));
        Ok(())
    }

    #[test]
    fn set_presence_immediate_transaction_waits_for_concurrent_writer_without_busy_snapshot()
    -> Result<()> {
        use std::{
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
            thread,
        };
        let directory = tempfile::tempdir()?;
        let mut store = Store::open(directory.path())?;
        let machine = json!({
            "id": "machine:desk",
            "address": {"kind": "desktop", "clientId": "desk"},
            "config": {"name": "x".repeat(8 * 1024 * 1024), "canSleep": true},
            "setup": {"kind": "ready"},
            "connection": "offline",
            "hcMachineId": "local-hc",
            "hcVersion": null,
            "hcVersionStatus": "unknown",
            "cliHealth": [],
            "toolHealth": []
        });
        store.db.execute(
            "INSERT INTO desktops(client,machine) VALUES('desk',?1)",
            [machine.to_string()],
        )?;

        let path = store.path().to_owned();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_presence = Arc::clone(&stop);
        let presence_thread = thread::spawn(move || -> Result<()> {
            let mut online = true;
            for _ in 0..8 {
                set_presence_at(&path, "desk", None, online)?;
                online = !online;
            }
            stop_presence.store(true, Ordering::Release);
            Ok(())
        });

        let mut writes = 0usize;
        while !stop.load(Ordering::Acquire) || writes < 10 {
            let tx = store.db.transaction()?;
            let _: i64 = tx.query_row("SELECT count(*) FROM events", [], |r| r.get(0))?;
            tx.execute(
                "INSERT INTO events(event,created) VALUES(?1,unixepoch())",
                [serde_json::to_string(&Event::MachineConnection {
                    machine_id: MachineId("machine:other".into()),
                    status: Status::Online,
                })?],
            )?;
            tx.commit()?;
            writes += 1;
            if writes >= 500 {
                break;
            }
        }
        presence_thread.join().unwrap()?;
        Ok(())
    }

    #[test]
    fn main_transaction_holds_write_lock_across_read_before_background_presence_write() -> Result<()>
    {
        use std::{sync::mpsc, thread, time::Duration};
        let directory = tempfile::tempdir()?;
        let mut store = Store::open(directory.path())?;
        let machine = json!({
            "id": "machine:desk",
            "address": {"kind": "desktop", "clientId": "desk"},
            "config": {"name": "Desktop", "canSleep": true},
            "setup": {"kind": "ready"},
            "connection": "offline",
            "hcMachineId": "local-hc",
            "hcVersion": null,
            "hcVersionStatus": "unknown",
            "cliHealth": [],
            "toolHealth": []
        });
        store.db.execute(
            "INSERT INTO desktops(client,machine) VALUES('desk',?1)",
            [machine.to_string()],
        )?;

        let path = store.path().to_owned();
        let tx = store.db.transaction()?;
        let _: i64 = tx.query_row("SELECT count(*) FROM events", [], |row| row.get(0))?;

        let (started_tx, started_rx) = mpsc::channel();
        let (finished_tx, finished_rx) = mpsc::channel();
        let presence_thread = thread::spawn(move || {
            started_tx.send(()).unwrap();
            let result = set_presence_at(&path, "desk", None, true);
            finished_tx.send(result).unwrap();
        });

        started_rx.recv()?;
        assert!(
            finished_rx
                .recv_timeout(Duration::from_millis(100))
                .is_err(),
            "background presence write completed while the main transaction was still open"
        );
        tx.execute(
            "INSERT INTO events(event,created) VALUES(?1,unixepoch())",
            [serde_json::to_string(&Event::MachineConnection {
                machine_id: MachineId("machine:main".into()),
                status: Status::Online,
            })?],
        )?;
        tx.commit()?;

        assert!(finished_rx.recv_timeout(Duration::from_secs(2))?.is_ok());
        presence_thread.join().unwrap();
        Ok(())
    }

    #[test]
    fn manager_signal_migration_adds_the_signal_queue_to_an_existing_database() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("state.sqlite3");
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE manager_signals"))
            .context("manager signal migration missing")?;
        {
            let mut db = Connection::open(&path)?;
            let tx = db.transaction()?;
            for (index, sql) in MIGRATIONS.iter().enumerate().take(before) {
                tx.execute_batch(sql)?;
                tx.pragma_update(None, "user_version", index + 1)?;
            }
            tx.commit()?;
            db.execute(
                "INSERT INTO pane_signals(pane,seq,body) VALUES('pane:old',3,'{}')",
                [],
            )?;
            assert_eq!(version(&db)?, before as i64);
        }
        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        store.db.execute(
            "INSERT INTO manager_signals(session,seq,body) VALUES('session:old',4,'{}')",
            [],
        )?;
        let queued: (String, i64, String) =
            store
                .db
                .query_row("SELECT session,seq,body FROM manager_signals", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
        assert_eq!(queued, ("session:old".into(), 4, "{}".into()));
        assert_eq!(
            store.db.query_row(
                "SELECT body FROM pane_signals WHERE pane='pane:old' AND seq=3",
                [],
                |r| r.get::<_, String>(0),
            )?,
            "{}"
        );
        Ok(())
    }
    #[test]
    fn turn_notice_migration_preserves_pending_notifications() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE manager_turn_notices"))
            .context("turn notice migration missing")?;
        {
            let db = Connection::open(directory.path().join("state.sqlite3"))?;
            for (index, sql) in MIGRATIONS.iter().enumerate().take(before) {
                db.execute_batch(sql)?;
                db.pragma_update(None, "user_version", index + 1)?;
            }
            db.execute(
                "INSERT INTO manager_queue VALUES(1,'session:old','{}','pending',0)",
                [],
            )?;
        }
        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        assert_eq!(
            store.db.query_row(
                "SELECT message FROM manager_queue WHERE sequence=1",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "pending"
        );
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM manager_turn_notices", [], |r| r
                    .get::<_, i64>(0))?,
            0
        );
        Ok(())
    }

    #[test]
    fn transcript_stale_run_migration_keeps_existing_tools_and_adds_tracking_tables() -> Result<()>
    {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("state.sqlite3");
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE transcript_stale_runs"))
            .context("transcript stale run migration missing")?;
        {
            let mut db = Connection::open(&path)?;
            let tx = db.transaction()?;
            for (index, sql) in MIGRATIONS.iter().enumerate().take(before) {
                tx.execute_batch(sql)?;
                tx.pragma_update(None, "user_version", index + 1)?;
            }
            tx.commit()?;
            db.execute(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,step,result) VALUES('session:s','c1','t1','make check','finished','c1','Script running with cell ID 1')",
                [],
            )?;
            assert_eq!(version(&db)?, before as i64);
        }
        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        let kept: (String, String, i64) = store.db.query_row(
            "SELECT kind,result,dropped_competition FROM transcript_tools WHERE session='session:s' AND tool='c1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(
            kept,
            ("finished".into(), "Script running with cell ID 1".into(), 0)
        );
        store.db.execute(
            "INSERT INTO transcript_stale_runs(session,tool,turn,command) VALUES('session:s','c0','t0','make check')",
            [],
        )?;
        store.db.execute(
            "INSERT INTO transcript_dropped_completions(session,command,count) VALUES('session:s','make check',1)",
            [],
        )?;
        let count: i64 = store.db.query_row(
            "SELECT count FROM transcript_dropped_completions WHERE session='session:s' AND command='make check'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1);
        Ok(())
    }

    #[test]
    fn codex_turn_migration_preserves_unmatched_legacy_commands_and_counts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN codex_turn"))
            .context("codex turn migration missing")?;
        {
            let mut db = Connection::open(dir.path().join("state.sqlite3"))?;
            let tx = db.transaction()?;
            for sql in &MIGRATIONS[..before] {
                tx.execute_batch(sql)?;
            }
            tx.pragma_update(None, "user_version", before)?;
            tx.execute_batch(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,result)
                VALUES('s','call','A','build','finished','Script running');
                INSERT INTO transcript_stale_runs VALUES('s','older','B','build');
                INSERT INTO transcript_dropped_completions VALUES('s','build',1);",
            )?;
            tx.commit()?;
        }
        let store = Store::open(dir.path())?;
        let preserved: (String, String, i64) = store.db.query_row(
            "SELECT t.result, r.tool, d.count FROM transcript_tools t
             JOIN transcript_stale_runs r USING(session,command,codex_turn)
             JOIN transcript_dropped_completions d USING(session,command,codex_turn)
             WHERE t.tool='call' AND t.codex_turn=''",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(preserved, ("Script running".into(), "older".into(), 1));
        Ok(())
    }

    #[test]
    fn stale_runs_already_tracked_keep_their_scope_after_upgrade() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN turnless_event_only"))
            .context("stale run scope migration missing")?;
        {
            let mut db = Connection::open(dir.path().join("state.sqlite3"))?;
            let tx = db.transaction()?;
            for sql in &MIGRATIONS[..before] {
                tx.execute_batch(sql)?;
            }
            tx.pragma_update(None, "user_version", before)?;
            tx.execute("INSERT INTO transcript_stale_runs(session,tool,turn,command,codex_turn) VALUES('s','old','conversation','build','A')", [])?;
            tx.commit()?;
        }
        let store = Store::open(dir.path())?;
        let turnless_only: bool = store.db.query_row(
            "SELECT turnless_event_only FROM transcript_stale_runs WHERE session='s' AND tool='old' AND codex_turn='A'",
            [], |r| r.get(0),
        )?;
        assert!(!turnless_only);
        Ok(())
    }

    #[test]
    fn codex_turn_migration_keeps_the_cursor_and_marks_old_origins_as_unconfirmed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN codex_task_turn"))
            .context("codex cursor migration missing")?;
        {
            let mut db = Connection::open(dir.path().join("state.sqlite3"))?;
            let tx = db.transaction()?;
            for sql in &MIGRATIONS[..before] {
                tx.execute_batch(sql)?;
            }
            tx.pragma_update(None, "user_version", before)?;
            tx.execute_batch("INSERT INTO transcript_cursors(session,path,cli,offset)
                VALUES('s','rollout','codex',1234);
                INSERT INTO codex_command_origins(session,codex_turn,command,turn) VALUES('s','meta','build','old');")?;
            tx.commit()?;
        }
        let store = Store::open(dir.path())?;
        let kept: (i64, Option<String>, bool) = store.db.query_row(
            "SELECT offset,codex_task_turn,from_task FROM transcript_cursors JOIN codex_command_origins USING(session)
             WHERE path='rollout' AND codex_turn='meta' AND turn='old'",[],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))
        )?;
        assert_eq!(kept, (1234, None, false));
        Ok(())
    }

    #[test]
    fn transcript_tool_exec_command_migration_defaults_existing_rows_to_false() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("state.sqlite3");
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN exec_command"))
            .context("transcript tool exec_command migration missing")?;
        {
            let mut db = Connection::open(&path)?;
            let tx = db.transaction()?;
            for (index, sql) in MIGRATIONS.iter().enumerate().take(before) {
                tx.execute_batch(sql)?;
                tx.pragma_update(None, "user_version", index + 1)?;
            }
            tx.commit()?;
            db.execute(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,step) VALUES('session:s','c1','t1','make check','interrupted','c1')",
                [],
            )?;
            assert_eq!(version(&db)?, before as i64);
        }
        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        let kept: (String, i64) = store.db.query_row(
            "SELECT kind,exec_command FROM transcript_tools WHERE session='session:s' AND tool='c1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(kept, ("interrupted".into(), 0));
        Ok(())
    }

    #[test]
    fn manager_handoff_number_migration_preserves_pending_and_completed_history() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN last_handoff_number"))
            .context("missing manager handoff number migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        for (id, history) in [
            ("completed", vec!["claude", "codex", "claude"]),
            ("pending", vec!["claude"]),
        ] {
            let sessions: Vec<_> = history.iter().map(|cli| json!({"cli":cli})).collect();
            db.execute(
                "INSERT INTO runtime_entities(id,kind,value) VALUES(?,'session',?)",
                params![id, json!({"cliSessions":sessions}).to_string()],
            )?;
            db.execute(
                "INSERT INTO session_locations(id,project,machine,directory) VALUES(?,'p','local','/runs')",
                [id],
            )?;
        }
        db.execute(
            "INSERT INTO handoffs(owner,path,number,to_profile,to_index,state)
             VALUES('pending','/h7.md',7,'profile',1,'ready')",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        db.execute(
            "INSERT INTO session_locations(id,project,machine,directory) VALUES('new','p','local','/runs')",
            [],
        )?;
        let numbers = db
            .prepare("SELECT id,last_handoff_number FROM session_locations ORDER BY id")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(
            numbers,
            [
                ("completed".into(), 3),
                ("new".into(), 0),
                ("pending".into(), 7)
            ]
        );
        Ok(())
    }

    #[test]
    fn handoff_retry_state_migration_renames_legacy_retry_move_rows() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("SET state='retry' WHERE state='retryMove'"))
            .context("handoff retry state migration missing")?;
        {
            let mut db = Connection::open(dir.path().join("state.sqlite3"))?;
            let tx = db.transaction()?;
            for sql in &MIGRATIONS[..before] {
                tx.execute_batch(sql)?;
            }
            tx.pragma_update(None, "user_version", before)?;
            tx.execute_batch(
                "INSERT INTO handoffs(owner,path,number,to_profile,to_index,cause,state,generation)
                 VALUES('pane:move','/h1.md',1,'p1',0,'machineMove','retryMove',2),
                       ('pane:ready','/h2.md',1,'p2',1,'manual','ready',1);",
            )?;
            tx.commit()?;
        }
        let store = Store::open(dir.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        let states: Vec<(String, String, Option<String>)> = store
            .db
            .prepare("SELECT owner,state,next_cause FROM handoffs ORDER BY owner")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(
            states,
            vec![
                ("pane:move".to_owned(), "retry".to_owned(), None),
                ("pane:ready".to_owned(), "ready".to_owned(), None),
            ]
        );
        Ok(())
    }

    #[test]
    fn turn_ended_migration_keeps_outstanding_dispatches_in_the_current_turn() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN turn_ended"))
            .context("turn ended migration missing")?;
        {
            let db = Connection::open(directory.path().join("state.sqlite3"))?;
            for (index, sql) in MIGRATIONS.iter().enumerate().take(before) {
                db.execute_batch(sql)?;
                db.pragma_update(None, "user_version", index + 1)?;
            }
            db.execute(
                "INSERT INTO manager_dispatches(pane,request,status,conclusion) VALUES('pane:old','r1','sent','pr-3/review.md')",
                [],
            )?;
        }
        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        assert_eq!(
            store.db.query_row(
                "SELECT status,conclusion,reported,turn_ended FROM manager_dispatches WHERE pane='pane:old' AND request='r1'",
                [],
                |r| Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?
                ))
            )?,
            ("sent".to_owned(), "pr-3/review.md".to_owned(), 0, 0)
        );
        Ok(())
    }

    #[test]
    fn turn_report_migration_keeps_role_reports_and_starts_empty() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE pane_turn_reports"))
            .context("turn report migration missing")?;
        {
            let db = Connection::open(directory.path().join("state.sqlite3"))?;
            for (index, sql) in MIGRATIONS.iter().enumerate().take(before) {
                db.execute_batch(sql)?;
                db.pragma_update(None, "user_version", index + 1)?;
            }
            db.execute(
                "INSERT INTO role_reports VALUES('session:old','pane:old','request')",
                [],
            )?;
        }
        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        assert_eq!(
            store.db.query_row(
                "SELECT request FROM role_reports WHERE pane='pane:old'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "request"
        );
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM pane_turn_reports", [], |r| r
                    .get::<_, i64>(0))?,
            0
        );
        Ok(())
    }

    #[test]
    fn transcript_tool_interrupted_at_migration_backfills_only_interrupted_rows() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("state.sqlite3");
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN interrupted_at_ms"))
            .context("transcript tool interrupted_at_ms migration missing")?;
        {
            let mut db = Connection::open(&path)?;
            let tx = db.transaction()?;
            for (index, sql) in MIGRATIONS.iter().enumerate().take(before) {
                tx.execute_batch(sql)?;
                tx.pragma_update(None, "user_version", index + 1)?;
            }
            tx.commit()?;
            db.execute(
                "INSERT INTO transcript_tools(session,tool,turn,command,kind,step,exec_command) VALUES
                 ('session:s','c1','t1','make check','interrupted','c1',1),
                 ('session:s','c2','t1','apply_patch','interrupted','c2',0),
                 ('session:s','c3','t1','sleep 20','finished','c3',1)",
                [],
            )?;
            db.execute(
                "INSERT INTO manager_turn_ends(session,interrupted) VALUES('session:s',0)",
                [],
            )?;
            assert_eq!(version(&db)?, before as i64);
        }
        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        let turn_end_reply: Option<String> = store.db.query_row(
            "SELECT reply FROM manager_turn_ends WHERE session='session:s'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(turn_end_reply, None);
        let rows: Vec<(String, String, i64, i64, Option<i64>)> = store
            .db
            .prepare(
                "SELECT tool,kind,exec_command,hook_background,interrupted_at_ms FROM transcript_tools WHERE session='session:s' ORDER BY tool",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(rows.len(), 3);
        assert_eq!(
            (rows[0].0.as_str(), rows[0].1.as_str(), rows[0].2, rows[0].3),
            ("c1", "interrupted", 1, 0)
        );
        assert!(rows[0].4.is_some_and(|ts| ts > 0));
        assert_eq!(
            (rows[1].0.as_str(), rows[1].1.as_str(), rows[1].2, rows[1].3),
            ("c2", "interrupted", 0, 0)
        );
        assert!(rows[1].4.is_some_and(|ts| ts > 0));
        assert_eq!(rows[2], ("c3".into(), "finished".into(), 1, 0, None));
        Ok(())
    }

    #[test]
    fn tool_metadata_migration_preserves_legacy_tools_and_current_cli_path() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ALTER TABLE transcript_tools ADD COLUMN tool_name"))
            .context("missing tool metadata migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        db.execute(
            "INSERT INTO transcript_tools(session,tool,turn,command) VALUES('s','t','old','ls')",
            [],
        )?;
        db.execute(
            "INSERT INTO manager_clis(session,cli) VALUES('s','codex'),('s2','agy')",
            [],
        )?;
        db.execute("INSERT INTO transcript_cursors(session,path,cli) VALUES('s','first','codex'),('s','current','codex'),('s','other','claude')", [])?;
        migrate(&mut db, before as i64)?;
        assert!(db.query_row(
            "SELECT command='ls' AND tool_name IS NULL AND tool_kind IS NULL AND target IS NULL AND started_at IS NULL FROM transcript_tools WHERE session='s' AND tool='t'",
            [], |row| row.get::<_,bool>(0),
        )?);
        let paths: Vec<Option<String>> = db
            .prepare("SELECT transcript_path FROM manager_clis ORDER BY session")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert_eq!(paths, [Some("current".into()), None]);
        Ok(())
    }

    #[test]
    fn stopped_transcript_migration_keeps_closed_and_archived_managers_inactive() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN transcript_stopped"))
            .context("missing stopped transcript migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        for (id, phase, state) in [
            ("a", "draft", "stopped"),
            ("b", "archived", "ready"),
            ("c", "executing", "replying"),
            ("d", "draft", "ready"),
        ] {
            db.execute(
                "INSERT INTO runtime_entities(id,kind,value) VALUES(?,'session',?)",
                params![
                    id,
                    serde_json::json!({"phase":phase,"conversationState":{"kind":state}})
                        .to_string()
                ],
            )?;
            db.execute(
                "INSERT INTO manager_clis(session,cli) VALUES(?,'claude')",
                [id],
            )?;
        }
        migrate(&mut db, before as i64)?;
        let stopped = db
            .prepare(
                "SELECT session FROM manager_clis WHERE transcript_stopped=1 ORDER BY session",
            )?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(stopped, ["a", "b"]);
        Ok(())
    }

    #[test]
    fn answer_receipt_migration_keeps_legacy_pending_answers() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ALTER TABLE pane_answers ADD COLUMN receipt_input"))
            .context("missing receipt migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        db.execute("INSERT INTO pane_answers(session,pane,request,status,prompt,answered_ms) VALUES('session:test','pane:test','legacy','sending',37,100)", [])?;
        migrate(&mut db, before as i64)?;
        let row = db.query_row(
            "SELECT status,prompt,receipt_input FROM pane_answers WHERE request='legacy'",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )?;
        assert_eq!(row, ("sending".into(), 37, None));
        assert_eq!(version(&db)?, VERSION);
        Ok(())
    }

    #[test]
    fn delivery_ledger_upgrade_preserves_legacy_archives_and_reviews() -> Result<()> {
        use troupe_contract::{board::BoardEventKind, domain::ArchiveRecord};
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE worktree_delivery_prs"))
            .context("missing delivery ledger migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        let raw = r#"{"sessionId":"session:old", "outcome":"merged","files":[],"prs":[{"branch":"old","prUrl":"https://github.com/o/r/pull/1","state":"merged"}],"leftovers":[],"pending":[],"screens":[],"summary":[]}"#;
        db.execute(
            "INSERT INTO archive_records(session,record) VALUES('session:old',?)",
            [raw],
        )?;
        db.execute_batch("INSERT INTO manager_dispatches(pane,request,status) VALUES('pane:old','old','sent');
            INSERT INTO board_events(session_id,rev,source_key,kind,payload_version,payload_json,summary_after_json,recorded_at)
            VALUES('session:old',1,'check:old','reviewAccepted',1,'{}','{}','now');")?;
        migrate(&mut db, before as i64)?;
        let stored: String = db.query_row(
            "SELECT record FROM archive_records WHERE session='session:old'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(raw, stored);
        let archive: ArchiveRecord = serde_json::from_str(&stored)?;
        assert_eq!(archive.prs.len(), 1);
        assert!(
            archive.delivery_prs.is_none()
                && archive.reviews.is_none()
                && archive.outcome_verification.is_none()
        );
        let legacy = serde_json::to_value(archive)?;
        for key in [
            "deliveryPrs",
            "reviews",
            "outcomeVerification",
            "integrationBranch",
        ] {
            assert!(legacy.get(key).is_none());
        }
        let kind: String = db.query_row(
            "SELECT kind FROM board_events WHERE session_id='session:old'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(
            serde_json::from_value::<BoardEventKind>(json!(kind))?,
            BoardEventKind::ReviewAccepted
        );
        assert_eq!(
            db.query_row(
                "SELECT status FROM manager_dispatches WHERE request='old'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "sent"
        );
        for table in [
            "dispatch_reviews",
            "worktree_observed_branches",
            "worktree_delivery_prs",
        ] {
            assert_eq!(
                db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))?,
                0
            );
        }
        let branch = "INSERT INTO worktree_observed_branches(worktree,branch,observed_at) VALUES('wt','rd','now')";
        db.execute(branch, [])?;
        assert!(db.execute(branch, []).is_err());
        assert!(db.execute("INSERT INTO dispatch_reviews(session_id,pane,request,verdict,receipt_state,recorded_by,recorded_at)
            VALUES('s','p','r','accepted','confirmed','role','now')", []).is_err());
        assert!(db.execute("INSERT INTO worktree_delivery_prs(worktree,repository,pr_number,pr_url,state,updated_at)
            VALUES('wt','o/r',0,'url','open','now')", []).is_err());
        Ok(())
    }

    #[test]
    fn delivery_ci_upgrade_preserves_open_prs_without_inventing_checks() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ALTER TABLE worktree_delivery_prs ADD COLUMN ci_status"))
            .context("missing delivery CI migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        db.execute("INSERT INTO worktree_delivery_prs(worktree,repository,pr_number,pr_url,state,updated_at)
            VALUES('wt','o/r',7,'url','open','now')", [])?;
        migrate(&mut db, before as i64)?;
        let (number, ci): (u32, Option<String>) = db.query_row(
            "SELECT pr_number, ci_status FROM worktree_delivery_prs WHERE worktree='wt'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!((number, ci), (7, None));
        db.execute("UPDATE worktree_delivery_prs SET ci_status='running'", [])?;
        assert!(
            db.execute("UPDATE worktree_delivery_prs SET state='merged'", [])
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn board_migration_preserves_sessions_and_dispatches_without_inventing_history() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE board_items"))
            .context("board migration missing")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        for phase in ["draft", "executing", "archived"] {
            let id = format!("session:{phase}");
            let worktree = (phase != "draft").then_some("wt:old");
            db.execute("INSERT INTO runtime_entities(id,kind,value) VALUES(?1,'session',?2)", params![
                id, json!({"id":id,"name":"Legacy","phase":phase,"worktreeId":worktree,
                "managerId":"manager:old","teamId":"team:old","managerShortId":"old",
                "conversationState":{"kind":"stopped"},"managerState":{"kind":"closed"},"cliSessions":[]}).to_string()
            ])?;
        }
        db.execute("INSERT INTO manager_dispatches(pane,request,status) VALUES('pane:old','dispatch:old','sent')", [])?;
        migrate(&mut db, before as i64)?;
        assert_eq!(version(&db)?, VERSION);
        for phase in ["draft", "executing", "archived"] {
            let session: troupe_contract::domain::Session =
                crate::runtime_store::get(&db, "session", &format!("session:{phase}"))?;
            assert_eq!(serde_json::to_value(session.phase)?, phase);
            assert_eq!(session.name, "Legacy");
        }
        let legacy = db.query_row("SELECT status,board_item_id,previous_dispatch_id FROM manager_dispatches WHERE request='dispatch:old'", [], |r| Ok((r.get::<_,String>(0)?, r.get::<_,Option<String>>(1)?, r.get::<_,Option<String>>(2)?)))?;
        assert_eq!(legacy, ("sent".into(), None, None));
        for table in ["board_items", "board_events"] {
            let count: i64 =
                db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
            assert_eq!(count, 0);
        }
        let indexes = |table: &str| -> Result<Vec<(String, String)>> {
            Ok(db
                .prepare(
                    "SELECT i.origin,group_concat(c.name,',' ORDER BY c.seqno)
                FROM pragma_index_list(?1) i JOIN pragma_index_info(i.name) c GROUP BY i.name",
                )?
                .query_map([table], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let items = indexes("board_items")?;
        assert!(items.contains(&("pk".into(), "session_id,item_id".into())));
        assert!(items.contains(&("c".into(), "session_id,position".into())));
        let events = indexes("board_events")?;
        assert!(events.contains(&("pk".into(), "session_id,rev".into())));
        assert!(events.contains(&("u".into(), "session_id,source_key".into())));
        assert!(events.contains(&("c".into(), "session_id,item_id,rev".into())));
        assert!(events.contains(&("c".into(), "session_id,dispatch_id".into())));
        Ok(())
    }

    #[test]
    fn startup_queue_migration_preserves_existing_pauses() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ALTER TABLE conversation_queue_state ADD COLUMN startup"))
            .context("Missing startup message queue migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        db.execute(
            "INSERT INTO conversation_queue_state(session,paused,armed) VALUES('session:old',1,0)",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        assert_eq!(
            db.query_row(
                "SELECT paused,armed,startup FROM conversation_queue_state WHERE session='session:old'",
                [],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?, row.get::<_, bool>(2)?))
            )?,
            (true, false, false),
            "Upgrade must leave paused queues unmarked to prevent delivery on Manager restart"
        );
        Ok(())
    }

    #[test]
    fn conversation_queue_upgrade_preserves_ready_and_sent_attachments() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE conversation_queue("))
            .context("conversation_queue migration missing")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.pragma_update(None, "user_version", before)?;
        db.execute_batch("INSERT INTO conversation_attachments(id,session,name,mime_type,kind,size_bytes,status,sent_entry_id)
            VALUES('a','s','a','text/plain','file',1,'ready',NULL),('b','s','b','text/plain','file',1,'ready','entry')")?;
        migrate(&mut db, before as i64)?;
        assert_eq!(version(&db)?, VERSION);
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM conversation_attachments WHERE queue_id IS NULL AND
            ((id='a' AND sent_entry_id IS NULL) OR (id='b' AND sent_entry_id='entry'))",
                [],
                |r| r.get::<_, usize>(0)
            )?,
            2
        );
        db.execute(
            "INSERT INTO conversation_queue_state(session) VALUES('s')",
            [],
        )?;
        assert_eq!(
            db.query_row(
                "SELECT paused,armed FROM conversation_queue_state WHERE session='s'",
                [],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?))
            )?,
            (false, true)
        );
        Ok(())
    }

    #[test]
    fn attachments_migration_preserves_old_conversation_entries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE conversation_attachments"))
            .context("conversation_attachments migration missing")?;
        let entry = r#"{"id":"entry-before-upgrade","sessionId":"session:old","turnId":"first",
            "createdAt":"2026-01-01T00:00:00Z","content":{"kind":"user","text":"old message"}}"#;
        {
            let mut db = Connection::open(dir.path().join("state.sqlite3"))?;
            let tx = db.transaction()?;
            for sql in &MIGRATIONS[..before] {
                tx.execute_batch(sql)?;
            }
            tx.execute(
                "INSERT INTO conversation_entries(session,entry) VALUES('session:old',?)",
                [entry],
            )?;
            tx.pragma_update(None, "user_version", before)?;
            tx.commit()?;
        }
        let store = Store::open(dir.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        assert_eq!(
            store.db.query_row(
                "SELECT entry FROM conversation_entries WHERE session='session:old'",
                [],
                |row| row.get::<_, String>(0)
            )?,
            entry
        );
        store.db.execute(
            "INSERT INTO conversation_attachments(id,session,name,mime_type,kind,size_bytes,received_bytes,status,remote_path,sent_entry_id,created_at)
             VALUES('attachment:one','session:old','old.log','text/plain','file',3,0,'uploading','',NULL,0)",
            [],
        )?;
        Ok(())
    }

    #[test]
    fn project_command_approvals_migration_preserves_project_session_and_board() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE project_command_approvals"))
            .context("Missing project command approval migration")?;
        {
            let db = Connection::open(dir.path().join("state.sqlite3"))?;
            for sql in &MIGRATIONS[..before] {
                db.execute_batch(sql)?;
            }
            db.pragma_update(None, "user_version", before)?;
            db.execute_batch(r#"
                INSERT INTO config_index VALUES('project:p','project','saved');
                INSERT INTO runtime_entities VALUES('session:s','session','{"id":"session:s","teamId":"team:t","phase":"draft"}');
                INSERT INTO project_board_undo VALUES('project:p',1,'{"change":"Layout"}');
                INSERT INTO board_items VALUES('session:s','item',1,'Task','done',1,'[]','{}','then','now');
                INSERT INTO project_collector_approvals(project_id,widget_id,spec_sha256,status,command_preview)
                    VALUES('project:p','clock','hash','Approved','date');
            "#)?;
        }
        let store = Store::open(dir.path())?;
        let db = &store.db;
        assert_eq!(version(db)?, VERSION);
        for (query, expected) in [
            (
                "SELECT fingerprint FROM config_index WHERE id='project:p'",
                "saved",
            ),
            (
                "SELECT value FROM runtime_entities WHERE id='session:s'",
                r#"{"id":"session:s","teamId":"team:t","phase":"draft"}"#,
            ),
            (
                "SELECT snapshot FROM project_board_undo WHERE project_id='project:p'",
                r#"{"change":"Layout"}"#,
            ),
            ("SELECT title FROM board_items", "Task"),
            (
                "SELECT status FROM project_collector_approvals WHERE widget_id='clock'",
                "Approved",
            ),
        ] {
            assert_eq!(
                db.query_row(query, [], |row| row.get::<_, String>(0))?,
                expected
            );
        }
        let insert = |kind: &str, status: &str| {
            db.execute(
            "INSERT INTO project_command_approvals(project_id,kind,command_sha256,command_preview,status,updated_at)
                 VALUES('project:p',?1,'hash','echo ok',?2,1)",
            [kind, status],
        )
        };
        insert("prepare", "pending")?;
        assert!(insert("cleanup", "unknown").is_err());
        insert("cleanup", "approved")?;
        assert!(insert("prepare", "rejected").is_err());
        assert!(insert("other", "pending").is_err());
        assert_eq!(
            db.execute("UPDATE project_command_approvals SET status='rejected'", [])?,
            2
        );
        Ok(())
    }

    #[test]
    fn removing_registry_cache_preserves_project_session_and_board() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("DROP TABLE IF EXISTS org_registry_revisions"))
            .context("registry cleanup migration missing")?;
        let rows = |db: &Connection| -> Result<Vec<String>> {
            let mut query = db.prepare(
                "SELECT fingerprint FROM config_index WHERE resource='project'
                 UNION ALL SELECT value FROM runtime_entities WHERE kind='session'
                 UNION ALL SELECT snapshot FROM project_board_undo
                 UNION ALL SELECT title FROM board_items
                 UNION ALL SELECT event FROM events ORDER BY 1",
            )?;
            Ok(query
                .query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let prior = {
            let mut db = Connection::open(dir.path().join("state.sqlite3"))?;
            let tx = db.transaction()?;
            for sql in &MIGRATIONS[..before] {
                tx.execute_batch(sql)?;
            }
            tx.pragma_update(None, "user_version", before)?;
            tx.execute_batch(r#"
                INSERT INTO config_index VALUES('project:p','project','saved'),('org-registry:r','orgRegistry','old');
                INSERT INTO runtime_entities VALUES('session:s','session','{"id":"session:s","teamId":"team:t","phase":"draft"}');
                INSERT INTO project_board_undo VALUES('project:p',1,'{"change":"Layout"}');
                INSERT INTO board_items VALUES('session:s','item',1,'Task','done',1,'[]','{}','then','now');
                INSERT INTO events(event,created) VALUES('{"kind":"boardChanged"}',unixepoch());
            "#)?;
            let prior = rows(&tx)?;
            tx.execute_batch(r#"
                INSERT INTO org_registry_revisions VALUES('org-registry:r','v1','old');
                INSERT INTO org_registry_updates VALUES('org-registry:r','v1','today',NULL);
                INSERT INTO events(event,created) VALUES
                  ('{"kind":"domainChanged","change":{"operation":"upsert","entity":{"resource":"orgRegistry"}}}',unixepoch()),
                  ('{"kind":"domainChanged","change":{"operation":"delete","key":{"resource":"orgRegistry"}}}',unixepoch());
            "#)?;
            tx.commit()?;
            prior
        };
        let store = Store::open(dir.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        assert_eq!(rows(&store.db)?, prior);
        for query in [
            "SELECT count(*) FROM sqlite_master WHERE name IN ('org_registry_updates','org_registry_revisions')",
            "SELECT count(*) FROM config_index WHERE resource='orgRegistry'",
        ] {
            assert_eq!(
                store.db.query_row(query, [], |row| row.get::<_, i64>(0))?,
                0
            );
        }
        Ok(())
    }

    #[test]
    fn plain_directory_and_manager_rules_migration_preserves_existing_rows() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("state.sqlite3");
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE manager_message_rules"))
            .context("manager_message_rules migration missing")?;
        {
            let mut db = Connection::open(&path)?;
            let tx = db.transaction()?;
            for (index, sql) in MIGRATIONS.iter().enumerate().take(before) {
                tx.execute_batch(sql)?;
                tx.pragma_update(None, "user_version", index + 1)?;
            }
            tx.commit()?;
            db.execute(
                "INSERT INTO session_locations(id,project,machine,directory) VALUES('session:old','project:old','local','/runs/old')",
                [],
            )?;
            assert_eq!(version(&db)?, before as i64);
        }
        let store = Store::open(directory.path())?;
        assert_eq!(version(&store.db)?, VERSION);
        assert_eq!(
            store.db.query_row(
                "SELECT directory FROM session_locations WHERE id='session:old'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "/runs/old"
        );
        store.db.execute(
            "INSERT INTO manager_message_rules(session,terminal,instructions) VALUES('session:old','t1','rules')",
            [],
        )?;
        store.db.execute(
            "INSERT INTO directory_probes(core,path,kind) VALUES('local','/vault','plain')",
            [],
        )?;
        assert_eq!(
            store.db.query_row(
                "SELECT instructions FROM manager_message_rules WHERE session='session:old'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "rules"
        );
        assert_eq!(
            store.db.query_row(
                "SELECT kind FROM directory_probes WHERE core='local' AND path='/vault'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "plain"
        );
        Ok(())
    }

    #[test]
    fn failed_launch_stops_migration_emits_deserializable_contract_event() -> Result<()> {
        use troupe_contract::{
            domain::{Activity, BlockedReason, Entity, Pane, PaneState},
            ids::{PaneId, SessionId, ShortId, WorktreeId},
        };
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE failed_launch_stops"))
            .context("failed_launch_stops migration missing")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        let pane = Pane {
            id: PaneId("pane:rd".into()),
            short_id: ShortId("a".into()),
            session_id: SessionId("session:1".into()),
            worktree_id: WorktreeId("wt:1".into()),
            name: "rd".into(),
            machine_id: MachineId("machine:rd".into()),
            terminal: None,
            role: None,
            state: PaneState::Known {
                activity: Activity::Idle,
            },
            last_screen: None,
            current_cli_session: None,
            handoff_history: vec![],
            dispatch: None,
            current_profile_id: None,
            automatic_model: true,
            transfer_progress: None,
            seen_at: None,
        };
        db.execute(
            "INSERT INTO runtime_entities(id,kind,value) VALUES(?1,'pane',?2)",
            params![pane.id.0, serde_json::to_string(&pane)?],
        )?;
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,started_ms,delivery,launch_error,launch_generation)
             VALUES('pane:rd',2,1000,'stopping','first input failed',3)",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        let rows = db
            .prepare("SELECT event FROM events ORDER BY sequence")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert!(!rows.is_empty());
        let events: Vec<Event> = rows
            .iter()
            .map(|raw| serde_json::from_str::<Event>(raw))
            .collect::<std::result::Result<_, _>>()?;
        assert!(events.iter().any(|event| matches!(
            event,
            Event::DomainChanged {
                change: Change::Upsert { entity },
            } if matches!(
                entity.as_ref(),
                Entity::Pane { value }
                    if value.id.0 == "pane:rd"
                        && matches!(
                            value.state,
                            PaneState::Known {
                                activity: Activity::Blocked {
                                    reason: BlockedReason::Error,
                                    ref message,
                                    ref actions,
                                    quota_exhausted: None,
                                }
                            } if message == "Stopping terminal after failed Role launch" && actions.is_empty()
                        )
            )
        )));
        Ok(())
    }

    fn upgrade_machine_resources(legacy_rows: &str) -> Result<Connection> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE managed_repository_caches"))
            .context("machine resources migration missing")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute_batch(legacy_rows)?;
        migrate(&mut db, before as i64)?;
        Ok(db)
    }

    #[test]
    fn machine_resources_cache_keys_scope_directories_to_each_machine() -> Result<()> {
        let db = upgrade_machine_resources("")?;
        let insert =
            "INSERT INTO managed_repository_caches(project,machine,directory) VALUES(?,?,?)";
        db.execute(insert, ["project:a", "machine:x", "/cache/a"])?;
        db.execute(insert, ["project:a", "machine:y", "/cache/a"])?;
        db.execute(insert, ["project:b", "machine:x", "/cache/b"])?;
        for duplicate in [
            ["project:a", "machine:x", "/cache/other"],
            ["project:c", "machine:x", "/cache/a"],
        ] {
            let error = db.execute(insert, duplicate).unwrap_err();
            assert_eq!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::ConstraintViolation)
            );
        }
        Ok(())
    }

    #[test]
    fn machine_resources_index_artifacts_and_clean_deleted_sessions() -> Result<()> {
        let db = upgrade_machine_resources(
            "INSERT INTO conversation_attachments(id,session,name,mime_type,kind,size_bytes,status,created_at) VALUES
             ('attachment:file','session:007','notes.txt','text/plain','file',42,'ready',15),
             ('attachment:partial','session:007','upload.txt','text/plain','file',12,'uploading',16),
             ('attachment:sync','session:007','sync.txt','text/plain','file',12,'syncing',17),
             ('attachment:gone','session:007','delete.txt','text/plain','file',12,'deleting',18);",
        )?;
        db.execute_batch(
            r#"INSERT INTO runtime_entities(id,kind,value) VALUES
               ('session:007','session','{"managerMachineId":"machine:a"}'),
               ('session:008','session','{"managerMachineId":"machine:b"}');
               INSERT INTO session_artifact_files(session,name,kind,control_path,size_bytes,updated_at) VALUES
               ('session:007','task.md','task','sessions/007/task.md',20,21),
               ('session:007','result-rd.md','result','sessions/007/result-rd.md',30,31),
               ('session:007','handoff.md','handoff','sessions/007/handoff.md',40,41),
               ('session:008','task.md','task','sessions/008/task.md',80,81);"#,
        )?;
        let mut artifacts = db.prepare(
            "SELECT artifact_id,kind,control_path,size_bytes,updated_at FROM session_artifacts
             WHERE session='session:007' ORDER BY artifact_id",
        )?;
        let mut rows = artifacts.query([])?;
        for (id, kind, path, size, updated) in [
            (
                "attachment:file",
                "attachment",
                "attachments/007/attachment:file",
                42,
                15,
            ),
            ("handoff.md", "handoff", "sessions/007/handoff.md", 40, 41),
            (
                "result-rd.md",
                "result",
                "sessions/007/result-rd.md",
                30,
                31,
            ),
            ("task.md", "task", "sessions/007/task.md", 20, 21),
        ] {
            let row = rows.next()?.context("missing session artifact")?;
            assert_eq!(row.get::<_, String>(0)?, id);
            assert_eq!(row.get::<_, String>(1)?, kind);
            assert_eq!(row.get::<_, String>(2)?, path);
            assert_eq!(row.get::<_, i64>(3)?, size);
            assert_eq!(row.get::<_, i64>(4)?, updated);
        }
        assert!(rows.next()?.is_none());
        let metadata_counts = |session: &str| {
            db.query_row(
                "SELECT (SELECT count(*) FROM session_machine_history WHERE session=?1),
                        (SELECT count(*) FROM session_artifact_files WHERE session=?1)",
                [session],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
        };
        assert_eq!(metadata_counts("session:007")?, (1, 3));
        db.execute("DELETE FROM runtime_entities WHERE id='session:007'", [])?;
        assert_eq!(metadata_counts("session:007")?, (0, 0));
        assert_eq!(metadata_counts("session:008")?, (1, 1));
        Ok(())
    }

    #[test]
    fn machine_resources_keep_checkouts_until_worktree_and_last_debt_are_gone() -> Result<()> {
        let db = upgrade_machine_resources(
            "INSERT INTO runtime_entities(id,kind,value) VALUES
             ('wt:clean','worktree','{}'),('wt:owed','worktree','{}'),('wt:active','worktree','{}');
             INSERT INTO archive_debts(worktree,machine,core,action,payload) VALUES
             ('wt:owed','machine:x','x','remove','{}'),('wt:owed','machine:y','y','remove','{}'),
             ('wt:active','machine:x','x','remove','{}');",
        )?;
        db.execute_batch(
            "INSERT INTO pane_machine_checkouts(worktree,pane,machine,repository,directory) VALUES
             ('wt:clean','pane:a','machine:x','/repo','/a'),
             ('wt:owed','pane:b','machine:y','/repo','/b'),
             ('wt:active','pane:c','machine:x','/repo','/c')",
        )?;
        let checkouts = || -> rusqlite::Result<Vec<String>> {
            db.prepare("SELECT worktree FROM pane_machine_checkouts ORDER BY worktree")?
                .query_map([], |row| row.get(0))?
                .collect()
        };
        assert_eq!(checkouts()?, ["wt:active", "wt:clean", "wt:owed"]);
        db.execute(
            "DELETE FROM runtime_entities WHERE id IN ('wt:clean','wt:owed')",
            [],
        )?;
        assert_eq!(checkouts()?, ["wt:active", "wt:owed"]);
        db.execute("DELETE FROM archive_debts WHERE machine='machine:x'", [])?;
        assert_eq!(checkouts()?, ["wt:active", "wt:owed"]);
        db.execute("DELETE FROM archive_debts WHERE worktree='wt:owed'", [])?;
        assert_eq!(checkouts()?, ["wt:active"]);
        Ok(())
    }

    #[test]
    fn upgrade_adds_launch_flags_columns_and_preserves_legacy_rows() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("ADD COLUMN hook_cli"))
            .context("missing launch flags migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,profile_index,started_ms) VALUES('pane:legacy',1,0,100)",
            [],
        )?;
        db.execute(
            "INSERT INTO manager_clis(session,cli) VALUES('session:legacy','codex')",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        let pane_row: (Option<String>, Option<String>) = db.query_row(
            "SELECT hook_cli,hook_flags FROM pane_launches WHERE pane='pane:legacy'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(pane_row, (None, None));
        let manager_flags: String = db.query_row(
            "SELECT flags FROM manager_clis WHERE session='session:legacy'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(manager_flags, "[]");
        db.execute(
            "INSERT INTO pane_launches(pane,attempt,hook_cli,hook_flags) VALUES('pane:new',1,'codex','[\"-p\",\"custom\"]')",
            [],
        )?;
        db.execute(
            "INSERT INTO manager_clis(session,cli,flags) VALUES('session:new','codex','[\"-p\",\"custom\"]')",
            [],
        )?;
        let new_pane: (Option<String>, Option<String>) = db.query_row(
            "SELECT hook_cli,hook_flags FROM pane_launches WHERE pane='pane:new'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(
            new_pane,
            (Some("codex".into()), Some("[\"-p\",\"custom\"]".into()))
        );
        let new_manager: String = db.query_row(
            "SELECT flags FROM manager_clis WHERE session='session:new'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(new_manager, "[\"-p\",\"custom\"]");
        Ok(())
    }

    #[test]
    fn upgrade_adds_skill_conflict_overrides_and_preserves_installs() -> Result<()> {
        let before = MIGRATIONS
            .iter()
            .position(|sql| sql.contains("CREATE TABLE skill_conflict_overrides"))
            .context("missing skill_conflict_overrides migration")?;
        let mut db = Connection::open_in_memory()?;
        for sql in &MIGRATIONS[..before] {
            db.execute_batch(sql)?;
        }
        db.execute(
            "INSERT INTO skill_installs(machine,skill,revision,claude,codex,agy) VALUES('machine:worker','implement','rev1',1,1,0)",
            [],
        )?;
        migrate(&mut db, before as i64)?;
        let existing: (String, i64, i64, i64) = db.query_row(
            "SELECT revision,claude,codex,agy FROM skill_installs WHERE machine='machine:worker' AND skill='implement'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        assert_eq!(existing, ("rev1".into(), 1, 1, 0));
        db.execute(
            "INSERT INTO skill_conflict_overrides(machine,skill,mode) VALUES('machine:worker','implement','keep_local')",
            [],
        )?;
        db.execute(
            "INSERT INTO skill_conflict_overrides(machine,skill,mode) VALUES('machine:worker','deploy','sync_global')",
            [],
        )?;
        let invalid = db.execute(
            "INSERT INTO skill_conflict_overrides(machine,skill,mode) VALUES('machine:worker','bad','unknown')",
            [],
        );
        assert!(invalid.is_err());
        let mode: String = db.query_row(
            "SELECT mode FROM skill_conflict_overrides WHERE machine='machine:worker' AND skill='implement'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(mode, "keep_local");
        Ok(())
    }
}
