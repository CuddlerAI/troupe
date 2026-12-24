#[path = "../support/hosting.rs"]
mod fake;

use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const CI: &str = "builtin:ci-health";
const FIRST_PASS: &str = "builtin:pr-first-pass";
const CADENCE: &str = "builtin:pr-cadence";
const ISSUES: &str = "builtin:open-issues";

fn collect(bin: &Path, host: &str, rules: Value, issues: bool) -> Value {
    let path = if host == "github.com" {
        "acme/repo"
    } else {
        "acme/sub/repo"
    };
    let request = json!({"host":host, "path":path, "rules":rules, "includeIssues":issues});
    collect_request(bin, &request)
}

fn collect_request(bin: &Path, request: &Value) -> Value {
    fs::create_dir_all(bin.join("cli-tmp")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_trp"))
        .args(["project-collect", "--hosting", &request.to_string()])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("HOME", bin)
        .env("TMPDIR", bin.join("cli-tmp"))
        .env("GITLAB_HOST", "gitlab.com")
        .env("GITLAB_TOKEN", "fixture-value")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn write(dir: &Path, name: &str, data: Value) {
    fs::write(dir.join(name), data.to_string()).unwrap();
}

fn gh_run(id: u64, result: &str, minutes: u8) -> Value {
    json!({"databaseId":id, "conclusion":result, "startedAt":"2026-01-02T00:00:00Z",
           "updatedAt":format!("2026-01-02T00:{minutes:02}:00Z")})
}

fn github(dir: &Path) {
    fake::install(dir, "gh").unwrap();
    write(
        dir,
        "counts.json",
        json!({"data":{"repository":{"pullRequests":{"totalCount":8},"issues":{"totalCount":31}}}}),
    );
    write(dir, "runs.json", json!([]));
    write(dir, "merged.json", json!([]));
}

#[test]
fn github_ci_excludes_cancelled_from_rate_duration_and_failure_streak() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    github(dir);
    let mut runs = vec![
        gh_run(20, "failure", 5),
        gh_run(19, "cancelled", 55),
        gh_run(18, "failure", 5),
    ];
    runs.extend((1..=17).rev().map(|id| gh_run(id, "success", 7)));
    write(dir, "runs.json", json!(runs));
    let result = collect(dir, "github.com", json!({}), true);
    let ci = &result["widgets"][CI];
    assert_eq!(ci["status"], "error");
    assert_eq!(ci["kpi"]["headline"], "89.5%");
    assert_eq!(ci["badge"], "17/19 passed");
    assert!(ci["kpi"]["sub"].as_str().unwrap().contains("7.0 min"));
    assert_eq!(ci["table"]["rows"].as_array().unwrap().len(), 19);
    assert_eq!(ci["series"]["points"].as_array().unwrap().len(), 19);
    assert_eq!(result["widgets"][ISSUES]["kpi"]["headline"], "31");
    let calls = fs::read_to_string(dir.join("hosting-calls")).unwrap();
    let runs = calls.lines().find(|l| l.starts_with("run list ")).unwrap();
    assert!(runs.contains("--event pull_request"));
    assert!(runs.contains("--limit 30"));
    for (passed, expected) in [(19, "ok"), (17, "warn"), (16, "error")] {
        let runs: Vec<_> = (0..20)
            .map(|n| {
                let status = if n < passed { "success" } else { "failure" };
                gh_run(20 - n, status, 3)
            })
            .collect();
        write(dir, "runs.json", json!(runs));
        assert_eq!(
            collect(dir, "github.com", json!({}), false)["widgets"][CI]["status"],
            expected
        );
    }
}

#[test]
fn github_ci_summarizes_only_passes_and_keeps_run_details_in_both_orders() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    github(dir);
    let mut runs = vec![
        gh_run(9, "success", 18),
        gh_run(8, "failure", 0),
        gh_run(7, "cancelled", 59),
        gh_run(6, "success", 14),
        gh_run(5, "", 10),
        gh_run(4, "success", 10),
        gh_run(3, "failure", 55),
        gh_run(2, "success", 6),
        gh_run(1, "failure", 0),
    ];
    runs[0]["createdAt"] = json!("2026-01-01T23:56:00Z");
    runs[0]["headBranch"] = json!("rd/feature");
    runs[1]["createdAt"] = json!("2026-01-01T23:05:00Z");
    runs[1]["updatedAt"] = json!("2026-01-02T00:00:30Z");
    runs[3]["createdAt"] = json!("2026-01-01T23:58:00Z");
    runs[5]["createdAt"] = json!("2026-01-02T00:00:05Z");
    write(dir, "runs.json", json!(runs));
    let result = collect(dir, "github.com", json!({}), false);
    let ci = &result["widgets"][CI];
    assert_eq!(ci["badge"], "4/7 passed");
    assert_eq!(ci["kpi"]["label"], "Pass rate");
    assert_eq!(ci["kpi"]["headline"], "57.1%");
    assert_eq!(ci["kpi"]["secondaryLabel"], "Exec med");
    assert_eq!(ci["kpi"]["secondaryHeadline"], "12.0m");
    assert_eq!(ci["kpi"]["secondarySub"], "P90 14.0m · queue avg 2.0m");
    for term in ["12.0m", "P90 14.0m", "queue avg 2.0m", "2 queued"] {
        assert!(ci["note"].as_str().unwrap().contains(term));
    }
    assert_eq!(ci["series"]["unit"], "minutes");
    assert_eq!(ci["series"]["stackLabel"], "Queue");
    let points = ci["series"]["points"].as_array().unwrap();
    assert_eq!(
        points
            .iter()
            .map(|p| p["x"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["1", "2", "3", "4", "6", "8", "9"]
    );
    assert!(points[1].get("stack").is_none());
    assert_eq!(points[3]["stack"], 0.0);
    assert_eq!(points[5]["y"], 0.5);
    assert_eq!(points[5]["tone"], "error");
    assert_eq!(points[5]["stack"], 55.0);
    assert!(points[5]["detail"].as_str().unwrap().contains("Failed"));
    assert_eq!(points[6]["tone"], "ok");
    for term in [
        "9",
        "Passed",
        "rd/feature",
        "Exec 18.0m",
        "Queue 4.0m",
        "Total 22.0m",
    ] {
        assert!(points[6]["detail"].as_str().unwrap().contains(term));
    }
    assert_eq!(
        ci["table"]["columns"],
        json!(["Run", "Result", "Exec", "Queue", "Total"])
    );
    assert_eq!(
        ci["table"]["rows"][0],
        json!(["9", "Passed", "18.0m", "4.0m", "22.0m"])
    );
    assert_eq!(
        ci["table"]["rows"][1],
        json!(["8", "Failed", "0.5m", "55.0m", "55.5m"])
    );
    let calls = fs::read_to_string(dir.join("hosting-calls")).unwrap();
    let lists: Vec<_> = calls.lines().filter(|l| l.starts_with("run ")).collect();
    assert_eq!(lists.len(), 1);
    assert!(lists[0].contains("--event pull_request --limit 30 --json databaseId,conclusion,createdAt,startedAt,updatedAt,headBranch"));
}

#[test]
fn github_ci_omits_missing_waits_and_handles_no_passes() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    github(dir);
    write(
        dir,
        "runs.json",
        json!([gh_run(2, "success", 11), gh_run(1, "failure", 1)]),
    );
    let result = collect(dir, "github.com", json!({}), false);
    let ci = &result["widgets"][CI];
    assert_eq!(ci["kpi"]["secondarySub"], "P90 11.0m");
    assert!(
        !ci["note"]
            .as_str()
            .unwrap()
            .to_lowercase()
            .contains("queue")
    );
    assert!(ci["series"].get("stackLabel").is_none());
    assert!(ci["series"]["points"][0].get("stack").is_none());
    assert_eq!(
        ci["table"]["rows"][0],
        json!(["2", "Passed", "11.0m", "—", "—"])
    );
    write(dir, "runs.json", json!([gh_run(1, "failure", 1)]));
    let result = collect(dir, "github.com", json!({}), false);
    let ci = &result["widgets"][CI];
    assert_eq!(ci["kpi"]["headline"], "0.0%");
    assert_eq!(ci["kpi"]["sub"], "No passed runs");
    assert!(ci["kpi"].get("secondaryHeadline").is_none());
    assert_eq!(ci["series"]["points"][0]["tone"], "error");
}

fn gh_pr(number: u64, decision: &str, day: u8) -> Value {
    let merged = format!("2026-01-{day:02}T12:00:00Z");
    json!({"number":number, "createdAt":format!("2026-01-{day:02}T00:00:00Z"),"mergedAt":merged,"updatedAt":merged,"reviewDecision":decision})
}

#[test]
fn github_prefers_native_then_reads_first_nonempty_lines_in_review_order() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    github(dir);
    write(
        dir,
        "merged.json",
        json!([gh_pr(11, "APPROVED", 12), gh_pr(10, "", 6), gh_pr(9, "", 1)]),
    );
    write(
        dir,
        "review-11.json",
        json!({"comments":[{"createdAt":"2026-01-11T00:00:00Z","body":"Changes Requested"}],"reviews":[]}),
    );
    write(
        dir,
        "review-10.json",
        json!({"comments":[
        {"createdAt":"2026-01-01T00:00:00Z","body":"Discussion\nApproved"},
        {"createdAt":"2026-01-02T00:00:00Z","body":null},
        {"createdAt":"2026-01-05T23:00:00Z","body":"\nPass revised"}],
        "reviews":[{"submittedAt":"2026-01-05T20:00:00Z","state":"COMMENTED","body":"\n\nReturned please fix"}]}),
    );
    write(
        dir,
        "review-9.json",
        json!({"comments":[{"createdAt":"2026-01-01T00:00:00Z","body":"Discussion\nLGTM"}],"reviews":[]}),
    );
    let result = collect(dir, "github.com", json!({}), false);
    let widgets = &result["widgets"];
    let reviewed = &widgets[FIRST_PASS];
    assert_eq!(reviewed["kpi"]["headline"], "50.0%");
    assert_eq!(reviewed["status"], "warn");
    assert!(reviewed["kpi"]["sub"].as_str().unwrap().contains("1.50"));
    for mode in ["Native review", "Comment mode"] {
        assert!(reviewed["badge"].as_str().unwrap().contains(mode));
        assert!(reviewed["kpi"]["sub"].as_str().unwrap().contains(mode));
    }
    assert_eq!(
        reviewed["table"]["rows"],
        json!([
            ["#11", "Passed", "1", "Native review"],
            ["#10", "Changes requested", "2", "Comment mode"]
        ])
    );
    let cadence = &widgets[CADENCE];
    assert_eq!(cadence["kpi"]["headline"], "8");
    assert_eq!(cadence["status"], "neutral");
    assert!(cadence["kpi"]["sub"].as_str().unwrap().contains("12.00 h"));
    assert_eq!(
        cadence["table"]["rows"],
        json!([
            ["2025-12-29", "1"],
            ["2026-01-05", "1"],
            ["2026-01-12", "1"]
        ])
    );
    assert!(widgets.get(ISSUES).is_none());
    let calls = fs::read_to_string(dir.join("hosting-calls")).unwrap();
    let pr_fields = calls
        .lines()
        .find(|l| l.starts_with("pr list "))
        .unwrap()
        .split_once("--json ")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap();
    assert!(pr_fields.split(',').all(|f| matches!(
        f,
        "number" | "createdAt" | "mergedAt" | "updatedAt" | "reviewDecision"
    )));
    assert!(!calls.contains("issues("));
    write(
        dir,
        "review-10.json",
        json!({"comments":[{"body":"\nREADY: second line"}],"reviews":[]}),
    );
    let customized = collect(
        dir,
        "github.com",
        json!({"passPattern":"^READY:","failPattern":"^REWORK:"}),
        false,
    );
    assert_eq!(
        customized["widgets"][FIRST_PASS]["kpi"]["headline"],
        "100.0%"
    );
    write(dir, "merged.json", json!([gh_pr(11, "APPROVED", 12)]));
    write(
        dir,
        "review-11.json",
        json!({"comments":[{"body":"LGTM"}],"reviews":[
        {"submittedAt":"2026-01-11T10:00:00Z","state":"APPROVED"},
        {"submittedAt":"2026-01-10T10:00:00Z","state":"CHANGES_REQUESTED"}]}),
    );
    let native = collect(dir, "github.com", json!({}), false);
    assert_eq!(
        native["widgets"][FIRST_PASS]["table"]["rows"],
        json!([["#11", "Changes requested", "2", "Native review"]])
    );
    assert_eq!(native["widgets"][FIRST_PASS]["kpi"]["headline"], "0.0%");
}

