use std::{fs, io, os::unix::fs::PermissionsExt, path::Path};

pub fn install(bin: &Path, tool: &str) -> io::Result<()> {
    fs::create_dir_all(bin)?;
    let path = bin.join(tool);
    fs::write(&path, include_str!("../fixtures/hosting-cli.sh"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}
