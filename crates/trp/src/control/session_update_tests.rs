use super::*;
use crate::config::Kind;
use std::{
    future::Future,
    pin::Pin,
    task::{Context as TaskContext, Waker},
};

const SESSION: &str = "session:draft";

struct Draft {
    _dir: tempfile::TempDir,
    state: Shared,
    original_team: Value,
    new_team: Value,
    manager_short: String,
    start: crate::hc::Entry,
}

impl Draft {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::control::test_state(dir.path()).unwrap();
        let mut s = state.borrow_mut();
        s.read_config().unwrap();
        let mut create =
            |kind, config: Value| s.accepted.run(kind, "create", &config).unwrap()["id"].clone();
        let project = create(
            Kind::Project,
            json!({
                "name":"Example", "primaryMachineId":"machine:local",
                "repositories":[{"machineId":"machine:local", "path":dir.path()}]
            }),
        );
        let profile = create(
            Kind::CliProfile,
            json!({"name":"Codex","cli":"codex","model":"fixture","flags":[]}),
        );
        let original_team = create(
            Kind::Team,
            json!({"projectId":project,"config":{"name":"Initial","roles":[]}}),
        );
        let new_team = create(
            Kind::Team,
            json!({"projectId":project,"config":{"name":"Replacement","roles":[]}}),
        );
        let manager = create(
            Kind::Manager,
            json!({"projectId":project,"config":{
                "name":"Manager","scope":"","defaultTeamId":original_team,"cliOrder":[profile],"handbook":""
            }}),
        );
        let tx = s.store.db.transaction().unwrap();
        let short =
            channels::allocate(&tx, channels::Owner::Manager(&SessionId(SESSION.into()))).unwrap();
        let [_, (_, token), (_, control_id)] = channels::launch(&tx, &short, None).unwrap();
        let session: Session = serde_json::from_value(json!({
            "id":SESSION,"name":"Draft","managerId":manager,"teamId":original_team,
            "phase":"draft","managerShortId":short,"conversationState":{"kind":"stopped"},
            "managerState":{"kind":"closed"},"cliSessions":[]
        }))
        .unwrap();
        store::put(&tx, "session", SESSION, &session).unwrap();
        tx.execute(
            "INSERT INTO session_locations(id,project,machine,directory,control_id) VALUES(?,?,?,?,?)",
            params![
                SESSION,
                project.as_str().unwrap(),
                "local",
                "/runs/Example/draft",
                control_id
            ],
        )
        .unwrap();
        tx.commit().unwrap();
        drop(s);
        let start = serde_json::from_value(json!({"seq":1,"kind":"request","token":token,
            "requestId":"start","data":{"method":"worktree.start","input":{"name":"work"}}}))
        .unwrap();
        Self {
            _dir: dir,
            state,
            original_team,
            new_team,
            manager_short: short.0,
            start,
        }
    }

    async fn edit(&self, config: Value) -> Result<Value, Fault> {
        request(
            &self.state,
            "session.update",
            json!({"id":SESSION,"config":config}),
        )
        .await
    }

    async fn get(&self) -> Value {
        request(&self.state, "session.get", json!({"id":SESSION}))
            .await
            .unwrap()
    }
}

fn enqueue(request: Pin<&mut impl Future>) {
    assert!(
        request
            .poll(&mut TaskContext::from_waker(Waker::noop()))
            .is_pending()
    );
}

