//! Direct grants and mail share this shop. The realm filters the entire catalogue before paging.
use super::*;

// Profile ids are not item classes. The job filter asks the realm about class AND slot
// compatibility, including shared gear (inventory::Profile::fits). Class is an exact id.
type Names = &'static [(i32, &'static str)];
const JOBS: Names = &[
    (1, "Adventurer"), (35, "Archer"), (16, "Blacksmith"), (43, "Brawler"),
    (120, "Card Duelist"), (45, "Chef"), (49, "Demo Derby Driver"), (13, "Druid"),
    (137, "Fisherman"), (48, "Kart Driver"), (11, "Medic"), (14, "Miner"),
    (2, "Ninja"), (4, "Postman"), (52, "Soccer Star"), (32, "Warrior"), (12, "Wizard"),
];
// Named shortcuts from the realm's item_classes reference and recovered item tables.
// Unknown values stay browsable by number, never inferred from a localized item name.
const CLASSES: Names = &[
    (1, "Freestyle"), (50, "Combat jobs"), (69, "All-job shards"), (9, "Consumables"),
    (16, "Archer gear"), (18, "Archer bows"), (14, "Blacksmith gear"),
    (34, "Blacksmith tools"), (58, "Blacksmith shards"), (25, "Brawler gear"),
    (5, "Brawler weapons"), (71, "Brawler hammers"), (21, "Chef gear"),
    (22, "Demo Derby Driver"), (24, "Kart Driver"), (7, "Medic gear"),
    (20, "Medic weapons"), (12, "Miner gear"), (2, "Ninja gear"), (6, "Ninja weapons"),
    (3, "Postman"), (15, "Warrior gear"), (17, "Warrior axes & hammers"),
    (45, "Warrior jewelry"), (55, "Warrior shards"), (8, "Wizard gear"),
    (10, "Wizard wands"), (158, "Parachutes"), (172, "Rides"),
];
const TYPES: Names = &[
    (1, "Standard items"), (2, "Pets"), (3, "Pet clothing"), (4, "Pet care"),
    (5, "Recipes"), (6, "Packs"), (11, "Vehicles"), (12, "Style cards"),
    (16, "Housing deeds"), (19, "Rides"), (28, "Chests"), (29, "Housing blocks"),
];
const CATEGORIES: Names = &[
    (101, "Hats"), (102, "Gloves"), (103, "Shirts & dresses"), (104, "Pants"),
    (105, "Shoes"), (106, "Miscellaneous"), (201, "Costumes"), (9, "Potions"),
    (10, "Food & drink"), (17, "Recipes"), (141, "Style cards"),
];
const SLOTS: Names = &[
    (0, "No slot"), (1, "Head"), (2, "Hands"), (3, "Chest"), (4, "Legs"), (5, "Feet"),
    (6, "Shoulders / pet collar"), (7, "Weapon / tool / pet toy"),
    (8, "Accessory 1"), (9, "Accessory 2"), (10, "Accessory 3"), (11, "Rune 11"),
    (12, "Square rune"), (13, "Diamond rune"), (14, "Star rune"), (15, "Moon rune"),
    (16, "Rune 16"), (17, "Full costume"),
];
const FIELDS: [&str; 10] = [
    "type", "category", "icon", "job", "level", "slot", "class", "rarity", "ability", "recipe",
];
const ICON: usize = 2;
const LEVEL: usize = 4;
const CLASS: usize = 6;

fn name(names: Names, id: i32) -> Option<&'static str> {
    names.iter().find_map(|&(key, label)| (key == id).then_some(label))
}

#[derive(Default)]
pub(super) struct Catalog {
    search: Search,
    filters: [String; FIELDS.len()],
    related: String,
    applied: String,
    advanced: bool,
    edited: bool,
    to_top: bool,
    pub(super) page: Option<Rows<Item>>,
}

#[derive(Deserialize)]
struct Details {
    item_type: i32,
    category: i32,
    class: i32,
    slot: i32,
    level: i32,
    rarity: i32,
    gender: i32,
    members: bool,
    tint: i32,
    icon_tint: i32,
    ability: i32,
    recipe: Option<u32>,
    max_stack: i32,
}

