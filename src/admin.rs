//! Local realm tools. Only a click on Connect starts a staff session. One worker owns the
//! session during a request; switching realms drops its reply, never forwards or repeats it.
use super::{admin_api::Session, take_reply, theme};
use eframe::egui::{self, Color32, RichText, Ui};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fmt::Write as _,
    net::SocketAddr,
    sync::mpsc,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const GOLD: Color32 = Color32::from_rgb(255, 216, 111);
const PAPER: Color32 = Color32::from_rgb(255, 250, 230);
const SEA: Color32 = Color32::from_rgb(9, 52, 61);
const MINT: Color32 = Color32::from_rgb(148, 241, 191);
const SOFT: Color32 = Color32::from_rgb(186, 220, 222);
const CORAL: Color32 = Color32::from_rgb(255, 167, 146);

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
enum Page {
    #[default]
    Players,
    Items,
    Spawn,
    Announce,
    History,
}

#[derive(Deserialize)]
struct Player {
    character_id: u64,
    name: String,
    account: u64,
    role: String,
    online: bool,
    banned: bool,
    muted: bool,
}

impl Player {
    fn label(&self) -> String {
        format!("{}  #{}", self.name, self.character_id)
    }

    fn can_moderate(&self, me: &Value) -> bool {
        me["account"].as_u64().is_some_and(|id| id != self.account)
            && match self.role.as_str() {
                "moderator" => me["role"] == "admin",
                "player" | "builder" | "tester" => me["role"] == "admin" || me["role"] == "moderator",
                _ => false,
            }
    }
}

#[derive(Deserialize)]
struct Item {
    item_id: i32,
    name: String,
}

#[derive(Deserialize)]
struct Spawn {
    key: String,
    name: String,
}

#[derive(Deserialize)]
struct Rows<T> {
    rows: Vec<T>,
    total: usize,
    page_size: usize,
}

#[derive(Default)]
struct Search {
    input: String,
    applied: String,
    offset: usize,
}

impl Search {
    fn path(&self, endpoint: &str, key: &str) -> String {
        let mut path = format!("/{endpoint}?page={}&{key}=", self.offset + 1);
        for b in self.applied.bytes() {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                path.push(char::from(b));
            } else {
                let _ = write!(path, "%{b:02X}");
            }
        }
        path
    }

    fn has_more<T>(&self, data: Option<&Rows<T>>) -> bool {
        data.is_some_and(|r| (self.offset + 1).saturating_mul(r.page_size) < r.total)
    }

    fn bar(&mut self, ui: &mut Ui, hint: &str, next: bool) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            let response = ui.add(egui::TextEdit::singleline(&mut self.input)
                .desired_width((ui.available_width() - 260.0).clamp(120.0, 400.0))
                .char_limit(64).hint_text(hint));
            if ui.button("Search").clicked()
                || response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
            {
                self.applied = self.input.trim().to_owned();
                self.offset = 0;
                changed = true;
            }
            if ui.add_enabled(self.offset > 0, egui::Button::new("Back")).clicked() {
                self.offset = self.offset.saturating_sub(1);
                changed = true;
            }
            ui.label(format!("Page {}", self.offset + 1));
            if ui.add_enabled(next, egui::Button::new("Next")).clicked() {
                self.offset += 1;
                changed = true;
            }
        });
        changed
    }
}

const WARNING_SCOPE: &str = "Warnings go to any online character on this account, even if the \
    selected character is offline. If nobody is online, the warning is only recorded.";

fn warning_delivery(row: &Value) -> Option<&'static str> {
    row["after"]["delivered"].as_bool().map(|delivered| {
        if delivered {
            "Warning delivered to an online character on this account."
        } else {
            "Warning recorded only. No active session on this account received it."
        }
    })
}

struct Write {
    path: String,
    body: Value,
    title: String,
    detail: String,
}

