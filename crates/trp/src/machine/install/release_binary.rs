use super::*;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::Read,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

const TARGET: &str = "x86_64-unknown-linux-musl";
const NAME: &str = "trp-x86_64-unknown-linux-musl";
const COMMIT: &str = "0123456789ab";
const BUILDS: [(&str, &str, &str); 3] = [
    ("stable", "1.2.3", "v1.2.3"),
    ("beta", "1.2.3-beta.1", "v1.2.3-beta.1"),
    ("dev", "1.2.3", "trp-dev-0123456789ab"),
];

#[derive(Default)]
struct Assets {
    files: HashMap<String, Vec<u8>>,
    requests: Vec<String>,
}

struct Release {
    assets: Arc<Mutex<Assets>>,
    cache: TempDir,
    url: String,
}

impl Release {
    async fn start() -> Self {
        let assets = Arc::new(Mutex::new(Assets::default()));
        let server = assets.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut reader = BufReader::new(&mut stream).lines();
                let line = reader.next_line().await.unwrap().unwrap();
                let path = line
                    .split_whitespace()
                    .nth(1)
                    .unwrap()
                    .trim_start_matches('/');
                while reader
                    .next_line()
                    .await
                    .unwrap()
                    .is_some_and(|s| !s.is_empty())
                {}
                eprintln!("GET /{path}");
                let (status, bytes) = {
                    let mut assets = server.lock().unwrap();
                    assets.requests.push(path.to_owned());
                    match assets.files.get(path) {
                        Some(bytes) => ("200 OK", bytes.clone()),
                        None => ("404 Not Found", Vec::new()),
                    }
                };
                let headers = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                stream.write_all(headers.as_bytes()).await.unwrap();
                stream.write_all(&bytes).await.unwrap();
            }
        });
        Self {
            assets,
            cache: tempfile::tempdir().unwrap(),
            url,
        }
    }

    fn put(&self, tag: &str, name: &str, bytes: &[u8]) {
        self.assets
            .lock()
            .unwrap()
            .files
            .insert(format!("{tag}/{name}"), bytes.to_vec());
    }

    fn publish(&self, tag: &str, bytes: &[u8]) {
        self.put(tag, NAME, bytes);
        self.put(
            tag,
            "SHA256SUMS",
            format!("{:x}  {NAME}\n", Sha256::digest(bytes)).as_bytes(),
        );
    }

    async fn fetch(&self, channel: &'static str, version: &'static str) -> Result<Vec<u8>> {
        let dir = self.cache.path().to_owned();
        let url = self.url.clone();
        tokio::task::spawn_blocking(move || {
            let source = ReleaseSource {
                dir,
                mirror: Some(url),
            };
            let build = ReleaseBuild {
                channel,
                version,
                commit: COMMIT,
            };
            let mut file = source.binary_for(TARGET, build, false)?.file;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok(bytes)
        })
        .await
        .unwrap()
    }

    fn expect_requests(&self, expected: &[String]) {
        let actual = std::mem::take(&mut self.assets.lock().unwrap().requests);
        assert_eq!(actual, expected);
    }
}

#[tokio::test]
async fn verified_cache_is_reused_and_isolated_by_tag() {
    let release = Release::start().await;
    for (channel, version, tag) in BUILDS {
        release.publish(tag, channel.as_bytes());
        assert_eq!(
            release.fetch(channel, version).await.unwrap(),
            channel.as_bytes()
        );
        release.expect_requests(&[format!("{tag}/SHA256SUMS"), format!("{tag}/{NAME}")]);
        release.assets.lock().unwrap().files.clear();
    }
    for (channel, version, tag) in BUILDS {
        assert_eq!(
            release.fetch(channel, version).await.unwrap(),
            channel.as_bytes()
        );
        release.expect_requests(&[]);
        fs::write(release.cache.path().join(tag).join(NAME), b"corrupt cache").unwrap();
        assert!(release.fetch(channel, version).await.is_err());
        let mut expected = vec![format!("{tag}/{NAME}")];
        if channel != "dev" {
            expected.push(format!("trp-{channel}-{COMMIT}/SHA256SUMS"));
        }
        release.expect_requests(&expected);
    }
}

#[tokio::test]
async fn rejects_tampering_and_bad_sums_without_fallback_or_cached_files() {
    let release = Release::start().await;
    for (channel, version, tag) in BUILDS {
        let alternate = if channel == "dev" {
            format!("v{version}")
        } else {
            format!("trp-{channel}-{COMMIT}")
        };
        release.publish(&alternate, b"valid alternative");
        release.publish(tag, b"intact");
        release.put(tag, NAME, b"damaged");
        let err = release.fetch(channel, version).await.unwrap_err();
        assert!(err.to_string().contains("SHA-256 mismatch"), "{err}");
        release.expect_requests(&[format!("{tag}/SHA256SUMS"), format!("{tag}/{NAME}")]);
        release.put(tag, "SHA256SUMS", format!("bogus  {NAME}\n").as_bytes());
        let err = release.fetch(channel, version).await.unwrap_err();
        assert!(err.to_string().contains("invalid target digest"), "{err}");
        release.expect_requests(&[format!("{tag}/SHA256SUMS")]);
        assert!(!release.cache.path().join(tag).exists());
        assert!(!release.cache.path().join(alternate).exists());
    }
}

