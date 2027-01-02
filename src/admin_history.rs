use super::*;

use std::time::{SystemTime, UNIX_EPOCH};

// Like Search, keep edits separate from the filters used by Next, Back and Refresh.
#[derive(Default)]
pub(super) struct Filters {
    staff: String,
    action: String,
    applied_staff: String,
    applied_action: String,
}

impl Filters {
    pub(super) fn path(&self, target: &Search) -> String {
        let mut path = target.path("audit", "player");
        for (key, value) in [("staff", &self.applied_staff), ("action", &self.applied_action)] {
            if !value.is_empty() {
                let _ = write!(path, "&{key}=");
                Search::encode(&mut path, value);
            }
        }
        path
    }

    fn apply(&mut self) {
        self.applied_staff.clear();
        self.applied_staff.push_str(self.staff.trim());
        self.applied_action.clear();
        for word in self.action.split_whitespace() {
            if !self.applied_action.is_empty() { self.applied_action.push('_'); }
            self.applied_action.push_str(word);
        }
        self.applied_action.make_ascii_lowercase();
    }

    fn bar(&mut self, ui: &mut Ui, target: &mut Search, next: bool) -> bool {
        let mut submit = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("Staff");
            let staff = ui.add(egui::TextEdit::singleline(&mut self.staff)
                .hint_text("Name or account ID").desired_width(156.0).char_limit(64));
            ui.label("Action");
            let action = ui.add(egui::TextEdit::singleline(&mut self.action)
                .hint_text("Any action").desired_width(135.0).char_limit(64));
            submit = (staff.lost_focus() || action.lost_focus())
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            egui::ComboBox::from_id_salt("audit-actions").selected_text("Choose").show_ui(ui, |ui| {
                for name in ["", "login", "note", "warn", "mute", "unmute", "kick", "ban", "unban",
                    "jail", "release", "mail", "announce", "inventory_add", "inventory_remove", "coins",
                    "station_cash", "credit_intent", "credit_refused", "jobs", "quests", "undo",
                    "gift_send", "gift_code", "gift_code_revoke", "gift_offer", "scenery"]
                {
                    let label = if name.is_empty() { "Any action".into() } else { name.replace('_', " ") };
                    if ui.selectable_label(self.action == name, label).clicked() {
                        self.action = name.into();
                        submit = true;
                    }
                }
            });
            if ui.button("Clear all").clicked() {
                *self = Self::default();
                *target = Search::default();
                submit = true;
            }
        });
        let changed = target.bar(ui, "Target name, character or account ID", next);
        if submit {
            target.applied = target.input.trim().to_owned();
            target.offset = 0;
        }
        if submit || target.submitted {
            self.apply();
        }
        submit || changed
    }
}

fn describe(row: &Value, side: &str) -> String {
    let value = &row[side];
    let mut out = String::new();
    if matches!(text(&row["action"]), "ban" | "unban" | "mute" | "unmute" | "kick") {
        let state = value.get("sanctions").unwrap_or(value);
        let at = row["time"].as_u64().unwrap_or_default();
        for (key, label) in [("muted_until", "muted"), ("banned_until", "banned")] {
            if let Some(end) = state[key].as_u64().filter(|end| *end > at) {
                if !out.is_empty() { out.push_str(" · "); }
                if end == u64::MAX {
                    let _ = write!(out, "{label} until lifted");
                } else {
                    let _ = write!(out, "{label} ({} min left)", (end - at).div_ceil(60));
                }
            }
        }
        return if out.is_empty() { "No active mute or ban".into() } else { out };
    }

    // Show human-facing snapshots, not the full reversible save delta, keys or redemption codes.
    let Some(fields) = value.as_object() else { return out };
    for (key, field) in fields {
        let label = match key.as_str() {
            "coins" => "Coins", "station_cash" => "Station Cash", "items" => "Items",
            "worn" => "Equipped", "quests" => "Quest", "job_xp" => "Job XP",
            "active_job" => "Active job", "jobs_learned" => "Learned jobs",
            "jailed" => "Jailed", "role" => "Role", "enabled" => "Enabled",
            "expected" => "Expected", "proposed" => "Proposed", "currency" => "Currency",
            "name" => "Name", "position" => "Position", "zone_name" => "Zone",
            "delivered" if field.is_u64() => "Delivered",
            "to" if field.is_string() && row["action"] != "mail" => "To",
            "key" if row["action"] == "gift_offer" => "Gift",
            _ => continue,
        };
        if !out.is_empty() { out.push_str(" · "); }
        out.push_str(label);
        out.push_str(": ");
        match field {
            Value::Array(entries) => {
                if entries.is_empty() { out.push_str("none"); }
                for (i, entry) in entries.iter().enumerate() {
                    if i != 0 { out.push_str(", "); }
                    if let Some(id) = entry.get("item_id") {
                        let _ = write!(out, "{} × {} #{id}", entry["count"], entry["name"].as_str().unwrap_or("item"));
                    } else if let Some(slot) = entry.get("slot") {
                        let _ = write!(out, "slot {slot} → #{}", entry["instance"]);
                    } else if let Value::Number(n) = entry {
                        let _ = write!(out, "{n}");
                    } else if let Some(pair) = entry.as_array().filter(|pair| pair.len() == 2) {
                        let _ = write!(out, "{} × item #{}", pair[1], pair[0]);
                    } else {
                        out.push_str(text(entry));
                    }
                }
            }
            Value::Object(entries) => {
                for (i, (id, status)) in entries.iter().enumerate() {
                    if i != 0 { out.push_str(", "); }
                    let _ = write!(out, "#{id} ");
                    match status {
                        Value::Null => out.push_str("not started"),
                        Value::String(s) => out.push_str(s),
                        _ => { let _ = write!(out, "{status}"); }
                    }
                }
            }
            Value::String(s) => out.push_str(s),
            Value::Bool(on) => out.push_str(if *on { "yes" } else { "no" }),
            _ => { let _ = write!(out, "{field}"); }
        }
    }
    out
}

