use super::*;

#[derive(Deserialize)]
struct Inventory {
    coins: u32,
    bags: Vec<Stack>,
    equipped: Vec<Equipment>,
}

#[derive(Deserialize, serde::Serialize)]
struct Equipment {
    #[serde(skip_serializing)]
    instance: i32,
    #[serde(skip_serializing)]
    item_id: i32,
    profile_id: i32,
    slot: i32,
}

#[derive(Deserialize)]
struct Stack {
    slot: i32,
    item_id: i32,
    name: String,
    count: u32,
    stored_count: u32,
    consumed_count: u32,
    tint: i32,
    #[serde(skip)]
    equipped: Vec<Equipment>,
    #[serde(skip)]
    worn: String,
    #[serde(skip)]
    search: String,
}

impl Stack {
    fn available(&self) -> u32 {
        self.count.saturating_sub(self.stored_count).saturating_sub(self.consumed_count)
    }

    fn review(&self, id: u64, recipient: &str, amount: u32) -> Option<Write> {
        if !(1..=self.available()).contains(&amount) { return None; }
        let mut detail = format!("Item #{} · Stack #{}\n{} total before · {} remaining",
            self.item_id, self.slot, self.count, self.count - amount);
        if self.tint != 0 { let _ = write!(detail, " · Tint {}", self.tint); }
        if self.stored_count > 0 { let _ = write!(detail, "\n{} banked units are protected.", self.stored_count); }
        if !self.equipped.is_empty() {
            let effect = if self.count == amount { "This will unequip" } else { "Stays equipped" };
            let _ = write!(detail, "\n{effect}: {}", self.worn);
        }
        Some(Write {
            path: format!("/players/{id}/inventory/remove"),
            title: format!("Remove {amount} × {} from {recipient}", self.name),
            detail,
            // Never target all copies of a definition, or use the equipment slot as the bag ID.
            body: json!({"items":[{"slot":self.slot, "count":amount, "expected":{
                "item_id":self.item_id, "count":self.count, "stored_count":self.stored_count,
                "consumed_count":self.consumed_count, "tint":self.tint, "equipped":self.equipped
            }}]}),
        })
    }
}

pub(super) struct Data {
    character_id: u64,
    coins: u32,
    stacks: Vec<Stack>,
    equipped: usize,
    units: u64,
}

impl Inventory {
    fn prepare(mut self, character_id: u64, names: &Value) -> Result<Data, String> {
        // Equipment points back to a stack, possibly from several jobs. It is not extra stock.
        self.bags.sort_unstable_by_key(|s| s.slot);
        if self.bags.windows(2).any(|pair| pair[0].slot == pair[1].slot) {
            return Err("The realm returned duplicate stack IDs. Refresh the inventory.".into());
        }
        for e in self.equipped {
            let index = self.bags.binary_search_by_key(&e.instance, |s| s.slot)
                .map_err(|_| "An equipped stack is missing. Refresh the inventory.")?;
            let stack = &mut self.bags[index];
            if stack.item_id != e.item_id {
                return Err("Equipment does not match the inventory. Refresh and try again.".into());
            }
            if !stack.worn.is_empty() { stack.worn.push_str(" · "); }
            let job = text(&names["jobs"][e.profile_id.to_string()]);
            if job.is_empty() {
                let _ = write!(stack.worn, "Job #{}", e.profile_id);
            } else {
                stack.worn.push_str(job);
            }
            let _ = write!(stack.worn, " / slot {}", e.slot);
            stack.equipped.push(e);
        }
        let mut equipped = 0;
        let mut units = 0;
        for stack in &mut self.bags {
            units += u64::from(stack.count);
            equipped += usize::from(!stack.equipped.is_empty());
            stack.search = format!("{} {}", stack.name, stack.worn).to_lowercase();
        }
        self.bags.sort_unstable_by(|a, b| a.search.cmp(&b.search).then(a.slot.cmp(&b.slot)));
        Ok(Data { character_id, coins: self.coins, stacks: self.bags, equipped, units })
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Equipped,
    Unworn,
    Banked,
}

#[derive(Default)]
pub(super) struct State {
    data: Option<Data>,
    query: String,
    filter: Filter,
    matches: Vec<usize>,
    selected: Option<usize>,
    amount: u32,
}

impl State {
    pub(super) fn accept(&mut self, data: Data) {
        self.data = Some(data);
        self.filter_stacks();
    }

