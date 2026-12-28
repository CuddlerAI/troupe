use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::os::unix::fs::{FileExt, PermissionsExt};
use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, ErrorKind, Read, Seek, Write},
    path::{Path, PathBuf},
    process::Command as BlockingCommand,
};
use tempfile::{NamedTempFile, TempPath};

#[cfg(test)]
mod release_binary;

const REPO: &str = env!("TROUPE_RELEASE_REPO");
const RELEASES: &str = concat!(
    "https://github.com/",
    env!("TROUPE_RELEASE_REPO"),
    "/releases/download"
);

fn gh_paths(home: Option<&OsStr>) -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from("gh")];
    if let Some(home) = home.map(Path::new).filter(|path| path.is_absolute()) {
        paths.push(home.join(".local/bin/gh"));
    }
    #[cfg(target_os = "macos")]
    paths.extend(["/opt/homebrew/bin/gh", "/usr/local/bin/gh"].map(PathBuf::from));
    #[cfg(not(target_os = "macos"))]
    paths.extend(["/usr/local/bin/gh", "/usr/bin/gh"].map(PathBuf::from));
    paths
}

pub(super) struct Artifact {
    pub file: File,
    digest: String,
}

impl Artifact {
    fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash)?;
        let digest = format!("{:x}", hash.finalize());
        file.rewind()?;
        Ok(Self { file, digest })
    }
}

#[derive(Debug)]
struct DownloadFailed(String);

impl std::fmt::Display for DownloadFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DownloadFailed {}

fn download(mirror: Option<&str>, tag: &str, name: &str, destination: &Path) -> Result<()> {
    let base = mirror.unwrap_or(RELEASES).trim_end_matches('/');
    let url = format!("{base}/{tag}/{name}");
    let protocols = if base.starts_with("http://") {
        "=http,https"
    } else {
        "=https"
    };
    let output = BlockingCommand::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--location",
            "--proto",
            protocols,
            "--proto-redir",
            protocols,
            "--connect-timeout",
            "10",
            "--max-time",
            "120",
            "--output",
        ])
        .arg(destination)
        .arg("--")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if output.is_ok_and(|status| status.success()) {
        return Ok(());
    }
    if mirror.is_none()
        && download_with_gh(
            gh_paths(env::var_os("HOME").as_deref())
                .into_iter()
                .map(BlockingCommand::new),
            tag,
            name,
            destination,
        )
    {
        return Ok(());
    }
    anyhow::bail!(DownloadFailed(format!(
        "could not download {name} for {tag}"
    )))
}

fn download_with_gh(
    candidates: impl IntoIterator<Item = BlockingCommand>,
    tag: &str,
    name: &str,
    destination: &Path,
) -> bool {
    for mut command in candidates {
        match command
            .args([
                "release",
                "download",
                tag,
                "--repo",
                REPO,
                "--pattern",
                name,
                "--clobber",
                "--output",
            ])
            .arg(destination)
            .env("GH_PROMPT_DISABLED", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Ok(status) => return status.success(),
            Err(_) => return false,
        }
    }
    false
}

fn checksum_entry(line: &str) -> Option<(&str, &str)> {
    let mut fields = line.split_whitespace();
    let digest = fields.next()?;
    let filename = fields.next()?;
    fields
        .next()
        .is_none()
        .then_some((digest, filename.strip_prefix('*').unwrap_or(filename)))
}

fn expected_digest(manifest: &str, name: &str) -> Result<Option<String>> {
    let mut matching = manifest
        .lines()
        .filter_map(checksum_entry)
        .filter_map(|(digest, filename)| (filename == name).then_some(digest));
    let Some(digest) = matching.next() else {
        return Ok(None);
    };
    ensure!(
        digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit())
            && matching.next().is_none(),
        "invalid target digest in SHA256SUMS"
    );
    Ok(Some(digest.to_ascii_lowercase()))
}

