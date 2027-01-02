use super::*;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Names {
    quests: BTreeMap<u32, String>,
}

#[derive(Deserialize)]
struct Journal {
    active: Vec<Entry>,
    done: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    quest_id: u32,
    title: String,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Status {
    Active,
    Completed,
    Other,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Completed => "Completed",
            Self::Other => "Not active or completed",
        }
    }

    fn actions(self) -> &'static [Action] {
        match self {
            Self::Active => &[COMPLETE, ABANDON, RESET],
            Self::Completed => &[RESET],
            Self::Other => &[GRANT, COMPLETE],
        }
    }
}

struct Action {
    op: &'static str,
    label: &'static str,
    effect: &'static str,
}

const GRANT: Action = Action {
    op: "grant",
    label: "Grant quest",
    effect: "Start this quest from the beginning. Earlier quests stay as they are.",
};
const COMPLETE: Action = Action {
    op: "complete",
    label: "Complete with prerequisites",
    effect: "Finish this quest and all unfinished quests it requires. No turn-in rewards are paid.",
};
const ABANDON: Action = Action {
    op: "abandon",
    label: "Abandon quest",
    effect: "Drop this active quest from the journal. The realm keeps its abandoned record.",
};
const RESET: Action = Action {
    op: "reset",
    label: "Reset quest record",
    effect: "Erase this quest's progress and completion, even if it changed since refresh. It may be offered again, not restarted automatically.",
};

struct Quest {
    id: u32,
    title: String,
    status: Status,
}

impl Quest {
    fn label(&self) -> String {
        if self.title.is_empty() { format!("#{}", self.id) }
        else { format!("{}  ·  #{}", self.title, self.id) }
    }

    fn review(&self, action: &Action, character_id: u64, player: &str) -> Write {
        Write {
            path: format!("/players/{character_id}/quests"),
            body: json!({"op":action.op, "quest_id":self.id}),
            title: format!("{} for {player}", action.label),
            detail: format!("{}  ·  {}\n{}\n{}Undo in History is only possible if the affected records still match.",
                self.label(), self.status.label(), action.effect,
                if self.title.is_empty() { "No title available. Verify the quest ID.\n" } else { "" }),
        }
    }
}

pub(super) struct Data {
    character_id: u64,
    quests: Vec<Quest>,
    active: usize,
    done: usize,
}

impl Data {
    fn new(character_id: u64, journal: Journal, mut names: BTreeMap<u32, String>) -> Self {
        let (active, done) = (journal.active.len(), journal.done.len());
        let mut quests = Vec::with_capacity(names.len().max(active + done));
        for (entries, status) in [(journal.active, Status::Active), (journal.done, Status::Completed)] {
            for Entry { quest_id: id, title } in entries {
                // The engine sometimes supplies "Quest <locale string id>", not the quest ID.
                let title = names.remove(&id).filter(|name| !name.trim().is_empty()).unwrap_or_else(|| {
                    if title.strip_prefix("Quest ").is_some_and(|s| s.parse::<u32>().is_ok()) {
                        String::new()
                    } else { title }
                });
                quests.push(Quest { id, title, status });
            }
        }
        quests.extend(names.into_iter().map(|(id, title)| Quest { id, title, status: Status::Other }));
        quests.sort_unstable_by(|a, b| (a.status, &a.title, a.id).cmp(&(b.status, &b.title, b.id)));
        Self { character_id, quests, active, done }
    }
}

#[derive(Default)]
pub(super) struct State {
    data: Option<Data>,
    query: String,
    filter: Option<Status>,
    visible: Vec<usize>,
    selected: Option<usize>,
    direct: Option<Quest>,
}

impl State {
    pub(super) fn accept(&mut self, data: Data) {
        self.data = Some(data);
        self.filter_rows();
    }

    fn filter_rows(&mut self) {
        self.visible.clear();
        self.selected = None;
        self.direct = None;
        let Some(data) = &self.data else { return };
        let query = self.query.trim();
        let digits = query.strip_prefix('#').unwrap_or(query);
        let id = digits.parse::<u32>().ok().filter(|&id| id > 0 && digits.bytes().all(|b| b.is_ascii_digit()));
        let needle = query.to_lowercase();
        for (index, quest) in data.quests.iter().enumerate() {
            if self.filter.is_some_and(|status| status != quest.status) { continue; }
            if let Some(id) = id {
                if quest.id != id { continue; }
            } else if !needle.is_empty() && !quest.title.to_lowercase().contains(&needle) {
                continue;
            }
            self.visible.push(index);
        }
        // /names omits quests without locale text. Only an exact ID outside both journal
        // lists can be used directly; a filter must never hide a completed record here.
        if self.filter.is_none() && self.visible.is_empty() && let Some(id) = id {
            self.direct = Some(Quest { id, title: String::new(), status: Status::Other });
        }
    }
}

impl Panel {
    pub(super) fn quests_load(&mut self) {
        self.quests.data = None;
        let Some(character_id) = self.player().map(|p| p.character_id) else { return };
        self.request(move |s| {
            let names: Names = decode(s.get("/names")?)?;
            let journal = decode(s.get(&format!("/players/{character_id}/quests"))?)?;
            Ok(Reply::Quests(Data::new(character_id, journal, names.quests)))
        });
    }

