use super::{dispatch_command, options};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{fs::File, io};

pub(crate) fn command_name(method: &Value) -> Option<&str> {
    method
        .as_str()
        .filter(|method| method.starts_with("project.") || method.starts_with("widget."))
}

fn read_json(path: &str) -> Result<Value> {
    if path == "-" {
        Ok(serde_json::from_reader(io::stdin().lock())?)
    } else {
        Ok(serde_json::from_reader(
            File::open(path).with_context(|| format!("open {path}"))?,
        )?)
    }
}

pub(crate) fn run(group: &str, action: &str, args: &[&str]) -> Result<()> {
    let (method, mut input, flags, json_option) = match (group, action, args) {
        ("project", "get", []) => return dispatch_command("project.get", json!({})),
        ("project", "export-config", [mode @ ("init" | "update")]) => {
            return dispatch_command("project.exportConfig", json!({"mode": mode}));
        }
        ("project", "check-config", [directory]) if !directory.starts_with('-') => {
            dispatch_command("project.checkConfig", json!({}))?;
            crate::config::repo::files::check_candidate(std::path::Path::new(directory))?;
            println!("{}", json!({"status":"ok"}));
            return Ok(());
        }
        ("widget", "schema" | "list", []) => {
            return dispatch_command(&format!("widget.{action}"), json!({}));
        }
        ("widget", "get" | "refresh", [id]) => {
            return dispatch_command(&format!("widget.{action}"), json!({"widgetId":id}));
        }
        ("widget", "refresh", []) => return dispatch_command("widget.refresh", json!({})),
        ("widget", "export", []) => return dispatch_command("widget.export", json!({})),
        ("widget", "export", ["--widget", id]) => {
            return dispatch_command("widget.export", json!({"widgetId":id}));
        }
        ("project", "set-branch", [branch, flags @ ..]) if !branch.starts_with('-') => (
            "project.setBranch",
            json!({"integrationBranch":branch}),
            flags,
            None,
        ),
        ("widget", "delete", [id, flags @ ..]) => {
            ("widget.delete", json!({"widgetId":id}), flags, None)
        }
        ("project", "set-team", flags) => (
            "project.setTeam",
            json!({}),
            flags,
            Some(("--json", "roles")),
        ),
        ("widget", "upsert", flags) => (
            "widget.upsert",
            json!({}),
            flags,
            Some(("--json", "widget")),
        ),
        ("widget", "layout", flags) => (
            "widget.layout",
            json!({}),
            flags,
            Some(("--json", "layout")),
        ),
        ("widget", "import", flags) => (
            "widget.import",
            json!({}),
            flags,
            Some(("--file", "template")),
        ),
        _ => bail!("Invalid trp {group} {action} arguments. See trp --help."),
    };
    let mut pairs = Vec::new();
    let mut flags = flags.iter().copied();
    while let Some(flag) = flags.next() {
        match (method, flag) {
            ("widget.upsert", "--pin") | ("widget.import", "--overwrite") => {
                let key = &flag[2..];
                ensure!(input.get(key).is_none(), "repeated {flag}");
                input[key] = json!(true);
            }
            _ => {
                pairs.push(flag);
                pairs.push(
                    flags
                        .next()
                        .with_context(|| format!("missing value for {flag}"))?,
                );
            }
        }
    }
    let mut accepted = vec!["--expected-revision"];
    if let Some((flag, _)) = json_option {
        accepted.push(flag);
    }
    let opts = options(&pairs, &accepted)?;
    let revision = opts
        .get("--expected-revision")
        .context("--expected-revision REV is required")?
        .parse::<u64>()?;
    input["expectedRevision"] = json!(revision);
    if let Some((flag, key)) = json_option {
        input[key] = read_json(
            opts.get(flag)
                .with_context(|| format!("{flag} FILE|- is required"))?,
        )?;
    }
    dispatch_command(method, input)
}
