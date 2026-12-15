use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=LAUNCHER_FLIGHT");
    // Keep the private capture outside the checkout. Index once at build time,
    // not on every launch. The stock still uses the same single-frame path.
    let path = env::var_os("LAUNCHER_FLIGHT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("assets/ui/backdrop.png"));
    let path = path.canonicalize().expect("missing launcher backdrop");
    println!("cargo:rerun-if-changed={}", path.display());
    println!("cargo:rustc-env=BACKDROP_PATH={}", path.display());
    let bytes = fs::read(path).expect("read launcher backdrop");
    let mut offsets = vec![0];
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        offsets.push(bytes.len());
    } else {
        // The supplied ffmpeg export is a sequence of metadata-free JPEGs.
        for (i, pair) in bytes.windows(2).enumerate() {
            if pair == [0xff, 0xd9] {
                assert!(bytes[*offsets.last().unwrap()..].starts_with(&[0xff, 0xd8]), "invalid MJPEG frame");
                offsets.push(i + 2);
            }
        }
        assert!(offsets.len() > 1 && offsets.last() == Some(&bytes.len()), "empty or truncated MJPEG");
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("frame_offsets.rs"), format!("&{offsets:?}")).unwrap();
}
