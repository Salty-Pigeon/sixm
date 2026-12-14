//! The window a double-click opens, in GameRoo's look: near-black flat
//! surfaces, one yellow accent, square corners, Bahnschrift. Three tabs:
//! PLAY (a server to join, and Play), FORGE (the map library and the local
//! Forge server) and SETTINGS (the runner, the game, VODKA, Forge's files).
//! Launches run on a thread; what they say (`say!`) comes back to the
//! activity log at the bottom.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Button, Color32, FontFamily, FontId, Frame, Id, Key, Layout, Margin, Modifiers, RichText,
    Sense, Stroke, TextEdit, TextStyle, UiBuilder, vec2,
};

use super::{
    BRAND, LAUNCHER_RELEASE, Opts, Profile, SINK, env_path, game_running, installed_build, launch, load_settings,
    local_app_data, save_profile, settings_file, valid_server, vodka,
};
use crate::forge::server::{self, Event, Server, State};
use crate::forge::store::{self, Backup, Store, Summary};
use crate::hub::channel::{age, now};
use crate::hub::content::{self, Kind};
use crate::hub::live::{self, Card, Status};
use crate::hub::worker::Hub;
use crate::hub::{self as hubs, LauncherUpdate, selfupdate};

// GameRoo's tokens (resources/gameroo/ui/hub.css).
const ACCENT: Color32 = Color32::from_rgb(0xff, 0xcb, 0x1f);
const ON_ACCENT: Color32 = Color32::from_rgb(0x0b, 0x0b, 0x0c);
const BG: Color32 = Color32::from_rgb(0x0b, 0x0b, 0x0c);
const PANEL: Color32 = Color32::from_rgb(0x11, 0x12, 0x14);
const CARD: Color32 = Color32::from_rgb(0x16, 0x17, 0x1a);
const CARD_HOVER: Color32 = Color32::from_rgb(0x1d, 0x1e, 0x22);
const RAISED: Color32 = Color32::from_rgb(0x24, 0x25, 0x2a);
const LINE: Color32 = Color32::from_rgb(0x22, 0x23, 0x26);
const LINE_STRONG: Color32 = Color32::from_rgb(0x34, 0x35, 0x39);
const TEXT: Color32 = Color32::from_rgb(0xe9, 0xe8, 0xe4);
const MUTED: Color32 = Color32::from_rgb(0x8b, 0x8b, 0x91);
const FAINT: Color32 = Color32::from_rgb(0x5c, 0x5c, 0x63);
const GOOD: Color32 = Color32::from_rgb(0x3d, 0xdc, 0x84);
const WARN: Color32 = Color32::from_rgb(0xff, 0x9f, 0x1a);
const BAD: Color32 = Color32::from_rgb(0xff, 0x4d, 0x4d);
const BAD_BG: Color32 = Color32::from_rgb(0x24, 0x12, 0x13);

const GAP: f32 = 4.0;
const TOP_BAR: f32 = 52.0;
const LOG_LINES: usize = 2000;
const RECENT: usize = 8;
const READ_ONLY: &str = "Stop the Forge server to change files";
/// The display face: Bahnschrift condensed, if Windows has it.
const DISPLAY: &str = "display";

pub(crate) fn run() -> Result<(), String> {
    // What a restart into a new launcher left: gone once the old one has
    // ended (it may still be closing).
    std::thread::spawn(|| {
        let exe = launcher_exe();
        for _ in 0..20 {
            selfupdate::clean_up(&exe);
            if !selfupdate::old_file(&exe).exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
    let local = local_app_data()?;
    let file = settings_file(&local);
    let loaded = load_settings(&file);
    let readable = loaded.is_ok();
    let mut app = App::new(local, file.clone(), loaded.unwrap_or_default());
    app.settings_ok = readable;
    if !readable {
        app.fail(format!(
            "Your saved settings could not be read ({}); starting fresh. They are kept as they are until you press Play.",
            file.display()
        ));
    }
    let size = app.profile.window.filter(|[w, h]| w.is_finite() && h.is_finite()).map_or([720.0, 640.0], |[w, h]| {
        [w.clamp(560.0, 3000.0), h.clamp(480.0, 2000.0)]
    });
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(BRAND)
            .with_inner_size(size)
            .with_min_inner_size([560.0, 480.0]),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        BRAND,
        options,
        Box::new(move |cc| {
            fonts(&cc.egui_ctx);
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

/// Bahnschrift from Windows, if it is there: the body face, and (its width
/// axis at 75) the condensed display face. Otherwise egui's own fonts.
fn fonts(ctx: &egui::Context) {
    use egui::epaint::text::{FontData, FontTweak, VariationCoords};
    let mut defs = egui::FontDefinitions::default();
    let mut display = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let file = env_path("SystemRoot").or_else(|| env_path("WINDIR")).map(|w| w.join("Fonts").join("bahnschrift.ttf"));
    if let Some(bytes) = file.and_then(|f| super::read(&f, 16 * 1024 * 1024).ok()) {
        let blob: Arc<Vec<u8>> = Arc::new(bytes);
        let condensed = FontTweak {
            coords: VariationCoords::new([(b"wdth", 75.0), (b"wght", 600.0)]),
            ..Default::default()
        };
        defs.font_data.insert("bahnschrift".into(), Arc::new(FontData::from_blob(blob.clone(), 0)));
        defs.font_data
            .insert("bahnschrift-condensed".into(), Arc::new(FontData::from_blob(blob, 0).tweak(condensed)));
        if let Some(body) = defs.families.get_mut(&FontFamily::Proportional) {
            body.insert(0, "bahnschrift".into());
        }
        display.insert(0, "bahnschrift-condensed".into());
    }
    defs.families.insert(FontFamily::Name(DISPLAY.into()), display);
    ctx.set_fonts(defs);
}

fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0, LINE_STRONG);
    v.window_corner_radius = 0.into();
    v.menu_corner_radius = 0.into();
    v.window_shadow = egui::epaint::Shadow::NONE;
    v.popup_shadow = egui::epaint::Shadow::NONE;
    v.extreme_bg_color = Color32::from_rgb(0x0e, 0x0e, 0x10);
    v.faint_bg_color = CARD;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = WARN;
    v.error_fg_color = BAD;
    for (w, fill, line) in [
        (&mut v.widgets.noninteractive, PANEL, LINE),
        (&mut v.widgets.inactive, CARD, LINE_STRONG),
        (&mut v.widgets.hovered, CARD_HOVER, MUTED),
        (&mut v.widgets.active, RAISED, ACCENT),
        (&mut v.widgets.open, RAISED, LINE_STRONG),
    ] {
        w.weak_bg_fill = fill;
        w.bg_fill = fill;
        w.corner_radius = 0.into();
        w.bg_stroke = Stroke::new(1.0, line);
        w.expansion = 0.0;
    }
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    v.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, GAP * 2.0);
        s.spacing.button_padding = vec2(14.0, 7.0);
        s.spacing.interact_size.y = 32.0;
        s.text_styles.insert(TextStyle::Heading, FontId::new(26.0, FontFamily::Name(DISPLAY.into())));
        s.text_styles.insert(TextStyle::Body, FontId::proportional(15.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(15.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.5));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.5));
    });
}

/// Condensed, upper case, spaced: headings, tabs, buttons.
fn display(text: &str, size: f32) -> RichText {
    RichText::new(text.to_uppercase())
        .family(FontFamily::Name(DISPLAY.into()))
        .size(size)
        .extra_letter_spacing(size * 0.06)
}

/// The display face for a name the player wrote: kept as written.
fn display_name(text: &str, size: f32) -> RichText {
    RichText::new(text).family(FontFamily::Name(DISPLAY.into())).size(size).extra_letter_spacing(size * 0.03)
}

/// A small upper-case label over a section.
fn caps(text: &str) -> RichText {
    display(text, 13.0).color(MUTED)
}

fn primary(text: &str, size: f32) -> Button<'static> {
    Button::new(display(text, size).color(ON_ACCENT)).fill(ACCENT).stroke(Stroke::NONE).corner_radius(0)
}

fn ghost(text: &str) -> Button<'static> {
    Button::new(display(text, 14.0).color(TEXT)).fill(CARD).stroke(Stroke::new(1.0, LINE_STRONG)).corner_radius(0)
}

fn danger(text: &str) -> Button<'static> {
    Button::new(display(text, 14.0).color(BAD)).fill(CARD).stroke(Stroke::new(1.0, LINE_STRONG)).corner_radius(0)
}

/// A flat panel with a thin line.
fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::same(14)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

/// A small square status mark.
fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, color);
}

/// A flat chip: a dot and a word, as the top bar's status.
fn pill(ui: &mut egui::Ui, color: Color32, text: &str) {
    Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(10, 4)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            dot(ui, color);
            ui.label(display(text, 13.0).color(TEXT));
        });
    });
}

fn badge(ui: &mut egui::Ui, color: Color32, text: &str) {
    Frame::new().fill(color).inner_margin(Margin::symmetric(6, 1)).show(ui, |ui| {
        ui.label(display(text, 12.0).color(ON_ACCENT));
    });
}

