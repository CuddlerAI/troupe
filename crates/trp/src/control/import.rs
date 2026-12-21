use super::*;
use crate::{
    config::{check, is_markdown_path, path_is_local},
    hc::Peer,
};
use troupe_contract::{config::MachineAddress, domain::Machine, events::Event};

type Shared = Rc<RefCell<State>>;

const READ_LIMIT: u64 = 60;
const COPY_LIMIT: usize = 8 * 1024 * 1024;
const LINKS_CHECK: Duration = Duration::from_millis(500);

pub(super) fn watch_links(state: Shared) {
    task::spawn_local(async move {
        let mut tick = time::interval(LINKS_CHECK);
        loop {
            tick.tick().await;
            if let Err(error) = push_links_problem(&state) {
                eprintln!("Failed to publish import link status: {error:#}");
            }
        }
    });
}

fn push_links_problem(state: &Shared) -> Result<()> {
    let mut s = state.borrow_mut();
    let problem = crate::config::import_links_problem(&s.config);
    if problem == s.links_problem_pushed {
        return Ok(());
    }
    let problem = match s.read_config() {
        Ok(()) => s.accepted.links_problem.clone(),
        Err(error) => {
            eprintln!("Cannot read configuration {}", error.message);
            problem
        }
    };
    if problem == s.links_problem_pushed {
        return Ok(());
    }
    s.store.append_event(&Event::ImportLinksProblemChanged {
        problem: problem.clone(),
    })?;
    s.links_problem_pushed = problem;
    let latest = s.store.latest()?;
    s.changes.send_replace(latest);
    Ok(())
}

const LIST: &str = r#"mode=$1 p=$2
if [ "$mode" = file ]; then
  if [ -L "$p" ] || [ ! -f "$p" ]; then echo "Import source must be a regular file" >&2; exit 3; fi
elif [ -L "$p" ] || { [ ! -f "$p" ] && [ ! -d "$p" ]; }; then
  echo "Import path must be a file or directory" >&2; exit 3
fi
if [ -f "$p" ]; then
  case "$p" in *.[mM][dD]) ;; *) echo "Only Markdown files can be imported" >&2; exit 3 ;; esac
fi
exec find "$p" -type f -name '*.[mM][dD]' -exec sh -c 'for f do [ -r "$f" ] || { echo "Cannot read $f" >&2; exit 4; }; n=$(($(wc -c < "$f"))) && printf "%s\0%s\0" "$f" "$n" && { [ "$n" -eq 0 ] || head -c "$n" "$f"; } && printf "\0" || exit 4; done' trp {} +
"#;

enum Origin {
    Control,
    Ssh(Box<Machine>),
    Desktop(String),
}

pub(super) fn handles(method: &str) -> bool {
    matches!(method, "config.previewImport" | "config.import")
}

pub(super) async fn request(
    state: &Shared,
    client: &str,
    method: &str,
    req: &Value,
) -> std::result::Result<Value, Fault> {
    let value = match method {
        "config.previewImport" => {
            let source: ImportSource = params(req)?;
            let candidates = match origin(state, client, &source)? {
                Origin::Control => state.borrow().accepted.preview_import(&source)?,
                Origin::Ssh(machine) => {
                    let files = read(&machine, &source.path, false)
                        .await?
                        .into_iter()
                        .map(|(path, text)| (without_content(&source, path), text))
                        .collect();
                    state.borrow().accepted.preview_copies(files)
                }
                Origin::Desktop(text) => state
                    .borrow()
                    .accepted
                    .preview_copies(vec![(without_content(&source, source.path.clone()), text)]),
            };
            serde_json::to_value(candidates)
        }
        "config.import" => {
            let input: ApplyImport = params(req)?;
            let content = match origin(state, client, &input.source)? {
                Origin::Control => None,
                Origin::Ssh(machine) => {
                    let mut files = read(&machine, &input.source.path, true).await?;
                    check(files.len() == 1, "Import source must be a regular file")?;
                    files.pop().map(|(_, text)| text)
                }
                Origin::Desktop(text) => Some(text),
            };
            let mut state = state.borrow_mut();
            let mut catalog = Catalog::read(&state.config)?;
            let key = match content {
                None => catalog.import(&input)?,
                Some(text) => catalog.import_copy(&input, text)?,
            };
            state.publish_config(catalog)?;
            serde_json::to_value(key)
        }
        _ => return Err((-32601, "Method not implemented").into()),
    };
    value.map_err(|error| Fault::from(anyhow::Error::from(error)))
}

fn without_content(source: &ImportSource, path: String) -> ImportSource {
    ImportSource {
        machine_id: source.machine_id.clone(),
        path,
        content: None,
    }
}

