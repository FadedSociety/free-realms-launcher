use super::*;

#[derive(Deserialize)]
pub(super) struct Data {
    state: Live,
}

#[derive(Deserialize)]
struct Live {
    character_id: Option<u64>,
    invisible: bool,
    flying: bool,
    spectating: Option<u64>,
    following: Option<u64>,
    frozen: Vec<u64>,
    jailed: Vec<u64>,
}

impl Live {
    fn held(&self, id: u64) -> bool {
        self.frozen.contains(&id) || self.jailed.contains(&id)
    }
}

#[derive(Default)]
pub(super) struct State {
    live: Option<Live>,
    reason: String,
    metres: Option<u8>,
    label: String,
}

impl State {
    pub(super) fn accept(&mut self, data: Data) {
        self.live = Some(data.state);
    }
}

fn valid_field(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.chars().count() <= limit && !value.chars().any(char::is_control)
}

// The gateway returns prose, not structured waypoints. Never infer a clickable name
// if a separator could be part of a legal 32-character label. Keep the raw list then.
fn waypoint_rows(message: &str) -> Option<&str> {
    let rows = message.strip_prefix("Waypoints: ")?.strip_suffix('.')?;
    let mut previous: Option<&str> = None;
    for row in rows.split("; ") {
        let (name, location) = row.rsplit_once(" (zone ")?;
        let mut parts = location.strip_suffix(')')?.split(", ");
        parts.next()?.parse::<u32>().ok()?;
        parts.next()?.parse::<i64>().ok()?;
        parts.next()?.parse::<i64>().ok()?;
        if parts.next().is_some() || !valid_field(name, 32) || name.trim() != name
            || previous.is_some_and(|last| last.chars().count() + 2 + name.chars().count() <= 32)
        {
            return None;
        }
        previous = Some(row);
    }
    Some(rows)
}

fn waypoint_notice(ui: &mut Ui, message: &str, label: &mut String) {
    let Some(rows) = waypoint_rows(message) else {
        ui.colored_label(MINT, message);
        return;
    };
    ui.colored_label(SOFT, "Choose a saved spot to fill in its name.");
    ui.horizontal_wrapped(|ui| {
        for row in rows.split("; ") {
            if let Some((name, _)) = row.rsplit_once(" (zone ")
                && ui.selectable_label(label.eq_ignore_ascii_case(name), row).clicked()
            {
                label.clear();
                label.push_str(name);
            }
        }
    });
}

impl Panel {
    pub(super) fn powers_load(&mut self) {
        self.powers.live = None;
        self.powers.reason.clear();
        self.request(|s| decode(s.get("/powers")?).map(Reply::Powers));
    }

