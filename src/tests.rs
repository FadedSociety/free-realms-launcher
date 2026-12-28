use super::{
    LaunchPlan, LaunchSettings, LocalLoginStub, LoginProvider, SessionToken, directx_missing,
    gm_tools, validate_endpoint, welcome,
};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    net::TcpStream,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

static SERIAL: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(".test-data")
            .join(format!(
                "{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(root.join("locale")).unwrap();
        fs::write(
            root.join("FreeRealms.exe"),
            b"MZ synthetic fixture; never execute",
        )
        .unwrap();
        fs::write(root.join("FreeRealms.bat"), "start /min FreeRealms.exe inifile=ClientConfig.ini Guid=9 Server=old:20042 Ticket=discard Key=discard CasSessionId=discard Internationalization:Locale=8 Country=US\n").unwrap();
        fs::write(root.join("ClientConfig.ini"), "Server=old:20042\nIndirectServerAddress=http://invalid.example/assets\nAddress=lvsadp-old\n").unwrap();
        fs::write(root.join("UserOptions.ini"), "WindowedWidth=1920\nWindowedHeight=1080\nMode=Fullscreen\nMaximized=1\nMaster=1.000000\n").unwrap();
        fs::write(root.join("Assets_manifest.txt"), b"123456789").unwrap(); // CRC-32 check input.
        for name in ["en_us_data.dat", "en_us_data.dir"] {
            fs::write(root.join("locale").join(name), b"old fixture").unwrap();
        }
        Self(root)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .canonicalize()
            .unwrap();
        let target = self.0.canonicalize().unwrap();
        assert!(target.starts_with(root.join(".test-data")));
        fs::remove_dir_all(target).unwrap();
    }
}

#[test]
fn welcome_installs_once_and_preserves_unrecognized_art_even_at_the_known_sizes() {
    let scratch = Scratch::new();
    let root = scratch.0.canonicalize().unwrap();
    let path = root.join("custom/whats_new_newitems_ad.dds");
    let icon = root.join("custom/icon_title_osfr_32.dds");
    welcome::install(&root, &root).unwrap();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(&bytes[..4], b"DDS ");
    assert_eq!(&bytes[12..20], &[0, 2, 0, 0, 0, 2, 0, 0]);
    assert_eq!(bytes.len(), 128 + 512 * 512 * 4);
    welcome::install(&root, &root).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::write(&path, vec![7; 174_904]).unwrap();
    fs::write(&icon, [8; 1520]).unwrap();
    welcome::install(&root, &root).unwrap();
    assert_eq!(fs::read(&path).unwrap(), vec![7; 174_904]);
    assert_eq!(fs::read(&icon).unwrap(), [8; 1520]);
    assert!(!root.join("welcome.previous").exists());
    assert!(!root.join("title.previous").exists());
}

#[test]
#[ignore = "needs an unmodified community client as a read-only fixture"]
fn upgrade_preserves_the_original_art_and_adds_wheel_text_without_the_overlay() {
    let fixture = PathBuf::from(std::env::var_os("OSFR_UPGRADE_FIXTURE").unwrap());
    let scratch = Scratch::new();
    let root = &scratch.0;
    fs::create_dir(root.join("custom")).unwrap();
    let banner = "custom/whats_new_newitems_ad.dds";
    let icon = "custom/icon_title_osfr_32.dds";
    for file in [banner, icon, "locale/en_us_data.dat", "locale/en_us_data.dir"] {
        fs::copy(fixture.join(file), root.join(file)).unwrap();
    }
    let plan = LaunchPlan::build(
        root, "127.0.0.1:20042", None, LaunchSettings { width: 1280, height: 720 },
        &mut LocalLoginStub,
    ).unwrap();
    let backup = plan.apply().unwrap();
    for (file, name) in [(banner, "welcome.previous"), (icon, "title.previous")] {
        assert_eq!(fs::read(backup.join(name)).unwrap(), fs::read(fixture.join(file)).unwrap());
    }
    assert!(!root.join(icon).exists());
    let art = fs::read(root.join(banner)).unwrap();
    let png = image::load_from_memory(include_bytes!("../assets/ui/welcome.png")).unwrap().into_rgba8();
    assert_eq!(art.len(), png.len() + 128);
    for (dds, rgba) in art[128..].chunks_exact(4).zip(png.pixels()) {
        assert_eq!(dds, [rgba[2], rgba[1], rgba[0], rgba[3]]);
    }
    assert_eq!(gm_tools::add_wheel_labels(root).unwrap(), 16);
    assert_eq!(gm_tools::add_wheel_labels(root).unwrap(), 0);
    assert!(!gm_tools::installed(root));
    let locale = fs::read_to_string(root.join("locale/en_us_data.dat")).unwrap();
    assert!(locale.contains("2830477292\tugdt\tModerator\r\n"));
}