#[test]
fn github_cold_window_batches_review_history_and_consumes_following_pages() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    github(dir);
    let sample: Vec<_> = (1..=20).rev().map(|n| gh_pr(n, "", n as u8)).collect();
    write(dir, "merged.json", json!(sample));
    for number in 1..=20 {
        write(
            dir,
            &format!("review-{number}.json"),
            json!({"comments":[{"body":null},{"body":"Approved"}],"reviews":[{"state":"COMMENTED"}]}),
        );
    }
    let board = collect(dir, "github.com", json!({}), false);
    assert_eq!(board["widgets"][FIRST_PASS]["kpi"]["headline"], "100.0%");
    let calls = fs::read_to_string(dir.join("hosting-calls")).unwrap();
    let batches = calls
        .lines()
        .filter(|call| call.contains("timelineItems("))
        .count();
    assert!(
        batches <= 4 && !calls.contains("pr view "),
        "Batch GitHub review queries instead of invoking gh pr view for every PR: {calls}"
    );
    let mut long = vec![json!({"body":null}); 16];
    long.push(json!({"body":"Returned"}));
    write(dir, "review-20.json", json!({"reviews":[],"comments":long}));
    let paged = collect(dir, "github.com", json!({}), false);
    assert_eq!(paged["widgets"][FIRST_PASS]["kpi"]["headline"], "95.0%");
}