fn mail_status(row: &Value, jobs: &[Value]) -> (Color32, String) {
    let after = &row["after"];
    let Some(id) = after["job"].as_u64() else { return (SOFT, "Delivery status unavailable".into()) };
    // Job IDs restart with the realm; never attach a newer delivery to an old letter.
    let Some(job) = jobs.iter().find(|job| job["job_id"] == id && row["time"].is_u64()
        && job["queued_at"] == row["time"] && job["total"] == after["recipients"]
        && job["to_summary"] == after["to"]) else {
        return (SOFT, format!("Job #{id} · Delivery status unavailable"));
    };
    let (color, state) = match text(&job["state"]) {
        "queued" => (GOLD, "Queued"),
        "running" => (GOLD, "Sending"),
        "done" if job["skipped"] == 0 => (MINT, "Complete"),
        "done" => (CORAL, "Finished with skips"),
        _ => (SOFT, "Unknown status"),
    };
    (color, format!("Job #{id} · {state} · {} of {} delivered · {} skipped", job["done"], job["total"], job["skipped"]))
}

fn undo_key<'a>(row: &'a Value, me: &Value) -> Option<&'a str> {
    let permission = match text(&row["action"]) {
        action @ ("coins" | "jobs" | "quests") => action,
        "inventory_add" | "inventory_remove" | "undo" => "inventory",
        _ => return None,
    };
    let key = row["after"]["undo"].as_str()?;
    (me["role"] == "admin" && allowed(me, permission) && row["target"]["character_id"].is_u64()
        && row["after"]["change"].as_object().is_some_and(|change| !change.is_empty())
        && key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())).then_some(key)
}

