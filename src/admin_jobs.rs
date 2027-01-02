use super::*;
use std::collections::BTreeMap;

const ROLES: [&str; 5] = ["player", "tester", "builder", "moderator", "admin"];
const ROLE_SCOPE: &str = "This changes every character on the account. It signs them out of staff tools and may disconnect them from the game. Staff outfits update at next login.";

#[derive(Deserialize)]
struct Progress {
    job_id: i32,
    level: u32,
    xp: u32,
    active: bool,
}

struct Job {
    id: i32,
    name: String,
    progress: Option<Progress>,
}

pub(super) struct Data {
    character: u64,
    jobs: Vec<Job>,
}

impl Data {
    fn read(character: u64, current: Value, catalog: Value) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Jobs<T> {
            jobs: T,
        }
        let learned = decode::<Jobs<Vec<Progress>>>(current)?.jobs;
        let mut names = decode::<Jobs<BTreeMap<i32, String>>>(catalog)?.jobs;
        let mut jobs = Vec::with_capacity(names.len().max(learned.len()));
        for progress in learned {
            let id = progress.job_id;
            let name = names.remove(&id).unwrap_or_else(|| format!("Job #{id}"));
            jobs.push(Job { id, name, progress: Some(progress) });
        }
        jobs.extend(names.into_iter().map(|(id, name)| Job { id, name, progress: None }));
        let group = |job: &Job| match &job.progress {
            Some(p) if p.active => 0,
            Some(_) => 1,
            None => 2,
        };
        jobs.sort_unstable_by(|a, b| (group(a), &a.name, a.id).cmp(&(group(b), &b.name, b.id)));
        Ok(Self { character, jobs })
    }
}

#[derive(Default)]
pub(super) struct State {
    data: Option<Data>,
    selected: usize,
    switch: bool,
    level: String,
    xp: String,
    roles: bool,
    role: &'static str,
    reason: String,
}

impl State {
    pub(super) fn accept(&mut self, data: Data) {
        *self = Self { data: Some(data), ..Self::default() };
    }

