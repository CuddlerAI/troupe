CREATE TABLE managed_repository_caches(
    project TEXT NOT NULL, machine TEXT NOT NULL, directory TEXT NOT NULL,
    PRIMARY KEY(project,machine), UNIQUE(machine,directory)
);

CREATE TABLE session_machine_history(
    position INTEGER PRIMARY KEY, session TEXT NOT NULL, machine TEXT NOT NULL,
    recorded_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX session_machine_changes ON session_machine_history(session,position);
CREATE TRIGGER record_initial_manager_machine AFTER INSERT ON runtime_entities
WHEN NEW.kind='session' AND json_extract(NEW.value,'$.managerMachineId') IS NOT NULL
BEGIN
    INSERT INTO session_machine_history(session,machine)
    VALUES(NEW.id,json_extract(NEW.value,'$.managerMachineId'));
END;
CREATE TRIGGER record_manager_machine_change AFTER UPDATE OF value ON runtime_entities
WHEN NEW.kind='session' AND json_extract(NEW.value,'$.managerMachineId') IS NOT NULL
    AND json_extract(OLD.value,'$.managerMachineId') IS NOT json_extract(NEW.value,'$.managerMachineId')
BEGIN
    INSERT INTO session_machine_history(session,machine)
    VALUES(NEW.id,json_extract(NEW.value,'$.managerMachineId'));
END;

CREATE TEMP TABLE old_session_machines AS
SELECT s.id, coalesce(
    json_extract(s.value,'$.managerTerminal.machineId'),
    (SELECT json_extract(w.value,'$.primaryMachineId')
     FROM preparations p JOIN runtime_entities w ON w.id=p.id AND w.kind='worktree'
     WHERE p.session=s.id AND json_extract(p.plan,'$.core')=l.machine)
) AS machine
FROM runtime_entities s LEFT JOIN session_locations l ON l.id=s.id
WHERE s.kind='session' AND json_extract(s.value,'$.managerMachineId') IS NULL;
UPDATE runtime_entities SET value=json_set(value,'$.managerMachineId',old.machine)
FROM old_session_machines old WHERE runtime_entities.id=old.id AND old.machine IS NOT NULL;
INSERT INTO events(event,created)
SELECT json_object('kind','domainChanged','change',json_object('operation','upsert',
       'entity',json_object('resource','session','value',json(s.value)))),unixepoch()
FROM old_session_machines old JOIN runtime_entities s ON s.id=old.id WHERE old.machine IS NOT NULL;
DROP TABLE old_session_machines;

CREATE TABLE worktree_machine_plans(
    worktree TEXT NOT NULL, machine TEXT, session TEXT NOT NULL,
    is_primary INTEGER NOT NULL DEFAULT 0 CHECK(is_primary IN (0,1)),
    repository_source TEXT NOT NULL DEFAULT 'registered' CHECK(repository_source IN ('registered','managed')),
    plan TEXT NOT NULL, request_id TEXT, attempt INTEGER NOT NULL DEFAULT 1,
    terminal_failed INTEGER NOT NULL DEFAULT 0, status_ready INTEGER NOT NULL DEFAULT 0, idle_since INTEGER,
    prepare_executed INTEGER NOT NULL DEFAULT 0 CHECK(prepare_executed IN (0,1)),
    PRIMARY KEY(worktree,machine), CHECK(machine IS NOT NULL OR is_primary=1)
);
CREATE UNIQUE INDEX worktree_primary_plan ON worktree_machine_plans(worktree) WHERE is_primary=1;
CREATE UNIQUE INDEX session_primary_plan ON worktree_machine_plans(session) WHERE is_primary=1;
INSERT INTO worktree_machine_plans(worktree,machine,session,is_primary,plan,request_id,attempt,
    terminal_failed,status_ready,idle_since,prepare_executed)
SELECT p.id,json_extract(w.value,'$.primaryMachineId'),p.session,1,p.plan,p.request_id,p.attempt,
    p.terminal_failed,p.status_ready,p.idle_since,
    ((p.status_ready=1 AND json_extract(p.plan,'$.command') IS NOT NULL) OR EXISTS(
        SELECT 1 FROM worktree_resources r WHERE r.worktree=p.id AND r.kind='project'))
FROM preparations p LEFT JOIN runtime_entities w ON w.id=p.id AND w.kind='worktree';
DROP TABLE preparations;
CREATE VIEW preparations AS
SELECT worktree AS id,session,plan,request_id,attempt,terminal_failed,status_ready,idle_since
FROM worktree_machine_plans WHERE is_primary=1;
CREATE TRIGGER update_primary_plan INSTEAD OF UPDATE ON preparations
BEGIN
    UPDATE worktree_machine_plans SET plan=NEW.plan,attempt=NEW.attempt,terminal_failed=NEW.terminal_failed,
        prepare_executed=prepare_executed OR (OLD.status_ready=0 AND NEW.status_ready=1 AND json_extract(NEW.plan,'$.command') IS NOT NULL),
        status_ready=NEW.status_ready,idle_since=NEW.idle_since WHERE worktree=OLD.id AND is_primary=1;
END;
CREATE TRIGGER remove_worktree_plans INSTEAD OF DELETE ON preparations
BEGIN DELETE FROM worktree_machine_plans WHERE worktree=OLD.id; END;

CREATE TABLE pane_machine_checkouts(
    worktree TEXT NOT NULL, pane TEXT NOT NULL, machine TEXT NOT NULL, repository TEXT NOT NULL,
    directory TEXT NOT NULL, branch TEXT,
    PRIMARY KEY(worktree,pane,machine,directory)
);
CREATE INDEX checkouts_by_machine ON pane_machine_checkouts(machine,directory);

CREATE VIEW recorded_pane_checkouts AS
WITH planned AS (
    SELECT p.worktree, e.id AS pane, p.machine, json_extract(p.plan,'$.repository') AS repository,
        rtrim(json_extract(p.plan,'$.root'),'/') || '/' || a.value || '-' ||
            json_extract(p.plan,'$.number') || '-' || json_extract(p.plan,'$.name') AS directory,
        'troupe/' || a.value || '/' || json_extract(p.plan,'$.number') || '-' ||
            json_extract(p.plan,'$.name') AS branch
    FROM worktree_machine_plans p JOIN json_each(p.plan,'$.agents') a
    JOIN runtime_entities e ON e.kind='pane' AND json_extract(e.value,'$.worktreeId')=p.worktree
        AND json_extract(e.value,'$.role.agent')=a.value
    WHERE p.is_primary=1 AND p.machine IS NOT NULL AND json_extract(p.plan,'$.repository') IS NOT NULL
        AND coalesce(json_extract(p.plan,'$.plain_directory'),0)=0
)
SELECT p.worktree,p.pane,p.machine,p.repository,p.directory,b.value AS branch
FROM planned p JOIN worktree_resources r ON r.worktree=p.worktree AND r.kind='gitWorktree' AND r.value=p.directory
LEFT JOIN worktree_resources b ON b.worktree=p.worktree AND b.kind='branch' AND b.value=p.branch;
INSERT OR IGNORE INTO pane_machine_checkouts(worktree,pane,machine,repository,directory,branch)
SELECT worktree,pane,machine,repository,directory,branch FROM recorded_pane_checkouts;

INSERT OR IGNORE INTO pane_machine_checkouts(worktree,pane,machine,repository,directory)
SELECT r.worktree,json_extract(r.value,'$.pane'),p.machine,json_extract(p.plan,'$.repository'),g.value
FROM worktree_resources r JOIN worktree_resources g ON g.worktree=r.worktree AND g.kind='gitWorktree'
    AND g.value=json_extract(r.value,'$.path')
JOIN worktree_machine_plans p ON p.worktree=r.worktree AND p.is_primary=1
WHERE r.kind='reviewWorktree' AND json_extract(r.value,'$.pane') IS NOT NULL
    AND p.machine IS NOT NULL AND json_extract(p.plan,'$.repository') IS NOT NULL;
WITH RECURSIVE review_paths(worktree,pane,path,name) AS (
    SELECT worktree,json_extract(value,'$.pane'),json_extract(value,'$.path'),json_extract(value,'$.path')
    FROM worktree_resources WHERE kind='reviewWorktree'
    UNION ALL
    SELECT worktree,pane,path,substr(name,instr(name,'/')+1)
    FROM review_paths WHERE instr(name,'/')>0
), checkout_names(worktree,pane,path,name) AS (
    SELECT worktree,pane,path,name FROM review_paths WHERE name<>'' AND instr(name,'/')=0
    UNION ALL
    SELECT p.worktree,e.id,NULL,json_extract(e.value,'$.name') || '-' || json_extract(p.plan,'$.number') ||
        '-pr' || json_extract(d.review,'$.number') || '-move'
    FROM worktree_machine_plans p JOIN runtime_entities e ON e.kind='pane' AND json_extract(e.value,'$.worktreeId')=p.worktree
    JOIN manager_dispatches d ON d.pane=e.id AND d.status='sent' AND d.review IS NOT NULL
    WHERE p.is_primary=1
), candidates AS (
    SELECT g.rowid AS resource,g.worktree,r.pane,g.value,
        dense_rank() OVER (PARTITION BY g.rowid ORDER BY coalesce(r.path=json_extract(g.value,'$.path'),0) DESC) AS priority
    FROM worktree_resources g JOIN checkout_names r ON r.worktree=g.worktree
        AND substr(json_extract(g.value,'$.path'),-length(r.name)-1)='/'||r.name
    WHERE g.kind='remoteGitWorktree' AND r.pane IS NOT NULL AND json_extract(g.value,'$.machine') IS NOT NULL
        AND json_extract(g.value,'$.repository') IS NOT NULL AND json_extract(g.value,'$.path') IS NOT NULL
)
INSERT OR IGNORE INTO pane_machine_checkouts(worktree,pane,machine,repository,directory)
SELECT worktree,min(pane),json_extract(value,'$.machine'),json_extract(value,'$.repository'),json_extract(value,'$.path')
FROM candidates WHERE priority=1 GROUP BY resource HAVING count(DISTINCT pane)=1;

CREATE TABLE session_artifact_files(
    session TEXT NOT NULL, name TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('task','result','handoff')),
    control_path TEXT NOT NULL, size_bytes INTEGER NOT NULL CHECK(size_bytes>=0),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()), PRIMARY KEY(session,name)
);
CREATE VIEW session_artifacts AS
SELECT session, name AS artifact_id, kind, control_path, size_bytes, updated_at FROM session_artifact_files
UNION ALL SELECT session,id,'attachment','attachments/' || substr(session,9) || '/' || id,size_bytes,created_at
FROM conversation_attachments WHERE status='ready';

CREATE TRIGGER forget_session_metadata AFTER DELETE ON runtime_entities WHEN OLD.kind='session'
BEGIN
    DELETE FROM session_machine_history WHERE session=OLD.id;
    DELETE FROM session_artifact_files WHERE session=OLD.id;
END;
CREATE TRIGGER forget_worktree_checkouts AFTER DELETE ON runtime_entities WHEN OLD.kind='worktree'
    AND NOT EXISTS (SELECT 1 FROM archive_debts WHERE worktree=OLD.id)
BEGIN DELETE FROM pane_machine_checkouts WHERE worktree=OLD.id; END;
CREATE TRIGGER forget_settled_checkouts AFTER DELETE ON archive_debts
WHEN NOT EXISTS (SELECT 1 FROM runtime_entities WHERE id=OLD.worktree)
    AND NOT EXISTS (SELECT 1 FROM archive_debts WHERE worktree=OLD.worktree)
BEGIN DELETE FROM pane_machine_checkouts WHERE worktree=OLD.worktree; END;
