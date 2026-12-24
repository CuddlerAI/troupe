use crate::conversation_files;
use base64::{Engine, engine::general_purpose::STANDARD};
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, openat, statat};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, ErrorKind, Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
};
use troupe_contract::{
    conversation::FileSuggestionKind,
    explorer::{
        ExplorerContentMatch, ExplorerEntry, ExplorerEntryKind, ExplorerFileContent,
        ExplorerListResult, ExplorerSearchMode, ExplorerSearchResult,
    },
};

const LIST_LIMIT: usize = 2000;
const SCAN_FILES: usize = 5000;
const SCAN_BYTES: usize = 32 * 1024 * 1024;
const FILE_BYTES: usize = 1024 * 1024;
const PREVIEW_BYTES: u32 = 128 * 1024;
pub(crate) const IMAGE_INLINE_BYTES: usize = 512 * 1024;
pub(crate) const IMAGE_PREVIEW_MAX_BYTES: u64 = 5 * 1024 * 1024;
pub(crate) const READ_CHUNK_MAX_BYTES: u32 = 512 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub root: PathBuf,
    pub root_id: String,
    #[serde(flatten)]
    pub operation: Operation,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Operation {
    List {
        path: String,
    },
    Search {
        mode: ExplorerSearchMode,
        query: String,
        limit: Option<u32>,
    },
    ReadFile {
        path: String,
        max_bytes: Option<u32>,
    },
    Stat {
        path: String,
    },
    ReadChunk {
        path: String,
        offset: u64,
        limit: u32,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExplorerStatKind {
    Directory,
    File,
}

#[derive(Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorerStat {
    pub kind: ExplorerStatKind,
    pub path: String,
}

#[derive(Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplorerFileChunk {
    pub base64: String,
    pub size_bytes: u64,
}

#[derive(Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MachineErrorKind {
    InvalidInput,
    NotFound,
    Internal,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct MachineError {
    pub code: MachineErrorKind,
    pub message: String,
}

