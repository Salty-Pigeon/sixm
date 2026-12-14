//! The window a double-click opens: the runner (VODKA is found by itself),
//! the game for other runners, a server to join, Play, and what happened.
//! The work runs on a thread; what it says (`say!`) comes back to the log.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use eframe::egui::{self, Color32, FontId, Margin, RichText, Stroke, TextEdit, TextStyle, vec2};

use super::{
    BRAND, Opts, Profile, SINK, launch, load_settings, local_app_data, save_profile,
    settings_file, valid_server, vodka,
};

const ACCENT: Color32 = Color32::from_rgb(236, 72, 153);
const ACCENT_HOVER: Color32 = Color32::from_rgb(244, 114, 182);
const BACKGROUND: Color32 = Color32::from_rgb(17, 17, 23);
const CARD: Color32 = Color32::from_rgb(28, 28, 37);
const FIELD: Color32 = Color32::from_rgb(12, 12, 17);
const MUTED: Color32 = Color32::from_rgb(140, 140, 160);
const TEXT: Color32 = Color32::from_rgb(230, 230, 240);
const GOOD: Color32 = Color32::from_rgb(110, 214, 140);
const BAD: Color32 = Color32::from_rgb(248, 113, 113);
/// The status log's height; the window scrolls if it is too short for all.
const LOG_HEIGHT: f32 = 170.0;

pub(crate) fn run() -> Result<(), String> {
    let local = local_app_data()?;
    let file = settings_file(&local);
    let mut app = App::new(local, file.clone(), load_settings(&file).unwrap_or_default());
    if file.exists() && load_settings(&file).is_err() {
        app.note(Tone::Bad, format!("Your saved settings could not be read ({}); starting fresh.", file.display()));
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(BRAND)
            .with_inner_size([560.0, 700.0])
            .with_min_inner_size([480.0, 420.0]),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        BRAND,
        options,
        Box::new(move |cc| {
            style(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| format!("Could not open the window: {e}"))
}

/// For an error before (or instead of) the window.
pub(crate) fn error_box(text: &str) {
    rfd::MessageDialog::new()
        .set_title(BRAND)
        .set_description(text)
        .set_level(rfd::MessageLevel::Error)
        .show();
}

fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut v = egui::Visuals::dark();
    v.panel_fill = BACKGROUND;
    v.window_fill = BACKGROUND;
    v.extreme_bg_color = FIELD;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.6);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT_HOVER;
    for (w, fill) in [
        (&mut v.widgets.inactive, Color32::from_rgb(44, 44, 58)),
        (&mut v.widgets.hovered, Color32::from_rgb(58, 58, 76)),
        (&mut v.widgets.active, Color32::from_rgb(70, 70, 92)),
    ] {
        w.weak_bg_fill = fill;
        w.bg_fill = fill;
        w.corner_radius = 8.into();
        w.bg_stroke = Stroke::NONE;
    }
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(90, 90, 115));
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(40, 40, 52));
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(10.0, 10.0);
        s.spacing.button_padding = vec2(14.0, 7.0);
        s.spacing.interact_size.y = 32.0;
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(30.0));
        s.text_styles.insert(TextStyle::Body, FontId::proportional(15.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(15.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.5));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.5));
    });
}

/// A rounded panel with a small heading.
fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(CARD)
        .corner_radius(12)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title.to_uppercase()).small().strong().color(MUTED));
            ui.add_space(2.0);
            add(ui);
        });
}

/// A file the launcher uses: its name, where it is, and a button to change it.
fn file_row(ui: &mut egui::Ui, name: &str, value: &str, empty: &str) -> bool {
    let mut change = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(name).strong());
            let shown = if value.is_empty() {
                RichText::new(empty).color(BAD).small()
            } else {
                RichText::new(value).color(MUTED).small()
            };
            ui.add(egui::Label::new(shown).truncate());
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            change = ui.button(if value.is_empty() { "Choose…" } else { "Change…" }).clicked();
        });
    });
    change
}

#[derive(Clone, Copy)]
enum Tone {
    Plain,
    Good,
    Bad,
}

struct Task {
    lines: Receiver<String>,
    done: Receiver<Result<(), String>>,
    what: &'static str,
}