#[tokio::test]
async fn project_close_and_delete_reject_every_unarchived_phase_by_manager_or_location() {
    for by_manager in [true, false] {
        let draft = Draft::new();
        let manager = draft.get().await["managerId"].clone();
        let id = draft
            .state
            .borrow()
            .accepted
            .manager(manager.as_str().unwrap())
            .unwrap()
            .project_id;
        if by_manager {
            draft
                .state
                .borrow()
                .store
                .db
                .execute("DELETE FROM session_locations WHERE id=?", [SESSION])
                .unwrap();
        } else {
            draft
                .state
                .borrow_mut()
                .accepted
                .run(Kind::Manager, "delete", &json!({"id":manager}))
                .unwrap();
        }
        for phase in ["draft", "executing", "abandoning", "delivered"] {
            draft
                .state
                .borrow()
                .store
                .db
                .execute(
                    "UPDATE runtime_entities SET value=json_set(value,'$.phase',?) WHERE id=?",
                    [phase, SESSION],
                )
                .unwrap();
            for method in ["project.close", "project.delete"] {
                let error = request(&draft.state, method, json!({"id":id}))
                    .await
                    .unwrap_err();
                assert_eq!(error.code, -32602);
                assert!(
                    error.message.contains("unarchived"),
                    "{method} {phase}: {error:?}"
                );
            }
            assert_eq!(draft.get().await["phase"], phase);
            assert!(!draft.state.borrow().accepted.project(&id.0).unwrap().closed);
        }
    }
}

#[tokio::test]
async fn project_operations_serialize_with_session_creation_and_recheck_after_waiting() {
    let draft = Draft::new();
    let manager = draft.get().await["managerId"].clone();
    let id = draft
        .state
        .borrow()
        .accepted
        .manager(manager.as_str().unwrap())
        .unwrap()
        .project_id;
    draft
        .state
        .borrow()
        .store
        .db
        .execute("DELETE FROM session_locations WHERE id=?", [SESSION])
        .unwrap();
    request(&draft.state, "session.archive", json!({"id":SESSION}))
        .await
        .unwrap();
    let lock = draft.state.borrow().session_operations.for_project(&id);
    let guard = lock.lock().await;
    let change = |method| request(&draft.state, method, json!({"id":id}));
    let create = || {
        request(
            &draft.state,
            "session.create",
            json!({"managerId":manager,"name":"waiting"}),
        )
    };
    let mut close = std::pin::pin!(change("project.close"));
    let mut closed = std::pin::pin!(create());
    let mut shell = std::pin::pin!(request(
        &draft.state,
        "projectTerminal.create",
        json!({"projectId":id}),
    ));
    let mut reopen = std::pin::pin!(change("project.reopen"));
    let mut delete = std::pin::pin!(change("project.delete"));
    let mut deleted = std::pin::pin!(create());
    enqueue(close.as_mut());
    enqueue(closed.as_mut());
    enqueue(shell.as_mut());
    enqueue(reopen.as_mut());
    enqueue(delete.as_mut());
    enqueue(deleted.as_mut());
    drop(guard);
    assert_eq!(close.await.unwrap()["closed"], true);
    assert!(closed.await.unwrap_err().message.contains("Reopen"));
    assert!(shell.await.unwrap_err().message.contains("Reopen"));
    assert!(reopen.await.unwrap().get("closed").is_none());
    assert!(delete.await.unwrap().is_null());
    assert_eq!(deleted.await.unwrap_err().code, -32004);
}

#[tokio::test]
async fn concurrent_session_patches_preserve_name_and_team() {
    let draft = Draft::new();
    let lock = draft
        .state
        .borrow()
        .session_operations
        .for_manager(&draft.manager_short);
    let guard = lock.lock().await;
    let mut rename = std::pin::pin!(draft.edit(json!({"name":"Renamed"})));
    let mut switch = std::pin::pin!(draft.edit(json!({"teamId":draft.new_team})));
    enqueue(rename.as_mut());
    enqueue(switch.as_mut());
    drop(guard);
    let (rename, switch) = tokio::join!(rename, switch);
    assert_eq!(rename.unwrap()["teamId"], draft.original_team);
    assert_eq!(switch.unwrap()["name"], "Renamed");
    assert_eq!(draft.get().await["teamId"], draft.new_team);
    let empty = draft.edit(json!({})).await.unwrap_err();
    assert_eq!(empty.code, -32602);
    let legacy = draft
        .edit(json!({"name":"Both","teamId":draft.original_team}))
        .await
        .unwrap();
    assert_eq!(legacy["name"], "Both");
    assert_eq!(legacy["teamId"], draft.original_team);
}