    pub(super) fn powers_ui(&mut self, ui: &mut Ui) {
        scroll(ui, "staff-powers", |ui| {
            let Some(session) = &self.session else { return };
            let me = &session.me;
            let powers = allowed(me, "powers");
            let moves = allowed(me, "move");
            if me["role"] != "admin" || !(powers || moves) {
                ui.colored_label(SOFT, "Only local admins can use live tools.");
                return;
            }
            let list = self.notice.starts_with("Waypoints: ");
            if !self.notice.is_empty() && !list { ui.colored_label(MINT, &self.notice); }
            let Some(live) = &self.powers.live else {
                ui.label("Refresh to check your in-game character.");
                return;
            };
            let Some(actor) = live.character_id else {
                ui.label("Enter the game on this admin account, then press Refresh.");
                return;
            };
            let character = |id| self.players.as_ref()
                .and_then(|rows| rows.rows.iter().find(|p| p.character_id == id))
                .map_or_else(|| format!("Character #{id}"), Player::label);
            let watching = live.spectating.is_some() || live.following.is_some();
            let free = !watching && !live.held(actor);
            ui.horizontal_wrapped(|ui| {
                heading(ui, &format!("You · {}", character(actor)), 20.0);
                ui.colored_label(MINT, if live.invisible { "Invisible" } else { "Visible" });
                ui.colored_label(SOFT, if live.flying { "Flight on" } else { "Flight off" });
                if let Some(id) = live.spectating {
                    ui.colored_label(GOLD, format!("Spectating {}", character(id)));
                } else if let Some(id) = live.following {
                    ui.colored_label(GOLD, format!("Following {}", character(id)));
                } else {
                    ui.colored_label(SOFT, "Not watching anyone");
                }
            });
            if live.held(actor) { ui.colored_label(CORAL, "Your character is frozen or jailed."); }
            ui.add(egui::TextEdit::singleline(&mut self.powers.reason).desired_width(f32::INFINITY)
                .hint_text("Enter a reason for staff history to enable actions"));
            let reason = self.powers.reason.trim();
            let valid = valid_field(reason, 500);
            if !valid && !reason.is_empty() {
                ui.colored_label(CORAL, "Use up to 500 characters without control characters.");
            }
            let mut change = None;
            let mut review = |path: &str, title: &str, detail: &str, mut body: Value| {
                body["reason"] = json!(reason);
                change = Some(Write {
                    path: path.into(), title: title.into(), body,
                    detail: format!("Your character #{actor}\n{detail}\nReason: {reason}"),
                });
            };
            let clicked = |ui: &mut Ui, label: &str, enabled| {
                ui.add_enabled(valid && enabled, egui::Button::new(label)).clicked()
            };

            // Stopping a watch acts on the staff session, never the roster selection.
            if powers {
                ui.horizontal_wrapped(|ui| {
                    if let Some(id) = live.spectating {
                        if primary(ui, "Stop spectating & return", valid) {
                            review("/powers", "Stop spectating", &format!("Leave {} and return to your starting position and previous visibility.", character(id)), json!({"op":"unspectate"}));
                        }
                    } else if let Some(id) = live.following
                        && primary(ui, "Unfollow", valid)
                    {
                        review("/powers", "Unfollow", &format!("Stop following {} and stay where you are.", character(id)), json!({"op":"unfollow"}));
                    }
                    let (op, button, detail) = if live.invisible {
                        ("visible", "Make visible", "Show your character to other players again.")
                    } else {
                        ("invisible", "Go invisible", "Hide your character and appear offline to friends and guild members.")
                    };
                    if clicked(ui, button, live.spectating.is_none()) {
                        review("/powers", button, detail, json!({"op":op}));
                    }
                    let (op, button, detail) = if live.flying {
                        ("land", "Land", "Restore normal movement checks.")
                    } else {
                        ("fly", "Fly", "Enable the flight exemption. The original game client cannot fly.")
                    };
                    if clicked(ui, button, free) { review("/powers", button, detail, json!({"op":op})); }
                });
                ui.colored_label(SOFT, if watching {
                    "Stop watching before travel or flight changes. Spectating keeps you invisible."
                } else {
                    "Fly changes movement checks only. The original client cannot fly."
                });
            }

            ui.separator();
            let mut metres = self.powers.metres.unwrap_or(3);
            if let Some(p) = self.player() {
                heading(ui, &format!("Selected · {}", p.label()), 18.0);
                if !p.online {
                    ui.colored_label(SOFT, "Offline. Refresh Players or choose an online character there.");
                } else if !p.can_moderate(me) || p.character_id == actor {
                    ui.colored_label(SOFT, "Choose a player on another account below your staff rank.");
                } else {
                    let id = p.character_id;
                    ui.horizontal_wrapped(|ui| {
                        if powers {
                            if clicked(ui, "Spectate", !live.held(actor) && live.spectating != Some(id)) {
                                review("/powers", &format!("Spectate {}", p.label()), "Follow invisibly in game. Stop spectating to return to your starting point.", json!({"op":"spectate", "target":id}));
                            }
                            ui.label("Distance");
                            ui.add(egui::DragValue::new(&mut metres).range(1..=30).suffix(" m"));
                            let follow = if live.following == Some(id) { "Update follow" } else { "Follow" };
                            if clicked(ui, follow, !live.held(actor) && live.spectating.is_none()) {
                                review("/powers", &format!("Follow {}", p.label()), &format!("Stay {metres} m behind this character. Unfollow stops you in place."), json!({"op":"follow", "target":id, "metres":metres}));
                            }
                        }
                    });
                    if moves {
                        let held = live.held(id);
                        ui.horizontal_wrapped(|ui| {
                            for (op, button, enabled, detail) in [
                                ("goto", "Go to", free, "Move your character to this player in the open world."),
                                ("bring", "Bring here", free && !held, "Move this player to your character in the open world."),
                            ] {
                                if clicked(ui, button, enabled) {
                                    review(&format!("/players/{id}/move"), &format!("{button} · {}", p.label()), detail, json!({"op":op}));
                                }
                            }
                            if clicked(ui, "Visit private house", free && valid_field(reason, 240)) {
                                review(&format!("/players/{id}/visit"), &format!("Visit the private house of {}", p.label()),
                                    &format!("Enter account #{}'s house as a read-only guest. You must be in the open world and the owner must be home.", p.account), json!({"account":p.account}));
                            }
                        });
                        if held { ui.colored_label(CORAL, "Frozen or jailed players cannot be brought here."); }
                        ui.colored_label(SOFT, "Visit from the open world while the owner is home. Read-only guest · reason up to 240 characters.");
                    }
                }
            } else {
                ui.colored_label(SOFT, "Choose an online character in Players to spectate, follow, travel or visit.");
            }
            self.powers.metres = Some(metres);

            if powers {
                ui.separator();
                heading(ui, "Your waypoints", 18.0);
                ui.colored_label(SOFT, "Save up to 64 spots. Saving the same name replaces it. Travel stays in your current zone.");
                ui.horizontal_wrapped(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.powers.label).hint_text("Name · 1–32 characters").desired_width(195.0));
                    let name = self.powers.label.trim();
                    let named = valid_field(name, 32);
                    for (op, button, enabled, detail) in [
                        ("waypoint_save", "Save here", named, "Save your current location, replacing any spot with this name (case ignored)."),
                        ("waypoint_go", "Go", named && free, "Move your character to this saved spot in the same zone."),
                        ("waypoint_delete", "Delete", named, "Permanently remove this saved spot from your account."),
                    ] {
                        if clicked(ui, button, enabled) {
                            review("/powers", &format!("{button} · {name}"), detail, json!({"op":op, "label":name}));
                        }
                    }
                    if clicked(ui, "List saved spots", true) {
                        review("/powers", "List saved spots", "Show your account’s waypoints here and in your in-game chat.", json!({"op":"waypoint_list"}));
                    }
                });
                if list { waypoint_notice(ui, &self.notice, &mut self.powers.label); }
            }
            self.confirm = change;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waypoint_list_only_offers_unambiguous_names() {
        let rows = "Cliff lookout (zone 0, -350, 120); Market plaza (zone 2, 4, 5)";
        let message = format!("Waypoints: {rows}.");
        assert_eq!(waypoint_rows(&message), Some(rows));
        // Could be one legal name: "A (zone 0, 1, 2); B".
        assert_eq!(waypoint_rows("Waypoints: A (zone 0, 1, 2); B (zone 0, 3, 4)."), None);
        assert_eq!(waypoint_rows("Waypoints: A; B (zone 0, 1, 2)."), None);
        assert_eq!(waypoint_rows("Waypoints: Mine (zone 0, 2)."), None);
    }

    #[test]
    fn field_limits_count_characters_not_bytes_and_reject_controls() {
        assert!(valid_field(&"é".repeat(32), 32));
        assert!(!valid_field(&"é".repeat(33), 32));
        assert!(!valid_field("a\tb", 500));
        assert!(!valid_field("", 500));
        let reason = "x".repeat(241);
        assert!(!valid_field(&reason, 240));
        assert!(valid_field(&reason, 500));
    }
}
