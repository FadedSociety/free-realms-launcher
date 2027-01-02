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
    time::Duration,
};

#[path = "admin_catalog.rs"]
mod catalog;
#[path = "admin_overview.rs"]
mod overview;
#[path = "admin_map.rs"]
mod map;
#[path = "admin_powers.rs"]
mod powers;
#[path = "admin_jobs.rs"]
mod jobs;
#[path = "admin_bag.rs"]
mod bag;
#[path = "admin_quests.rs"]
mod quests;
#[path = "admin_effects.rs"]
mod effects;
#[path = "admin_travel.rs"]
mod travel;
#[path = "admin_gifts.rs"]
mod gifts;
#[path = "admin_notes.rs"]
mod notes;
#[path = "admin_history.rs"]
mod history;

const GOLD: Color32 = Color32::from_rgb(255, 216, 111);
const PAPER: Color32 = Color32::from_rgb(255, 250, 230);
const SEA: Color32 = Color32::from_rgb(9, 52, 61);
const MINT: Color32 = Color32::from_rgb(148, 241, 191);
const SOFT: Color32 = Color32::from_rgb(186, 220, 222);
const CORAL: Color32 = Color32::from_rgb(255, 167, 146);

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
enum Page {
    #[default]
    Overview,
    Map,
    Powers,
    Jobs,
    Bag,
    Quests,
    Effects,
    Travel,
    Gifts,
    Notes,
    Players,
    Items,
    Credit,
    Mail,
    Attach,
    Spawn,
    Announce,
    History,
}

const PLAYER_TOOLS: &[(Page, &str, &str)] = &[
    (Page::Jobs, "view", "Jobs & roles"), (Page::Quests, "view", "Quests"),
    (Page::Bag, "view", "Inventory"), (Page::Notes, "view", "Case notes"),
    (Page::Items, "inventory", "Grant items"), (Page::Credit, "coins", "Coins & SC"),
    (Page::Mail, "mail", "Mail"), (Page::Gifts, "gifts", "Gifts & codes"),
    (Page::Travel, "move", "Teleport"), (Page::Powers, "powers", "Spectate & visit"),
    (Page::Effects, "powers", "Fun effects"),
];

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
struct MailLimits {
    subject: usize,
    body: usize,
    items: usize,
    coins: u32,
}

#[derive(Default)]
struct Draft {
    subject: String,
    body: String,
    coins: u32,
    items: Vec<(i32, u32, String)>,
}

impl Draft {
    fn valid(&self, limits: &MailLimits) -> bool {
        let text_ok = |s: &str, max: usize| !s.trim().is_empty()
            && s.chars().count() <= max && !s.chars().any(char::is_control);
        text_ok(&self.subject, limits.subject) && text_ok(&self.body, limits.body)
            && self.coins <= limits.coins && self.items.len() <= limits.items
    }

    fn review(&self, p: &Player) -> Write {
        let mut detail = format!("Account #{} · In-game mailbox\n{}\n{}\n{} coins",
            p.account, self.subject, self.body, self.coins);
        let items: Vec<_> = self.items.iter().map(|(id, count, name)| {
            let _ = write!(detail, "\n{count} × {name} #{id}");
            json!({"item_id":id, "count":count})
        }).collect();
        Write {
            path: "/mail".into(),
            title: format!("Mail to {}", p.label()),
            detail,
            body: json!({"to":{"characters":[p.character_id]}, "subject":self.subject,
                "body":self.body, "attachments":{"coins":self.coins, "items":items}}),
        }
    }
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
    submitted: bool,
}

impl Search {
    fn path(&self, endpoint: &str, key: &str) -> String {
        let mut path = format!("/{endpoint}?page={}&{key}=", self.offset + 1);
        Self::encode(&mut path, &self.applied);
        path
    }

