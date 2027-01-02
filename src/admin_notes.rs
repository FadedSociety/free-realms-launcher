use super::*;

const ACTIONS: [&str; 8] = ["warn", "mute", "unmute", "kick", "ban", "unban", "jail", "release"];
const NOTE_LIMIT: usize = 500;

#[derive(Default)]
pub(super) struct State {
    case: Option<Data>,
    draft: String,
    moderation: bool,
    action: &'static str,
    search: String,
}

impl State {
    pub(super) fn accept(&mut self, data: Data) {
        self.case = Some(data);
    }
}

pub(super) struct Data {
    guid: u64,
    account: u64,
    player: String,
    sanctions: String,
    notes: Vec<Entry>,
    moderation: Vec<Entry>,
}

struct Entry {
    action: &'static str,
    title: String,
    byline: String,
    message: String,
    delivery: Option<&'static str>,
    searchable: String,
}

// March-based Gregorian years, grouped in 400-year eras. The realm uses Unix seconds.
fn utc(seconds: u64) -> String {
    let days = seconds / 86400 + 719468;
    let day = days % 146097;
    let year = (day - day / 1460 + day / 36524 - day / 146096) / 365;
    let ordinal = day - (365 * year + year / 4 - year / 100);
    let month = (5 * ordinal + 2) / 153;
    let date = ordinal + 1 - (153 * month + 2) / 5;
    let year = days / 146097 * 400 + year + u64::from(month >= 10);
    let month = (month + 2) % 12 + 1;
    format!("{year:04}-{month:02}-{date:02} {:02}:{:02}:{:02} UTC",
        seconds / 3600 % 24, seconds / 60 % 60, seconds % 60)
}

impl Entry {
    fn read(row: &Value, action: &'static str) -> Option<Self> {
        let staff = &row["staff"];
        let mut byline = format!("{}  ·  {} #{}  ·  {}", utc(row["time"].as_u64()?),
            staff["name"].as_str()?, staff["account_id"].as_u64()?, row["via"].as_str()?);
        let mut title = String::new();
        let message = if action == "note" {
            row["after"]["text"].as_str()?
        } else {
            title.push_str(action);
            let target = &row["target"];
            if let Some(name) = target["name"].as_str() {
                let _ = write!(title, "  ·  {name}");
            }
            if let Some(id) = target["character_id"].as_u64() {
                let _ = write!(title, " #{id}");
            }
            if matches!(action, "mute" | "ban") {
                if let Some(minutes) = row["after"]["minutes"].as_u64() {
                    let _ = write!(byline, "  ·  {minutes} min");
                } else if matches!(row["after"].get("minutes"), Some(Value::Null)) {
                    byline.push_str("  ·  Until lifted");
                }
            }
            row["reason"].as_str().filter(|s| !s.is_empty()).unwrap_or("No reason recorded.")
        };
        let delivery = if action == "warn" { warning_delivery(row) } else { None };
        let searchable = format!("{title}\n{byline}\n{message}").to_lowercase();
        Some(Self { action, title, byline, message: message.to_owned(), delivery, searchable })
    }

    fn matches(&self, action: &str, query: &str) -> bool {
        (action.is_empty() || self.action == action) && self.searchable.contains(query)
    }
}

impl Data {
    // The profile scopes notes to this character, but moderation to the whole account.
    // Keep only case fields, not the full character save or arbitrary audit payloads.
    fn read(profile: &Value, guid: u64, account: u64) -> Option<Self> {
        let identity = &profile["identity"];
        if identity["character_id"] != guid || identity["account"] != account {
            return None;
        }
        let player = format!("{}  #{guid}", identity["name"].as_str()?);
        let mut sanctions = String::new();
        let status = &profile["sanctions"];
        for (flag, expiry, label) in [("muted", "muted_until", "Muted"), ("banned", "banned_until", "Banned")] {
            if status[flag].as_bool()? {
                if !sanctions.is_empty() { sanctions.push_str("  ·  "); }
                let until = status[expiry].as_u64()?;
                let until = if until == u64::MAX { "lifted".to_owned() } else { utc(until) };
                let _ = write!(sanctions, "{label} until {until}");
            }
        }
        let notes = profile["notes"].as_array()?.iter().map(|row| {
            if row["action"] != "note" || row["target"]["character_id"] != guid { return None; }
            Entry::read(row, "note")
        }).collect::<Option<_>>()?;
        let moderation = profile["moderation"].as_array()?.iter().map(|row| {
            if row["target"]["account_id"] != account { return None; }
            let action = ACTIONS.into_iter().find(|&action| row["action"] == action)?;
            Entry::read(row, action)
        }).collect::<Option<_>>()?;
        Some(Self { guid, account, player, sanctions, notes, moderation })
    }

    fn review(&self, note: &str) -> Write {
        Write {
            path: format!("/players/{}/notes", self.guid),
            body: json!({"text": note}),
            title: format!("Add staff note to {}", self.player),
            detail: format!("Account #{} · This character only. The player won't receive a message.\n\n{note}", self.account),
        }
    }
}

// A successful POST returns the character's recent notes, not a moderation receipt.
pub(super) fn saved(change: &Write, response: &Value, me: &Value) -> Result<String, String> {
    let guid = change.path.strip_prefix("/players/").and_then(|p| p.strip_suffix("/notes"))
        .and_then(|id| id.parse::<u64>().ok());
    if let (Some(guid), Some(staff), Some(note), Some(rows)) =
        (guid, me["account"].as_u64(), change.body["text"].as_str(), response.as_array())
        && rows.iter().any(|row| row["action"] == "note" && row["target"]["character_id"] == guid
            && row["staff"]["account_id"] == staff && row["after"]["text"] == note)
    {
        return Ok(format!("{}: done.", change.title));
    }
    Err("The realm did not return the new staff note. Refresh Notes before trying again.".into())
}