#[test]
fn github_uses_recent_merges_when_old_pull_requests_receive_new_comments() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    github(dir);
    let mut first_page: Vec<_> = (1..=30)
        .rev()
        .map(|n| gh_pr(n, "APPROVED", n as u8))
        .collect();
    for pr in &mut first_page {
        pr["updatedAt"] = json!("2026-02-10T12:00:00Z");
    }
    write(dir, "merged.json", json!(first_page));
    write(
        dir,
        "incremental.json",
        json!([gh_pr(31, "CHANGES_REQUESTED", 31)]),
    );
    for n in 12..=31 {
        write(
            dir,
            &format!("review-{n}.json"),
            json!({"comments":[],"reviews":[]}),
        );
    }
    let result = collect(dir, "github.com", json!({}), false);
    assert_eq!(result["widgets"][FIRST_PASS]["kpi"]["headline"], "95.0%");
    let calls = fs::read_to_string(dir.join("hosting-calls")).unwrap();
    assert!(!calls.contains("r1:pullRequest("));
    assert!(calls.contains("r31:pullRequest("));
}

#[test]
fn gitlab_reads_nested_project_approvals_comment_fallback_and_pipeline_durations() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fake::install(dir, "glab").unwrap();
    write(
        dir,
        "runs.json",
        json!([{"id":12,"status":"success"},{"id":11,"status":"canceled"},{"id":10,"status":"success"}]),
    );
    write(
        dir,
        "run-12.json",
        json!({"id":12, "duration":60,"status":"success"}),
    );
    write(
        dir,
        "run-10.json",
        json!({"id":10, "duration":300,"status":"success"}),
    );
    write(
        dir,
        "merged.json",
        json!([
            {"iid":101,"created_at":"2026-01-08T00:00:00Z","merged_at":"2026-01-09T00:00:00Z"},
            {"iid":100,"created_at":"2026-01-05T00:00:00Z","merged_at":"2026-01-07T00:00:00Z"}
        ]),
    );
    write(
        dir,
        "approval-101.json",
        json!({"approved_by":[{"user":{"id":9}}]}),
    );
    write(
        dir,
        "approval-100.json",
        json!({"approved":true,"approvals_required":0,"approved_by":[]}),
    );
    write(
        dir,
        "review-101.json",
        json!([{"body":"Denied","system":false}]),
    );
    let mut notes = vec![
        json!({"body":format!("Discussion\nLGTM\n{}", "x".repeat(1500)), "system":false,
               "created_at":"2026-01-05T01:00:00Z"});
        98
    ];
    notes.extend([
        json!({"body":"\nChanges Requested", "system":false, "created_at":"2026-01-05T02:00:00Z"}),
        json!({"body":"Approved", "system":false, "created_at":"2026-01-06T03:00:00Z"}),
    ]);
    write(dir, "review-100.json", json!(notes));
    let result = collect(dir, "gitlab.example.org", json!({}), true);
    let widgets = &result["widgets"];
    assert!(!dir.join("leaked-token").exists());
    assert_eq!(widgets[CI]["kpi"]["headline"], "100.0%");
    assert!(
        widgets[CI]["kpi"]["sub"]
            .as_str()
            .unwrap()
            .contains("3.0 min")
    );
    assert_eq!(
        widgets[FIRST_PASS]["table"]["rows"],
        json!([
            ["#101", "Passed", "1", "Native review"],
            ["#100", "Changes requested", "2", "Comment mode"]
        ])
    );
    assert_eq!(widgets[CADENCE]["kpi"]["headline"], "13");
    assert!(
        widgets[CADENCE]["kpi"]["sub"]
            .as_str()
            .unwrap()
            .contains("36.00 h")
    );
    assert_eq!(widgets[ISSUES]["kpi"]["headline"], "19");
}