#[test]
fn legacy_removal_rejects_a_reused_pack_and_restores_only_the_overlay() {
    let scratch = Scratch::new();
    let root = &scratch.0;
    let pack = root.join("Assets_007.pack");
    let marker = root.join("frx_gm_tools.txt");
    let manifest = root.join("Assets_manifest.txt");
    let ui = root.join("UI/UiModules/Main");
    fs::create_dir_all(&ui).unwrap();
    fs::write(ui.join("wndChatLog.xml"), "frxChatWindowCtrl.swf").unwrap();
    fs::write(ui.join("wndChatLog.xml.frx-backup"), "stock").unwrap();
    fs::write(ui.join("wndGameDock.xml"), "player mod").unwrap();
    fs::write(&manifest, "a,1,2\r\nfrxGameDock.gfx,9,9\r\nfrxChatWindowCtrl.lst.z,4,2\r\nb,3,4").unwrap();
    fs::write(&marker, "Assets_007.pack").unwrap();
    fs::write(&pack, [9; 8192]).unwrap();
    assert!(gm_tools::remove(root).is_err());
    assert_eq!(fs::read(&pack).unwrap(), vec![9; 8192]);
    assert!(gm_tools::installed(root));
    let mut data = 4_u64.to_be_bytes().to_vec();
    for stem in ["frxChatWindowCtrl", "frxGameDock"] {
        for suffix in ["gfx", "lst"] {
            let file = format!("{stem}.{suffix}");
            data.extend((file.len() as u32).to_be_bytes());
            data.extend(file.as_bytes());
            data.extend([0; 12]);
        }
    }
    data.resize(8192, 0);
    fs::write(&pack, data).unwrap();
    gm_tools::remove(root).unwrap();
    assert!(!gm_tools::installed(root));
    assert!(!pack.exists());
    assert_eq!(fs::read_to_string(ui.join("wndChatLog.xml")).unwrap(), "stock");
    assert_eq!(fs::read_to_string(ui.join("wndGameDock.xml")).unwrap(), "player mod");
    assert_eq!(fs::read_to_string(manifest).unwrap(), "a,1,2\r\nb,3,4");
}

#[test]
fn endpoint_and_login_boundaries() {
    for value in ["127.0.0.1:20042", "realm.example:20042", "[::1]:20042"] {
        assert!(validate_endpoint(value).is_ok(), "{value}");
    }
    for value in [
        "host:0",
        "host:65536",
        "host:1;whoami",
        "http://host:20042",
        "::1:20042",
        "a..b:1",
        "[host]:1",
        "host:１２",
        "-x:10",
    ] {
        assert!(validate_endpoint(value).is_err(), "{value}");
    }
    let mut login = LocalLoginStub;
    assert!(login.session("127.0.0.1:20042").is_ok());
    assert!(login.session("[::1]:20042").is_ok());
    assert!(login.session("192.0.2.1:20042").is_err());
    assert!(login.session("localhost:20042").is_err()); // No DNS trust in the stub.
}

/// The card window goes to the realm, and never to the address a community install ships.
#[test]
fn the_card_window_is_pointed_at_the_realm() {
    let scratch = Scratch::new();
    let shipped = b"host 192.0.2.7\nport 17783\nghost 192.0.2.7\ngport 17782\n";
    fs::write(scratch.0.join("host.svr"), shipped).unwrap();
    let config = scratch.0.join("ClientConfig.ini");
    let stock = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{stock}\nTcgServerAddress=http://dead.example/tcg\n")).unwrap();
    let settings = LaunchSettings {
        width: 1280,
        height: 720,
    };
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        settings,
        &mut LocalLoginStub,
    )
    .unwrap();
    let backup = plan.apply().unwrap();
    assert_eq!(
        fs::read_to_string(scratch.0.join("host.svr")).unwrap(),
        "host 127.0.0.1\nport 17782\nghost 127.0.0.1\ngport 17782\n",
        "host and port beat the gateway's answer, so they must be the realm too"
    );
    assert_eq!(fs::read(backup.join("host.svr")).unwrap(), shipped);
    let config = fs::read_to_string(scratch.0.join("Baseline.ini")).unwrap();
    assert!(config.contains("TcgServerAddress=file://./tcg/\n"), "{config}");
    let hosts = super::card_hosts("example.org:20042");
    assert!(hosts.starts_with(b"host example.org\nport 17782\n"));
    assert!(super::card_hosts("[::1]:20042").is_empty(), "the client splits on colons");
}

