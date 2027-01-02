use super::*;

#[derive(Default, Clone, Copy, PartialEq)]
enum Mode {
    #[default]
    Send,
    Create,
    Codes,
}

#[derive(Clone, Deserialize)]
struct Item {
    item_id: i32,
    count: u32,
}

#[derive(Clone, Deserialize)]
pub(super) struct Reward {
    key: String,
    name: String,
    per: String,
    code: Option<String>,
    items: Vec<Item>,
    #[serde(default)]
    coins: u32,
}

#[derive(Deserialize)]
pub(super) struct Code {
    code: String,
    enabled: bool,
    uses: u32,
    max_uses: u32,
    per_character: u32,
    expires: Option<String>,
    bound_account: Option<u64>,
    note: String,
    coins: u32,
    items: Vec<Item>,
}

pub(super) enum Data {
    Catalog(Rows<Reward>),
    Codes(Vec<Code>),
}

#[derive(Default)]
pub(super) struct State {
    mode: Mode,
    data: Option<Data>,
    search: Search,
    note: String,
    draft: Event,
    filter: String,
}

struct Event {
    rewards: Vec<Reward>,
    uses: u32,
    days: u32,
    bind: bool,
    title: String,
}

impl Default for Event {
    fn default() -> Self {
        Self { rewards: Vec::new(), uses: 1, days: 7, bind: false, title: String::new() }
    }
}

struct Recipient {
    character: u64,
    account: u64,
    label: String,
}

impl State {
    pub(super) fn accept(&mut self, data: Data) {
        self.data = Some(data);
    }

    pub(super) fn written(&mut self) {
        match self.mode {
            Mode::Send => self.note.clear(),
            Mode::Create => {
                self.draft = Event::default();
                self.filter.clear();
                self.mode = Mode::Codes;
            }
            Mode::Codes => {}
        }
    }
}

pub(super) fn receipt(change: &Write, response: &Value) -> Result<String, String> {
    let row = &response["row"];
    let code = text(&row["code"]);
    if change.path == "/gifts/send" && response["key"] == change.body["key"]
        && let Some(id) = response["gift_id"].as_u64()
        && let Some(account) = response["account"].as_u64()
    {
        return Ok(format!("Gift #{id} sent to account #{account}. Collect it in Marketplace > Claim."));
    }
    if !code.is_empty() {
        if change.path == "/gifts/codes" && response["code"] == code && row["enabled"] == true {
            return Ok(format!("Created event code: {code}  ·  Find it in Event codes to copy."));
        }
        if change.path == "/gifts/codes/revoke" && row["enabled"] == false && change.body["code"] == code {
            return Ok(format!("Revoked {code}. Previous redemptions are unchanged."));
        }
    }
    Err("The realm did not confirm the gift change.".into())
}

fn contents(items: &[Item], coins: u32) -> String {
    let mut line = String::new();
    if coins > 0 { let _ = write!(line, "{coins} coins"); }
    for item in items {
        if !line.is_empty() { line.push_str(" · "); }
        let _ = write!(line, "{} × item #{}", item.count, item.item_id);
    }
    line
}

fn note_ui(ui: &mut Ui, note: &mut String, hint: &str) -> bool {
    ui.add(egui::TextEdit::singleline(note).hint_text(hint).char_limit(200).desired_width(f32::INFINITY));
    if note.trim().chars().any(char::is_control) {
        ui.colored_label(CORAL, "Remove control characters before review.");
        return false;
    }
    true
}

impl Reward {
    fn describe(&self, detail: &mut String) {
        let _ = write!(detail, "\n{} · {}\n{}", self.name, self.key, contents(&self.items, self.coins));
    }

    fn send(&self, to: &Recipient, note: &str) -> Write {
        let scope = if self.per == "character" { "This character only" } else { "Any character on this account" };
        let mut detail = format!("Account #{} · {scope}\nMarketplace > Claim", to.account);
        self.describe(&mut detail);
        if !note.is_empty() { let _ = write!(detail, "\nNote: {note}"); }
        Write {
            path: "/gifts/send".into(),
            title: format!("Send a gift to {}", to.label),
            detail,
            body: json!({"character_id": to.character, "key": self.key, "note": note}),
        }
    }
}