#[test]
fn gitlab_ci_uses_reported_wait_then_timestamps_without_extra_queries() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fake::install(dir, "glab").unwrap();
    write(dir, "merged.json", json!([]));
    write(
        dir,
        "runs.json",
        json!([
            {"id":6,"status":"success","duration":840,"queued_duration":90,
             "created_at":"2026-01-01T00:00:00Z","started_at":"2026-01-01T00:20:00Z","ref":"feature"},
            {"id":5,"status":"success","created_at":"2026-01-01T00:00:00Z","ref":"listed"},
            {"id":4,"status":"success","duration":360,"queued_duration":-5},
            {"id":3,"status":"success","duration":120,"queued_duration":0},
            {"id":2,"status":"failed","duration":30,"queued_duration":3600},
            {"id":1,"status":"canceled","duration":120}
        ]),
    );
    write(
        dir,
        "run-5.json",
        json!({"id":5,"status":"success","duration":480,
        "queued_duration":null,"started_at":"2026-01-01T00:02:30Z"}),
    );
    let result = collect(dir, "gitlab.example.org", json!({}), false);
    let ci = &result["widgets"][CI];
    assert_eq!(ci["badge"], "4/5 passed");
    assert_eq!(ci["kpi"]["secondaryHeadline"], "7.0m");
    assert_eq!(ci["kpi"]["secondarySub"], "P90 8.0m · queue avg 1.0m");
    assert_eq!(
        ci["table"]["rows"][1],
        json!(["5", "Passed", "8.0m", "2.5m", "10.5m"])
    );
    let points = &ci["series"]["points"];
    assert_eq!(points[0]["stack"], 60.0);
    assert_eq!(points[2]["stack"], 0.0);
    assert!(points[3]["detail"].as_str().unwrap().contains("listed"));
    assert!(points[4]["detail"].as_str().unwrap().contains("feature"));
    assert_eq!(points[4]["stack"], 1.5);
    let calls = fs::read_to_string(dir.join("hosting-calls")).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("/pipelines/"))
            .count(),
        1
    );
}