#[test]
fn preparation_preserves_inputs_backs_up_and_filters_auth() {
    let scratch = Scratch::new();
    let overlay = scratch.0.join("overlay");
    fs::create_dir(&overlay).unwrap();
    for name in ["en_us_data.dat", "en_us_data.dir"] {
        fs::write(overlay.join(name), b"new fixture").unwrap();
    }
    let original = fs::read(scratch.0.join("UserOptions.ini")).unwrap();
    let source = fs::read(scratch.0.join("ClientConfig.ini")).unwrap();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        Some(&overlay),
        LaunchSettings {
            width: 1280,
            height: 720,
        },
        &mut LocalLoginStub,
    )
    .unwrap();
    // Building a plan is the dry run; it must not write.
    assert_eq!(
        original,
        fs::read(scratch.0.join("UserOptions.ini")).unwrap()
    );
    assert!(!scratch.0.join("Baseline.ini").exists());
    let args = &plan.arguments;
    assert!(args.contains(&"inifile=Baseline.ini".to_owned()));
    assert!(args.contains(&"Server=127.0.0.1:20042".to_owned()));
    assert!(args.contains(&"SessionId=local-session".to_owned()));
    assert!(!args.iter().any(|s| {
        ["guid=", "ticket=", "key=", "cassessionid="]
            .iter()
            .any(|p| s.to_lowercase().starts_with(p))
    }));
    let backup = plan.apply().unwrap();
    assert_eq!(original, fs::read(backup.join("UserOptions.ini")).unwrap());
    assert_eq!(
        source,
        fs::read(scratch.0.join("ClientConfig.ini")).unwrap()
    );
    let baseline = fs::read_to_string(scratch.0.join("Baseline.ini")).unwrap();
    assert!(baseline.contains("Server=127.0.0.1:20042"));
    assert!(baseline.contains("IndirectServerAddress=http://127.0.0.1:"));
    assert!(!baseline.contains("IndirectServerAddress=http://127.0.0.1:9/"));
    assert!(baseline.contains("Address=127.0.0.1"));
    let options = fs::read_to_string(scratch.0.join("UserOptions.ini")).unwrap();
    assert!(options.contains("WindowedWidth=1280\nWindowedHeight=720"));
    assert!(options.contains("Mode=Windowed\nMaximized=0\nMaster=0.000000"));
    for name in ["en_us_data.dat", "en_us_data.dir"] {
        assert_eq!(
            fs::read(scratch.0.join("locale").join(name)).unwrap(),
            b"new fixture"
        );
        assert_eq!(
            fs::read(backup.join("locale").join(name)).unwrap(),
            b"old fixture"
        );
    }
    assert!(plan.apply().is_err()); // Exclusive backup directory; no accidental replay.
}

#[test]
fn invalid_config_or_target_never_changes_files() {
    let scratch = Scratch::new();
    fs::write(scratch.0.join("Baseline.ini"), b"preserve").unwrap();
    fs::write(scratch.0.join("ClientConfig.ini"), "Server=a:1\nServer=b:2").unwrap();
    assert!(
        LaunchPlan::build(
            &scratch.0,
            "127.0.0.1:20042",
            None,
            LaunchSettings::default(),
            &mut LocalLoginStub
        )
        .is_err()
    );
    assert_eq!(
        fs::read(scratch.0.join("Baseline.ini")).unwrap(),
        b"preserve"
    );
    assert!(!scratch.0.join(".friend-launcher-backups").exists());
}

#[test]
fn snow_days_uses_an_absolute_winter_across_utc_new_year() {
    for (day, first) in [
        (20_787, 2026), // Nov 30
        (20_788, 2026), // Dec 1
        (20_832, 2026), // Jan 14
        (20_833, 2027), // Jan 15
        (21_563, 2028), // Jan 14 following leap year
        (21_564, 2029),
    ] {
        assert_eq!(
            super::snow_days(day).unwrap(),
            format!("{first}-12-01T00:00:00Z^{}-01-15T00:00:00Z^0", first + 1)
        );
    }
}