impl Details {
    fn slot_label(&self) -> Option<&'static str> {
        match (self.item_type, self.slot) {
            (3, 6) => Some("Collar"),
            (3, 7) => Some("Toy"),
            (1, 6) => Some("Shoulders"),
            (1, 7) => Some("Weapon / tool"),
            (1 | 3, 1..=17) => name(SLOTS, self.slot),
            _ => None,
        }
    }

    fn family(&self) -> String {
        let class = name(CLASSES, self.class);
        let category = name(CATEGORIES, self.category);
        let kind = name(TYPES, self.item_type);
        let mut label = if self.item_type == 1 {
            class.or(category)
        } else {
            kind.or(category).or(class)
        }.map(str::to_owned).unwrap_or_else(|| format!("Class {}", self.class));
        if let Some(part) = self.slot_label().or(category).filter(|s| *s != label) {
            let _ = write!(label, " · {part}");
        }
        label
    }

    fn requirements(&self) -> String {
        let mut label = if self.level > 0 { format!("Lv {}+", self.level) }
            else if self.max_stack > 0 { format!("Stack {}", self.max_stack) }
            else { format!("Rarity {}", self.rarity) };
        match self.gender {
            1 => label.push_str(" · Boys"),
            2 => label.push_str(" · Girls"),
            _ => {}
        }
        if self.members { label.push_str(" · Members"); }
        label
    }
}

#[derive(Deserialize)]
pub(super) struct Item {
    item_id: i32,
    name: String,
    icon: i32,
    details: Option<Details>,
    related: Vec<String>,
    more: bool,
    png: Option<String>,
    #[serde(skip)]
    image: Option<egui::ColorImage>,
    #[serde(skip)]
    texture: Option<egui::TextureHandle>,
    #[serde(skip)]
    expanded: bool,
}

impl Item {
    fn fits(&self, count: u32) -> bool {
        count > 0 && count <= i32::MAX as u32 && self.details.as_ref()
            .is_none_or(|d| d.max_stack <= 0 || count <= d.max_stack as u32)
    }

    fn variant(&self) -> String {
        let Some(d) = &self.details else { return format!("Icon {} · metadata unavailable", self.icon) };
        let mut label = format!(
            "{} · {}\nType {} · Category {} · Class {} · Slot {} · Minimum level {} · Rarity {}\nIcon {} / tint {} · Item tint {}",
            d.family(), d.requirements(), d.item_type, d.category, d.class, d.slot, d.level,
            d.rarity, self.icon, d.icon_tint, d.tint,
        );
        if d.ability > 0 { let _ = write!(label, " · Ability {}", d.ability); }
        if let Some(recipe) = d.recipe { let _ = write!(label, " · Recipe {recipe}"); }
        if d.max_stack > 0 { let _ = write!(label, " · Stack limit {}", d.max_stack); }
        for tag in &self.related { let _ = write!(label, "\n{tag}"); }
        if self.more { label.push_str("\nMore links available via the related filter."); }
        label
    }

