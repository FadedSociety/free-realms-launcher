//! Native access to the gateway we started. Blocking calls; run on the panel worker.
//! HTTP/1.1 JSON or map PNG, with a length and connection close, as sent by admin_http.rs.

use super::{LOCAL_HANDLE, LOCAL_PROFILE, auth, parse_server_identity};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const INVALID: &str = "Invalid reply from the local realm's admin service.";
const TIMEOUT: &str = "Admin request timed out. Check the realm and audit log before retrying.";
const MAX_REPLY: usize = 8 * 1024 * 1024;

pub(super) struct Session {
    addr: SocketAddr,
    token: Zeroizing<String>,
    csrf: Zeroizing<String>,
    pub(super) me: Value,
}

impl Session {
    pub(super) fn login(addr: SocketAddr) -> Result<Self, String> {
        if addr.ip() != Ipv4Addr::LOCALHOST || addr.port() == 0 {
            return Err("Administration requires this launcher's local realm.".into());
        }
        let account = json!({"account": LOCAL_HANDLE});
        let challenge = request(addr, None, "/login/challenge", Some(&account))?;
        let decode = |field: &str| {
            challenge[field]
                .as_str()
                .filter(|s| s.len() == 64)
                .and_then(parse_server_identity)
                .ok_or(INVALID)
        };
        let (public, signature) =
            auth::admin_proof(LOCAL_PROFILE, &decode("server_id")?, &decode("nonce")?)
                .map_err(|e| e.to_string())?;
        let proof = json!({
            "account": LOCAL_HANDLE, "nonce": challenge["nonce"],
            "public_key": public, "signature": signature,
        });
        let mut login = request(addr, None, "/login", Some(&proof))?;
        let mut session = Self {
            addr,
            token: secret(&mut login, "token", 64)?,
            csrf: secret(&mut login, "csrf", 32)?,
            me: Value::Null,
        };
        session.refresh()?;
        Ok(session)
    }

    pub(super) fn refresh(&mut self) -> Result<(), String> {
        let mut me = self.get("/me")?;
        if secret(&mut me, "csrf", 32)? != self.csrf
            || me["name"] != LOCAL_HANDLE
            || me["account"].as_u64().is_none()
            || (!self.me.is_null() && me["account"] != self.me["account"])
            || !me["permissions"].is_array()
        {
            return Err(INVALID.into());
        }
        self.me = me;
        Ok(())
    }

    pub(super) fn get(&self, path: &str) -> Result<Value, String> {
        request(self.addr, Some(self), path, None)
    }

    pub(super) fn map_image(&self, name: &str) -> Result<Vec<u8>, String> {
        if name.is_empty() || name.len() > 128
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            return Err("Invalid zone name.".into());
        }
        let bytes = exchange(self.addr, Some(self), &format!("/admin/map-image/{name}"), None)?;
        let png = payload(&bytes)?;
        if !png.starts_with(b"\x89PNG\r\n\x1a\n") { return Err(INVALID.into()); }
        Ok(png.to_vec())
    }

    pub(super) fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        request(self.addr, Some(self), path, Some(body))
    }
}

fn secret(reply: &mut Value, field: &str, size: usize) -> Result<Zeroizing<String>, String> {
    let Some(Value::String(text)) = reply.as_object_mut().and_then(|o| o.remove(field)) else {
        return Err(INVALID.into());
    };
    let text = Zeroizing::new(text);
    if text.len() != size || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(INVALID.into());
    }
    Ok(text)
}

fn network(error: std::io::Error) -> String {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => TIMEOUT.into(),
        _ => format!("Could not reach the local realm's admin service: {error}"),
    }
}

fn request(
    addr: SocketAddr,
    session: Option<&Session>,
    path: &str,
    body: Option<&Value>,
) -> Result<Value, String> {
    response(&exchange(addr, session, &format!("/admin/api{path}"), body)?)
}