    fn filter_stacks(&mut self) {
        self.selected = None;
        self.amount = 1;
        self.matches.clear();
        let Some(data) = &self.data else { return };
        let query = self.query.trim().to_lowercase();
        let number = query.trim_start_matches('#').parse::<i32>().ok();
        for (index, stack) in data.stacks.iter().enumerate() {
            let include = match self.filter {
                Filter::All => true,
                Filter::Equipped => !stack.equipped.is_empty(),
                Filter::Unworn => stack.equipped.is_empty(),
                Filter::Banked => stack.stored_count > 0,
            };
            if include && (stack.search.contains(&query) || number == Some(stack.item_id) || number == Some(stack.slot)) {
                self.matches.push(index);
            }
        }
    }

    fn inspector(&mut self, ui: &mut Ui, recipient: &str, edit: bool) -> Option<Write> {
        let changed = ui.horizontal_wrapped(|ui| {
            let mut changed = ui.add(egui::TextEdit::singleline(&mut self.query)
                .desired_width(215.0).char_limit(64).hint_text("Name, job, item or stack ID")).changed();
            for (filter, label) in [(Filter::All, "All"), (Filter::Equipped, "Equipped"),
                (Filter::Unworn, "Unequipped"), (Filter::Banked, "Banked")]
            {
                changed |= ui.selectable_value(&mut self.filter, filter, label).changed();
            }
            if ui.button("Clear").clicked() {
                self.query.clear();
                self.filter = Filter::All;
                changed = true;
            }
            changed
        }).inner;
        if changed { self.filter_stacks(); }
        let data = self.data.as_ref()?;
        ui.colored_label(SOFT, format!("{} of {} stacks · {} units total · {} equipped stacks · {} coins",
            self.matches.len(), data.stacks.len(), data.units, data.equipped, data.coins));
        if self.matches.is_empty() {
            ui.label(if data.stacks.is_empty() { "This inventory is empty." } else { "No matches. Clear the filters or try a different search." });
            return None;
        }
        let mut review = None;
        ui.columns(2, |columns| {
            let mut list = egui::ScrollArea::vertical().id_salt(("staff-bag", data.character_id));
            if changed { list = list.vertical_scroll_offset(0.0); }
            list.show_rows(&mut columns[0], 32.0, self.matches.len(), |ui, range| {
                for &index in &self.matches[range] {
                    let stack = &data.stacks[index];
                    let worn = if stack.equipped.is_empty() { "" } else { "Worn · " };
                    let label = format!("{worn}{} × {} · Stack #{}", stack.count, stack.name, stack.slot);
                    let button = egui::Button::new(label).selected(self.selected == Some(index)).truncate()
                        .min_size(egui::vec2(ui.available_width(), 32.0));
                    if ui.add(button).on_hover_text(format!("{} · Item #{} · Stack #{}", stack.name, stack.item_id, stack.slot)).clicked() {
                        self.selected = Some(index);
                        self.amount = 1;
                    }
                }
            });
            let Some(index) = self.selected else {
                columns[1].colored_label(SOFT, "Select a stack to inspect its contents and equipment.");
                return;
            };
            let stack = &data.stacks[index];
            scroll(&mut columns[1], "staff-bag-details", |ui| {
                heading(ui, &stack.name, 19.0);
                ui.colored_label(SOFT, format!("Item #{} · Stack #{}", stack.item_id, stack.slot));
                if stack.tint != 0 { ui.label(format!("Tint {}", stack.tint)); }
                ui.label(format!("{} total · {} available", stack.count, stack.available()));
                if stack.stored_count > 0 { ui.label(format!("{} banked", stack.stored_count)); }
                if stack.consumed_count > 0 { ui.label(format!("{} consumed", stack.consumed_count)); }
                if stack.equipped.is_empty() {
                    ui.colored_label(SOFT, "Not equipped");
                } else {
                    ui.colored_label(MINT, format!("Equipped: {}", stack.worn));
                }
                if !edit { return; }
                ui.separator();
                if stack.available() == 0 {
                    ui.colored_label(SOFT, "No units in this stack are available for removal.");
                    return;
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label("Remove");
                    ui.add(egui::DragValue::new(&mut self.amount).range(1..=stack.available()));
                    if ui.button("All available").clicked() { self.amount = stack.available(); }
                });
                if !stack.equipped.is_empty() && self.amount == stack.count {
                    ui.colored_label(CORAL, "Removing the entire stack will unequip it from every job listed above.");
                }
                if primary(ui, "Review removal", true) {
                    review = stack.review(data.character_id, recipient, self.amount);
                }
            });
        });
        review
    }
}