#[test]
fn terrain_calendar_updates_only_the_winter_fields_once_and_backs_up_the_original() {
    let scratch = Scratch::new();
    let prepare = || LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    );
    let root = scratch.0.canonicalize().unwrap();
    let path = root.join(super::TERRAIN_CALENDAR);
    fs::create_dir(root.join("custom")).unwrap();
    assert!(super::calendar_change(&root, 20_788).unwrap().is_none());
    let original = b"# header\r\n1^Christmas^old^old^1^0^more\n2^Valentines^raw\xff\r\n5^Halloween^untouched";
    fs::write(&path, original).unwrap();
    let expected = b"# header\r\n1^Christmas^2026-12-01T00:00:00Z^2027-01-15T00:00:00Z^0^0^more\n2^Valentines^raw\xff\r\n5^Halloween^untouched";
    let change = super::calendar_change(&root, 20_788).unwrap().unwrap();
    assert_eq!(change.contents, expected);
    let plan = prepare().unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);
    let backup = plan.apply().unwrap();
    assert_eq!(fs::read(backup.join(super::TERRAIN_CALENDAR)).unwrap(), original);
    let live = fs::read(&path).unwrap();
    assert_eq!(live, plan.changes.iter().find(|c| c.relative == super::TERRAIN_CALENDAR).unwrap().contents);
    assert!(!prepare().unwrap().changed_files().any(|p| p == super::TERRAIN_CALENDAR));
    fs::remove_file(&path).unwrap();
    let cached = root.join("cache");
    fs::write(&cached, original).unwrap();
    fs::hard_link(&cached, &path).unwrap();
    assert!(prepare().is_err());
    assert_eq!(fs::read(&cached).unwrap(), original);
}

#[cfg(windows)]
#[test]
fn terrain_calendar_rejects_a_replaced_custom_directory_before_writing() {
    let scratch = Scratch::new();
    let other = Scratch::new();
    let custom = scratch.0.join("custom");
    fs::create_dir(&custom).unwrap();
    let original = b"1^Christmas^old^old^1^0\r\n";
    fs::write(scratch.0.join(super::TERRAIN_CALENDAR), original).unwrap();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    ).unwrap();
    let outside = other.0.join("custom");
    fs::rename(&custom, &outside).unwrap();
    let result = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(&custom)
        .arg(&outside)
        .output().unwrap();
    assert!(result.status.success());
    let apply = plan.apply();
    let read = super::calendar_change(&scratch.0.canonicalize().unwrap(), 20_788);
    fs::remove_dir(&custom).unwrap();
    assert!(read.is_err() && apply.is_err());
    assert_eq!(fs::read(other.0.join(super::TERRAIN_CALENDAR)).unwrap(), original);
}

#[test]
fn hard_link_target_is_refused() {
    let scratch = Scratch::new();
    let target = scratch.0.join("Baseline.ini");
    fs::hard_link(scratch.0.join("ClientConfig.ini"), &target).unwrap();
    assert!(
        LaunchPlan::build(
            &scratch.0,
            "127.0.0.1:20042",
            None,
            LaunchSettings::default(),
            &mut LocalLoginStub
        )
        .is_err()
    );
}

#[test]
fn arguments_reject_batch_commands_and_missing_ini() {
    let scratch = Scratch::new();
    for line in [
        "FreeRealms.exe inifile=x & calc.exe",
        "FreeRealms.exe Country=US",
        "FreeRealms.exe inifile=x\nFreeRealms.exe inifile=y",
        "FreeRealms.exe inifile=\"unterminated",
    ] {
        fs::write(scratch.0.join("FreeRealms.bat"), line).unwrap();
        assert!(
            LaunchPlan::build(
                &scratch.0,
                "127.0.0.1:20042",
                None,
                LaunchSettings::default(),
                &mut LocalLoginStub
            )
            .is_err(),
            "{line}"
        );
    }
}

#[test]
fn omitted_overlay_and_stale_plan_preserve_local_files() {
    let scratch = Scratch::new();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    )
    .unwrap();
    assert_eq!(
        plan.changed_files().collect::<Vec<_>>(),
        ["Baseline.ini", "UserOptions.ini", "host.svr"]
    );
    fs::write(scratch.0.join("UserOptions.ini"), b"changed after planning").unwrap();
    assert!(plan.apply().is_err());
    assert!(!scratch.0.join("Baseline.ini").exists());
    assert!(!scratch.0.join(".friend-launcher-backups").exists());
    assert_eq!(
        fs::read(scratch.0.join("locale/en_us_data.dat")).unwrap(),
        b"old fixture"
    );
    for token in ["", "contains spaces", "line\nbreak", "a=b", "unicode-☃"] {
        assert!(SessionToken::new(token.into()).is_err());
    }
    assert!(
        LaunchSettings {
            width: 1,
            height: u32::MAX
        }
        .validate()
        .is_err()
    );
}

