use super::*;
use std::{
    os::unix::{fs::MetadataExt, net::UnixListener},
    process::Stdio,
    time::Instant,
};

#[test]
fn isolated_launch_agent_lifecycle() -> Result<()> {
    const ACTION: &str = "TRP_TEST_AGENT_ACTION";
    if let Ok(action) = env::var(ACTION) {
        let paths = Paths::resolve()?;
        let service = Service::launchd()?;
        return match action.as_str() {
            "install" => service.install(&paths),
            "restart" => service.restart(&paths),
            "uninstall" => service.uninstall(&paths),
            "status" => {
                let status = service.status(&paths)?;
                assert_eq!(status["serviceManager"], "launchd");
                assert_eq!(status["serviceName"], "ai.test.control");
                assert_eq!(status["installed"], true);
                assert_eq!(status["running"], true);
                Ok(())
            }
            _ => unreachable!(),
        };
    }
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let data = root.join("A & B");
    fs::create_dir(&data)?;
    fs::write(data.join("state.sqlite3"), "preserve")?;
    let _listener = UnixListener::bind(data.join("control.sock"))?;
    let script = |name: &str, body: &str| -> Result<()> {
        let file = root.join(name);
        fs::write(&file, format!("#!/bin/sh\nset -eu\n{body}\n"))?;
        fs::set_permissions(file, fs::Permissions::from_mode(0o700))?;
        Ok(())
    };
    script(
        "launchctl",
        r#"
echo "$*" >> "$HOME/log"
case "$1" in
    bootout)
        case "${BOOTOUT:-3}" in
            0|3) echo "${DRAIN:-0}" > "$HOME/remaining";;
        esac
        exit "${BOOTOUT:-3}";;
    bootstrap)
        if test -n "${DRAIN:-}" && test ! -f "$HOME/released"; then exit 37; fi
        echo -1 > "$HOME/remaining"
        test -x "$TROUPE_DATA_DIR/bin/trp" && test -f "$3";;
    print)
        if test -n "${NOT_LOADED:-}"; then exit 113; fi
        read -r remaining < "$HOME/remaining"
        if test "$remaining" = 0; then
            echo unloaded > "$HOME/unloaded"
            exit 113
        fi
        if test "$remaining" -gt 0; then echo "$((remaining - 1))" > "$HOME/remaining"; fi
        echo "state = ${STATE:-running}"
        echo "last exit code = 1";;
    *) exit 10;;