fn origin(
    state: &Shared,
    client: &str,
    source: &ImportSource,
) -> std::result::Result<Origin, Fault> {
    let absolute = Path::new(&source.path).is_absolute();
    if let Some(content) = &source.content {
        if let Some(id) = &source.machine_id {
            let owner = internal(state.borrow().store.desktop_client(&id.0))?;
            check(
                owner.as_deref() == Some(client),
                "Attached files must come from the requesting desktop",
            )?;
        }
        check(absolute, "Import path must be absolute")?;
        check(
            is_markdown_path(Path::new(&source.path)),
            "Only Markdown files can be imported",
        )?;
        check(
            content.len() <= COPY_LIMIT,
            "Cannot import a file larger than 8 MiB",
        )?;
        return Ok(Origin::Desktop(content.clone()));
    }
    let id = match &source.machine_id {
        Some(id) if !path_is_local(Some(id)) => id,
        _ => return Ok(Origin::Control),
    };
    let machine = internal(state.borrow().store.machines())?
        .into_iter()
        .find(|machine| machine.id.0 == id.0)
        .ok_or_else(|| Fault::invalid(format!("Import source Machine not found: {}", id.0)))?;
    match machine.address {
        MachineAddress::Control {} => Ok(Origin::Control),
        MachineAddress::Ssh { .. } => {
            check(absolute, "Import path must be absolute")?;
            Ok(Origin::Ssh(Box::new(machine)))
        }
        MachineAddress::Desktop { .. } => Err(Fault::invalid(
            "The client must read desktop files and send them in content".into(),
        )),
    }
}

async fn read(
    machine: &Machine,
    path: &str,
    file_only: bool,
) -> std::result::Result<Vec<(String, String)>, Fault> {
    let name = &machine.config.name;
    let unreachable = |error: anyhow::Error| {
        Fault::invalid(format!("Cannot connect to Machine {name}: {error:#}"))
    };
    let core = machine.hc_machine_id.clone().ok_or_else(|| {
        Fault::invalid(format!(
            "Machine {name} has no hc identity. Check the Machine again."
        ))
    })?;
    let mut peer = Peer::bounded(Duration::from_secs(10))
        .await
        .map_err(unreachable)?;
    peer.set_io_timeout(Duration::from_secs(READ_LIMIT + 30));
    let on = sessions::route(&mut peer, &core)
        .await
        .map_err(unreachable)?;
    let mode = if file_only { "file" } else { "any" };
    let result = peer
        .call(
            "machine.exec",
            json!({"on": on, "argv": ["sh", "-c", LIST, "trp", mode, path], "timeout": READ_LIMIT}),
        )
        .await
        .map_err(unreachable)?;
    let output = |key: &str| {
        internal(
            STANDARD
                .decode(result[key].as_str().unwrap_or(""))
                .context("Cannot decode hc output"),
        )
    };
    if result["timed_out"] == true {
        return Err(Fault::invalid(format!(
            "Timed out reading import source on Machine {name}"
        )));
    }
    if result["code"] != 0 {
        let stderr = String::from_utf8_lossy(&output("stderr")?)
            .trim()
            .to_owned();
        return Err(Fault::invalid(format!(
            "Cannot read {path} on Machine {name}: {stderr}"
        )));
    }
    if result["truncated"] == true {
        return Err(Fault::invalid(
            "Markdown files exceed 8 MiB. Select a smaller directory or a single file.".into(),
        ));
    }
    records(&output("stdout")?)
}

fn records(mut rest: &[u8]) -> std::result::Result<Vec<(String, String)>, Fault> {
    let changed = || Fault::invalid("Import source changed during read. Try again.".into());
    let field = |bytes: &[u8]| {
        let end = bytes.iter().position(|b| *b == 0)?;
        Some((bytes[..end].to_vec(), end + 1))
    };
    let mut files = Vec::new();
    while !rest.is_empty() {
        let (path, used) = field(rest).ok_or_else(changed)?;
        rest = &rest[used..];
        let (size, used) = field(rest).ok_or_else(changed)?;
        rest = &rest[used..];
        let size: usize = String::from_utf8(size)
            .ok()
            .and_then(|size| size.parse().ok())
            .ok_or_else(changed)?;
        if rest.get(size) != Some(&0) {
            return Err(changed());
        }
        let path = String::from_utf8(path)
            .map_err(|_| Fault::invalid("Import path is not UTF-8".into()))?;
        let text = String::from_utf8(rest[..size].to_vec())
            .map_err(|_| Fault::invalid(format!("Cannot read {path}: expected UTF-8 text")))?;
        rest = &rest[size + 1..];
        files.push((path, text));
    }
    files.sort();
    Ok(files)
}