    fn jobs_ui(&mut self, ui: &mut Ui, p: &Player, edit: bool, confirm: &mut Option<Write>) {
        let Some(data) = self.data.as_ref().filter(|d| d.character == p.character_id) else {
            ui.label("Refresh to load this character's jobs.");
            return;
        };
        ui.columns(2, |columns| {
            scroll(&mut columns[0], "staff-job-list", |ui| {
                heading(ui, "Learned jobs", 18.0);
                let learned = data.jobs.partition_point(|job| job.progress.is_some());
                if learned == 0 { ui.label("No jobs learned."); }
                for (index, job) in data.jobs.iter().enumerate() {
                    if index == learned {
                        if !edit { break; }
                        ui.separator();
                        heading(ui, "Available to learn", 18.0);
                    }
                    let button = match &job.progress {
                        Some(row) => {
                            let status = if row.active { "Active · " } else { "" };
                            egui::Button::new(format!("{status}{} · Lv {} · {} XP", job.name, row.level, row.xp))
                        }
                        None => egui::Button::new(&job.name),
                    };
                    let button = button.selected(index == self.selected)
                        .wrap().min_size(egui::vec2(ui.available_width(), 30.0));
                    if ui.add(button).clicked() && self.selected != index {
                        self.selected = index;
                        self.level.clear();
                        self.xp.clear();
                        self.switch = false;
                    }
                }
            });
            let Some(job) = data.jobs.get(self.selected) else { return };
            if !edit && job.progress.is_none() { return; }
            scroll(&mut columns[1], "staff-job-editor", |ui| {
                heading(ui, &job.name, 21.0);
                ui.colored_label(SOFT, format!("Job #{}", job.id));
                let Some(row) = &job.progress else {
                    ui.label("Teach this job and give its starter outfit.");
                    ui.checkbox(&mut self.switch, "Make active now");
                    if primary(ui, "Review new job", true) {
                        *confirm = job.review(p, Change::Learn(self.switch));
                    }
                    return;
                };
                ui.label(format!("Level {} · {} XP", row.level, row.xp));
                if row.active { ui.colored_label(MINT, "Active job"); }
                if !edit {
                    ui.colored_label(SOFT, "Only admins can change jobs.");
                    return;
                }
                if !row.active && ui.button("Make active...").clicked() {
                    *confirm = job.review(p, Change::Activate);
                }
                ui.separator();
                ui.push_id(job.id, |ui| {
                    ui.label("Set level · resets XP to the start of that level");
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.level).hint_text("1 to 20").desired_width(95.0));
                        let level = self.level.trim().parse().ok().filter(|n| valid_level(row, *n));
                        if primary(ui, "Review level", level.is_some()) && let Some(n) = level {
                            *confirm = job.review(p, Change::Level(n));
                        }
                    });
                    ui.label("Set total XP · the realm recalculates the level");
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.xp).hint_text("0 to 10000000").desired_width(115.0));
                        let xp = self.xp.trim().parse().ok().filter(|n| valid_xp(row, *n));
                        if primary(ui, "Review XP", xp.is_some()) && let Some(n) = xp {
                            *confirm = job.review(p, Change::Xp(n));
                        }
                    });
                });
            });
        });
    }

    fn role_ui(&mut self, ui: &mut Ui, me: &Value, p: &Player, confirm: &mut Option<Write>) {
        heading(ui, &format!("Account #{} · currently {}", p.account, p.role), 20.0);
        if !can_change_role(me, p) {
            ui.colored_label(SOFT, "You cannot change your own account's role.");
            return;
        }
        ui.label(ROLE_SCOPE);
        if p.role == "admin" {
            ui.colored_label(CORAL, "You can revoke only an admin grant you made through this panel.");
        }
        if p.banned { ui.colored_label(CORAL, "A banned account can only be reset to player."); }
        ui.horizontal_wrapped(|ui| {
            ui.label("New role");
            for role in ROLES {
                let choice = egui::Button::new(role).selected(self.role == role);
                if ui.add_enabled(eligible(p, role), choice).clicked() { self.role = role; }
            }
        });
        match self.role {
            "admin" => { ui.colored_label(CORAL, "Grants full realm control, including staff appointments."); }
            "moderator" => { ui.colored_label(CORAL, "Grants staff tools, including moderation and mail."); }
            _ => {}
        }
        ui.add(egui::TextEdit::singleline(&mut self.reason).hint_text("Required reason for staff history")
            .char_limit(500).desired_width(f32::INFINITY));
        let reason = self.reason.trim();
        let valid = eligible(p, self.role) && !reason.is_empty() && reason.chars().count() <= 500
            && !self.reason.chars().any(char::is_control);
        if primary(ui, "Review role change", valid) {
            *confirm = Some(Write {
                path: format!("/players/{}/role", p.character_id),
                body: json!({"account":p.account, "expected":p.role, "role":self.role, "reason":reason}),
                title: format!("{} · Account #{}: {} to {}", p.label(), p.account, p.role, self.role),
                detail: format!("{ROLE_SCOPE}\nReason: {reason}"),
            });
        }
    }
}

fn can_change_role(me: &Value, p: &Player) -> bool {
    me["role"] == "admin" && allowed(me, "role") && me["account"].as_u64().is_some_and(|id| id != p.account)
}

fn eligible(p: &Player, role: &str) -> bool {
    ROLES.contains(&p.role.as_str()) && ROLES.contains(&role) && role != p.role && (!p.banned || role == "player")
}

fn valid_level(row: &Progress, n: u32) -> bool { (1..=20).contains(&n) && n != row.level }
fn valid_xp(row: &Progress, n: u32) -> bool { n <= 10_000_000 && n != row.xp }

enum Change { Learn(bool), Activate, Level(u32), Xp(u32) }

impl Job {
    fn review(&self, p: &Player, change: Change) -> Option<Write> {
        let id = self.id;
        let (body, detail) = match (&self.progress, change) {
            (None, Change::Learn(active)) => {
                let switch = if active { "Switch to it now." } else { "Keep the current job active." };
                (json!({"job_id":id, "op":"learn", "active":active}), format!("Teach this job and give its starter outfit. {switch}"))
            }
            (Some(row), Change::Activate) if !row.active => (
                json!({"job_id":id, "op":"activate"}), "Switch to this job and its outfit now.".into()),
            (Some(row), Change::Level(n)) if valid_level(row, n) => (
                json!({"job_id":id, "level":n}),
                format!("Level {} to {n}. Replace {} XP with the starting XP for level {n}.", row.level, row.xp)),
            (Some(row), Change::Xp(n)) if valid_xp(row, n) => (
                json!({"job_id":id, "xp":n}),
                format!("Replace {} XP with {n} total XP. The realm will recalculate level {}.", row.xp, row.level)),
            _ => return None,
        };
        Some(Write {
            path: format!("/players/{}/jobs", p.character_id),
            title: format!("{} · {} (job #{id})", p.label(), self.name),
            body,
            detail,
        })
    }
}