fn validate_target(target: &str) -> Result<()> {
    ensure!(
        matches!(
            target,
            "x86_64-unknown-linux-musl"
                | "aarch64-unknown-linux-musl"
                | "aarch64-apple-darwin"
                | "x86_64-apple-darwin"
        ),
        "unsupported Machine platform"
    );
    Ok(())
}

fn native_target() -> Option<&'static str> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-musl"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        _ => None,
    }
}

fn release_tag(channel: &str, version: &str, commit: &str) -> String {
    if channel == "dev" {
        format!("trp-dev-{commit}")
    } else {
        format!("v{version}")
    }
}

pub fn cache_binary(target: &str, digest: &str) -> Result<()> {
    const LIMIT: u64 = 128 * 1024 * 1024;
    validate_target(target)?;
    ensure!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')),
        "invalid SHA-256"
    );
    let source = ReleaseSource::from_env()?;
    fs::create_dir_all(&source.dir)?;
    let mut temp = NamedTempFile::new_in(&source.dir)?;
    let size = io::copy(&mut io::stdin().lock().take(LIMIT + 1), &mut temp)?;
    ensure!(
        size > 0 && size <= LIMIT,
        "empty trp binary or larger than 128 MiB"
    );
    let name = format!("trp-{target}");
    ensure!(
        Artifact::open(temp.path())?.digest == digest,
        "SHA-256 mismatch for {name}"
    );
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))?;
    let path = temp.into_temp_path();
    if native_target() == Some(target) {
        verify_local_build(&path)?;
    }
    let tag = release_tag(
        env!("TROUPE_BUILD_CHANNEL"),
        env!("CARGO_PKG_VERSION"),
        env!("TROUPE_BUILD_COMMIT"),
    );
    source.publish(&tag, &name, digest, path, None)
}

fn verify_local_build(path: &Path) -> Result<()> {
    use tokio::io::AsyncReadExt;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let mut child = Command::new(path)
            .arg("--version")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let expected = format!("trp {}", crate::build_info::version());
        let mut stdout = Vec::new();
        let status = time::timeout(Duration::from_secs(5), async {
            child
                .stdout
                .take()
                .expect("piped stdout")
                .take(expected.len() as u64 + 2)
                .read_to_end(&mut stdout)
                .await?;
            child.wait().await
        })
        .await
        .context("trp version check timed out")??;
        let line = stdout.strip_suffix(b"\n").unwrap_or(&stdout);
        ensure!(
            status.success() && line == expected.as_bytes(),
            "wrong trp build fingerprint"
        );
        Ok(())
    })
}

struct ReleaseBuild<'a> {
    version: &'a str,
    channel: &'a str,
    commit: &'a str,
}

fn parse_build(build: &str) -> Result<ReleaseBuild<'_>> {
    semver::Version::parse(build)?;
    let (version, metadata) = build
        .split_once('+')
        .context("missing control plane build fingerprint")?;
    let mut parts = metadata.split('.');
    let commit = parts.next().unwrap_or_default();
    let channel = parts.next().unwrap_or_default();
    let contract = troupe_contract::openrpc::version().trim_start_matches("sha256:");
    ensure!(
        commit.len() == 12
            && commit
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
            && channel.starts_with(|c: char| c.is_ascii_lowercase())
            && channel
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            && parts.next() == Some(contract)
            && parts.next().is_none(),
        "invalid control plane build fingerprint"
    );
    Ok(ReleaseBuild {
        version,
        channel,
        commit,
    })
}

pub(super) fn binary_for_build(target: &str, build: &str) -> Result<Artifact> {
    let build = parse_build(build)?;
    ReleaseSource::from_env()?.binary_for(target, build, false)
}

pub(super) fn binary(target: &str) -> Result<Artifact> {
    let build = ReleaseBuild {
        channel: env!("TROUPE_BUILD_CHANNEL"),
        version: env!("CARGO_PKG_VERSION"),
        commit: env!("TROUPE_BUILD_COMMIT"),
    };
    ReleaseSource::from_env()?.binary_for(target, build, true)
}

struct ReleaseSource {
    dir: PathBuf,
    mirror: Option<String>,
}