#[tokio::test]
async fn manager_start_and_draft_team_update_freeze_the_team_in_lock_order() {
    let local = tokio::task::LocalSet::new();
    let _local = local.enter();
    for start_first in [true, false] {
        let draft = Draft::new();
        let lock = draft
            .state
            .borrow()
            .session_operations
            .for_manager(&draft.manager_short);
        let guard = lock.lock().await;
        let mut switch = std::pin::pin!(draft.edit(json!({"teamId":draft.new_team})));
        let mut start = std::pin::pin!(manager_command(
            &draft.state,
            &draft.manager_short,
            "",
            &draft.start
        ));
        if start_first {
            enqueue(start.as_mut());
            enqueue(switch.as_mut());
        } else {
            enqueue(switch.as_mut());
            enqueue(start.as_mut());
        }
        drop(guard);
        let (started, switched) = tokio::join!(start, switch);
        assert!(started["error"].is_null(), "{started}");
        let expected = if start_first {
            assert_eq!(switched.unwrap_err().code, -32602);
            &draft.original_team
        } else {
            assert_eq!(switched.unwrap()["phase"], "draft");
            &draft.new_team
        };
        let worktree = request(
            &draft.state,
            "worktree.get",
            json!({"id":started["result"]}),
        )
        .await
        .unwrap();
        assert_eq!(&worktree["frozenTeam"]["team"]["id"], expected);
        assert_eq!(&draft.get().await["teamId"], expected);
        let legacy = draft
            .edit(json!({"name":"Running","teamId":expected}))
            .await
            .unwrap();
        assert_eq!(legacy["name"], "Running");
    }
}

#[tokio::test]
async fn team_only_patch_queued_after_start_rejects_even_the_frozen_team() {
    let local = tokio::task::LocalSet::new();
    let _local = local.enter();
    let mut draft = Draft::new();
    draft.start.data["input"]["team"] = draft.new_team.clone();
    let lock = draft
        .state
        .borrow()
        .session_operations
        .for_manager(&draft.manager_short);
    let guard = lock.lock().await;
    let mut start = std::pin::pin!(manager_command(
        &draft.state,
        &draft.manager_short,
        "",
        &draft.start
    ));
    let mut switch = std::pin::pin!(draft.edit(json!({"teamId":draft.new_team})));
    enqueue(start.as_mut());
    enqueue(switch.as_mut());
    drop(guard);
    let started = start.await;
    assert!(started["error"].is_null(), "{started}");
    assert_eq!(draft.get().await["teamId"], draft.new_team);
    let before = draft.state.borrow().store.latest().unwrap();
    let rejected = switch
        .await
        .expect_err("a team-only patch must require an unbound Draft Session");
    assert_eq!(rejected.code, -32602);
    assert_eq!(
        draft.state.borrow().store.latest().unwrap(),
        before,
        "a rejected team-only patch must not publish a Session change"
    );
    let renamed = draft
        .edit(json!({"name":"Renamed","teamId":draft.new_team}))
        .await
        .unwrap();
    assert_eq!(renamed["name"], "Renamed");
    assert_eq!(renamed["teamId"], draft.new_team);
}

#[tokio::test]
async fn manager_can_register_a_draft_item_and_replay_the_operation() {
    let draft = Draft::new();
    let mut entry = draft.start.clone();
    entry.data = json!({"method":"item.create","input":{
        "itemId":"experiment","operationId":"plan-round","title":"First round","expectedVersion":0
    }});
    let submit = || manager_command(&draft.state, &draft.manager_short, "", &entry);
    let first = submit().await;
    assert_eq!(first["result"]["state"], "planned", "{first}");
    assert_eq!(submit().await, first);

    let db = &draft.state.borrow().store.db;
    let (rev, summary) = crate::board::latest(db, &SessionId(SESSION.into())).unwrap();
    assert_eq!((rev, summary.total_count), (1, 1));
}

