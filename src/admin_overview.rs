use super::*;
use std::{cmp::Reverse, collections::BTreeMap, time::Instant};

#[derive(Default)]
pub(super) struct State {
    snapshot: Option<Data>,
}

impl State {
    pub(super) fn accept(&mut self, data: Data) {
        self.snapshot = Some(data);
    }
}

#[derive(Deserialize)]
struct Status {
    online: usize,
    uptime_s: u64,
    saves_ok: bool,
}

#[derive(Deserialize)]
struct Online {
    character_id: u64,
    name: String,
    zone: Option<u32>,
    zone_name: Option<String>,
}

#[derive(Deserialize)]
struct Powers {
    character_id: Option<u64>,
    frozen: Vec<u64>,
    jailed: Vec<u64>,
}

#[derive(Default)]
struct Area {
    name: String,
    players: Vec<(u64, String)>,
}

pub(super) struct Data {
    status: Status,
    checked: Instant,
    areas: Vec<Area>,
    holds: BTreeMap<u64, (&'static str, String)>,
    listed: usize,
}

pub(super) fn fetch(session: &Session) -> Result<Reply, String> {
    let status = decode(session.get("/status")?)?;
    let players = decode(session.get("/players/online")?)?;
    let powers = decode(session.get("/powers")?["state"].take())?;
    Ok(Reply::Overview(Data::new(status, players, powers)))
}

impl Data {
    fn new(status: Status, players: Vec<Online>, powers: Powers) -> Self {
        let listed = players.len();
        // Jail survives logout, and a character can be both frozen and jailed.
        let mut holds = BTreeMap::new();
        for id in powers.frozen {
            holds.insert(id, ("Frozen", String::new()));
        }
        for id in powers.jailed {
            holds.entry(id).and_modify(|hold| hold.0 = "Frozen and jailed")
                .or_insert(("Jailed", String::new()));
        }
        let mut zones = BTreeMap::<Option<u32>, Area>::new();
        for p in players {
            let area = zones.entry(p.zone).or_default();
            if area.name.is_empty() && let Some(name) = p.zone_name {
                area.name = name;
            }
            let id = p.character_id;
            let you = if Some(id) == powers.character_id { " (you)" } else { "" };
            let label = format!("{}{}  #{id}", p.name, you);
            if let Some((_, name)) = holds.get_mut(&id) {
                name.clone_from(&label);
            }
            area.players.push((id, label));
        }
        for (id, (_, name)) in &mut holds {
            if name.is_empty() {
                *name = format!("Character #{id}");
            }
        }
        // Group by zone ID, not by a scene name that may be absent while loading.
        let mut zones: Vec<_> = zones.into_iter().collect();
        zones.sort_unstable_by_key(|(id, area)| (id.is_none(), Reverse(area.players.len()), *id));
        let areas = zones.into_iter().map(|(id, mut area)| {
            area.name = match id {
                None => "Loading".into(),
                Some(0) => "Open world".into(),
                Some(id) if area.name.trim().is_empty() => format!("Zone {id}"),
                Some(id) => format!("{}  ·  Zone {id}", area.name),
            };
            area
        }).collect();
        Self { status, checked: Instant::now(), areas, holds, listed }
    }
}

impl Panel {
    pub(super) fn overview_load(&mut self) {
        self.overview.snapshot = None;
        self.request(fetch);
    }