#[cfg(windows)]
#[test]
fn failed_replace_rolls_back_completed_changes() {
    let scratch = Scratch::new();
    let options = scratch.0.join("UserOptions.ini");
    let original = fs::read(&options).unwrap();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    )
    .unwrap();
    let mut permissions = fs::metadata(&options).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&options, permissions.clone()).unwrap();
    let result = plan.apply();
    permissions.set_readonly(false);
    fs::set_permissions(&options, permissions).unwrap();
    assert!(result.is_err());
    assert!(!scratch.0.join("Baseline.ini").exists());
    assert_eq!(original, fs::read(&options).unwrap());
    assert_eq!(
        original,
        fs::read(plan.backup.join("UserOptions.ini")).unwrap()
    );
}

#[cfg(windows)]
#[test]
fn junction_locale_is_refused() {
    use std::process::Command;
    let scratch = Scratch::new();
    let original = scratch.0.join("locale-original");
    fs::rename(scratch.0.join("locale"), &original).unwrap();
    // Fixed command on generated test-owned paths only; never used in launcher.
    let result = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(scratch.0.join("locale"))
        .arg(&original)
        .output()
        .unwrap();
    assert!(result.status.success());
    let result = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    );
    fs::remove_dir(scratch.0.join("locale")).unwrap();
    assert!(result.is_err());
    assert_eq!(
        fs::read(original.join("en_us_data.dat")).unwrap(),
        b"old fixture"
    );
}

/// One GET as the client's asset transport sends it; returns (status line, body).
fn get(url: &str, target: &str) -> (String, Vec<u8>) {
    let address = url
        .strip_prefix("http://")
        .and_then(|rest| rest.strip_suffix('/'))
        .unwrap();
    let mut stream = TcpStream::connect(address).unwrap();
    write!(
        stream,
        "GET {target} HTTP/1.1\r\nHost: {address}\r\nAccept: */*\r\n\r\n"
    )
    .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let end = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(response[..end].to_vec()).unwrap();
    let length = format!("Content-Length: {}", response.len() - end - 4);
    assert!(head.lines().any(|line| line == length), "{head}");
    (
        head.lines().next().unwrap().to_owned(),
        response[end + 4..].to_vec(),
    )
}

#[test]
fn launched_client_gets_its_manifest_crc_and_assets_from_the_responder() {
    let scratch = Scratch::new();
    let assets = scratch.0.join("indirect-assets");
    fs::create_dir(&assets).unwrap();
    fs::write(
        assets.join("sg_bixie_fence_tall_01_lod0.dme.z"),
        b"\xa1\xb2\xc3\xd4 envelope",
    )
    .unwrap();
    fs::write(assets.join("hsg_table_lamp_01.dds.z"), b"lamp envelope").unwrap();
    fs::write(assets.join("Bear Vinegolem.gfx"), b"spaced").unwrap();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    )
    .unwrap();
    plan.apply().unwrap();
    // The client reads the address from Baseline.ini, so the test does too.
    let baseline = fs::read_to_string(scratch.0.join("Baseline.ini")).unwrap();
    let url = baseline
        .lines()
        .find_map(|line| line.strip_prefix("IndirectServerAddress="))
        .unwrap()
        .to_owned();
    let ok = "HTTP/1.0 200 OK".to_owned();
    // An idle connection holds up no request (the read timeout is 5 s).
    let address = url.strip_prefix("http://").unwrap().trim_end_matches('/');
    let idle = TcpStream::connect(address).unwrap();
    let started = std::time::Instant::now();
    // zlib.crc32(b"123456789") is 0xCBF43926 = 3421780262, as the harness computes it.
    assert_eq!(
        get(&url, "/manifest.crc"),
        (ok.clone(), b"3421780262,9\r\n".to_vec())
    );
    assert_eq!(
        get(&url, "/960/sg_bixie_fence_tall_01_lod0.dme.z?3348701178"),
        (ok.clone(), b"\xa1\xb2\xc3\xd4 envelope".to_vec())
    );
    // Request forms as run 20261021T193008Z logged them.
    assert_eq!(
        get(&url, "/331/hsg_table_lamp_01.dds.z?3968845593"),
        (ok.clone(), b"lamp envelope".to_vec())
    );
    // The client sends manifest names unescaped (0x00d30100), spaces included.
    assert_eq!(
        get(&url, "/417/Bear Vinegolem.gfx?1"),
        (ok, b"spaced".to_vec())
    );
    let missing = get(&url, "/029/hsg_wall_sconce_02_stand.gr2.z?1");
    assert_eq!(missing, ("HTTP/1.0 404 Not Found".to_owned(), Vec::new()));
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    drop((idle, plan));
    // Dropping the responder closes its listener; nothing keeps serving.
    assert!((0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        TcpStream::connect(address).is_err()
    }));
}

