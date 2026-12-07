//! The local server from GitHub Releases: installed on first use, checked on each start.
//! Built on `patch.rs` (URL rules, resumable size+SHA-256 verified downloads, manifest checks).
//! Remote bytes are untrusted until they match the release manifest; nothing here executes them.
//! The manifest must carry an Ed25519 signature (`server-manifest.json.sig`, 64 raw bytes) from
//! the release key pinned below, so control of the GitHub repository alone cannot push binaries
//! to existing installs. The private key never leaves the maintainer's machine.
//!
//! Inside `server/`: files named by the manifest are managed. `state/` is never touched (a
//! manifest naming it is refused). `keys/` and `*.key` files are created when missing and never
//! overwritten. Hidden names (manifest paths cannot start with a dot) hold launcher state:
//! `.osfr-release.json` (the installed manifest, written last), `.update-stage/` (verified
//! downloads), `.update-old/` (files the swap moved aside) and `.update-journal` (a swap in
//! progress, so a crash can be rolled back).
use crate::{
    Result, bounded_read, hard_link, io_error, no_link,
    patch::{
        Entry, Limits, MANIFEST_LIMIT, Manifest, Progress, Url, backoff, cancelled, download,
        fetch_bytes, hash_reader, matches, parse, root, target, valid_path,
    },
};
use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::Write,
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

pub const REPO: &str = "FadedSociety/free-realms-expanded";
const MANIFEST_ASSET: &str = "server-manifest.json";
const SIGNATURE_ASSET: &str = "server-manifest.json.sig";
/// The public half of the release signing key (Ed25519).
pub const RELEASE_KEY: [u8; 32] = [
    0x99, 0x8a, 0x74, 0x68, 0xc4, 0x21, 0xbd, 0xad, 0x44, 0x99, 0x19, 0x72, 0xd3, 0xa0, 0x1a, 0x90,
    0x61, 0x00, 0xe1, 0xaa, 0x86, 0x3b, 0xb9, 0x08, 0xbf, 0x44, 0x8a, 0x13, 0xfa, 0xcb, 0x37, 0xcd,
];
/// Sane caps: GitHub itself refuses release assets over 2 GiB.
const LIMITS: Limits = Limits {
    files: 5_000,
    file: 2 << 30,
    total: 4 << 30,
};
const API_LIMIT: u64 = 2 * 1024 * 1024;
const MARKER: &str = ".osfr-release.json";
const STAGE: &str = ".update-stage";
const OLD: &str = ".update-old";
const JOURNAL: &str = ".update-journal";

/// Where releases come from. Only GitHub over HTTPS, or literal-loopback HTTP for tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseSource {
    /// Returns JSON with the latest release's `tag_name`.
    pub api_url: String,
    /// Assets live at `<download_base>/<tag>/<asset>`.
    pub download_base: String,
    /// Ed25519 key the manifest signature must verify against.
    pub key: [u8; 32],
}

impl Default for ReleaseSource {
    fn default() -> Self {
        Self {
            api_url: format!("https://api.github.com/repos/{REPO}/releases/latest"),
            download_base: format!("https://github.com/{REPO}/releases/download"),
            key: RELEASE_KEY,
        }
    }
}

#[derive(Debug)]
pub struct Outcome {
    pub tag: String,
    /// False when the installed server already matched the latest release.
    pub installed: bool,
    pub files_downloaded: usize,
    pub bytes_downloaded: u64,
}

/// One path the swap touches: `had` = it exists now (moved aside), `install` = new bytes are staged.
struct Change {
    path: String,
    had: bool,
    install: bool,
}