/// A file the launcher uses: its name, where it is, and a button to change it.
fn file_row(ui: &mut egui::Ui, name: &str, value: &str, empty: &str) -> bool {
    let mut change = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(name).strong());
            let shown = if value.is_empty() {
                RichText::new(empty).color(WARN).small()
            } else {
                RichText::new(value).color(MUTED).small()
            };
            ui.add(egui::Label::new(shown).truncate());
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            change = ui.add(ghost(if value.is_empty() { "Choose…" } else { "Change…" })).clicked();
        });
    });
    change
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Plain,
    Good,
    Warn,
    Bad,
}
impl Tone {
    fn color(self) -> Color32 {
        match self {
            Tone::Plain => MUTED,
            Tone::Good => GOOD,
            Tone::Warn => WARN,
            Tone::Bad => BAD,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tab {
    Play,
    Forge,
    Settings,
}
impl Tab {
    const ALL: [Tab; 3] = [Tab::Play, Tab::Forge, Tab::Settings];
    fn name(self) -> &'static str {
        match self {
            Tab::Play => "play",
            Tab::Forge => "forge",
            Tab::Settings => "settings",
        }
    }
    fn from(s: Option<&str>) -> Self {
        Self::ALL.into_iter().find(|t| Some(t.name()) == s).unwrap_or(Tab::Play)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Recent,
    Name,
    Size,
}

struct Task {
    lines: Receiver<String>,
    done: Receiver<Result<(), String>>,
    what: &'static str,
}

/// A dialog over the window.
enum Dialog {
    New { name: String },
    Rename { id: String, name: String },
    Duplicate { id: String, name: String },
    Backups { id: String, name: String, list: Vec<Backup> },
    Purge { id: String, name: String },
    ServerLog { text: String },
}

/// A short note at the bottom, maybe with Undo.
struct Toast {
    text: String,
    undo: Option<String>,
    until: Instant,
}

/// What a click asked for, done once the frame is drawn.
enum Act {
    Tab(Tab),
    Task(&'static str, Opts),
    OpenForge { open: Option<String>, new: Option<String> },
    ServerStart,
    ServerStop,
    Select(String),
    Dialog(Dialog),
    CloseDialog,
    Create { name: String, open: bool },
    Rename { id: String, name: String },
    Duplicate { id: String, name: String },
    Delete(String),
    Undelete(String),
    Purge(String),
    Restore { id: String, ms: u64 },
    Import,
    Export(String),
    PickServerExe,
    ResetServerExe,
    PickResource,
    ResetResource,
    OpenFolder(PathBuf),
    ShowLog,
    Undo(String),
    /// Play on an official server: install or update, start, join it pinned.
    PlayServer(Card),
    CheckUpdates,
    /// The Developer section's hub and channel, taken.
    ApplyHub,
    /// Into the downloaded launcher.
    Restart,
    OpenUrl(String),
}

struct Forge {
    store: Store,
    server: Server,
    library: Vec<Summary>,
    trash: Vec<Summary>,
    loaded: Option<Instant>,
    search: String,
    sort: Sort,
    show_trash: bool,
    selected: Option<String>,
    /// Open in Forge is waiting for the server to come up.
    pending: bool,
    exe: Option<PathBuf>,
    resource: Option<PathBuf>,
}

struct App {
    local: PathBuf,
    file: PathBuf,
    profile: Profile,
    /// False: the saved settings couldn't be read, so they aren't written
    /// back on close (only by Play, as before).
    settings_ok: bool,
    runner: String,
    game: String,
    server: String,
    join: bool,
    vodka_mods: bool,
    tab: Tab,
    log: Vec<(Tone, String)>,
    log_open: bool,
    /// The message at the top: an error, or what to do next.
    banner: Option<(Tone, String)>,
    toast: Option<Toast>,
    dialog: Option<Dialog>,
    task: Option<Task>,
    build: Option<u32>,
    size: Option<[f32; 2]>,
    forge: Forge,
    /// The GameRoo hub, when this build (or the Developer section) has one.
    hub: Option<Hub>,
    /// The Developer section's fields.
    dev_hub: String,
    dev_channel: String,
    direct_connect: bool,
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

fn launcher_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

#[cfg(windows)]
fn open_folder(folder: &Path) -> Result<(), String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let windows = env_path("SystemRoot").ok_or("Windows SystemRoot is unavailable.")?;
    std::process::Command::new(windows.join("explorer.exe"))
        .arg(folder)
        .spawn()
        .map_err(|e| format!("Could not open {}: {e}", folder.display()))?;
    Ok(())
}
#[cfg(not(windows))]
fn open_folder(_: &Path) -> Result<(), String> {
    Err("Opening folders requires Windows.".into())
}

/// Opens a web page (the hub's) in the player's browser.
#[cfg(windows)]
fn open_url(url: &str) -> Result<(), String> {
    if !hubs::valid_url(url) {
        return Err(format!("Not a web address: {url}"));
    }
    let windows = env_path("SystemRoot").ok_or("Windows SystemRoot is unavailable.")?;
    std::process::Command::new(windows.join("explorer.exe"))
        .arg(url)
        .spawn()
        .map_err(|e| format!("Could not open {url}: {e}"))?;
    Ok(())
}
#[cfg(not(windows))]
fn open_url(_: &str) -> Result<(), String> {
    Err("Opening web pages requires Windows.".into())
}

impl App {
    fn new(local: PathBuf, file: PathBuf, profile: Profile) -> Self {
        let runner = match &profile.larp {
            Some(_) => text(&profile.larp),
            None => text(&vodka::detect(&local)),
        };
        let ws = server::workspace(&local);
        let mut app = Self {
            game: text(&profile.game),
            server: profile.server.clone().unwrap_or_default(),
            join: profile.join_server != Some(false),
            vodka_mods: profile.vodka_mods == Some(true),
            tab: Tab::from(profile.tab.as_deref()),
            build: installed_build(&profile, &local),
            runner,
            settings_ok: true,
            log: Vec::new(),
            log_open: false,
            banner: None,
            toast: None,
            dialog: None,
            task: None,
            size: None,
            forge: Forge {
                store: Store::new(server::data_dir(&ws)),
                server: Server::new(ws),
                library: Vec::new(),
                trash: Vec::new(),
                loaded: None,
                search: String::new(),
                sort: Sort::Recent,
                show_trash: false,
                selected: None,
                pending: false,
                exe: None,
                resource: None,
            },
            hub: None,
            dev_hub: profile.hub.clone().unwrap_or_default(),
            dev_channel: profile.channel.clone().unwrap_or_default(),
            direct_connect: profile.direct_connect == Some(true),
            local,
            file,
            profile,
        };
        app.connect();
        app.find_forge();
        app
    }

    /// Starts on the hub the settings name (none: as before the hub).
    fn connect(&mut self) {
        self.hub = hubs::url(&self.profile).map(|url| {
            let mut h = Hub::new(url, hubs::channel(&self.profile), self.local.clone(), launcher_exe());
            h.check();
            h
        });
    }

    /// Whether PLAY has the free-text server box: no hub, or direct connect.
    fn server_box(&self) -> bool {
        self.hub.is_none() || self.direct_connect
    }

    fn poll_hub(&mut self, ctx: &egui::Context) {
        let Some(h) = self.hub.as_mut() else { return };
        h.tick_live(self.tab == Tab::Play);
        let (said, ended) = h.poll();
        let busy = h.checking || h.progress.is_some();
        for (good, line) in said {
            self.note(if good { Tone::Good } else { Tone::Warn }, line);
        }
        if ended {
            // New content may be live now.
            self.find_forge();
        }
        ctx.request_repaint_after(if busy { Duration::from_millis(150) } else { Duration::from_secs(2) });
    }

    /// The official servers as cards, if the channel names any yet.
    fn cards(&self) -> Option<Vec<Card>> {
        let h = self.hub.as_ref()?;
        let a = h.accepted.as_ref()?;
        // The last answer counts; none, or an error, is Unknown.
        let live = match &h.live {
            Some(Ok(l)) => Some(l.as_slice()),
            _ => None,
        };
        Some(live::cards(&a.manifest, live))
    }

    fn note(&mut self, tone: Tone, line: String) {
        for l in line.lines() {
            self.log.push((tone, l.to_owned()));
        }
        if self.log.len() > LOG_LINES {
            self.log.drain(..self.log.len() - LOG_LINES);
        }
    }

    /// An error: in the log, and at the top.
    fn fail(&mut self, e: String) {
        self.note(Tone::Bad, e.clone());
        self.banner = Some((Tone::Bad, e));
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
            tab: Some(self.tab.name().to_owned()),
            window: self.size.or(self.profile.window),
            direct_connect: Some(self.direct_connect).filter(|&on| on),
            ..self.profile.clone()
        }
    }

    fn save(&mut self) {
        let p = self.chosen();
        if let Err(e) = save_profile(&p, &self.file) {
            self.fail(format!("Could not save your settings: {e}"));
        } else {
            self.settings_ok = true;
        }
        self.profile = p;
    }

    fn find_forge(&mut self) {
        let exe = launcher_exe();
        let store = content::root(&self.local);
        self.forge.exe = server::find_server(self.profile.forge_server.as_deref(), &exe, &store);
        self.forge.resource = server::find_resource(self.profile.forge_resource.as_deref(), &exe, &store);
    }

    /// Runs `launch` on a thread. `check_server`: the PLAY tab's server must
    /// be an address (a Forge join brings its own).
    fn start(&mut self, what: &'static str, mut opts: Opts, check_server: bool) {
        if self.task.is_some() {
            return;
        }
        // No server box: join what was asked, never a server saved before.
        let check_server = check_server && self.server_box();
        if !self.server_box() {
            opts.only_join = true;
        }
        let server = self.server.trim().to_owned();
        if check_server && self.join && !server.is_empty() && !valid_server(&server) {
            self.fail(format!("\"{server}\" is not a server address: use ip:port, like 1.2.3.4:7777."));
            return;
        }
        if check_server && what == "Play" && self.join && !server.is_empty() {
            let mut recent = self.profile.recent_servers.clone().unwrap_or_default();
            recent.retain(|s| s != &server);
            recent.insert(0, server);
            recent.truncate(RECENT);
            self.profile.recent_servers = Some(recent);
        }
        self.save();
        self.banner = None;
        self.note(Tone::Plain, format!("— {what} —"));
        let (tx, lines) = mpsc::channel();
        *SINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        let (done_tx, done) = mpsc::channel();
        let file = self.file.clone();
        let p = self.profile.clone();
        std::thread::spawn(move || {
            let _ = done_tx.send(launch(p, &file, &opts));
        });
        self.task = Some(Task { lines, done, what });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(task) = &self.task else { return };
        let mut said = Vec::new();
        while let Ok(text) = task.lines.try_recv() {
            said.push(text);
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
                        self.note(Tone::Plain, text);
                    }
                }
                *SINK.lock().unwrap_or_else(|e| e.into_inner()) = None;
                match result {
                    Ok(()) => self.note(Tone::Good, format!("{what}: done.")),
                    Err(e) => self.fail(e),
                }
                self.build = installed_build(&self.profile, &self.local);
            }
        }
    }