#[tokio::test]
async fn missing_manifest_or_binary_restarts_at_the_legacy_tag_only_for_non_dev() {
    for missing in ["SHA256SUMS", NAME] {
        let release = Release::start().await;
        for (channel, version, tag) in BUILDS {
            let legacy = format!("trp-{channel}-{COMMIT}");
            let alternate = if channel == "dev" {
                format!("v{version}")
            } else {
                legacy.clone()
            };
            release.publish(&alternate, channel.as_bytes());
            release.publish(tag, b"versioned");
            release
                .assets
                .lock()
                .unwrap()
                .files
                .remove(&format!("{tag}/{missing}"))
                .unwrap();
            let result = release.fetch(channel, version).await;
            let mut expected = vec![format!("{tag}/SHA256SUMS")];
            if missing == NAME {
                expected.push(format!("{tag}/{NAME}"));
            }
            if channel == "dev" {
                assert!(result.is_err());
            } else {
                assert_eq!(result.unwrap(), channel.as_bytes());
                expected.extend([format!("{legacy}/SHA256SUMS"), format!("{legacy}/{NAME}")]);
                assert_eq!(
                    fs::read(release.cache.path().join(legacy).join(NAME)).unwrap(),
                    channel.as_bytes()
                );
            }
            release.expect_requests(&expected);
            assert!(!release.cache.path().join(tag).exists());
        }
    }
}

#[tokio::test]
async fn partial_cache_fetches_missing_target_without_overwriting_warmed_entry() {
    let release = Release::start().await;
    let tag = "trp-dev-0123456789ab";
    let dir = release.cache.path().join(tag);
    fs::create_dir_all(&dir).unwrap();
    let other = format!("{:x}  trp-aarch64-apple-darwin\n", Sha256::digest(b"warm"));
    fs::write(dir.join("SHA256SUMS"), &other).unwrap();
    release.publish(tag, b"verified");
    assert_eq!(release.fetch("dev", "1.2.3").await.unwrap(), b"verified");
    release.expect_requests(&[format!("{tag}/SHA256SUMS"), format!("{tag}/{NAME}")]);
    assert!(
        fs::read_to_string(dir.join("SHA256SUMS"))
            .unwrap()
            .contains(&other)
    );
    assert_eq!(release.fetch("dev", "1.2.3").await.unwrap(), b"verified");
    release.expect_requests(&[]);
}

#[test]
fn gh_paths_use_only_absolute_home_between_path_and_system_locations() {
    #[cfg(target_os = "macos")]
    let system = ["/opt/homebrew/bin/gh", "/usr/local/bin/gh"];
    #[cfg(not(target_os = "macos"))]
    let system = ["/usr/local/bin/gh", "/usr/bin/gh"];
    let mut expected = vec![PathBuf::from("gh")];
    expected.extend(system.map(PathBuf::from));
    for home in [None, Some(""), Some("."), Some("relative")] {
        assert_eq!(gh_paths(home.map(OsStr::new)), expected);
    }
    expected.insert(1, PathBuf::from("/Test Home/.local/bin/gh"));
    assert_eq!(gh_paths(Some(OsStr::new("/Test Home/"))), expected);
}

#[test]
fn gh_download_uses_the_configured_repository_when_path_is_empty() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("Test Home");
    let fallback = home.join(".local/bin/gh");
    fs::create_dir_all(fallback.parent().unwrap()).unwrap();
    fs::write(
        &fallback,
        r#"#!/bin/sh
set -eu
test "$GH_PROMPT_DISABLED" = 1
test "$1 $2 $3 $4" = "release download v1.2.3 --repo"
test "$6 $7 $8 $9" = "--pattern SHA256SUMS --clobber --output"
printf '%s' "$5" > "${10}"
"#,
    )
    .unwrap();
    fs::set_permissions(&fallback, fs::Permissions::from_mode(0o755)).unwrap();
    let output = temp.path().join("sums");
    let paths = gh_paths(Some(home.as_os_str()));
    let download = |first| {
        download_with_gh(
            [first, BlockingCommand::new(&paths[1])],
            "v1.2.3",
            "SHA256SUMS",
            &output,
        )
    };
    let mut gh = BlockingCommand::new(&paths[0]);
    gh.env("PATH", temp.path());
    assert!(download(gh));
    assert_eq!(
        fs::read_to_string(&output).unwrap(),
        env!("TROUPE_RELEASE_REPO")
    );

    fs::remove_file(&output).unwrap();
    assert!(!download(BlockingCommand::new("/usr/bin/false")));
    assert!(!download(BlockingCommand::new(temp.path())));
    assert!(!output.exists());
}