struct App {
    local: PathBuf,
    file: PathBuf,
    profile: Profile,
    runner: String,
    game: String,
    server: String,
    join: bool,
    vodka_mods: bool,
    log: Vec<(Tone, String)>,
    task: Option<Task>,
}

fn text(p: &Option<PathBuf>) -> String {
    p.as_ref().map(|p| p.display().to_string()).unwrap_or_default()
}

fn pick(title: &str, current: &str) -> Option<String> {
    let mut dialog = rfd::FileDialog::new().set_title(title).add_filter("Programs", &["exe"]);
    if let Some(dir) = Path::new(current.trim()).parent().filter(|d| d.is_dir()) {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_file().map(|p| p.display().to_string())
}

impl App {
    fn new(local: PathBuf, file: PathBuf, profile: Profile) -> Self {
        let runner = match &profile.larp {
            Some(_) => text(&profile.larp),
            None => text(&vodka::detect(&local)),
        };
        Self {
            game: text(&profile.game),
            server: profile.server.clone().unwrap_or_default(),
            join: profile.join_server != Some(false),
            vodka_mods: profile.vodka_mods == Some(true),
            runner,
            local,
            file,
            profile,
            log: Vec::new(),
            task: None,
        }
    }

    fn note(&mut self, tone: Tone, line: String) {
        self.log.push((tone, line));
    }

    fn is_vodka(&self) -> bool {
        let chosen = self.runner.trim();
        if chosen.is_empty() {
            vodka::detect(&self.local).is_some()
        } else {
            vodka::is_vodka(Path::new(chosen))
        }
    }

    /// The settings as the window shows them.
    fn chosen(&self) -> Profile {
        let file = |s: &str| Some(PathBuf::from(s.trim())).filter(|p| !p.as_os_str().is_empty());
        let server = Some(self.server.trim().to_owned()).filter(|s| !s.is_empty());
        Profile {
            larp: file(&self.runner),
            game: file(&self.game),
            server,
            join_server: Some(self.join),
            vodka_mods: Some(self.vodka_mods),
            ..self.profile.clone()
        }
    }

    fn start(&mut self, what: &'static str, opts: Opts) {
        if self.task.is_some() {
            return;
        }
        let server = self.server.trim();
        if self.join && !server.is_empty() && !valid_server(server) {
            self.note(Tone::Bad, format!("\"{server}\" is not a server address: use ip:port, like 1.2.3.4:7777."));
            return;
        }
        let p = self.chosen();
        if let Err(e) = save_profile(&p, &self.file) {
            self.note(Tone::Bad, format!("Could not save your settings: {e}"));
        }
        self.profile = p.clone();
        self.log.clear();
        let (tx, lines) = mpsc::channel();
        *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        let (done_tx, done) = mpsc::channel();
        let file = self.file.clone();
        std::thread::spawn(move || {
            let _ = done_tx.send(launch(p, &file, &opts));
        });
        self.task = Some(Task { lines, done, what });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(task) = &self.task else { return };
        let mut said = Vec::new();
        while let Ok(text) = task.lines.try_recv() {
            said.extend(text.lines().map(str::to_owned));
        }
        let finished = match task.done.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("The task stopped unexpectedly.".into())),
        };
        let what = task.what;
        for line in said {
            self.note(Tone::Plain, line);
        }
        match finished {
            None => ctx.request_repaint_after(Duration::from_millis(100)),
            Some(result) => {
                // Anything said just before the end.
                if let Some(task) = self.task.take() {
                    while let Ok(text) = task.lines.try_recv() {
                        for line in text.lines() {
                            self.note(Tone::Plain, line.to_owned());
                        }
                    }
                }
                *SINK.lock().unwrap_or_else(|e| e.into_inner()) = None;
                match result {
                    Ok(()) => self.note(Tone::Good, format!("{what}: done.")),
                    Err(e) => self.note(Tone::Bad, e),
                }
            }
        }
    }

    fn game_card(&mut self, ui: &mut egui::Ui, vodka: bool) {
        card(ui, "Game", |ui| {
            if vodka {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").color(GOOD));
                    ui.label(RichText::new("VODKA").strong());
                    ui.label(RichText::new("found").color(MUTED));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Change…").clicked()
                            && let Some(f) = pick("The runner: vodka.exe or larp.exe", &self.runner)
                        {
                            self.runner = f;
                        }
                    });
                });
                ui.add(egui::Label::new(RichText::new(&self.runner).small().color(MUTED)).truncate());
                ui.add_space(4.0);
                ui.checkbox(&mut self.vodka_mods, "Let GameRoo set VODKA's extra mods folder");
                ui.label(
                    RichText::new(
                        "Needed once. VODKA's settings are backed up first; your graphics, saves and \
                         shader cache stay as they are. Play opens VODKA's launcher: press Play there.",
                    )
                    .small()
                    .color(MUTED),
                );
            } else {
                if file_row(ui, "Runner", &self.runner, "Not chosen: vodka.exe or larp.exe")
                    && let Some(f) = pick("The runner: vodka.exe or larp.exe", &self.runner)
                {
                    self.runner = f;
                }
                ui.separator();
                if file_row(ui, "Game", &self.game, "Not chosen: game_scarlett_master.exe")
                    && let Some(f) = pick("The game: game_scarlett_master.exe", &self.game)
                {
                    self.game = f;
                }
            }
        });
    }

    fn server_card(&mut self, ui: &mut egui::Ui) {
        card(ui, "Server", |ui| {
            ui.add_sized(
                [ui.available_width(), 34.0],
                TextEdit::singleline(&mut self.server)
                    .hint_text("Address to join, like 1.2.3.4:7777 (optional)")
                    .margin(vec2(10.0, 8.0)),
            );
            ui.checkbox(&mut self.join, "Join it when the game starts");
        });
    }

    fn status_card(&mut self, ui: &mut egui::Ui) {
        card(ui, "Status", |ui| {
            if self.log.is_empty() {
                ui.label(RichText::new("Press Play to install or update GameRoo and start.").color(MUTED));
                return;
            }
            egui::ScrollArea::vertical()
                .id_salt("status")
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .min_scrolled_height(LOG_HEIGHT)
                .max_height(LOG_HEIGHT)
                .show(ui, |ui| {
                    for (tone, line) in &self.log {
                        let line = RichText::new(line).monospace();
                        ui.add(egui::Label::new(match tone {
                            Tone::Plain => line.color(MUTED),
                            Tone::Good => line.color(GOOD),
                            Tone::Bad => line.color(BAD),
                        }).wrap());
                    }
                });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll(ui.ctx());
        let busy = self.task.is_some();
        let vodka = self.is_vodka();
        let mut action: Option<(&'static str, Opts)> = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BACKGROUND).inner_margin(Margin::same(20)))
            .show(ui, |ui| {
              egui::ScrollArea::vertical().id_salt("page").auto_shrink([false, false]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("GameRoo").heading().strong().color(ACCENT));
                    ui.label(RichText::new("launcher").heading().color(MUTED));
                });
                ui.label(
                    RichText::new("SixM with the GameRoo game modes, installed beside any other SixM.")
                        .color(MUTED),
                );
                ui.add_space(8.0);
                // The last error, where it can't be missed; the log has the rest.
                if !busy && let Some((Tone::Bad, error)) = self.log.last() {
                    egui::Frame::new()
                        .fill(Color32::from_rgb(60, 24, 30))
                        .stroke(Stroke::new(1.0, BAD))
                        .corner_radius(10)
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(egui::Label::new(RichText::new(error.as_str()).color(BAD)).wrap());
                        });
                }
                ui.add_enabled_ui(!busy, |ui| {
                    self.game_card(ui, vodka);
                    self.server_card(ui);
                    ui.add_space(4.0);
                    let label = if busy { "Working…" } else { "PLAY" };
                    let play = egui::Button::new(RichText::new(label).size(20.0).strong().color(Color32::WHITE))
                        .fill(ACCENT)
                        .corner_radius(12)
                        .min_size(vec2(ui.available_width(), 52.0));
                    if ui.add(play).clicked() {
                        action = Some(("Play", Opts::default()));
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Check setup").clicked() {
                            action = Some(("Check", Opts { check: true, ..Default::default() }));
                        }
                        if ui.button("Open mods folder").clicked() {
                            action = Some(("Open mods folder", Opts { open_mods: true, ..Default::default() }));
                        }
                        if busy {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.spinner();
                            });
                        }
                    });
                });
                ui.add_space(4.0);
                self.status_card(ui);
              });
            });
        if let Some((what, opts)) = action {
            self.start(what, opts);
        }
    }
}