    fn art(&mut self, ui: &mut Ui, rect: egui::Rect) {
        if let Some(image) = self.image.take() {
            self.texture = Some(ui.ctx().load_texture(format!("item-{}", self.item_id), image, egui::TextureOptions::LINEAR));
        }
        let painter = ui.painter();
        painter.rect_filled(rect, 9, SEA);
        if let Some(texture) = &self.texture {
            let size = texture.size_vec2();
            let size = size * ((rect.width() - 4.0) / size.max_elem());
            painter.image(texture.id(), egui::Rect::from_center_size(rect.center(), size),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            let tint = self.details.as_ref().map_or(0, |d| d.icon_tint);
            illustration(painter, rect, self.details.as_ref(), self.item_id.wrapping_add(tint));
            painter.text(rect.center_bottom() - egui::vec2(0.0, 3.0), egui::Align2::CENTER_BOTTOM,
                "Type art", egui::FontId::proportional(12.0), SOFT);
            ui.interact(rect, ui.id().with(("type-art", self.item_id)), egui::Sense::hover())
                .on_hover_text("Generated type illustration · no local icon. Accent colors distinguish IDs and are not the actual dye.");
        }
    }
}

// Local, intentionally schematic type illustrations. Never represent them as item icons.
fn illustration(p: &egui::Painter, rect: egui::Rect, details: Option<&Details>, seed: i32) {
    let accents = [GOLD, CORAL, Color32::from_rgb(161, 204, 255), Color32::from_rgb(218, 184, 248),
        Color32::from_rgb(248, 188, 204), Color32::from_rgb(206, 230, 126)];
    let accent = accents[seed.rem_euclid(accents.len() as i32) as usize];
    let at = |x, y| rect.center_top() + egui::vec2(x, y);
    let line = |a, b, width: f32, color| { p.line_segment([a, b], egui::Stroke::new(width, color)); };
    let block = |x, y, w, h, color| { p.rect_filled(egui::Rect::from_min_size(at(x, y), egui::vec2(w, h)), 3, color); };
    let dot = |x, y, radius, color| { p.circle_filled(at(x, y), radius, color); };
    let shape = details.map(|d| (d.item_type, d.category, d.slot));
    match shape {
        Some((3, _, 6)) => {
            block(-22., 20., 44., 12., MINT);
            block(-5., 18., 10., 16., PAPER);
            dot(0., 40., 8., accent);
        }
        Some((3, _, 7)) => {
            dot(0., 29., 20., accent);
            line(at(-14., 17.), at(14., 41.), 5., PAPER);
            line(at(-14., 41.), at(14., 17.), 5., PAPER);
        }
        Some((2 | 4, _, _)) => {
            for (x, y) in [(-18., 25.), (-7., 15.), (7., 15.), (18., 25.)] { dot(x, y, 5., accent); }
            dot(0., 36., 12., MINT);
            dot(-8., 40., 8., MINT);
            dot(8., 40., 8., MINT);
        }
        Some((12, _, _)) | Some((_, 141, _)) => {
            block(-17., 8., 34., 42., PAPER);
            dot(0., 21., 8., accent);
            block(-11., 30., 22., 13., MINT);
        }
        Some((5, _, _)) | Some((_, 17, _)) => {
            block(-16., 8., 32., 42., accent);
            block(-13., 11., 26., 36., PAPER);
            for y in [18., 25., 32.] { line(at(-8., y), at(7., y), 2., SEA); }
            dot(9., 42., 6., CORAL);
        }
        Some((16 | 29, _, _)) => {
            block(-15., 25., 30., 23., MINT);
            block(-4., 32., 8., 16., SEA);
            for x in [-21., 21.] { line(at(x, 27.), at(0., 10.), 6., accent); }
        }
        Some((9..=11, _, _)) => {
            block(-23., 23., 46., 15., accent);
            block(-11., 14., 23., 12., MINT);
            for x in [-14., 14.] { dot(x, 40., 8., PAPER); dot(x, 40., 4., SEA); }
        }
        Some((19, _, _)) => {
            for side in [-1., 1.] {
                for i in 0..3 {
                    line(at(5. * side, 39. - 4. * i as f32), at((15. + 5. * i as f32) * side, 37. - 11. * i as f32), 5., MINT);
                }
            }
            dot(0., 31., 8., accent);
        }
        Some((_, 9, _)) => {
            block(-6., 11., 12., 20., PAPER);
            block(-9., 8., 18., 6., GOLD);
            dot(0., 34., 16., PAPER);
            dot(0., 35., 12., accent);
            dot(-4., 31., 3., PAPER);
        }
        Some((_, 10, _)) => {
            line(at(0., 24.), at(8., 10.), 4., MINT);
            dot(-8., 32., 14., accent); dot(8., 32., 14., accent);
            dot(-12., 27., 3., PAPER);
        }
        Some((1 | 3, _, 1)) | Some((_, 101, _)) => {
            block(-15., 14., 30., 23., MINT);
            block(-15., 29., 30., 7., CORAL);
            block(-23., 35., 46., 6., accent);
        }
        Some((1, _, 2)) | Some((_, 102, _)) => {
            block(-12., 12., 25., 31., MINT);
            line(at(-10., 37.), at(-20., 25.), 9., MINT);
            block(-13., 41., 27., 7., accent);
        }
        Some((1 | 3, _, 3 | 6 | 17)) | Some((_, 103 | 201, _)) => {
            for x in [-1., 1.] { line(at(x * 10., 18.), at(x * 20., 27.), 12., MINT); }
            block(-13., 13., 26., 35., MINT);
            dot(0., 13., 7., SEA);
            line(at(0., 22.), at(0., 43.), 3., accent);
        }
        Some((1, _, 4)) | Some((_, 104, _)) => {
            for x in [-1., 1.] { line(at(x * 6., 19.), at(x * 10., 44.), 12., MINT); }
            block(-13., 11., 26., 8., accent);
        }
        Some((1 | 3, _, 5)) | Some((_, 105, _)) => {
            block(-12., 14., 20., 29., MINT);
            block(-12., 33., 31., 12., MINT);
            block(-13., 43., 33., 5., accent);
            block(-14., 12., 24., 7., PAPER);
        }
        Some((1, _, 7)) => {
            line(at(-17., 46.), at(18., 11.), 7., PAPER);
            line(at(-18., 27.), at(2., 47.), 6., accent);
            dot(-18., 47., 5., accent);
        }
        Some((1, _, 8..=16)) => {
            for x in [-16., 16.] {
                line(at(x, 27.), at(0., 10.), 5., accent);
                line(at(x, 27.), at(0., 47.), 5., accent);
            }
            dot(0., 27., 7., MINT);
        }
        Some((28, _, _)) => {
            block(-20., 14., 40., 33., accent);
            block(-20., 24., 40., 5., SEA);
            block(-6., 21., 12., 16., PAPER);
            dot(0., 28., 3., SEA);
        }
        _ => {
            block(-18., 21., 36., 25., MINT);
            block(-21., 14., 42., 10., PAPER);
            block(-4., 14., 8., 32., accent);
        }
    }
}

// Decode only bounded PNGs on the worker. Never ask an image loader to resolve a URL.
fn thumbnail(hex: &str) -> Option<egui::ColorImage> {
    if hex.len() > 128 * 1024 || hex.len() % 2 != 0 { return None; }
    let bytes = (0..hex.len()).step_by(2)
        .map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok()).collect::<Option<Vec<_>>>()?;
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(512);
    limits.max_image_height = Some(512);
    limits.max_alloc = Some(4 * 1024 * 1024);
    reader.limits(limits);
    let rgba = reader.decode().ok()?.thumbnail(96, 96).into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

pub(super) fn browse(value: Value) -> Result<Reply, String> {
    let mut page: Rows<Item> = decode(value)?;
    for item in &mut page.rows {
        item.image = item.png.take().as_deref().and_then(thumbnail);
    }
    Ok(Reply::Items(page))
}

fn menu(ui: &mut Ui, field: &str, value: &mut String, names: Names) -> bool {
    let current = value.parse::<i32>().ok();
    let all = format!("Any {field}");
    let selected = match current.and_then(|id| name(names, id)) {
        Some(label) => label.to_owned(),
        None if value.is_empty() => all.clone(),
        None => format!("{field} {value}"),
    };
    let mut changed = false;
    egui::ComboBox::from_id_salt(field).selected_text(selected).width(121.0).truncate().show_ui(ui, |ui| {
        if ui.selectable_label(value.is_empty(), all).clicked() {
            value.clear();
            changed = true;
        }
        if field == "level" {
            for id in 0..=20 {
                if ui.selectable_label(current == Some(id), format!("Minimum level {id}")).clicked() {
                    *value = id.to_string();
                    changed = true;
                }
            }
        } else {
            for &(id, label) in names {
                if ui.selectable_label(current == Some(id), format!("{label}  ·  {id}")).clicked() {
                    *value = id.to_string();
                    changed = true;
                }
            }
        }
    }).response.on_hover_text(match field {
        "job" => "Matches the job's permitted classes and slots, not the character's current level.",
        "level" => "Exact minimum level required to equip, not a maximum.",
        _ => field,
    });
    changed
}

impl Catalog {
    pub(super) fn path(&self) -> String {
        format!("{}&browse=1{}", self.search.path("items", "q"), self.applied)
    }

