use super::*;

fn cache_path(data: &Path, control: &str, project: &str) -> Result<PathBuf> {
    crate::validate_control_id(control)?;
    ensure!(!control.is_empty(), "missing control ID");
    let key = Path::new(project);
    ensure!(
        key.file_name() == Some(key.as_os_str()) && !project.is_empty(),
        "invalid Project ID"
    );
    Ok(data.join("repositories").join(control).join(key))
}

pub(super) fn cache(
    data: &Path,
    op: &str,
    control: &str,
    project: &str,
    directory: &str,
    format: &str,
) -> Result<PathBuf> {
    let path = cache_path(data, control, project)?;
    ensure!(
        op == "locate" || path == Path::new(directory),
        "managed repository path changed"
    );
    let owner = format!("{control}\n{project}\n");
    let marker = ".git/troupe-cache-owner";
    if op == "locate" && !path.try_exists()? {
        return Ok(path);
    }
    if op == "open" && !path.try_exists()? {
        let parent = path.parent().context("missing cache parent")?;
        crate::private_dir(parent)?;
        let stage = tempfile::Builder::new()
            .prefix(".new-")
            .tempdir_in(parent)?;
        let object_format = match format {
            "sha1" | "sha256" => format!("--object-format={format}"),
            _ => anyhow::bail!("unknown Git object format"),
        };
        git_value(
            stage.path(),
            &["init", "--initial-branch=troupe-cache", &object_format],
        )?;
        fs::write(stage.path().join(marker), &owner)?;
        match rustix::fs::renameat_with(
            rustix::fs::CWD,
            stage.path(),
            rustix::fs::CWD,
            &path,
            rustix::fs::RenameFlags::NOREPLACE,
        ) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    if matches!(op, "check-remove" | "remove") && !path.try_exists()? {
        return Ok(path);
    }
    ensure!(
        fs::read_to_string(path.join(marker)).ok().as_deref() == Some(&owner),
        "managed repository owner mismatch at {}",
        path.display()
    );
    ensure!(
        fs::symlink_metadata(&path)?.is_dir(),
        "managed repository directory replaced"
    );
    if matches!(op, "check-remove" | "remove") {
        let trees = git_value(&path, &["worktree", "list", "--porcelain"])?;
        ensure!(
            trees
                .lines()
                .filter(|line| line.starts_with("worktree "))
                .count()
                == 1,
            "Archive Worktrees using the managed repository first"
        );
    }
    if op == "remove" {
        fs::remove_dir_all(&path)?;
    }
    Ok(path)
}