impl Event {
    // The realm merges identical items and caps coin payouts. Never review a bundle
    // that would pay less than the displayed rewards.
    fn problem(&self) -> Option<&'static str> {
        let mut counts = [(0, 0_u32); 8];
        let mut coins = 0_u32;
        for gift in &self.rewards {
            coins = coins.saturating_add(gift.coins);
            if coins > 1_000_000 { return Some("Reduce the bundle to 1,000,000 coins or less."); }
            for item in &gift.items {
                let Some(entry) = counts.iter_mut().find(|e| e.0 == item.item_id || e.0 == 0) else {
                    return Some("A code can give at most 8 distinct items. Remove a reward.");
                };
                let Some(count) = entry.1.checked_add(item.count) else {
                    return Some("Combined item count is too large. Remove a reward.");
                };
                *entry = (item.item_id, count);
            }
        }
        None
    }

    fn review(&self, target: Option<&Recipient>) -> Option<Write> {
        let bound = if self.bind { Some(target?) } else { None };
        let mut detail = match bound {
            Some(p) => format!("Only account #{} ({})", p.account, p.label),
            None => "Any account with this code".to_owned(),
        };
        let _ = write!(detail, "\nTotal uses: {} · Once per character\nLast valid day: today + {} days (UTC)", self.uses, self.days);
        let title = self.title.trim();
        if !title.is_empty() { let _ = write!(detail, "\nClaim title: {title}"); }
        let keys: Vec<_> = self.rewards.iter().map(|gift| {
            gift.describe(&mut detail);
            &gift.key
        }).collect();
        Some(Write {
            path: "/gifts/codes".into(),
            title: "Create an event code".into(),
            detail,
            body: json!({"keys": keys, "uses": self.uses, "expires_days": self.days,
                "character_id": bound.map(|p| p.character), "note": title}),
        })
    }

    fn ui(&mut self, ui: &mut Ui, target: Option<&Recipient>, confirm: &mut Option<Write>) {
        heading(ui, "Per redemption", 19.0);
        if self.rewards.is_empty() { ui.colored_label(SOFT, "Add up to 8 rewards from the catalog."); }
        self.rewards.retain(|gift| {
            ui.horizontal_wrapped(|ui| {
                let remove = ui.small_button("Remove").clicked();
                ui.label(&gift.name).on_hover_text(&gift.key);
                !remove
            }).inner
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label("Total uses");
            ui.add(egui::DragValue::new(&mut self.uses).range(1..=10_000));
            ui.label("Once per character");
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("Last valid day: today +");
            ui.add(egui::DragValue::new(&mut self.days).range(0..=3650));
            ui.label("days (UTC)");
        });
        if let Some(p) = target {
            ui.checkbox(&mut self.bind, format!("Only account #{} ({})", p.account, p.label));
        } else {
            ui.colored_label(SOFT, "Choose a player first to restrict the code to one account.");
        }
        if !self.bind { ui.label("Any account with this code can redeem it."); }
        let valid = note_ui(ui, &mut self.title, "Claim title (defaults to reward names)");
        let problem = self.problem();
        if let Some(reason) = problem { ui.colored_label(CORAL, reason); }
        let ready = valid && !self.rewards.is_empty() && problem.is_none() && (!self.bind || target.is_some());
        if primary(ui, "Review code", ready) {
            *confirm = self.review(target);
        }
    }
}

impl Code {
    fn summary(&self) -> String {
        let mut line = format!("Uses: {}", self.uses);
        if self.max_uses == 0 { line.push_str(" · No total limit"); }
        else { let _ = write!(line, " / {}", self.max_uses); }
        if self.per_character > 0 { let _ = write!(line, " · {} per character", self.per_character); }
        match &self.expires {
            Some(date) => { let _ = write!(line, " · Through {date} UTC"); }
            None => line.push_str(" · No expiry"),
        }
        if let Some(id) = self.bound_account { let _ = write!(line, " · Account #{id} only"); }
        if !self.note.is_empty() { let _ = write!(line, "\n{}", self.note); }
        let _ = write!(line, "\n{}", contents(&self.items, self.coins));
        line
    }
}