fn valid_name(text: &str, max: usize) -> bool {
    text.len() <= max
        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn under_state(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == "state" || lower.starts_with("state/")
}

/// Player-owned once present: installed if missing, never overwritten or removed.
fn create_only(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == "keys"
        || lower.starts_with("keys/")
        || lower.ends_with(".key")
        || lower.ends_with(".pem")
}

fn check(manifest: &Manifest, tag: &str) -> Result<()> {
    if manifest.tag.as_deref() != Some(tag) {
        return Err("The server manifest is for a different release.".into());
    }
    for entry in &manifest.files {
        let named = entry.asset.as_deref().is_some_and(|a| valid_name(a, 100));
        if !named || under_state(&entry.path) {
            return Err("Unsafe asset name or protected path in the server manifest.".into());
        }
    }
    Ok(())
}

/// `manifest` is exactly what the release key signed.
fn verify(key: &[u8; 32], manifest: &[u8], signature: &[u8]) -> Result<()> {
    let signature: [u8; 64] = signature
        .try_into()
        .map_err(|_| "The server manifest signature is malformed.")?;
    VerifyingKey::from_bytes(key)
        .and_then(|key| key.verify_strict(manifest, &Signature::from_bytes(&signature)))
        .map_err(|_| "The server manifest is not signed by the release key.".into())
}

fn attempt<T>(cancel: &AtomicBool, tries: u32, mut run: impl FnMut() -> Result<T>) -> Result<T> {
    for n in 0..tries {
        cancelled(cancel)?;
        match run() {
            Ok(value) => return Ok(value),
            Err(e) if n + 1 == tries => return Err(e),
            Err(_) => backoff(n, cancel)?,
        }
    }
    Err("No attempt was made.".into())
}

fn latest_tag(api: &Url, cancel: &AtomicBool) -> Result<String> {
    #[derive(Deserialize)]
    struct Latest {
        tag_name: String,
    }
    let latest: Latest = serde_json::from_slice(&fetch_bytes(api, API_LIMIT, cancel)?)
        .map_err(|_| "Invalid release information from GitHub.")?;
    if !valid_name(&latest.tag_name, 64) {
        return Err("Unsafe release tag from GitHub.".into());
    }
    Ok(latest.tag_name)
}

/// The installed manifest, if the marker is a real file holding a valid one.
fn installed(server: &Path) -> Option<Manifest> {
    let marker = server.join(MARKER);
    no_link(&marker).ok()?.is_file().then_some(())?;
    parse(&bounded_read(&marker, MANIFEST_LIMIT).ok()?, &LIMITS).ok()
}

/// `root/relative` if it exists as a real file under real directories; `None` if absent.
/// Never creates anything, so a failed update leaves `server/` as it was.
fn existing(root: &Path, relative: &str) -> Result<Option<PathBuf>> {
    let mut path = root.to_path_buf();
    let parts: Vec<_> = relative.split('/').collect();
    for (index, part) in parts.iter().enumerate() {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_error(e)),
        }
        let metadata = no_link(&path)?;
        let unsafe_entry = if index + 1 == parts.len() {
            !metadata.is_file() || hard_link(&path)?
        } else {
            !metadata.is_dir()
        };
        if unsafe_entry {
            return Err("Unsafe file or folder inside the server folder.".into());
        }
    }
    Ok(Some(path))
}

fn shift(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to.parent().ok_or("Missing parent folder.")?).map_err(io_error)?;
    fs::rename(from, to).map_err(io_error)
}

/// Put back what a swap moved aside and remove what it added. Idempotent. Tries every path.
fn rollback<'a>(server: &Path, lines: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut result = Ok(());
    for line in lines {
        let Some((kind, path)) = line.split_once(' ') else {
            continue;
        };
        if !valid_path(path) || under_state(path) {
            continue;
        }
        let (live, aside) = (server.join(path), server.join(OLD).join(path));
        let step = match kind {
            "M" if aside.is_file() => fs::rename(&aside, &live),
            "A" if live.is_file() => fs::remove_file(&live),
            _ => Ok(()),
        };
        if step.is_err() {
            result = Err("Could not fully restore the previous server files.".to_owned());
        }
    }
    result
}

fn clean(server: &Path, stage: bool) {
    let _ = fs::remove_file(server.join(JOURNAL));
    let _ = fs::remove_dir_all(server.join(OLD));
    if stage {
        let _ = fs::remove_dir_all(server.join(STAGE));
    }
}

/// A crash can leave a swap half done: roll it back, or just clean up if it had committed
/// (the marker already names the journal's tag).
fn recover(server: &Path) -> Result<()> {
    let Ok(text) = fs::read_to_string(server.join(JOURNAL)) else {
        return Ok(());
    };
    let mut lines = text.lines();
    let tag = lines.next().unwrap_or("");
    if installed(server).and_then(|m| m.tag).as_deref() != Some(tag) {
        rollback(server, lines)?;
    }
    clean(server, true);
    Ok(())
}