#[test]
fn responder_refuses_requests_outside_the_asset_folder() {
    let scratch = Scratch::new();
    let assets = scratch.0.join("indirect-assets");
    fs::create_dir_all(assets.join("sub")).unwrap();
    fs::write(assets.join("sub/nested.z"), b"nested").unwrap();
    fs::write(scratch.0.join("secret.z"), b"outside").unwrap();
    // A hard link inside the folder can alias any file this user can read.
    fs::hard_link(scratch.0.join("secret.z"), assets.join("linked.z")).unwrap();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    )
    .unwrap();
    let url = plan.assets.as_ref().unwrap().url.clone();
    let absolute = scratch.0.join("secret.z").display().to_string();
    let forward = absolute.replace('\\', "/");
    let targets = [
        "/1/../secret.z".to_owned(),
        "/1/..\\secret.z".into(),
        "/1/..%2fsecret.z".into(),
        "/1/..%5csecret.z".into(),
        "/1/%2e%2e%2fsecret.z".into(),
        "/1/%2e%2e".into(),
        "/../secret.z".into(),
        "/1/../../ClientConfig.ini".into(),
        "/1/sub/nested.z".into(),
        "/1/sub%2fnested.z".into(),
        "/1/sub\\nested.z".into(),
        "/x/sub".into(),
        "//secret.z".into(),
        "/1/".into(),
        "/1/.".into(),
        "/1/..".into(),
        "/1/NUL".into(),
        "/1/secret.z::$DATA".into(),
        format!("/1/{absolute}"),
        format!("/{forward}"),
        format!("/1/{forward}"),
        "/1/C:%5CWindows%5Cwin.ini".into(),
        "http://127.0.0.1/manifest.crc".into(),
        "/ClientConfig.ini".into(),
        "/1/linked.z".into(),
    ];
    for target in &targets {
        let refused = ("HTTP/1.0 404 Not Found".to_owned(), Vec::new());
        assert_eq!(get(&url, target), refused, "{target}");
    }
    // Only GET is served.
    let address = url.strip_prefix("http://").unwrap().trim_end_matches('/');
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .write_all(b"POST /manifest.crc HTTP/1.1\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(
        response.starts_with("HTTP/1.0 404 Not Found\r\n"),
        "{response}"
    );
    // Without the client's own manifest nothing can answer manifest.crc and the
    // client would exit with code 27, so preparation refuses.
    fs::remove_file(scratch.0.join("Assets_manifest.txt")).unwrap();
    assert!(
        LaunchPlan::build(
            &scratch.0,
            "127.0.0.1:20042",
            None,
            LaunchSettings::default(),
            &mut LocalLoginStub
        )
        .is_err()
    );
}

#[cfg(windows)]
#[test]
fn junction_asset_folder_is_refused() {
    use std::process::Command;
    let scratch = Scratch::new();
    let outside = scratch.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret.z"), b"outside").unwrap();
    // Fixed command on generated test-owned paths only; never used in launcher.
    let result = Command::new("cmd.exe")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(scratch.0.join("indirect-assets"))
        .arg(&outside)
        .output()
        .unwrap();
    assert!(result.status.success());
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    )
    .unwrap();
    let response = get(&plan.assets.as_ref().unwrap().url, "/1/secret.z");
    fs::remove_dir(scratch.0.join("indirect-assets")).unwrap();
    // The file is regular, but it resolves outside the folder.
    assert_eq!(response, ("HTTP/1.0 404 Not Found".to_owned(), Vec::new()));
}

#[test]
fn trickled_request_cannot_hold_a_slot() {
    let scratch = Scratch::new();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    )
    .unwrap();
    let address = plan.assets.as_ref().unwrap().url.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(address.trim_end_matches('/')).unwrap();
    // Waiting for the reply paces the sender: one byte per 400 ms never trips
    // a per-read timeout, and the head never ends, so only a deadline closes it.
    stream
        .set_read_timeout(Some(Duration::from_millis(400)))
        .unwrap();
    let start = Instant::now();
    let head = b"GET /manifest.crc HTTP/1.1\r\nX: ";
    let closed = head
        .iter()
        .chain(std::iter::repeat(&b'a'))
        .take_while(|_| start.elapsed() < Duration::from_secs(10))
        .any(|byte| {
            if stream.write_all(&[*byte]).is_err() {
                return true;
            }
            match stream.read(&mut [0; 64]) {
                Ok(0) => true,
                Ok(_) => panic!("a reply to an unfinished request"),
                Err(e) => !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock),
            }
        });
    assert!(closed && start.elapsed() < Duration::from_secs(7));
}