impl Panel {
    pub(super) fn jobs_load(&mut self) {
        self.jobs = State::default();
        let Some(id) = self.player().map(|p| p.character_id) else { return };
        self.request(move |s| {
            let current = s.get(&format!("/players/{id}/jobs"))?;
            Data::read(id, current, s.get("/names")?).map(Reply::Jobs)
        });
    }

    pub(super) fn jobs_ui(&mut self, ui: &mut Ui) {
        let (Some(session), Some(list)) = (&self.session, &self.players) else { return };
        let Some(p) = list.rows.iter().find(|p| Some(p.character_id) == self.target) else { return };
        let me = &session.me;
        let roles = me["role"] == "admin" && allowed(me, "role");
        ui.horizontal_wrapped(|ui| {
            heading(ui, &p.label(), 20.0);
            if tab_button(ui, !self.jobs.roles, "Character jobs") { self.jobs.roles = false; }
            if roles && tab_button(ui, self.jobs.roles, "Account role") { self.jobs.roles = true; }
        });
        ui.separator();
        ui.push_id(p.character_id, |ui| {
            if roles && self.jobs.roles {
                scroll(ui, "staff-account-role", |ui| self.jobs.role_ui(ui, me, p, &mut self.confirm));
            } else {
                self.jobs.jobs_ui(ui, p, me["role"] == "admin" && allowed(me, "jobs"), &mut self.confirm);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn player() -> Player {
        decode(json!({"character_id":44, "account":7, "role":"tester", "name":"Pip",
            "online":true, "banned":false, "muted":false})).unwrap()
    }

    #[test]
    fn catalog_excludes_learned_jobs_and_keeps_unlisted_progress() {
        let data = Data::read(44, json!({"jobs":[
            {"job_id":45, "level":2, "xp":99, "active":false},
            {"job_id":11, "level":4, "xp":400, "active":true}]}),
            json!({"jobs":{"11":"Medic", "35":"Archer"}})).unwrap();
        let [active, other, new] = data.jobs.as_slice() else { panic!("unexpected jobs") };
        assert_eq!(active.name, "Medic");
        let p = player();
        assert!(active.review(&p, Change::Activate).is_none());
        assert!(active.review(&p, Change::Learn(false)).is_none());
        assert_eq!(other.review(&p, Change::Activate).unwrap().body, json!({"job_id":45,"op":"activate"}));
        let write = new.review(&p, Change::Learn(true)).unwrap();
        assert_eq!(write.path, "/players/44/jobs");
        assert_eq!(write.body, json!({"job_id":35,"op":"learn","active":true}));
        assert!(new.review(&p, Change::Level(5)).is_none());
    }

    #[test]
    fn progression_changes_are_absolute_exclusive_and_bounded() {
        let p = player();
        let job = Job { id: 14, name: "Miner".into(), progress: Some(Progress { job_id: 14, level: 5, xp: 850, active: true }) };
        for change in [Change::Level(0), Change::Level(5), Change::Level(21), Change::Xp(850), Change::Xp(10_000_001)] {
            assert!(job.review(&p, change).is_none());
        }
        assert_eq!(job.review(&p, Change::Level(20)).unwrap().body, json!({"job_id":14,"level":20}));
        assert_eq!(job.review(&p, Change::Xp(0)).unwrap().body, json!({"job_id":14,"xp":0}));
    }

    #[test]
    fn role_access_is_account_scoped_and_requires_explicit_permission() {
        let mut p = player();
        let mut me = json!({"account":7, "role":"admin", "permissions":["role"]});
        assert!(!can_change_role(&me, &p));
        me["account"] = json!(8);
        assert!(can_change_role(&me, &p));
        me["role"] = json!("moderator");
        assert!(!can_change_role(&me, &p));
        assert!(!can_change_role(&json!({"account":8,"role":"admin"}), &p));
        assert!(!eligible(&p, "tester"));
        assert!(eligible(&p, "admin"));
        p.banned = true;
        assert!(!eligible(&p, "admin"));
        assert!(eligible(&p, "player"));
    }
}
