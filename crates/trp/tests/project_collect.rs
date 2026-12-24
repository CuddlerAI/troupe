#[path = "support/git.rs"]
mod git_fixture;

use git_fixture::git;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn collect(repo: &Path, args: &[&str]) -> Value {
    collect_output(collect_command(repo, args))
}

fn collect_command(repo: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_trp"));
    command
        .arg("project-collect")
        .arg(repo)
        .args(args)
        .env("GIT_DIR", repo.join("unrelated.git"))
        .env("GIT_WORK_TREE", repo.join("unrelated-tree"));
    command
}

fn collect_output(mut command: Command) -> Value {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn collects_all_three_metrics_from_the_remote_tracking_ref_without_a_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    git(repo, &["init", "-b", "main"]);
    for name in ["api", "worker", "ui", "docs"] {
        fs::create_dir(repo.join(name)).unwrap();
    }
    for path in [
        "api/server.rs",
        "worker/jobs.py",
        "ui/page.ts",
        "docs/guide.md",
    ] {
        fs::write(repo.join(path), "one\n").unwrap();
    }
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "add source"]);
    fs::write(repo.join("api/server.rs"), "one\ntwo\n").unwrap();
    git(repo, &["commit", "-am", "change one module"]);
    fs::write(repo.join("worker/jobs.py"), "two\n").unwrap();
    git(repo, &["commit", "-am", "change another single module"]);
    fs::write(repo.join("docs/guide.md"), "two\n").unwrap();
    git(repo, &["commit", "-am", "docs only"]);
    let head = git(repo, &["rev-parse", "HEAD"]);
    let bare = repo.join("objects.git");
    git(repo, &["clone", "--bare", ".", "objects.git"]);
    git(&bare, &["update-ref", "refs/remotes/origin/main", &head]);
    git(&bare, &["update-ref", "refs/heads/main", "HEAD~1"]);
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/absent"]);
    let result = collect(&bare, &["main"]);
    assert_eq!(result["commitSha"], head);
    let widgets = &result["widgets"];
    let heatmap = &widgets["builtin:module-heatmap"]["heatmap"];
    assert_eq!(heatmap["cols"].as_array().unwrap().len(), 6);
    let api = heatmap["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "api")
        .unwrap();
    assert_eq!(api["vals"], json!([0, 0, 0, 0, 0, 2]));
    let locality = &widgets["builtin:change-locality"];
    assert_eq!(locality["kpi"]["headline"], "1.67");
    assert_eq!(locality["series"]["points"][0]["y"], 1.67);
    assert_eq!(locality["table"]["rows"][0][2], "33.3%");
    assert_eq!(locality["badge"], "33.3% scatter");
    assert_eq!(
        widgets["builtin:churn-files"]["table"]["rows"][0],
        json!(["api/server.rs", "2"])
    );
    assert_eq!(widgets.as_object().unwrap().len(), 3);
    assert!(
        widgets
            .as_object()
            .unwrap()
            .values()
            .all(|widget| widget["status"] == "neutral")
    );
    assert_eq!(
        collect(&bare, &["main", "--head-only"]),
        json!({"commitSha":head,"widgets":{}})
    );
    assert_eq!(git(&bare, &["symbolic-ref", "HEAD"]), "refs/heads/absent");
}

#[test]
fn unconfigured_remote_and_unborn_branches_show_the_available_local_history() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    git(repo, &["init", "-b", "feature"]);
    let empty = collect(repo, &["feature"]);
    assert!(empty["commitSha"].is_null());
    for widget in empty["widgets"].as_object().unwrap().values() {
        assert_eq!(widget["status"], "neutral");
        assert!(
            widget["note"]
                .as_str()
                .unwrap()
                .contains("No integration history")
        );
    }
    let odd_path = "report\tand\nnotes.md";
    fs::write(repo.join(odd_path), "one\n").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "docs only"]);
    let current = collect(repo, &["feature"]);
    assert_eq!(current["commitSha"], git(repo, &["rev-parse", "HEAD"]));
    assert_eq!(
        current["widgets"]["builtin:churn-files"]["table"]["rows"],
        json!([[odd_path, "1"]])
    );
    let locality = &current["widgets"]["builtin:change-locality"];
    assert!(locality["kpi"].is_null());
    assert!(
        locality["note"]
            .as_str()
            .unwrap()
            .contains("No application source")
    );
    assert!(collect(repo, &["other", "--head-only"])["commitSha"].is_null());
}

