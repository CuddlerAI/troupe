use super::{Change, Peer, Reply};
use crate::control::sessions;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(5);
const SEGMENT: usize = 128 * 1024;

pub(super) async fn connect(core: &str) -> Result<Peer> {
    let mut peer = Peer::bounded(TIMEOUT).await?;
    let inventory = peer.call("machine.list", json!({})).await?;
    let machines = inventory["machines"]
        .as_array()
        .context("Missing Machine inventory")?;
    ensure!(
        !core.is_empty()
            && !machines
                .iter()
                .any(|machine| machine["name"] == core && machine["id"] != core),
        "Expected an hc Machine ID, not a Machine name"
    );
    Ok(peer)
}

async fn invoke(peer: &mut Peer, on: &str, argv: Value) -> Result<Value> {
    peer.call(
        "machine.exec",
        json!({"on":on,"argv":argv,"timeout":TIMEOUT.as_secs()}),
    )
    .await
}

fn output(reply: Value) -> Result<String> {
    sessions::exec_output(reply).map_err(|_| {
        anyhow::anyhow!("Cannot read .troupe response. Check trp on the primary Machine.")
    })
}

async fn exec(peer: &mut Peer, on: &str, argv: Value) -> Result<String> {
    output(invoke(peer, on, argv).await?)
}

pub(super) async fn require_uninitialized(peer: &mut Peer, on: &str, root: &str) -> Result<()> {
    let check = r#"test -d "$1" && test -x "$1" &&
test ! -e "$1/.troupe" && test ! -L "$1/.troupe""#;
    exec(peer, on, json!(["sh", "-c", check, "trp", root])).await?;
    Ok(())
}

async fn require_absent(peer: &mut Peer, on: &str, root: &str) -> Result<()> {
    let check = r#"set -eu
entry="$1/.troupe"
while [ ! -e "$entry" ] && [ ! -L "$entry" ]; do
    parent=$(dirname -- "$entry")
    test "$entry" != "$parent"
    if test -d "$parent"; then
        test -x "$parent"
        exit 0
    fi
    entry="$parent"
done
exit 1"#;
    exec(peer, on, json!(["sh", "-c", check, "trp", root])).await?;
    Ok(())
}

struct Upload {
    on: String,
    name: String,
    cleaned: bool,
}

async fn cleanup(peer: &mut Peer, on: &str, name: &str) -> Result<()> {
    let remove = r#"set -eu
dir="$HOME/$1"
test -d "$dir" || exit 0
test ! -L "$dir"
rm -f -- "$dir/change" "$dir"/part-*
rmdir -- "$dir""#;
    exec(peer, on, json!(["sh", "-c", remove, "trp", name])).await?;
    Ok(())
}

impl Drop for Upload {
    fn drop(&mut self) {
        if !self.cleaned {
            let on = self.on.clone();
            let name = self.name.clone();
            tokio::task::spawn_local(async move {
                if let Ok(mut peer) = Peer::bounded(TIMEOUT).await {
                    let _ = cleanup(&mut peer, &on, &name).await;
                }
            });
        }
    }
}

impl Upload {
    async fn send(&self, peer: &mut Peer, root: &str, data: &[u8], create: bool) -> Result<String> {
        let on = &self.on;
        let prepare = r#"set -eu
umask 077
dir="$HOME/$1"
mkdir -- "$dir"
i=0
while [ "$i" -lt "$2" ]; do
    : > "$dir/part-$i"
    i=$((i+1))
done
printf %s "$dir""#;
        let count = data.len().div_ceil(SEGMENT).to_string();
        let dir = exec(
            peer,
            on,
            json!(["sh", "-c", prepare, "trp", self.name, count]),
        )
        .await?;
        ensure!(
            dir.starts_with('/') && dir.ends_with(&format!("/{}", self.name)),
            "Invalid remote upload directory"
        );
        for (index, part) in data.chunks(SEGMENT).enumerate() {
            let part_path = Path::new(&dir).join(format!("part-{index}"));
            sessions::write_file(peer, Some(on), &part_path, part).await?;
        }
        let assemble = r#"set -eu
umask 077
i=0
while [ "$i" -lt "$2" ]; do
    cat -- "$1/part-$i" >> "$1/change"
    rm -f -- "$1/part-$i"
    i=$((i+1))
done
chmod 600 -- "$1/change"
test "$(wc -c < "$1/change")" -eq "$3""#;
        exec(
            peer,
            on,
            json!([
                "sh",
                "-c",
                assemble,
                "trp",
                dir,
                count,
                data.len().to_string()
            ]),
        )
        .await?;
        let mut argv = vec![
            "trp".to_owned(),
            "repo-config".to_owned(),
            root.to_owned(),
            "--file".to_owned(),
            format!("{dir}/change"),
        ];
        if create {
            argv.push("--create".to_owned());
        }
        exec(
            peer,
            on,
            Value::Array(argv.into_iter().map(Value::String).collect()),
        )
        .await
    }
}

pub(super) async fn remove(peer: &mut Peer, on: &str, root: &str, expected: &str) -> Result<Reply> {
    let text = exec(
        peer,
        on,
        json!(["trp", "repo-config", root, "--remove", expected]),
    )
    .await?;
    serde_json::from_str(&text).context("Invalid .troupe removal reply from primary Machine")
}

pub(super) async fn request(
    peer: &mut Peer,
    on: &str,
    root: &str,
    change: Option<Change>,
) -> Result<Reply> {
    request_inner(peer, on, root, change, false).await
}

pub(super) async fn request_strict(
    peer: &mut Peer,
    on: &str,
    root: &str,
    change: Option<Change>,
) -> Result<Reply> {
    request_inner(peer, on, root, change, true).await
}

pub(super) async fn create(
    peer: &mut Peer,
    on: &str,
    root: &str,
    files: &std::collections::BTreeMap<String, String>,
) -> Result<Reply> {
    let data = serde_json::to_vec(files)?;
    let mut upload = Upload {
        on: on.to_owned(),
        name: format!(".troupe-repo-{}", trp::channels::random_id()?),
        cleaned: false,
    };
    let response = upload.send(peer, root, &data, true).await;
    upload.cleaned = cleanup(peer, on, &upload.name).await.is_ok();
    let text = response?;
    serde_json::from_str(&text).context("Invalid .troupe creation reply from primary Machine")
}

async fn request_inner(
    peer: &mut Peer,
    on: &str,
    root: &str,
    change: Option<Change>,
    strict: bool,
) -> Result<Reply> {
    let text = if let Some(change) = change {
        let data = serde_json::to_vec(&change)?;
        let mut upload = Upload {
            on: on.to_owned(),
            name: format!(".troupe-repo-{}", trp::channels::random_id()?),
            cleaned: false,
        };
        let response = upload.send(peer, root, &data, false).await;
        upload.cleaned = cleanup(peer, on, &upload.name).await.is_ok();
        response?
    } else {
        let reply = match invoke(peer, on, json!(["trp", "repo-config", root])).await {
            Err(error) if !strict && crate::hc::kind(&error) == Some("machine_unknown") => {
                return Ok(Reply::Missing);
            }
            result => result?,
        };
        if reply["code"] != 0 {
            require_absent(peer, on, root).await?;
            return Ok(Reply::Missing);
        }
        output(reply)?
    };
    serde_json::from_str(&text).context("Invalid .troupe reply from primary Machine")
}