    fn apply_filters(&mut self) -> Result<(), String> {
        let search = self.search.input.trim();
        let search = search.strip_prefix('#').filter(|s| s.parse::<i32>().is_ok()).unwrap_or(search);
        if search.len() > 64 { return Err("Shorten the item search to 64 UTF-8 bytes.".into()); }
        let mut query = String::new();
        for (key, value) in FIELDS.iter().zip(&self.filters) {
            let value = value.trim();
            if value.is_empty() { continue; }
            let n = if *key == "recipe" {
                value.parse::<u32>().map(i64::from)
            } else {
                value.parse::<i32>().map(i64::from)
            }.map_err(|_| format!("Enter a valid {key} number in More filters."))?;
            let _ = write!(query, "&{key}={n}");
        }
        let related = self.related.trim();
        if !related.is_empty() {
            query.push_str("&related=");
            Search::encode(&mut query, related);
        }
        self.applied = query;
        self.search.offset = 0;
        self.search.applied = search.to_owned();
        self.edited = false;
        Ok(())
    }

    fn clear(&mut self) {
        self.search.input.clear();
        self.filters = Default::default();
        self.related.clear();
    }

    fn filters_ui(&mut self, ui: &mut Ui) -> Result<bool, String> {
        let mut apply = false;
        ui.horizontal_wrapped(|ui| {
            let search = ui.add(egui::TextEdit::singleline(&mut self.search.input)
                .desired_width((ui.available_width() - 270.0).clamp(150.0, 440.0))
                .char_limit(64).hint_text("Item name or #ID"));
            self.edited |= search.changed();
            apply = primary(ui, "Search", true) || search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Reset").clicked() {
                self.clear();
                apply = true;
            }
            ui.toggle_value(&mut self.advanced, "More filters");
        });
        ui.horizontal_wrapped(|ui| {
            for (index, choices) in [(3, JOBS), (CLASS, CLASSES), (0, TYPES), (1, CATEGORIES), (5, SLOTS), (LEVEL, &[][..])] {
                apply |= menu(ui, FIELDS[index], &mut self.filters[index], choices);
            }
        });
        if self.advanced {
            ui.horizontal_wrapped(|ui| {
                ui.label("Exact IDs");
                for (key, value) in FIELDS.iter().zip(&mut self.filters) {
                    ui.label(*key);
                    let response = ui.add(egui::TextEdit::singleline(value).desired_width(64.0).char_limit(11));
                    self.edited |= response.changed();
                    apply |= response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                }
            });
            ui.horizontal_wrapped(|ui| {
                let response = ui.add(egui::TextEdit::singleline(&mut self.related).desired_width(192.0)
                    .char_limit(32).hint_text("Related effect, event, variant…"));
                self.edited |= response.changed();
                apply |= response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                for tag in ["Variant", "Consumable", "Ingredient", "Housing fixture", "Collection", "Event"] {
                    let selected = self.related == tag;
                    if ui.selectable_label(selected, tag).clicked() {
                        self.related = if selected { String::new() } else { tag.to_owned() };
                        apply = true;
                    }
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                for index in [ICON, 7, 8, 9] {
                    let value = &mut self.filters[index];
                    if !value.is_empty() && ui.button(format!("{}: {value} ×", FIELDS[index])).clicked() {
                        value.clear();
                        apply = true;
                    }
                }
                if !self.related.is_empty() && ui.button(format!("Related: {} ×", self.related)).clicked() {
                    self.related.clear();
                    apply = true;
                }
            });
        }
        if apply {
            self.apply_filters()?;
            return Ok(true);
        }
        if self.edited { ui.colored_label(GOLD, "Press Search to apply your edits."); }
        let Some(page) = &self.page else { return Ok(false) };
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            let pages = page.total.div_ceil(page.page_size.max(1)).max(1);
            if ui.add_enabled(self.search.offset > 0, egui::Button::new("Back")).clicked() {
                self.search.offset -= 1;
                changed = true;
            }
            ui.label(format!("Page {} of {pages}", self.search.offset + 1));
            if ui.add_enabled(self.search.has_more(Some(page)), egui::Button::new("Next")).clicked() {
                self.search.offset += 1;
                changed = true;
            }
            ui.colored_label(MINT, format!("{} matches", page.total));
            ui.colored_label(SOFT, "Receipt does not guarantee equip eligibility.");
        });
        Ok(changed)
    }
}

