use super::*;
use std::borrow::Cow;

// Same component limit as the realm's gm_powers::send. It is not a terrain check.
const LIMIT: f32 = 1_000_000.0;

#[derive(Deserialize)]
struct Landmark {
    name: String,
    position: [f32; 3],
}

#[derive(Deserialize)]
struct Online {
    character_id: u64,
    account: u64,
    name: String,
    zone: Option<u32>,
    position: Option<[f32; 3]>,
}

#[derive(Deserialize)]
struct Holds {
    frozen: Vec<u64>,
    jailed: Vec<u64>,
}

#[derive(Clone, Copy)]
enum Destination {
    Position([f32; 3]),
    Beside(u64),
}

struct Entry {
    label: String,
    search: String,
    destination: Destination,
}

impl Entry {
    fn new(label: String, destination: Destination) -> Self {
        Self { search: label.to_lowercase(), label, destination }
    }
}

pub(super) struct Data {
    target: u64,
    online: bool,
    places: Vec<Entry>,
    players: Vec<Entry>,
}

#[derive(Default, PartialEq, Eq, Clone, Copy, Hash)]
enum Mode {
    #[default]
    Places,
    Players,
    Coordinates,
}

#[derive(Default)]
pub(super) struct State {
    data: Option<Data>,
    picker: Picker,
    reason: String,
}

#[derive(Default)]
struct Picker {
    mode: Mode,
    query: String,
    selected: Option<usize>,
    xyz: [String; 3],
}

fn in_bounds(position: [f32; 3]) -> bool {
    position.iter().all(|n| n.is_finite() && n.abs() <= LIMIT)
}

fn coordinates([x, y, z]: &[String; 3]) -> Option<[f32; 3]> {
    let point = [x.trim().parse().ok()?, y.trim().parse().ok()?, z.trim().parse().ok()?];
    in_bounds(point).then_some(point)
}

fn location([x, y, z]: [f32; 3]) -> String {
    format!("X {x}   Y {y}   Z {z}")
}

fn menu(target: u64, account: u64, staff: u64, online: Vec<Online>, holds: Holds, places: Vec<Landmark>)
    -> Result<Data, String>
{
    if holds.jailed.contains(&target) || holds.frozen.contains(&target) {
        return Err("Release this character from jail or unfreeze them in Players before sending them.".into());
    }
    let current = online.iter().find(|p| p.account == account);
    if let Some(p) = current {
        if p.character_id != target {
            return Err("A different character on this account is online. Have them sign out, then refresh.".into());
        }
        if p.zone != Some(0) || p.position.is_none() {
            return Err("Wait for this character to enter the open world, then refresh.".into());
        }
    }
    let is_online = current.is_some();
    let players = online.into_iter().filter(|p| {
        p.account != account && p.account != staff && p.zone == Some(0) && p.position.is_some_and(in_bounds)
    }).map(|p| Entry::new(format!("{}  #{}", p.name, p.character_id), Destination::Beside(p.character_id))).collect();
    let mut places: Vec<_> = places.into_iter().filter(|p| in_bounds(p.position)).map(|p| {
        // A name can identify several landmarks. Show the actual arrival on every row.
        Entry::new(format!("{}\n{}", p.name, location(p.position)), Destination::Position(p.position))
    }).collect();
    places.sort_unstable_by(|a, b| a.search.cmp(&b.search));
    Ok(Data { target, online: is_online, places, players })
}

impl Panel {
    pub(super) fn travel_load(&mut self) {
        self.travel = State::default();
        let Some(p) = self.player() else { return };
        let (target, account) = (p.character_id, p.account);
        self.request(move |s| {
            let staff = s.me["account"].as_u64().ok_or("Missing staff account.")?;
            let places = decode(s.get("/destinations")?)?;
            let online = decode(s.get("/players/online")?)?;
            let holds = decode(s.get("/powers")?["state"].take())?;
            menu(target, account, staff, online, holds, places).map(Reply::Travel)
        });
    }

    pub(super) fn travel_ui(&mut self, ui: &mut Ui) {
        let Some(p) = self.player() else {
            ui.colored_label(SOFT, "Choose a character in Players first.");
            return;
        };
        let Some(session) = &self.session else { return };
        if !allowed(&session.me, "move") || !p.can_moderate(&session.me) {
            ui.colored_label(SOFT, "Only admins can send characters on accounts below their rank.");
            return;
        }
        let (id, account, label) = (p.character_id, p.account, p.label());
        heading(ui, &format!("Send {label}"), 21.0);
        let state = &mut self.travel;
        let Some(data) = state.data.as_ref().filter(|d| d.target == id) else { return };
        let scope = if data.online {
            "Moves the character now. They must be in the open world, conscious and free of activities."
        } else {
            "Offline: changes the saved position for next login. Requires an existing open-world save."
        };
        ui.colored_label(if data.online { SOFT } else { GOLD }, scope);
        let picker = &mut state.picker;
        ui.horizontal_wrapped(|ui| {
            for (mode, title) in [(Mode::Places, "Landmarks"), (Mode::Players, "Beside a player"),
                (Mode::Coordinates, "Coordinates")] {
                if tab_button(ui, mode == picker.mode, title) && mode != picker.mode {
                    picker.mode = mode;
                    picker.query.clear();
                    picker.selected = None;
                }
            }
        });
        ui.columns(2, |columns| {
            let (destination, description) = picker.draw(&mut columns[0], data);
            scroll(&mut columns[1], "travel-review", |ui| {
                heading(ui, "Destination", 18.0);
                ui.colored_label(if destination.is_some() { MINT } else { SOFT }, description.as_ref());
                ui.add_space(4.0);
                ui.label("Reason for staff history");
                ui.add(egui::TextEdit::singleline(&mut state.reason).desired_width(f32::INFINITY)
                    .hint_text("Required · up to 500 characters").char_limit(500));
                let reason = state.reason.trim();
                let valid = !reason.is_empty() && !reason.chars().any(char::is_control);
                if primary(ui, "Review move", valid && destination.is_some()) && let Some(to) = destination {
                    let to = match to {
                        Destination::Position(position) => json!({"zone":0, "position":position}),
                        Destination::Beside(character_id) => json!({"character_id":character_id}),
                    };
                    self.confirm = Some(Write {
                        path: format!("/players/{id}/move"),
                        body: json!({"op":"send", "to":to, "reason":reason}),
                        title: format!("Send {label} · Account #{account}"),
                        detail: format!("Destination: {description}\nMoves immediately if online, or updates the saved position if offline.\nReason: {reason}"),
                    });
                }
            });
        });
    }
}

