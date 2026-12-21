use std::process::Command;

pub fn trp_build_version() -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_trp"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .strip_prefix("trp ")
        .unwrap()
        .to_owned()
}