/// Move the staged files in and the replaced ones aside, then write the marker last.
/// Any failure rolls everything back; a crash is rolled back by [`recover`].
fn swap(server: &Path, changes: &[Change], tag: &str, manifest: &[u8]) -> Result<()> {
    let (stage, old) = (server.join(STAGE), server.join(OLD));
    let _ = fs::remove_dir_all(&old);
    let lines: Vec<String> = changes
        .iter()
        .map(|c| format!("{} {}", if c.had { 'M' } else { 'A' }, c.path))
        .collect();
    let mut journal = File::create(server.join(JOURNAL)).map_err(io_error)?;
    journal
        .write_all(format!("{tag}\n{}\n", lines.join("\n")).as_bytes())
        .and_then(|_| journal.sync_all())
        .map_err(io_error)?;
    drop(journal);
    let temp = server.join(".update-marker");
    let moved = (|| {
        for c in changes {
            if c.had {
                shift(&server.join(&c.path), &old.join(&c.path))?;
            }
            if c.install {
                shift(&stage.join(&c.path), &server.join(&c.path))?;
            }
        }
        fs::write(&temp, manifest).map_err(io_error)?;
        fs::rename(&temp, server.join(MARKER)).map_err(io_error)
    })();
    if let Err(e) = moved {
        let _ = fs::remove_file(&temp);
        rollback(server, lines.iter().map(String::as_str))?;
        clean(server, true);
        return Err(e);
    }
    clean(server, true);
    Ok(())
}

/// Check GitHub for the latest release and bring `server` up to it. `force` re-verifies every
/// file even when the installed tag is current (repair). All-or-nothing: files are staged and
/// verified first, then swapped in; any failure leaves the previous `server/` as it was.
pub fn sync(
    server: &Path,
    source: &ReleaseSource,
    force: bool,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&Progress),
) -> Result<Outcome> {
    cancelled(cancel)?;
    let api = Url::release(&source.api_url)?;
    let base = source.download_base.trim_end_matches('/');
    Url::release(&format!("{base}/"))?; // the base must obey the same host rules
    let mut status = Progress {
        phase: "Checking",
        ..Default::default()
    };
    progress(&status);
    if server.is_dir() {
        recover(server)?;
    }
    let tag = attempt(cancel, 1, || latest_tag(&api, cancel))?;
    let previous = installed(server);
    if !force && previous.as_ref().and_then(|m| m.tag.as_deref()) == Some(tag.as_str()) {
        return Ok(Outcome {
            tag,
            installed: false,
            files_downloaded: 0,
            bytes_downloaded: 0,
        });
    }
    status.phase = "Update available";
    progress(&status);
    let asset_url = |asset: &str| Url::release(&format!("{base}/{tag}/{asset}"));
    let raw = attempt(cancel, 3, || {
        fetch_bytes(&asset_url(MANIFEST_ASSET)?, MANIFEST_LIMIT, cancel)
    })?;
    let signature = attempt(cancel, 3, || {
        fetch_bytes(&asset_url(SIGNATURE_ASSET)?, 64, cancel)
    })?;
    verify(&source.key, &raw, &signature)?;
    let manifest = parse(&raw, &LIMITS)?;
    check(&manifest, &tag)?;

    // Pass 1: what differs. Read-only on server/; every installed path is validated here.
    fs::create_dir_all(server).map_err(io_error)?;
    let live = root(server)?;
    status.phase = "Verifying";
    let mut wanted: Vec<(&Entry, bool)> = Vec::new();
    for entry in &manifest.files {
        cancelled(cancel)?;
        status.current_file = entry.path.clone();
        progress(&status);
        let have = existing(&live, &entry.path)?;
        let current = match &have {
            Some(path) => create_only(&entry.path) || matches(path, entry, cancel)?,
            None => false,
        };
        if !current {
            wanted.push((entry, have.is_some()));
        }
    }
    status.files_total = wanted.len();
    status.bytes_total = wanted.iter().map(|(e, _)| e.size).sum();

    // Pass 2: download and verify into the staging folder (resumable, reused when still valid).
    let stage = server.join(STAGE);
    fs::create_dir_all(&stage).map_err(io_error)?;
    let staging = root(&stage)?;
    let (mut files, mut bytes, mut done) = (0, 0, 0);
    for (entry, _) in &wanted {
        cancelled(cancel)?;
        status.current_file = entry.path.clone();
        status.bytes_done = done;
        status.phase = "Verifying";
        progress(&status);
        if !matches(&target(&staging, &entry.path)?, entry, cancel)? {
            let url = asset_url(entry.asset.as_deref().unwrap_or_default())?;
            status.phase = "Downloading";
            attempt(cancel, 3, || {
                download(
                    &staging,
                    entry,
                    &url,
                    cancel,
                    |received| {
                        status.bytes_done = done + received;
                        progress(&status);
                    },
                    &mut bytes,
                )
            })?;
            files += 1;
        }
        done += entry.size;
        status.files_done += 1;
    }

    // Pass 3: swap. Files the previous release shipped and this one dropped are moved aside too.
    let mut changes: Vec<Change> = wanted
        .iter()
        .map(|(e, had)| Change {
            path: e.path.clone(),
            had: *had,
            install: true,
        })
        .collect();
    if let Some(previous) = &previous {
        let kept: BTreeSet<_> = manifest
            .files
            .iter()
            .map(|e| e.path.to_ascii_lowercase())
            .collect();
        for e in &previous.files {
            let protected = under_state(&e.path) || create_only(&e.path);
            if !protected
                && !kept.contains(&e.path.to_ascii_lowercase())
                && existing(&live, &e.path)?.is_some()
            {
                changes.push(Change {
                    path: e.path.clone(),
                    had: true,
                    install: false,
                });
            }
        }
    }
    cancelled(cancel)?;
    status.phase = "Installing";
    status.current_file.clear();
    progress(&status);
    swap(server, &changes, &tag, &raw)?;
    status.phase = "Ready";
    progress(&status);
    Ok(Outcome {
        tag,
        installed: true,
        files_downloaded: files,
        bytes_downloaded: bytes,
    })
}