impl State {
    pub(super) fn accept(&mut self, data: Data) {
        self.data = Some(data);
    }

}

impl Picker {
    fn draw<'a>(&mut self, ui: &mut Ui, data: &'a Data) -> (Option<Destination>, Cow<'a, str>) {
        let (entries, hint) = match self.mode {
            Mode::Places => (&data.places, "Search landmarks"),
            Mode::Players => (&data.players, "Search online names or IDs"),
            Mode::Coordinates => {
                scroll(ui, "travel-xyz", |ui| {
                    ui.colored_label(CORAL, "Use a known clear spot. Coordinates are not adjusted to the ground.");
                    for (axis, value) in ["X", "Y (height)", "Z"].into_iter().zip(&mut self.xyz) {
                        ui.horizontal(|ui| {
                            ui.add_sized([85.0, 24.0], egui::Label::new(axis));
                            ui.add(egui::TextEdit::singleline(value).desired_width(ui.available_width()).char_limit(32));
                        });
                    }
                });
                return match coordinates(&self.xyz) {
                    Some(point) => (Some(Destination::Position(point)), format!("{}\nExact position · no ground check", location(point)).into()),
                    None => (None, "Enter X, Y and Z from -1,000,000 to 1,000,000 each.".into()),
                };
            }
        };
        if entries.is_empty() {
            ui.colored_label(SOFT, if self.mode == Mode::Places {
                "No open-world landmarks available."
            } else {
                "No other players in the open world. Refresh when someone joins."
            });
        } else {
            let changed = ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(hint)
                .desired_width(f32::INFINITY).char_limit(64)).changed();
            let mut list = egui::ScrollArea::vertical().id_salt(("travel-list", self.mode));
            if changed {
                self.selected = None;
                list = list.vertical_scroll_offset(0.0);
            }
            let query = self.query.trim().to_lowercase();
            list.show(ui, |ui| {
                let mut found = false;
                for (i, entry) in entries.iter().enumerate().filter(|(_, e)| e.search.contains(&query)) {
                    found = true;
                    let button = egui::Button::new(entry.label.as_str()).selected(self.selected == Some(i))
                        .min_size(egui::vec2(ui.available_width(), 32.0));
                    if ui.add(button).clicked() { self.selected = Some(i); }
                }
                if !found { ui.colored_label(SOFT, "No matches. Try a shorter search."); }
            });
        }
        match self.selected.and_then(|i| entries.get(i)) {
            Some(entry) => (Some(entry.destination), match entry.destination {
                Destination::Beside(_) => format!("Beside {} at their location when you confirm.", entry.label).into(),
                Destination::Position(_) => Cow::Borrowed(&entry.label),
            }),
            None => (None, "Choose a destination from the list.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_position_requires_three_bounded_finite_numbers() {
        let parse = |y: &str| coordinates(&[" -1000000 ".into(), y.into(), "1000000".into()]);
        assert_eq!(parse("-2.25"), Some([-LIMIT, -2.25, LIMIT]));
        for bad in ["", "NaN", "inf", "-1e99", "1000001", "-1000001", "1,2"] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    fn online(id: u64, zone: Option<u32>) -> Online {
        Online { character_id: id, account: id, name: "Robin".into(), zone, position: Some([1.0; 3]) }
    }

    #[test]
    fn beside_uses_open_world_peer_id_not_a_position_or_staff_character() {
        let players = vec![online(1, Some(0)), online(2, Some(0)), online(3, None), online(4, Some(7)), online(5, Some(0))];
        let data = menu(1, 1, 2, players, Holds { frozen: vec![], jailed: vec![] }, vec![]).unwrap();
        assert_eq!(data.players.len(), 1);
        assert!(matches!(data.players[0].destination, Destination::Beside(5)));
    }

    #[test]
    fn offline_save_is_distinct_from_loading_busy_or_held_character() {
        let available = |players, jailed| menu(1, 1, 2, players, Holds { frozen: vec![], jailed }, vec![]);
        assert!(!available(vec![], vec![]).unwrap().online);
        assert!(available(vec![], vec![1]).is_err());
        assert!(available(vec![online(1, None)], vec![]).is_err());
        assert!(available(vec![online(1, Some(42))], vec![]).is_err());
        let alt = Online { account: 1, ..online(3, Some(0)) };
        assert!(available(vec![alt], vec![]).is_err());
    }
}
