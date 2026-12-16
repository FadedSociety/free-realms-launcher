//! Image 38443: the client looks up this loose file before falling back to a pack.
use crate::{Result, bounded_read, io_error, no_link, patch, safe_target, write_new};
use std::{fs, path::Path};

const BANNER: &str = "custom/whats_new_newitems_ad.dds";
const COMMUNITY: &str = "49bc4043c6f2010783e0654a916f1b62b0fcd5e5e7baecc5e796462bcb3e2cf7";
const TITLE: &str = "custom/icon_title_osfr_32.dds";
const COMMUNITY_TITLE: &str = "15080251f291aa6dce9232ed51610d272f2f4a19a127ac6f769454cba736f4e8";

pub(super) fn is_override(path: &str) -> bool {
    path.eq_ignore_ascii_case(BANNER) || path.eq_ignore_ascii_case(TITLE)
}

/// Uncompressed DDS (A8R8G8B8, one surface). Only the original PNG ships in the launcher.
fn banner() -> Vec<u8> {
    let mut image = image::load_from_memory(include_bytes!("../assets/ui/welcome.png"))
        .expect("bundled Welcome artwork")
        .into_rgba8();
    let (w, h) = image.dimensions();
    let mut bytes = Vec::with_capacity(128 + image.len());
    bytes.extend(b"DDS ");
    // DDS_HEADER: size, flags (pitch), height, width, pitch. No mipmaps or depth.
    for word in [124, 0x100f, h, w, w * 4] {
        bytes.extend(word.to_le_bytes());
    }
    bytes.resize(76, 0);
    // DDS_PIXELFORMAT: RGB + alpha, channel masks, then DDSCAPS_TEXTURE.
    for word in [32u32, 0x41, 0, 32, 0xff0000, 0xff00, 0xff, 0xff000000, 0x1000] {
        bytes.extend(word.to_le_bytes());
    }
    bytes.resize(128, 0);
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    bytes.extend_from_slice(image.as_raw());
    bytes
}

pub(super) fn install(root: &Path, backup: &Path) -> Result<()> {
    let custom = root.join("custom");
    if !custom.try_exists().map_err(io_error)? {
        fs::create_dir(&custom).map_err(io_error)?;
    }
    no_link(&custom)?;
    let icon = safe_target(root, TITLE)?;
    if icon.try_exists().map_err(io_error)?
        && no_link(&icon)?.len() == 1520
        && patch::sha256(&bounded_read(&icon, 1520)?)? == COMMUNITY_TITLE
    {
        fs::rename(icon, backup.join("title.previous")).map_err(io_error)?;
    }
    let path = safe_target(root, BANNER)?;
    if path.try_exists().map_err(io_error)? {
        // Already installed, or the player has their own art. Only replace the known
        // community Stress Test image. Never trust a filename or size by itself.
        if no_link(&path)?.len() != 174_904 {
            return Ok(());
        }
        let old = bounded_read(&path, 174_904)?;
        if patch::sha256(&old)? != COMMUNITY {
            return Ok(());
        }
        write_new(&backup.join("welcome.previous"), &old)?;
    }
    let staged = backup.join("welcome.tmp");
    write_new(&staged, &banner())?;
    fs::rename(staged, path).map_err(io_error)
}
