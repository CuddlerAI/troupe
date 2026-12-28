mod support;

use serde_json::{Value, json};
use std::{process::Command, time::Duration};
use support::Client;
use tempfile::TempDir;

fn run_trp(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_trp"))
        .args(args)
        .env_remove("HC_SOCKET")
        .env_remove("HC_SESSION")
        .env_remove("TROUPE_TOKEN")
        .env_remove("TROUPE_PANE")
        .output()
        .expect("run trp binary")
}

#[test]
fn trp_guide_cli_works_offline_and_validates_arguments() {
    let help = run_trp(&["--help"]);
    assert!(help.status.success());
    let help_text = String::from_utf8(help.stdout).unwrap();
    assert!(help_text.contains("trp guide list"));
    assert!(help_text.contains("trp guide get"));

    let list = run_trp(&["guide", "list", "--json"]);
    assert!(
        list.status.success(),
        "{}",
        String::from_utf8_lossy(&list.stderr)
    );
    let listed: Value = serde_json::from_slice(&list.stdout).unwrap();
    let topics: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["topic"].as_str().unwrap())
        .collect();
    assert_eq!(
        topics,
        vec![
            "manager-workflow",
            "worktree-lifecycle",
            "widget-dashboard",
            "handoff-and-recovery",
            "troupe-config",
        ]
    );

    let skill = run_trp(&["guide", "get", "troupe-config"]);
    assert!(skill.status.success());
    let instructions = String::from_utf8(skill.stdout).unwrap();
    for required in [
        "name: troupe-config",
        "trp project export-config init",
        "trp project export-config update",
        "trp project check-config",
        "trp guide get troupe-config --reference reconcile",
        "Never merge",
    ] {
        assert!(instructions.contains(required), "{required}");
    }

    let stub = run_trp(&["guide", "get", "worktree-lifecycle"]);
    assert!(stub.status.success());
    let stub_text = String::from_utf8(stub.stdout).unwrap();
    let stub_lines = stub_text.lines().count();
    assert!((40..=80).contains(&stub_lines), "stub_lines={stub_lines}");
    assert!(stub_text.contains("archive-checklist"));

    let bare_ref = run_trp(&[
        "guide",
        "get",
        "worktree-lifecycle",
        "--reference",
        "archive-checklist",
    ]);
    let path_ref = run_trp(&[
        "guide",
        "get",
        "worktree-lifecycle",
        "--reference",
        "references/archive-checklist.md",
    ]);
    assert!(bare_ref.status.success());
    assert!(path_ref.status.success());
    assert_eq!(bare_ref.stdout, path_ref.stdout);

    let refs = run_trp(&["guide", "get", "manager-workflow", "--references", "--json"]);
    assert!(refs.status.success());
    let refs_json: Value = serde_json::from_slice(&refs.stdout).unwrap();
    assert_eq!(refs_json["mode"], "references");
    assert_eq!(refs_json["references"].as_array().unwrap().len(), 2);

    let full = run_trp(&["guide", "get", "widget-dashboard", "--full", "--json"]);
    assert!(full.status.success());
    let full_json: Value = serde_json::from_slice(&full.stdout).unwrap();
    assert_eq!(full_json["mode"], "full");
    assert!(
        full_json["content"]
            .as_str()
            .unwrap()
            .contains("widget-schema-examples")
    );
    assert!(
        full_json["content"]
            .as_str()
            .unwrap()
            .contains("\"workingMode\": \"L2\"")
    );

    let bad_topic = run_trp(&["guide", "get", "no-such-topic"]);
    assert!(!bad_topic.status.success());
    let bad_topic_err = String::from_utf8_lossy(&bad_topic.stderr);
    assert!(bad_topic_err.contains("Unknown guide topic"));
    assert!(bad_topic_err.contains("manager-workflow"));

    let bad_ref = run_trp(&[
        "guide",
        "get",
        "handoff-and-recovery",
        "--reference",
        "does-not-exist",
    ]);
    assert!(!bad_ref.status.success());
    let bad_ref_err = String::from_utf8_lossy(&bad_ref.stderr);
    assert!(bad_ref_err.contains("Unknown reference"));
    assert!(bad_ref_err.contains("codex-isolated-skills"));
}

#[test]
fn control_plane_snapshot_exposes_complete_built_in_guides() {
    let dir = TempDir::new().unwrap();
    let _control = support::start_command_within(
        dir.path(),
        &mut support::command(dir.path()),
        Duration::from_secs(20),
    );
    let mut client = Client::connect(dir.path());
    client.handshake("guide-viewer", None);
    let reply = client.rpc("events.resume", json!({}));
    assert!(reply["error"].is_null(), "{reply}");
    let result = &reply["result"];
    assert_eq!(result["mode"], "snapshot");
    let guides = result["snapshot"]["builtInGuides"]
        .as_array()
        .expect("snapshot.builtInGuides array");
    assert_eq!(guides.len(), 5);

    let list_output = run_trp(&["guide", "list", "--json"]);
    assert!(list_output.status.success());
    let cli_list: Value = serde_json::from_slice(&list_output.stdout).unwrap();

    for (guide, cli_item) in guides.iter().zip(cli_list.as_array().unwrap()) {
        let topic = guide["topic"].as_str().unwrap();
        assert_eq!(guide["topic"], cli_item["topic"]);
        assert_eq!(guide["title"], cli_item["title"]);
        assert_eq!(guide["summary"], cli_item["summary"]);
        assert_eq!(guide["stubLines"], cli_item["stubLines"]);
        assert_eq!(guide["stubTokens"], cli_item["stubTokens"]);
        assert_eq!(guide["fullTokens"], cli_item["fullTokens"]);
        assert!(guide["stubContent"].as_str().is_some_and(|s| !s.is_empty()));

        let cli_full = run_trp(&["guide", "get", topic, "--full", "--json"]);
        assert!(cli_full.status.success());
        let full_json: Value = serde_json::from_slice(&cli_full.stdout).unwrap();
        assert_eq!(guide["stubContent"], full_json["stubContent"]);
        assert_eq!(guide["references"], full_json["references"]);
    }
}