#[test]
fn gitlab_counts_finished_pipelines_when_duration_is_missing() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fake::install(dir, "glab").unwrap();
    let failed = json!({"id":15, "status":"failed", "duration":null,
        "started_at":null, "finished_at":null});
    write(
        dir,
        "runs.json",
        json!([failed, {"id":14,"status":"failed"},
        {"id":13,"status":"success","duration":120}]),
    );
    write(dir, "run-15.json", failed.clone());
    write(dir, "merged.json", json!([]));
    let result = collect(dir, "gitlab.example.org", json!({}), false);
    let ci = &result["widgets"][CI];
    assert_eq!(
        ci["badge"], "1/3 passed",
        "Keep terminal results when pipeline durations or detail requests are missing"
    );
    assert_eq!(ci["status"], "error");
    assert_eq!(ci["kpi"]["sub"], "2.0 min median duration");
    assert_eq!(
        ci["table"]["rows"][0],
        json!(["15", "Failed", "—", "—", "—"])
    );
    let points = ci["series"]["points"].as_array().unwrap();
    assert_eq!(points.len(), 3);
    assert_eq!(points[0]["x"], "13");
    assert_eq!(points[0]["y"], 2.0);
    assert_eq!(points[2]["tone"], "error");
    assert!(points[2]["detail"].as_str().unwrap().contains("Exec —"));
    write(dir, "runs.json", json!([failed]));
    let untimed = collect(dir, "gitlab.example.org", json!({}), false);
    assert_eq!(untimed["widgets"][CI]["kpi"]["headline"], "0.0%");
    assert_eq!(untimed["widgets"][CI]["kpi"]["sub"], "No passed runs");
    write(dir, "runs.json", json!([{"id":14,"status":"success"}]));
    let passed = collect(dir, "gitlab.example.org", json!({}), false);
    assert_eq!(passed["widgets"][CI]["kpi"]["sub"], "No duration reported");
}