    fn encode(path: &mut String, value: &str) {
        for b in value.bytes() {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                path.push(char::from(b));
            } else {
                let _ = write!(path, "%{b:02X}");
            }
        }
    }

    fn has_more<T>(&self, data: Option<&Rows<T>>) -> bool {
        data.is_some_and(|r| (self.offset + 1).saturating_mul(r.page_size) < r.total)
    }

    fn bar(&mut self, ui: &mut Ui, hint: &str, next: bool) -> bool {
        self.submitted = false;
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
                self.submitted = true;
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
            "/mail" if response["recipients"] == 1 => response["job_id"].as_u64()
                .map(|id| format!("{} queued as job #{id}. Check History for delivery status.", self.title))
                .ok_or_else(|| "The realm did not confirm the mail job.".into()),
            "/spawns" | "/powers" => response["message"].as_str().map(str::to_owned)
                .ok_or_else(|| "The realm did not confirm the change.".into()),
            "/gifts/send" | "/gifts/codes" | "/gifts/codes/revoke" => gifts::receipt(&self, &response),
            path if path.ends_with("/notes") => notes::saved(&self, &response, &session.me),
            path if matches!(path.rsplit('/').next(), Some("grants" | "move" | "role" | "effects" | "visit")) => response["message"].as_str()
                .map(|message| format!("{}: {message}", self.title))
                .ok_or_else(|| "The realm did not confirm the change.".into()),
            "/announce" => response["delivered"].as_u64()
                .map(|n| format!("Announcement sent to {n} online players."))
                .ok_or_else(|| "The realm did not confirm delivery.".into()),
            _ if self.body["op"] == "warn" => warning_delivery(&response["row"])
                .map(|delivery| format!("{}: {delivery}", self.title))
                .ok_or_else(|| "The realm did not confirm the warning.".into()),
            "/undo" if response["character_id"].is_u64() && response["online"].is_boolean() => Ok(format!("{}: restored.", self.title)),
            _ if response["summary"].is_string() && response["online"].is_boolean() => {
                let undo = if response["undo"].is_string() { "Undo available in History." } else { "No undo available." };
                Ok(format!("{}: {} {undo}", self.title, text(&response["summary"])))
            }
            _ if response["op"].is_string() => Ok(format!("{}: done.", self.title)),
            _ => Err("The realm did not confirm this change.".into()),
        }
    }
}

enum Reply {
    Overview(overview::Data),
    Map(map::Data),
    Powers(powers::Data),
    Jobs(jobs::Data),
    Bag(bag::Data),
    Quests(quests::Data),
    Travel(travel::Data),
    Gifts(gifts::Data),
    Notes(notes::Data),
    Players(Rows<Player>, Value),
    Items(Rows<catalog::Item>),
    Limits(MailLimits),
    Review(Write),
    Spawns(Vec<Spawn>),
    History(Rows<Value>, Vec<Value>),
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
    filter: &'static str,
    audit_filters: history::Filters,
    overview: overview::State,
    map: map::State,
    powers: powers::State,
    jobs: jobs::State,
    bag: bag::State,
    quests: quests::State,
    effects: effects::State,
    travel: travel::State,
    gifts: gifts::State,
    notes: notes::State,
    players: Option<Rows<Player>>,
    target: Option<u64>,
    action: &'static str,
    reason: String,
    minutes: u32,
    indefinite: bool,
    held: Value,
    catalog: catalog::Catalog,
    mail: Draft,
    limits: Option<MailLimits>,
    mail_jobs: Vec<Value>,
    station_cash: bool,
    amount: u32,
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
    let players = decode(session.get(path)?)?;
    let mut powers = session.get("/powers")?;
    Ok(Reply::Players(players, powers["state"].take()))
}

impl Panel {
    #[cfg(test)]
    pub(super) fn ready(&self) -> bool {
        self.session.is_some() && self.pending.is_none() && self.error.is_empty()
    }