#[test]
fn heatmap_counts_six_utc_weeks_even_when_the_latest_week_exceeds_the_sample() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    git(repo, &["init", "-b", "main"]);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let week = 7 * 86_400;
    let epoch_offset_from_monday = 3 * 86_400;
    let monday = now - (now + epoch_offset_from_monday) % week;
    let start = monday - 5 * week;
    fs::create_dir(repo.join("api")).unwrap();
    for timestamp in [start - 1, start, monday - 1, monday] {
        for path in ["api/a.rs", "api/b.rs"] {
            fs::write(repo.join(path), timestamp.to_string()).unwrap();
        }
        git(repo, &["add", "."]);
        git_fixture::git_with_env(
            repo,
            &["commit", "-m", "touch api"],
            &[("GIT_COMMITTER_DATE", &format!("{timestamp} -0700"))],
        );
    }
    for n in 0..100 {
        fs::write(repo.join("api/a.rs"), n.to_string()).unwrap();
        git(repo, &["commit", "-am", "change one file"]);
    }
    let board = collect(repo, &["main"]);
    let widgets = &board["widgets"];
    let heat = &widgets["builtin:module-heatmap"];
    assert_eq!(
        heat["heatmap"]["rows"],
        json!([{"name":"api","vals":[1,0,0,0,1,101]}])
    );
    assert_eq!(
        heat["table"]["rows"],
        json!([["api", "1", "0", "0", "0", "1", "101"]])
    );
    assert_eq!(
        widgets["builtin:churn-files"]["table"]["rows"],
        json!([["api/a.rs", "100"]])
    );
    assert_eq!(
        widgets["builtin:change-locality"]["table"]["rows"][0][3],
        "100"
    );
}

#[test]
fn churn_ranks_ten_files_from_one_hundred_first_parent_commits() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    git(repo, &["init", "-b", "main"]);
    fs::write(repo.join("ancient"), "").unwrap();
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "outside sample"]);
    for _ in 0..99 {
        git(repo, &["commit", "--allow-empty", "-m", "empty"]);
    }
    git(repo, &["switch", "-c", "topic"]);
    for n in 0..11 {
        fs::write(repo.join(format!("file-{n:02}")), "one\n").unwrap();
    }
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "initial files"]);
    fs::write(repo.join("file-00"), "two\n").unwrap();
    git(repo, &["commit", "-am", "topic edit"]);
    git(repo, &["switch", "main"]);
    git(repo, &["merge", "--no-ff", "topic", "-m", "merge"]);
    let board = collect(repo, &["main"]);
    let top = &board["widgets"]["builtin:churn-files"]["table"]["rows"];
    let expected: Vec<Value> = (0..10)
        .map(|n| json!([format!("file-{n:02}"), "1"]))
        .collect();
    assert_eq!(top.as_array().unwrap(), &expected);
}

