use serde_json::json;
use troupe_contract::domain::ArchiveProgress;
use troupe_contract::events::ResumeResult;
use troupe_contract::params::ArchiveRequest;

#[test]
fn older_archive_snapshots_and_id_only_requests_keep_their_wire_shape() {
    let blocked = json!({"status":"blocked","step":"checkDirectories","reason":"busy","waitingMachineId":null});
    let progress: ArchiveProgress = serde_json::from_value(blocked.clone()).unwrap();
    assert_eq!(serde_json::to_value(progress).unwrap(), blocked);
    let id = json!({"id":"wt:one"});
    let request: ArchiveRequest = serde_json::from_value(id.clone()).unwrap();
    assert_eq!(serde_json::to_value(request).unwrap(), id);
}

#[test]
fn retained_window_carries_numbered_events_in_wire_order() {
    let wire = json!({
        "mode": "delta", "latest": "9007199254740994",
        "events": [{
            "sequence": "9007199254740994",
            "event": { "kind": "machineConnection", "machineId": "machine:desktop", "status": "offline" }
        }]
    });
    let decoded: ResumeResult = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
}

#[test]
fn expired_cursor_can_replace_all_collections_at_one_watermark() {
    let wire = json!({
        "mode": "snapshot", "latest": "42",
        "snapshot": {
            "projects": [], "projectTerminals": [], "managers": [], "sessions": [], "worktrees": [], "panes": [],
            "machines": [], "teams": [], "roles": [], "cliProfiles": [], "skillPacks": [], "skillPackImports": [],
            "machineProfiles": [], "plugins": [], "unrecognizedTerminals": [], "archives": [],
            "builtInGuides": []
        }
    });
    let mut legacy = wire.clone();
    legacy["snapshot"]
        .as_object_mut()
        .unwrap()
        .remove("projectTerminals");
    legacy["snapshot"]
        .as_object_mut()
        .unwrap()
        .remove("skillPackImports");
    legacy["snapshot"]
        .as_object_mut()
        .unwrap()
        .remove("builtInGuides");
    let restored: ResumeResult = serde_json::from_value(legacy).unwrap();
    assert_eq!(serde_json::to_value(restored).unwrap(), wire);
    let decoded: ResumeResult = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
}