fn codes_ui(ui: &mut Ui, codes: &[Code], filter: &mut String, admin: bool, confirm: &mut Option<Write>) {
    ui.horizontal_wrapped(|ui| {
        ui.add(egui::TextEdit::singleline(filter).hint_text("Find a code").char_limit(24));
        ui.colored_label(SOFT, "In chat: realm redeem CODE · Marketplace > Claim");
    });
    let query = filter.trim().to_ascii_uppercase();
    scroll(ui, "staff-gift-codes", |ui| {
        let mut found = false;
        for entry in codes.iter().filter(|c| c.code.contains(&query)) {
            found = true;
            ui.horizontal_wrapped(|ui| {
                heading(ui, &entry.code, 18.0);
                if !entry.enabled { ui.colored_label(CORAL, "Disabled"); }
                else if entry.max_uses != 0 && entry.uses >= entry.max_uses { ui.colored_label(SOFT, "Used up"); }
                else if ui.button("Copy code").clicked() { ui.ctx().copy_text(entry.code.clone()); }
                if admin && entry.enabled && ui.button("Review revocation").clicked() {
                    *confirm = Some(Write {
                        path: "/gifts/codes/revoke".into(),
                        body: json!({"code": entry.code}),
                        title: format!("Revoke {}", entry.code),
                        detail: format!("{}\nStop new redemptions. Previously redeemed gifts are not removed.", entry.summary()),
                    });
                }
            });
            ui.label(entry.summary());
            ui.separator();
        }
        if !found {
            ui.colored_label(SOFT, if codes.is_empty() { "No event codes yet." } else { "No matching event codes." });
        }
    });
}

fn catalog_ui(ui: &mut Ui, page: &Rows<Reward>, mut action: impl FnMut(&mut Ui, &Reward)) {
    heading(ui, &format!("Approved rewards · {}", page.total), 19.0);
    scroll(ui, "staff-gift-rewards", |ui| {
        if page.rows.is_empty() { ui.label("No rewards found. Clear the search or try another name."); }
        for gift in &page.rows {
            ui.horizontal_wrapped(|ui| {
                action(ui, gift);
                ui.strong(&gift.name).on_hover_text(&gift.key);
                if let Some(code) = &gift.code { ui.colored_label(SOFT, format!("Classic: {code}")); }
            });
            ui.colored_label(SOFT, contents(&gift.items, gift.coins));
            ui.separator();
        }
    });
}

impl Panel {
    pub(super) fn gifts_load(&mut self) {
        self.gifts.data = None;
        if self.gifts.mode == Mode::Codes {
            self.request(|s| Ok(Reply::Gifts(Data::Codes(decode(s.get("/gifts/codes")?)?))));
        } else {
            let path = self.gifts.search.path("gifts", "q");
            self.request(move |s| Ok(Reply::Gifts(Data::Catalog(decode(s.get(&path)?)?))));
        }
    }