#[test]
fn gitlab_uses_available_notes_when_native_approvals_are_disabled() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    fake::install(dir, "glab").unwrap();
    write(dir, "runs.json", json!([]));
    write(
        dir,
        "merged.json",
        json!([
            {"iid":9,"created_at":"2026-01-01","merged_at":"2026-01-03"},
            {"iid":8,"created_at":"2026-01-01","merged_at":"2026-01-02"}
        ]),
    );
    for number in [8, 9] {
        fs::write(dir.join(format!("approval-{number}.status")), "403").unwrap();
    }
    write(
        dir,
        "review-9.json",
        json!([{"body":"LGTM","created_at":"2026-01-02"}]),
    );
    write(dir, "review-8.json", json!([]));
    let result = collect(dir, "gitlab.example.org", json!({}), false);
    assert_eq!(
        result["widgets"][FIRST_PASS]["badge"], "Comment mode",
        "An unavailable approvals feature must allow comment-only review or no review"
    );
    assert_eq!(result["widgets"][FIRST_PASS]["kpi"]["headline"], "100.0%");
    assert!(
        result["fresh"]
            .as_array()
            .unwrap()
            .iter()
            .all(|pr| pr["reviewPending"] != true)
    );
    fs::write(dir.join("approval-8.status"), "503").unwrap();
    let transient = collect(dir, "gitlab.example.org", json!({}), false);
    assert!(
        transient["fresh"]
            .as_array()
            .unwrap()
            .iter()
            .any(|pr| pr["number"] == 8 && pr["reviewPending"] == true)
    );
}