struct Root {
    path: PathBuf,
    directory: File,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

impl Root {
    fn new(path: &Path) -> io::Result<Self> {
        let path = fs::canonicalize(path)?;
        let directory = rustix::fs::open(
            &path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?
        .into();
        Ok(Self { path, directory })
    }

    fn open(&self, relative: &str) -> io::Result<File> {
        let path = Path::new(relative);
        if relative.contains('\0')
            || path
                .components()
                .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
        {
            return Err(invalid("Use a path relative to the root without .. or NUL"));
        }
        let target = fs::canonicalize(self.path.join(path))?;
        let resolved = target
            .strip_prefix(&self.path)
            .map_err(|_| invalid("Target path outside selected root"))?;
        let mut file = self.directory.try_clone()?;
        let mut components = resolved.iter().peekable();
        while let Some(name) = components.next() {
            let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
            if components.peek().is_some() {
                flags |= OFlags::DIRECTORY;
            } else {
                let stat = statat(&file, name, AtFlags::SYMLINK_NOFOLLOW)?;
                if !matches!(
                    FileType::from_raw_mode(stat.st_mode),
                    FileType::RegularFile | FileType::Directory
                ) {
                    return Err(invalid("Target must be a regular file or directory"));
                }
            }
            file = openat(&file, name, flags, Mode::empty())?.into();
        }
        Ok(file)
    }
}

fn normalize_relative(path: &str) -> PathBuf {
    Path::new(path)
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect()
}

fn detect_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn stat(root: &Root, path: String) -> io::Result<ExplorerStat> {
    let file = root.open(&path)?;
    let meta = file.metadata()?;
    let kind = if meta.is_dir() {
        ExplorerStatKind::Directory
    } else if meta.is_file() {
        ExplorerStatKind::File
    } else {
        return Err(invalid("Target must be a regular file or directory"));
    };
    Ok(ExplorerStat {
        kind,
        path: normalize_relative(&path).to_string_lossy().into_owned(),
    })
}

fn read_chunk(root: &Root, path: String, offset: u64, limit: u32) -> io::Result<ExplorerFileChunk> {
    let mut file = root.open(&path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(invalid("Only regular files can be previewed"));
    }
    let size_bytes = meta.len();
    let capped = limit.min(READ_CHUNK_MAX_BYTES) as u64;
    if capped == 0 || offset >= size_bytes {
        return Ok(ExplorerFileChunk {
            base64: String::new(),
            size_bytes,
        });
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::with_capacity(capped.min(size_bytes - offset) as usize);
    file.take(capped).read_to_end(&mut bytes)?;
    Ok(ExplorerFileChunk {
        base64: STANDARD.encode(&bytes),
        size_bytes,
    })
}

fn list(root: &Root, root_id: String, path: String) -> io::Result<ExplorerListResult> {
    let dir = root.open(&path)?;
    let relative = normalize_relative(&path);
    if !dir.metadata()?.is_dir() {
        return Err(invalid("Target path is not a directory"));
    }
    let mut entries = BTreeMap::new();
    let mut truncated = false;
    for entry in Dir::read_from(&dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        if matches!(name, "." | ".." | ".git") {
            continue;
        }
        let stat = match statat(&dir, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW) {
            Err(rustix::io::Errno::NOENT) => continue,
            stat => stat?,
        };
        let (kind, size_bytes) = match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => (ExplorerEntryKind::Directory, None),
            FileType::RegularFile => (ExplorerEntryKind::File, Some(stat.st_size as u64)),
            FileType::Symlink => (ExplorerEntryKind::Symlink, None),
            _ => continue,
        };
        let key = (
            !matches!(kind, ExplorerEntryKind::Directory),
            name.to_lowercase(),
            name.to_owned(),
        );
        entries.insert(
            key,
            ExplorerEntry {
                name: name.to_owned(),
                path: relative.join(name).to_string_lossy().into_owned(),
                kind,
                size_bytes,
                hidden: name.starts_with('.'),
            },
        );
        if entries.len() > LIST_LIMIT {
            entries.pop_last();
            truncated = true;
        }
    }
    Ok(ExplorerListResult {
        root_id,
        path: relative.to_string_lossy().into_owned(),
        entries: entries.into_values().collect(),
        truncated,
    })
}

fn read_file(
    root: &Root,
    root_id: String,
    path: String,
    max_bytes: Option<u32>,
) -> io::Result<ExplorerFileContent> {
    let mut file = root.open(&path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(invalid("Only regular files can be previewed"));
    }
    let mut header = Vec::with_capacity(12);
    (&mut file).take(12).read_to_end(&mut header)?;
    if let Some(mime) = detect_image_mime(&header) {
        let size_bytes = meta.len();
        if size_bytes > IMAGE_PREVIEW_MAX_BYTES {
            return Ok(ExplorerFileContent {
                root_id,
                path,
                size_bytes,
                binary: true,
                truncated: true,
                content: String::new(),
                image_mime: Some(mime.to_owned()),
                image_base64: None,
            });
        }
        if size_bytes > IMAGE_INLINE_BYTES as u64 {
            return Ok(ExplorerFileContent {
                root_id,
                path,
                size_bytes,
                binary: true,
                truncated: false,
                content: String::new(),
                image_mime: Some(mime.to_owned()),
                image_base64: None,
            });
        }
        let remaining = (IMAGE_INLINE_BYTES + 1).saturating_sub(header.len()) as u64;
        (&mut file).take(remaining).read_to_end(&mut header)?;
        if header.len() > IMAGE_INLINE_BYTES {
            let current_size = file
                .metadata()
                .map(|m| m.len())
                .unwrap_or(header.len() as u64)
                .max(header.len() as u64);
            return Ok(ExplorerFileContent {
                root_id,
                path,
                size_bytes: current_size,
                binary: true,
                truncated: current_size > IMAGE_PREVIEW_MAX_BYTES,
                content: String::new(),
                image_mime: Some(mime.to_owned()),
                image_base64: None,
            });
        }
        return Ok(ExplorerFileContent {
            root_id,
            path,
            size_bytes: header.len() as u64,
            binary: true,
            truncated: false,
            content: String::new(),
            image_mime: Some(mime.to_owned()),
            image_base64: Some(STANDARD.encode(&header)),
        });
    }
    let limit = max_bytes.unwrap_or(PREVIEW_BYTES).min(512 * 1024) as usize;
    let want = limit + 1;
    let mut bytes = header;
    if bytes.len() > want {
        bytes.truncate(want);
    } else if bytes.len() < want {
        file.take((want - bytes.len()) as u64)
            .read_to_end(&mut bytes)?;
    }
    let truncated = bytes.len() > limit;
    let text = if bytes.contains(&0) {
        None
    } else {
        match std::str::from_utf8(&bytes) {
            Ok(text) => Some(text),
            Err(e) if truncated && e.error_len().is_none() && meta.len() > bytes.len() as u64 => {
                std::str::from_utf8(&bytes[..e.valid_up_to()]).ok()
            }
            _ => None,
        }
    };
    Ok(ExplorerFileContent {
        root_id,
        path,
        size_bytes: meta.len(),
        binary: text.is_none(),
        truncated,
        content: text
            .map(|text| text[..text.floor_char_boundary(limit.min(text.len()))].to_owned())
            .unwrap_or_default(),
        image_mime: None,
        image_base64: None,
    })
}

fn read_search_text(file: impl Read, remaining: &mut usize) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    let result = file
        .take((FILE_BYTES + 1).min(*remaining) as u64)
        .read_to_end(&mut bytes);
    *remaining -= bytes.len();
    match result {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Ok(None),
        Err(error) => Err(error),
        Ok(_) if bytes.len() > FILE_BYTES || bytes.contains(&0) => Ok(None),
        Ok(_) => Ok(String::from_utf8(bytes).ok()),
    }
}

fn scan_contents(root: &Root, result: &mut ExplorerSearchResult, limit: usize) -> io::Result<()> {
    let needle = result.query.to_lowercase();
    let (paths, incomplete) = conversation_files::candidates(&root.path, Some(SCAN_FILES));
    result.truncated = incomplete;
    let mut remaining = SCAN_BYTES;
    for (index, (path, _)) in paths
        .into_iter()
        .filter(|(_, kind)| *kind == FileSuggestionKind::File)
        .enumerate()
    {
        if index >= SCAN_FILES || remaining == 0 {
            result.truncated = true;
            break;
        }
        let file = match root.open(&path) {
            Ok(file) => file,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::NotFound
                        | ErrorKind::InvalidInput
                        | ErrorKind::NotADirectory
                        | ErrorKind::PermissionDenied
                ) || e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) =>
            {
                continue;
            }
            Err(e) => return Err(e),
        };
        let meta = match file.metadata() {
            Err(error) if error.kind() == ErrorKind::PermissionDenied => continue,
            result => result?,
        };
        if !meta.is_file() || meta.len() > FILE_BYTES as u64 {
            continue;
        }
        if meta.len() > remaining as u64 {
            result.truncated = true;
            break;
        }
        let Some(text) = read_search_text(file, &mut remaining)? else {
            continue;
        };
        for (line_index, line) in text.lines().enumerate() {
            let folded = line.to_lowercase();
            let mut characters = line.chars();
            let mut folded_char_end = 0;
            let mut column = 0;
            for (start, _) in folded.match_indices(&needle) {
                if result.matches.len() == limit {
                    result.truncated = true;
                    return Ok(());
                }
                while folded_char_end <= start {
                    let Some(ch) = characters.next() else { break };
                    folded_char_end += ch.to_lowercase().map(char::len_utf8).sum::<usize>();
                    column += 1;
                }
                result.matches.push(ExplorerContentMatch {
                    path: path.clone(),
                    line: line_index as u32 + 1,
                    column,
                    text: line.chars().take(300).collect(),
                });
            }
        }
    }
    Ok(())
}