impl Panel {
    pub(super) fn notes_load(&mut self) {
        self.notes.case = None;
        let Some(p) = self.player() else { return };
        let (guid, account) = (p.character_id, p.account);
        self.request(move |s| {
            let profile = s.get(&format!("/players/{guid}"))?;
            Data::read(&profile, guid, account).map(Reply::Notes)
                .ok_or_else(|| "The case data did not match the selected player. Refresh Players.".into())
        });
    }

    pub(super) fn notes_ui(&mut self, ui: &mut Ui) {
        let Some(session) = &self.session else { return };
        let State { case, draft, moderation, action, search } = &mut self.notes;
        let Some(data) = case.as_ref() else { return };
        ui.push_id(("case", data.guid), |ui| scroll(ui, "staff-case", |ui| {
            heading(ui, &format!("{}  ·  Account #{}", data.player, data.account), 20.0);
            if data.sanctions.is_empty() {
                ui.colored_label(SOFT, "No active mute or ban on this account.");
            } else {
                ui.colored_label(CORAL, &data.sanctions);
            }
            ui.horizontal_wrapped(|ui| {
                let previous = *moderation;
                ui.selectable_value(moderation, false, format!("Character notes ({})", data.notes.len()));
                ui.selectable_value(moderation, true, format!("Account moderation ({})", data.moderation.len()));
                if previous != *moderation {
                    search.clear();
                    *action = "";
                }
            });
            if !*moderation && allowed(&session.me, "note") {
                ui.add(egui::TextEdit::multiline(draft).desired_width(f32::INFINITY).desired_rows(2)
                    .char_limit(NOTE_LIMIT).hint_text("Add a staff-only note about this character. In-game details only."));
                let note = draft.trim();
                let count = note.chars().count();
                let control = note.chars().any(char::is_control);
                ui.horizontal_wrapped(|ui| {
                    if primary(ui, "Review note", (1..=NOTE_LIMIT).contains(&count) && !control) {
                        self.confirm = Some(data.review(note));
                    }
                    ui.colored_label(SOFT, format!("{count} / {NOTE_LIMIT} characters"));
                    if control { ui.colored_label(CORAL, "Remove line breaks and control characters."); }
                });
            }
            let entries = if *moderation { &data.moderation } else { &data.notes };
            if entries.is_empty() {
                ui.label(if *moderation { "No moderation records returned for this account." } else { "No notes returned for this character." });
                return;
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if *moderation {
                    egui::ComboBox::from_id_salt("case-action")
                        .selected_text(if action.is_empty() { "All actions" } else { *action })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(action, "", "All actions");
                            for op in ACTIONS { ui.selectable_value(action, op, op); }
                        });
                }
                ui.add(egui::TextEdit::singleline(search).char_limit(100).desired_width(250.0)
                    .hint_text(if *moderation { "Staff, target, date or reason" } else { "Staff, date or note text" }));
                if (!search.is_empty() || !action.is_empty()) && ui.button("Clear filters").clicked() {
                    search.clear();
                    *action = "";
                }
            });
            if entries.len() == 50 { ui.colored_label(SOFT, "Showing the latest 50 records. See History for older activity."); }
            let query = search.trim().to_lowercase();
            let mut found = false;
            for entry in entries.iter().filter(|e| e.matches(action, &query)) {
                found = true;
                ui.separator();
                if !entry.title.is_empty() { heading(ui, &entry.title, 16.0); }
                ui.colored_label(SOFT, &entry.byline);
                ui.label(&entry.message);
                if let Some(delivery) = entry.delivery { ui.colored_label(SOFT, delivery); }
            }
            if !found { ui.label("No records match these filters."); }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_handles_leap_days_and_century_boundaries() {
        assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc(951_868_799), "2000-02-29 23:59:59 UTC");
        assert_eq!(utc(4_107_542_400), "2100-03-01 00:00:00 UTC");
    }

    #[test]
    fn case_separates_character_notes_from_account_actions_and_rejects_wrong_receipts() {
        let mut profile = json!({
            "identity":{"character_id":12,"account":1,"name":"Pip"},
            "sanctions":{"muted":false,"banned":true,"banned_until":u64::MAX},
            "moderation":[{"action":"unban","time":12,"via":"chat","reason":"Appeal accepted",
                "staff":{"name":"Jo","account_id":3},"target":{"account_id":1,"character_id":13,"name":"Rae"}}],
            "notes":[{"action":"note","time":13,"via":"panel","staff":{"name":"Jo","account_id":3},
                "target":{"character_id":12},"after":{"text":"Checked report","undo":"hidden-key"}}]
        });
        let case = Data::read(&profile, 12, 1).unwrap();
        assert_eq!(case.sanctions, "Banned until lifted");
        assert!(case.moderation[0].matches("unban", "appeal"));
        assert!(!case.moderation[0].matches("ban", ""));
        assert!(case.moderation[0].matches("", "rae"));
        assert!(!case.notes[0].matches("", "hidden-key"));
        let write = case.review("Checked report");
        let me = json!({"account":3});
        assert!(saved(&write, &profile["notes"], &me).is_ok());
        assert!(saved(&write, &profile["notes"], &json!({"account":4})).is_err());
        assert!(saved(&case.review("Different"), &profile["notes"], &me).is_err());
        profile["notes"][0]["target"]["character_id"] = json!(13);
        assert!(saved(&write, &profile["notes"], &me).is_err());
        assert!(Data::read(&profile, 12, 1).is_none());
    }
}