#[test]
fn approved_command_collects_a_kpi_from_a_read_only_repository() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("metric"), "17").unwrap();
    let spec = json!({
        "command":"/bin/sh","args":["-c",
            "if touch write-test 2>/dev/null; then exit 24; fi; printf '{\"status\":\"ok\",\"kpi\":{\"headline\":\"%s\"}}' \"$(cat metric)\""],
        "workingMode":"L0","envAllowlist":[]
    });
    let result = collect(temp.path(), &["--custom", &spec.to_string(), r#"["kpi"]"#]);
    assert_eq!(result["payload"]["kpi"]["headline"], "17", "{result}");
    assert_eq!(result["truncated"], false);
    assert!(!temp.path().join("write-test").exists());
}

fn run_script(repo: &Path, level: &str, modes: &[&str], script: &str) -> Value {
    collect_output(script_command(repo, level, modes, script))
}

fn script_command(repo: &Path, level: &str, modes: &[&str], script: &str) -> Command {
    let spec =
        json!({"command":"/bin/sh","args":["-c",script], "workingMode":level,"envAllowlist":[]});
    collect_command(
        repo,
        &["--custom", &spec.to_string(), &json!(modes).to_string()],
    )
}

#[test]
fn custom_output_has_every_declared_shape_and_requires_nested_fields() {
    let temp = tempfile::tempdir().unwrap();
    for (mode, key, content, path) in [
        ("kpi", "kpi", json!({"headline":"42"}), "/headline"),
        (
            "progress",
            "progress",
            json!({"items":[{"label":"Steps","cur":1.5,"max":4}]}),
            "/items/0/cur",
        ),
        (
            "line",
            "series",
            json!({"points":[{"x":"Week","y":1.25}]}),
            "/points/0/x",
        ),
        (
            "bar",
            "series",
            json!({"points":[{"x":"Week","y":2.25}]}),
            "/points/0/y",
        ),
        (
            "table",
            "table",
            json!({"columns":["Name"],"rows":[["One"]]}),
            "/columns",
        ),
        (
            "heatmap",
            "heatmap",
            json!({"cols":["Day"],"rows":[{"name":"core","vals":[-1.5]}]}),
            "/rows/0/vals",
        ),
    ] {
        let mut payload = json!({"status":"warn","series":null,"table":null});
        payload[key] = content;
        let file = temp.path().join("output");
        fs::write(&file, payload.to_string()).unwrap();
        let reply = run_script(temp.path(), "L0", &[mode], "cat output");
        assert_eq!(reply["payload"]["status"], "warn", "{mode}: {reply}");
        assert_eq!(
            reply["payload"][key].pointer(path),
            payload[key].pointer(path),
            "{mode}"
        );
        *payload[key].pointer_mut(path).unwrap() = Value::Null;
        fs::write(&file, payload.to_string()).unwrap();
        let bad = run_script(temp.path(), "L0", &[mode], "cat output");
        assert_eq!(
            bad["diagnostic"]["kind"], "schema_mismatch",
            "{mode}: {bad}"
        );
        assert!(
            !bad["diagnostic"]["missingFields"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(bad["payload"].is_null());
    }
    let file = temp.path().join("progress-tone");
    fs::write(
        &file,
        json!({"status":"warn","progress":{"items":[{"label":"Steps","cur":1.5,"max":4,"tone":"ok"}]}})
            .to_string(),
    )
    .unwrap();
    let valid_tone = run_script(temp.path(), "L0", &["progress"], "cat progress-tone");
    assert_eq!(
        valid_tone["payload"]["progress"]["items"][0]["tone"], "ok",
        "{valid_tone}"
    );
    fs::write(
        &file,
        json!({"status":"warn","progress":{"items":[{"label":"Steps","cur":1.5,"max":4,"tone":"purple"}]}})
            .to_string(),
    )
    .unwrap();
    let invalid_tone = run_script(temp.path(), "L0", &["progress"], "cat progress-tone");
    assert_eq!(
        invalid_tone["diagnostic"]["kind"], "schema_mismatch",
        "{invalid_tone}"
    );
    assert_eq!(
        invalid_tone["diagnostic"]["missingFields"],
        json!(["progress.items[0].tone"])
    );
    assert!(invalid_tone["payload"].is_null());
}

#[test]
fn custom_series_validates_optional_tone_and_stack_before_accepting_payload() {
    let temp = tempfile::tempdir().unwrap();
    let collect = |point: Value| {
        let payload = json!({"status":"ok","series":{"stackLabel":"Queue","points":[
            {"x":"old","y":2.0},point
        ]}});
        fs::write(temp.path().join("series"), payload.to_string()).unwrap();
        run_script(temp.path(), "L0", &["bar"], "cat series")
    };
    for stack in [json!(-0.1), json!("NaN"), json!("1")] {
        let invalid = collect(json!({"x":"new","y":3.0,"tone":"purple","stack":stack}));
        assert!(invalid["payload"].is_null());
        assert_eq!(invalid["diagnostic"]["kind"], "schema_mismatch");
        assert_eq!(
            invalid["diagnostic"]["missingFields"],
            json!(["series.points[1].tone", "series.points[1].stack"])
        );
    }
    for stack in [json!(0.0), json!(1.25)] {
        let point = json!({"x":"new","y":3.0,"tone":"warn","stack":stack,"detail":"Ready"});
        let result = collect(point.clone());
        assert_eq!(result["payload"]["series"]["points"][1], point);
    }
    let nullable = collect(json!({"x":"new","y":3.0,"tone":null,"stack":null}));
    assert_eq!(
        nullable["payload"]["series"]["points"][1],
        json!({"x":"new","y":3.0})
    );
}

#[test]
fn custom_output_limit_is_byte_exact_and_cannot_accept_a_valid_json_prefix() {
    let temp = tempfile::tempdir().unwrap();
    let mut good = br#"{"status":"ok","kpi":{"headline":"exact"}}"#.to_vec();
    good.resize(128 * 1024, b' ');
    let file = temp.path().join("output");
    fs::write(&file, &good).unwrap();
    let boundary = run_script(temp.path(), "L0", &["kpi"], "cat output");
    assert_eq!(
        boundary["payload"]["kpi"]["headline"], "exact",
        "{boundary}"
    );
    good.push(b'!');
    fs::write(file, good).unwrap();
    let over = run_script(temp.path(), "L0", &["kpi"], "cat output");
    assert_eq!(over["diagnostic"]["kind"], "invalid_json", "{over}");
    assert_eq!(over["diagnostic"]["truncated"], true);
    assert!(over["payload"].is_null());
}

#[test]
fn custom_nonzero_exit_keeps_a_utf8_stderr_tail_and_blocks_credentials_before_slicing() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("detail");
    let detail = "é".repeat(700) + "end";
    fs::write(&file, &detail).unwrap();
    let script = "cat detail >&2; exit 7";
    let failure = run_script(temp.path(), "L0", &["kpi"], script);
    let diag = &failure["diagnostic"];
    assert_eq!(diag["kind"], "non_zero_exit", "{failure}");
    assert_eq!(diag["exitCode"], 7);
    assert_eq!(diag["stderrTail"], "é".repeat(510) + "end");
    fs::write(
        &file,
        format!("export DEPLOY_PASSWORD=harmless-fixture\n{detail}"),
    )
    .unwrap();
    let denied = run_script(temp.path(), "L0", &["kpi"], script);
    assert_eq!(
        denied["diagnostic"]["kind"], "credential_blocked",
        "{denied}"
    );
    assert!(!denied.to_string().contains("harmless-fixture"));
    fs::write(file, vec![b'a'; 128 * 1024 + 1]).unwrap();
    let truncated = run_script(temp.path(), "L0", &["kpi"], script);
    assert_eq!(truncated["diagnostic"]["truncated"], true, "{truncated}");
}

#[test]
fn long_stderr_retains_the_real_exit_result_and_scans_after_the_capture_limit() {
    let temp = tempfile::tempdir().unwrap();
    let mut lines = "task completed without errors\n".repeat(5300);
    let file = temp.path().join("detail");
    fs::write(&file, &lines).unwrap();
    let script = r#"cat detail >&2; echo '{"status":"ok","kpi":{"headline":"9"}}'"#;
    let success = run_script(temp.path(), "L0", &["kpi"], script);
    assert_eq!(success["truncated"], true);
    assert_eq!(success["payload"]["kpi"]["headline"], "9", "{success}");
    let failure = run_script(
        temp.path(),
        "L0",
        &["kpi"],
        "cat detail >&2; echo END >&2; exit 3",
    );
    assert_eq!(failure["diagnostic"]["kind"], "non_zero_exit", "{failure}");
    assert!(
        failure["diagnostic"]["stderrTail"]
            .as_str()
            .unwrap()
            .ends_with("END\n")
    );
    lines.push_str("DEPLOY_PASSWORD=harmless-fixture\n");
    fs::write(file, lines).unwrap();
    let blocked = run_script(temp.path(), "L0", &["kpi"], script);
    assert_eq!(
        blocked["diagnostic"]["kind"], "credential_blocked",
        "{blocked}"
    );
    assert!(!blocked.to_string().contains("harmless-fixture"));
}

#[test]
fn normal_stderr_does_not_block_a_snapshot_or_replace_an_exit_diagnostic() {
    let repo = tempfile::tempdir().unwrap();
    let file = repo.path().join("detail");
    let ok = r#"cat detail >&2; echo '{"status":"ok","kpi":{"headline":"done"}}'"#;
    let fail = "cat detail >&2; exit 7";
    for (bytes, expected_tail) in [
        (b"\x1b[32mBuilding\x1b[0m".to_vec(), "Building".to_owned()),
        (b"RUST_LOG=info PWD=/repo".to_vec(), "[redacted]".to_owned()),
        (vec![0xff; 300 * 1024], "�".repeat(341)),
    ] {
        fs::write(&file, &bytes).unwrap();
        let success = run_script(repo.path(), "L2", &["kpi"], ok);
        assert_eq!(success["payload"]["kpi"]["headline"], "done", "{success}");
        let failure = run_script(repo.path(), "L2", &["kpi"], fail);
        let diag = &failure["diagnostic"];
        assert_eq!(diag["kind"], "non_zero_exit", "{failure}");
        assert_eq!(diag["exitCode"], 7);
        let tail = diag["stderrTail"].as_str().unwrap();
        assert_eq!(tail, expected_tail);
        assert_eq!(diag["truncated"], bytes.len() > 128 * 1024);
    }
    let mut bytes = vec![0xff; 192 * 1024];
    bytes.extend_from_slice(b" DEPLOY_TOKEN=fixture-secret");
    fs::write(file, bytes).unwrap();
    let blocked = run_script(repo.path(), "L2", &["kpi"], ok);
    assert_eq!(blocked["diagnostic"]["kind"], "credential_blocked");
    assert!(!blocked.to_string().contains("fixture-secret"));
}

#[test]
fn ordinary_allowlisted_values_can_appear_in_widget_data() {
    let repo = tempfile::tempdir().unwrap();
    let spec = json!({
        "command":"/bin/sh","args":["-c",r#"printf '{"status":"ok","kpi":{"headline":"%s%s"}}' "$LANG" "$BUILD_ENV""#],
        "workingMode":"L2","envAllowlist":["LANG","BUILD_ENV"]
    });
    let output = Command::new(env!("CARGO_BIN_EXE_trp"))
        .arg("project-collect")
        .arg(repo.path())
        .args(["--custom", &spec.to_string(), r#"["kpi"]"#])
        .env("LANG", "C")
        .env("BUILD_ENV", "1")
        .output()
        .unwrap();
    assert!(output.status.success());
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["payload"]["kpi"]["headline"], "C1", "{reply}");
}

#[test]
fn collector_timeout_closes_a_socket_owned_only_by_a_grandchild() {
    check_grandchild_timeout("L1", "wait", 15);
}

#[cfg(target_os = "linux")]
#[test]
fn l2_preserves_the_group_leader_until_its_descendant_finishes_output() {
    let temp = tempfile::tempdir().unwrap();
    let script = r#"python3 -c '
import json, os, pathlib, sys, time
leader = int(sys.argv[1])
while os.getppid() == leader:
    time.sleep(0.01)
time.sleep(0.1)
state = pathlib.Path(f"/proc/{leader}/stat")
pinned = state.exists() and state.read_text().split(") ", 1)[1].startswith("Z ")
print(json.dumps({"status":"ok","kpi":{"headline":"pinned" if pinned else "released"}}))
' "$$" & exit 0"#;
    let result = run_script(temp.path(), "L2", &["kpi"], script);
    assert_eq!(result["payload"]["kpi"]["headline"], "pinned", "{result}");
}

#[test]
fn l2_timeout_closes_the_grandchild_socket_after_its_parent_exits() {
    check_grandchild_timeout("L2", "exit 0", 60);
}

fn check_grandchild_timeout(level: &str, parent_action: &str, timeout_seconds: u64) {
    use std::{
        io::Read,
        net::TcpListener,
        time::{Duration, Instant},
    };
    let temp = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let script = format!(
        "python3 -c 'import socket,time; s=socket.create_connection((\"127.0.0.1\",{})); s.sendall(b\"G\"); time.sleep(120)' & {parent_action}",
        listener.local_addr().unwrap().port()
    );
    let mut command = script_command(temp.path(), level, &["kpi"], &script);
    command.env("TROUPE_TEST_COLLECTOR_TIMEOUT_SECS", "2");
    let start = Instant::now();
    let result = collect_output(command);
    assert_eq!(result["diagnostic"]["kind"], "timeout", "{result}");
    let limit = if cfg!(feature = "test-support") {
        10
    } else {
        timeout_seconds + 20
    };
    assert!(start.elapsed() < Duration::from_secs(limit));
    listener.set_nonblocking(true).unwrap();
    let (mut socket, _) = listener.accept().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut data = Vec::new();
    socket.read_to_end(&mut data).unwrap();
    assert_eq!(data, b"G");
}

#[test]
fn allowlisted_opaque_credentials_are_blocked_even_without_a_token_prefix() {
    let repo = tempfile::tempdir().unwrap();
    let spec = json!({
        "command":"/bin/sh","args":["-c",r#"printf '{"status":"ok","kpi":{"headline":"%s"}}' "$METRICS_TOKEN""#],
        "workingMode":"L0","envAllowlist":["METRICS_TOKEN"]
    });
    let output = Command::new(env!("CARGO_BIN_EXE_trp"))
        .arg("project-collect")
        .arg(repo.path())
        .args(["--custom", &spec.to_string(), r#"["kpi"]"#])
        .env("METRICS_TOKEN", "opaque-test-value")
        .output()
        .unwrap();
    assert!(output.status.success());
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["diagnostic"]["kind"], "credential_blocked");
    assert!(!reply.to_string().contains("opaque-test-value"));
}

#[test]
fn long_single_line_stderr_preserves_exit_and_scans_across_read_boundaries() {
    let repo = tempfile::tempdir().unwrap();
    let file = repo.path().join("detail");
    let script = r#"cat detail >&2; echo '{"status":"ok","kpi":{"headline":"done"}}'"#;
    let text = "a".repeat(300 * 1024);
    fs::write(&file, &text).unwrap();
    let success = run_script(repo.path(), "L0", &["kpi"], script);
    assert_eq!(success["payload"]["kpi"]["headline"], "done", "{success}");
    assert_eq!(success["truncated"], true);
    let failure = run_script(repo.path(), "L0", &["kpi"], "cat detail >&2; exit 31");
    assert_eq!(failure["diagnostic"]["kind"], "non_zero_exit", "{failure}");
    assert_eq!(failure["diagnostic"]["exitCode"], 31);
    assert_eq!(failure["diagnostic"]["stderrTail"], "a".repeat(1024));
    let mut secret = "a".repeat(128 * 1024 - 6);
    secret.push_str(" ghp_fixture_only ");
    secret.push_str(&text);
    fs::write(file, secret).unwrap();
    let blocked = run_script(repo.path(), "L0", &["kpi"], script);
    assert_eq!(
        blocked["diagnostic"]["kind"], "credential_blocked",
        "{blocked}"
    );
    assert!(!blocked.to_string().contains("fixture_only"));
}

fn sync_bare_remote(repo: &Path, bare: &Path, branch: &str) -> String {
    let head = git(repo, &["rev-parse", "HEAD"]);
    git(
        bare,
        &[
            "fetch",
            repo.to_str().unwrap(),
            &format!("refs/heads/{branch}:refs/remotes/origin/{branch}"),
        ],
    );
    head
}

fn write_file(repo: &Path, relative: &str, content: &str) {
    let path = repo.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn traced_message(subject: &str, ticket: u32) -> String {
    format!("{subject}\n\nRefs ENG-{ticket}")
}

#[test]
fn collects_troupe_debt_and_protocol_metrics_without_a_checkout_and_tracks_health_transitions() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("work");
    let bare = temp.path().join("objects.git");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&bare).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&bare, &["init", "--bare"]);
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/absent"]);

    write_file(
        &repo,
        "scripts/use-effect-debt.json",
        r#"{"a.tsx":3,"b.tsx":2}"#,
    );
    write_file(&repo, "scripts/comment-debt.json", r#"{"x.rs":10}"#);
    write_file(
        &repo,
        "scripts/renderer-boundary-debt.json",
        r#"{"pane.ts":["a.ts","b.ts"],"pool.ts":["c.ts"]}"#,
    );
    write_file(&repo, "scripts/cli-order-debt.json", r#"{"modal.tsx":1}"#);
    write_file(&repo, "scripts/boundary-debt.json", r#"{}"#);
    write_file(
        &repo,
        "protocol/openrpc.json",
        r#"{
          "methods": [
            {"name": "project.get"},
            {"name": "project.create"},
            {"name": "widget.secret"}
          ],
          "components": {
            "schemas": {
              "Event": {
                "oneOf": [
                  {"properties": {"kind": {"enum": ["projectBoardChanged"]}}}
                ]
              }
            }
          }
        }"#,
    );
    write_file(
        &repo,
        "protocol/client.md",
        "# Client\n\nUses project.get/create.\n\n| kind | payload |\n|---|---|\n| projectBoardChanged | rev |\n",
    );
    git(&repo, &["add", "."]);
    git(
        &repo,
        &["commit", "-m", &traced_message("initial troupe gates", 1)],
    );
    let c1 = sync_bare_remote(&repo, &bare, "main");

    let r1 = collect(&bare, &["main"]);
    assert_eq!(r1["commitSha"], c1);
    let w1 = &r1["widgets"];
    assert_eq!(w1.as_object().unwrap().len(), 6);
    assert_eq!(w1["builtin:troupe-debt-overview"]["status"], "warn");
    assert_eq!(w1["builtin:troupe-debt-overview"]["kpi"]["headline"], "19");
    assert_eq!(
        w1["builtin:troupe-debt-overview"]["progress"]["items"],
        json!([
            {"label": "useEffect", "cur": 5.0, "max": 5.0, "tone": "warn"},
            {"label": "Comments", "cur": 10.0, "max": 10.0, "tone": "warn"},
            {"label": "Renderer boundary", "cur": 3.0, "max": 3.0, "tone": "warn"},
            {"label": "cliOrder", "cur": 1.0, "max": 1.0, "tone": "warn"},
            {"label": "cli_parsers boundary", "cur": 0.0, "max": 0.0, "tone": "ok"}
        ])
    );
    assert_eq!(
        w1["builtin:troupe-debt-overview"]["table"]["rows"],
        json!([
            ["useEffect", "5", "2", "5", "0"],
            ["Comments", "10", "1", "10", "0"],
            ["Renderer boundary", "3", "2", "3", "0"],
            ["cliOrder", "1", "1", "1", "0"],
            ["cli_parsers boundary", "0", "0", "0", "0"]
        ])
    );
    assert_eq!(w1["builtin:troupe-debt-trend"]["status"], "warn");
    assert_eq!(
        w1["builtin:troupe-debt-trend"]["series"]["points"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        w1["builtin:troupe-debt-trend"]["series"]["points"][0]["y"],
        19.0
    );
    assert_eq!(w1["builtin:troupe-protocol-trace"]["status"], "warn");
    assert_eq!(
        w1["builtin:troupe-protocol-trace"]["note"],
        "OpenRPC vs protocol/client.md and issue refs across the last 100 commits."
    );
    assert_eq!(
        w1["builtin:troupe-protocol-trace"]["progress"]["items"],
        json!([
            {"label": "RPC methods", "cur": 2.0, "max": 3.0, "tone": "warn"},
            {"label": "Push events", "cur": 1.0, "max": 1.0, "tone": "ok"},
            {"label": "Commit refs", "cur": 1.0, "max": 1.0, "tone": "ok"}
        ])
    );

    write_file(&repo, "scripts/comment-debt.json", r#"{"x.rs":6}"#);
    write_file(
        &repo,
        "scripts/renderer-boundary-debt.json",
        r#"{"pane.ts":["a.ts"],"pool.ts":["c.ts"]}"#,
    );
    git(&repo, &["commit", "-am", "pay down debt\n\nRefs #2"]);
    sync_bare_remote(&repo, &bare, "main");
    let r2 = collect(&bare, &["main"]);
    let w2 = &r2["widgets"];
    assert_eq!(w2["builtin:troupe-debt-overview"]["status"], "ok");
    assert_eq!(w2["builtin:troupe-debt-overview"]["kpi"]["headline"], "14");
    assert_eq!(
        w2["builtin:troupe-debt-overview"]["progress"]["items"][1],
        json!({"label": "Comments", "cur": 6.0, "max": 10.0, "tone": "ok"})
    );
    assert_eq!(
        w2["builtin:troupe-debt-overview"]["progress"]["items"][2],
        json!({"label": "Renderer boundary", "cur": 2.0, "max": 3.0, "tone": "ok"})
    );
    assert_eq!(w2["builtin:troupe-debt-trend"]["status"], "ok");
    let trend2: Vec<f64> = w2["builtin:troupe-debt-trend"]["series"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["y"].as_f64().unwrap())
        .collect();
    assert_eq!(trend2, vec![19.0, 14.0]);

    write_file(&repo, "src/app.rs", "fn main() {}\n");
    git(&repo, &["add", "."]);
    git(
        &repo,
        &[
            "commit",
            "-m",
            "feature without a valid ticket\n\nRefs A-1 Refs eng-2 Refs #12x Refs ENG-x Refs 12-34",
        ],
    );
    sync_bare_remote(&repo, &bare, "main");
    let r3 = collect(&bare, &["main"]);
    let w3 = &r3["widgets"];
    assert_eq!(w3["builtin:troupe-debt-overview"]["status"], "warn");
    assert_eq!(w3["builtin:troupe-debt-trend"]["status"], "warn");
    let trend3: Vec<f64> = w3["builtin:troupe-debt-trend"]["series"]["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["y"].as_f64().unwrap())
        .collect();
    assert_eq!(trend3, vec![19.0, 14.0, 14.0]);
    assert_eq!(
        w3["builtin:troupe-protocol-trace"]["progress"]["items"][2],
        json!({"label": "Commit refs", "cur": 2.0, "max": 3.0, "tone": "warn"})
    );

    write_file(&repo, "scripts/comment-debt.json", r#"{"x.rs":9}"#);
    write_file(&repo, "scripts/boundary-debt.json", r#"{"bad.rs":1}"#);
    write_file(
        &repo,
        "protocol/openrpc.json",
        r#"{
          "methods": [
            {"name": "project.get"},
            {"name": "project.create"},
            {"name": "widget.secret"},
            {"name": "widget.hidden"}
          ],
          "components": {
            "schemas": {
              "Event": {
                "oneOf": [
                  {"properties": {"kind": {"enum": ["projectBoardChanged"]}}}
                ]
              }
            }
          }
        }"#,
    );
    git(
        &repo,
        &["commit", "-am", &traced_message("debt regression", 3)],
    );
    sync_bare_remote(&repo, &bare, "main");
    let r4 = collect(&bare, &["main"]);
    let w4 = &r4["widgets"];
    assert_eq!(w4["builtin:troupe-debt-overview"]["status"], "error");
    assert_eq!(
        w4["builtin:troupe-debt-overview"]["progress"]["items"][1]["tone"],
        "error"
    );
    assert_eq!(
        w4["builtin:troupe-debt-overview"]["progress"]["items"][4],
        json!({"label": "cli_parsers boundary", "cur": 1.0, "max": 0.0, "tone": "error"})
    );
    assert_eq!(w4["builtin:troupe-debt-trend"]["status"], "error");
    assert_eq!(w4["builtin:troupe-protocol-trace"]["status"], "error");
    assert_eq!(
        w4["builtin:troupe-protocol-trace"]["progress"]["items"][0],
        json!({"label": "RPC methods", "cur": 2.0, "max": 4.0, "tone": "error"})
    );

    for path in [
        "scripts/use-effect-debt.json",
        "scripts/comment-debt.json",
        "scripts/renderer-boundary-debt.json",
        "scripts/cli-order-debt.json",
        "scripts/boundary-debt.json",
    ] {
        write_file(&repo, path, "{}");
    }
    write_file(
        &repo,
        "protocol/client.md",
        "# Client\n\nUses project.get/create and widget.secret/hidden.\n\n| kind | payload |\n|---|---|\n| projectBoardChanged | rev |\n",
    );
    git(
        &repo,
        &[
            "commit",
            "-am",
            &traced_message("clear all debt and gaps", 4),
        ],
    );
    sync_bare_remote(&repo, &bare, "main");
    let r5 = collect(&bare, &["main"]);
    let w5 = &r5["widgets"];
    assert_eq!(w5["builtin:troupe-debt-overview"]["status"], "ok");
    assert_eq!(w5["builtin:troupe-debt-overview"]["kpi"]["headline"], "0");
    assert_eq!(w5["builtin:troupe-debt-trend"]["status"], "ok");
    assert_eq!(
        w5["builtin:troupe-protocol-trace"]["progress"]["items"][0],
        json!({"label": "RPC methods", "cur": 4.0, "max": 4.0, "tone": "ok"})
    );

    write_file(&repo, "src/app.rs", "fn main() { println!(\"clean\"); }\n");
    git(
        &repo,
        &["commit", "-am", &traced_message("clean follow-up", 5)],
    );
    sync_bare_remote(&repo, &bare, "main");
    let r6 = collect(&bare, &["main"]);
    assert_eq!(
        r6["widgets"]["builtin:troupe-debt-overview"]["status"],
        "ok"
    );
    assert_eq!(r6["widgets"]["builtin:troupe-debt-trend"]["status"], "ok");
    assert_eq!(git(&bare, &["symbolic-ref", "HEAD"]), "refs/heads/absent");
}

#[test]
fn newly_introduced_debt_file_is_not_a_regression_and_unrelated_files_do_not_mount_troupe_widgets()
{
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("incremental");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    write_file(&repo, "scripts/comment-debt.json", r#"{"a.rs":10}"#);
    git(&repo, &["add", "."]);
    git(
        &repo,
        &["commit", "-m", &traced_message("start comments gate", 1)],
    );
    write_file(&repo, "scripts/cli-order-debt.json", r#"{"b.tsx":1}"#);
    git(&repo, &["add", "."]);
    git(
        &repo,
        &[
            "commit",
            "-m",
            &traced_message("introduce cliOrder gate", 2),
        ],
    );
    let incremental = collect(&repo, &["main"]);
    let widgets = &incremental["widgets"];
    assert_eq!(widgets.as_object().unwrap().len(), 5);
    assert!(widgets.get("builtin:troupe-protocol-trace").is_none());
    assert_eq!(widgets["builtin:troupe-debt-overview"]["status"], "warn");
    assert_eq!(widgets["builtin:troupe-debt-trend"]["status"], "warn");

    let plain = temp.path().join("plain");
    fs::create_dir(&plain).unwrap();
    git(&plain, &["init", "-b", "main"]);
    write_file(&plain, "scripts/comment-debt.json", "[1, 2, 3]");
    write_file(&plain, "protocol/openrpc.json", r#"{"notOpenRpc":true}"#);
    write_file(&plain, "protocol/client.md", "plain markdown");
    git(&plain, &["add", "."]);
    git(&plain, &["commit", "-m", "unrelated files"]);
    let normal = collect(&plain, &["main"]);
    assert_eq!(normal["widgets"].as_object().unwrap().len(), 3);
    assert!(
        normal["widgets"]
            .as_object()
            .unwrap()
            .values()
            .all(|widget| widget["status"] == "neutral")
    );
}

#[test]
fn catches_per_file_debt_increase_malformed_debt_file_and_new_protocol_gap_with_net_offset() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    git(repo, &["init", "-b", "main"]);
    write_file(repo, "scripts/comment-debt.json", r#"{"a.rs":10,"b.rs":1}"#);
    write_file(repo, "scripts/use-effect-debt.json", r#"{"x.tsx":2}"#);
    write_file(
        repo,
        "protocol/openrpc.json",
        r#"{"methods":[{"name":"project.get"},{"name":"widget.oldGap"}]}"#,
    );
    write_file(
        repo,
        "protocol/client.md",
        "# Client\n\nUses project.get.\n",
    );
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "baseline without ticket ref"]);

    write_file(repo, "scripts/comment-debt.json", r#"{"a.rs":7,"b.rs":3}"#);
    write_file(
        repo,
        "protocol/openrpc.json",
        r#"{"methods":[{"name":"project.get"},{"name":"widget.oldGap"},{"name":"widget.newGap"}]}"#,
    );
    write_file(
        repo,
        "protocol/client.md",
        "# Client\n\nUses project.get and widget.oldGap.\n",
    );
    git(
        repo,
        &["commit", "-am", &traced_message("offsetting regression", 1)],
    );
    let offset = collect(repo, &["main"]);
    let overview = &offset["widgets"]["builtin:troupe-debt-overview"];
    assert_eq!(overview["status"], "error");
    assert_eq!(overview["badge"], "+2 regressed");
    assert!(
        overview["kpi"]["sub"]
            .as_str()
            .unwrap()
            .contains("+2 regression (-1 net)")
    );
    assert_eq!(
        offset["widgets"]["builtin:troupe-protocol-trace"]["status"],
        "error"
    );

    write_file(
        repo,
        "protocol/client.md",
        "# Client\n\nUses project.get, widget.oldGap and widget.newGap.\n",
    );
    write_file(repo, "scripts/use-effect-debt.json", "{broken json");
    git(
        repo,
        &[
            "commit",
            "-am",
            &traced_message("fix docs but corrupt debt", 2),
        ],
    );
    let broken = collect(repo, &["main"]);
    assert_eq!(
        broken["widgets"]["builtin:troupe-debt-overview"]["status"],
        "error"
    );
    assert_eq!(
        broken["widgets"]["builtin:troupe-debt-overview"]["progress"]["items"][0]["tone"],
        "error"
    );
    assert_eq!(
        broken["widgets"]["builtin:troupe-protocol-trace"]["status"],
        "ok"
    );

    write_file(
        repo,
        "protocol/openrpc.json",
        r#"{"methods":[{"name":"project.get"},{"name":"widget.oldGap"},{"name":"widget.newGap"},{"name":"widget.untraced"}]}"#,
    );
    git(repo, &["commit", "-am", &traced_message("add doc gap", 3)]);
    write_file(
        repo,
        "protocol/client.md",
        "# Client\n\nUses project.get, widget.oldGap, widget.newGap and widget.untraced.\n",
    );
    git(repo, &["commit", "-am", "fix doc gap without ticket"]);
    let untraced_fix = collect(repo, &["main"]);
    assert_eq!(
        untraced_fix["widgets"]["builtin:troupe-protocol-trace"]["status"],
        "warn"
    );
}

#[test]
fn plain_repository_skips_debt_history_scan_and_commit_ref_scan() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("plain");
    let bin = temp.path().join("bin");
    let log = temp.path().join("git-args.log");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&bin).unwrap();
    git(&repo, &["init", "-b", "main"]);
    write_file(&repo, "src/lib.rs", "pub fn ok() {}\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "initial commit"]);

    let real_git = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    let spy = bin.join("git");
    fs::write(
        &spy,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            real_git
        ),
    )
    .unwrap();
    fs::set_permissions(&spy, fs::Permissions::from_mode(0o755)).unwrap();

    let path_env = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new(env!("CARGO_BIN_EXE_trp"))
        .args(["project-collect", repo.to_str().unwrap(), "main"])
        .env("PATH", path_env)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["widgets"].as_object().unwrap().len(), 3);
    let calls = fs::read_to_string(&log).unwrap();
    assert!(
        !calls.lines().any(|line| line.contains("debt.json")),
        "Plain repo scanned debt file history:\n{calls}"
    );
    assert!(
        !calls.lines().any(|line| line.contains("--format=%B")),
        "Plain repo scanned commit ref messages:\n{calls}"
    );
}

#[cfg(unix)]
#[path = "project_collect/hosting.rs"]
mod hosting;