esac"#,
    )?;
    script("herdr-core", r#"echo "$HC_SESSION $*" >> "$HOME/log""#)?;
    let run = |action: &str| {
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "service::launchd_tests::isolated_launch_agent_lifecycle",
            "--nocapture",
        ])
        .env_clear()
        .current_dir(root)
        .env("HOME", root)
        .env("PATH", root)
        .env(ACTION, action)
        .env("TROUPE_LAUNCHD_LABEL", "ai.test.control")
        .env("TROUPE_LAUNCH_AGENTS_DIR", root.join("agents"))
        .env("TROUPE_DATA_DIR", &data)
        .env("TROUPE_CONFIG_DIR", root.join("config<>'\""))
        .env("TROUPE_HC_SESSION", "tp-agent")
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("HTTPS_PROXY", "http://example.test/?a=1&b=2");
        cmd
    };
    let ok = |action| -> Result<()> {
        let out = run(action).output()?;
        assert!(out.status.success(), "{out:?}");
        Ok(())
    };
    let plist = root.join("agents/ai.test.control.plist");
    for (key, bad) in [
        ("TROUPE_LAUNCHD_LABEL", "a/../b"),
        ("HTTPS_PROXY", "x\ny"),
        ("TROUPE_CONFIG_DIR", "/x\ry"),
        ("TROUPE_LAUNCH_AGENTS_DIR", "/x\ny"),
        ("TROUPE_HC_SESSION", "foo\n"),
        ("PATH", "a\nb"),
    ] {
        assert!(
            !run("install").env(key, bad).output()?.status.success(),
            "{key}"
        );
        assert!(!data.join("bin/trp").exists());
        assert!(!plist.exists());
    }
    ok("install")?;
    ok("status")?;
    let xml = fs::read_to_string(&plist)?;
    assert!(xml.contains("<!-- Managed by trp control install -->"));
    assert!(xml.contains("config&lt;&gt;&apos;&quot;"));
    assert!(xml.contains("A &amp; B/bin/trp"));
    let parsed = Command::new("python3").arg("-c").arg(r#"
import os, plistlib, sys
p = plistlib.load(open('agents/ai.test.control.plist', 'rb'))
data = os.path.join(sys.argv[1], 'A & B')
assert p['Label'] == 'ai.test.control'
assert p['ProgramArguments'] == [data + '/bin/trp', 'control']
assert p['RunAtLoad'] is True and p['KeepAlive'] == {'SuccessfulExit': False}
assert p['Umask'] == 63
for k in ('StandardErrorPath', 'StandardOutPath'):
    assert os.path.dirname(p[k]) == data
e = p['EnvironmentVariables']
assert e['TROUPE_DATA_DIR'] == data and e['TROUPE_HC_SESSION'] == 'tp-agent'
assert e['HTTPS_PROXY'] == 'http://example.test/?a=1&b=2'
for d in (sys.argv[1]+'/.local/bin','/opt/homebrew/bin','/usr/local/bin','/usr/bin','/bin','/usr/sbin','/sbin'):
    assert d in e['PATH'].split(':')
"#).arg(root).current_dir(root).status()?;
    assert!(parsed.success());
    let uid = rustix::process::getuid().as_raw();
    let log = root.join("log");
    let first = fs::read_to_string(&log)?;
    assert!(first.contains(&format!("bootstrap gui/{uid} {}", plist.display())));
    assert!(
        first.ends_with(&format!(
            "print gui/{uid}/ai.test.control\ntp-agent server start\n"
        )),
        "{first}"
    );
    ok("install")?;
    ok("restart")?;
    assert!(fs::read_to_string(&log)?.contains(&format!("bootout gui/{uid} ")));
    let inodes = || -> Result<_> {
        Ok((
            fs::metadata(data.join("bin/trp"))?.ino(),
            fs::metadata(&plist)?.ino(),
        ))
    };
    let before = inodes()?;
    assert!(
        !run("install")
            .env("BOOTOUT", "1")
            .output()?
            .status
            .success()
    );
    assert_eq!(
        inodes()?,
        before,
        "Keep both installed files if bootout fails"
    );
    let unloaded = root.join("unloaded");
    let released = root.join("released");
    for action in ["restart", "install"] {
        fs::remove_file(&unloaded)?;
        let original = inodes()?;
        let lock = crate::directory_lock(&data)?;
        let mut child = run(action)
            .env("BOOTOUT", "0")
            .env("DRAIN", "2")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let until = Instant::now() + Duration::from_secs(10);
        while !unloaded.exists() && child.try_wait()?.is_none() && Instant::now() < until {
            troupe_testkit::blocking_sleep(Duration::from_millis(10));
        }
        troupe_testkit::blocking_sleep(Duration::from_millis(150));
        let during_shutdown = inodes()?;
        fs::write(&released, "")?;
        drop(lock);
        let result = child.wait_with_output()?;
        assert!(
            unloaded.exists(),
            "{action} must wait for launchctl print to report the old job unloaded before bootstrap"
        );
        assert_eq!(
            during_shutdown, original,
            "Wait for control.lock before replacing bin/trp or the plist"
        );
        assert!(
            result.status.success(),
            "{action} must wait for control.lock before bootstrap: {result:?}"
        );
        if action == "install" {
            assert_ne!(inodes()?, original);
        }
        fs::remove_file(&released)?;
    }
    let failed = run("restart").env("STATE", "waiting").output()?;
    assert!(!failed.status.success());
    assert!(String::from_utf8(failed.stderr)?.contains("failed to initialize"));
    assert!(
        !run("uninstall")
            .env("BOOTOUT", "1")
            .output()?
            .status
            .success()
    );
    assert!(plist.exists());
    assert!(
        !run("uninstall")
            .env("BOOTOUT", "5")
            .output()?
            .status
            .success()
    );
    assert!(plist.exists());
    assert!(
        run("uninstall")
            .env("BOOTOUT", "5")
            .env("NOT_LOADED", "1")
            .output()?
            .status
            .success()
    );
    ok("uninstall")?;
    assert!(!plist.exists());
    assert_eq!(fs::read_to_string(data.join("state.sqlite3"))?, "preserve");
    let before = fs::read_to_string(&log)?;
    fs::write(
        &plist,
        "<plist><!-- Managed by trp control install --></plist>",
    )?;
    for action in ["uninstall", "install", "restart"] {
        assert!(!run(action).output()?.status.success());
        assert!(plist.exists());
    }
    assert_eq!(fs::read_to_string(log)?, before);
    Ok(())
}