#[test]
fn responder_closes_connections_past_its_cap() {
    let scratch = Scratch::new();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    )
    .unwrap();
    let url = plan.assets.as_ref().unwrap().url.clone();
    let address = url.strip_prefix("http://").unwrap().trim_end_matches('/');
    let reply = || {
        let mut stream = TcpStream::connect(address).unwrap();
        let _ = stream.write_all(b"GET /manifest.crc HTTP/1.1\r\n\r\n");
        let mut reply = Vec::new();
        let _ = stream.read_to_end(&mut reply);
        reply
    };
    // Idle connections hold every slot (each waits up to 5 s for a request).
    let idle: Vec<_> = (0..crate::assets::CONNECTIONS)
        .map(|_| TcpStream::connect(address).unwrap())
        .collect();
    assert_eq!(reply(), b"");
    // Closed connections free their slots and service resumes.
    drop(idle);
    assert!((0..100).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        reply().starts_with(b"HTTP/1.0 200 OK\r\n")
    }));
}

#[test]
fn creator_overlay_pins_are_complete_relative_client_paths() {
    for (path, pin) in crate::local::CREATOR_OVERLAY {
        assert!(pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit()), "{path}");
        assert!(!path.starts_with('/') && !path.contains("..") && !path.contains(':'), "{path}");
    }
    let tables = ["CharacterCreateCustomizationSkinTone.txt", "CharacterCreateCustomizationFaceType.txt"];
    for table in tables {
        assert!(crate::local::CREATOR_OVERLAY.iter().any(|(path, _)| path.ends_with(table)), "{table}");
    }
}

/// L070: a d3dx9_31.dll in the client folder satisfies the DirectX check (the system folders are
/// this PC's own and are not assumed either way).
#[test]
fn a_directx_dll_beside_the_client_satisfies_the_check() {
    let dir = std::env::temp_dir().join(format!("osfr-directx-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("d3dx9_31.dll"), b"MZ").unwrap();
    assert!(!directx_missing(&dir));
    let _ = fs::remove_dir_all(dir);
}

/// L071: the portrait upload goes to the realm's gateway; a config without the line is unchanged.
#[test]
fn the_portrait_upload_points_at_the_realms_gateway() {
    let build = |scratch: &Scratch| {
        LaunchPlan::build(
            &scratch.0,
            "127.0.0.1:20042",
            None,
            LaunchSettings::default(),
            &mut LocalLoginStub,
        )
        .unwrap()
    };
    let gateway = "127.0.0.1:20041".parse().unwrap();
    for with_line in [false, true] {
        let scratch = Scratch::new();
        if with_line {
            let config = scratch.0.join("ClientConfig.ini");
            let mut text = fs::read_to_string(&config).unwrap();
            text.push_str(
                "[Portrait]\nUploadUrl=http://www.freerealms.com/image/imageUpload.action\n",
            );
            fs::write(&config, text).unwrap();
        }
        let plan = build(&scratch).with_portrait_upload(gateway).unwrap();
        plan.apply().unwrap();
        let baseline = fs::read_to_string(scratch.0.join("Baseline.ini")).unwrap();
        assert_eq!(
            baseline.contains("UploadUrl=http://127.0.0.1:20041/image\n"),
            with_line,
            "{baseline}"
        );
    }
}

#[test]
fn a_client_without_options_or_batch_still_prepares() {
    // The community host's client ships without UserOptions.ini and FreeRealms.bat (2026-10-31).
    let scratch = Scratch::new();
    fs::remove_file(scratch.0.join("UserOptions.ini")).unwrap();
    fs::remove_file(scratch.0.join("FreeRealms.bat")).unwrap();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings {
            width: 1280,
            height: 720,
        },
        &mut LocalLoginStub,
    )
    .unwrap();
    assert!(plan.arguments.contains(&"inifile=Baseline.ini".to_owned()));
    assert!(plan.arguments.contains(&"Country=US".to_owned()));
    plan.apply().unwrap();
    let options = fs::read_to_string(scratch.0.join("UserOptions.ini")).unwrap();
    assert!(options.contains("WindowedWidth=1280\nWindowedHeight=720"));
    assert!(options.contains("Mode=Windowed\nMaximized=0"));
}

#[test]
fn a_community_client_streams_its_world_from_the_community_asset_server() {
    // The community host's client: no Assets_manifest.txt and no world packs (2026-10-31).
    let scratch = Scratch::new();
    fs::remove_file(scratch.0.join("Assets_manifest.txt")).unwrap();
    fs::write(
        scratch.0.join("ClientConfig.ini"),
        "Server=old:20042\nIndirectServerAddress=file://./manifest\nAddress=lvsadp-old\n",
    )
    .unwrap();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings {
            width: 1280,
            height: 720,
        },
        &mut LocalLoginStub,
    )
    .unwrap();
    assert!(plan.assets.is_none(), "no responder for a client that reads assets locally");
    plan.apply().unwrap();
    let baseline = fs::read_to_string(scratch.0.join("Baseline.ini")).unwrap();
    assert!(baseline.contains(
        "IndirectServerAddress=http://storage.googleapis.com/freerealmsexpanded-assets/assets/v1"
    ));
    assert!(baseline.contains("Server=127.0.0.1:20042"));
}

