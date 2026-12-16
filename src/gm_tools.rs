//! The native admin wheel does not require the retired Flash overlay.
use crate::{Result, bounded_read, client_text, io_error, safe_target};
use std::{fs, path::Path};

const MARKER: &str = "frx_gm_tools.txt";
const WINDOWS: [(&str, &str); 2] = [
    ("UI/UiModules/Main/wndChatLog.xml", "frxChatWindowCtrl.swf"),
    ("UI/UiModules/Main/wndGameDock.xml", "frxGameDock.swf"),
];

/// JenkinsLookup2("Global.Text.<id>") for player_gm_menu::LABELS, IDs 7900000..7900016.
pub fn add_wheel_labels(client: &Path) -> Result<usize> {
    let rows = [
        (4259856422, "GM"),
        (1710594426, "Ban"),
        (3248606210, "Summon"),
        (1671248950, "Role"),
        (2067480873, "10 minutes"),
        (4247915929, "1 hour"),
        (2110538189, "1 day"),
        (1377345131, "Forever"),
        (3666499499, "100"),
        (405534799, "1,000"),
        (3618269453, "10,000"),
        (1424669017, "100,000"),
        (1759291211, "1,000,000"),
        (348043673, "Player"),
        (3787333677, "Tester"),
        (2830477292, "Moderator"),
    ]
    .map(|(hash, text)| client_text::Row {
        hash,
        tag: "ugdt".into(),
        text: text.into(),
    });
    client_text::add_rows(client, &rows).map_err(io_error)
}

pub fn installed(client: &Path) -> bool {
    client.join(MARKER).is_file()
}

/// Only old launchers created this single-chunk pack. A stale marker must never
/// authorize deleting a normal numbered game pack, even after a repair.
fn overlay_index(header: &[u8]) -> bool {
    let Some(mut entries) = header.strip_prefix(&[0, 0, 0, 0, 0, 0, 0, 4]) else {
        return false;
    };
    for name in [
        "frxChatWindowCtrl.gfx",
        "frxChatWindowCtrl.lst",
        "frxGameDock.gfx",
        "frxGameDock.lst",
    ] {
        let Some(rest) = entries
            .strip_prefix(&(name.len() as u32).to_be_bytes())
            .and_then(|s| s.strip_prefix(name.as_bytes()))
            .and_then(|s| s.get(12..))
        else {
            return false;
        };
        entries = rest;
    }
    true
}

/// Explicit uninstall only. Keep the marker until the last step so an interrupted
/// removal can be resumed. Don't restore over an unrelated replacement window.
pub fn remove(client: &Path) -> Result<()> {
    use std::io::Read;
    let root = crate::patch::root(client)?;
    let marker = safe_target(&root, MARKER)?;
    let bytes = bounded_read(&marker, 64)?;
    let name = std::str::from_utf8(&bytes).unwrap_or_default().trim();
    if name.len() != "Assets_000.pack".len()
        || !name.starts_with("Assets_")
        || !name.ends_with(".pack")
        || !name[7..10].bytes().all(|b| b.is_ascii_digit())
    {
        return Err("The old GM tools marker does not name a client pack.".into());
    }
    let pack = safe_target(&root, name)?;
    let has_pack = pack.try_exists().map_err(io_error)?;
    if has_pack {
        let mut header = [0; 160];
        fs::File::open(&pack)
            .and_then(|mut f| f.read_exact(&mut header))
            .map_err(io_error)?;
        if !overlay_index(&header) {
            return Err("The marked pack is not the old GM overlay. No files changed.".into());
        }
    }
    let manifest = safe_target(&root, "Assets_manifest.txt")?;
    let text = fs::read_to_string(&manifest).map_err(io_error)?;
    for (window, movie) in WINDOWS {
        let path = safe_target(&root, window)?;
        let backup = safe_target(&root, &format!("{window}.frx-backup"))?;
        if !path.try_exists().map_err(io_error)?
            || fs::read_to_string(&path).map_err(io_error)?.contains(movie)
        {
            fs::rename(backup, path).map_err(io_error)?;
        }
    }
    let cleaned: String = text
        .split_inclusive('\n')
        .filter(|row| {
            !matches!(
                row.split(',').next(),
                Some("frxChatWindowCtrl.gfx" | "frxChatWindowCtrl.lst.z" | "frxGameDock.gfx" | "frxGameDock.lst.z")
            )
        })
        .collect();
    if cleaned != text {
        fs::write(manifest, cleaned).map_err(io_error)?;
    }
    if has_pack {
        fs::remove_file(pack).map_err(io_error)?;
    }
    fs::remove_file(marker).map_err(io_error)
}