    pub(super) fn gifts_ui(&mut self, ui: &mut Ui) {
        let Some(session) = &self.session else { return };
        let admin = allowed(&session.me, "gift_codes");
        let target = self.player().map(|p| Recipient { character: p.character_id, account: p.account, label: p.label() });
        let state = &mut self.gifts;
        let old = state.mode;
        if !admin && old == Mode::Create { state.mode = Mode::Send; }
        ui.horizontal_wrapped(|ui| {
            if tab_button(ui, state.mode == Mode::Send, "Send gift") { state.mode = Mode::Send; }
            if admin && tab_button(ui, state.mode == Mode::Create, "Create code") { state.mode = Mode::Create; }
            if tab_button(ui, state.mode == Mode::Codes, "Event codes") { state.mode = Mode::Codes; }
        });
        if state.mode != old {
            self.notice.clear();
            self.error.clear();
            if state.mode == Mode::Codes || old == Mode::Codes || state.data.is_none() {
                self.gifts_load();
                return;
            }
        }
        if let Some(Data::Codes(codes)) = &state.data {
            codes_ui(ui, codes, &mut state.filter, admin, &mut self.confirm);
            return;
        }
        if state.mode == Mode::Codes { return; }
        let page = match &state.data { Some(Data::Catalog(page)) => Some(page), _ => None };
        let more = state.search.has_more(page);
        if state.search.bar(ui, "Reward name, key or classic code", more) {
            self.notice.clear();
            self.gifts_load();
            return;
        }
        let Some(page) = page else { return };
        if state.mode == Mode::Create {
            ui.columns(2, |cols| {
                catalog_ui(&mut cols[0], page, |ui, gift| {
                    let picked = state.draft.rewards.iter().any(|r| r.key == gift.key);
                    let button = egui::Button::new(if picked { "Added" } else { "Add" });
                    if ui.add_enabled(!picked && state.draft.rewards.len() < 8, button).clicked() {
                        state.draft.rewards.push(gift.clone());
                    }
                });
                scroll(&mut cols[1], "staff-code-draft", |ui| state.draft.ui(ui, target.as_ref(), &mut self.confirm));
            });
        } else {
            let valid = if let Some(p) = &target {
                heading(ui, &format!("{} · Account #{}", p.label, p.account), 18.0);
                note_ui(ui, &mut state.note, "Optional gift note")
            } else {
                ui.colored_label(SOFT, "Choose a character in Players first. Gifts wait in Marketplace > Claim, even when the player is offline.");
                false
            };
            catalog_ui(ui, page, |ui, gift| {
                if ui.add_enabled(valid, egui::Button::new("Review gift")).clicked()
                    && let Some(p) = &target
                {
                    self.confirm = Some(gift.send(p, state.note.trim()));
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reward(ids: &[i32]) -> Reward {
        Reward {
            key: format!("parcel-{}", ids[0]),
            name: "Prize".into(),
            per: "character".into(),
            code: None,
            items: ids.iter().map(|&item_id| Item { item_id, count: 1 }).collect(),
            coins: 0,
        }
    }

    #[test]
    fn bundle_limit_counts_distinct_items_and_refuses_silent_caps() {
        let mut event = Event {
            rewards: vec![reward(&[1, 2, 3, 4]), reward(&[5, 6, 7, 8, 1])],
            ..Event::default()
        };
        assert_eq!(event.problem(), None);
        event.rewards.push(reward(&[9]));
        assert!(event.problem().is_some());
        event.rewards.pop();
        event.rewards[0].coins = 1_000_000;
        event.rewards[1].coins = 1;
        assert!(event.problem().is_some());
        event.rewards[1].coins = 0;
        event.rewards[0].items[0].count = u32::MAX;
        assert!(event.problem().is_some());
    }

    #[test]
    fn winner_code_cannot_fall_back_to_public_and_zero_days_means_today() {
        let p = Recipient { character: 36, account: 7, label: "Pip #36".into() };
        let mut event = Event { rewards: vec![reward(&[1])], days: 0, bind: true, ..Event::default() };
        assert!(event.review(None).is_none());
        let winner = event.review(Some(&p)).unwrap();
        assert_eq!(winner.body["character_id"], 36);
        assert_eq!(winner.body["expires_days"], 0);
        assert!(winner.detail.contains("Only account #7"));
        event.bind = false;
        let public = event.review(Some(&p)).unwrap();
        assert!(public.body["character_id"].is_null());
        assert!(public.detail.contains("Any account"));
    }

    #[test]
    fn receipt_shows_the_issued_code_and_rejects_a_different_stored_code() {
        let event = Event { rewards: vec![reward(&[3])], ..Event::default() };
        let change = event.review(None).unwrap();
        let mut reply = json!({"code":"FR-ABCD-2345", "row":{"code":"FR-ABCD-2345", "enabled":true}});
        assert!(receipt(&change, &reply).unwrap().contains("FR-ABCD-2345"));
        reply["row"]["code"] = json!("FR-EFGH-6789");
        assert!(receipt(&change, &reply).is_err());
    }
}