/// A82 (owner 2026-12-02): the launcher updates itself when the player accepts the popup. Its
/// releases carry `launcher-manifest.json`, signed with the same release key as the server's and
/// naming one file, the exe. Nothing downloaded runs until that signature and the exe's size and
/// SHA-256 check out.
pub const LAUNCHER_REPO: &str = "FadedSociety/free-realms-launcher";
const LAUNCHER_MANIFEST: &str = "launcher-manifest.json";
const LAUNCHER_SIGNATURE: &str = "launcher-manifest.json.sig";
const LAUNCHER_EXE: &str = "osfr-launcher.exe";
const PREVIOUS_PREFIX: &str = "previous-for-";
const LAUNCHER_LIMITS: Limits = Limits {
    files: 1,
    file: 256 << 20,
    total: 256 << 20,
};

impl ReleaseSource {
    /// The launcher's own releases.
    pub fn launcher() -> Self {
        Self {
            api_url: format!("https://api.github.com/repos/{LAUNCHER_REPO}/releases/latest"),
            download_base: format!("https://github.com/{LAUNCHER_REPO}/releases/download"),
            key: RELEASE_KEY,
        }
    }
}

/// Only stable SemVer releases are offered. Git tags may have one `v` prefix;
/// build metadata identifies bytes but does not change version precedence.
fn newer(tag: &str, current: &str) -> bool {
    let parse = |s: &str| Version::parse(s.strip_prefix('v').unwrap_or(s));
    tag.len() <= 64
        && matches!((parse(tag), parse(current)), (Ok(new), Ok(old))
            if new.pre.is_empty() && new.cmp_precedence(&old).is_gt())
}

/// The tag and notes from the *same* latest-release response. Checking never downloads an asset.
pub fn launcher_offer(
    source: &ReleaseSource,
    current: &str,
    cancel: &AtomicBool,
) -> Result<Option<(String, String)>> {
    #[derive(Deserialize)]
    struct Latest {
        tag_name: String,
        body: Option<String>,
        #[serde(default)]
        draft: bool,
        #[serde(default)]
        prerelease: bool,
    }
    cancelled(cancel)?;
    let api = Url::release(&source.api_url)?;
    let latest: Latest = serde_json::from_slice(&fetch_bytes(&api, API_LIMIT, cancel)?)
        .map_err(|_| "Invalid launcher release information from GitHub.")?;
    Ok((!latest.draft && !latest.prerelease && newer(&latest.tag_name, current))
        .then(|| (latest.tag_name, latest.body.unwrap_or_default())))
}