impl Write {
    fn send(self, session: &Session) -> Result<String, String> {
        let response = session.post(&self.path, &self.body)?;
        match self.path.as_str() {
            "/spawns" => response["message"].as_str().map(str::to_owned)
                .ok_or_else(|| "The realm did not confirm the scenery change.".into()),
            "/announce" => response["delivered"].as_u64()
                .map(|n| format!("Announcement sent to {n} online players."))
                .ok_or_else(|| "The realm did not confirm delivery.".into()),
            _ if self.body["op"] == "warn" => warning_delivery(&response["row"])
                .map(|delivery| format!("{}: {delivery}", self.title))
                .ok_or_else(|| "The realm did not confirm the warning.".into()),
            _ if response["undo"].is_string() || response["op"].is_string() => Ok(format!("{}: done.", self.title)),
            _ => Err("The realm did not confirm this change.".into()),
        }
    }
}

enum Reply {
    Players(Rows<Player>),
    Items(Vec<Item>),
    Spawns(Vec<Spawn>),
    History(Rows<Value>),
    Changed(String),
}

type Answer = (Option<Session>, Result<Reply, String>);

#[derive(Default)]
pub(super) struct Panel {
    addr: Option<SocketAddr>,
    session: Option<Session>,
    pending: Option<mpsc::Receiver<Answer>>,
    confirm: Option<Write>,
    notice: String,
    error: String,
    page: Page,
    roster: Search,
    players: Option<Rows<Player>>,
    target: Option<u64>,
    action: &'static str,
    reason: String,
    minutes: u32,
    indefinite: bool,
    catalog: Search,
    items: Vec<Item>,
    count: u32,
    announcement: String,
    spawns: Vec<Spawn>,
    audit: Search,
    history: Option<Rows<Value>>,
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|_| "Unexpected data from the realm. Check for a server update.".into())
}

// Different event costumes can share a name. Keep the opaque key for the command,
// and number just those variants in a stable order for the list and review step.
fn spawn_menu(value: Value) -> Result<Reply, String> {
    let mut options: Vec<Spawn> = decode(value)?;
    options.sort_unstable_by(|a, b| a.name.cmp(&b.name).then_with(|| a.key.cmp(&b.key)));
    for group in options.chunk_by_mut(|a, b| a.name == b.name) {
        if group.len() > 1 {
            for (i, actor) in group.iter_mut().enumerate() {
                let _ = write!(actor.name, " ({})", i + 1);
            }
        }
    }
    Ok(Reply::Spawns(options))
}

fn allowed(me: &Value, permission: &str) -> bool {
    me["permissions"].as_array().is_some_and(|list| list.iter().any(|p| p == permission))
}

fn roster(session: &Session, path: &str) -> Result<Reply, String> {
    decode(session.get(path)?).map(Reply::Players)
}

impl Panel {
    #[cfg(test)]
    pub(super) fn ready(&self) -> bool {
        self.session.is_some() && self.players.is_some() && self.pending.is_none()
    }

    pub(super) fn connect(&mut self, addr: SocketAddr) {
        if self.pending.is_some() || self.session.is_some() || !addr.ip().is_loopback() {
            return;
        }
        *self = Self { addr: Some(addr), minutes: 30, count: 1, ..Self::default() };
        self.start(move || match Session::login(addr) {
            Ok(session) => {
                let result = roster(&session, "/players?page=1");
                (Some(session), result)
            }
            Err(error) => (None, Err(error)),
        });
    }