fn exchange(
    addr: SocketAddr,
    session: Option<&Session>,
    path: &str,
    body: Option<&Value>,
) -> Result<Zeroizing<Vec<u8>>, String> {
    if !path.starts_with('/') || path.len() > 4096 || !path.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Invalid admin request path.".into());
    }
    let method = if body.is_some() { "POST" } else { "GET" };
    let body = body.map(Value::to_string).unwrap_or_default();
    if body.len() > 64 * 1024 {
        return Err("This admin request is too large.".into());
    }
    let mut wire = Zeroizing::new(Vec::with_capacity(path.len() + body.len() + 512));
    write!(
        wire,
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    )
    .map_err(network)?;
    if let Some(session) = session {
        write!(wire, "Authorization: Bearer {}\r\n", session.token.as_str()).map_err(network)?;
        if method == "POST" {
            write!(wire, "X-CSRF-Token: {}\r\n", session.csrf.as_str()).map_err(network)?;
        }
    }
    wire.extend_from_slice(b"\r\n");
    wire.extend_from_slice(body.as_bytes());

    // The gateway allows world edits 30 s. Never retry a proof or an edit: a timeout
    // does not mean that the world failed to apply it. No proxies, DNS or redirects.
    let deadline = Instant::now() + Duration::from_secs(if session.is_some() { 35 } else { 5 });
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or(TIMEOUT)
    };
    let mut socket = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(network)?;
    let mut outgoing = wire.as_slice();
    while !outgoing.is_empty() {
        socket.set_write_timeout(Some(left()?)).map_err(network)?;
        let n = socket.write(outgoing).map_err(network)?;
        if n == 0 {
            return Err("The local realm closed the admin connection.".into());
        }
        outgoing = &outgoing[n..];
    }
    let mut reply = Zeroizing::new(Vec::new());
    let mut chunk = Zeroizing::new([0u8; 8192]);
    loop {
        socket.set_read_timeout(Some(left()?)).map_err(network)?;
        let n = socket.read(&mut chunk[..]).map_err(network)?;
        if n == 0 {
            break;
        }
        if reply.len() + n > MAX_REPLY {
            return Err("The realm's admin response was too large.".into());
        }
        reply.extend_from_slice(&chunk[..n]);
    }
    left()?;
    Ok(reply)
}

fn response(bytes: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(payload(bytes)?).map_err(|_| INVALID.into())
}