/// The latest launcher release's tag when it is newer than `current` (this build's version).
pub fn newer_launcher(
    source: &ReleaseSource,
    current: &str,
    cancel: &AtomicBool,
) -> Result<Option<String>> {
    Ok(launcher_offer(source, current, cancel)?.map(|(tag, _)| tag))
}

/// Install the signed launcher at `exe`. Keep the returned transaction until
/// [`LauncherUpdate::restart`]; dropping it without restarting restores the previous image.
pub fn update_launcher(
    source: &ReleaseSource,
    tag: &str,
    current: &str,
    exe: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(&Progress),
) -> Result<LauncherUpdate> {
    if !newer(tag, current) {
        return Err("That launcher release is not newer than this one.".into());
    }
    let base = source.download_base.trim_end_matches('/');
    let asset_url = |asset: &str| Url::release(&format!("{base}/{tag}/{asset}"));
    let manifest_url = asset_url(LAUNCHER_MANIFEST)?;
    let signature_url = asset_url(LAUNCHER_SIGNATURE)?;
    let mut status = Progress {
        phase: "Checking",
        ..Default::default()
    };
    progress(&status);
    let raw = attempt(cancel, 3, || {
        fetch_bytes(&manifest_url, MANIFEST_LIMIT, cancel)
    })?;
    let signature = attempt(cancel, 3, || {
        fetch_bytes(&signature_url, 64, cancel)
    })?;
    verify(&source.key, &raw, &signature)
        .map_err(|_| "The launcher download is not signed by the release key.".to_owned())?;
    let manifest = parse(&raw, &LAUNCHER_LIMITS)?;
    if manifest.tag.as_deref() != Some(tag) {
        return Err("The launcher manifest is for a different release.".into());
    }
    let [entry]: [Entry; 1] = manifest.files.try_into()
        .map_err(|_| "The launcher manifest must name only the launcher.")?;
    let asset = entry.asset.as_deref().filter(|a| valid_name(a, 100));
    let (Some(asset), LAUNCHER_EXE) = (asset, entry.path.as_str()) else {
        return Err("The launcher manifest must name only the launcher.".into());
    };
    if entry.size == 0 {
        return Err("The launcher manifest names an empty executable.".into());
    }
    let url = asset_url(asset)?;
    let folder = root(exe.parent().ok_or("The launcher has no folder.")?)?;
    let exe = folder.join(exe.file_name().ok_or("The launcher has no file name.")?);
    writable_launcher(&exe)?;
    let mut stage = LauncherStage::open(&exe, true)?;
    if stage.has_backup()? {
        return Err("A previous launcher update still has its backup. Restart the launcher before updating again.".into());
    }
    let staged = target(&stage.dir, LAUNCHER_EXE)?;
    target(&stage.dir, &format!("{LAUNCHER_EXE}.osfr-part"))?;
    if !matches(&staged, &entry, cancel)? {
        stage.downloading = true;
        status.phase = "Downloading";
        status.files_total = 1;
        status.bytes_total = entry.size;
        status.current_file = entry.path.clone();
        progress(&status);
        let mut bytes = 0;
        attempt(cancel, 3, || {
            root(&stage.dir)?;
            download(
                &stage.dir,
                &entry,
                &url,
                cancel,
                |received| {
                    status.bytes_done = received;
                    progress(&status);
                },
                &mut bytes,
            )
        })?;
        // Recheck the paths after progress callbacks and before moving the running image.
        root(&stage.dir)?;
        if !matches(&target(&stage.dir, LAUNCHER_EXE)?, &entry, cancel)? {
            return Err("The downloaded launcher failed its check.".into());
        }
    }
    writable_launcher(&exe)?;
    cancelled(cancel)?;
    let previous = format!("{PREVIOUS_PREFIX}{}.exe", entry.sha256.to_ascii_lowercase());
    let backup = target(&stage.dir, &previous)?;
    if backup.try_exists().map_err(io_error)? {
        return Err("The launcher update backup is already in use.".into());
    }
    fs::rename(&exe, backup).map_err(|_| "Could not move the current launcher. Close other copies and check folder permissions.")?;
    let mut update = LauncherUpdate { exe, stage, entry, previous, pending: true };
    if fs::rename(staged, &update.exe).is_err() {
        return Err(update.undo("Could not install the verified launcher."));
    }
    update.stage.downloading = false; // both staged names were moved, not ours to unlink now
    Ok(update)
}

