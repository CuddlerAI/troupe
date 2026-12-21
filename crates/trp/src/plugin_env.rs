use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{Mode, OFlags, open};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader},
    os::unix::{fs::MetadataExt, process::CommandExt},
    process::Command,
};

const CREDENTIAL_PERMISSIONS: &str =
    "The credential file must be a regular file owned by the current user with permissions 600";

fn dotenv_value(raw: &str) -> Result<&str> {
    let raw = raw.trim();
    if let Some(quote @ ('\'' | '"')) = raw.chars().next() {
        let (value, tail) = raw[1..]
            .split_once(quote)
            .context("Missing closing quote in credential file")?;
        ensure!(
            tail.trim().is_empty() || tail.trim_start().starts_with('#'),
            "Invalid text after closing quote in credential file"
        );
        Ok(value)
    } else {
        Ok(raw
            .split_once(char::is_whitespace)
            .and_then(|(word, tail)| tail.trim_start().starts_with('#').then_some(word))
            .unwrap_or(raw))
    }
}

fn load(path: &str, allow: &BTreeSet<&str>, child: &mut Command) -> Result<()> {
    let file = File::from(
        open(
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .context("Cannot open credential file")?,
    );
    let stat = file.metadata()?;
    ensure!(
        stat.is_file()
            && stat.uid() == rustix::process::geteuid().as_raw()
            && stat.mode() & 0o7777 == 0o600,
        CREDENTIAL_PERMISSIONS
    );
    let mut found = BTreeSet::new();
    for line in BufReader::new(file).lines() {
        let line = line.context("Cannot read dotenv text")?;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, raw) = line
            .strip_prefix("export ")
            .unwrap_or(line)
            .split_once('=')
            .context("Missing assignment in credential file")?;
        let key = key.trim();
        ensure!(
            crate::plugin::identifier(key),
            "Invalid variable name in credential file"
        );
        if allow.contains(key) {
            let value = dotenv_value(raw)?;
            ensure!(!value.contains('\0'), "Invalid value in credential file");
            child.env(key, value);
            found.insert(key.to_owned());
        }
    }
    ensure!(
        allow.iter().all(|k| found.contains(*k)),
        "Missing allowed variable in credential file"
    );
    Ok(())
}

pub fn run(args: &[&str]) -> Result<()> {
    let sep = args
        .iter()
        .position(|s| *s == "--")
        .context("Expected -- and a command")?;
    let (options, rest) = args.split_at(sep);
    let (program, argv) = rest[1..].split_first().context("Missing command")?;
    let mut child = Command::new(program);
    configure(&mut child, options)?;
    Err(child.args(argv).exec().into())
}

pub fn configure(child: &mut Command, options: &[&str]) -> Result<()> {
    let mut unset = options.iter().copied().peekable();
    while let Some(flag) = unset.next() {
        if flag == "--unset" {
            let key = unset.next().context("Missing variable name")?;
            ensure!(crate::plugin::permitted(key), "Invalid variable name");
            child.env_remove(key);
        }
    }
    let files = credential_files(options)?;
    let mut exported = BTreeSet::new();
    for (path, allow) in files {
        ensure!(
            allow.iter().all(|key| exported.insert(*key)),
            "Same variable configured in different credential files"
        );
        load(path, &allow, child)?;
    }
    Ok(())
}

fn credential_files<'a>(options: &'a [&'a str]) -> Result<BTreeMap<&'a str, BTreeSet<&'a str>>> {
    let mut files: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut current = None;
    let mut opts = options.iter().copied().peekable();
    while let Some(flag) = opts.next() {
        match flag {
            "--env-file" => current = Some(opts.next().context("Missing credential path")?),
            "--unset" => {
                let key = opts.next().context("Missing variable name")?;
                ensure!(crate::plugin::permitted(key), "Invalid variable name");
            }
            "--allow" => {
                let file = current.context("--allow requires a preceding --env-file")?;
                let mut count = 0;
                while let Some(&key) = opts.peek().filter(|k| !k.starts_with("--")) {
                    ensure!(crate::plugin::permitted(key), "Invalid variable name");
                    files.entry(file).or_default().insert(key);
                    opts.next();
                    count += 1;
                }
                ensure!(count > 0, "Missing variable name");
            }
            _ => bail!("Invalid exec-with-env argument"),
        }
    }
    if let Some(path) = current {
        ensure!(files.contains_key(path), "Missing --allow");
    }
    Ok(files)
}

pub fn check(args: &[&str]) -> Result<()> {
    let sep = args.iter().position(|s| *s == "--").unwrap_or(args.len());
    let result = (|| {
        let files = credential_files(&args[..sep])?;
        let mut child = Command::new("true");
        let mut exported = BTreeSet::new();
        for (path, allow) in files {
            ensure!(
                allow.iter().all(|key| exported.insert(*key)),
                "Same variable configured in different credential files"
            );
            load(path, &allow, &mut child)?;
        }
        Ok::<_, anyhow::Error>(())
    })();
    match result {
        Ok(()) => println!("ready"),
        Err(error) if error.to_string() == CREDENTIAL_PERMISSIONS => println!("permission"),
        Err(_) => println!("invalid"),
    }
    Ok(())
}