    // ---- Forge ----

    fn refresh(&mut self) {
        self.forge.library = self.forge.store.library();
        self.forge.trash = self.forge.store.trash();
        self.forge.loaded = Some(Instant::now());
        if let Some(id) = &self.forge.selected
            && !self.forge.library.iter().chain(&self.forge.trash).any(|m| &m.id == id)
        {
            self.forge.selected = None;
        }
    }

    fn locked(&self) -> bool {
        self.forge.server.owns_files()
    }

    /// Syncs the resource, writes `server.toml` and starts the server.
    fn start_server(&mut self) -> bool {
        if self.forge.server.owns_files() {
            return true;
        }
        self.find_forge();
        let Some(exe) = self.forge.exe.clone() else {
            self.fail(format!(
                "{} wasn't found (downloaded, or beside the launcher). Press Check for updates under SETTINGS, or choose one under SETTINGS → Developer.",
                server::EXE
            ));
            return false;
        };
        let Some(src) = self.forge.resource.clone() else {
            self.fail("The forge resource wasn't found (downloaded, or beside the launcher). Press Check for updates under SETTINGS, or choose its folder under SETTINGS → Developer.".into());
            return false;
        };
        let ws = self.forge.server.ws.clone();
        match server::sync_resource(&src, &server::resource_dir(&ws)) {
            Ok((0, 0)) => {}
            Ok((copied, removed)) => {
                self.note(Tone::Plain, format!("Forge resource updated: {copied} files copied, {removed} removed."))
            }
            Err(e) => {
                self.fail(format!("Could not copy the forge resource: {e}"));
                return false;
            }
        }
        if let Err(e) = server::ensure_config(&ws) {
            self.fail(format!("Could not write the Forge server's settings: {e}"));
            return false;
        }
        match self.forge.server.start(&exe) {
            Ok(()) => {
                self.note(Tone::Plain, format!("Starting the Forge server ({}).", exe.display()));
                true
            }
            Err(e) => {
                self.fail(e);
                false
            }
        }
    }

    fn poll_server(&mut self, ctx: &egui::Context) {
        match self.forge.server.poll() {
            Some(Event::Ready(port)) => {
                self.note(Tone::Good, format!("Forge server running on 127.0.0.1:{port}."));
                if std::mem::take(&mut self.forge.pending) {
                    self.join_forge(port);
                }
            }
            Some(Event::Failed(why)) => {
                self.forge.pending = false;
                let tail = server::tail(&self.forge.server.log_file(), 12);
                self.fail(why);
                self.note(Tone::Plain, tail);
            }
            Some(Event::Stopped) => {
                self.note(Tone::Plain, "Forge server stopped.".into());
                self.refresh();
            }
            None => {}
        }
        match self.forge.server.state() {
            State::Starting | State::Stopping => ctx.request_repaint_after(Duration::from_millis(250)),
            State::Running(_) => ctx.request_repaint_after(Duration::from_secs(1)),
            _ => {}
        }
    }

    fn open_forge(&mut self, open: Option<String>, new: Option<String>) {
        if self.task.is_some() {
            return;
        }
        self.banner = None;
        if let Err(e) = self.forge.store.write_launch(open.as_deref(), new.as_deref()) {
            self.fail(format!("Could not tell Forge what to open: {e}"));
            return;
        }
        match self.forge.server.state().clone() {
            State::Running(port) => self.join_forge(port),
            State::Starting => self.forge.pending = true,
            State::Stopping => {
                self.banner = Some((Tone::Warn, "The Forge server is stopping; try again in a moment.".into()));
            }
            State::Stopped | State::Crashed(_) => {
                if self.start_server() {
                    self.forge.pending = true;
                }
            }
        }
    }

    fn join_forge(&mut self, port: u16) {
        let addr = format!("127.0.0.1:{port}");
        match game_running() {
            Ok(true) => {
                let msg = format!("Forge is ready. In game, press F8 and join {addr}.");
                self.note(Tone::Good, msg.clone());
                self.banner = Some((Tone::Good, msg));
            }
            Ok(false) => self.start("Open in Forge", Opts { join: Some(addr), ..Default::default() }, false),
            Err(e) => self.fail(e),
        }
    }

    fn toast(&mut self, text: String, undo: Option<String>) {
        self.toast = Some(Toast { text, undo, until: Instant::now() + Duration::from_secs(8) });
    }

    /// A write to the library, refused while the server runs.
    fn write(&mut self, what: &str, f: impl FnOnce(&Store) -> Result<(), String>) -> bool {
        if self.locked() {
            self.fail(format!("{READ_ONLY}."));
            return false;
        }
        let r = f(&self.forge.store);
        self.refresh();
        match r {
            Ok(()) => true,
            Err(e) => {
                self.fail(format!("{what}: {e}"));
                false
            }
        }
    }

    fn name_of(&self, id: &str) -> String {
        self.forge
            .library
            .iter()
            .chain(&self.forge.trash)
            .find(|m| m.id == id)
            .map_or_else(|| id.to_owned(), |m| m.name.clone())
    }

    fn apply(&mut self, act: Act, ctx: &egui::Context) {
        match act {
            Act::Tab(t) => {
                self.tab = t;
                if t == Tab::Forge {
                    self.refresh();
                }
            }
            Act::Task(what, opts) => self.start(what, opts, true),
            Act::OpenForge { open, new } => self.open_forge(open, new),
            Act::ServerStart => {
                self.banner = None;
                self.start_server();
            }
            Act::ServerStop => self.forge.server.stop(),
            Act::Select(id) => self.forge.selected = Some(id),
            Act::Dialog(d) => self.dialog = Some(d),
            Act::CloseDialog => self.dialog = None,
            Act::Create { name, open } => {
                self.dialog = None;
                if open {
                    self.open_forge(None, Some(name));
                } else {
                    let mut made = None;
                    if self.write("New map", |s| s.create(&name).map(|id| made = Some(id))) {
                        self.note(Tone::Good, format!("Created \"{name}\"."));
                        self.forge.selected = made;
                    }
                }
            }
            Act::Rename { id, name } => {
                self.dialog = None;
                if self.write("Rename", |s| s.rename(&id, &name)) {
                    self.note(Tone::Good, format!("Renamed to \"{name}\"."));
                }
            }
            Act::Duplicate { id, name } => {
                self.dialog = None;
                let mut made = None;
                if self.write("Duplicate", |s| s.duplicate(&id, &name).map(|id| made = Some(id))) {
                    self.note(Tone::Good, format!("Made \"{name}\"."));
                    self.forge.selected = made;
                }
            }
            Act::Delete(id) => {
                let name = self.name_of(&id);
                if self.write("Delete", |s| s.delete(&id)) {
                    self.note(Tone::Plain, format!("Moved \"{name}\" to the trash."));
                    self.toast(format!("Deleted \"{name}\""), Some(id));
                }
            }
            Act::Undelete(id) | Act::Undo(id) => {
                let name = self.name_of(&id);
                if self.write("Restore", |s| s.undelete(&id)) {
                    self.note(Tone::Good, format!("Restored \"{name}\"."));
                    self.toast = None;
                    self.forge.selected = Some(id);
                }
            }
            Act::Purge(id) => {
                self.dialog = None;
                let name = self.name_of(&id);
                if self.write("Delete", |s| s.purge(&id)) {
                    self.note(Tone::Plain, format!("Deleted \"{name}\" for good."));
                }
            }
            Act::Restore { id, ms } => {
                self.dialog = None;
                let name = self.name_of(&id);
                if self.write("Restore backup", |s| s.restore_backup(&id, ms)) {
                    self.note(Tone::Good, format!("Restored a backup of \"{name}\"; the version it replaced is a backup now."));
                    self.toast(format!("Restored \"{name}\" from a backup"), None);
                }
            }
            Act::Import => {
                let Some(files) = rfd::FileDialog::new()
                    .set_title("Import Forge maps")
                    .add_filter("Forge map", &["json"])
                    .pick_files()
                else {
                    return;
                };
                for f in files {
                    match self.forge.store.import(&f) {
                        Ok(name) => {
                            self.note(Tone::Good, format!("Imported \"{name}\": Forge adds it to the library when it next starts."));
                            self.toast(format!("Imported \"{name}\""), None);
                        }
                        Err(e) => self.fail(format!("{}: {e}", f.display())),
                    }
                }
            }
            Act::Export(id) => {
                let name = self.name_of(&id);
                let file: String = name
                    .chars()
                    .map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' { c } else { '-' })
                    .collect();
                if let Some(dest) = rfd::FileDialog::new()
                    .set_title("Export a Forge map")
                    .add_filter("Forge map", &["json"])
                    .set_file_name(format!("{}.json", file.trim()))
                    .save_file()
                {
                    match self.forge.store.export(&id, &dest) {
                        Ok(()) => self.note(Tone::Good, format!("Exported \"{name}\" to {}.", dest.display())),
                        Err(e) => self.fail(format!("Export: {e}")),
                    }
                }
            }
            Act::PickServerExe => {
                if let Some(f) = pick("The Forge server: sixm-server.exe", &text(&self.forge.exe)) {
                    self.profile.forge_server = Some(PathBuf::from(f));
                    self.find_forge();
                    self.save();
                }
            }
            Act::ResetServerExe => {
                self.profile.forge_server = None;
                self.find_forge();
                self.save();
            }
            Act::PickResource => {
                if let Some(dir) = rfd::FileDialog::new().set_title("The forge resource's folder").pick_folder() {
                    if dir.join("resource.toml").is_file() {
                        self.profile.forge_resource = Some(dir);
                        self.find_forge();
                        self.save();
                    } else {
                        self.fail(format!("{} has no resource.toml: choose the forge resource's own folder.", dir.display()));
                    }
                }
            }
            Act::ResetResource => {
                self.profile.forge_resource = None;
                self.find_forge();
                self.save();
            }
            Act::OpenFolder(dir) => {
                if let Err(e) = open_folder(&dir) {
                    self.fail(e);
                }
            }
            Act::ShowLog => {
                self.dialog = Some(Dialog::ServerLog { text: server::tail(&self.forge.server.log_file(), 200) });
            }
            Act::PlayServer(card) => {
                if self.task.is_some() {
                    return;
                }
                self.profile.last_hub_server = Some(card.key.clone());
                self.note(Tone::Plain, format!("Joining {} ({}).", card.name, card.join));
                let opts = Opts { join: Some(card.join), pin: Some(card.fingerprint), only_join: true, ..Default::default() };
                self.start("Play", opts, false);
            }
            Act::CheckUpdates => {
                if let Some(h) = self.hub.as_mut() {
                    h.check();
                    h.refresh_live();
                }
            }
            Act::ApplyHub => {
                let hub = self.dev_hub.trim().to_owned();
                let channel = self.dev_channel.trim().to_owned();
                if !hub.is_empty() && !hubs::valid_url(&hub) {
                    self.fail(format!("\"{hub}\" is not a hub address: use https://… (or http://127.0.0.1:… for a test hub)."));
                    return;
                }
                if !channel.is_empty() && !crate::hub::format::valid_channel(&channel) {
                    self.fail(format!("\"{channel}\" is not a channel name: lower-case letters, digits and -, up to 32."));
                    return;
                }
                self.profile.hub = Some(hub).filter(|s| !s.is_empty());
                self.profile.channel = Some(channel).filter(|s| !s.is_empty());
                self.save();
                self.connect();
                let said = match &self.hub {
                    Some(h) => format!("Using the hub {} (channel {}).", h.url, h.channel),
                    None => "No hub: SixM updates come from GitHub releases.".into(),
                };
                self.note(Tone::Good, said);
            }
            Act::Restart => self.restart(ctx),
            Act::OpenUrl(url) => {
                if let Err(e) = open_url(&url) {
                    self.fail(e);
                }
            }
        }
    }

