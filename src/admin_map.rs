use super::*;
use egui::{Align2, FontId, Pos2, Rect, Sense, Stroke, Vec2, pos2, vec2};
use std::{collections::BTreeMap, time::Instant};

const INTERVAL: Duration = Duration::from_secs(2);

#[derive(Deserialize)]
struct Online {
    character_id: u64,
    name: String,
    role: Option<String>,
    zone: Option<u32>,
    zone_name: Option<String>,
    position: Option<[f32; 3]>,
    #[serde(skip)]
    search: String,
}

impl Online {
    // The game's tile rows run south (-X), columns run east (+Z). Y is elevation.
    fn point(&self) -> Option<Pos2> {
        let [x, _, z] = self.position?;
        Some(pos2(z, -x))
    }

    fn color(&self) -> Color32 {
        match self.role.as_deref() {
            Some("admin" | "moderator") => CORAL,
            _ => MINT,
        }
    }

    fn details(&self, ui: &mut Ui) {
        ui.strong(format!("{}  #{}", self.name, self.character_id));
        if let Some(role) = &self.role { ui.label(role); }
        if let Some([x, y, z]) = self.position {
            ui.label(format!("X {x:.1}   Y {y:.1}   Z {z:.1}"));
        } else {
            ui.label("Waiting for a position");
        }
    }
}

#[derive(Deserialize)]
struct Metadata {
    zone: u32,
    zone_name: Option<String>,
    image: Option<String>,
    bounds: Option<[f32; 4]>,
}

struct ZoneMap {
    zone: u32,
    bounds: Option<Rect>,
    pixels: Option<egui::ColorImage>,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
}

impl ZoneMap {
    fn load(session: &Session, zone: u32) -> Result<Self, String> {
        let meta: Metadata = decode(session.get(&format!("/map/{zone}"))?)?;
        if meta.zone != zone { return Err("The realm returned a different zone.".into()); }
        let bounds = meta.bounds.map(|[x0, z0, x1, z1]| {
            Rect::from_min_max(pos2(z0, -x1), pos2(z1, -x0))
        }).filter(|r| r.is_positive() && r.is_finite());
        // Never resolve a server-supplied URL. Only ask the authenticated local gateway
        // for a named zone. Decode this once on the worker, not on every positions poll.
        let pixels = if let (Some(_), Some(name), Some(_)) = (meta.image, meta.zone_name, bounds) {
            let bytes = session.map_image(&name)?;
            let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(2048);
            limits.max_image_height = Some(2048);
            limits.max_alloc = Some(48 * 1024 * 1024);
            reader.limits(limits);
            let rgba = reader.decode().map_err(|_| "Invalid zone picture.")?.into_rgba8();
            Some(egui::ColorImage::from_rgba_unmultiplied(
                [rgba.width() as usize, rgba.height() as usize], rgba.as_raw(),
            ))
        } else { None };
        Ok(Self { zone, bounds, pixels, texture: None, error: None })
    }
}

pub(super) struct Data {
    players: Vec<Online>,
    map: Option<ZoneMap>,
}

#[derive(Clone, Copy)]
struct Camera {
    center: Pos2,
    scale: f32,
}

impl Camera {
    fn fit(frame: Rect, bounds: Rect) -> Self {
        let room = frame.shrink(16.0).size();
        let scale = (room.x / bounds.width().max(1.0)).min(room.y / bounds.height().max(1.0));
        Self { center: bounds.center(), scale: scale.clamp(0.0001, 64.0) }
    }

    fn project(self, frame: Rect, point: Pos2) -> Pos2 {
        frame.center() + (point - self.center) * self.scale
    }

    fn zoom(&mut self, factor: f32, anchor: Vec2) {
        let scale = (self.scale * factor).clamp(0.0001, 64.0);
        self.center += anchor / self.scale - anchor / scale;
        self.scale = scale;
    }
}

#[derive(Default)]
pub(super) struct State {
    players: Vec<Online>,
    zones: BTreeMap<u32, (String, usize)>,
    zone: Option<u32>,
    terrain: Option<ZoneMap>,
    camera: Option<Camera>,
    follow: Option<u64>,
    search: String,
    requested: Option<Instant>,
    updated: Option<Instant>,
    pressed: Option<u64>,
}

