use super::*;

const REASON_LIMIT: usize = 160;
const DURATION: std::ops::RangeInclusive<u32> = 5..=300;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Effect {
    BigHead,
    SmallHead,
    Slow,
    Fast,
    Tiny,
    Giant,
    Reset,
}

impl Effect {
    fn caption(self) -> (&'static str, &'static str) {
        match self {
            Self::BigHead => ("Big head", "All visible heads grow to 3.2× size in this player's view only."),
            Self::SmallHead => ("Small head", "All visible heads shrink to 0.4× size in this player's view only."),
            Self::Slow => ("Slow", "Run at 0.5× speed on foot. Mounts are unchanged."),
            Self::Fast => ("Fast", "Run at 1.75× speed on foot. Mounts are unchanged."),
            Self::Tiny => ("Tiny", "Shrink to half size. Nearby players see the change too."),
            Self::Giant => ("Giant", "Grow to twice normal size. Nearby players see the change too."),
            Self::Reset => ("Reset", "Clear the temporary staff effect and return to normal immediately."),
        }
    }

    fn draw(self, painter: &egui::Painter, center: egui::Pos2) {
        let at = |x, y| center + egui::vec2(x, y);
        let line = |a, b, width: f32, color| {
            painter.line_segment([a, b], egui::Stroke::new(width, color));
        };
        match self {
            Self::Slow => {
                // A pocket watch with a short hand and winding stem.
                line(at(0.0, -12.0), at(0.0, -19.0), 4.0, GOLD);
                line(at(-4.0, -19.0), at(4.0, -19.0), 3.0, GOLD);
                let dial = at(0.0, 2.0);
                painter.circle_filled(dial, 16.0, GOLD);
                painter.circle_filled(dial, 13.0, SEA);
                line(dial, at(0.0, -8.0), 2.5, PAPER);
                line(dial, at(6.0, 6.0), 2.5, PAPER);
                painter.circle_filled(dial, 2.5, CORAL);
            }
            Self::Fast => {
                for y in [-8.0_f32, 0.0, 8.0] {
                    line(at(-24.0 + y.abs(), y), at(-7.0, y), 2.5, MINT);
                }
                for x in [-3.0, 10.0] {
                    line(at(x, -13.0), at(x + 12.0, 0.0), 5.0, GOLD);
                    line(at(x, 13.0), at(x + 12.0, 0.0), 5.0, GOLD);
                }
            }
            Self::Reset => {
                painter.circle_stroke(center, 15.0, egui::Stroke::new(3.0_f32, MINT));
                line(at(4.0, -21.0), at(-3.0, -15.0), 3.0, MINT);
                line(at(4.0, -9.0), at(-3.0, -15.0), 3.0, MINT);
                line(at(-7.0, 0.0), at(-2.0, 5.0), 3.0, PAPER);
                line(at(-2.0, 5.0), at(7.0, -4.0), 3.0, PAPER);
            }
            Self::BigHead | Self::SmallHead | Self::Tiny | Self::Giant => {
                let (scale, radius) = if self == Self::BigHead {
                    (1.0, 14.0)
                } else if self == Self::SmallHead {
                    (1.5, 3.5)
                } else if self == Self::Tiny {
                    (0.65, 5.0)
                } else {
                    (1.5, 10.0)
                };
                let neck = radius - 7.0 * scale;
                line(at(0.0, neck), at(0.0, neck + 8.0 * scale), 7.0 * scale, MINT);
                let face = at(0.0, neck - radius);
                painter.circle_filled(face, radius, GOLD);
                for side in [-1.0, 1.0] {
                    let x = side * scale;
                    line(at(0.0, neck + 3.0 * scale), at(8.0 * x, neck), 3.0 * scale, MINT);
                    line(at(0.0, neck + 7.0 * scale), at(4.0 * x, neck + 13.0 * scale), 4.0 * scale, MINT);
                    painter.circle_filled(face + egui::vec2(side * radius * 0.4, 0.0), radius * 0.14, SEA);
                    if matches!(self, Self::Tiny | Self::Giant) {
                        let direction = if self == Self::Tiny { 1.0 } else { -1.0 };
                        painter.arrow(at(20.0 * side, -10.0 * direction), egui::vec2(0.0, 20.0 * direction),
                            egui::Stroke::new(2.0_f32, PAPER));
                    }
                }
            }
        }
    }
}