    pub(super) fn connect(&mut self, addr: SocketAddr) {
        if self.pending.is_some() || self.session.is_some() || !addr.ip().is_loopback() {
            return;
        }
        *self = Self { addr: Some(addr), minutes: 30, count: 1, ..Self::default() };
        self.start(move || match Session::login(addr) {
            Ok(session) => {
                let result = overview::fetch(&session);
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
        if let Some(mut session) = self.session.take() {
            self.start(move || {
                if let Err(error) = session.refresh() {
                    return (None, Err(error));
                }
                let reply = work(&session);
                (Some(session), reply)
            });
        }
    }

    fn open_character(&mut self, id: u64) {
        let q = id.to_string();
        self.filter = "";
        self.roster = Search { input: q.clone(), applied: q, submitted: true, offset: 0 };
        self.select(Some(id));
        self.load(Page::Players);
    }

    fn load(&mut self, page: Page) {
        if self.pending.is_some() { return; }
        if self.page != page { self.notice.clear(); }
        self.page = page;
        self.error.clear();
        match page {
            Page::Effects => {}
            Page::Overview => self.overview_load(),
            Page::Map => self.map_load(),
            Page::Powers => self.powers_load(),
            Page::Jobs => self.jobs_load(),
            Page::Bag => self.bag_load(),
            Page::Quests => self.quests_load(),
            Page::Travel => self.travel_load(),
            Page::Gifts => self.gifts_load(),
            Page::Notes => self.notes_load(),
            Page::Players => {
                self.players = None;
                self.reset_action();
                self.mail = Draft::default();
                self.amount = 0;
                self.station_cash = false;
                let mut path = self.roster.path("players", "q");
                path.push_str(self.filter);
                self.request(move |s| roster(s, &path));
            }
            Page::Items | Page::Attach => {
                self.catalog.page = None;
                let path = self.catalog.path();
                self.request(move |s| catalog::browse(s.get(&path)?));
            }
            Page::Credit => self.reset_action(),
            Page::Mail => {
                self.limits = None;
                self.request(|s| decode(s.get("/mail/limits")?).map(Reply::Limits));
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
                let path = self.audit_filters.path(&self.audit);
                self.request(move |s| {
                    let log: Rows<Value> = decode(s.get(&path)?)?;
                    let jobs = if allowed(&s.me, "mail") && log.rows.iter().any(|r| r["action"] == "mail") {
                        decode(s.get("/mail/jobs")?)?
                    } else { Vec::new() };
                    Ok(Reply::History(log, jobs))
                });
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
            Ok(Reply::Overview(data)) => self.overview.accept(data),
            Ok(Reply::Map(data)) => self.map.accept(data),
            Ok(Reply::Powers(data)) => self.powers.accept(data),
            Ok(Reply::Jobs(data)) => self.jobs.accept(data),
            Ok(Reply::Bag(data)) => self.bag.accept(data),
            Ok(Reply::Quests(data)) => self.quests.accept(data),
            Ok(Reply::Travel(data)) => self.travel.accept(data),
            Ok(Reply::Gifts(data)) => self.gifts.accept(data),
            Ok(Reply::Notes(data)) => self.notes.accept(data),
            Ok(Reply::Players(list, powers)) => {
                let selected = self.target.filter(|id| list.rows.iter().any(|r| r.character_id == *id));
                self.select(selected);
                self.players = Some(list);
                self.held = powers;
            }
            Ok(Reply::Items(items)) => self.catalog.page = Some(items),
            Ok(Reply::Limits(limits)) => self.limits = Some(limits),
            Ok(Reply::Review(change)) => self.confirm = Some(change),
            Ok(Reply::Spawns(spawns)) => self.spawns = spawns,
            Ok(Reply::History(history, jobs)) => {
                self.history = Some(history);
                self.mail_jobs = jobs;
            }
            Ok(Reply::Changed(message)) => {
                match self.page {
                    Page::Players | Page::Credit | Page::Mail | Page::Travel | Page::Jobs => self.load(Page::Players),
                    Page::Announce => self.announcement.clear(),
                    Page::Items | Page::Attach => self.count = 1,
                    Page::Spawn => {}
                    Page::Effects => self.effects = effects::State::default(),
                    Page::Gifts => { self.gifts.written(); self.load(Page::Gifts); }
                    Page::Notes => { self.notes = notes::State::default(); self.load(Page::Notes); }
                    page => self.load(page),
                }
                self.notice = message;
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
            self.mail = Draft::default();
            self.amount = 0;
            self.station_cash = false;
            self.confirm = None;
            self.target = id;
            self.jobs = jobs::State::default();
            self.bag = bag::State::default();
            self.quests = quests::State::default();
            self.effects = effects::State::default();
            self.travel = travel::State::default();
            self.gifts = gifts::State::default();
            self.notes = notes::State::default();
            self.powers = powers::State::default();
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
            let updating_map = self.pending.is_some() && self.page == Page::Map;
            if self.pending.is_some() && !updating_map {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Waiting for your local realm...");
                });
                return;
            }
            if self.confirm.is_some() {
                scroll(ui, "staff-confirm", |ui| self.review(ui));
                return;
            }
            if self.session.is_none() && !updating_map {
                scroll(ui, "staff-entry", |ui| self.entry(ui, addr));
                return;
            }
            let mut page = self.page;
            let mut refresh = false;
            ui.add_enabled_ui(!updating_map, |ui| ui.horizontal_wrapped(|ui| {
                for (tab, label) in [(Page::Overview, "Overview"), (Page::Players, "Players"),
                    (Page::Map, "Live map"), (Page::Powers, "Powers"), (Page::History, "History")]
                {
                    if tab_button(ui, tab == page, label) { page = tab; }
                }
                ui.menu_button("Events", |ui| {
                    for (target, label) in [(Page::Gifts, "Gifts & codes"), (Page::Announce, "Announce"),
                        (Page::Spawn, "Place scenery")] {
                        if ui.button(label).clicked() { page = target; ui.close(); }
                    }
                });
                if let Some(player) = self.player() {
                    ui.menu_button(format!("{}  ·  Tools", player.name), |ui| {
                        if ui.button("View profile").clicked() { page = Page::Players; ui.close(); }
                        for &(target, permission, label) in PLAYER_TOOLS {
                            if self.session.as_ref().is_some_and(|s| allowed(&s.me, permission))
                                && ui.button(label).clicked() { page = target; ui.close(); }
                        }
                    });
                }
                if !matches!(page, Page::Announce | Page::Effects | Page::Credit) {
                    refresh = ui.button("Refresh").clicked();
                }
            }));
            if updating_map { self.map_ui(ui); return; }
            let Some(session) = &self.session else { return };
            let me = &session.me;
            let denied = match page {
                Page::Items | Page::Attach if !allowed(me, "inventory") => Some("Only admins can grant items."),
                Page::Credit if !allowed(me, "coins") => Some("Only admins can credit currency."),
                Page::Mail | Page::Attach if !allowed(me, "mail") => Some("This role cannot mail players."),
                Page::Gifts if !allowed(me, "gifts") => Some("This role cannot send gifts."),
                Page::Travel if !allowed(me, "move") => Some("Only admins can move characters."),
                Page::Powers | Page::Effects | Page::Spawn if me["role"] != "admin" || !allowed(me, "powers") => Some("Only admins can use these in-game powers."),
                Page::Announce if !allowed(me, "announce") => Some("Only admins can send announcements."),
                Page::Items | Page::Credit | Page::Mail | Page::Attach | Page::Jobs | Page::Bag | Page::Quests
                    | Page::Effects | Page::Travel | Page::Notes if self.player().is_none() => Some("Choose a character in Players first."),
                _ => None,
            };
            if page != self.page || refresh {
                self.notice.clear();
                self.error.clear();
                if denied.is_none() { self.load(page); return; }
                self.page = page;
            }
            if let Some(message) = denied { ui.colored_label(SOFT, message); return; }
            if !self.notice.is_empty() && page != Page::Powers { ui.colored_label(MINT, &self.notice); }
            if !self.error.is_empty() { ui.colored_label(CORAL, &self.error); }
            match self.page {
                Page::Overview => self.overview_ui(ui),
                Page::Map => self.map_ui(ui),
                Page::Powers => self.powers_ui(ui),
                Page::Jobs => self.jobs_ui(ui),
                Page::Bag => self.bag_ui(ui),
                Page::Quests => self.quests_ui(ui),
                Page::Effects => self.effects_ui(ui),
                Page::Travel => self.travel_ui(ui),
                Page::Gifts => self.gifts_ui(ui),
                Page::Notes => self.notes_ui(ui),
                Page::Players => self.players_ui(ui),
                Page::Items | Page::Attach => self.items_ui(ui),
                Page::Credit => self.credit_ui(ui),
                Page::Mail => scroll(ui, "staff-mail", |ui| self.mail_ui(ui)),
                Page::Spawn => self.spawn_ui(ui),
                Page::Announce => self.announce_ui(ui),
                Page::History => self.history_ui(ui),
            }
        });
        if self.pending.is_some() { ui.ctx().request_repaint_after(Duration::from_millis(40)); }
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
            ui.label("Players   ·   Pick a character to edit jobs, recover quests, send rewards or moderate.");
            ui.label("Live map   ·   Follow a player or open their profile from the map.");
            ui.label("Powers   ·   Watch from your in-game character, travel or visit a home.");
            ui.label("Events   ·   Send announcements, place scenery and create gift codes.");
            ui.label("History   ·   Check staff actions and undo eligible edits.");
            ui.colored_label(SOFT, "Your realm role determines which actions are available.");
        }
    }

    fn players_ui(&mut self, ui: &mut Ui) {
        let current = self.filter;
        ui.horizontal_wrapped(|ui| {
            for (label, filter) in [("All", ""), ("Online", "&online=true"), ("Offline", "&online=false"),
                ("Muted", "&muted=true"), ("Banned", "&banned=true"), ("Moderators", "&role=moderator"), ("Admins", "&role=admin")] {
                ui.selectable_value(&mut self.filter, filter, label);
            }
        });
        if self.filter != current {
            self.roster.offset = 0;
            self.select(None);
            self.notice.clear();
            self.load(Page::Players);
            return;
        }
        let next = self.roster.has_more(self.players.as_ref());
        if self.roster.bar(ui, "Character name, character ID or account ID", next) {
            self.select(None);
            self.notice.clear();
            self.load(Page::Players);
            return;
        }
        let Some(list) = &self.players else { return };
        if list.rows.is_empty() {
            ui.colored_label(SOFT, if self.roster.applied.is_empty() && self.filter.is_empty() {
                "No characters yet. Create a character in the game, then click Refresh."
            } else {
                "No matches. Try All or clear the search."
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
            if self.target.is_none() {
                columns[1].label("Choose a character to view staff actions.");
                return;
            }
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
        let held = |kind: &str| self.held[kind].as_array().is_some_and(|list| list.iter().any(|id| id == p.character_id));
        let frozen = held("frozen");
        let jailed = held("jailed");
        if frozen { ui.colored_label(CORAL, "Frozen until unfreeze or logout"); }
        if jailed { ui.colored_label(CORAL, "Jailed until release or realm restart"); }
        let mut open = None;
        ui.horizontal_wrapped(|ui| {
            for &(page, permission, label) in PLAYER_TOOLS {
                if allowed(me, permission) && ui.button(label).clicked() { open = Some(page); }
            }
        });
        if let Some(page) = open {
            self.notice.clear();
            self.load(page);
            return;
        }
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
                ("jail", "Jail", !jailed && !frozen), ("release", "Release jail", jailed),
                ("freeze", "Freeze", p.online && !frozen && !jailed),
                ("unfreeze", "Unfreeze", p.online && frozen && !jailed),
                ("goto", "Go to", p.online), ("bring", "Bring", p.online && !frozen && !jailed),
            ] {
                let permission = match op {
                    "freeze" | "unfreeze" => "powers",
                    "goto" | "bring" => "move",
                    _ => op,
                };
                if !allowed(me, permission) { continue; }
                let button = egui::Button::new(label).selected(self.action == op);
                if ui.add_enabled(valid, button).clicked() {
                    self.action = op;
                    self.indefinite = false;
                }
            }
        });
        if self.action.is_empty() {
            ui.colored_label(SOFT, "Choose an action to review it before applying.");
            return;
        }
        let scope = match self.action {
            "jail" => "Move to jail and block movement and Teleport to Safety, even after reconnecting. Release manually or restart the realm.",
            "release" => "Lift the hold and try to return them to their previous spot. If travel is unavailable, release them in place.",
            "freeze" => "Hold movement until manual unfreeze or this character logs out.",
            "unfreeze" => "Lift the movement hold here.",
            "goto" => "Move your in-game character to this player in the open world.",
            "bring" => "Move this player to your in-game character in the open world.",
            _ => "",
        };
        if !scope.is_empty() { ui.colored_label(SOFT, scope); }

        let timed = matches!(self.action, "mute" | "ban");
        if timed {
            ui.horizontal_wrapped(|ui| {
                ui.label("Minutes");
                ui.add_enabled(!self.indefinite, egui::DragValue::new(&mut self.minutes).range(1..=525_600));
                ui.checkbox(&mut self.indefinite, "Until lifted");
            });
        }
        let warn = self.action == "warn";
        let required = warn || !scope.is_empty();
        ui.add(egui::TextEdit::singleline(&mut self.reason)
            .hint_text(if warn { "Warning shown to player" } else if required { "Reason required" } else { "Reason (optional)" })
            .char_limit(500).desired_width(f32::INFINITY));
        if warn {
            ui.colored_label(SOFT, WARNING_SCOPE);
        }
        let reason = self.reason.trim();
        let valid = (!required || !reason.is_empty()) && !reason.chars().any(char::is_control);
        if primary(ui, &format!("Review {}", self.action), valid) {
            let mut body = json!({ "op": self.action });
            let mut detail = format!("Account #{}", p.account);
            if !scope.is_empty() { let _ = write!(detail, "\n{scope}"); }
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
            let path = if matches!(self.action, "freeze" | "unfreeze") {
                body["target"] = json!(p.character_id);
                "/powers".into()
            } else if matches!(self.action, "goto" | "bring") {
                format!("/players/{}/move", p.character_id)
            } else { format!("/players/{}/moderate", p.character_id) };
            self.confirm = Some(Write {
                path,
                body,
                title: format!("{}  ·  {}", self.action.to_uppercase(), p.label()),
                detail,
            });
        }
    }

    fn preview_grant(&mut self, guid: u64, account: u64, body: Value, title: String, detail: String) {
        self.notice.clear();
        self.request(move |s| {
            let path = format!("/players/{guid}/grants");
            let preview = s.post(&format!("{path}/preview"), &body)?;
            if preview["target"]["character_id"] != guid || preview["target"]["account_id"] != account
                || !preview["confirmation"].is_string() || !preview["summary"].is_string()
            {
                return Err("Grant preview did not match the selected character. Refresh Players.".into());
            }
            Ok(Reply::Review(Write {
                path, title, body: json!({"confirmation":preview["confirmation"]}),
                detail: format!("{} · Account #{account} · Character #{guid}\n{}\n{detail}",
                    text(&preview["target"]["name"]), text(&preview["summary"])),
            }))
        });
    }

    fn credit_ui(&mut self, ui: &mut Ui) {
        let Some(p) = self.player() else { return };
        let (guid, account, recipient) = (p.character_id, p.account, p.label());
        heading(ui, &format!("Credit {recipient} · Account #{account}"), 20.0);
        ui.label("Only this character on this realm. No real money or account-wide funds.");
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.station_cash, false, "Coins");
            ui.selectable_value(&mut self.station_cash, true, "Station Cash");
            ui.label("Amount (1–1,000,000)");
            ui.add(egui::DragValue::new(&mut self.amount).range(0..=1_000_000));
        });
        ui.add(egui::TextEdit::singleline(&mut self.reason).char_limit(500)
            .hint_text("Reason required for staff history").desired_width(f32::INFINITY));
        let reason = self.reason.trim();
        if primary(ui, "Review current and new balances", self.amount > 0 && !reason.is_empty() && !reason.chars().any(char::is_control)) {
            let currency = if self.station_cash { "station_cash" } else { "coins" };
            self.preview_grant(guid, account, json!({"kind":"credit", "account":account,
                "amount":self.amount, "currency":currency, "reason":reason}),
                format!("Credit {recipient} on this realm"), format!("Reason: {reason}"));
        }
    }

    fn mail_ui(&mut self, ui: &mut Ui) {
        let (Some(session), Some(limits), Some(players)) = (&self.session, &self.limits, &self.players) else { return };
        let Some(p) = players.rows.iter().find(|p| Some(p.character_id) == self.target) else { return };
        heading(ui, &format!("Mail to {} · Account #{}", p.label(), p.account), 20.0);
        ui.label(format!("Subject up to {} characters · Message up to {} · No line breaks.", limits.subject, limits.body));
        ui.add(egui::TextEdit::singleline(&mut self.mail.subject).hint_text("Subject").char_limit(limits.subject).desired_width(f32::INFINITY));
        ui.add(egui::TextEdit::multiline(&mut self.mail.body).hint_text("Message").desired_rows(3).char_limit(limits.body).desired_width(f32::INFINITY));
        let admin = allowed(&session.me, "inventory") && allowed(&session.me, "coins");
        if admin {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Coins (max {})", limits.coins));
                ui.add(egui::DragValue::new(&mut self.mail.coins).range(0..=limits.coins));
                ui.label(format!("{} / {} item stacks", self.mail.items.len(), limits.items));
            });
            self.mail.items.retain(|(id, count, name)| {
                !ui.horizontal_wrapped(|ui| {
                    ui.label(format!("{count} × {name} #{id}"));
                    ui.button("Remove").clicked()
                }).inner
            });
            if ui.add_enabled(self.mail.items.len() < limits.items, egui::Button::new("Attach item")).clicked() {
                self.count = 1;
                self.load(Page::Attach);
                return;
            }
        } else {
            ui.label("Only admins can attach coins and items.");
            self.mail.items.clear();
            self.mail.coins = 0;
        }
        if !self.mail.valid(limits) {
            ui.colored_label(SOFT, "Enter a subject and message within the limits, without control characters.");
        }
        if primary(ui, "Review mail", self.mail.valid(limits)) { self.confirm = Some(self.mail.review(p)); }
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



    fn review(&mut self, ui: &mut Ui) {
        let Some(change) = &self.confirm else { return };
        heading(ui, "Review change", 22.0);
        ui.strong(&change.title);
        ui.label(&change.detail);
        if change.body["op"] == "warn" {
            ui.colored_label(SOFT, WARNING_SCOPE);
        }
        if change.path.ends_with("/grants") {
            ui.colored_label(SOFT, "Preview expires in two minutes. The realm checks eligibility again at confirmation.");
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
    fn changing_recipient_discards_old_attachments_and_confirmation() {
        let player: Player = decode(json!({"character_id":7,"account":12,"name":"Test",
            "role":"player","online":false,"banned":false,"muted":false})).unwrap();
        let mut panel = Panel::default();
        panel.select(Some(player.character_id));
        panel.mail = Draft { subject: "Gift".into(), body: "For you".into(),
            coins: 25, items: vec![(101, 2, "Variant".into())] };
        let review = panel.mail.review(&player);
        assert_eq!(review.body["to"], json!({"characters":[7]}));
        assert_eq!(review.body["attachments"], json!({"coins":25,"items":[{"item_id":101,"count":2}]}));
        panel.confirm = Some(review);
        panel.select(Some(8));
        assert!(panel.confirm.is_none() && panel.mail.items.is_empty());
        assert_eq!(panel.mail.coins, 0);
        assert!(panel.mail.body.is_empty());
    }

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