impl State {
    pub(super) fn accept(&mut self, data: Data) {
        self.updated = Some(Instant::now());
        self.players = data.players;
        self.zones.clear();
        for player in &mut self.players {
            let place = if let Some(zone) = player.zone {
                let (label, count) = self.zones.entry(zone).or_insert_with(|| {
                    let name = player.zone_name.as_deref().unwrap_or("Zone");
                    (format!("{name} #{zone}"), 0)
                });
                *count += 1;
                label.as_str()
            } else { "Loading" };
            player.search = format!("{} #{} {place}", player.name, player.character_id).to_lowercase();
        }
        // The user can switch zones while a worker owns the session. A late reply
        // supplies positions, never a selection or a camera from the previous zone.
        let followed = self.followed();
        let new_zone = followed.and_then(|p| p.zone)
            .or_else(|| self.zone.filter(|z| self.zones.contains_key(z)))
            .or_else(|| self.zones.iter().max_by_key(|(_, (_, count))| *count).map(|(&id, _)| id));
        if followed.is_none() { self.follow = None; }
        if new_zone != self.zone {
            self.zone = new_zone;
            self.camera = None;
        }
        if let Some(map) = data.map && Some(map.zone) == self.zone {
            self.terrain = Some(map);
        }
    }

    fn followed(&self) -> Option<&Online> {
        let id = self.follow?;
        self.players.iter().find(|p| p.character_id == id)
    }

    fn in_zone(&self) -> impl Iterator<Item = (&Online, Pos2)> {
        self.players.iter().filter(move |p| p.zone.is_some() && p.zone == self.zone)
            .filter_map(|p| Some((p, p.point()?)))
    }

    fn hit(&self, frame: Rect, camera: Camera, pointer: Pos2) -> Option<&Online> {
        self.in_zone().filter_map(|(player, point)| {
            let screen = camera.project(frame, point);
            let d = screen.distance_sq(pointer);
            (frame.contains(screen) && d <= 12.0 * 12.0).then_some((player, d))
        }).min_by(|(a, da), (b, db)| {
            da.total_cmp(db).then_with(|| (self.follow == Some(b.character_id)).cmp(&(self.follow == Some(a.character_id))))
        }).map(|(player, _)| player)
    }

    fn roster(&mut self, ui: &mut Ui, ready: bool) -> Option<u64> {
        let mut open = None;
        ui.add(egui::TextEdit::singleline(&mut self.search).char_limit(80)
            .hint_text("Name, ID or zone").desired_width(ui.available_width()));
        let query = self.search.trim().to_lowercase();
        let mut matches = 0;
        scroll(ui, "map-roster", |ui| {
            for p in self.players.iter().filter(|p| p.search.contains(&query)) {
                matches += 1;
                let id = p.character_id;
                let tracked = self.follow == Some(id);
                ui.push_id(id, |ui| {
                    ui.horizontal(|ui| {
                        let width = (ui.available_width() - 73.0).max(50.0);
                        let name = RichText::new(&p.name).color(if tracked { GOLD } else { p.color() });
                        let button = egui::Button::new(name).truncate().min_size(vec2(width, 26.0));
                        let row = ui.allocate_ui(vec2(width, 26.0), |ui| ui.add_enabled(ready, button)).inner;
                        if row.on_hover_ui(|ui| p.details(ui)).clicked() { open = Some(id); }
                        let button = egui::Button::new(if tracked { "Stop" } else { "Follow" });
                        if ui.add_enabled(tracked || p.zone.is_some(), button).clicked() {
                            self.follow = (!tracked).then_some(id);
                            if !tracked {
                                self.zone = p.zone;
                                self.camera = None;
                            }
                        }
                    });
                    let zone = p.zone.and_then(|z| self.zones.get(&z)).map_or("Loading", |(s, _)| s.as_str());
                    ui.add(egui::Label::new(RichText::new(format!("{zone}  ·  #{}", id)).small().color(SOFT)).truncate());
                });
            }
            if matches == 0 { ui.label("No matches."); }
        });
        open
    }