/// A81 (2026-12-02): the community host answered 522, and a client streaming straight from it
/// quit at start (exit 27, "Failed to receive the manifest crc file"). A community client with its
/// own manifest goes through the Responder even without the fill pack, and the
/// Responder answers `manifest.crc` itself, so the game starts while the host is down.
#[test]
fn a_community_client_with_a_manifest_starts_without_the_community_host() {
    let scratch = Scratch::new();
    fs::write(
        scratch.0.join("ClientConfig.ini"),
        "Server=old:20042\nIndirectServerAddress=file://./manifest\nAddress=lvsadp-old\n",
    )
    .unwrap();
    let plan = LaunchPlan::build(
        &scratch.0,
        "127.0.0.1:20042",
        None,
        LaunchSettings {
            width: 1280,
            height: 720,
        },
        &mut LocalLoginStub,
    )
    .unwrap();
    assert!(plan.assets.is_some(), "the Responder answers this client");
    plan.apply().unwrap();
    let baseline = fs::read_to_string(scratch.0.join("Baseline.ini")).unwrap();
    let url = baseline
        .lines()
        .find_map(|line| line.strip_prefix("IndirectServerAddress="))
        .unwrap()
        .to_owned();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    // zlib.crc32(b"123456789") is 0xCBF43926 = 3421780262; no request leaves this PC.
    assert_eq!(
        get(&url, "/manifest.crc"),
        ("HTTP/1.0 200 OK".to_owned(), b"3421780262,9\r\n".to_vec())
    );
}

/// 0.3.13 (owner 2026-11-12: Brawler kept the Adventurer outfit; Blackspore never finished
/// loading): a community client with its own manifest goes through the asset responder,
/// which fetches every asset the client holds no copy of from the CDN. The launcher's URL rules
/// refuse plain http to anything but loopback, so the passthrough must be the https form; the
/// client's own http form made every such asset a 404.
#[test]
fn the_asset_passthrough_uses_a_url_the_launcher_accepts() {
    // The client's own requests, as its log shows them.
    for request in [
        "/931/FabledRealms_20_-28.gcnk?2896401846",
        "/855/brawler_m_feet_combatbootspiked_brawler_plaincombatboot-L1_tint.dds.z?3516268001",
    ] {
        assert!(
            crate::assets::upstream_url(crate::full_assets::ASSETS, request).is_some(),
            "{request} reaches the CDN"
        );
        assert!(
            crate::assets::upstream_url(crate::COMMUNITY_ASSETS_URL, request).is_none(),
            "the client's http form is refused, so it cannot be the passthrough"
        );
    }
    assert!(crate::assets::upstream_url(crate::full_assets::ASSETS, "/x/../a.dds.z?1").is_none());
}

/// A real client folder prepares as a dry run (nothing is written): `OSFR_CLIENT=<folder>`.
#[test]
#[ignore = "needs OSFR_CLIENT"]
fn a_real_client_folder_prepares() {
    let client = PathBuf::from(std::env::var_os("OSFR_CLIENT").expect("OSFR_CLIENT"));
    let plan = LaunchPlan::build(
        &client,
        "127.0.0.1:20042",
        None,
        LaunchSettings::default(),
        &mut LocalLoginStub,
    )
    .unwrap();
    assert!(plan.changed_files().any(|f| f == "Baseline.ini"));
}