enum Action { Grant, Attach, ByName, ByField(usize, i32) }

impl Item {
    fn card(&mut self, ui: &mut Ui, rect: egui::Rect, count: u32, attach: bool, mail: bool) -> Option<Action> {
        let mut action = None;
        ui.painter().rect_filled(rect, 10, ui.visuals().widgets.inactive.bg_fill);
        let inner = rect.shrink(9.0);
        let icon = egui::Rect::from_min_size(inner.min, egui::Vec2::splat(76.0));
        self.art(ui, icon);
        let mut info = ui.new_child(egui::UiBuilder::new().id_salt(("info", self.item_id))
            .max_rect(egui::Rect::from_min_max(icon.right_top() + egui::vec2(9.0, 0.0), inner.max)));
        info.spacing_mut().item_spacing.y = 2.0;
        let title = format!("{}  ·  #{}", self.name, self.item_id);
        info.add(egui::Label::new(RichText::new(&title).strong().color(GOLD)).truncate()).on_hover_text(&title);
        if let Some(d) = &self.details {
            info.add(egui::Label::new(d.family()).truncate());
            info.add(egui::Label::new(RichText::new(d.requirements()).color(MINT)).truncate());
            let variant = self.related.iter().find(|s| s.starts_with("Variant:"));
            let tint = format!("Tint {} / {}", d.tint, d.icon_tint);
            let line = match variant.or_else(|| self.related.first()) {
                Some(tag) => format!("{tint} · {tag}"),
                None => tint,
            };
            info.add(egui::Label::new(RichText::new(line).color(SOFT).size(13.0)).truncate());
        } else {
            info.colored_label(SOFT, "Metadata unavailable");
        }
        let fits = self.fits(count);
        let mut actions = ui.new_child(egui::UiBuilder::new().id_salt(("actions", self.item_id))
            .max_rect(egui::Rect::from_min_max(inner.left_bottom() - egui::vec2(0.0, 30.0), inner.max))
            .layout(egui::Layout::left_to_right(egui::Align::Center)));
        actions.spacing_mut().button_padding.x = 6.0;
        if actions.selectable_label(self.expanded, "Details").clicked() { self.expanded = !self.expanded; }
        if !fits {
            actions.colored_label(CORAL, format!("Stack limit: {}", self.details.as_ref().map_or(0, |d| d.max_stack)));
        } else if attach {
            if primary(&mut actions, "Attach to mail", mail) { action = Some(Action::Attach); }
        } else {
            if primary(&mut actions, "Preview grant", true) { action = Some(Action::Grant); }
            if mail && actions.button("Add to mail").clicked() { action = Some(Action::Attach); }
        }
        action
    }