    /// Into the downloaded launcher: Forge's server saves and stops first.
    fn restart(&mut self, ctx: &egui::Context) {
        if self.task.is_some() {
            self.banner = Some((Tone::Warn, "Wait for the launcher to finish, then restart.".into()));
            return;
        }
        self.forge.server.stop_blocking(Duration::from_secs(3));
        if self.settings_ok {
            self.save();
        }
        match selfupdate::restart(&launcher_exe()) {
            Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => self.fail(e),
        }
    }

    // ---- drawing ----

    fn top_bar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.label(display("Game", 24.0).color(TEXT));
            Frame::new().fill(ACCENT).inner_margin(Margin::symmetric(5, 0)).show(ui, |ui| {
                ui.label(display("Roo", 24.0).color(ON_ACCENT));
            });
            ui.add_space(28.0);
            for (i, t) in Tab::ALL.into_iter().enumerate() {
                let active = self.tab == t;
                let resp = ui
                    .add(Button::new(display(t.name(), 16.0).color(if active { TEXT } else { MUTED })).frame(false).min_size(vec2(0.0, TOP_BAR)))
                    .on_hover_text(format!("Ctrl+{}", i + 1));
                if active {
                    let r = resp.rect;
                    ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(r.left() + 8.0, r.bottom() - 3.0), egui::pos2(r.right() - 8.0, r.bottom())), 0.0, ACCENT);
                } else if resp.hovered() {
                    let r = resp.rect;
                    ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(r.left() + 8.0, r.bottom() - 2.0), egui::pos2(r.right() - 8.0, r.bottom())), 0.0, LINE_STRONG);
                }
                if resp.clicked() {
                    acts.push(Act::Tab(t));
                }
                ui.add_space(6.0);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = GAP * 2.0;
                match self.build {
                    Some(b) => pill(ui, GOOD, &format!("SixM build {b}")),
                    None => pill(ui, FAINT, "SixM not installed yet"),
                }
                if let Some(h) = &self.hub {
                    match h.reachable() {
                        Some(false) => pill(ui, WARN, "Hub offline"),
                        None if h.checking => pill(ui, FAINT, "Hub: checking…"),
                        _ => {}
                    }
                }
                let (color, said) = match self.forge.server.state() {
                    State::Stopped => (FAINT, String::new()),
                    State::Starting => (WARN, "Forge server: starting…".into()),
                    State::Running(p) => (GOOD, format!("Forge server: running :{p}")),
                    State::Stopping => (WARN, "Forge server: stopping…".into()),
                    State::Crashed(_) => (BAD, "Forge server: crashed".into()),
                };
                if !said.is_empty() {
                    pill(ui, color, &said);
                }
            });
        });
    }

    /// The launcher's own update: ready to restart into, or blocked.
    fn update_banner(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        let Some(h) = &self.hub else { return };
        let (text, ready) = match &h.launcher {
            LauncherUpdate::Current => return,
            LauncherUpdate::Ready(_) => ("Update ready · Restart".to_owned(), true),
            LauncherUpdate::ReadOnly(r) => (
                format!("Launcher release {r} is out, but this folder can't be written to, so it can't update itself. Get the new ZIP from the download page."),
                false,
            ),
        };
        let url = h.url.clone();
        Frame::new().fill(CARD).stroke(Stroke::new(1.0, ACCENT)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                dot(ui, ACCENT);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ready {
                        let b = ui
                            .add_enabled(!busy, primary("Restart", 15.0))
                            .on_hover_text("Saves, stops the Forge server, and starts the new launcher")
                            .on_disabled_hover_text("Wait for the launcher to finish");
                        if b.clicked() {
                            acts.push(Act::Restart);
                        }
                    } else if ui.add(ghost("Download page")).clicked() {
                        acts.push(Act::OpenUrl(format!("{url}/")));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(text).color(TEXT)).wrap());
                    });
                });
            });
        });
        ui.add_space(GAP);
    }

    fn banner(&mut self, ui: &mut egui::Ui) {
        let Some((tone, msg)) = self.banner.clone() else { return };
        let (fill, line) = match tone {
            Tone::Bad => (BAD_BG, BAD),
            Tone::Warn => (CARD, WARN),
            _ => (CARD, GOOD),
        };
        Frame::new().fill(fill).stroke(Stroke::new(1.0, line)).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                dot(ui, line);
                let first = msg.lines().next().unwrap_or_default();
                let more = msg.lines().count() > 1 || tone == Tone::Bad;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(Button::new(display("Dismiss", 13.0).color(MUTED)).frame(false)).clicked() {
                        self.banner = None;
                    }
                    if more && ui.link("Show details").clicked() {
                        self.log_open = true;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(first).color(TEXT)).wrap());
                    });
                });
            });
        });
        ui.add_space(GAP);
    }

    /// With a hub: the official servers, as cards.
    fn browser(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        let Some(h) = &self.hub else { return };
        let (checking, reachable) = (h.checking, h.reachable());
        let stale = h.accepted.as_ref().and_then(|a| a.stale.as_ref().map(|_| a.checked));
        let error = h.error.clone();
        let live_failed = matches!(h.live, Some(Err(_)));
        ui.horizontal(|ui| {
            ui.label(display("Play GameRoo", 30.0).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if checking {
                    ui.spinner();
                } else if ui.add(ghost("Refresh")).on_hover_text("Checks the server list and updates").clicked() {
                    acts.push(Act::CheckUpdates);
                }
            });
        });
        ui.label(RichText::new("The official GameRoo servers. Play installs or updates SixM, starts the game and joins.").color(MUTED));
        if let Some(when) = stale.filter(|_| reachable == Some(false) || error.is_some()) {
            let saved = if when > 0 { format!("the list saved {}", age(now(), when)) } else { "the saved list".into() };
            ui.horizontal(|ui| {
                dot(ui, WARN);
                ui.label(RichText::new(format!("Can't reach the GameRoo hub: showing {saved}. Who is online is unknown.")).color(WARN).small());
            });
        } else if live_failed {
            ui.horizontal(|ui| {
                dot(ui, WARN);
                ui.label(RichText::new("The live server list didn't answer: who is online is unknown.").color(WARN).small());
            });
        }
        if !self.is_vodka() && self.runner.trim().is_empty() {
            ui.horizontal(|ui| {
                dot(ui, WARN);
                ui.label(RichText::new("No runner chosen yet.").color(WARN));
                if ui.link("Choose it in Settings").clicked() {
                    acts.push(Act::Tab(Tab::Settings));
                }
            });
        }
        ui.add_space(GAP);
        match self.cards() {
            None if checking || reachable.is_none() => {
                card(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(24.0);
                        ui.spinner();
                        ui.label(display("Looking for servers", 20.0).color(MUTED));
                        ui.add_space(24.0);
                    });
                });
            }
            None => {
                card(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(16.0);
                        ui.label(display("Can't reach the GameRoo hub", 22.0).color(TEXT));
                        ui.label(RichText::new("Check your connection and try again. You can still start the game.").color(MUTED));
                        if let Some(e) = &error {
                            ui.add(egui::Label::new(RichText::new(e).color(FAINT).small()).wrap());
                        }
                        ui.add_space(GAP * 2.0);
                        if ui.add(primary("Try again", 16.0).min_size(vec2(180.0, 40.0))).clicked() {
                            acts.push(Act::CheckUpdates);
                        }
                        ui.add_space(16.0);
                    });
                });
            }
            Some(list) if list.is_empty() => {
                card(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(16.0);
                        ui.label(display("No servers yet", 22.0).color(TEXT));
                        ui.label(RichText::new("The official servers show here once they're announced.").color(MUTED));
                        ui.add_space(16.0);
                    });
                });
            }
            Some(list) => {
                let last = self.profile.last_hub_server.clone();
                for c in list {
                    let is_last = last.as_deref() == Some(c.key.as_str());
                    server_card(ui, &c, is_last, busy, acts);
                    ui.add_space(GAP);
                }
            }
        }
        ui.add_space(GAP);
        ui.horizontal(|ui| {
            let b = ui.add_enabled(!busy, ghost(if busy { "Working…" } else { "Start without joining" }));
            if b.on_hover_text("Installs or updates SixM and starts the game; pick a server in game with F8").clicked() {
                acts.push(Act::Task("Play", Opts::default()));
            }
        });
    }

    fn play_tab(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        if self.hub.is_some() {
            self.browser(ui, acts, busy);
            if !self.direct_connect {
                return;
            }
            ui.add_space(GAP * 3.0);
            ui.label(caps("Direct connect (developer)"));
        }
        let vodka = self.is_vodka();
        if self.hub.is_none() {
            ui.label(display("Play GameRoo", 30.0).color(TEXT));
            ui.label(RichText::new("SixM with the GameRoo game modes, installed beside any other SixM.").color(MUTED));
            ui.add_space(GAP * 2.0);
        }
        ui.add_enabled_ui(!busy, |ui| {
            card(ui, |ui| {
                ui.label(caps("Server"));
                ui.horizontal(|ui| {
                    let recent = self.profile.recent_servers.clone().unwrap_or_default();
                    let width = ui.available_width() - if recent.is_empty() { 0.0 } else { 120.0 };
                    ui.add_sized(
                        [width, 34.0],
                        TextEdit::singleline(&mut self.server)
                            .hint_text("Address to join, like 1.2.3.4:7777 (optional)")
                            .margin(vec2(10.0, 8.0)),
                    );
                    if !recent.is_empty() {
                        egui::ComboBox::from_id_salt("recent").selected_text(display("Recent", 13.0)).width(110.0).show_ui(ui, |ui| {
                            for s in recent {
                                if ui.selectable_label(self.server.trim() == s, s.as_str()).clicked() {
                                    self.server = s;
                                    self.join = true;
                                }
                            }
                        });
                    }
                });
                ui.checkbox(&mut self.join, "Join it when the game starts");
            });
            ui.add_space(GAP);
            if !vodka && self.runner.trim().is_empty() && self.hub.is_none() {
                ui.horizontal(|ui| {
                    dot(ui, WARN);
                    ui.label(RichText::new("No runner chosen yet.").color(WARN));
                    if ui.link("Choose it in Settings").clicked() {
                        acts.push(Act::Tab(Tab::Settings));
                    }
                });
            }
            let label = if busy { "Working…" } else { "Play" };
            if ui.add(primary(label, 26.0).min_size(vec2(ui.available_width(), 64.0))).on_hover_text("Enter").clicked() {
                acts.push(Act::Task("Play", Opts::default()));
            }
            let mut what = vec!["Installs or updates SixM".to_owned()];
            what.push(if vodka { "opens VODKA's launcher (press Play there)".into() } else { "starts the game".into() });
            let server = self.server.trim();
            if self.join && !server.is_empty() {
                what.push(format!("joins {server}"));
            }
            ui.label(RichText::new(format!("{}.", what.join(", "))).color(MUTED));
        });
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        let vodka = self.is_vodka();
        ui.label(display("Settings", 30.0).color(TEXT));
        ui.add_space(GAP);
        self.hub_card(ui, acts);
        ui.add_space(GAP);
        ui.add_enabled_ui(!busy, |ui| {
            card(ui, |ui| {
                ui.label(caps("Game"));
                if vodka {
                    ui.horizontal(|ui| {
                        dot(ui, GOOD);
                        ui.label(RichText::new("VODKA").strong());
                        ui.label(RichText::new("found").color(MUTED));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(ghost("Change…")).clicked()
                                && let Some(f) = pick("The runner: vodka.exe or larp.exe", &self.runner)
                            {
                                self.runner = f;
                            }
                        });
                    });
                    ui.add(egui::Label::new(RichText::new(&self.runner).small().color(MUTED)).truncate());
                    ui.add_space(GAP);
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
            ui.add_space(GAP);
            card(ui, |ui| {
                ui.label(caps("Mods"));
                ui.label(RichText::new("Extra LARP mods go beside sixm.dll in GameRoo's own mods folder.").color(MUTED));
                ui.horizontal(|ui| {
                    if ui.add(ghost("Open mods folder")).clicked() {
                        acts.push(Act::Task("Open mods folder", Opts { open_mods: true, ..Default::default() }));
                    }
                    if ui.add(ghost("Check setup")).on_hover_text("Enter").clicked() {
                        acts.push(Act::Task("Check", Opts { check: true, ..Default::default() }));
                    }
                });
            });
        });
        ui.add_space(GAP);
        card(ui, |ui| {
            ui.label(caps("Forge"));
            let found = |p: &Option<PathBuf>, chosen: bool| match p {
                Some(p) => format!("{}{}", p.display(), if chosen { "  (chosen)" } else { "" }),
                None => String::new(),
            };
            let exe = found(&self.forge.exe, self.profile.forge_server.is_some());
            let res = found(&self.forge.resource, self.profile.forge_resource.is_some());
            for (name, value, missing) in [
                ("Server", &exe, "Not found: sixm-server.exe (choose one under Developer)"),
                ("Forge resource", &res, "Not found: the forge resource (choose one under Developer)"),
            ] {
                ui.label(RichText::new(name).strong());
                let shown = if value.is_empty() {
                    RichText::new(missing).color(WARN).small()
                } else {
                    RichText::new(value.as_str()).color(MUTED).small()
                };
                ui.add(egui::Label::new(shown).truncate());
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Workspace").strong());
                    ui.add(egui::Label::new(RichText::new(self.forge.server.ws.display().to_string()).color(MUTED).small()).truncate());
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(ghost("Open folder")).clicked() {
                        acts.push(Act::OpenFolder(self.forge.server.ws.clone()));
                    }
                });
            });
        });
        ui.add_space(GAP);
        self.developer(ui, acts, busy);
    }

    /// The hub: whether it answers, the channel, what is installed, and
    /// Check for updates.
    fn hub_card(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        card(ui, |ui| {
            ui.label(caps("GameRoo hub"));
            let Some(h) = &self.hub else {
                ui.label(RichText::new("No hub in this build: SixM updates come from GitHub releases, and PLAY has a server box.").color(MUTED));
                return;
            };
            let (color, said) = match h.reachable() {
                _ if h.checking => (WARN, "Checking…"),
                Some(true) => (GOOD, "Online"),
                Some(false) => (BAD, "Can't be reached"),
                None => (FAINT, "Not checked yet"),
            };
            ui.horizontal(|ui| {
                dot(ui, color);
                ui.label(display(said, 15.0).color(TEXT));
                ui.label(RichText::new(format!("·  channel {}", h.channel)).color(MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add_enabled(!h.checking, ghost("Check for updates")).clicked() {
                        acts.push(Act::CheckUpdates);
                    }
                });
            });
            let t = now();
            match &h.accepted {
                Some(a) => {
                    let m = &a.manifest;
                    let mut line = format!("Update {} · published {}", m.seq, age(t, m.published));
                    if a.stale.is_some() && a.checked > 0 {
                        line.push_str(&format!(" · saved {}", age(t, a.checked)));
                    }
                    ui.label(RichText::new(line).color(MUTED).small());
                    if !m.notes.trim().is_empty() {
                        ui.add(egui::Label::new(RichText::new(m.notes.trim()).color(TEXT)).wrap());
                    }
                }
                None => {
                    let why = h.error.clone().unwrap_or_else(|| "Not checked yet.".into());
                    ui.add(egui::Label::new(RichText::new(why).color(MUTED).small()).wrap());
                }
            }
            if let Some(e) = h.error.as_ref().filter(|_| h.accepted.is_some()) {
                ui.add(egui::Label::new(RichText::new(e).color(FAINT).small()).wrap());
            }
            ui.separator();
            let offered = h.accepted.as_ref().map(|a| &a.manifest);
            let root = h.content_root();
            let launcher = match &h.launcher {
                LauncherUpdate::Ready(r) => format!("release {LAUNCHER_RELEASE} (release {r} ready: restart)"),
                LauncherUpdate::ReadOnly(r) => format!("release {LAUNCHER_RELEASE} (release {r} out)"),
                LauncherUpdate::Current => format!("release {LAUNCHER_RELEASE}"),
            };
            let client = match (self.build, offered.and_then(|m| m.client.as_ref())) {
                (Some(b), Some(c)) if b != c.release => format!("build {b} (build {} on Play)", c.release),
                (Some(b), _) => format!("build {b}"),
                (None, _) => "not installed yet".into(),
            };
            let seed = content::seed(&launcher_exe());
            let installed = |kind: Kind, shipped: &str| match content::current(&root, kind) {
                Some((c, _)) => c.version,
                None if seed.as_ref().is_some_and(|s| s.join(shipped).exists()) => "the one shipped with the launcher".into(),
                None => "not installed".into(),
            };
            let rows = [
                ("Launcher", launcher),
                ("SixM", client),
                ("Forge resource", installed(Kind::Forge, "forge/resource.toml")),
                ("Forge server", installed(Kind::Server, "server/sixm-server.exe")),
            ];
            egui::Grid::new("installed").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
                for (name, value) in rows {
                    ui.label(RichText::new(name).strong());
                    ui.label(RichText::new(value).color(MUTED));
                    ui.end_row();
                }
            });
        });
    }

    /// Closed by default: another hub or channel, direct connect, and the
    /// Forge files to use over the downloaded ones.
    fn developer(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        let locked = self.locked();
        egui::CollapsingHeader::new(display("Developer", 14.0).color(MUTED)).id_salt("developer").default_open(false).show(ui, |ui| {
            card(ui, |ui| {
                ui.label(caps("Hub"));
                let built = hubs::BAKED.map_or("none built in", |_| "the built-in hub");
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [(ui.available_width() - 200.0).max(160.0), 30.0],
                            TextEdit::singleline(&mut self.dev_hub).hint_text(format!("Hub address ({built})")).margin(vec2(8.0, 6.0)),
                        );
                        ui.add_sized([100.0, 30.0], TextEdit::singleline(&mut self.dev_channel).hint_text("stable").margin(vec2(8.0, 6.0)));
                        if ui.add(ghost("Apply")).clicked() {
                            acts.push(Act::ApplyHub);
                        }
                    });
                });
                ui.label(RichText::new("Empty: the built-in hub and the stable channel.").color(FAINT).small());
                ui.separator();
                ui.checkbox(&mut self.direct_connect, "Direct connect: a server box on PLAY, to join any address");
            });
            ui.add_space(GAP);
            card(ui, |ui| {
                ui.label(caps("Forge files"));
                ui.label(RichText::new("Use these over the ones downloaded from the hub.").color(MUTED).small());
                let found = |p: &Option<PathBuf>, chosen: bool| match p {
                    Some(p) => format!("{}{}", p.display(), if chosen { "  (chosen)" } else { "" }),
                    None => String::new(),
                };
                let exe = found(&self.forge.exe, self.profile.forge_server.is_some());
                ui.add_enabled_ui(!locked, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Server").strong());
                            let shown = if exe.is_empty() {
                                RichText::new("Not found: sixm-server.exe beside the launcher").color(WARN).small()
                            } else {
                                RichText::new(&exe).color(MUTED).small()
                            };
                            ui.add(egui::Label::new(shown).truncate());
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.profile.forge_server.is_some() && ui.add(ghost("Use found")).clicked() {
                                acts.push(Act::ResetServerExe);
                            }
                            if ui.add(ghost(if exe.is_empty() { "Choose…" } else { "Change…" })).clicked() {
                                acts.push(Act::PickServerExe);
                            }
                        });
                    });
                    ui.separator();
                    let res = found(&self.forge.resource, self.profile.forge_resource.is_some());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Forge resource").strong());
                            let shown = if res.is_empty() {
                                RichText::new("Not found: the forge folder beside the launcher").color(WARN).small()
                            } else {
                                RichText::new(&res).color(MUTED).small()
                            };
                            ui.add(egui::Label::new(shown).truncate());
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if self.profile.forge_resource.is_some() && ui.add(ghost("Use found")).clicked() {
                                acts.push(Act::ResetResource);
                            }
                            if ui.add(ghost(if res.is_empty() { "Choose…" } else { "Change…" })).clicked() {
                                acts.push(Act::PickResource);
                            }
                        });
                    });
                })
                .response
                .on_disabled_hover_text(READ_ONLY);
            });
        });
    }

    fn server_strip(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        card(ui, |ui| {
            let state = self.forge.server.state().clone();
            ui.horizontal(|ui| {
                let (color, said) = match &state {
                    State::Stopped => (FAINT, "Forge server stopped".to_owned()),
                    State::Starting => (WARN, "Forge server starting…".to_owned()),
                    State::Running(p) => (GOOD, format!("Forge server running on 127.0.0.1:{p}")),
                    State::Stopping => (WARN, "Forge server stopping (saving)…".to_owned()),
                    State::Crashed(_) => (BAD, "Forge server crashed".to_owned()),
                };
                dot(ui, color);
                ui.label(display(&said, 15.0).color(TEXT));
                if matches!(state, State::Starting | State::Stopping) {
                    ui.spinner();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match state {
                        State::Stopped => {
                            if ui.add(ghost("Start")).clicked() {
                                acts.push(Act::ServerStart);
                            }
                        }
                        State::Crashed(_) => {
                            if ui.add(ghost("Restart")).clicked() {
                                acts.push(Act::ServerStart);
                            }
                        }
                        State::Starting | State::Running(_) => {
                            if ui.add(ghost("Stop")).on_hover_text("Asks Forge to save, then stops the server").clicked() {
                                acts.push(Act::ServerStop);
                            }
                        }
                        State::Stopping => {}
                    }
                    if ui.add(Button::new(display("Server log", 13.0).color(MUTED)).frame(false)).clicked() {
                        acts.push(Act::ShowLog);
                    }
                });
            });
            if let State::Crashed(why) = &state {
                ui.label(RichText::new(why).color(BAD));
                let tail = server::tail(&self.forge.server.log_file(), 6);
                if !tail.is_empty() {
                    Frame::new().fill(BG).inner_margin(Margin::same(8)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(egui::Label::new(RichText::new(tail).monospace().color(MUTED)).wrap());
                    });
                }
            }
            if self.forge.exe.is_none() || self.forge.resource.is_none() {
                ui.horizontal(|ui| {
                    dot(ui, WARN);
                    let what = if self.forge.exe.is_none() { "sixm-server.exe wasn't found." } else { "The forge resource wasn't found." };
                    ui.label(RichText::new(what).color(WARN));
                    if ui.link("Choose it in Settings").clicked() {
                        acts.push(Act::Tab(Tab::Settings));
                    }
                });
            }
        });
    }

    /// The library, filtered and sorted as the toolbar says.
    fn shown(&self) -> Vec<Summary> {
        let words: Vec<String> = self.forge.search.split_whitespace().map(str::to_lowercase).collect();
        let source = if self.forge.show_trash { &self.forge.trash } else { &self.forge.library };
        let mut list: Vec<Summary> = source
            .iter()
            .filter(|m| {
                let hay = format!("{} {} {}", m.name, m.author, m.id).to_lowercase();
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .cloned()
            .collect();
        match self.forge.sort {
            Sort::Recent => list.sort_by_key(|m| std::cmp::Reverse(m.updated)),
            Sort::Name => list.sort_by_key(|a| a.name.to_lowercase()),
            Sort::Size => list.sort_by(|a, b| b.objects.cmp(&a.objects).then(b.size.cmp(&a.size))),
        }
        list
    }

    fn forge_tab(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) -> bool {
        let locked = self.locked();
        if self.forge.loaded.is_none_or(|t| t.elapsed() > Duration::from_secs(4)) {
            self.refresh();
        }
        ui.ctx().request_repaint_after(Duration::from_secs(4));
        let mut search_left = false;
        ui.horizontal(|ui| {
            ui.label(display("Map library", 30.0).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add_enabled(!busy, primary("New map", 16.0).min_size(vec2(120.0, 34.0))).clicked() {
                    acts.push(Act::Dialog(Dialog::New { name: String::new() }));
                }
                if ui.add(ghost("Import…")).on_hover_text("Adds .json maps; Forge takes them in when it next starts").clicked() {
                    acts.push(Act::Import);
                }
            });
        });
        self.server_strip(ui, acts);
        if locked {
            ui.horizontal(|ui| {
                dot(ui, WARN);
                ui.label(RichText::new("Forge owns the map files while its server runs: changes here wait until it stops.").color(WARN).small());
            });
        }
        ui.add_space(GAP);
        // The toolbar.
        ui.horizontal(|ui| {
            let resp = ui.add(
                TextEdit::singleline(&mut self.forge.search)
                    .hint_text("Search maps")
                    .desired_width((ui.available_width() - 300.0).max(140.0))
                    .margin(vec2(10.0, 7.0)),
            );
            search_left = resp.lost_focus();
            egui::ComboBox::from_id_salt("sort")
                .selected_text(match self.forge.sort {
                    Sort::Recent => "Recent",
                    Sort::Name => "Name",
                    Sort::Size => "Size",
                })
                .width(90.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.forge.sort, Sort::Recent, "Recent");
                    ui.selectable_value(&mut self.forge.sort, Sort::Name, "Name");
                    ui.selectable_value(&mut self.forge.sort, Sort::Size, "Size");
                });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let trash = format!("Trash ({})", self.forge.trash.len());
                if ui.add(Button::new(display(&trash, 14.0).color(if self.forge.show_trash { TEXT } else { MUTED })).selected(self.forge.show_trash)).clicked() {
                    self.forge.show_trash = true;
                }
                if ui.add(Button::new(display("Maps", 14.0).color(if self.forge.show_trash { MUTED } else { TEXT })).selected(!self.forge.show_trash)).clicked() {
                    self.forge.show_trash = false;
                }
            });
        });
        let inbox = self.forge.store.inbox_count();
        if inbox > 0 {
            ui.label(RichText::new(format!("{inbox} imported map(s) waiting: Forge adds them when its server next starts.")).color(MUTED).small());
        }
        let list = self.shown();
        let now = store::now_ms();
        egui::ScrollArea::vertical().id_salt("maps").auto_shrink([false, false]).show(ui, |ui| {
            if list.is_empty() {
                self.empty_state(ui, acts, busy);
                return;
            }
            for m in &list {
                self.map_row(ui, m, now, acts, busy, locked);
                ui.add_space(GAP);
            }
        });
        search_left
    }

    fn empty_state(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            if self.forge.show_trash {
                ui.label(display("The trash is empty", 22.0).color(MUTED));
            } else if !self.forge.search.trim().is_empty() {
                ui.label(display("No maps match", 22.0).color(MUTED));
                if ui.link("Clear the search").clicked() {
                    self.forge.search.clear();
                }
            } else {
                ui.label(display("No maps yet", 28.0).color(TEXT));
                ui.label(RichText::new("Build arenas, races and hangouts in the world itself: fly around, place props and markers, save.").color(MUTED));
                ui.add_space(GAP * 3.0);
                if ui.add_enabled(!busy, primary("Create your first map", 20.0).min_size(vec2(300.0, 56.0))).clicked() {
                    acts.push(Act::Dialog(Dialog::New { name: String::new() }));
                }
            }
        });
    }

    fn map_row(&self, ui: &mut egui::Ui, m: &Summary, now: u64, acts: &mut Vec<Act>, busy: bool, locked: bool) {
        let selected = self.forge.selected.as_deref() == Some(m.id.as_str());
        let trash = self.forge.show_trash;
        let resp = ui
            .push_id(&m.id, |ui| {
                ui.scope_builder(UiBuilder::new().sense(Sense::click()), |ui| {
                    let hovered = ui.response().hovered();
                    Frame::new()
                        .fill(if hovered || selected { CARD_HOVER } else { CARD })
                        .stroke(Stroke::new(1.0, if selected { ACCENT } else { LINE }))
                        .inner_margin(Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(display_name(&m.name, 20.0).color(TEXT));
                                        if m.autosave && !trash {
                                            badge(ui, WARN, "Unsaved work");
                                        }
                                    });
                                    let mut meta = vec![
                                        format!("{} objects", m.objects),
                                        format!("{} markers", m.markers),
                                        if trash { format!("deleted {}", store::ago(now, m.updated)) } else { format!("updated {}", store::ago(now, m.updated)) },
                                        format!("rev {}", m.revision),
                                    ];
                                    if m.backups > 0 {
                                        meta.push(format!("{} backups", m.backups));
                                    }
                                    if !m.author.is_empty() {
                                        meta.push(format!("by {}", m.author));
                                    }
                                    ui.label(RichText::new(meta.join("  ·  ")).color(MUTED).small());
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if trash {
                                        if ui.add_enabled(!locked, ghost("Restore")).on_disabled_hover_text(READ_ONLY).clicked() {
                                            acts.push(Act::Undelete(m.id.clone()));
                                        }
                                        if ui.add_enabled(!locked, danger("Delete forever")).on_disabled_hover_text(READ_ONLY).clicked() {
                                            acts.push(Act::Dialog(Dialog::Purge { id: m.id.clone(), name: m.name.clone() }));
                                        }
                                    } else if ui.add_enabled(!busy, primary("Open in Forge", 15.0).min_size(vec2(0.0, 32.0))).clicked() {
                                        acts.push(Act::OpenForge { open: Some(m.id.clone()), new: None });
                                    }
                                });
                            });
                            if selected && !trash {
                                ui.add_space(GAP);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = GAP;
                                    let w = |ui: &mut egui::Ui, b: Button<'static>| ui.add_enabled(!locked, b).on_disabled_hover_text(READ_ONLY).clicked();
                                    if w(ui, ghost("Duplicate")) {
                                        acts.push(Act::Dialog(Dialog::Duplicate { id: m.id.clone(), name: format!("{} copy", m.name) }));
                                    }
                                    if w(ui, ghost("Rename")) {
                                        acts.push(Act::Dialog(Dialog::Rename { id: m.id.clone(), name: m.name.clone() }));
                                    }
                                    if ui.add(ghost(&format!("Backups ({})", m.backups))).clicked() {
                                        acts.push(Act::Dialog(Dialog::Backups {
                                            id: m.id.clone(),
                                            name: m.name.clone(),
                                            list: self.forge.store.backups(&m.id),
                                        }));
                                    }
                                    if ui.add(ghost("Export…")).clicked() {
                                        acts.push(Act::Export(m.id.clone()));
                                    }
                                    if w(ui, danger("Delete")) {
                                        acts.push(Act::Delete(m.id.clone()));
                                    }
                                });
                            }
                        });
                })
                .response
            })
            .inner;
        if resp.clicked() {
            acts.push(Act::Select(m.id.clone()));
        }
        if resp.double_clicked() && !trash && !busy {
            acts.push(Act::OpenForge { open: Some(m.id.clone()), new: None });
        }
    }

    fn dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>, enter: bool) {
        let Some(d) = self.dialog.as_mut() else { return };
        let locked = self.forge.server.owns_files();
        let library = &self.forge.library;
        let modal = egui::Modal::new(Id::unique("gameroo-dialog"))
            .frame(Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE_STRONG)).inner_margin(Margin::same(20)))
            .backdrop_color(Color32::from_black_alpha(170))
            .show(ctx, |ui| {
                ui.set_width(420.0);
                let name_field = |ui: &mut egui::Ui, name: &mut String, own: Option<&str>| -> Result<String, String> {
                    let r = ui.add(TextEdit::singleline(name).desired_width(f32::INFINITY).margin(vec2(10.0, 8.0)).hint_text("Map name"));
                    if !r.has_focus() && !ui.ctx().memory(|m| m.focused().is_some()) {
                        r.request_focus();
                    }
                    let names = library.iter().filter(|m| Some(m.id.as_str()) != own).map(|m| m.name.as_str());
                    let checked = store::check_name(name, names);
                    match &checked {
                        Err(e) if !name.trim().is_empty() => {
                            ui.label(RichText::new(e).color(BAD).small());
                        }
                        _ => {
                            ui.label(RichText::new(format!("Up to {} characters.", store::NAME_LIMIT)).color(FAINT).small());
                        }
                    }
                    checked
                };
                match d {
                    Dialog::New { name } => {
                        ui.label(display("New map", 24.0).color(TEXT));
                        let ok = name_field(ui, name, None);
                        ui.horizontal(|ui| {
                            let go = ui.add_enabled(ok.is_ok(), primary("Create and open in Forge", 15.0)).clicked() || (enter && ok.is_ok());
                            if go {
                                acts.push(Act::Create { name: ok.clone().unwrap_or_default(), open: true });
                            }
                            if ui
                                .add_enabled(ok.is_ok() && !locked, ghost("Create only"))
                                .on_disabled_hover_text(if locked { READ_ONLY } else { "Give it a name first" })
                                .clicked()
                            {
                                acts.push(Act::Create { name: ok.clone().unwrap_or_default(), open: false });
                            }
                            if ui.add(Button::new(display("Cancel", 14.0).color(MUTED)).frame(false)).clicked() {
                                acts.push(Act::CloseDialog);
                            }
                        });
                    }
                    Dialog::Rename { id, name } => {
                        ui.label(display("Rename map", 24.0).color(TEXT));
                        let ok = name_field(ui, name, Some(id.as_str()));
                        if confirm(ui, "Rename", ok.is_ok(), locked, enter) {
                            acts.push(Act::Rename { id: id.clone(), name: ok.unwrap_or_default() });
                        } else if cancel(ui) {
                            acts.push(Act::CloseDialog);
                        }
                    }
                    Dialog::Duplicate { id, name } => {
                        ui.label(display("Duplicate map", 24.0).color(TEXT));
                        let ok = name_field(ui, name, None);
                        if confirm(ui, "Duplicate", ok.is_ok(), locked, enter) {
                            acts.push(Act::Duplicate { id: id.clone(), name: ok.unwrap_or_default() });
                        } else if cancel(ui) {
                            acts.push(Act::CloseDialog);
                        }
                    }
                    Dialog::Purge { id, name } => {
                        ui.label(display("Delete forever?", 24.0).color(TEXT));
                        ui.label(RichText::new(format!("\"{name}\" and its backups are deleted for good. This can't be undone.")).color(MUTED));
                        ui.horizontal(|ui| {
                            if ui.add_enabled(!locked, danger("Delete forever")).on_disabled_hover_text(READ_ONLY).clicked() {
                                acts.push(Act::Purge(id.clone()));
                            }
                            if ui.add(Button::new(display("Cancel", 14.0).color(MUTED)).frame(false)).clicked() {
                                acts.push(Act::CloseDialog);
                            }
                        });
                    }
                    Dialog::Backups { id, name, list } => {
                        ui.horizontal(|ui| {
                            ui.label(display("Backups", 24.0).color(TEXT));
                            ui.label(display_name(name, 24.0).color(MUTED));
                        });
                        ui.label(
                            RichText::new("Forge keeps the previous version before every save. Restoring keeps the current version as a backup too.")
                                .color(MUTED)
                                .small(),
                        );
                        let now = store::now_ms();
                        if list.is_empty() {
                            ui.label(RichText::new("No backups yet: one is made the first time the map is saved again.").color(MUTED));
                        }
                        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            for b in list.iter() {
                                Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.label(RichText::new(store::ago(now, b.ms)).strong());
                                            ui.label(RichText::new(format!("{} objects  ·  rev {}", b.objects, b.revision)).color(MUTED).small());
                                        });
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui.add_enabled(!locked, ghost("Restore")).on_disabled_hover_text(READ_ONLY).clicked() {
                                                acts.push(Act::Restore { id: id.clone(), ms: b.ms });
                                            }
                                        });
                                    });
                                });
                            }
                        });
                        if cancel(ui) {
                            acts.push(Act::CloseDialog);
                        }
                    }
                    Dialog::ServerLog { text } => {
                        ui.set_width(640.0);
                        ui.label(display("Forge server log", 24.0).color(TEXT));
                        egui::ScrollArea::vertical().max_height(380.0).stick_to_bottom(true).show(ui, |ui| {
                            let shown = if text.is_empty() { "(empty)" } else { text.as_str() };
                            ui.add(egui::Label::new(RichText::new(shown).monospace().color(MUTED)).wrap());
                        });
                        if cancel(ui) {
                            acts.push(Act::CloseDialog);
                        }
                    }
                }
            });
        if modal.should_close() {
            acts.push(Act::CloseDialog);
        }
    }

    fn activity(&mut self, ui: &mut egui::Ui, busy: bool) {
        if let Some((what, done, total)) = self.hub.as_ref().and_then(|h| h.progress.clone()) {
            ui.horizontal(|ui| {
                ui.set_min_height(26.0);
                ui.label(caps("Downloading"));
                ui.label(RichText::new(&what).color(TEXT).small());
                let frac = if total == 0 { 1.0 } else { done as f32 / total as f32 };
                ui.add(
                    egui::ProgressBar::new(frac)
                        .fill(ACCENT)
                        .corner_radius(0)
                        .desired_height(8.0)
                        .text(RichText::new(format!("{} / {} KiB", done / 1024, total.div_ceil(1024))).color(MUTED).small()),
                );
            });
        }
        let resp = ui
            .scope_builder(UiBuilder::new().sense(Sense::click()), |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height(30.0);
                    ui.label(caps("Activity"));
                    if busy {
                        ui.spinner();
                    }
                    if let Some((tone, last)) = self.log.last() {
                        ui.add(egui::Label::new(RichText::new(last).monospace().color(tone.color())).truncate());
                    } else {
                        ui.label(RichText::new("Nothing yet.").color(FAINT).small());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(display(if self.log_open { "Hide" } else { "Show" }, 13.0).color(MUTED));
                    });
                });
            })
            .response;
        if resp.clicked() {
            self.log_open = !self.log_open;
        }
        if self.log_open {
            Frame::new().fill(BG).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::same(8)).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("activity")
                    .stick_to_bottom(true)
                    .auto_shrink([false, true])
                    .max_height(180.0)
                    .show(ui, |ui| {
                        if self.log.is_empty() {
                            ui.label(RichText::new("What the launcher does shows here.").monospace().color(FAINT));
                        }
                        for (tone, line) in &self.log {
                            ui.add(egui::Label::new(RichText::new(line).monospace().color(tone.color())).wrap());
                        }
                    });
            });
            ui.add_space(GAP);
        }
    }

    fn toast_area(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let Some(t) = &self.toast else { return };
        if Instant::now() > t.until {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        let locked = self.forge.server.owns_files();
        egui::Area::new(Id::unique("gameroo-toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -64.0)).show(ctx, |ui| {
            Frame::new().fill(RAISED).stroke(Stroke::new(1.0, LINE_STRONG)).inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&t.text).color(TEXT));
                    if let Some(id) = &t.undo
                        && ui.add_enabled(!locked, Button::new(display("Undo", 14.0).color(ACCENT)).frame(false)).on_disabled_hover_text(READ_ONLY).clicked()
                    {
                        acts.push(Act::Undo(id.clone()));
                    }
                });
            });
        });
    }

    /// Enter and Ctrl+1/2/3.
    fn keys(&self, ctx: &egui::Context, acts: &mut Vec<Act>, busy: bool, search_left: bool) {
        let mut tab = None;
        ctx.input_mut(|i| {
            for (n, key) in [Key::Num1, Key::Num2, Key::Num3].into_iter().enumerate() {
                if i.consume_key(Modifiers::COMMAND, key) {
                    tab = Some(Tab::ALL[n]);
                }
            }
        });
        if let Some(t) = tab {
            acts.push(Act::Tab(t));
            return;
        }
        if self.dialog.is_some() || busy || search_left {
            return;
        }
        let enter = ctx.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
        if !enter {
            return;
        }
        // A field being typed in keeps its Enter, except the server's (it plays).
        let typing = ctx.memory(|m| m.focused().is_some());
        match self.tab {
            // With the server browser: the server last played, if listed.
            Tab::Play if !self.server_box() => {
                let last = self.profile.last_hub_server.clone();
                match self.cards().and_then(|l| l.into_iter().find(|c| Some(&c.key) == last.as_ref())) {
                    Some(c) => acts.push(Act::PlayServer(c)),
                    None => acts.push(Act::Task("Play", Opts::default())),
                }
            }
            Tab::Play => acts.push(Act::Task("Play", Opts::default())),
            Tab::Forge if !typing => match &self.forge.selected {
                Some(id) if !self.forge.show_trash => acts.push(Act::OpenForge { open: Some(id.clone()), new: None }),
                _ if self.forge.library.is_empty() && !self.forge.show_trash => acts.push(Act::Dialog(Dialog::New { name: String::new() })),
                _ => {}
            },
            Tab::Settings if !typing => acts.push(Act::Task("Check", Opts { check: true, ..Default::default() })),
            _ => {}
        }
    }
}