pub(super) struct State {
    effect: Effect,
    seconds: u32,
    reason: String,
}

impl Default for State {
    fn default() -> Self {
        Self { effect: Effect::BigHead, seconds: 30, reason: String::new() }
    }
}

fn denied(me: &Value, target: &Player) -> Option<&'static str> {
    if me["role"] != "admin" || !allowed(me, "powers") {
        Some("Only local admins with staff powers can use effects.")
    } else if me["account"] != target.account && !target.can_moderate(me) {
        Some("Choose your own character or a player below your staff rank.")
    } else if !target.online {
        Some("This character is offline. Choose an online character in Players.")
    } else {
        None
    }
}

impl State {
    fn gallery(&mut self, ui: &mut Ui) {
        use Effect::*;
        let gap = ui.spacing().item_spacing.x;
        let width = ui.available_width();
        let columns = [6, 3, 2].into_iter()
            .find(|&n| width + gap >= n as f32 * (104.0 + gap)).unwrap_or(1);
        let tile = egui::vec2(((width + gap) / columns as f32 - gap).floor(), 76.0);
        let head = if self.effect == SmallHead { SmallHead } else { BigHead };
        for row in [head, Slow, Fast, Tiny, Giant, Reset].chunks(columns) {
            ui.horizontal(|ui| {
                for &effect in row {
                    let (name, hint) = effect.caption();
                    let selected = self.effect == effect;
                    // Keep a native labelled button for keyboard navigation and screen readers.
                    let mut button = egui::Button::new(RichText::new(name).color(Color32::TRANSPARENT))
                        .min_size(tile).selected(selected);
                    if selected { button = button.stroke(egui::Stroke::new(2.0_f32, GOLD)); }
                    let response = ui.add(button).on_hover_text(hint);
                    if response.clicked() { self.effect = effect; }
                    if ui.is_rect_visible(response.rect) {
                        let rect = response.rect;
                        effect.draw(ui.painter(), rect.center_top() + egui::vec2(0.0, 28.0));
                        ui.painter().text(rect.center_bottom() - egui::vec2(0.0, 6.0),
                            egui::Align2::CENTER_BOTTOM, name, theme::display(16.0), if selected { GOLD } else { PAPER });
                    }
                }
            });
        }
    }

    fn valid(&self) -> bool {
        let reason = self.reason.trim();
        (self.effect == Effect::Reset || DURATION.contains(&self.seconds))
            && !reason.is_empty() && reason.chars().count() <= REASON_LIMIT
            && !reason.chars().any(char::is_control)
    }

    fn review(&self, target: &Player) -> Write {
        let (name, description) = self.effect.caption();
        let reason = self.reason.trim();
        let seconds = if self.effect == Effect::Reset { 0 } else { self.seconds };
        let mut detail = format!("Account #{}\n{description}", target.account);
        if seconds != 0 {
            let _ = write!(detail, "\nLasts {seconds} seconds. Replaces any current staff effect.");
        }
        let _ = write!(detail, "\nReason: {reason}");
        Write {
            path: format!("/players/{}/effects", target.character_id),
            body: json!({"account":target.account, "op":self.effect, "seconds":seconds, "reason":reason}),
            title: format!("{name}  ·  {}", target.label()),
            detail,
        }
    }
}