    pub(super) fn overview_ui(&mut self, ui: &mut Ui) {
        let (Some(data), Some(session)) = (&self.overview.snapshot, &self.session) else { return };
        let me = &session.me;
        let mut page = None;
        let mut character = None;
        scroll(ui, "staff-overview", |ui| {
            let status = &data.status;
            let age = data.checked.elapsed().as_secs();
            ui.ctx().request_repaint_after(Duration::from_secs(60 - age % 60));
            egui::Frame::new().fill(SEA).corner_radius(10).inner_margin(10).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    heading(ui, &format!("{} online", status.online), 23.0);
                    let up = status.uptime_s;
                    ui.label(format!("Up {} h {} min", up / 3600, up / 60 % 60));
                    if status.saves_ok { ui.colored_label(MINT, "Save check passed"); }
                    if age < 60 {
                        ui.colored_label(SOFT, "Updated just now");
                    } else {
                        ui.colored_label(SOFT, format!("Updated {} min ago", age / 60));
                    }
                });
                if !status.saves_ok {
                    ui.colored_label(CORAL, "Save check failed. Pause character edits and check the realm's account and save folders before continuing.");
                }
                if data.listed != status.online {
                    ui.colored_label(SOFT, format!("The roster listed {} characters. Refresh to check for joins or departures.", data.listed));
                }
            });
            ui.horizontal_wrapped(|ui| {
                heading(ui, "Player holds", 18.0);
                if ui.button("Staff history").clicked() { page = Some(Page::History); }
                if allowed(me, "powers") && ui.button("Powers").clicked() { page = Some(Page::Powers); }
            });
            if data.holds.is_empty() {
                ui.colored_label(SOFT, "No frozen or jailed characters.");
            } else {
                for (&id, (kind, name)) in &data.holds {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(CORAL, *kind);
                        if ui.button(name.as_str()).on_hover_text("Review character").clicked() {
                            character = Some(id);
                        }
                    });
                }
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                heading(ui, "Host an event", 18.0);
                if allowed(me, "announce") && ui.button("Announce").clicked() { page = Some(Page::Announce); }
                if me["role"] == "admin" && allowed(me, "powers") && ui.button("Spawn guest").clicked() {
                    page = Some(Page::Spawn);
                }
                if allowed(me, "gifts") && ui.button("Gifts & codes").clicked() { page = Some(Page::Gifts); }
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                heading(ui, "Busy areas", 18.0);
                if ui.button("Live map").clicked() { page = Some(Page::Map); }
                if ui.button("Find a player").clicked() { page = Some(Page::Players); }
            });
            if data.areas.is_empty() && status.online == 0 {
                ui.colored_label(SOFT, "Nobody online yet. Join the game and refresh, or find an offline character in Players.");
            }
            for area in &data.areas {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(format!("{}  ·  {}", area.name, area.players.len()));
                    for (id, name) in &area.players {
                        if ui.button(name.as_str()).on_hover_text("Open character").clicked() {
                            character = Some(*id);
                        }
                    }
                });
            }
        });
        if let Some(id) = character {
            self.open_character(id);
        } else if let Some(page) = page {
            self.notice.clear();
            self.load(page);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_by_zone_even_when_names_are_missing_or_shared_and_puts_loading_last() {
        let players = decode(json!([
            {"character_id":1,"name":"A","zone":null},
            {"character_id":2,"name":"B","zone":4,"zone_name":"Hall"},
            {"character_id":3,"name":"C","zone":9},
            {"character_id":4,"name":"D","zone":9,"zone_name":"Hall"}
        ])).unwrap();
        let data = Data::new(Status { online: 4, uptime_s: 60, saves_ok: true }, players,
            Powers { character_id: Some(3), frozen: vec![], jailed: vec![] });
        assert_eq!(data.areas[0].name, "Hall  ·  Zone 9");
        assert_eq!(data.areas[0].players, [(3, "C (you)  #3".into()), (4, "D  #4".into())]);
        assert_eq!(data.areas[1].name, "Hall  ·  Zone 4");
        assert_eq!(data.areas[2].name, "Loading");
    }

    #[test]
    fn retains_offline_jails_and_combines_holds_on_the_same_character() {
        let players = decode(json!([{"character_id":7,"name":"River","zone":0}])).unwrap();
        let data = Data::new(Status { online: 1, uptime_s: 9, saves_ok: true }, players,
            Powers { character_id: None, frozen: vec![7], jailed: vec![7, 12] });
        assert_eq!(data.holds[&7], ("Frozen and jailed", "River  #7".into()));
        assert_eq!(data.holds[&12], ("Jailed", "Character #12".into()));
    }
}