    pub(super) fn quests_ui(&mut self, ui: &mut Ui) {
        let Some(player) = self.player() else {
            ui.colored_label(SOFT, "Choose a character in Players first.");
            return;
        };
        let (id, player) = (player.character_id, player.label());
        let can_edit = self.session.as_ref().is_some_and(|s| allowed(&s.me, "quests"));
        let state = &mut self.quests;
        let Some(data) = &state.data else { return };
        if data.character_id != id { return; }
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            heading(ui, &format!("Quest journal  ·  {player}"), 18.0);
            if !can_edit { ui.colored_label(SOFT, "View only"); }
        });
        ui.horizontal_wrapped(|ui| {
            for (filter, label) in [(None, "All quests".to_owned()),
                (Some(Status::Active), format!("Active  {}", data.active)),
                (Some(Status::Completed), format!("Completed  {}", data.done))]
            {
                if tab_button(ui, state.filter == filter, &label) && state.filter != filter {
                    state.filter = filter;
                    changed = true;
                }
            }
            changed |= ui.add(egui::TextEdit::singleline(&mut state.query).char_limit(128)
                .desired_width(175.0).hint_text("Title or exact quest ID")).changed();
            if !state.query.is_empty() && ui.button("Clear").clicked() {
                state.query.clear();
                changed = true;
            }
        });
        if changed { state.filter_rows(); }
        let Some(data) = &state.data else { return };
        let mut review = None;
        ui.columns(2, |columns| {
            let left = &mut columns[0];
            if state.direct.is_some() {
                left.colored_label(SOFT, "No title found for this ID. Check the number before requesting a change. The realm will validate the ID.");
            } else if state.visible.is_empty() {
                left.colored_label(SOFT, "No matches. Choose All quests to look up another quest by title or ID.");
            } else {
                let mut list = egui::ScrollArea::vertical().id_salt(("staff-quests", id)).auto_shrink([false, false]);
                if changed { list = list.vertical_scroll_offset(0.0); }
                list.show_rows(left, 34.0, state.visible.len(), |ui, range| {
                    for &index in &state.visible[range] {
                        let quest = &data.quests[index];
                        let label = quest.label();
                        let text = match quest.status {
                            Status::Active => RichText::new(format!("Active  ·  {label}")).color(MINT),
                            Status::Completed => RichText::new(format!("Done  ·  {label}")).color(GOLD),
                            Status::Other => RichText::new(label),
                        };
                        let button = egui::Button::new(text).truncate().selected(state.selected == Some(index))
                            .min_size(egui::vec2(ui.available_width(), 34.0));
                        if ui.add(button).clicked() { state.selected = Some(index); }
                    }
                });
            }
            let right = &mut columns[1];
            let Some(quest) = state.selected.map(|index| &data.quests[index]).or(state.direct.as_ref()) else {
                right.label("Choose a quest to see its status.");
                if can_edit {
                    right.colored_label(SOFT, "To grant a quest, search All quests by title or exact ID. You can review every change before confirming.");
                }
                return;
            };
            right.push_id(quest.id, |ui| scroll(ui, "staff-quest-detail", |ui| {
                heading(ui, &quest.label(), 18.0);
                ui.colored_label(SOFT, quest.status.label());
                if !can_edit { return; }
                for action in quest.status.actions() {
                    ui.separator();
                    let color = if action.op == "grant" { MINT } else { CORAL };
                    if ui.button(RichText::new(action.label).color(color)).clicked() {
                        review = Some(quest.review(action, id, &player));
                    }
                    ui.label(action.effect);
                }
            }));
        });
        if review.is_some() { self.confirm = review; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn journal() -> Data {
        Data::new(42, decode(json!({
            "active":[{"quest_id":123,"title":"Quest 9001"}],
            "done":[{"quest_id":12,"title":"Quest 9002"}]
        })).unwrap(), decode(json!({"123":"Smoggo's Sword", "456":"Slash and Smash"})).unwrap())
    }

    #[test]
    fn localized_titles_replace_string_ids_without_duplicating_journal_entries() {
        let data = journal();
        assert_eq!(data.quests.iter().map(|q| q.id).collect::<Vec<_>>(), [123, 12, 456]);
        assert_eq!(data.quests[1].label(), "#12");
        let mut state = State { query: " SMOGgo ".into(), ..State::default() };
        state.accept(data);
        assert_eq!(state.visible, [0]);
    }

    #[test]
    fn removing_a_completion_only_offers_reset_and_identifies_both_targets() {
        let data = journal();
        let completed = &data.quests[1];
        let [action] = completed.status.actions() else { panic!("expected only reset") };
        let reset = completed.review(action, data.character_id, "Ada #42");
        assert_eq!(reset.body, json!({"quest_id":12,"op":"reset"}));
        assert!(reset.title.contains("Ada #42"));
        assert!(reset.detail.contains("#12") && reset.detail.contains("Completed"));
    }

    #[test]
    fn exact_id_cannot_offer_grant_for_a_hidden_completion_or_keep_a_stale_selection() {
        let mut state = State { query: "#12".into(), ..State::default() };
        state.accept(journal());
        assert_eq!(state.visible, [1]);
        state.selected = Some(1);
        state.filter = Some(Status::Active);
        state.filter_rows();
        assert!(state.selected.is_none() && state.visible.is_empty() && state.direct.is_none());
        state.filter = None;
        for bad in ["#0", "-1", "+77", "4294967296"] {
            state.query = bad.into();
            state.filter_rows();
            assert!(state.direct.is_none());
        }
        state.query = "#77".into();
        state.filter_rows();
        let grant = state.direct.as_ref().unwrap().review(&GRANT, 42, "Ada #42");
        assert_eq!(grant.path, "/players/42/quests");
        assert_eq!(grant.body, json!({"quest_id":77,"op":"grant"}));
    }
}