impl Panel {
    pub(super) fn bag_load(&mut self) {
        self.bag.data = None;
        let Some(id) = self.player().map(|p| p.character_id) else { return };
        self.request(move |session| {
            let inventory: Inventory = decode(session.get(&format!("/players/{id}/inventory"))?)?;
            // Job names are optional on realms without local content. IDs still identify every assignment.
            let names = if inventory.equipped.is_empty() { Value::Null } else { session.get("/names").unwrap_or_default() };
            inventory.prepare(id, &names).map(Reply::Bag)
        });
    }

    pub(super) fn bag_ui(&mut self, ui: &mut Ui) {
        let (Some(player), Some(session)) = (self.player(), &self.session) else { return };
        if !allowed(&session.me, "view") || !self.bag.data.as_ref().is_some_and(|d| d.character_id == player.character_id) {
            return;
        }
        let recipient = player.label();
        let edit = allowed(&session.me, "inventory");
        let grant = ui.horizontal_wrapped(|ui| {
            heading(ui, &format!("Inventory · {recipient}"), 19.0);
            if !edit { ui.colored_label(SOFT, "View only"); }
            edit && ui.button("Grant items").clicked()
        }).inner;
        if grant {
            self.notice.clear();
            self.load(Page::Items);
            return;
        }
        if let Some(change) = self.bag.inspector(ui, &recipient, edit) {
            self.confirm = Some(change);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bag() -> State {
        let view: Inventory = decode(json!({"coins":0, "bags":[
            {"slot":42,"item_id":9,"count":1,"stored_count":0,"consumed_count":0,"tint":5,"name":"Silk Cap"},
            {"slot":43,"item_id":9,"count":7,"stored_count":3,"consumed_count":1,"tint":0,"name":"Silk Cap"}
        ], "equipped":[
            {"instance":42,"item_id":9,"profile_id":8,"slot":1},
            {"instance":42,"item_id":9,"profile_id":3,"slot":2}
        ]})).unwrap();
        let mut state = State::default();
        state.accept(view.prepare(17, &json!({"jobs":{"8":"Brawler"}})).unwrap());
        state
    }

    #[test]
    fn shared_equipment_is_counted_once_and_bound_to_the_right_copy() {
        let mut state = bag();
        state.filter = Filter::Equipped;
        state.query = " bRaWlEr ".into();
        state.filter_stacks();
        let data = state.data.as_ref().unwrap();
        assert_eq!((data.units, data.equipped, state.matches.len()), (8, 1, 1));
        let stack = &data.stacks[state.matches[0]];
        let review = stack.review(17, "Pip", 1).unwrap();
        assert_eq!(review.path, "/players/17/inventory/remove");
        assert_eq!(review.body, json!({"items":[{"slot":42,"count":1,"expected":{
            "item_id":9,"count":1,"stored_count":0,"consumed_count":0,"tint":5,
            "equipped":[{"profile_id":8,"slot":1},{"profile_id":3,"slot":2}]
        }}]}));
        assert!(review.detail.contains("unequip") && review.detail.contains("Job #3"));
    }

    #[test]
    fn banked_and_consumed_units_cannot_be_removed_or_selected_after_refilter() {
        let mut state = bag();
        state.query = "#43".into();
        state.filter = Filter::Banked;
        state.filter_stacks();
        let index = state.matches[0];
        let stack = &state.data.as_ref().unwrap().stacks[index];
        assert_eq!(stack.available(), 3);
        assert!(stack.review(17, "Pip", 0).is_none());
        assert!(stack.review(17, "Pip", 4).is_none());
        assert_eq!(stack.review(17, "Pip", 3).unwrap().body["items"][0]["slot"], 43);
        state.selected = Some(index);
        state.filter = Filter::Equipped;
        state.filter_stacks();
        assert!(state.matches.is_empty() && state.selected.is_none());
    }
}