    fn start(&mut self, work: impl FnOnce() -> Answer + Send + 'static) {
        self.error.clear();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(work());
        });
    }

    fn request(&mut self, work: impl FnOnce(&Session) -> Result<Reply, String> + Send + 'static) {
        if let Some(session) = self.session.take() {
            self.start(move || {
                let reply = work(&session);
                (Some(session), reply)
            });
        }
    }

    fn load(&mut self, page: Page) {
        self.page = page;
        self.error.clear();
        match page {
            Page::Players => {
                self.players = None;
                self.reset_action();
                let path = self.roster.path("players", "q");
                self.request(move |s| roster(s, &path));
            }
            Page::Items => {
                self.items.clear();
                let path = self.catalog.path("items", "q");
                self.request(move |s| decode(s.get(&path)?).map(Reply::Items));
            }
            Page::Spawn => {
                self.spawns.clear();
                self.request(|s| {
                    let list = s.get("/spawns").map_err(|e| format!("Spawn unavailable. Check that your server supports scenery. {e}"))?;
                    spawn_menu(list)
                });
            }
            Page::Announce => {}
            Page::History => {
                self.history = None;
                let path = self.audit.path("audit", "player");
                self.request(move |s| decode(s.get(&path)?).map(Reply::History));
            }
        }
    }

    fn poll(&mut self) {
        if self.pending.is_none() {
            return;
        }
        let Some((session, answer)) = take_reply(&mut self.pending) else {
            if self.pending.is_none() {
                self.error = "Lost contact with staff tools. Check History before trying again.".into();
            }
            return;
        };
        self.session = session;
        match answer {
            Ok(Reply::Players(list)) => {
                let selected = self.target.filter(|id| list.rows.iter().any(|r| r.character_id == *id));
                self.select(selected.or_else(|| list.rows.first().map(|p| p.character_id)));
                self.players = Some(list);
            }
            Ok(Reply::Items(items)) => self.items = items,
            Ok(Reply::Spawns(spawns)) => self.spawns = spawns,
            Ok(Reply::History(history)) => self.history = Some(history),
            Ok(Reply::Changed(message)) => {
                self.notice = message;
                match self.page {
                    Page::Players => self.load(Page::Players),
                    Page::History => self.load(Page::History),
                    Page::Announce => self.announcement.clear(),
                    Page::Items => self.count = 1,
                    Page::Spawn => {}
                }
            }
            Err(message) => self.error = message,
        }
    }

    fn reset_action(&mut self) {
        self.action = "";
        self.reason.clear();
        self.indefinite = false;
        self.minutes = 30;
    }

    fn select(&mut self, id: Option<u64>) {
        if self.target != id {
            self.reset_action();
            self.count = 1;
            self.target = id;
        }
    }

    fn player(&self) -> Option<&Player> {
        let target = self.target?;
        self.players.as_ref()?.rows.iter().find(|p| p.character_id == target)
    }

    pub(super) fn show(&mut self, ui: &mut Ui, addr: Option<SocketAddr>) {
        if self.addr != addr {
            *self = Self { addr, ..Self::default() };
        }
        self.poll();
        ui.scope(|ui| {
            style(ui);
            ui.horizontal_wrapped(|ui| {
                heading(ui, "Realm staff", 27.0);
                if let Some(session) = &self.session {
                    let me = &session.me;
                    ui.colored_label(MINT, format!("{}  ·  {}", text(&me["name"]), text(&me["role"])));
                    if self.confirm.is_none() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Sign out").clicked() {
                                if let Some(session) = self.session.take() {
                                    thread::spawn(move || { let _ = session.post("/logout", &json!({})); });
                                }
                                *self = Self { addr, ..Self::default() };
                            }
                        });
                    }
                }
            });
            ui.separator();
            if self.pending.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Waiting for your local realm...");
                });
                ui.ctx().request_repaint_after(Duration::from_millis(40));
                return;
            }
            if self.confirm.is_some() {
                scroll(ui, "staff-confirm", |ui| self.review(ui));
                return;
            }
            if self.session.is_none() {
                scroll(ui, "staff-entry", |ui| self.entry(ui, addr));
                return;
            }
            let mut page = self.page;
            let mut refresh = false;
            ui.horizontal_wrapped(|ui| {
                for (tab, label) in [(Page::Players, "Players"), (Page::Items, "Grant items"),
                    (Page::Spawn, "Spawn"), (Page::Announce, "Announce"), (Page::History, "History")]
                {
                    if tab_button(ui, tab == page, label) { page = tab; }
                }
                if page != Page::Announce && ui.button("Refresh").clicked() { refresh = true; }
            });
            let Some(session) = &self.session else { return };
            let me = &session.me;
            let denied = match page {
                Page::Items if !allowed(me, "inventory") => Some("Only admins can grant items."),
                Page::Spawn if me["role"] != "admin" || !allowed(me, "powers") => Some("Only local admins can place scenery."),
                Page::Announce if !allowed(me, "announce") => Some("Only admins can send announcements."),
                Page::Items if self.player().is_none() => Some("Choose a character in Players before opening the catalog."),
                _ => None,
            };
            if page != self.page || refresh {
                self.notice.clear();
                self.error.clear();
                self.page = page;
                if denied.is_none() {
                    self.load(page);
                    return;
                }
            }
            if let Some(message) = denied {
                ui.colored_label(SOFT, message);
                return;
            }
            if !self.notice.is_empty() { ui.colored_label(MINT, &self.notice); }
            if !self.error.is_empty() { ui.colored_label(CORAL, &self.error); }
            match self.page {
                Page::Players => self.players_ui(ui),
                Page::Items => self.items_ui(ui),
                Page::Spawn => self.spawn_ui(ui),
                Page::Announce => self.announce_ui(ui),
                Page::History => self.history_ui(ui),
            }
        });
    }

    fn entry(&mut self, ui: &mut Ui, addr: Option<SocketAddr>) {
        ui.add_space(12.0);
        if let Some(addr) = addr.filter(|a| a.ip().is_loopback()) {
            heading(ui, "Your local realm is running", 23.0);
            ui.label("Connect with your local profile to manage players, grant items and review staff activity.");
            ui.colored_label(SOFT, "Access requires an admin or moderator account on this realm.");
            ui.add_space(7.0);
            if primary(ui, "Connect", true) { self.connect(addr); }
            if !self.error.is_empty() { ui.colored_label(CORAL, &self.error); }
        } else {
            heading(ui, "Start your local realm", 23.0);
            ui.label("Staff tools are available when you host the game on this PC.");
            ui.add_space(8.0);
            for (n, step) in [("1", "Install the client, then select Local realm on Play."),
                ("2", "Click PLAY NOW! and leave the game running."),
                ("3", "Return to Admin and connect with your local profile.")]
            {
                ui.horizontal(|ui| {
                    heading(ui, n, 19.0);
                    ui.label(step);
                });
            }
            ui.colored_label(SOFT, "Already hosting? Check for a server update and restart your local realm.");
            ui.add_space(14.0);
            ui.separator();
            heading(ui, "What can I do here?", 20.0);
            ui.label("Players   ·   Look up characters, warn, mute, kick or ban. Check History to review staff actions.");
            ui.label("Grant items   ·   Select a character, search by name or item ID, then choose how many to give.");
            ui.label("Spawn   ·   Place a temporary guest from the event cast at your feet in the open world.");
            ui.label("Announce   ·   Send a message to everyone online.");
            ui.colored_label(SOFT, "Your realm role determines which actions are available.");
        }
    }

    fn players_ui(&mut self, ui: &mut Ui) {
        let next = self.roster.has_more(self.players.as_ref());
        if self.roster.bar(ui, "Character name, character ID or account ID", next) {
            self.select(None);
            self.notice.clear();
            self.load(Page::Players);
            return;
        }
        let Some(list) = &self.players else { return };
        if list.rows.is_empty() {
            ui.colored_label(SOFT, if self.roster.applied.is_empty() {
                "No characters yet. Create a character in the game, then click Refresh."
            } else {
                "No matches. Try a shorter name or clear the search."
            });
            return;
        }
        ui.add_space(2.0);
        ui.columns(2, |columns| {
            let left = &mut columns[0];
            let mut target = self.target;
            if let Some(list) = &self.players {
                heading(left, &format!("Roster  ·  {}", list.total), 20.0);
                scroll(left, "staff-roster", |ui| {
                    for row in &list.rows {
                        let selected = target == Some(row.character_id);
                        let (status, color) = if row.banned {
                            ("Banned", CORAL)
                        } else if row.online {
                            ("Online", MINT)
                        } else {
                            ("Offline", SOFT)
                        };
                        let mut job = egui::text::LayoutJob::default();
                        job.append(
                            &format!("{status}    "),
                            0.0,
                            egui::TextFormat::simple(theme::display(15.0), color),
                        );
                        job.append(
                            &row.label(),
                            0.0,
                            egui::TextFormat::simple(egui::FontId::proportional(15.0), PAPER),
                        );
                        let mut button = egui::Button::new(egui::WidgetText::from(job)).truncate()
                            .min_size(egui::vec2(ui.available_width(), 34.0));
                        if selected {
                            button = button.fill(Color32::from_rgb(20, 97, 100))
                                .stroke(egui::Stroke::new(1.5_f32, GOLD));
                        }
                        if ui.add(button).clicked() { target = Some(row.character_id); }
                    }
                });
            }
            self.select(target);
            scroll(&mut columns[1], "staff-player", |ui| {
                egui::Frame::new().fill(SEA).corner_radius(10).inner_margin(12).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    self.profile_ui(ui);
                });
            });
        });
    }

    fn profile_ui(&mut self, ui: &mut Ui) {
        let (Some(session), Some(list)) = (&self.session, &self.players) else { return };
        let Some(p) = list.rows.iter().find(|p| Some(p.character_id) == self.target) else { return };
        let me = &session.me;
        heading(ui, &p.name, 21.0);
        ui.colored_label(SOFT, format!("Character #{}   ·   Account #{}   ·   {}", p.character_id, p.account, p.role));
        ui.horizontal_wrapped(|ui| {
            if p.online { ui.colored_label(MINT, "Online"); } else { ui.colored_label(SOFT, "Offline"); }
            if p.muted { ui.colored_label(CORAL, "Muted"); }
            if p.banned { ui.colored_label(CORAL, "Banned"); }
        });
        ui.separator();
        if !p.can_moderate(me) {
            ui.label(if me["account"] == p.account {
                "You cannot moderate your own account."
            } else {
                "You can only moderate accounts below your staff rank."
            });
            return;
        }
        heading(ui, "Moderation", 18.0);
        ui.horizontal_wrapped(|ui| {
            for (op, label, valid) in [
                ("warn", "Warn", true), ("kick", "Kick", p.online),
                ("mute", "Mute", true), ("unmute", "Unmute", p.muted),
                ("ban", "Ban", true), ("unban", "Unban", p.banned),
            ] {
                let button = egui::Button::new(label).selected(self.action == op);
                if ui.add_enabled(valid && allowed(me, op), button).clicked() {
                    self.action = op;
                    self.indefinite = false;
                }
            }
        });
        if self.action.is_empty() {
            ui.colored_label(SOFT, "Choose an action to review it before applying.");
            return;
        }
        let timed = matches!(self.action, "mute" | "ban");
        if timed {
            ui.horizontal_wrapped(|ui| {
                ui.label("Minutes");
                ui.add_enabled(!self.indefinite, egui::DragValue::new(&mut self.minutes).range(1..=u32::MAX));
                ui.checkbox(&mut self.indefinite, "Until lifted");
            });
        }
        let warn = self.action == "warn";
        ui.add(egui::TextEdit::singleline(&mut self.reason)
            .hint_text(if warn { "Warning shown to player" } else { "Reason (optional)" })
            .char_limit(500).desired_width(f32::INFINITY));
        if warn {
            ui.colored_label(SOFT, WARNING_SCOPE);
        }
        let reason = self.reason.trim();
        let valid = (!warn || !reason.is_empty()) && !reason.chars().any(char::is_control);
        if primary(ui, &format!("Review {}", self.action), valid) {
            let mut body = json!({ "op": self.action });
            let mut detail = format!("Account #{}", p.account);
            if timed {
                if self.indefinite {
                    detail.push_str(" · Until lifted");
                } else {
                    body["minutes"] = json!(self.minutes);
                    let _ = write!(detail, " · {} minutes", self.minutes);
                }
            }
            if !reason.is_empty() {
                body["reason"] = json!(reason);
                let _ = write!(detail, "\n{reason}");
            }
            self.confirm = Some(Write {
                path: format!("/players/{}/moderate", p.character_id),
                body,
                title: format!("{}  ·  {}", self.action.to_uppercase(), p.label()),
                detail,
            });
        }
    }

    fn items_ui(&mut self, ui: &mut Ui) {
        let Some(p) = self.player() else { return };
        let id = p.character_id;
        let recipient = p.label();
        ui.horizontal_wrapped(|ui| {
            heading(ui, &format!("For {recipient}"), 19.0);
            ui.label("Quantity");
            ui.add(egui::DragValue::new(&mut self.count).range(1..=u32::MAX));
        });
        if self.catalog.bar(ui, "Item name or ID", self.items.len() == 50) {
            self.notice.clear();
            self.load(Page::Items);
            return;
        }
        if self.items.is_empty() && self.error.is_empty() {
            ui.label("No items on this page. Try a different name or item ID.");
        }
        scroll(ui, "staff-items", |ui| {
            for item in &self.items {
                ui.horizontal(|ui| {
                    if ui.button("Grant").clicked() {
                        self.confirm = Some(Write {
                            path: format!("/players/{id}/inventory/add"),
                            body: json!({"item_id":item.item_id, "count":self.count, "equip":false}),
                            title: format!("Grant {} × {} to {recipient}", self.count, item.name),
                            detail: format!("Item #{} will go into this character’s bags.", item.item_id),
                        });
                    }
                    ui.colored_label(SOFT, format!("#{}", item.item_id));
                    ui.add(egui::Label::new(&item.name).truncate());
                });
                ui.separator();
            }
        });
    }

    fn spawn_ui(&mut self, ui: &mut Ui) {
        heading(ui, "Temporary scenery", 20.0);
        ui.label("Enter the world with your admin character. One object at a time, near you, for two minutes.");
        if self.spawns.is_empty() {
            if self.error.is_empty() { ui.label("This realm has no scenery available."); }
            return;
        }
        scroll(ui, "staff-spawns", |ui| {
            if ui.button("Clear my scenery").clicked() {
                self.confirm = Some(Write {
                    path: "/spawns".into(),
                    body: json!({"key":""}),
                    title: "Clear my scenery".into(),
                    detail: "Remove the temporary object you placed on this realm.".into(),
                });
            }
            ui.separator();
            for object in &self.spawns {
                ui.horizontal(|ui| {
                    if ui.button("Spawn").clicked() {
                        self.confirm = Some(Write {
                            path: "/spawns".into(),
                            body: json!({"key":object.key}),
                            title: format!("Spawn {} near my character", object.name),
                            detail: "Clear any previous spawn first. This one disappears after two minutes.".into(),
                        });
                    }
                    ui.add(egui::Label::new(&object.name).truncate());
                });
            }
        });
    }

    fn announce_ui(&mut self, ui: &mut Ui) {
        scroll(ui, "staff-announce", |ui| {
            heading(ui, "Realm announcement", 21.0);
            ui.label("Send a message to everyone online in your local realm.");
            ui.add(egui::TextEdit::singleline(&mut self.announcement)
                .hint_text("Message to players").char_limit(200).desired_width(f32::INFINITY));
            let line = self.announcement.trim();
            ui.colored_label(SOFT, format!("{} / 200 characters", line.chars().count()));
            let valid = !line.is_empty() && !line.chars().any(char::is_control);
            if primary(ui, "Review announcement", valid) {
                self.confirm = Some(Write {
                    path: "/announce".into(),
                    body: json!({"to":"all", "text":line, "style":"chat"}),
                    title: "Announce to everyone online".into(),
                    detail: line.to_owned(),
                });
            }
        });
    }

    fn history_ui(&mut self, ui: &mut Ui) {
        let next = self.audit.has_more(self.history.as_ref());
        if self.audit.bar(ui, "Filter by player name or ID", next) {
            self.notice.clear();
            self.load(Page::History);
            return;
        }
        let (Some(log), Some(session)) = (&self.history, &self.session) else { return };
        if log.rows.is_empty() { ui.label("No staff activity matches this filter."); }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        scroll(ui, "staff-history", |ui| {
            for (i, row) in log.rows.iter().enumerate() {
                let action = text(&row["action"]);
                let after = &row["after"];
                let mut what = action.replace('_', " ");
                if let Some(id) = row["target"]["character_id"].as_u64() {
                    let _ = write!(what, "  ·  {} #{id}", text(&row["target"]["name"]));
                }
                if let Some(minutes) = after["minutes"].as_u64() {
                    let _ = write!(what, "  ·  {minutes} min");
                }
                let permission = match action {
                    "coins" | "jobs" | "quests" => action,
                    _ => "inventory",
                };
                let summary = text(&after["summary"]);
                ui.horizontal_wrapped(|ui| {
                    heading(ui, &what, 16.0);
                    ui.colored_label(SOFT, text(&row["staff"]["name"]));
                    if let Some(time) = row["time"].as_u64() {
                        let seconds = now.saturating_sub(time);
                        let ago = match seconds {
                            0..60 => "just now".into(),
                            60..3600 => format!("{} min ago", seconds / 60),
                            3600..86400 => format!("{} h ago", seconds / 3600),
                            _ => format!("{} days ago", seconds / 86400),
                        };
                        ui.colored_label(SOFT, ago);
                    }
                    if let Some(key) = after["undo"].as_str()
                        && allowed(&session.me, permission)
                    {
                        let used = log.rows[..i].iter().any(|r| r["after"]["undid"] == key);
                        if used {
                            ui.colored_label(SOFT, "Undone");
                        } else if ui.button("Undo").clicked() {
                            self.confirm = Some(Write {
                                path: "/undo".into(),
                                body: json!({"undo":key}),
                                title: format!("Undo {what}"),
                                detail: format!("{summary}\nThe realm will check that this change can still be reversed."),
                            });
                        }
                    }
                });
                if action == "warn" && let Some(delivery) = warning_delivery(row) {
                    ui.label(delivery);
                }
                for detail in [summary, text(&row["reason"]), text(&after["text"])] {
                    if !detail.is_empty() { ui.label(detail); }
                }
                ui.separator();
            }
        });
    }

    fn review(&mut self, ui: &mut Ui) {
        let Some(change) = &self.confirm else { return };
        heading(ui, "Review change", 22.0);
        ui.strong(&change.title);
        ui.label(&change.detail);
        if change.body["op"] == "warn" {
            ui.colored_label(SOFT, WARNING_SCOPE);
        }
        ui.colored_label(SOFT, "This action will be recorded in staff history.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Cancel").clicked() {
                self.confirm = None;
            } else if primary(ui, "Confirm", true) && let Some(change) = self.confirm.take() {
                self.notice.clear();
                self.request(move |s| change.send(s).map(Reply::Changed)
                    .map_err(|e| format!("{e} Check History before repeating this action.")));
            }
        });
    }
}