    fn canvas(&mut self, ui: &mut Ui, ready: bool) -> Option<u64> {
        let mut zoom = 1.0;
        let mut fit_group = false;
        ui.horizontal_wrapped(|ui| {
            let selected = self.zone.and_then(|z| self.zones.get(&z));
            let mut zone = self.zone;
            egui::ComboBox::from_id_salt("map-zone").width((ui.available_width() - 217.0).clamp(104.0, 225.0))
                .selected_text(selected.map_or("Loading", |(label, _)| label.as_str())).truncate()
                .show_ui(ui, |ui| {
                    for (&id, (label, n)) in &self.zones {
                        ui.selectable_value(&mut zone, Some(id), format!("{label}  ·  {n} online"));
                    }
                });
            if zone != self.zone {
                self.zone = zone;
                self.camera = None;
                self.follow = None;
            }
            if ui.button("−").on_hover_text("Zoom out").clicked() { zoom = 0.67; }
            if ui.button("+").on_hover_text("Zoom in").clicked() { zoom = 1.5; }
            if ui.button("Fit zone").clicked() {
                self.camera = None;
                self.follow = None;
            }
            fit_group = ui.button("Fit players").clicked();
        });
        let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let frame = response.rect;
        painter.rect_filled(frame, 7, SEA);
        let Some(zone) = self.zone else { return None };
        let mut group = Rect::NOTHING;
        for (_, point) in self.in_zone() { group.extend_with(point); }
        if group.is_negative() {
            painter.text(frame.center(), Align2::CENTER_CENTER, "Waiting for positions", FontId::proportional(15.0), SOFT);
            return None;
        }
        let art = self.terrain.as_mut().filter(|map| map.zone == zone);
        let bounds = art.as_ref().and_then(|map| map.bounds).unwrap_or_else(|| group.expand(100.0));
        if fit_group {
            self.camera = Some(Camera::fit(frame, group.expand(12.0)));
            self.follow = None;
        }
        let texture = art.and_then(|map| {
            if let Some(pixels) = map.pixels.take() {
                map.texture = Some(ui.ctx().load_texture("staff-zone", pixels, egui::TextureOptions::LINEAR));
            }
            map.texture.as_ref().map(|t| t.id())
        });
        let mut camera = self.camera.unwrap_or_else(|| Camera::fit(frame, bounds.union(group)));
        if let Some(point) = self.followed().filter(|p| p.zone == self.zone).and_then(Online::point) {
            if self.camera.is_none() { camera.scale = camera.scale.max(frame.height() / 160.0); }
            camera.center = point;
            self.camera = Some(camera);
        }
        if response.dragged() {
            self.follow = None;
            camera.center -= response.drag_delta() / camera.scale;
            self.camera = Some(camera);
        }
        let pointer = response.hover_pos();
        let mut anchor = Vec2::ZERO;
        if let Some(mouse) = pointer {
            let wheel = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
            if wheel != 0.0 {
                zoom *= (wheel * 0.006).clamp(-1.0, 1.0).exp();
                if self.follow.is_none() { anchor = mouse - frame.center(); }
            }
        }
        if zoom != 1.0 {
            camera.zoom(zoom, anchor);
            self.camera = Some(camera);
        }
        if let Some(texture) = texture {
            let rect = Rect::from_min_max(camera.project(frame, bounds.min), camera.project(frame, bounds.max));
            painter.image(texture, rect, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        }
        draw_grid(&painter, frame, camera, texture.is_none());
        let hit = pointer.and_then(|mouse| self.hit(frame, camera, mouse)).map(|p| p.character_id);
        if ui.input(|i| i.pointer.primary_pressed()) {
            self.pressed = hit;
        }
        for (p, point) in self.in_zone() {
            let at = camera.project(frame, point);
            if !frame.contains(at) { continue; }
            let tracked = self.follow == Some(p.character_id);
            let color = if tracked { GOLD } else { p.color() };
            painter.circle_filled(at, 6.5, Color32::BLACK);
            painter.circle_filled(at, 5.0, color);
            if tracked || hit == Some(p.character_id) {
                painter.circle_stroke(at, 9.0, Stroke::new(2.0_f32, color));
            }
        }
        let clicked = ready && response.clicked() && self.pressed == hit;
        if let Some(id) = hit {
            response.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_ui(|ui| {
                if let Some(p) = self.players.iter().find(|p| p.character_id == id) { p.details(ui); }
                if let Some(mouse) = pointer {
                    let mut nearby = self.in_zone().filter(|(p, point)| {
                        p.character_id != id && camera.project(frame, *point).distance_sq(mouse) <= 144.0
                    }).peekable();
                    if nearby.peek().is_some() {
                        ui.label("Also here · choose by name in the list:");
                        for (p, _) in nearby.take(5) { ui.label(&p.name); }
                    }
                }
                ui.label(if ready { "Click to open character" } else { "Refreshing positions…" });
            });
        } else if let Some(mouse) = pointer {
            let world = camera.center + (mouse - frame.center()) / camera.scale;
            response.on_hover_cursor(egui::CursorIcon::Grab).on_hover_ui(|ui| {
                ui.label(format!("X {:.1}   Z {:.1}", -world.y, world.x));
                ui.label("Drag to pan · Scroll to zoom");
            });
        }
        if clicked { hit } else { None }
    }
}

fn draw_grid(painter: &egui::Painter, frame: Rect, camera: Camera, grid: bool) {
    let metres = (48.0 / camera.scale).log2().ceil().exp2();
    let step = metres * camera.scale;
    if grid {
        let origin = camera.project(frame, Pos2::ZERO);
        let stroke = Stroke::new(1.0_f32, Color32::from_rgb(29, 82, 88));
        let x = frame.left() + (origin.x - frame.left()).rem_euclid(step);
        let y = frame.top() + (origin.y - frame.top()).rem_euclid(step);
        for n in 0..=(frame.width() / step) as usize {
            painter.vline(x + n as f32 * step, frame.y_range(), stroke);
        }
        for n in 0..=(frame.height() / step) as usize {
            painter.hline(frame.x_range(), y + n as f32 * step, stroke);
        }
    }
    let at = frame.left_top() + vec2(7.0, 6.0);
    painter.rect_filled(Rect::from_min_size(at, vec2(step + 14.0, 27.0)), 4, Color32::from_black_alpha(175));
    painter.text(at + vec2(7.0, 3.0), Align2::LEFT_TOP, format!("N ↑  {metres:.0} m"), FontId::proportional(12.0), PAPER);
    painter.hline(at.x + 7.0..=at.x + 7.0 + step, at.y + 22.0, Stroke::new(2.0_f32, PAPER));
}

impl Panel {
    pub(super) fn map_load(&mut self) {
        // A manual refresh can retry failed art; ordinary ticks only update positions.
        if self.map.terrain.as_ref().is_some_and(|map| map.error.is_some()) {
            self.map.terrain = None;
        }
        self.map_poll();
    }

