//! Stage on the destination volume. The current realm stays playable until the
//! launcher commits its preferences, and remains a backup after the switch.
use super::LocalSettings;
use crate::{Result, hard_link, no_link, patch};
use std::{fs, io, path::{Component, Path, PathBuf}, sync::atomic::AtomicBool};

fn disk(e: io::Error) -> String {
    format!("Could not prepare the server folder: {e}")
}

/// Accept either the server directory or its parent, never the client itself.
pub fn selected_root(input: &Path) -> Result<&Path> {
    if !input.is_absolute() || input.components().any(|c| c == Component::ParentDir) {
        return Err("Enter a full local path, without ..".into());
    }
    #[cfg(windows)]
    if !matches!(input.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))) {
        return Err("Choose a private folder on a local drive.".into());
    }
    if input.file_name().is_some_and(|n| n.eq_ignore_ascii_case("server")) {
        input.parent().ok_or_else(|| "Choose a server folder.".into())
    } else {
        Ok(input)
    }
}

fn existing_dir(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => patch::root(path).map(|_| true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(disk(e)),
    }
}

/// Do not silently recreate a moved or disconnected installation on Play.
pub fn available(root: &Path) -> bool {
    existing_dir(&root.join("server")).unwrap_or(false)
}

fn same_tree(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn verify_file(src: &Path, dst: &Path) -> Result<()> {
    let cancel = AtomicBool::new(false);
    let digest = |p: &Path| patch::hash_reader(fs::File::open(p).map_err(disk)?, &cancel);
    if !no_link(dst)?.is_file() || hard_link(dst)? || digest(src)? != digest(dst)? {
        return Err("Server files differ. Choose an empty destination to keep both saves safe.".into());
    }
    Ok(())
}

fn transfer(src: &Path, dst: &Path, copy: bool) -> Result<()> {
    if !no_link(dst)?.is_dir() {
        return Err("The server destination must be a real folder.".into());
    }
    let mut count = 0;
    for item in fs::read_dir(src).map_err(disk)? {
        let item = item.map_err(disk)?;
        let from = item.path();
        let to = dst.join(item.file_name());
        let info = no_link(&from)?;
        if info.is_dir() {
            if copy {
                fs::create_dir(&to).map_err(disk)?;
            }
            transfer(&from, &to, copy)?;
        } else if info.is_file() && !hard_link(&from)? {
            if copy {
                let mut input = fs::File::open(&from).map_err(disk)?;
                let mut output = fs::File::create_new(&to).map_err(disk)?;
                io::copy(&mut input, &mut output).map_err(disk)?;
            }
            if from != to {
                verify_file(&from, &to)?;
            }
        } else {
            return Err("Linked or special files cannot be moved.".into());
        }
        count += 1;
    }
    if src != dst && !copy && fs::read_dir(dst).map_err(disk)?.count() != count {
        return Err("The destination has other files. Choose an empty folder instead.".into());
    }
    Ok(())
}

/// Prepare an install root for `LocalSettings::packaged`. A pre-copied server
/// must match the original exactly. Never merge two sets of player records.
pub fn prepare(current: &Path, input: &Path, client: &Path, custom: bool) -> Result<PathBuf> {
    let root = selected_root(input)?;
    let src = current.join("server");
    let dst = root.join("server");
    let source = existing_dir(&src)?;
    let ancestor = root.ancestors().find(|p| p.exists()).ok_or("Drive unavailable.")?;
    let base = patch::root(ancestor)?;
    let target = base.join(root.strip_prefix(ancestor).map_err(|_| "Invalid folder.")?).join("server");
    if source {
        let original = patch::root(&src)?;
        if original == target {
            return Ok(current.to_owned());
        }
        if same_tree(&original, &target) {
            return Err("Choose a folder outside the current server.".into());
        }
        if src.join(".update-journal").try_exists().map_err(disk)? {
            return Err("Finish the server update before changing folders.".into());
        }
    }
    for path in [client, &current.join("client")] {
        if !path.as_os_str().is_empty() && path.is_dir() && same_tree(&patch::root(path)?, &target) {
            return Err("Choose the server folder or its parent, not the client folder.".into());
        }
    }
    if root.join("FreeRealms.exe").exists() {
        return Err("Select the server folder, not the game client.".into());
    }
    let exists = existing_dir(&dst)?;
    if exists && dst.join(".update-journal").try_exists().map_err(disk)? {
        return Err("This copy has an unfinished update. Choose an empty destination.".into());
    }
    if exists && fs::read_dir(&dst).map_err(disk)?.next().transpose().map_err(disk)?.is_some() {
        if source && fs::read_dir(&src).map_err(disk)?.next().transpose().map_err(disk)?.is_some() {
            transfer(&src, &dst, false).map_err(|e| format!("Cannot use this copy. Choose an empty folder. {e}"))?;
        } else {
            if !LocalSettings::packaged(root).missing().is_empty() || !dst.join(".osfr-release.json").is_file() {
                return Err("Choose a complete server installation or an empty folder.".into());
            }
            transfer(&dst, &dst, false)?;
        }
        return Ok(root.to_owned());
    }
    if !source && custom {
        return Err("Reconnect your server drive or choose the existing server copy.".into());
    }
    fs::create_dir_all(root).map_err(disk)?;
    patch::root(root)?;
    let stage = root.join(format!(".server-copy-{}", std::process::id()));
    fs::create_dir(&stage).map_err(disk)?;
    let result = (|| {
        if source {
            transfer(&src, &stage, true)?;
        }
        if exists {
            fs::remove_dir(&dst).map_err(disk)?; // empty only; never remove someone else's files
        }
        fs::rename(&stage, &dst).map_err(disk)?;
        Ok(root.to_owned())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(stage);
    }
    result
}