impl ReleaseSource {
    fn from_env() -> Result<Self> {
        let dir = env::var_os("TROUPE_TRP_BIN_DIR")
            .map(PathBuf::from)
            .unwrap_or(crate::Paths::resolve()?.data.join("bin"));
        let mirror = env::var("TROUPE_TRP_RELEASE_BASE_URL").ok();
        Ok(Self { dir, mirror })
    }

    fn binary_for(
        &self,
        target: &str,
        build: ReleaseBuild<'_>,
        allow_local_override: bool,
    ) -> Result<Artifact> {
        validate_target(target)?;
        let name = format!("trp-{target}");
        let local = self.dir.join(&name);
        if allow_local_override && local.try_exists()? {
            return Artifact::open(&local);
        }
        fs::create_dir_all(&self.dir)?;
        let ReleaseBuild {
            channel,
            version,
            commit,
        } = build;
        let tag = release_tag(channel, version, commit);
        match self.release_binary(&tag, &name) {
            Err(error) if channel != "dev" && error.is::<DownloadFailed>() => {
                self.release_binary(&format!("trp-{channel}-{commit}"), &name)
            }
            result => result,
        }
    }

    fn cache_lock(&self) -> Result<File> {
        let lock = File::options()
            .create(true)
            .append(true)
            .open(self.dir.join("cache.lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    fn manifest(&self, tag: &str) -> Result<String> {
        match fs::read_to_string(self.dir.join(tag).join("SHA256SUMS")) {
            Ok(sums) => Ok(sums),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error.into()),
        }
    }

    fn publish(
        &self,
        tag: &str,
        name: &str,
        digest: &str,
        binary: TempPath,
        download_sums: Option<&str>,
    ) -> Result<()> {
        let _guard = self.cache_lock()?;
        let cache = self.dir.join(tag);
        let mut sums = self.manifest(tag)?;
        if let Some(download_sums) = download_sums {
            if let Some(current) = expected_digest(&sums, name)? {
                ensure!(
                    current == digest,
                    "trp cache changed during download; retry"
                );
                binary.persist(cache.join(name))?;
                return Ok(());
            }
            if sums.is_empty() {
                sums.push_str(download_sums);
            }
        }
        fs::create_dir_all(&cache)?;
        let mut manifest = NamedTempFile::new_in(&cache)?;
        for line in sums.lines() {
            if checksum_entry(line).is_none_or(|(_, filename)| filename != name) {
                writeln!(manifest, "{line}")?;
            }
        }
        writeln!(manifest, "{digest}  {name}")?;
        binary.persist(cache.join(name))?;
        manifest.persist(cache.join("SHA256SUMS"))?;
        Ok(())
    }

    fn release_binary(&self, tag: &str, name: &str) -> Result<Artifact> {
        let lock = self.cache_lock()?;
        let sums = self.manifest(tag)?;
        let expected = expected_digest(&sums, name)?;
        let cached = self.dir.join(tag).join(name);
        if let Some(expected) = &expected
            && cached.try_exists()?
        {
            let artifact = Artifact::open(&cached)?;
            if artifact.digest == *expected {
                return Ok(artifact);
            }
        }
        drop(lock);
        let (expected, sums) = match expected {
            Some(digest) => (digest, sums),
            None => {
                let temp = NamedTempFile::new_in(&self.dir)?;
                download(self.mirror.as_deref(), tag, "SHA256SUMS", temp.path())?;
                let sums = fs::read_to_string(temp.path())?;
                let digest =
                    expected_digest(&sums, name)?.context("missing target in SHA256SUMS")?;
                (digest, sums)
            }
        };
        let temp = NamedTempFile::new_in(&self.dir)?;
        download(self.mirror.as_deref(), tag, name, temp.path())?;
        let artifact = Artifact::open(temp.path())?;
        ensure!(artifact.digest == expected, "SHA-256 mismatch for {name}");
        self.publish(tag, name, &expected, temp.into_temp_path(), Some(&sums))?;
        Ok(artifact)
    }
}

pub async fn trp(route: &str) -> Result<()> {
    let platform = run(hc()?.args(["exec", "--on", route, "--", "uname", "-sm"])).await?;
    ensure!(
        platform.status.success(),
        "could not identify remote platform"
    );
    let target = match std::str::from_utf8(&platform.stdout)?.trim() {
        "Linux x86_64" => "x86_64-unknown-linux-musl",
        "Linux aarch64" => "aarch64-unknown-linux-musl",
        "Darwin arm64" => "aarch64-apple-darwin",
        "Darwin x86_64" => "x86_64-apple-darwin",
        _ => anyhow::bail!("unsupported Machine platform"),
    };
    let artifact = tokio::task::spawn_blocking(move || binary(target))
        .await?
        .map_err(|error| {
            if error.is::<DownloadFailed>() {
                error.context(format!("could not download trp-{target}"))
            } else {
                error
            }
        })?;
    let mut peer = crate::hc::Peer::bounded(Duration::from_secs(45)).await?;
    let staging = run(hc()?.args([
        "exec",
        "--on",
        route,
        "--",
        "sh",
        "-c",
        r#"set -eu; mkdir -p "$HOME/.local/bin"; mktemp -d "$HOME/.local/bin/.trp.XXXXXXXX""#,
    ]))
    .await?;
    ensure!(staging.status.success(), "could not stage trp on {route}");
    let stage = std::str::from_utf8(&staging.stdout)?.trim_end();
    let stage_path = Path::new(stage);
    ensure!(
        stage_path.is_absolute()
            && stage_path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".trp.")),
        "unexpected staging directory"
    );
    let result = transfer(&mut peer, route, stage, artifact).await;
    let _ = run(hc()?.args(["exec", "--on", route, "--", "rm", "-rf", "--", stage])).await;
    result
}