    fn map_poll(&mut self) {
        if self.session.is_none() || self.pending.is_some() { return; }
        self.map.requested = Some(Instant::now());
        let fetch = self.map.zone.filter(|&zone| self.map.terrain.as_ref().is_none_or(|m| m.zone != zone));
        self.request(move |session| {
            let map = fetch.map(|zone| ZoneMap::load(session, zone).unwrap_or_else(|error| ZoneMap {
                zone, bounds: None, pixels: None, texture: None, error: Some(error),
            }));
            // One world snapshot for every pin and list row, including zone changes.
            let players = decode(session.get("/players/online")?)?;
            Ok(Reply::Map(Data { players, map }))
        });
    }

    pub(super) fn map_ui(&mut self, ui: &mut Ui) {
        let ready = self.session.is_some() && self.pending.is_none();
        let state = &mut self.map;
        let mut open = None;
        let height = ui.available_height();
        let narrow = ui.available_width() < 510.0;
        egui::ScrollArea::vertical().id_salt("live-map").auto_shrink([false, false]).show(ui, |ui| {
            let top = ui.cursor().top();
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("{} online", state.players.len()));
                ui.colored_label(MINT, "Player");
                ui.colored_label(CORAL, "Staff");
                if let Some(p) = state.followed() {
                    ui.colored_label(GOLD, format!("Following {}", p.name));
                    if ui.button("Stop").clicked() { state.follow = None; }
                } else { ui.colored_label(SOFT, "Drag to pan · Scroll to zoom"); }
                if let Some(map) = state.terrain.as_ref().filter(|m| Some(m.zone) == state.zone)
                    && let Some(error) = &map.error {
                    ui.colored_label(CORAL, "Grid only").on_hover_text(format!("{error} Click Refresh to retry."));
                }
                if let Some(at) = state.updated {
                    let age = at.elapsed().as_secs();
                    ui.colored_label(if age >= 6 { CORAL } else { SOFT }, format!("Updated {age}s ago"));
                }
            });
            if state.players.is_empty() {
                ui.label(if state.updated.is_some() { "Nobody is online in this realm." } else { "Waiting for the online roster…" });
                return;
            }
            let width = ui.available_width();
            let h = (height - (ui.cursor().top() - top)).max(185.0);
            let layout = egui::Layout::top_down(egui::Align::Min);
            if narrow {
                open = ui.allocate_ui_with_layout(vec2(width, (h * 0.6).max(220.0)), layout, |ui| state.canvas(ui, ready)).inner;
                let row = ui.allocate_ui_with_layout(vec2(width, (h * 0.4).max(155.0)), layout, |ui| state.roster(ui, ready)).inner;
                open = open.or(row);
            } else {
                ui.horizontal_top(|ui| {
                    let list = (width * 0.31).clamp(208.0, 300.0);
                    let row = ui.allocate_ui_with_layout(vec2(list, h), layout, |ui| state.roster(ui, ready)).inner;
                    let pin = ui.allocate_ui_with_layout(vec2(ui.available_width(), h), layout, |ui| state.canvas(ui, ready)).inner;
                    open = row.or(pin);
                });
            }
        });
        if let Some(id) = open && ready {
            self.open_character(id);
            return;
        }
        let needs_map = state.zone.is_some_and(|zone| state.terrain.as_ref().is_none_or(|m| m.zone != zone));
        let delay = if needs_map && self.error.is_empty() { Duration::ZERO } else {
            state.requested.map_or(Duration::ZERO, |at| INTERVAL.saturating_sub(at.elapsed()))
        };
        if ready && delay.is_zero() && !ui.input(|i| i.pointer.any_down()) {
            self.map_poll();
        }
        ui.ctx().request_repaint_after(if !ready || delay.is_zero() { Duration::from_millis(50) } else { delay });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: u64, zone: u32, x: f32, z: f32) -> Online {
        Online { character_id: id, zone: Some(zone), position: Some([x, 333.0, z]), name: format!("Hero {id}"),
            role: None, zone_name: None, search: String::new() }
    }

    #[test]
    fn north_is_positive_x_and_cursor_zoom_keeps_the_world_point_fixed() {
        let frame = Rect::from_min_size(pos2(10.0, 30.0), vec2(432.0, 232.0));
        let mut camera = Camera::fit(frame, Rect::from_min_max(pos2(-100.0, -50.0), pos2(100.0, 50.0)));
        let point = at(1, 7, 25.0, 50.0).point().unwrap();
        let screen = camera.project(frame, point);
        assert_eq!(screen, frame.center() + vec2(100.0, -50.0));
        camera.zoom(2.0, screen - frame.center());
        assert_eq!(camera.project(frame, point), screen);
    }

    #[test]
    fn selection_is_nearest_in_this_zone_and_prefers_followed_on_overlap() {
        let frame = Rect::from_center_size(Pos2::ZERO, vec2(200.0, 160.0));
        let camera = Camera { center: Pos2::ZERO, scale: 1.0 };
        let mut state = State { zone: Some(7), follow: Some(4), ..State::default() };
        state.accept(Data { map: None, players: vec![at(1, 9, 0.0, 0.0), at(2, 7, 0.0, 9.0),
            at(3, 7, 0.0, 2.0), at(4, 7, 0.0, 2.0)] });
        let pick = |x| state.hit(frame, camera, pos2(x, 0.0)).map(|p| p.character_id);
        assert_eq!(pick(0.0), Some(4));
        assert_eq!(pick(8.0), Some(2));
        assert_eq!(pick(23.0), None);
    }

    #[test]
    fn follow_crosses_zones_and_late_art_cannot_override_selection() {
        let mut state = State { zone: Some(7), follow: Some(2), search: "hero".into(), ..State::default() };
        let old = ZoneMap { zone: 7, bounds: None, pixels: None, texture: None, error: None };
        state.accept(Data { map: Some(old), players: vec![at(1, 7, 5.0, 3.0), at(2, 8, 5.0, 3.0)] });
        assert_eq!(state.zone, Some(8));
        assert!(state.terrain.is_none());
        assert_eq!(state.search, "hero");
        state.accept(Data { map: None, players: vec![at(1, 7, 5.0, 3.0)] });
        assert_eq!(state.follow, None);
        assert_eq!(state.zone, Some(7));
    }
}