impl Panel {
    pub(super) fn effects_ui(&mut self, ui: &mut Ui) {
        let Some(session) = &self.session else { return };
        let Some(target) = self.player() else {
            ui.colored_label(SOFT, "Choose an online character in Players first.");
            return;
        };
        if let Some(message) = denied(&session.me, target) {
            heading(ui, &target.label(), 21.0);
            ui.colored_label(SOFT, message);
            return;
        }
        let label = target.label();
        scroll(ui, "staff-effects", |ui| {
            ui.horizontal_wrapped(|ui| {
                heading(ui, &label, 21.0);
                ui.colored_label(MINT, "Online");
            });
            let state = &mut self.effects;
            state.gallery(ui);
            if matches!(state.effect, Effect::BigHead | Effect::SmallHead) {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Head size");
                    ui.selectable_value(&mut state.effect, Effect::BigHead, "Big");
                    ui.selectable_value(&mut state.effect, Effect::SmallHead, "Small");
                });
            }
            let (name, description) = state.effect.caption();
            ui.horizontal_wrapped(|ui| {
                heading(ui, name, 18.0);
                ui.label(description);
            });
            let reset = state.effect == Effect::Reset;
            if !reset {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Duration");
                    ui.add(egui::Slider::new(&mut state.seconds, DURATION).suffix(" s"));
                    for (seconds, label) in [(15, "15 sec"), (60, "1 min"), (300, "5 min")] {
                        ui.selectable_value(&mut state.seconds, seconds, label);
                    }
                });
                ui.colored_label(SOFT, "Replaces any current staff effect. Choose Reset to end it early.");
            }
            ui.add(egui::TextEdit::singleline(&mut state.reason).char_limit(REASON_LIMIT)
                .desired_width(f32::INFINITY).hint_text("Reason for staff history (required)"));
            let valid = state.valid();
            if !valid && !state.reason.is_empty() {
                ui.colored_label(CORAL, "Enter a reason using printable characters.");
            }
            if primary(ui, if reset { "Review reset" } else { "Review effect" }, valid)
                && let Some(target) = self.player()
            {
                self.confirm = Some(self.effects.review(target));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_online_self_or_lower_rank_with_admin_powers() {
        let mut me = json!({"role":"admin","permissions":["powers"],"account":12});
        let mut target: Player = decode(json!({"character_id":33,"account":12,"name":"Test",
            "role":"admin","online":true,"banned":false,"muted":false})).unwrap();
        assert_eq!(denied(&me, &target), None);
        target.account = 14;
        assert!(denied(&me, &target).is_some());
        target.role = "player".into();
        assert_eq!(denied(&me, &target), None);
        target.online = false;
        assert!(denied(&me, &target).is_some());
        target.online = true;
        me["role"] = json!("moderator");
        assert!(denied(&me, &target).is_some());
        me["role"] = json!("admin");
        me["permissions"] = json!([]);
        assert!(denied(&me, &target).is_some());
    }

    #[test]
    fn reset_drops_previous_timer_and_review_uses_trimmed_reason() {
        let target: Player = decode(json!({"character_id":33,"account":12,"name":"Test",
            "role":"player","online":true,"banned":false,"muted":false})).unwrap();
        let mut state = State { effect: Effect::BigHead, seconds: 300, reason: "  Parade  ".into() };
        let timed = state.review(&target);
        assert_eq!(timed.body["op"], "big_head");
        assert!(timed.detail.contains("300 seconds"));
        state.effect = Effect::Reset;
        let reset = state.review(&target);
        assert_eq!(reset.body, json!({"account":12,"op":"reset","seconds":0,"reason":"Parade"}));
        assert!(!reset.detail.contains("300 seconds"));
    }

    #[test]
    fn timers_and_printable_reasons_are_bounded_in_characters_not_bytes() {
        let mut state = State { effect: Effect::Fast, seconds: 5, reason: "é".repeat(160) };
        assert!(state.valid());
        state.reason.push('!');
        assert!(!state.valid());
        for reason in ["   ", "bad\tinput", "bad\0input"] {
            state.reason = reason.into();
            assert!(!state.valid());
        }
        state.reason = "Race".into();
        for seconds in [4, 301] {
            state.seconds = seconds;
            assert!(!state.valid());
        }
    }
}