async fn transfer(
    peer: &mut crate::hc::Peer,
    route: &str,
    stage: &str,
    artifact: Artifact,
) -> Result<()> {
    const SEGMENT: usize = 2 * 1024 * 1024;
    let file = std::sync::Arc::new(artifact.file);
    let size = usize::try_from(file.metadata()?.len())?;
    let parts = size.div_ceil(SEGMENT);
    for index in 0..parts {
        let file = file.clone();
        let offset = index * SEGMENT;
        let data = tokio::task::spawn_blocking(move || -> Result<String> {
            let mut bytes = vec![0; SEGMENT.min(size - offset)];
            file.read_exact_at(&mut bytes, offset as u64)?;
            Ok(STANDARD.encode(bytes))
        })
        .await??;
        peer.call(
            "file.write",
            json!({"on":route,"path":format!("{stage}/{index}"),"data":data}),
        )
        .await?;
    }
    let script = r#"set -eu
        cd "$1"
        i=0
        while [ "$i" -lt "$2" ]; do
            cat "$i" >> complete
            i=$((i+1))
        done
        if command -v sha256sum >/dev/null; then sum=$(sha256sum < complete); else sum=$(shasum -a 256 < complete); fi
        test "${sum%% *}" = "$3" || exit 71
        chmod 755 complete
        test "$(./complete --version)" = "trp $4" || exit 72
        test ! -d "$HOME/.local/bin/trp"
        mv -f complete "$HOME/.local/bin/trp""#;
    let out = run(hc()?.args([
        "exec",
        "--on",
        route,
        "--",
        "sh",
        "-c",
        script,
        "sh",
        stage,
        &parts.to_string(),
        &artifact.digest,
        &crate::build_info::version(),
    ]))
    .await?;
    match out.status.code() {
        Some(0) => Ok(()),
        Some(71) => anyhow::bail!("transferred trp failed SHA-256 verification on {route}"),
        Some(72) => anyhow::bail!(
            "staged trp has the wrong build fingerprint on {route}. Check the local binary override and Release"
        ),
        _ => anyhow::bail!("staged trp installation failed on {route}"),
    }
}