fn style(ui: &mut Ui) {
    let style = ui.style_mut();
    style.spacing.interact_size = egui::vec2(28.0, 27.0);
    style.spacing.button_padding = egui::vec2(9.0, 4.0);
    style.spacing.item_spacing = egui::vec2(7.0, 6.0);
    style.text_styles.insert(egui::TextStyle::Button, theme::display(16.0));
    style.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
    let v = &mut style.visuals;
    v.override_text_color = Some(PAPER);
    v.extreme_bg_color = SEA;
    v.weak_text_color = Some(SOFT);
    v.selection.bg_fill = Color32::from_rgb(33, 121, 128);
    let widgets = &mut v.widgets;
    for (w, fill, border) in [
        (&mut widgets.noninteractive, SEA, Color32::from_rgb(67, 123, 126)),
        (&mut widgets.inactive, Color32::from_rgb(20, 83, 91), Color32::from_rgb(81, 147, 149)),
        (&mut widgets.hovered, Color32::from_rgb(30, 106, 112), GOLD),
        (&mut widgets.active, Color32::from_rgb(28, 118, 119), PAPER),
    ] {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = egui::Stroke::new(1.0_f32, border);
        w.fg_stroke.color = PAPER;
        w.corner_radius = 7.into();
    }
}

fn heading(ui: &mut Ui, title: &str, size: f32) {
    ui.label(RichText::new(title).font(theme::display(size)).color(GOLD));
}

fn primary(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, egui::Button::new(RichText::new(label).color(SEA))
        .fill(GOLD).min_size(egui::vec2(98.0, 30.0))).clicked()
}

fn tab_button(ui: &mut Ui, selected: bool, label: &str) -> bool {
    let button = if selected {
        egui::Button::new(RichText::new(label).color(SEA)).fill(GOLD)
    } else {
        egui::Button::new(label)
    };
    ui.add(button.min_size(egui::vec2(82.0, 30.0))).clicked()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn scroll(ui: &mut Ui, id: &'static str, draw: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]).show(ui, draw);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warning_delivery_uses_the_account_result_not_character_presence() {
        let mut row = json!({"target": {"online": false}, "after": {"delivered": true}});
        let sent = warning_delivery(&row).unwrap();
        assert!(sent.contains("delivered") && sent.contains("account"));
        row["after"]["delivered"] = json!(false);
        assert!(warning_delivery(&row).unwrap().contains("recorded only"));
        row["after"] = json!({});
        assert_eq!(warning_delivery(&row), None);
    }
}