fn payload(bytes: &[u8]) -> Result<&[u8], String> {
    let end = bytes
        .windows(4)
        .take(8193)
        .position(|s| s == b"\r\n\r\n")
        .ok_or(INVALID)?;
    let body = &bytes[end + 4..];
    let mut lines = std::str::from_utf8(&bytes[..end])
        .map_err(|_| INVALID)?
        .split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.strip_prefix("HTTP/1.1 "))
        .and_then(|s| s.split_once(' '))
        .and_then(|(code, _)| code.parse::<u16>().ok())
        .ok_or(INVALID)?;
    if (300..400).contains(&status) {
        return Err("The admin service tried to redirect the request. Redirects are disabled.".into());
    }
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(INVALID)?;
        if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(INVALID.into());
        }
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(INVALID.into());
            }
            length = Some(value.trim().parse::<usize>().map_err(|_| INVALID)?);
        }
    }
    if length != Some(body.len()) {
        return Err(INVALID.into());
    }
    if status != 200 {
        let data: Value = serde_json::from_slice(body).map_err(|_| INVALID)?;
        let reason = data["error"]
            .as_str()
            .filter(|s| s.len() <= 512 && !s.chars().any(char::is_control))
            .unwrap_or("Request refused by the local realm.");
        return Err(format!("Admin {status}: {reason}"));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{BufRead, BufReader},
        path::PathBuf,
        process::{Child, Command, Stdio},
    };

    #[test]
    fn refuses_remote_hosts_and_a_game_challenge_before_key_access() {
        for addr in ["192.0.2.1:1234", "0.0.0.0:1234", "127.0.0.1:0"] {
            assert!(Session::login(addr.parse().unwrap()).is_err());
        }
        assert!(matches!(
            auth::admin_proof("not-a-real-profile", &[0; 32], &[1; 32]),
            Err(auth::AuthError::WrongServerIdentity)
        ));
    }

    #[test]
    fn no_redirects_truncated_bodies_or_html_success() {
        let redirect = b"HTTP/1.1 307 Redirect\r\nLocation: http://example.com/\r\n\r\n";
        assert!(response(redirect).unwrap_err().contains("redirect"));
        assert!(response(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n{}").is_err());
        assert!(response(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\n<html>").is_err());
        let refused = b"HTTP/1.1 403 Forbidden\r\nContent-Length: 18\r\n\r\n{\"error\":\"denied\"}";
        assert_eq!(response(refused).unwrap_err(), "Admin 403: denied");
    }

    struct Gateway(Child);
    impl Drop for Gateway {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// OSFR_ADMIN_TEST_SERVER points to a packaged server/ (bin/ and content/).
    /// APPDATA must be a nonexistent, absolute osfr-admin-test directory. The only
    /// processes started are our account tool and gateway, never login or a client.
    #[test]
    #[ignore = "requires a packaged gateway and isolated APPDATA"]
    fn disposable_admin_realm() {
        use osfr_launcher::local;
        let server = PathBuf::from(std::env::var_os("OSFR_ADMIN_TEST_SERVER").unwrap());
        let scratch = PathBuf::from(std::env::var_os("APPDATA").unwrap());
        assert!(server.is_absolute() && scratch.is_absolute() && scratch.ends_with("osfr-admin-test"));
        fs::create_dir(&scratch).expect("APPDATA must not exist");
        let mut settings = local::LocalSettings::packaged(&scratch);
        settings.bin_dir = server.join("bin");
        settings.content = server.join("content");
        let profile =
            auth::Profile::new(LOCAL_PROFILE, "Test", "127.0.0.1:20043", [1; 32], LOCAL_HANDLE)
                .unwrap();
        auth::save_profile(&profile).unwrap();
        let id = local::enroll(&settings, &auth::print_public_key(LOCAL_PROFILE).unwrap()).unwrap();
        local::make_admin(&settings, id).unwrap();
        let handoff = scratch.join("handoff.key");
        let mut key = [0; 16];
        getrandom::getrandom(&mut key).unwrap();
        fs::write(&handoff, key).unwrap();
        let mut child = Gateway(
            Command::new(settings.bin_dir.join("osfr-gateway.exe"))
                .args(["127.0.0.1:0", "--admin-port", "0", "--seconds", "20"])
                .arg("--state")
                .arg(&settings.save)
                .arg("--account-store")
                .arg(settings.account_store())
                .arg("--content")
                .arg(&settings.content)
                .arg("--handoff-key-file")
                .arg(handoff)
                .arg("--security-log")
                .arg(scratch.join("security.jsonl"))
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let log = BufReader::new(child.0.stdout.take().unwrap());
        let mut lines = log.lines();
        let addr = lines
            .by_ref()
            .find_map(|line| {
                let event: Value = serde_json::from_str(&line.ok()?).ok()?;
                (event["event"] == "admin_listening").then_some(())?;
                event["address"].as_str()?.parse().ok()
            })
            .expect("the disposable gateway must announce its own admin listener");
        let mut session = Session::login(addr).unwrap();
        assert_eq!(session.me["account"], id);
        assert_eq!(session.me["role"], "admin");
        assert!(session.me.get("csrf").is_none());
        assert_eq!(session.get("/status").unwrap()["online"], 0);
        let announcement = json!({"to":"all","text":"Test announcement"});
        let mut wrong = Zeroizing::new("invalid".to_owned());
        std::mem::swap(&mut wrong, &mut session.csrf);
        assert!(session.post("/announce", &announcement).unwrap_err().contains("403"));
        std::mem::swap(&mut wrong, &mut session.csrf);
        assert_eq!(session.post("/announce", &announcement).unwrap()["delivered"], 0);
        let audit = session.get("/audit?action=announce").unwrap();
        assert_eq!(audit["total"], 1);
        assert_eq!(audit["rows"][0]["staff"]["account_id"], id);
        assert_eq!(session.post("/logout", &json!({})).unwrap()["ok"], true);
        assert!(session.get("/status").unwrap_err().contains("401"));
        // Exercise the panel's real background login and roster decoder as well as the wire client.
        let mut panel = super::super::admin::Panel::default();
        let ctx = eframe::egui::Context::default();
        super::super::theme::set_fonts(&ctx, None);
        panel.connect(addr);
        let until = Instant::now() + Duration::from_secs(5);
        while !panel.ready() && Instant::now() < until {
            let _ = ctx.run(Default::default(), |ctx| {
                eframe::egui::CentralPanel::default().show(ctx, |ui| panel.show(ui, Some(addr)));
            });
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(panel.ready(), "the realm overview did not load");
        drop(child);
        fs::remove_dir_all(scratch).unwrap();
    }
}