/// A small flat chip for a region or a tag.
fn chip(ui: &mut egui::Ui, text: &str) {
    Frame::new().fill(RAISED).inner_margin(Margin::symmetric(6, 1)).show(ui, |ui| {
        ui.label(RichText::new(text).color(MUTED).small());
    });
}

/// One official server: what it is, whether it is up, and Play.
fn server_card(ui: &mut egui::Ui, c: &Card, last: bool, busy: bool, acts: &mut Vec<Act>) {
    let (color, status) = match c.status {
        Status::Online => (GOOD, "Online"),
        Status::Offline => (BAD, "Offline"),
        Status::Unknown => (FAINT, "Unknown"),
    };
    ui.push_id(&c.key, |ui| {
        Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, if last { ACCENT } else { LINE }))
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(display_name(&c.name, 20.0).color(TEXT));
                            if let Some(r) = &c.region {
                                chip(ui, r);
                            }
                            if last {
                                badge(ui, ACCENT, "Last played");
                            }
                        });
                        if !c.description.is_empty() {
                            ui.add(egui::Label::new(RichText::new(&c.description).color(MUTED)).wrap());
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            dot(ui, color);
                            ui.label(display(status, 13.0).color(TEXT));
                            if let Some((n, most)) = c.players {
                                ui.label(RichText::new(format!("  {n} / {most} players")).color(MUTED).small());
                            }
                            for t in c.tags.iter().take(6) {
                                chip(ui, t);
                            }
                        });
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let play = ui
                            .add_enabled(!busy, primary("Play", 18.0).min_size(vec2(120.0, 44.0)))
                            .on_hover_text(format!("Installs or updates SixM, starts the game and joins {}", c.join))
                            .on_disabled_hover_text("Working…");
                        if play.clicked() {
                            acts.push(Act::PlayServer(c.clone()));
                        }
                    });
                });
            });
    });
}