#[tokio::test]
async fn manager_prompt_requires_a_bound_and_prepared_worktree_before_spawning() {
    let local = tokio::task::LocalSet::new();
    let _local = local.enter();
    let draft = Draft::new();
    let mut entry = draft.start.clone();
    entry.data = json!({"method":"agent.prompt","input":{"agent":"rd","text":"work"}});
    entry.request_id = Some("prompt".into());
    let prompt = || manager_command(&draft.state, &draft.manager_short, "", &entry);
    let unbound = prompt().await;
    assert_eq!(
        unbound["error"]["message"],
        "Current Session has no Worktree yet"
    );
    let started = manager_command(&draft.state, &draft.manager_short, "", &draft.start).await;
    assert!(started["result"].is_string(), "{started}");
    let preparing = prompt().await;
    assert_eq!(
        preparing["error"]["message"],
        "Finish Worktree setup before adding a Pane"
    );
    assert!(
        store::list::<Pane>(&draft.state.borrow().store.db, "pane")
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn rewind_locks_before_validation_and_rejects_without_flushing_or_publishing() -> Result<()> {
    let draft = Draft::new();
    let state = &draft.state;
    let original = draft.get().await;
    let entry = json!({"sessionId":SESSION,"turnId":"t","createdAt":"now","id":"target","content":{"kind":"user","text":"original"}});
    {
        let s = state.borrow();
        let db = &s.store.db;
        let mut manager = entry.clone();
        manager["content"] = json!({"kind":"manager","text":"answer","options":[]});
        manager["id"] = "answer".into();
        db.execute(
            "INSERT INTO conversation_entries(session,entry) VALUES(?,?),(?,?),('another',?)",
            params![
                SESSION,
                entry.to_string(),
                SESSION,
                manager.to_string(),
                json!({"id":"different"}).to_string()
            ],
        )?;
        db.execute(
            "INSERT INTO pending_manager_inputs(session,entry) VALUES(?,?)",
            params![SESSION, entry.to_string()],
        )?;
    }
    let input = json!({"sessionId":SESSION,"entryId":"target","text":"replacement"});
    let lock = state
        .borrow()
        .session_operations
        .for_manager(&draft.manager_short);
    let guard = lock.lock().await;
    let mut pending = std::pin::pin!(request(state, "conversation.editAndResend", input.clone()));
    enqueue(pending.as_mut());
    drop(guard);
    let before = state.borrow().store.db.total_changes();
    let changes = state.borrow().changes.subscribe();
    assert_eq!(pending.await.unwrap_err().code, -32602);
    for (key, value) in [
        ("entryId", json!("absent")),
        ("entryId", json!("answer")),
        ("entryId", json!("different")),
        ("text", json!("  \n ")),
        ("attachmentIds", json!(["foreign"])),
        ("attachmentIds", json!(["1", "2", "3", "4", "5", "6"])),
    ] {
        let mut invalid = input.clone();
        invalid[key] = value;
        assert_eq!(
            request(state, "conversation.editAndResend", invalid)
                .await
                .unwrap_err()
                .code,
            -32602
        );
    }
    assert_eq!(state.borrow().store.db.total_changes(), before);
    for (key, value, reason) in [
        ("phase", json!("archived"), "read-only"),
        (
            "managerState",
            json!({"kind":"unknown","reason":"startup","lastKnown":null,"lastLines":[]}),
            "startup",
        ),
        (
            "managerState",
            json!({"kind":"switching","from":"old","to":"new","cause":"manual"}),
            "switching",
        ),
        ("conversationState", json!({"kind":"replying"}), "reply"),
        (
            "conversationState",
            json!({"kind":"terminalFallback","reason":"parse"}),
            "fallback",
        ),
    ] {
        let mut session = original.clone();
        session[key] = value;
        state.borrow().store.db.execute(
            "UPDATE runtime_entities SET value=? WHERE id=?",
            params![session.to_string(), SESSION],
        )?;
        let before = state.borrow().store.db.total_changes();
        let fault = request(state, "conversation.editAndResend", input.clone())
            .await
            .unwrap_err();
        assert_eq!(fault.code, -32602);
        assert!(fault.message.contains(reason), "{fault:?}");
        assert_eq!(state.borrow().store.db.total_changes(), before);
    }
    assert!(!changes.has_changed()?);
    Ok(())
}