fn search(
    root: &Root,
    root_id: String,
    mode: ExplorerSearchMode,
    query: String,
    limit: Option<u32>,
) -> io::Result<ExplorerSearchResult> {
    let limit = limit.unwrap_or(100).min(200);
    let mut result = ExplorerSearchResult {
        root_id,
        mode,
        query,
        files: vec![],
        matches: vec![],
        truncated: false,
    };
    if limit > 0 {
        match result.mode {
            ExplorerSearchMode::Names => {
                let names = conversation_files::search(&root.path, &result.query, limit);
                result.files = names.files;
                result.truncated = names.truncated;
            }
            ExplorerSearchMode::Contents if !result.query.trim().is_empty() => {
                scan_contents(root, &mut result, limit as usize)?
            }
            ExplorerSearchMode::Contents => {}
        }
    }
    Ok(result)
}

impl Request {
    fn execute(self) -> io::Result<Value> {
        let root = Root::new(&self.root)?;
        Ok(match self.operation {
            Operation::List { path } => json!(list(&root, self.root_id, path)?),
            Operation::ReadFile { path, max_bytes } => {
                json!(read_file(&root, self.root_id, path, max_bytes)?)
            }
            Operation::Search { mode, query, limit } => {
                json!(search(&root, self.root_id, mode, query, limit)?)
            }
            Operation::Stat { path } => json!(stat(&root, path)?),
            Operation::ReadChunk {
                path,
                offset,
                limit,
            } => json!(read_chunk(&root, path, offset, limit)?),
        })
    }
}