fn confirm(ui: &mut egui::Ui, label: &str, ok: bool, locked: bool, enter: bool) -> bool {
    let mut go = false;
    ui.horizontal(|ui| {
        go = ui
            .add_enabled(ok && !locked, primary(label, 15.0))
            .on_disabled_hover_text(if locked { READ_ONLY } else { "Give it a valid name first" })
            .clicked();
    });
    go || (enter && ok && !locked)
}

fn cancel(ui: &mut egui::Ui) -> bool {
    ui.add(Button::new(display("Close", 14.0).color(MUTED)).frame(false)).clicked()
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.poll_server(&ctx);
        self.poll_hub(&ctx);
        if let Some(r) = ctx.input(|i| i.viewport().inner_rect) {
            self.size = Some([r.width(), r.height()]);
        }
        let busy = self.task.is_some();
        // Enter in a dialog confirms it; read before the dialog's field takes it.
        let enter = ctx.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
        let mut acts = Vec::new();
        let mut search_left = false;
        egui::Panel::top("top")
            .resizable(false)
            .exact_size(TOP_BAR)
            .frame(Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(18, 0)))
            .show(ui, |ui| self.top_bar(ui, &mut acts));
        egui::Panel::bottom("activity")
            .resizable(false)
            .frame(Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(18, 4)))
            .show(ui, |ui| self.activity(ui, busy));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin::symmetric(24, 18)))
            .show(ui, |ui| {
                self.update_banner(ui, &mut acts, busy);
                self.banner(ui);
                match self.tab {
                    Tab::Play => {
                        egui::ScrollArea::vertical().id_salt("play").auto_shrink([false, false]).show(ui, |ui| {
                            self.play_tab(ui, &mut acts, busy)
                        });
                    }
                    Tab::Forge => search_left = self.forge_tab(ui, &mut acts, busy),
                    Tab::Settings => {
                        egui::ScrollArea::vertical().id_salt("settings").auto_shrink([false, false]).show(ui, |ui| {
                            self.settings_tab(ui, &mut acts, busy)
                        });
                    }
                }
            });
        self.dialog(&ctx, &mut acts, enter);
        self.toast_area(&ctx, &mut acts);
        self.keys(&ctx, &mut acts, busy, search_left);
        for act in acts {
            self.apply(act, &ctx);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if self.settings_ok {
            let p = self.chosen();
            let _ = save_profile(&p, &self.file);
        }
        // Forge saves, then the server it runs on stops.
        self.forge.server.stop_blocking(Duration::from_secs(3));
    }
}