impl Panel {
    pub(super) fn history_ui(&mut self, ui: &mut Ui) {
        let next = self.audit.has_more(self.history.as_ref());
        if self.audit_filters.bar(ui, &mut self.audit, next) {
            self.notice.clear();
            self.load(Page::History);
            return;
        }
        let (Some(log), Some(session)) = (&self.history, &self.session) else { return };
        if log.rows.is_empty() {
            ui.label("No staff activity on this page. Try a different filter or clear all.");
            return;
        }
        let mut matches = format!("{} matching actions · Newest first", log.total);
        for (label, value) in [
            ("Target", &self.audit.applied),
            ("Staff", &self.audit_filters.applied_staff),
            ("Action", &self.audit_filters.applied_action),
        ] {
            if !value.is_empty() { let _ = write!(matches, " · {label}: {value}"); }
        }
        ui.colored_label(SOFT, matches);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        scroll(ui, "staff-history", |ui| {
            for (i, row) in log.rows.iter().enumerate() {
                let action = text(&row["action"]);
                let after = &row["after"];
                let target = &row["target"];
                let staff = &row["staff"];
                let mut what = action.replace('_', " ");
                if let Some(id) = target["character_id"].as_u64() {
                    let _ = write!(what, " · {} #{id}", text(&target["name"]));
                }
                if let Some(account) = target["account_id"].as_u64() {
                    let _ = write!(what, " · Account #{account}");
                }
                let before = describe(row, "before");
                let result = describe(row, "after");
                let summary = text(&after["summary"]);
                ui.horizontal_wrapped(|ui| {
                    heading(ui, &what, 16.0);
                    if let Some(key) = undo_key(row, &session.me) {
                        if log.rows[..i].iter().any(|r| r["after"]["undid"] == key) {
                            ui.colored_label(SOFT, "Undone");
                        } else if ui.button("Review undo").clicked() {
                            self.confirm = Some(Write {
                                path: "/undo".into(), body: json!({"undo":key}),
                                title: format!("Undo {what}"),
                                detail: format!("Original change by {}: {summary}\nRecorded after: {result}\nRestore: {before}\nThe realm will refuse if already undone or if the affected state has changed.", text(&staff["name"])),
                            });
                        }
                    }
                });
                let mut by = format!("{} · Staff #{} · {}", text(&staff["name"]), staff["account_id"], text(&row["via"]));
                if let Some(time) = row["time"].as_u64() {
                    let seconds = now.saturating_sub(time);
                    match seconds {
                        0..60 => by.push_str(" · just now"),
                        60..3600 => { let _ = write!(by, " · {} min ago", seconds / 60); }
                        3600..86400 => { let _ = write!(by, " · {} h ago", seconds / 3600); }
                        _ => { let _ = write!(by, " · {} d ago", seconds / 86400); }
                    }
                    let _ = write!(by, " · {:02}:{:02}:{:02} UTC", time / 3600 % 24, time / 60 % 60, time % 60);
                }
                ui.colored_label(SOFT, by);
                if action == "warn" && let Some(delivery) = warning_delivery(row) {
                    ui.label(delivery);
                }
                if action == "mail" {
                    ui.label(format!("{} → {} · {}", text(&after["from"]), text(&after["to"]), text(&after["subject"])));
                    let attachments = &after["attachments"];
                    if let Some(coins) = attachments["coins"].as_u64().filter(|n| *n > 0) {
                        ui.label(format!("{coins} coins"));
                    }
                    for pair in attachments["items"].as_array().into_iter().flatten() {
                        ui.label(format!("{} × item #{}", pair[1], pair[0]));
                    }
                    let (color, status) = mail_status(row, &self.mail_jobs);
                    ui.colored_label(color, status).on_hover_text("Refresh History for the latest delivery status.");
                }
                if action == "credit_intent" {
                    ui.colored_label(GOLD, "Request only. Check the matching credit or refusal before taking action.");
                }
                if let Some(reference) = after["grant_id"].as_str() {
                    ui.colored_label(SOFT, format!("Credit reference: {reference}"));
                }
                for detail in [summary, text(&after["text"]), text(&after["result"]), text(&after["note"])] {
                    if !detail.is_empty() { ui.label(detail); }
                }
                if let Some(reason) = row["reason"].as_str() { ui.label(format!("Reason: {reason}")); }
                if !before.is_empty() { ui.colored_label(SOFT, format!("Before: {before}")); }
                if !result.is_empty() { ui.label(format!("After: {result}")); }
                ui.separator();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_uses_combined_submitted_filters_not_pending_edits() {
        let mut filters = Filters { staff: " Jo & Li ".into(), action: "Inventory Add".into(), ..Default::default() };
        filters.apply();
        filters.staff.clear();
        filters.action = "ban".into();
        let target = Search { applied: "A+B".into(), offset: 2, ..Default::default() };
        assert_eq!(filters.path(&target), "/audit?page=3&player=A%2BB&staff=Jo%20%26%20Li&action=inventory_add");
    }

    #[test]
    fn undo_requires_admin_permission_and_a_reversible_character_edit() {
        let mut row = json!({"action":"coins", "target":{"character_id":8}, "before":{"coins":1},
            "after":{"coins":7,"undo":"0123456789abcdef0123456789abcdef","change":{"coins":[1,7]}}});
        let mut me = json!({"role":"moderator","permissions":["coins"]});
        assert_eq!(undo_key(&row, &me), None);
        me["role"] = json!("admin");
        assert_eq!(undo_key(&row, &me), Some("0123456789abcdef0123456789abcdef"));
        assert_eq!(describe(&row, "after"), "Coins: 7");
        row["action"] = json!("quests");
        assert_eq!(undo_key(&row, &me), None);
        row["action"] = json!("coins");
        row["after"]["change"] = Value::Null;
        assert_eq!(undo_key(&row, &me), None);
    }

    #[test]
    fn sanctions_show_the_state_at_the_time_of_the_action() {
        let row = json!({"time":1000, "action":"unban",
            "before":{"muted_until":999, "banned_until":u64::MAX},
            "after":{"sanctions":{"muted_until":999}}});
        assert_eq!(describe(&row, "before"), "banned until lifted");
        assert_eq!(describe(&row, "after"), "No active mute or ban");
    }

    #[test]
    fn an_old_job_number_is_not_proof_of_delivery() {
        let row = json!({"time":100,"after":{"job":4,"to":"everyone","recipients":3}});
        let mut jobs = [json!({"job_id":4,"queued_at":200,"to_summary":"everyone","total":3,"state":"done","done":2,"skipped":1})];
        assert!(mail_status(&row, &jobs).1.contains("unavailable"));
        jobs[0]["queued_at"] = json!(100);
        let (color, status) = mail_status(&row, &jobs);
        assert_eq!(color, CORAL);
        assert!(status.contains("2 of 3 delivered · 1 skipped"));
    }
}