fn machine_error_kind(error: &io::Error) -> MachineErrorKind {
    if matches!(
        error.kind(),
        ErrorKind::InvalidInput | ErrorKind::NotADirectory
    ) || error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error())
    {
        MachineErrorKind::InvalidInput
    } else if error.kind() == ErrorKind::NotFound {
        MachineErrorKind::NotFound
    } else {
        MachineErrorKind::Internal
    }
}

pub fn run(payload: &str) -> anyhow::Result<()> {
    let request: Request = serde_json::from_str(payload)?;
    let result = request.execute().map_err(|e| MachineError {
        code: machine_error_kind(&e),
        message: format!("Cannot access Explorer directory or file: {e}"),
    });
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn fixture() -> io::Result<(tempfile::TempDir, Root)> {
        let dir = tempfile::tempdir()?;
        let root = Root::new(dir.path())?;
        Ok((dir, root))
    }

    #[test]
    fn lists_sorted_direct_children_with_hidden_files_and_links() -> io::Result<()> {
        let (_dir, root) = fixture()?;
        fs::create_dir(root.path.join("nested"))?;
        let nested = root.path.join("nested");
        for dir in [".git", "zebra", "Apple"] {
            fs::create_dir(nested.join(dir))?;
        }
        for file in [".env", "a", "A", "Apple/child"] {
            fs::write(nested.join(file), "abc")?;
        }
        symlink(root.path.join("absent"), nested.join("b"))?;
        let listing = list(&root, "project".into(), "nested".into())?;
        assert!(!listing.truncated);
        assert_eq!(
            listing
                .entries
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            ["Apple", "zebra", ".env", "A", "a", "b"]
        );
        assert!(listing.entries[2].hidden);
        assert_eq!(listing.entries[2].path, "nested/.env");
        assert_eq!(listing.entries[2].size_bytes, Some(3));
        assert_eq!(listing.entries[5].kind, ExplorerEntryKind::Symlink);
        Ok(())
    }

    #[test]
    fn listing_returns_normalized_relative_paths_including_root() -> io::Result<()> {
        let (_dir, root) = fixture()?;
        fs::create_dir_all(root.path.join("src/nested"))?;
        File::create(root.path.join("src/nested/sample"))?;
        for (input, parent, child) in [
            (".", "", "src"),
            ("./src//./nested///", "src/nested", "src/nested/sample"),
        ] {
            let result = list(&root, "project".into(), input.into())?;
            assert_eq!(result.path, parent);
            assert_eq!(result.entries[0].path, child);
        }
        assert_eq!(
            list(&root, "project".into(), "src/../src".into())
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        Ok(())
    }

    #[test]
    fn listing_retains_the_first_sorted_entries_at_the_limit() -> io::Result<()> {
        let (_dir, root) = fixture()?;
        for index in (0..LIST_LIMIT).rev() {
            File::create(root.path.join(format!("f-{index:04}")))?;
        }
        let list_root = || list(&root, "project".into(), "".into());
        assert!(!list_root()?.truncated);
        fs::create_dir(root.path.join("z-directory"))?;
        let result = list_root()?;
        assert!(result.truncated);
        assert_eq!(result.entries.len(), LIST_LIMIT);
        assert_eq!(result.entries[0].name, "z-directory");
        assert_eq!(
            result.entries[LIST_LIMIT - 1].name,
            format!("f-{:04}", LIST_LIMIT - 2)
        );
        Ok(())
    }

    #[test]
    fn searches_git_and_plain_names_with_explorer_limits() -> anyhow::Result<()> {
        let (_dir, root) = fixture()?;
        let find = |query: &str, limit| {
            search(
                &root,
                "project".into(),
                ExplorerSearchMode::Names,
                query.into(),
                limit,
            )
        };
        fs::create_dir(root.path.join("target"))?;
        fs::write(root.path.join("target/invisible.txt"), "")?;
        for index in 0..205 {
            fs::write(root.path.join(format!("match-{index}")), "")?;
        }
        assert!(find("invisible", None)?.files.is_empty());
        assert_eq!(find("MATCH", None)?.files.len(), 100);
        assert!(find("match", Some(500))?.truncated);
        assert_eq!(find("match", Some(500))?.files.len(), 200);
        assert!(find("match", Some(0))?.files.is_empty());
        crate::prepare::git_value(&root.path, &["init"])?;
        fs::write(root.path.join(".gitignore"), "*.txt\n")?;
        fs::write(root.path.join("tracked.txt"), "")?;
        crate::prepare::git_value(&root.path, &["add", "-f", "tracked.txt"])?;
        let names = find(".txt", None)?;
        assert_eq!(names.files.len(), 1);
        assert_eq!(names.files[0].path, "tracked.txt");
        assert!(names.matches.is_empty());
        Ok(())
    }

    #[test]
    fn searches_content_by_literal_with_original_unicode_columns() -> io::Result<()> {
        let (_dir, root) = fixture()?;
        fs::write(
            root.path.join("source"),
            format!("first\r\nİ€-FOO -foo€€{}\r\n", "€".repeat(320)),
        )?;
        fs::write(root.path.join("binary"), b"-foo\0")?;
        fs::write(root.path.join("invalid"), b"-foo\xff")?;
        let big = root.path.join("big");
        fs::write(&big, "-foo")?;
        File::options()
            .write(true)
            .open(big)?
            .set_len(FILE_BYTES as u64 + 1)?;
        let find = |query: &str, limit| {
            search(
                &root,
                "agent:rd".into(),
                ExplorerSearchMode::Contents,
                query.into(),
                limit,
            )
        };
        let result = find("-Foo", None)?;
        assert!(result.files.is_empty());
        assert!(!result.truncated);
        assert_eq!(result.matches.len(), 2);
        assert_eq!(
            (
                &*result.matches[0].path,
                result.matches[0].line,
                result.matches[0].column
            ),
            ("source", 2, 3)
        );
        assert_eq!(result.matches[1].column, 8);
        assert_eq!(result.matches[0].text.chars().count(), 300);
        assert_eq!(find("€€", None)?.matches[0].column, 12);
        assert!(find("-foo", Some(1))?.truncated);
        assert!(find("-foo", Some(0))?.matches.is_empty());
        assert!(find(" \t", None)?.matches.is_empty());
        Ok(())
    }

    #[test]
    fn content_skips_unreadable_files_but_propagates_root_errors() -> io::Result<()> {
        if rustix::process::geteuid().is_root() {
            return Ok(());
        }
        let (_dir, root) = fixture()?;
        let denied = root.path.join("denied");
        fs::write(&denied, "needle")?;
        fs::set_permissions(&denied, fs::Permissions::from_mode(0o000))?;
        fs::write(root.path.join("visible"), "needle")?;
        let result = search(
            &root,
            "project".into(),
            ExplorerSearchMode::Contents,
            "needle".into(),
            None,
        )?;
        assert!(!result.truncated);
        assert_eq!(
            result
                .matches
                .iter()
                .map(|hit| hit.path.as_str())
                .collect::<Vec<_>>(),
            ["visible"]
        );
        assert_eq!(
            read_file(&root, "project".into(), "denied".into(), None)
                .unwrap_err()
                .kind(),
            ErrorKind::PermissionDenied
        );

        let blocked = root.path.join("blocked");
        fs::create_dir(&blocked)?;
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000))?;
        let result = Request {
            root: blocked.clone(),
            root_id: "project".into(),
            operation: Operation::Search {
                mode: ExplorerSearchMode::Contents,
                query: "needle".into(),
                limit: None,
            },
        }
        .execute();
        fs::set_permissions(blocked, fs::Permissions::from_mode(0o700))?;
        assert_eq!(result.unwrap_err().kind(), ErrorKind::PermissionDenied);
        Ok(())
    }

    #[test]
    fn content_charges_bytes_read_before_a_permission_error() -> io::Result<()> {
        struct Denied;
        impl Read for Denied {
            fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
                Err(ErrorKind::PermissionDenied.into())
            }
        }
        let file = b"part".as_slice().chain(Denied);
        let mut remaining = 20;
        assert!(read_search_text(file, &mut remaining)?.is_none());
        assert_eq!(remaining, 16);
        Ok(())
    }

    #[test]
    fn machine_errors_only_accept_supported_categories() -> serde_json::Result<()> {
        for (category, wire) in [
            (MachineErrorKind::InvalidInput, "invalidInput"),
            (MachineErrorKind::NotFound, "notFound"),
            (MachineErrorKind::Internal, "internal"),
        ] {
            let wire_error = serde_json::to_value(MachineError {
                code: category,
                message: "test".into(),
            })?;
            assert_eq!(wire_error["code"], wire);
            assert!(serde_json::from_value::<MachineError>(wire_error).is_ok());
        }
        for unsupported in [json!(-32006), json!("forbidden")] {
            assert!(
                serde_json::from_value::<MachineError>(
                    json!({"code":unsupported, "message":"test"})
                )
                .is_err()
            );
        }
        Ok(())
    }

    #[test]
    fn content_uses_git_candidates_and_stops_at_byte_budget() -> anyhow::Result<()> {
        let (_dir, root) = fixture()?;
        crate::prepare::git_value(&root.path, &["init"])?;
        fs::write(root.path.join(".gitignore"), "*.log\n")?;
        fs::write(root.path.join("ignored.log"), "needle")?;
        let find = || {
            search(
                &root,
                "project".into(),
                ExplorerSearchMode::Contents,
                "needle".into(),
                None,
            )
        };
        assert!(find()?.matches.is_empty());
        for n in 0..SCAN_BYTES / FILE_BYTES {
            File::create(root.path.join(format!("a-{n:02}")))?.set_len(FILE_BYTES as u64)?;
        }
        fs::write(root.path.join("z"), "needle")?;
        let result = find()?;
        assert!(result.truncated);
        assert!(result.matches.is_empty());
        Ok(())
    }

    #[test]
    fn content_scan_stops_at_file_budget_for_git_and_plain_directories() -> anyhow::Result<()> {
        let (_dir, root) = fixture()?;
        for n in 0..SCAN_FILES {
            File::create(root.path.join(format!("a-{n:04}")))?;
        }
        fs::write(root.path.join("z"), "needle")?;
        for git in [false, true] {
            if git {
                crate::prepare::git_value(&root.path, &["init"])?;
            }
            let result = search(
                &root,
                "project".into(),
                ExplorerSearchMode::Contents,
                "needle".into(),
                None,
            )?;
            assert!(result.truncated);
            assert!(result.matches.is_empty());
        }
        Ok(())
    }

    #[test]
    fn preview_preserves_unicode_boundaries_and_detects_binary() -> io::Result<()> {
        let (_dir, root) = fixture()?;
        let file = root.path.join("file");
        let read = |limit| read_file(&root, "project".into(), "file".into(), limit);
        fs::write(&file, "a😀€")?;
        let full = read(None)?;
        assert_eq!(
            (
                full.content.as_str(),
                full.size_bytes,
                full.binary,
                full.truncated
            ),
            ("a😀€", 8, false, false)
        );
        for n in 0..=8 {
            let result = read(Some(n))?;
            assert!(!result.binary);
            assert_eq!(result.truncated, n < 8);
            assert_eq!(
                result.content,
                match n {
                    0 => "",
                    1..=4 => "a",
                    5..=7 => "a😀",
                    _ => "a😀€",
                }
            );
        }
        for bytes in [b"\xff".as_slice(), b"a\0b", b"\xf0\x9f"] {
            fs::write(&file, bytes)?;
            let result = read(None)?;
            assert!(result.binary);
            assert!(result.content.is_empty());
        }
        fs::write(&file, "")?;
        let empty = read(Some(0))?;
        assert!(empty.content.is_empty() && !empty.binary && !empty.truncated);
        fs::write(&file, vec![b'a'; 524_289])?;
        assert_eq!(read(None)?.content.len(), 131_072);
        assert_eq!(read(Some(u32::MAX))?.content.len(), 524_288);
        assert_eq!(
            read_file(&root, "project".into(), String::new(), None)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        Ok(())
    }

    #[test]
    fn rejects_parent_absolute_nul_and_escaping_symlinks_for_all_reads() -> io::Result<()> {
        let (_dir, root) = fixture()?;
        let outside = tempfile::tempdir()?;
        fs::write(outside.path().join("secret"), "outside")?;
        symlink(outside.path(), root.path.join("external"))?;
        symlink("cycle", root.path.join("cycle"))?;
        symlink(outside.path().join("secret"), root.path.join("filelink"))?;
        for path in [
            "..",
            "path/../secret",
            "/etc",
            "a\0b",
            "external",
            "external/secret",
            "filelink",
        ] {
            assert_eq!(
                list(&root, "project".into(), path.into())
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput,
                "{path}"
            );
            assert_eq!(
                read_file(&root, "project".into(), path.into(), None)
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidInput,
                "{path}"
            );
        }
        let find = search(
            &root,
            "project".into(),
            ExplorerSearchMode::Contents,
            "outside".into(),
            None,
        )?;
        assert!(find.matches.is_empty());
        fs::write(root.path.join("inside"), "allowed")?;
        symlink("inside", root.path.join("internal-link"))?;
        assert_eq!(
            read_file(&root, "project".into(), "internal-link".into(), None)?.content,
            "allowed"
        );
        Ok(())
    }

    #[test]
    fn stat_classifies_files_directories_root_missing_and_escaping_symlinks() -> io::Result<()> {
        let (_dir, root) = fixture()?;
        let outside = tempfile::tempdir()?;
        fs::write(outside.path().join("secret"), "outside")?;
        fs::create_dir_all(root.path.join("nested/sub"))?;
        fs::write(root.path.join("nested/doc.md"), "hello")?;
        symlink(outside.path().join("secret"), root.path.join("escape-file"))?;
        symlink(outside.path(), root.path.join("escape-dir"))?;
        symlink("nested/doc.md", root.path.join("internal-link"))?;
        symlink("cycle", root.path.join("cycle"))?;

        for root_input in ["", ".", "./"] {
            assert_eq!(
                stat(&root, root_input.into())?,
                ExplorerStat {
                    kind: ExplorerStatKind::Directory,
                    path: String::new(),
                }
            );
        }
        assert_eq!(
            stat(&root, "./nested//sub/".into())?,
            ExplorerStat {
                kind: ExplorerStatKind::Directory,
                path: "nested/sub".into(),
            }
        );
        assert_eq!(
            stat(&root, "./nested//doc.md".into())?,
            ExplorerStat {
                kind: ExplorerStatKind::File,
                path: "nested/doc.md".into(),
            }
        );
        assert_eq!(
            stat(&root, "internal-link".into())?,
            ExplorerStat {
                kind: ExplorerStatKind::File,
                path: "internal-link".into(),
            }
        );
        assert_eq!(
            stat(&root, "nested/absent.md".into()).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            machine_error_kind(&stat(&root, "cycle".into()).unwrap_err()),
            MachineErrorKind::InvalidInput
        );
        for bad in [
            "..",
            "nested/../doc.md",
            "/etc/hosts",
            "a\0b",
            "escape-file",
            "escape-dir",
            "escape-dir/secret",
        ] {
            assert_eq!(
                stat(&root, bad.into()).unwrap_err().kind(),
                ErrorKind::InvalidInput,
                "{bad}"
            );
        }
        Ok(())
    }

    #[test]
    fn read_chunk_clamps_limit_handles_boundaries_and_rejects_escapes() -> io::Result<()> {
        let (_dir, root) = fixture()?;
        let outside = tempfile::tempdir()?;
        fs::write(outside.path().join("secret"), "secret")?;
        symlink(outside.path().join("secret"), root.path.join("escape"))?;
        fs::create_dir(root.path.join("subdir"))?;

        let total = READ_CHUNK_MAX_BYTES as usize + 1234;
        let payload: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        fs::write(root.path.join("blob.bin"), &payload)?;

        let first = read_chunk(&root, "blob.bin".into(), 0, u32::MAX)?;
        assert_eq!(first.size_bytes, total as u64);
        let first_bytes = STANDARD.decode(&first.base64).unwrap();
        assert_eq!(first_bytes.len(), READ_CHUNK_MAX_BYTES as usize);
        assert_eq!(first_bytes, payload[..READ_CHUNK_MAX_BYTES as usize]);

        let second = read_chunk(
            &root,
            "blob.bin".into(),
            READ_CHUNK_MAX_BYTES as u64,
            READ_CHUNK_MAX_BYTES,
        )?;
        assert_eq!(second.size_bytes, total as u64);
        let second_bytes = STANDARD.decode(&second.base64).unwrap();
        assert_eq!(second_bytes, payload[READ_CHUNK_MAX_BYTES as usize..]);

        let past_eof = read_chunk(&root, "blob.bin".into(), total as u64, 1024)?;
        assert!(past_eof.base64.is_empty());
        assert_eq!(past_eof.size_bytes, total as u64);

        let zero_limit = read_chunk(&root, "blob.bin".into(), 0, 0)?;
        assert!(zero_limit.base64.is_empty());
        assert_eq!(zero_limit.size_bytes, total as u64);

        assert_eq!(
            read_chunk(&root, "subdir".into(), 0, 16)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            read_chunk(&root, "escape".into(), 0, 16)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            read_chunk(&root, "../blob.bin".into(), 0, 16)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
        assert_eq!(
            read_chunk(&root, "missing.bin".into(), 0, 16)
                .unwrap_err()
                .kind(),
            ErrorKind::NotFound
        );
        Ok(())
    }

    #[test]
    fn read_file_detects_raster_images_by_magic_and_preserves_svg_and_other_binaries()
    -> io::Result<()> {
        let (_dir, root) = fixture()?;
        for (name, bytes, expected_mime) in [
            (
                "pic.png",
                b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR".as_slice(),
                "image/png",
            ),
            (
                "pic.jpg",
                b"\xff\xd8\xff\xe0\x00\x10JFIF".as_slice(),
                "image/jpeg",
            ),
            (
                "pic87.gif",
                b"GIF87a\x01\x00\x01\x00".as_slice(),
                "image/gif",
            ),
            (
                "pic89.gif",
                b"GIF89a\x01\x00\x01\x00".as_slice(),
                "image/gif",
            ),
            (
                "pic.webp",
                b"RIFF\x10\x00\x00\x00WEBPVP8 ".as_slice(),
                "image/webp",
            ),
        ] {
            fs::write(root.path.join(name), bytes)?;
            let preview = read_file(&root, "session".into(), name.into(), Some(4))?;
            assert!(preview.binary, "{name}");
            assert!(!preview.truncated, "{name}");
            assert!(preview.content.is_empty(), "{name}");
            assert_eq!(preview.size_bytes, bytes.len() as u64, "{name}");
            assert_eq!(preview.image_mime.as_deref(), Some(expected_mime), "{name}");
            assert_eq!(
                STANDARD
                    .decode(preview.image_base64.as_deref().unwrap())
                    .unwrap(),
                bytes,
                "{name}"
            );
        }

        let mut chunked_png = b"\x89PNG\r\n\x1a\n".to_vec();
        chunked_png.resize(IMAGE_INLINE_BYTES + 64, 0x42);
        fs::write(root.path.join("medium.png"), &chunked_png)?;
        let medium = read_file(&root, "session".into(), "medium.png".into(), None)?;
        assert!(medium.binary);
        assert!(!medium.truncated);
        assert!(medium.content.is_empty());
        assert_eq!(medium.size_bytes, chunked_png.len() as u64);
        assert_eq!(medium.image_mime.as_deref(), Some("image/png"));
        assert!(medium.image_base64.is_none());

        let mut huge_png = b"\x89PNG\r\n\x1a\n".to_vec();
        huge_png.resize(IMAGE_PREVIEW_MAX_BYTES as usize + 1, 0x33);
        fs::write(root.path.join("huge.png"), &huge_png)?;
        let huge = read_file(&root, "session".into(), "huge.png".into(), None)?;
        assert!(huge.binary);
        assert!(huge.truncated);
        assert!(huge.content.is_empty());
        assert_eq!(huge.size_bytes, huge_png.len() as u64);
        assert_eq!(huge.image_mime.as_deref(), Some("image/png"));
        assert!(huge.image_base64.is_none());
        let huge_wire = serde_json::to_value(&huge).unwrap();
        assert_eq!(huge_wire["imageMime"], "image/png");
        assert!(huge_wire.get("imageBase64").is_none());

        fs::write(root.path.join("fake.png"), b"\x00\x01\x02not-a-png")?;
        let fake = read_file(&root, "session".into(), "fake.png".into(), None)?;
        assert!(fake.binary);
        assert!(fake.image_mime.is_none());
        assert!(fake.image_base64.is_none());
        let fake_wire = serde_json::to_value(&fake).unwrap();
        assert!(fake_wire.get("imageMime").is_none());
        assert!(fake_wire.get("imageBase64").is_none());

        fs::write(
            root.path.join("audio.webp"),
            b"RIFF\x10\x00\x00\x00WAVEfmt ",
        )?;
        let wave = read_file(&root, "session".into(), "audio.webp".into(), None)?;
        assert!(wave.binary);
        assert!(wave.image_mime.is_none());

        let svg_body = "<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"1\"/></svg>";
        fs::write(root.path.join("icon.svg"), svg_body)?;
        let svg = read_file(&root, "session".into(), "icon.svg".into(), None)?;
        assert!(!svg.binary);
        assert!(!svg.truncated);
        assert_eq!(svg.content, svg_body);
        assert!(svg.image_mime.is_none());
        assert!(svg.image_base64.is_none());
        let svg_wire = serde_json::to_value(&svg).unwrap();
        assert!(svg_wire.get("imageMime").is_none());
        assert!(svg_wire.get("imageBase64").is_none());
        Ok(())
    }
}
