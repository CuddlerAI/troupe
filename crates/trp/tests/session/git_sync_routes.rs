use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn direct_fetch_builds_a_worktree_without_relaying_a_bundle() -> Result<()> {
    sync_route(Route::Direct)
}

#[test]
fn managed_cache_uses_a_reachable_remote_without_relaying_a_bundle() -> Result<()> {
    sync_route(Route::Managed)
}

#[test]
fn unreachable_remote_falls_back_to_a_bundle_and_preserves_the_dirty_checkout() -> Result<()> {
    sync_route(Route::Unavailable)
}

#[test]
fn unpushed_baseline_uses_multiple_relay_chunks_and_leaves_hosted_refs_intact() -> Result<()> {
    sync_route(Route::Unpushed)
}

#[derive(Clone, Copy, PartialEq)]
enum Route {
    Direct,
    Managed,
    Unavailable,
    Unpushed,
}

fn sync_route(route: Route) -> Result<()> {
    let source = HcSession::start()?;
    let target = HcSession::start()?;
    let _route = source.add_remote("away", &target)?;
    install(&source)?;
    install(&target)?;
    let source_repo = role_repo(&source, &[("base", "published\n")])?;
    let target_repo = role_repo(&target, &[("draft", "original\n")])?;
    git(&target_repo, &["checkout", "-b", "user-work"]);
    fs::write(target_repo.join("draft"), "staged\n")?;
    git(&target_repo, &["add", "draft"]);
    fs::write(target_repo.join("draft"), "private edit\n")?;
    fs::write(target_repo.join("notes"), "untracked\n")?;
    let user_sha = git(&target_repo, &["rev-parse", "HEAD"]);
    let changes = git(&target_repo, &["status", "--porcelain"]);
    let index = git(&target_repo, &["write-tree"]);

    let hosted = source.root().join("hosted.git");
    git(
        source.root(),
        &[
            "clone",
            "--bare",
            source_repo.to_str().unwrap(),
            hosted.to_str().unwrap(),
        ],
    );
    let refs = git(&hosted, &["show-ref"]);
    let remote = if route == Route::Unavailable {
        source.root().join("absent.git")
    } else {
        hosted.clone()
    };
    git(
        &source_repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    if route == Route::Unpushed {
        let mut bytes = vec![0u8; 2 * 1024 * 1024 + 64 * 1024];
        getrandom::fill(&mut bytes).unwrap();
        fs::write(source_repo.join("private"), bytes)?;
        git(&source_repo, &["add", "private"]);
        git(
            &source_repo,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=test@example.org",
                "commit",
                "-m",
                "private baseline",
            ],
        );
    }
    let expected = git(&source_repo, &["rev-parse", "HEAD"]);
    let wrapper = source.root().join("bin/trp");
    fs::remove_file(&wrapper)?;
    fs::write(
        &wrapper,
        format!(
            r#"#!/bin/sh
if [ "$1" = sync ] && [ "$2" = read ]; then echo "$4" >> "$HOME/relay-offsets"; fi
exec '{TRP}' "$@"
"#
        ),
    )?;
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))?;

    let (_server, mut c) = control(&source);
    let manager = setup(&mut c, &source, "", json!([]));
    let id = core_id(&target);
    let project = call(&mut c, "project.get", json!({"id":manager["projectId"]}));
    let mut config = project["config"].clone();
    let root = target.root().join("task dirs");
    config["worktreeRoot"] = json!(root);
    if route == Route::Direct {
        config["integrationBranch"] = json!("");
    }
    if route != Route::Managed {
        config["repositories"]
            .as_array_mut()
            .unwrap()
            .push(json!({"machineId":id,"path":target_repo}));
    }
    call(
        &mut c,
        "project.update",
        json!({"id":manager["projectId"],"config":config}),
    );
    let team = claude_team(&mut c, &manager["projectId"], "role:rd");
    let session = c.call(
        "session.create",
        json!({"managerId":manager["id"],"name":"sync","teamId":team["id"]}),
        MANAGER_LAUNCH_TIMEOUT,
    );
    let wt = call(
        &mut c,
        "worktree.create",
        json!({"name":"sync","sessionId":session["id"],"primaryMachineId":id}),
    );
    let ready = wait_within(
        MANAGER_LAUNCH_TIMEOUT,
        || call(&mut c, "worktree.get", json!({"id":wt["id"]})),
        |w| matches!(w["activity"]["kind"].as_str(), Some("idle" | "blocked")),
    );
    assert_eq!(ready["activity"]["kind"], "idle", "{ready}");
    let number = session["id"]
        .as_str()
        .unwrap()
        .strip_prefix("session:")
        .unwrap();
    let db = rusqlite::Connection::open(source.root().join("data/state.sqlite3"))?;
    let checkout: String = db.query_row(
        "SELECT directory FROM pane_machine_checkouts WHERE worktree=? AND machine=?",
        rusqlite::params![wt["id"].as_str(), id],
        |row| row.get(0),
    )?;
    let checkout = Path::new(&checkout);
    if route != Route::Managed {
        assert_eq!(checkout, root.join(format!("rd-{number}-sync")));
    }
    assert_eq!(git(checkout, &["rev-parse", "HEAD"]), expected);
    assert_eq!(
        git(checkout, &["symbolic-ref", "--short", "HEAD"]).trim(),
        format!("troupe/rd/{number}-sync")
    );
    assert_eq!(
        git(&target_repo, &["symbolic-ref", "--short", "HEAD"]).trim(),
        "user-work"
    );
    assert_eq!(git(&target_repo, &["rev-parse", "HEAD"]), user_sha);
    assert_eq!(git(&target_repo, &["write-tree"]), index);
    assert_eq!(git(&target_repo, &["status", "--porcelain"]), changes);
    assert_eq!(fs::read(target_repo.join("draft"))?, b"private edit\n");
    assert_eq!(fs::read(target_repo.join("notes"))?, b"untracked\n");
    assert_eq!(git(&hosted, &["show-ref"]), refs);
    let offsets = fs::read_to_string(source.root().join("relay-offsets")).unwrap_or_default();
    match route {
        Route::Direct => {
            assert!(offsets.is_empty());
            assert_eq!(git(&target_repo, &["rev-parse", "FETCH_HEAD"]), expected);
        }
        Route::Managed => {
            assert!(offsets.is_empty());
            let cache: String = db.query_row(
                "SELECT directory FROM managed_repository_caches WHERE project=? AND machine=?",
                rusqlite::params![project["id"].as_str(), id],
                |row| row.get(0),
            )?;
            assert_eq!(
                git(Path::new(&cache), &["rev-parse", "FETCH_HEAD"]),
                expected
            );
        }
        Route::Unavailable => assert_eq!(offsets, "0\n"),
        Route::Unpushed => {
            assert!(offsets.lines().count() >= 2, "{offsets}");
            assert_eq!(
                fs::read(checkout.join("private"))?,
                fs::read(source_repo.join("private"))?
            );
        }
    }
    Ok(())
}