fn writable_launcher(exe: &Path) -> Result<()> {
    let meta = no_link(exe)?;
    if !meta.is_file() || meta.permissions().readonly() || hard_link(exe)? {
        return Err("The launcher must be a writable, ordinary file. Check its folder permissions.".into());
    }
    Ok(())
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

// Windows cannot overwrite a running image. Keep the old image in a directory reserved for
// this particular executable, on the same volume. Never use the user's `<exe>.old` or recursively
// remove anything. The exclusive, create-new lock vanishes on *handle close*, even after a crash.
struct LauncherStage {
    dir: PathBuf,
    _lock: File,
    downloading: bool,
}

impl LauncherStage {
    fn open(exe: &Path, create: bool) -> Result<Self> {
        root(exe.parent().ok_or("The launcher has no folder.")?)?;
        let lock_path = sibling(exe, ".osfr-update.lock");
        // The replacement's startup cleanup may race its parent returning from spawn().
        // Wait for that lock only; an installer must not queue behind another installer.
        let mut retries = if create { 0 } else { 9 };
        let lock = loop {
            match OpenOptions::new().write(true).create_new(true).share_mode(0)
                .custom_flags(0x0400_0000) // FILE_FLAG_DELETE_ON_CLOSE
                .open(&lock_path)
            {
                Ok(file) => break file,
                Err(e) if retries > 0 && matches!(e.raw_os_error(), Some(32 | 80 | 183)) => {
                    retries -= 1;
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(_) => return Err("Cannot reserve the launcher update. Close other copies and check folder permissions.".into()),
            }
        };
        let dir = sibling(exe, ".osfr-update");
        if create {
            match fs::create_dir(&dir) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                result => result.map_err(io_error)?,
            }
        }
        Ok(Self { dir: root(&dir)?, _lock: lock, downloading: false })
    }

    fn has_backup(&self) -> Result<bool> {
        for item in fs::read_dir(&self.dir).map_err(io_error)? {
            if item.map_err(io_error)?.file_name().to_string_lossy().starts_with(PREVIOUS_PREFIX) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl Drop for LauncherStage {
    fn drop(&mut self) {
        if root(&self.dir).is_err() {
            return;
        }
        if self.downloading {
            for name in [LAUNCHER_EXE, &format!("{LAUNCHER_EXE}.osfr-part")] {
                if let Ok(path) = target(&self.dir, name) {
                    let _ = fs::remove_file(path);
                }
            }
        }
        let _ = fs::remove_dir(&self.dir); // only when empty
    }
}

#[must_use = "call restart to commit the launcher update"]
pub struct LauncherUpdate {
    exe: PathBuf,
    stage: LauncherStage,
    previous: String,
    entry: Entry,
    pending: bool,
}

impl LauncherUpdate {
    /// Spawn the verified replacement at the original path. Spawn failure restores the old
    /// launcher without closing this process. On success the caller may close its own window.
    pub fn restart(mut self) -> Result<std::process::Child> {
        let launch = || {
            root(&self.stage.dir)?;
            writable_launcher(&self.exe)?;
            if !matches(&self.exe, &self.entry, &AtomicBool::new(false))? {
                return Err("The installed launcher changed before restart.".into());
            }
            std::process::Command::new(&self.exe)
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW for console builds; ignored by GUI apps
                .spawn()
                .map_err(|e| format!("The new launcher did not start: {e}"))
        };
        match launch() {
            Ok(child) => {
                self.pending = false;
                Ok(child)
            }
            Err(e) => Err(self.undo(&e)),
        }
    }

    fn restore(&mut self) -> Result<()> {
        self.pending = false;
        root(&self.stage.dir)?;
        let backup = target(&self.stage.dir, &self.previous)?;
        // If install failed before the second rename there is no destination yet. Otherwise
        // overwrite only our own verified image, not a file/link put there since the swap.
        match fs::symlink_metadata(&self.exe) {
            Ok(_) => {
                writable_launcher(&self.exe)?;
                if !matches(&self.exe, &self.entry, &AtomicBool::new(false))? {
                    return Err("The launcher was changed by another program.".into());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(io_error(e)),
        }
        fs::rename(backup, &self.exe).map_err(io_error)
    }

    fn undo(&mut self, reason: &str) -> String {
        if self.restore().is_ok() {
            format!("{reason} The original launcher was restored.")
        } else {
            format!("{reason} Could not restore automatically. Look for {} in the folder ending in .osfr-update beside the launcher.", self.previous)
        }
    }
}

impl Drop for LauncherUpdate {
    fn drop(&mut self) {
        if self.pending && self.restore().is_err() {
            log::error!("Could not restore the previous launcher from its update folder.");
        }
    }
}

/// On startup remove only the dedicated backup for the exact installed bytes, never a sibling
/// `.old` or an unverified link. If the previous process still has its image open, retry briefly;
/// a persistent sharing violation leaves the backup for a later startup.
pub fn remove_old_launcher(exe: &Path) {
    if !sibling(exe, ".osfr-update").is_dir() {
        return;
    }
    let Ok(stage) = LauncherStage::open(exe, false) else { return };
    if stage.has_backup() != Ok(true) || !no_link(exe).is_ok_and(|m| m.is_file()) {
        return;
    }
    let Ok(file) = File::open(exe) else { return };
    let Ok(hash) = hash_reader(file, &AtomicBool::new(false)) else { return };
    let previous = format!("{PREVIOUS_PREFIX}{hash}.exe");
    for attempt in 0..10 {
        if root(&stage.dir).is_err() { return }
        let Ok(path) = target(&stage.dir, &previous) else { return };
        match fs::remove_file(path) {
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32)) && attempt < 9 =>
                std::thread::sleep(std::time::Duration::from_millis(100)),
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live check, run by hand (`cargo test -- --ignored live_github`): real TLS to api.github.com,
    /// the github.com download redirect to GitHub's CDN, and the host allow-list, on a public repo.
    #[test]
    #[ignore = "needs network"]
    fn live_github_https_and_redirect() {
        #[derive(Deserialize)]
        struct Release {
            tag_name: String,
            assets: Vec<Asset>,
        }
        #[derive(Deserialize)]
        struct Asset {
            name: String,
            size: u64,
        }
        let cancel = AtomicBool::new(false);
        let repo = "BurntSushi/ripgrep";
        let api = Url::release(&format!(
            "https://api.github.com/repos/{repo}/releases/latest"
        ))
        .unwrap();
        let json = fetch_bytes(&api, API_LIMIT, &cancel).unwrap();
        let release: Release = serde_json::from_slice(&json).unwrap();
        let smallest = release.assets.iter().min_by_key(|a| a.size).unwrap();
        let url = Url::release(&format!(
            "https://github.com/{repo}/releases/download/{}/{}",
            release.tag_name, smallest.name
        ))
        .unwrap();
        let bytes = fetch_bytes(&url, 1 << 20, &cancel).unwrap();
        assert_eq!(bytes.len() as u64, smallest.size);
    }
}

/// One line of the Play tab's news panel (redesign 2026-10-30).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewsItem {
    pub title: String,
    /// One line from the release notes for the news card.
    pub headline: String,
    /// The full release notes (GitHub markdown) for the notes window.
    pub body: String,
    pub date: String,
    pub url: String,
}

/// The latest release of the server and of the launcher, newest first, as news for the Play tab.
/// Uses the same GitHub-only HTTPS rules as the server download.
pub fn fetch_news(limit: usize) -> Result<Vec<NewsItem>> {
    let cancel = AtomicBool::new(false);
    let mut items = Vec::new();
    // ponytail: the API lists every asset (about 200 per server release, ~340 KB each), so a few
    // releases cost about 1 MB; move to the releases.atom feed if that grows.
    for (repo, label, count) in [
        (REPO, "Server", 3),
        ("FadedSociety/free-realms-launcher", "Launcher", 5),
    ] {
        let url = Url::release_list(
            &format!("https://api.github.com/repos/{repo}/releases"),
            count,
        )?;
        let body = fetch_bytes(&url, 4 << 20, &cancel)?;
        items.extend(news_items(&body, label)?);
    }
    items.sort_by(|a, b| b.date.cmp(&a.date));
    items.truncate(limit);
    Ok(items)
}

fn news_items(body: &[u8], label: &str) -> Result<Vec<NewsItem>> {
    // `releases/latest` answers one object (lists come chunked, which downloads refuse); both parse.
    let list = match serde_json::from_slice(body)
        .map_err(|_| "GitHub sent unreadable release news.".to_owned())?
    {
        serde_json::Value::Array(list) => list,
        one => vec![one],
    };
    Ok(list
        .iter()
        .filter(|r| r.get("draft").and_then(|v| v.as_bool()) != Some(true))
        .map(|r| {
            let text = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or("").to_owned();
            let name = if text("name").is_empty() {
                text("tag_name")
            } else {
                text("name")
            };
            let url = text("html_url");
            NewsItem {
                title: format!("{label} {name}"),
                headline: headline(&text("body")),
                body: text("body"),
                date: text("published_at").chars().take(10).collect(),
                url: if url.starts_with("https://github.com/") {
                    url
                } else {
                    String::new()
                },
            }
        })
        .collect())
}

/// A news headline from release notes: a `## New: X` heading's X, else the first bullet's name under a
/// `## New ...` heading, else the first sentence, without markdown marks.
fn headline(body: &str) -> String {
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let new = lines.iter().position(|l| l.starts_with("## New"));
    let from_new = new.and_then(|i| match lines[i].strip_prefix("## New: ") {
        Some(heading) => Some(heading.to_owned()),
        None => lines[i + 1..]
            .iter()
            .take_while(|l| !l.starts_with("## "))
            .find_map(|l| l.strip_prefix("- "))
            .map(|bullet| bullet.split(": ").next().unwrap_or(bullet).to_owned()),
    });
    let line = from_new.unwrap_or_else(|| {
        let text = body.replace("**", "").replace("Early preview.", "");
        let text = text.trim();
        text.split(". ")
            .next()
            .unwrap_or(text)
            .lines()
            .next()
            .unwrap_or("")
            .trim_end_matches('.')
            .to_owned()
    });
    let line = line.replace("**", "");
    let line = line.replace('`', "");
    let mut chars = line.trim().chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod news_tests {
    use super::*;

    #[test]
    fn headline_comes_from_the_new_section_else_the_first_sentence() {
        assert_eq!(
            headline("Early preview. Install it.\n\n## New: host on the internet\n\nText."),
            "Host on the internet"
        );
        assert_eq!(
            headline("**Early preview.** A redesigned launcher: art. More here."),
            "A redesigned launcher: art"
        );
        assert_eq!(headline(""), "");
        assert_eq!(
            headline(
                "## How to use\nGet it.\n\n## New since v0.1.2\n- **Opening labels**: the text shows."
            ),
            "Opening labels",
            "a How-to heading is not news; the New section's first bullet is"
        );
    }

    #[test]
    #[ignore = "live request"]
    fn live_public_ip() {
        assert!(!public_ip().unwrap().is_private(), "the lookup sees the public side");
    }

    #[test]
    #[ignore = "live GitHub request"]
    fn live_news_fetch() {
        let t = std::time::Instant::now();
        let news = fetch_news(4);
        println!("{:?} in {:?}", news, t.elapsed());
        assert!(news.is_ok());
    }

    #[test]
    fn news_lists_published_releases_and_keeps_only_github_links() {
        let body = br#"[{"name":"v0.2.3 (early preview)","tag_name":"v0.2.3","published_at":"2026-10-30T22:00:00Z","html_url":"https://github.com/FadedSociety/free-realms-launcher/releases/tag/v0.2.3","draft":false},
            {"name":"","tag_name":"v9","published_at":"2026-10-31T00:00:00Z","html_url":"https://evil.example/x","draft":false},
            {"name":"draft","published_at":"2026-11-01T00:00:00Z","draft":true}]"#;
        let items = news_items(body, "Launcher").unwrap();
        assert_eq!(items.len(), 2, "drafts are not news");
        assert_eq!(items[0].title, "Launcher v0.2.3 (early preview)");
        assert_eq!(items[0].date, "2026-10-30");
        assert_eq!(
            items[1].title, "Launcher v9",
            "the tag stands in for an empty name"
        );
        assert!(items[1].url.is_empty(), "only github.com links are shown");
    }
}

/// v0.3.2: this PC's public IPv4 as the internet sees it, from a plain-text echo service, for the
/// Host tab's Internet mode (the address friends join and the router forwards to).
pub fn public_ip() -> Result<std::net::Ipv4Addr> {
    let url = Url::parse("https://api.ipify.org/")?;
    let body = fetch_bytes(&url, 64, &AtomicBool::new(false))?;
    std::str::from_utf8(&body)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .ok_or_else(|| "The IP lookup answered something else.".to_owned())
}