#[test]
fn hosting_cli_preserves_the_fixture_tmpdir() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    github(dir);
    collect(dir, "github.com", json!({}), false);
    assert_eq!(
        fs::read_to_string(dir.join("received-tmpdir"))
            .unwrap()
            .trim(),
        dir.join("cli-tmp").to_str().unwrap(),
        "Pass TMPDIR through to keep temporary files inside the fixture"
    );
}

#[test]
fn empty_ci_and_reviews_and_unavailable_credentials_show_neutral_reasons() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    github(dir);
    let empty = collect(dir, "github.com", json!({}), false);
    for (id, term) in [(CI, "CI"), (FIRST_PASS, "review")] {
        assert_eq!(empty["widgets"][id]["status"], "neutral");
        assert!(
            empty["widgets"][id]["note"]
                .as_str()
                .unwrap()
                .contains(term)
        );
        assert!(empty["widgets"][id]["kpi"].is_null());
    }
    fs::write(dir.join("logged-out"), "").unwrap();
    fake::install(dir, "glab").unwrap();
    for host in ["github.com", "gitlab.example.org"] {
        let unavailable = collect(dir, host, json!({}), true);
        for id in [CI, FIRST_PASS, CADENCE, ISSUES] {
            let widget = &unavailable["widgets"][id];
            assert_eq!(widget["status"], "neutral");
            assert!(widget["note"].as_str().unwrap().contains("credentials"));
            assert!(widget["kpi"].is_null());
        }
        assert_eq!(unavailable["fresh"], json!([]));
    }
}

#[test]
fn failed_review_is_retried_below_the_merge_watermark_without_requerying_cached_reviews() {
    let fixture = tempfile::tempdir().unwrap();
    let dir = fixture.path();
    github(dir);
    let mut request = json!({"host":"github.com","path":"acme/repo","includeIssues":false});
    write(
        dir,
        "merged.json",
        json!([gh_pr(5, "APPROVED", 5), gh_pr(4, "CHANGES_REQUESTED", 4)]),
    );
    write(dir, "review-5.json", json!({"comments":[],"reviews":[]}));
    let first = collect_request(dir, &request);
    assert_eq!(first["fresh"].as_array().unwrap().len(), 2);
    assert_eq!(first["widgets"][FIRST_PASS]["status"], "neutral");

    write(dir, "incremental.json", json!([]));
    write(dir, "review-4.json", json!({"comments":[],"reviews":[]}));
    fs::remove_file(dir.join("review-5.json")).unwrap();
    request["cached"] = first["fresh"].clone();
    let recovered = collect_request(dir, &request);
    assert_eq!(recovered["widgets"][FIRST_PASS]["kpi"]["headline"], "50.0%");
    assert_eq!(
        recovered["widgets"][FIRST_PASS]["table"]["rows"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let changes = recovered["fresh"].as_array().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["number"], 4);

    let cached = request["cached"].as_array_mut().unwrap();
    *cached.iter_mut().find(|r| r["number"] == 4).unwrap() = changes[0].clone();
    let third = collect_request(dir, &request);
    assert_eq!(third["fresh"], json!([]));
    assert_eq!(
        third["widgets"][FIRST_PASS],
        recovered["widgets"][FIRST_PASS]
    );
    let calls = fs::read_to_string(dir.join("hosting-calls")).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|l| l.contains("r4:pullRequest("))
            .count(),
        2
    );
    assert_eq!(
        calls
            .lines()
            .filter(|l| l.contains("r5:pullRequest("))
            .count(),
        1
    );
}