    fn details_ui(&self, ui: &mut Ui) -> Option<Action> {
        let mut action = None;
        ui.strong(format!("{} · #{}", self.name, self.item_id));
        ui.label(self.variant());
        if self.texture.is_none() { ui.colored_label(SOFT, "Type illustration only. No local icon available."); }
        ui.horizontal_wrapped(|ui| {
            ui.label("Compare across all items:");
            if ui.add_enabled(!self.name.starts_with('#') && !self.name.is_empty() && self.name.len() <= 64,
                egui::Button::new("Similar names")).clicked() { action = Some(Action::ByName); }
            if self.icon > 0 && ui.button("Same icon").clicked() { action = Some(Action::ByField(ICON, self.icon)); }
            if let Some(d) = &self.details {
                if ui.button("Same class").clicked() { action = Some(Action::ByField(CLASS, d.class)); }
                if ui.button("Same category").clicked() { action = Some(Action::ByField(1, d.category)); }
            }
        });
        ui.separator();
        action
    }
}

impl Panel {
    pub(super) fn items_ui(&mut self, ui: &mut Ui) {
        let Some(p) = self.player() else { return };
        let (id, account, recipient) = (p.character_id, p.account, p.label());
        let attach = self.page == Page::Attach;
        let mail = self.session.as_ref().is_some_and(|s| allowed(&s.me, "mail") && allowed(&s.me, "coins"))
            && self.limits.as_ref().map_or(self.mail.items.is_empty(), |limit| self.mail.items.len() < limit.items);
        // Keep the destination and quantity in view even on the last shelf.
        let mut back = false;
        ui.horizontal_wrapped(|ui| {
            if attach { back = ui.button("Back to mail").clicked(); }
            let mode = if attach { "Attach for" } else { "Grant to" };
            heading(ui, &format!("{mode} {recipient} · Account #{account}"), 18.0);
            ui.label("Quantity");
            ui.add(egui::DragValue::new(&mut self.count).range(1..=i32::MAX as u32));
        });
        if back { self.page = Page::Mail; return; }
        let mut scroll = egui::ScrollArea::vertical().id_salt("staff-items").auto_shrink([false, false]);
        if std::mem::take(&mut self.catalog.to_top) { scroll = scroll.vertical_scroll_offset(0.0); }
        scroll.show(ui, |ui| {
            match self.catalog.filters_ui(ui) {
                Ok(true) => {
                    self.notice.clear();
                    self.catalog.to_top = true;
                    self.load(self.page);
                    return;
                }
                Err(error) => {
                    self.error = error;
                    return;
                }
                Ok(false) => {}
            }
            let Some(page) = &mut self.catalog.page else { return };
            if page.rows.is_empty() {
                ui.label("No items here. Reset the filters or try a shorter name. Job filters only match compatible gear.");
                return;
            }
            let count = self.count;
            let gap = ui.spacing().item_spacing.x;
            let columns = ((ui.available_width() + gap) / (310.0 + gap)).floor().max(1.0) as usize;
            let width = (ui.available_width() + gap) / columns as f32 - gap;
            let mut choice = None;
            for row in page.rows.chunks_mut(columns) {
                // Reserve a whole shelf, but lay out cards and upload textures only when visible.
                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 136.0), egui::Sense::hover());
                if ui.is_rect_visible(rect) {
                    for (i, item) in row.iter_mut().enumerate() {
                        let pos = rect.min + egui::vec2(i as f32 * (width + gap), 0.0);
                        let tile = egui::Rect::from_min_size(pos, egui::vec2(width, rect.height()));
                        if let Some(action) = item.card(ui, tile, count, attach, mail) { choice = Some((item.item_id, action)); }
                    }
                }
                for item in row.iter().filter(|item| item.expanded) {
                    if let Some(action) = ui.push_id(item.item_id, |ui| item.details_ui(ui)).inner {
                        choice = Some((item.item_id, action));
                    }
                }
            }
            let mut next = false;
            ui.horizontal(|ui| {
                if ui.button("Back to search").clicked() { self.catalog.to_top = true; }
                next = ui.add_enabled(self.catalog.search.has_more(Some(page)), egui::Button::new("Next page")).clicked();
            });
            if next {
                self.catalog.search.offset += 1;
                self.catalog.to_top = true;
                self.notice.clear();
                self.load(self.page);
                return;
            }
            let Some((item_id, action)) = choice else { return };
            let Some(item) = page.rows.iter().find(|item| item.item_id == item_id) else { return };
            match action {
                Action::Attach => {
                    self.mail.items.push((item_id, count, item.name.clone()));
                    self.count = 1;
                    self.notice.clear();
                    if attach { self.page = Page::Mail; } else { self.load(Page::Mail); }
                }
                Action::Grant => {
                    let title = format!("Grant {count} × {} #{item_id} to {recipient}", item.name);
                    let variant = item.variant();
                    self.preview_grant(id, account, json!({"kind":"item", "account":account, "item_id":item_id, "count":count}), title, variant);
                }
                Action::ByName | Action::ByField(..) => {
                    let name = matches!(action, Action::ByName).then(|| item.name.clone());
                    self.catalog.clear();
                    if let Some(name) = name { self.catalog.search.input = name; }
                    if let Action::ByField(index, value) = action { self.catalog.filters[index] = value.to_string(); }
                    if let Err(error) = self.catalog.apply_filters() { self.error = error; return; }
                    self.notice.clear();
                    self.catalog.to_top = true;
                    self.load(self.page);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_keeps_submitted_filters_not_unsubmitted_edits() {
        let mut catalog = Catalog::default();
        catalog.search.input = "Gold & Silver".into();
        catalog.filters[ICON] = "51".into();
        catalog.filters[LEVEL] = "8".into();
        catalog.apply_filters().unwrap();
        catalog.search.offset = 1;
        catalog.filters[ICON] = "44".into();
        assert_eq!(catalog.path(), "/items?page=2&q=Gold%20%26%20Silver&browse=1&icon=51&level=8");
        catalog.apply_filters().unwrap();
        assert_eq!(catalog.path(), "/items?page=1&q=Gold%20%26%20Silver&browse=1&icon=44&level=8");
    }

    #[test]
    fn job_and_item_class_are_distinct_and_reset_clears_variant_links() {
        let mut c = Catalog::default();
        c.search.input = " #4266 ".into();
        c.filters[3] = "35".into();
        c.filters[CLASS] = "18".into();
        c.filters[1] = "207".into();
        c.filters[5] = "7".into();
        c.filters[LEVEL] = "0".into();
        c.related = " Variant: Blue & Gold ".into();
        c.apply_filters().unwrap();
        assert_eq!(c.path(), "/items?page=1&q=4266&browse=1&category=207&job=35&level=0&slot=7&class=18&related=Variant%3A%20Blue%20%26%20Gold");
        c.clear();
        c.apply_filters().unwrap();
        assert_eq!(c.path(), "/items?page=1&q=&browse=1");
    }

    #[test]
    fn invalid_recipe_or_overlong_search_does_not_replace_a_valid_page() {
        let mut c = Catalog::default();
        c.filters[9] = u32::MAX.to_string();
        c.apply_filters().unwrap();
        c.search.offset = 2;
        c.search.input = "new".into();
        c.filters[9] = "-1".into();
        assert!(c.apply_filters().is_err());
        c.filters[9].clear();
        c.search.input = "é".repeat(33);
        assert!(c.apply_filters().is_err());
        assert_eq!(c.path(), "/items?page=3&q=&browse=1&recipe=4294967295");
    }

    #[test]
    fn missing_art_keeps_variant_and_stack_limits() {
        let Reply::Items(page) = browse(json!({"page_size":50,"total":1,"rows":[{
            "item_id":42,"name":"Sky","icon":90,"png":"xxxx","related":["Variant: Blue"],"more":false,
            "details":{"item_type":3,"class":31,"slot":7,"category":0,"level":0,"rarity":1,
                "gender":0,"members":false,"tint":34,"icon_tint":42,"ability":0,"max_stack":2}
        }]})).unwrap() else { panic!("expected item page") };
        let item = &page.rows[0];
        assert!(item.image.is_none());
        assert!(item.fits(2));
        assert!(!item.fits(3));
        let summary = item.variant();
        assert!(summary.contains("Toy") && summary.contains("Variant: Blue") && summary.contains("Item tint 34"));
    }
}
