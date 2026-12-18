//! The window a double-click opens, in GameRoo's look: near-black flat
//! surfaces, one yellow accent, square corners, Bahnschrift. Play joins a
//! server, Forge manages maps, Addons browses the marketplace and Settings
//! configures the game. Supporter appears on hubs that accept payments.
//! With a hub, the top bar's account chip opens the (optional) account panel.
//! Launches run on a thread; what they say (`say!`) comes back to the
//! activity log at the bottom.

mod addons;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Button, Color32, FontFamily, FontId, Frame, Id, Key, Layout, Margin, Modifiers, RichText,
    Sense, Stroke, TextEdit, TextStyle, UiBuilder, vec2,
};

use super::{
    BRAND, CLOSE_TO_UPDATE, LAUNCHER_RELEASE, Launched, Opts, Profile, SINK, env_path, game_running, installed_build, launch,
    load_settings, local_app_data, save_profile, settings_file, valid_server, vodka,
};
use crate::detect;
use crate::forge::server::{self, Event, Server, State};
use crate::forge::store::{self, Backup, Store, Summary};
use crate::hub::account::{self, Account, KeyLink, Op, Who};
use crate::hub::community::{self, Community};
use crate::hub::pools::{self, Pools};
use crate::hub::queue::{self, Waiter};
use crate::hub::channel::{age, now};
use crate::hub::content::{self, Kind};
use crate::hub::live::{self, Card, Ping, Status};
use crate::hub::worker::Hub;
use crate::hub::{self as hubs, LauncherUpdate, selfupdate};

// Keep the main colors in sync with apps/gameroo-hub/assets/common.css.
const ACCENT: Color32 = Color32::from_rgb(0xff, 0xcb, 0x1f);
const ON_ACCENT: Color32 = Color32::from_rgb(0x14, 0x15, 0x1a);
const BG: Color32 = Color32::from_rgb(0x0e, 0x10, 0x14);
const PANEL: Color32 = Color32::from_rgb(0x12, 0x15, 0x1b);
const CARD: Color32 = Color32::from_rgb(0x17, 0x1a, 0x21);
const CARD_HOVER: Color32 = Color32::from_rgb(0x20, 0x24, 0x2d);
const RAISED: Color32 = Color32::from_rgb(0x26, 0x2b, 0x35);
const LINE: Color32 = Color32::from_rgb(0x2b, 0x30, 0x3b);
const LINE_STRONG: Color32 = Color32::from_rgb(0x3d, 0x43, 0x52);
const TEXT: Color32 = Color32::from_rgb(0xf1, 0xf2, 0xf4);
const MUTED: Color32 = Color32::from_rgb(0xa9, 0xaf, 0xbc);
const FAINT: Color32 = Color32::from_rgb(0x8d, 0x94, 0xa3);
const GOOD: Color32 = Color32::from_rgb(0x3d, 0xdc, 0x84);
const WARN: Color32 = Color32::from_rgb(0xff, 0x9f, 0x1a);
const BAD: Color32 = Color32::from_rgb(0xff, 0x4d, 0x4d);
const BAD_BG: Color32 = Color32::from_rgb(0x1f, 0x13, 0x14);

// Spacing: an 8-px rhythm.
const S1: f32 = 8.0;
const S2: f32 = 16.0;
const S3: f32 = 24.0;
const S4: f32 = 32.0;
const S5: f32 = 48.0;
// The type scale: display faces for titles, Bahnschrift for text.
/// The Play tab's title.
const T_HERO: f32 = 46.0;
/// A tab's title.
const T_TITLE: f32 = 34.0;
/// A card's name, a state's title.
const T_HEADING: f32 = 24.0;
/// Body text.
const T_BODY: f32 = 15.0;
/// Captions and small print.
const T_SMALL: f32 = 13.0;
/// The upper-case labels over sections.
const T_LABEL: f32 = 13.0;

const TOP_BAR: f32 = 64.0;
/// The widest the content gets: a wide window gets margins, not long lines.
const MAX_WIDTH: f32 = 1080.0;
/// The least room either side of the page.
const PAGE_MARGIN: f32 = 40.0;
/// The window: its size the first time, and the smallest it may be.
const DEFAULT_SIZE: [f32; 2] = [1180.0, 760.0];
const MIN_SIZE: [f32; 2] = [960.0, 640.0];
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
    if let Some((good, text)) = crate::install::said() {
        app.note(if good { Tone::Good } else { Tone::Warn }, text.clone());
        if app.banner.is_none() {
            app.banner = Some((if good { Tone::Good } else { Tone::Warn }, text));
        }
    }
    let size = window_size(app.profile.window);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(BRAND)
            .with_inner_size(size)
            .with_min_inner_size(MIN_SIZE)
            .with_icon(window_icon(include_bytes!("../assets/gameroo.ico"), 64).unwrap_or_default()),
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

/// The window and taskbar icon: one 32-bit bitmap from the launcher's
/// icon (BGRA, bottom-up), as top-down RGBA.
fn window_icon(ico: &[u8], size: u32) -> Option<egui::IconData> {
    let u16_at = |i: usize| Some(u16::from_le_bytes(ico.get(i..i + 2)?.try_into().ok()?));
    let u32_at = |i: usize| Some(u32::from_le_bytes(ico.get(i..i + 4)?.try_into().ok()?));
    (u16_at(2)? == 1).then_some(())?;
    let side = size as usize;
    for n in 0..usize::from(u16_at(4)?) {
        let at = 6 + 16 * n;
        let width = match ico.get(at)? {
            0 => 256,
            w => u32::from(*w),
        };
        let offset = u32_at(at + 12)? as usize;
        // A PNG entry starts with its signature, not a 40-byte header.
        if width != size || u32_at(offset)? != 40 || u16_at(offset + 14)? != 32 {
            continue;
        }
        let pixels = ico.get(offset + 40..offset + 40 + side * side * 4)?;
        let mut rgba = Vec::with_capacity(pixels.len());
        for row in pixels.chunks_exact(side * 4).rev() {
            for p in row.as_chunks::<4>().0 {
                rgba.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
            }
        }
        return Some(egui::IconData { rgba, width: size, height: size });
    }
    None
}

/// The window's size at start: the one saved, unless it is smaller than the
/// window may be now (saved by an older, smaller launcher) or not a size.
fn window_size(saved: Option<[f32; 2]>) -> [f32; 2] {
    match saved {
        Some([w, h]) if w.is_finite() && h.is_finite() && w >= MIN_SIZE[0] && h >= MIN_SIZE[1] => {
            [w.min(4000.0), h.min(3000.0)]
        }
        _ => DEFAULT_SIZE,
    }
}

/// Room kept on the screen around the window: its own frame, and the taskbar.
const SCREEN_ROOM: [f32; 2] = [24.0, 104.0];

/// The size a window of `size` must shrink to so it fits a screen of
/// `screen` (points); `None` when it fits already. A saved size can be from a
/// bigger screen, and the first size is too tall for a small laptop's.
fn fit(size: [f32; 2], screen: [f32; 2]) -> Option<[f32; 2]> {
    let room = [(screen[0] - SCREEN_ROOM[0]).max(320.0), (screen[1] - SCREEN_ROOM[1]).max(240.0)];
    (size[0] > room[0] || size[1] > room[1]).then(|| [size[0].min(room[0]), size[1].min(room[1])])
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
        s.spacing.item_spacing = vec2(S1, S1);
        s.spacing.button_padding = vec2(S2, 9.0);
        s.spacing.interact_size.y = 36.0;
        s.spacing.icon_width = 18.0;
        s.spacing.icon_width_inner = 10.0;
        s.spacing.icon_spacing = 10.0;
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.floating = true;
        s.text_styles.insert(TextStyle::Heading, FontId::new(T_HEADING, FontFamily::Name(DISPLAY.into())));
        s.text_styles.insert(TextStyle::Body, FontId::proportional(T_BODY));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(T_BODY));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(T_SMALL));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(12.5));
    });
}

/// The page: at most `MAX_WIDTH` wide, in the middle of the space there is.
fn page<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let avail = ui.available_width();
    let width = (avail - 2.0 * PAGE_MARGIN).clamp(200.0, MAX_WIDTH);
    let spacing = ui.spacing().item_spacing;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(((avail - width) / 2.0).floor().max(0.0));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = spacing;
            ui.set_width(width);
            add(ui)
        })
        .inner
    })
    .inner
}

/// A tab's title, with a line under it saying what the tab is for.
fn title(ui: &mut egui::Ui, text: &str, sub: &str, right: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.label(display(text, T_TITLE).color(TEXT));
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
    if !sub.is_empty() {
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(sub).size(16.0).color(MUTED)).wrap());
    }
}

/// A line of small print with a coloured mark: a warning under a title.
fn notice(ui: &mut egui::Ui, color: Color32, text: &str, link: Option<&str>) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = S1 + 2.0;
        dot(ui, color);
        ui.add(egui::Label::new(RichText::new(text).color(color)).wrap());
        if let Some(l) = link {
            clicked = ui.link(l).clicked();
        }
    });
    clicked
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
    display(text, T_LABEL).color(MUTED)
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

/// A button that is only its words: Cancel, Close, Dismiss.
fn quiet(text: &str) -> Button<'static> {
    Button::new(display(text, 13.0).color(MUTED)).frame(false)
}

/// A flat panel with a thin line.
fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::same(S3 as i8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

/// A settings card: its label, maybe a button on the label's line, and what is in it.
fn section(ui: &mut egui::Ui, label: &str, right: impl FnOnce(&mut egui::Ui), add: impl FnOnce(&mut egui::Ui)) {
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.set_min_height(28.0);
            ui.label(caps(label));
            ui.with_layout(Layout::right_to_left(Align::Center), right);
        });
        ui.add_space(S1);
        add(ui);
    });
}

/// A line between rows of a card.
fn rule(ui: &mut egui::Ui) {
    ui.add_space(S1);
    let r = ui.available_rect_before_wrap();
    ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, LINE));
    ui.add_space(S1 + 1.0);
}

/// A small square status mark.
fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, color);
}

/// A flat chip: a dot and a word, as the top bar's status. 32 high.
fn pill(ui: &mut egui::Ui, color: Color32, text: &str) {
    Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.spacing_mut().interact_size.y = 16.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = S1;
            // A row inside a right-to-left one runs right to left too: the dot stays first to read.
            if ui.layout().prefer_right_to_left() {
                ui.label(display(text, T_LABEL).color(TEXT));
                dot(ui, color);
            } else {
                dot(ui, color);
                ui.label(display(text, T_LABEL).color(TEXT));
            }
        });
    });
}

/// A small filled tag, as tall as its words.
fn badge(ui: &mut egui::Ui, color: Color32, text: &str) {
    let words: egui::WidgetText = display(text, 12.0).color(ON_ACCENT).into();
    let galley = words.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, TextStyle::Small);
    let (rect, _) = ui.allocate_exact_size(galley.size() + vec2(16.0, 8.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, color);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ON_ACCENT);
}

/// A row of a settings card: a name, what it is (one line, cut short),
/// and its buttons on the right.
fn setting_row(ui: &mut egui::Ui, name: &str, value: &str, tone: Color32, right: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(44.0);
        let width = (ui.available_width() - 260.0).max(200.0);
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(name).color(TEXT));
            ui.add(egui::Label::new(RichText::new(value).color(tone).small()).truncate())
                .on_hover_text(value);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
}

/// A file the launcher uses: its name, where it is, and a button to change it.
fn file_row(ui: &mut egui::Ui, name: &str, value: &str, empty: &str) -> bool {
    let mut change = false;
    let (shown, tone) = if value.is_empty() { (empty, WARN) } else { (value, MUTED) };
    setting_row(ui, name, shown, tone, |ui| {
        change = ui.add(ghost(if value.is_empty() { "Choose…" } else { "Change…" })).clicked();
    });
    change
}

#[derive(Clone, Copy, PartialEq, Debug)]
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
    Addons,
    Settings,
    /// Supporting the hub: shown while the hub may take payments.
    Supporter,
}
impl Tab {
    const ALL: [Tab; 5] = [Tab::Play, Tab::Forge, Tab::Addons, Tab::Settings, Tab::Supporter];
    fn name(self) -> &'static str {
        match self {
            Tab::Play => "play",
            Tab::Forge => "forge",
            Tab::Addons => "addons",
            Tab::Settings => "settings",
            Tab::Supporter => "supporter",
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
    done: Receiver<Result<Launched, String>>,
    what: &'static str,
    /// The official server Play was pressed on, by name.
    server: Option<String>,
}

/// A dialog over the window.
enum Dialog {
    New { name: String },
    Rename { id: String, name: String },
    Duplicate { id: String, name: String },
    Backups { id: String, name: String, list: Vec<Backup> },
    Purge { id: String, name: String },
    ServerLog { text: String },
    /// The first Play with VODKA: how it goes, then the Play asked for.
    VodkaFirstPlay { server: Option<String>, then: Box<Act> },
    /// Publish a map into gamemodes' pools: the ones ticked.
    /// `checks`: per mode, what the saved map still needs (empty: ready); None if it couldn't be read.
    Publish { id: String, name: String, modes: Vec<String>, unsaved: bool, checks: Option<Vec<Vec<String>>> },
    /// Submit a map to the community list (or update or withdraw it there).
    /// `checks` as for Publish; `live`: it is in the list already.
    Submit { id: String, name: String, description: String, modes: Vec<String>, unsaved: bool, checks: Option<Vec<Vec<String>>>, live: bool },
}

/// A short note at the bottom, maybe with Undo.
struct Toast {
    text: String,
    undo: Option<String>,
    until: Instant,
}

/// The account panel's fields. Passwords are cleared once used, and when
/// the panel closes.
#[derive(Default)]
struct AccountForm {
    /// Create account, not Sign in.
    create: bool,
    login: String,
    name: String,
    email: String,
    password: String,
    confirm: String,
    /// Passwords shown as typed.
    show: bool,
    new_name: String,
    current: String,
    new_password: String,
    new_confirm: String,
    /// The Change password fields are shown (they hide behind a button).
    password_open: bool,
    /// The hub's last refusal: the field it was about, and what it said.
    error: Option<(Option<String>, String)>,
    /// What just worked.
    done: Option<String>,
    /// Focus the first field at the next frame.
    focus: bool,
    /// The display name field has been filled with the current name.
    name_filled: bool,
    /// How many supporter payments to buy at once (0: not chosen, one).
    support_quantity: u32,
    /// A payment page was opened: when, when the account was last asked
    /// after, and the bought tiers it had then.
    support_wait: Option<(Instant, Instant, u32)>,
}

impl AccountForm {
    fn clear_secrets(&mut self) {
        for s in [&mut self.password, &mut self.confirm, &mut self.current, &mut self.new_password, &mut self.new_confirm] {
            s.clear();
        }
    }

    /// The hub's error, if it was about `field`.
    fn error_for(&self, fields: &[&str]) -> Option<&str> {
        self.error.as_ref().filter(|(f, _)| f.as_deref().is_some_and(|f| fields.contains(&f))).map(|(_, m)| m.as_str())
    }
}

/// What the account panel asked for.
enum AccountDo {
    SignIn,
    Register,
    Rename,
    Password,
    SignOut,
    RetryLink,
    /// Go to the Supporter tab.
    Supporter,
    Mode(bool),
    Close,
}

/// A labelled text field: Enter in it says so. `secret`: typed as dots.
/// With `show`, the passwords' Show/Hide switch on its label's line.
fn form_field(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str, secret: bool, show: Option<&mut bool>, focus: &mut bool) -> (egui::Response, bool) {
    ui.scope(|ui| {
        // A label's line, not a button's.
        ui.spacing_mut().interact_size.y = 16.0;
        ui.spacing_mut().button_padding.y = 0.0;
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).color(MUTED).small());
            if let Some(show) = show {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let r = ui.add(Button::new(display(if *show { "Hide" } else { "Show" }, 12.0).color(MUTED)).frame(false));
                    if r.on_hover_text("Show or hide the passwords").clicked() {
                        *show = !*show;
                    }
                });
            }
        });
    });
    ui.add_space(-2.0);
    let r = ui.add(TextEdit::singleline(value).password(secret).desired_width(f32::INFINITY).margin(vec2(12.0, 10.0)).hint_text(hint));
    if std::mem::take(focus) {
        r.request_focus();
    }
    let entered = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    (r, entered)
}

/// Under a field: what is wrong with it, if anything.
fn problem(ui: &mut egui::Ui, text: Option<&str>) {
    if let Some(t) = text {
        ui.add(egui::Label::new(RichText::new(t).color(BAD).small()).wrap());
    }
}

/// A square with the name's first letter.
fn avatar(ui: &mut egui::Ui, name: &str, size: f32, fill: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, fill);
    let initial = name.chars().next().map(|c| c.to_ascii_uppercase().to_string()).unwrap_or_default();
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, initial, FontId::new(size * 0.62, FontFamily::Name(DISPLAY.into())), ON_ACCENT);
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
    /// A published map opened in Forge to edit (super admins): copied into
    /// the library first when it isn't there.
    EditPublished(String),
    Export(String),
    OpenFolder(PathBuf),
    ShowLog,
    Undo(String),
    /// Play on an official server: install or update, start, join it pinned.
    /// A full one, or one others wait for, goes by its queue first.
    PlayServer(Card),
    /// Give up the place in the queue.
    QueueLeave,
    /// Join the server a slot is held on (the game was running when it came).
    QueueJoin,
    CheckUpdates,
    /// Stop the Forge server, then start it again (with what is current now).
    ServerRestart,
    /// Download Forge and its server again, from scratch.
    Repair,
    /// The Developer section's hub and channel, taken.
    ApplyHub,
    /// Into the downloaded launcher.
    Restart,
    OpenUrl(String),
    /// Open the account panel.
    Account,
    /// The first-Play note on VODKA was read: go on with the Play.
    VodkaGo,
    /// Publish a map into these gamemodes' pools (super admins).
    Publish { id: String, modes: Vec<String> },
    /// Take a map out of every pool.
    Unpublish(String),
    /// Back from the Pools view to the map library.
    ShowLibrary,
    /// Submit (or update) a map in the community list.
    Submit { id: String, description: String, modes: Vec<String> },
    /// Take one's map off the community list.
    Withdraw(String),
    /// A vote on a community map: 1, -1, or 0 to take it back.
    Vote(String, i64),
    /// A community map opened in Forge: read from the hub and copied into
    /// the library first when it isn't there.
    OpenCommunity(String),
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
    /// The Pools view: each gamemode's published maps.
    show_pools: bool,
    /// The Community view: maps players submitted, to try and vote on.
    show_community: bool,
    selected: Option<String>,
    /// Open in Forge is waiting for the server to come up.
    pending: bool,
    exe: Option<PathBuf>,
    resource: Option<PathBuf>,
    /// The server and resource the running server was started from: when
    /// an update brings others, it is running old code until restarted.
    running: Option<(Option<PathBuf>, Option<PathBuf>)>,
    /// Start the server again once it has stopped.
    restart: bool,
    /// The restart was ours, for a Forge update: once it's up, say so.
    updated: bool,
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
    /// Play starts the game through VODKA without stopping at its launcher.
    vodka_skip: bool,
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
    addons: addons::Catalog,
    /// The player's GameRoo account (optional), when there is a hub.
    account: Option<Account>,
    /// The wait for a full server, while there is one.
    queue: Option<Waiter>,
    /// A slot is held but the game was running (or the launcher busy): the
    /// player presses Join now instead of the launcher joining by itself.
    queue_prompt: bool,
    /// The account panel is open.
    account_open: bool,
    /// A downloaded launcher was restarted into by itself (tried once).
    auto_restarted: bool,
    /// The window has been checked against the screen's size.
    fitted: bool,
    /// The runners found on this PC, for SETTINGS to list.
    found: Vec<detect::Found>,
    /// A look for them is under way.
    finding: Option<std::sync::mpsc::Receiver<Vec<detect::Found>>>,
    form: AccountForm,
    /// The maps published into the official servers' pools, when there is a hub.
    pools: Option<Pools>,
    /// The community maps, when there is a hub.
    community: Option<Community>,
    /// The Developer section's fields.
    dev_hub: String,
    dev_channel: String,
    direct_connect: bool,
}

/// What the window says when Play found the game already running.
fn running_message(l: &Launched, server: Option<&str>) -> (Tone, String) {
    match l {
        Launched::JoinedInGame(addr) => (Tone::Good, format!("The game is already running: joining {} in game.", server.unwrap_or(addr))),
        Launched::AlreadyRunning(Some(addr)) => (Tone::Plain, format!("The game is already running: press F8 in game and join {addr}.")),
        Launched::AlreadyRunning(None) => (Tone::Plain, "The game is already running. Pick a server in game with F8.".into()),
        Launched::CloseToUpdate => (Tone::Warn, CLOSE_TO_UPDATE.into()),
        Launched::Done => (Tone::Good, "Done.".into()),
    }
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

/// An address the browser may be handed: http(s), one word, no quotes.
/// Longer than a hub's address may be: a payment page's runs to hundreds
/// of characters.
fn web_page(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://")) && url.len() <= 2000 && url.chars().all(|c| c.is_ascii_graphic() && c != '"')
}

/// Opens a web page (the hub's, or one it sent) in the player's browser.
#[cfg(windows)]
fn open_url(url: &str) -> Result<(), String> {
    if !web_page(url) {
        return Err(format!("Not a web address: {url}"));
    }
    // The shell's own "open", as a double-click on a link does it. Not
    // explorer.exe: it cuts an address off at about 260 characters, and a
    // payment page's address is longer than that. And no rundll32.exe: a
    // program that starts it with an address is taken for malware (Windows
    // Defender put launcher 23 in quarantine as "Trojan:Win32/Bearfoos.A!ml").
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (verb, page) = (wide("open"), wide(url));
    // SAFETY: both strings are NUL-terminated and live across the call; the
    // other pointers may be null.
    let done = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), page.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
    // (above 32: opened; anything else is the shell's error number)
    if done as usize > 32 { Ok(()) } else { Err(format!("Could not open {url} (the shell said {})", done as usize)) }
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
            vodka_mods: profile.vodka_mods_off != Some(true),
            vodka_skip: profile.vodka_show_launcher != Some(true),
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
                show_pools: false,
                show_community: false,
                selected: None,
                pending: false,
                exe: None,
                resource: None,
                running: None,
                restart: false,
                updated: false,
            },
            hub: None,
            addons: addons::Catalog::default(),
            account: None,
            pools: None,
            community: None,
            queue: None,
            queue_prompt: false,
            account_open: false,
            auto_restarted: false,
            fitted: false,
            found: Vec::new(),
            finding: None,
            form: AccountForm::default(),
            dev_hub: profile.hub.clone().unwrap_or_default(),
            dev_channel: profile.channel.clone().unwrap_or_default(),
            direct_connect: profile.direct_connect == Some(true),
            local,
            file,
            profile,
        };
        app.connect();
        app.find_forge();
        app.find_runners();
        app
    }

    /// Starts on the hub the settings name (none: as before the hub).
    fn connect(&mut self) {
        self.addons = addons::Catalog::default();
        self.hub = hubs::url(&self.profile).map(|url| {
            let mut h = Hub::new(url, hubs::channel(&self.profile), self.local.clone(), launcher_exe());
            h.check();
            h
        });
        // The account goes with the hub: a session is only ever sent to the hub that gave it.
        let keys = super::path(self.profile.local_app_data.clone()).unwrap_or_else(|| self.local.clone());
        self.account = self.hub.as_ref().map(|h| Account::new(h.url.clone(), account::token_file(&self.local), account::identity_file(&keys)));
        if self.account.is_none() {
            self.account_open = false;
        }
        self.pools = self.hub.as_ref().map(|h| Pools::new(h.url.clone()));
        self.community = self.hub.as_ref().map(|h| Community::new(h.url.clone()));
    }

    /// The session's token, signed in.
    fn token(&self) -> Option<String> {
        self.account.as_ref().and_then(Account::token)
    }

    /// What the community list's requests said.
    fn poll_community(&mut self, ctx: &egui::Context) {
        let Some(c) = self.community.as_mut() else { return };
        let outcomes = c.poll();
        let working = c.busy.is_some();
        for o in outcomes {
            let name = self.community.as_ref().and_then(|c| c.get(&o.id)).map_or_else(|| self.name_of(&o.id), |e| e.name.clone());
            match (o.op, o.result) {
                (community::Op::Submit, Ok(_)) => {
                    self.dialog = None;
                    self.note(Tone::Good, format!("\"{name}\" is in the community list: players can open it in Forge and vote on it."));
                    self.toast(format!("Submitted \"{name}\""), None);
                }
                (community::Op::Withdraw, Ok(_)) => {
                    self.dialog = None;
                    self.note(Tone::Good, format!("\"{name}\" is off the community list."));
                }
                (community::Op::Vote(_), Ok(_)) => {}
                (community::Op::Open, Ok(map)) => {
                    let Some(map) = map else { continue };
                    match self.forge.store.import_map(&map) {
                        Ok(name) => {
                            self.note(Tone::Good, format!("Copied the community map \"{name}\" into your library. Try it in Forge, then vote on it in Community."));
                            self.open_forge(Some(o.id), None);
                        }
                        Err(e) => self.fail(e),
                    }
                }
                (op, Err(e)) => {
                    let what = match op {
                        community::Op::Submit => "Submitting",
                        community::Op::Withdraw => "Withdrawing",
                        community::Op::Vote(_) => "Voting on",
                        community::Op::Open => "Reading",
                    };
                    self.note(Tone::Bad, format!("{what} \"{name}\": {}", e.message));
                }
            }
        }
        if working {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Signed in as a map maker or above: may publish maps.
    fn publisher(&self) -> bool {
        self.account.as_ref().is_some_and(Account::publishes_maps) && self.pools.is_some()
    }

    /// What publishing said.
    fn poll_pools(&mut self, ctx: &egui::Context) {
        let Some(p) = self.pools.as_mut() else { return };
        let outcomes = p.poll();
        let working = p.busy.is_some();
        for o in outcomes {
            let name = self.name_of(&o.id);
            match o.result {
                Ok(Some(m)) => {
                    let modes: Vec<&str> = m.modes.iter().map(|m| pools::mode_name(m)).collect();
                    self.dialog = None;
                    self.note(Tone::Good, format!("Published \"{name}\" into {}. The servers pick it up within a minute.", modes.join(", ")));
                }
                Ok(None) => {
                    self.dialog = None;
                    self.note(Tone::Good, format!("\"{name}\" is out of every map pool. The servers drop it within a minute."));
                }
                Err(e) => {
                    let what = if e.status == 403 { "Only a super admin can publish maps.".to_owned() } else { e.message };
                    self.note(Tone::Bad, format!("Publishing \"{name}\": {what}"));
                }
            }
        }
        if working {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// What the account's requests said: notes in the log, errors in the panel.
    fn poll_account(&mut self, ctx: &egui::Context) {
        let Some(a) = self.account.as_mut() else { return };
        let outcomes = a.poll();
        let working = a.busy.is_some() || a.key == KeyLink::Linking;
        let name = a.name().map(str::to_owned);
        let bought = match &a.who {
            Who::SignedIn(me) => me.supporter_tiers,
            _ => 0,
        };
        // After a payment page was opened: ask after the account now and
        // then, while its panel is open, until the tiers have come.
        if let Some((since, asked, had)) = self.form.support_wait {
            if bought != had || since.elapsed() > Duration::from_secs(20 * 60) {
                self.form.support_wait = None;
                if bought > had {
                    let said = format!("Thank you! You now have {bought} supporter tier{}.", if bought == 1 { "" } else { "s" });
                    self.form.done = Some(said.clone());
                    self.note(Tone::Good, said);
                }
            } else if self.account_open || self.tab == Tab::Supporter {
                if asked.elapsed() > Duration::from_secs(6) && a.busy.is_none() {
                    a.check();
                    self.form.support_wait = Some((since, Instant::now(), had));
                }
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        for o in outcomes {
            if o.op == Op::Support {
                match o.result.and_then(|url| open_url(&url).map_err(|message| account::ApiError { status: 0, field: None, message })) {
                    Ok(()) => {
                        self.form.error = None;
                        self.form.done = Some("The payment page is open in your browser. Your new tier shows here within a minute of paying.".into());
                        self.form.support_wait = Some((Instant::now(), Instant::now(), bought));
                    }
                    Err(e) => {
                        self.form.done = None;
                        self.form.error = Some((e.field, e.message));
                    }
                }
                continue;
            }
            match o.result {
                Ok(note) => {
                    self.form.error = None;
                    match o.op {
                        Op::SignIn | Op::Register => {
                            self.form.clear_secrets();
                            self.form.new_name = name.clone().unwrap_or_default();
                        }
                        Op::Rename => self.form.new_name = name.clone().unwrap_or_default(),
                        Op::Password => {
                            self.form.clear_secrets();
                            self.form.password_open = false;
                        }
                        Op::SignOut => {
                            self.form.clear_secrets();
                            self.form.create = false;
                            self.form.password_open = false;
                        }
                        Op::Check | Op::Support => {}
                    }
                    if !note.is_empty() {
                        self.form.done = Some(note.clone());
                        self.note(Tone::Good, note);
                    }
                }
                Err(e) => {
                    if o.op == Op::Check || e.signed_out() {
                        self.note(Tone::Warn, e.message.clone());
                    }
                    self.form.done = None;
                    self.form.error = Some((e.field, e.message));
                }
            }
        }
        if working {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Whether PLAY has the free-text server box: no hub, or direct connect.
    fn server_box(&self) -> bool {
        self.hub.is_none() || self.direct_connect
    }

    /// Looks for runners on this PC, on a thread: drives and big folders can be slow.
    fn find_runners(&mut self) {
        if self.finding.is_some() {
            return;
        }
        let file = |s: &str| Some(PathBuf::from(s.trim())).filter(|p| p.is_absolute());
        let places = detect::Places::here(&self.local, file(&self.runner), file(&self.game));
        let (tx, rx) = std::sync::mpsc::channel();
        self.finding = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(detect::find(&places));
        });
    }

    fn poll_runners(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.finding else { return };
        match rx.try_recv() {
            Ok(found) => {
                self.finding = None;
                // The only one there is, with none chosen: that is the runner.
                if self.runner.trim().is_empty()
                    && let [only] = found.as_slice()
                {
                    self.runner = only.exe.display().to_string();
                    self.note(Tone::Good, format!("Runner found ({}): {}", only.from, self.runner));
                }
                self.found = found;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(150)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.finding = None,
        }
    }

    fn poll_hub(&mut self, ctx: &egui::Context) {
        let Some(h) = self.hub.as_mut() else { return };
        h.staff = self.account.as_ref().map(Account::staff_servers).unwrap_or_default();
        h.tick_live(self.tab == Tab::Play);
        h.tick_ping(self.tab == Tab::Play);
        let (said, ended) = h.poll();
        let busy = h.checking || h.progress.is_some();
        for (good, line) in said {
            self.note(if good { Tone::Good } else { Tone::Warn }, line);
        }
        if ended {
            // New content may be live now.
            self.find_forge();
            // A new Forge while its server runs the old one: restarted at
            // once (stopping autosaves the open map).
            if self.forge_outdated() && self.forge.server.state() != &State::Stopping {
                self.note(Tone::Good, "A new Forge was downloaded: restarting the Forge server with it.".into());
                self.forge.restart = true;
                self.forge.updated = true;
                self.forge.server.stop();
            }
        }
        self.auto_restart(ctx, busy);
        ctx.request_repaint_after(if busy { Duration::from_millis(150) } else { Duration::from_secs(2) });
    }

    /// A downloaded launcher is restarted into by itself, once nothing would
    /// be cut short: no task, dialog, account form or download, and the
    /// Forge server stopped (so nobody is kicked out of Forge). Otherwise
    /// it waits, and the banner's Restart button does it sooner.
    fn auto_restart(&mut self, ctx: &egui::Context, busy: bool) {
        if self.auto_restarted || busy {
            return;
        }
        let ready = matches!(self.hub.as_ref().map(|h| &h.launcher), Some(LauncherUpdate::Ready(_)));
        let forge_idle = matches!(self.forge.server.state(), State::Stopped | State::Crashed(_)) && !self.forge.restart;
        if !ready || !forge_idle || self.task.is_some() || self.dialog.is_some() || self.account_open {
            return;
        }
        self.auto_restarted = true;
        self.note(Tone::Good, "A new launcher was downloaded: restarting into it.".into());
        self.restart(ctx);
    }

    /// Starts the game (installing or updating first) and joins `card`'s server, pinned.
    fn play_card(&mut self, card: Card) {
        self.profile.last_hub_server = Some(card.key.clone());
        self.note(Tone::Plain, format!("Joining {} ({}).", card.name, card.join));
        let opts = Opts { join: Some(card.join), pin: Some(card.fingerprint), only_join: true, ..Default::default() };
        self.start("Play", opts, false);
        if let Some(t) = self.task.as_mut() {
            t.server = Some(card.name);
        }
    }

    /// Takes a place in the queue for `card`'s server (giving up any other).
    fn queue_for(&mut self, hub: String, card: Card) {
        if let Some(old) = self.queue.take() {
            old.leave();
        }
        self.queue_prompt = false;
        self.profile.last_hub_server = Some(card.key.clone());
        self.note(Tone::Plain, format!("{} is full: joining its queue. The game starts when it's your turn.", card.name));
        // The key the game joins with: the one the account's link reads.
        let keys = super::path(self.profile.local_app_data.clone()).unwrap_or_else(|| self.local.clone());
        self.queue = Some(Waiter::start(hub, account::identity_file(&keys), card));
    }

    /// The wait for a full server: asks after the place, and joins when a slot is held.
    fn poll_queue(&mut self, ctx: &egui::Context) {
        let Some(w) = self.queue.as_mut() else { return };
        w.tick();
        let event = w.poll();
        let card = w.card.clone();
        ctx.request_repaint_after(Duration::from_millis(500));
        match event {
            Some(queue::Event::Ready) => {
                attention(ctx);
                // A game that runs is asked first: it may be mid-match elsewhere.
                if self.task.is_some() || super::game_running().unwrap_or(false) {
                    self.queue_prompt = true;
                    self.note(Tone::Good, format!("Your spot on {} is ready: press Join now.", card.name));
                } else {
                    self.note(Tone::Good, format!("Your spot on {} is ready.", card.name));
                    self.play_card(card);
                }
            }
            Some(queue::Event::Ended(why)) => {
                self.queue = None;
                self.queue_prompt = false;
                if !why.is_empty() {
                    attention(ctx);
                    self.note(Tone::Warn, why);
                }
                if let Some(h) = self.hub.as_mut() {
                    h.refresh_live();
                }
            }
            // An older hub: join as before.
            Some(queue::Event::NoQueue) => {
                self.queue = None;
                self.play_card(card);
            }
            None => {}
        }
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
        Some(live::cards(&a.manifest, live, &h.pings, &h.staff))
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
            vodka_mods_off: (!self.vodka_mods).then_some(true),
            vodka_show_launcher: (!self.vodka_skip).then_some(true),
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

    /// Repair: stops the Forge server (it saves first), forgets the
    /// downloaded Forge and its server, and downloads both again. The Forge
    /// server's copy of the code is replaced on its next start; the maps
    /// (`data/`) are never touched.
    fn repair(&mut self) {
        if self.task.is_some() || self.hub.as_ref().is_none_or(|h| h.checking) {
            self.banner = Some((Tone::Warn, "Wait for the launcher to finish, then press Repair again.".into()));
            return;
        }
        self.forge.restart = false;
        self.forge.pending = false;
        if self.forge.server.owns_files() {
            self.forge.server.stop_blocking(Duration::from_secs(5));
            self.note(Tone::Plain, "Forge server stopped for the repair.".into());
            self.refresh();
        }
        let root = content::root(&self.local);
        for kind in [Kind::Forge, Kind::Server] {
            let dir = root.join(kind.name());
            if dir.exists()
                && let Err(e) = std::fs::remove_dir_all(&dir)
            {
                self.fail(format!("Could not remove {}: {e}. Close anything using it, then press Repair again.", dir.display()));
                return;
            }
        }
        self.find_forge();
        self.note(Tone::Plain, "Repair: downloading Forge and its server again…".into());
        self.banner = Some((Tone::Plain, "Repairing: downloading Forge again. Start the Forge server once it's done.".into()));
        if let Some(h) = self.hub.as_mut() {
            h.check();
            h.refresh_live();
        }
    }

    /// Which Forge the server starts with: a downloaded version, or the one
    /// shipped with the launcher.
    fn forge_source(&self) -> String {
        let Some(res) = &self.forge.resource else { return "No Forge found".into() };
        match content::current(&content::root(&self.local), Kind::Forge) {
            Some((c, dir)) if &dir == res => format!("Forge {}", c.version),
            _ => format!("Forge from {}", res.display()),
        }
    }

    /// The running Forge server was started from files an update has since replaced.
    fn forge_outdated(&self) -> bool {
        self.forge.server.owns_files()
            && self.forge.running.as_ref().is_some_and(|(exe, res)| exe != &self.forge.exe || res != &self.forge.resource)
    }

    fn find_forge(&mut self) {
        let exe = launcher_exe();
        let store = content::root(&self.local);
        self.forge.exe = server::find_server(&exe, &store);
        self.forge.resource = server::find_resource(&exe, &store);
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
        self.task = Some(Task { lines, done, what, server: None });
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
        let server = task.server.clone();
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
                    Ok(Launched::Done) => self.note(Tone::Good, format!("{what}: done.")),
                    Ok(other) => {
                        let (tone, said) = running_message(&other, server.as_deref());
                        self.note(tone, said.clone());
                        self.banner = Some((tone, said));
                    }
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
        // A launcher that came alone gets Forge from the hub at its first start.
        if (self.forge.exe.is_none() || self.forge.resource.is_none()) && self.hub.as_ref().is_some_and(|h| h.checking) {
            self.banner = Some((Tone::Plain, "Forge is still downloading: start the server once it's done.".into()));
            return false;
        }
        let Some(exe) = self.forge.exe.clone() else {
            self.fail(format!(
                "{} wasn't found (downloaded, or beside the launcher). Press Repair under SETTINGS.",
                server::EXE
            ));
            return false;
        };
        let Some(src) = self.forge.resource.clone() else {
            self.fail("The forge resource wasn't found (downloaded, or beside the launcher). Press Repair under SETTINGS.".into());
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
                self.forge.running = Some((Some(exe.clone()), Some(src)));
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
                } else if std::mem::take(&mut self.forge.updated) {
                    let msg = if game_running().unwrap_or(false) {
                        format!("Forge was updated and its server restarted. If you were in it, press F8 in game and join 127.0.0.1:{port}: your map was autosaved.")
                    } else {
                        "Forge was updated and its server restarted.".to_owned()
                    };
                    self.note(Tone::Good, msg.clone());
                    self.banner = Some((Tone::Good, msg));
                }
            }
            Some(Event::Failed(why)) => {
                self.forge.pending = false;
                self.forge.updated = false;
                let tail = server::tail(&self.forge.server.log_file(), 12);
                self.fail(why);
                self.note(Tone::Plain, tail);
            }
            Some(Event::Stopped) => {
                self.note(Tone::Plain, "Forge server stopped.".into());
                self.refresh();
                if std::mem::take(&mut self.forge.restart) {
                    self.start_server();
                }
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
        // The first Play that stops at VODKA's own launcher says how it goes
        // first: the game only starts once Start is pressed there.
        let play = matches!(act, Act::Task("Play", _) | Act::PlayServer(_));
        if play && self.task.is_none() && !self.vodka_skip && self.profile.vodka_told != Some(true) && self.is_vodka() {
            let server = match &act {
                Act::PlayServer(card) => Some(card.name.clone()),
                _ => Some(self.server.trim().to_owned()).filter(|s| self.join && !s.is_empty()),
            };
            self.dialog = Some(Dialog::VodkaFirstPlay { server, then: Box::new(act) });
            return;
        }
        match act {
            Act::Publish { id, mut modes } => {
                modes.sort_by_key(|m| pools::MODES.iter().position(|x| x.id == m).unwrap_or(usize::MAX));
                let token = self.account.as_ref().and_then(Account::token);
                match (token, self.forge.store.load(&id)) {
                    (None, _) => self.note(Tone::Bad, "Sign in to publish maps.".into()),
                    (_, Err(e)) => self.note(Tone::Bad, format!("Reading the map: {e}")),
                    (Some(token), Ok(map)) => {
                        if let Some(p) = self.pools.as_mut() {
                            p.publish(token, id, modes, map);
                        }
                    }
                }
            }
            Act::ShowLibrary => {
                self.forge.show_pools = false;
                self.forge.show_trash = false;
                self.forge.show_community = false;
            }
            Act::Submit { id, description, mut modes } => {
                modes.sort_by_key(|m| pools::MODES.iter().position(|x| x.id == m).unwrap_or(usize::MAX));
                match (self.token(), self.forge.store.load(&id)) {
                    (None, _) => self.note(Tone::Bad, "Sign in to submit maps.".into()),
                    (_, Err(e)) => self.note(Tone::Bad, format!("Reading the map: {e}")),
                    (Some(token), Ok(map)) => {
                        if let Some(c) = self.community.as_mut() {
                            c.submit(token, id, map, description.trim().to_owned(), modes);
                        }
                    }
                }
            }
            Act::Withdraw(id) => match self.token() {
                None => self.note(Tone::Bad, "Sign in to withdraw maps.".into()),
                Some(token) => {
                    if let Some(c) = self.community.as_mut() {
                        c.withdraw(token, id);
                    }
                }
            },
            Act::Vote(id, v) => match self.token() {
                None => {
                    self.note(Tone::Plain, "Sign in to vote on community maps.".into());
                    self.account_open = true;
                }
                Some(token) => {
                    if let Some(c) = self.community.as_mut() {
                        c.vote(token, id, v);
                    }
                }
            },
            Act::OpenCommunity(id) => {
                if self.forge.library.iter().any(|x| x.id == id) {
                    self.open_forge(Some(id), None);
                } else if let Some(c) = self.community.as_mut() {
                    c.open(id);
                }
            }
            Act::Unpublish(id) => match self.account.as_ref().and_then(Account::token) {
                None => self.note(Tone::Bad, "Sign in to publish maps.".into()),
                Some(token) => {
                    if let Some(p) = self.pools.as_mut() {
                        p.unpublish(token, id);
                    }
                }
            },
            Act::VodkaGo => {
                if let Some(Dialog::VodkaFirstPlay { then, .. }) = self.dialog.take() {
                    self.profile.vodka_told = Some(true);
                    self.save();
                    self.apply(*then, ctx);
                }
            }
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
            Act::ServerStop => {
                self.forge.restart = false;
                self.forge.server.stop();
            }
            Act::ServerRestart => {
                self.banner = None;
                if self.forge.server.owns_files() {
                    self.forge.restart = true;
                    self.forge.server.stop();
                } else {
                    self.start_server();
                }
            }
            Act::Repair => self.repair(),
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
            Act::EditPublished(id) => {
                if !self.forge.library.iter().any(|x| x.id == id) {
                    let Some(map) = self.pools.as_ref().and_then(|p| p.maps.get(&id)).cloned() else {
                        self.fail("That map hasn't been read from the hub yet: try again in a moment.".to_owned());
                        return;
                    };
                    match self.forge.store.import_map(&map) {
                        Ok(name) => self.note(Tone::Good, format!("Copied \"{name}\" into your library to edit. Save it in Forge, then publish it again to update it.")),
                        Err(e) => {
                            self.fail(e);
                            return;
                        }
                    }
                }
                self.open_forge(Some(id), None);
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
                // Full, or others wait: a place in its queue first.
                match self.hub.as_ref().map(|h| h.url.clone()).filter(|_| queue::needed(&card)) {
                    Some(hub) => self.queue_for(hub, card),
                    None => self.play_card(card),
                }
            }
            Act::QueueLeave => {
                self.queue_prompt = false;
                if let Some(w) = self.queue.take() {
                    self.note(Tone::Plain, format!("Left the queue for {}.", w.card.name));
                    w.leave();
                }
                if let Some(h) = self.hub.as_mut() {
                    h.refresh_live();
                }
            }
            Act::QueueJoin => {
                if self.task.is_some() {
                    return;
                }
                self.queue_prompt = false;
                if let Some(card) = self.queue.as_ref().map(|w| w.card.clone()) {
                    self.play_card(card);
                }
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
                    None => "No hub: FasterMP updates come from GitHub releases.".into(),
                };
                self.note(Tone::Good, said);
            }
            Act::Restart => self.restart(ctx),
            Act::OpenUrl(url) => {
                if let Err(e) = open_url(&url) {
                    self.fail(e);
                }
            }
            Act::Account => {
                if self.account.is_some() {
                    self.account_open = true;
                    self.form.focus = true;
                    self.form.error = None;
                    self.form.done = None;
                    self.form.name_filled = false;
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

    /// Whether `t` is in the top bar. The Supporter tab is there with a hub
    /// that has accounts, unless the hub has said it takes no payments.
    fn tab_shown(&self, t: Tab) -> bool {
        match (t, &self.account) {
            (Tab::Addons, _) => self.hub.is_some(),
            (Tab::Supporter, None) => false,
            (Tab::Supporter, Some(a)) => !matches!(&a.who, Who::SignedIn(me) if me.supporter.is_none()),
            _ => true,
        }
    }

    fn visible_tabs(&self) -> impl Iterator<Item = Tab> + '_ {
        Tab::ALL.into_iter().filter(|&tab| self.tab_shown(tab))
    }

    // ---- drawing ----

    fn top_bar(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.label(display("Game", 26.0).color(TEXT));
            Frame::new().fill(ACCENT).inner_margin(Margin::symmetric(6, 1)).show(ui, |ui| {
                ui.label(display("Roo", 26.0).color(ON_ACCENT));
            });
            ui.add_space(S4);
            for (i, t) in self.visible_tabs().enumerate() {
                let resp = tab_button(ui, t.name(), self.tab == t).on_hover_text(format!("Ctrl+{}", i + 1));
                if resp.clicked() {
                    acts.push(Act::Tab(t));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = S1;
                if self.account_chip(ui) {
                    acts.push(Act::Account);
                }
                if self.account.is_some() {
                    ui.add_space(S1);
                }
                let (color, said) = match self.forge.server.state() {
                    State::Stopped => (FAINT, String::new()),
                    State::Starting => (WARN, "Forge starting…".into()),
                    State::Running(p) => (GOOD, format!("Forge server :{p}")),
                    State::Stopping => (WARN, "Forge stopping…".into()),
                    State::Crashed(_) => (BAD, "Forge crashed".into()),
                };
                if !said.is_empty() && ui.available_width() >= 160.0 {
                    pill(ui, color, &said);
                }
                if ui.available_width() >= 140.0 {
                    if let Some(h) = &self.hub {
                        match h.reachable() {
                            Some(false) => pill(ui, WARN, "Hub offline"),
                            None if h.checking => pill(ui, FAINT, "Connecting…"),
                            _ => {}
                        }
                    }
                }
                if ui.available_width() >= 190.0 {
                    match self.build {
                        Some(b) => pill(ui, GOOD, &format!("FasterMP build {b}")),
                        None => pill(ui, FAINT, "FasterMP not installed"),
                    }
                }
            });
        });
    }

    /// The launcher's own update: ready to restart into, or blocked.
    fn update_banner(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        let Some(h) = &self.hub else { return };
        let (text, ready) = match &h.launcher {
            LauncherUpdate::Current => return,
            LauncherUpdate::Ready(r) => (format!("Launcher release {r} is ready. It restarts into it by itself once the Forge server is stopped, or restart now."), true),
            LauncherUpdate::ReadOnly(r) => (
                format!("Launcher release {r} is out, but this folder can't be written to, so it can't update itself. Get the new ZIP from the download page."),
                false,
            ),
        };
        let url = h.url.clone();
        strip(ui, ACCENT, CARD, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ready {
                        let b = ui
                            .add_enabled(!busy, primary("Restart", 14.0).min_size(vec2(112.0, 34.0)))
                            .on_hover_text("Saves, stops the Forge server, and starts the new launcher")
                            .on_disabled_hover_text("Wait for the launcher to finish");
                        if b.clicked() {
                            acts.push(Act::Restart);
                        }
                    } else if ui.add(ghost("Download page")).clicked() {
                        acts.push(Act::OpenUrl(format!("{url}/")));
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.label(display("Update", T_LABEL).color(ACCENT));
                        ui.add_space(S1);
                        ui.add(egui::Label::new(RichText::new(text).color(TEXT)).wrap());
                    });
                });
            });
        });
        ui.add_space(S2);
    }

    fn banner(&mut self, ui: &mut egui::Ui) {
        let Some((tone, msg)) = self.banner.clone() else { return };
        let (fill, line) = match tone {
            Tone::Bad => (BAD_BG, BAD),
            Tone::Warn => (CARD, WARN),
            Tone::Good => (CARD, GOOD),
            Tone::Plain => (CARD, MUTED),
        };
        strip(ui, line, fill, |ui| {
            ui.horizontal(|ui| {
                let first = msg.lines().next().unwrap_or_default();
                let more = msg.lines().count() > 1 || tone == Tone::Bad;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = S2;
                    if ui.add(quiet("Dismiss")).clicked() {
                        self.banner = None;
                    }
                    if more && ui.add(quiet("Details")).on_hover_text("Opens the activity log").clicked() {
                        self.log_open = true;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(first).color(TEXT)).wrap());
                    });
                });
            });
        });
        ui.add_space(S2);
    }

    /// With a hub: the official servers, as cards.
    fn browser(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        let Some(h) = &self.hub else { return };
        let (checking, reachable) = (h.checking, h.reachable());
        let stale = h.accepted.as_ref().and_then(|a| a.stale.as_ref().map(|_| a.checked));
        let error = h.error.clone();
        let live_failed = matches!(h.live, Some(Err(_)));
        let cards = self.cards();
        // The heading.
        ui.label(display("Official servers", T_LABEL).color(ACCENT));
        ui.horizontal(|ui| {
            ui.label(display("Play GameRoo", T_HERO).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let b = ui
                    .add_enabled(!checking, ghost(if checking { "Refreshing…" } else { "Refresh" }))
                    .on_hover_text("Checks the server list and updates");
                if b.clicked() {
                    acts.push(Act::CheckUpdates);
                }
            });
        });
        ui.add(
            egui::Label::new(
                RichText::new("Pick a server and press Play: the launcher installs or updates FasterMP, starts the game and joins.")
                    .size(16.0)
                    .color(MUTED),
            )
            .wrap(),
        );
        let offline = stale.filter(|_| reachable == Some(false) || error.is_some());
        let no_runner = !self.is_vodka() && self.runner.trim().is_empty();
        if offline.is_some() || (live_failed && cards.is_some()) || no_runner {
            ui.add_space(S2);
        }
        if let Some(when) = offline {
            let saved = if when > 0 { format!("the list saved {}", age(now(), when)) } else { "the saved list".into() };
            notice(ui, WARN, &format!("Can't reach the GameRoo hub: showing {saved}. Who is online is unknown."), None);
        } else if live_failed && cards.is_some() {
            notice(ui, WARN, "The live server list didn't answer: who is online is unknown.", None);
        }
        if no_runner && notice(ui, WARN, "No runner chosen yet.", Some("Choose it in Settings")) {
            acts.push(Act::Tab(Tab::Settings));
        }
        if let Some(w) = &self.queue {
            ui.add_space(S3);
            queue_panel(ui, w, self.queue_prompt, busy, acts);
        }
        ui.add_space(S4);
        // The servers.
        ui.horizontal(|ui| {
            ui.label(caps("Servers"));
            if let Some(list) = cards.as_ref().filter(|l| !l.is_empty()) {
                let online = list.iter().filter(|c| c.status == Status::Online).count();
                let players: usize = list.iter().filter_map(|c| c.players.map(|p| p.0)).sum();
                let said = if list.iter().all(|c| c.status == Status::Unknown) {
                    format!("{} listed", list.len())
                } else {
                    format!("{online} online  ·  {players} playing")
                };
                ui.label(RichText::new(said).color(FAINT).small());
            }
        });
        ui.add_space(S1 / 2.0);
        match cards {
            None if checking || reachable.is_none() => state_panel(ui, |ui| {
                ui.add(egui::Spinner::new().size(28.0).color(ACCENT));
                ui.add_space(S2);
                ui.label(display("Looking for servers", T_HEADING).color(TEXT));
                ui.label(RichText::new("Asking the GameRoo hub for the server list.").color(MUTED));
            }),
            None => state_panel(ui, |ui| {
                ui.label(display("Can't reach the GameRoo hub", T_HEADING).color(TEXT));
                ui.add_space(2.0);
                ui.label(RichText::new("Check your connection and try again. You can still start the game below.").color(MUTED));
                if let Some(e) = &error {
                    ui.add(egui::Label::new(RichText::new(e).color(FAINT).small()).wrap());
                }
                ui.add_space(S3);
                if ui.add(primary("Try again", 16.0).min_size(vec2(180.0, 44.0))).clicked() {
                    acts.push(Act::CheckUpdates);
                }
            }),
            Some(list) if list.is_empty() => state_panel(ui, |ui| {
                ui.label(display("No servers right now", T_HEADING).color(TEXT));
                ui.add_space(2.0);
                ui.label(RichText::new("The official servers show here once they're announced. You can still start the game below.").color(MUTED));
            }),
            Some(mut list) => {
                // The server played last goes first, and stands out.
                let last = self.profile.last_hub_server.clone();
                let featured = last.as_deref().and_then(|k| list.iter().position(|c| c.key == k));
                if let Some(i) = featured {
                    let c = list.remove(i);
                    list.insert(0, c);
                }
                let waiting = self.queue.as_ref().map(|w| w.card.key.clone());
                for (i, c) in list.iter().enumerate() {
                    server_card(ui, c, featured.is_some() && i == 0, busy, waiting.as_deref() == Some(c.key.as_str()), acts);
                    ui.add_space(if featured.is_some() && i == 0 && list.len() > 1 { S2 } else { S1 });
                }
            }
        }
        ui.add_space(S3);
        ui.add(egui::Label::new(RichText::new("Press Play on a server: the launcher installs or updates GameRoo, starts the game and joins it.").color(FAINT).small()).wrap());
    }

    fn play_tab(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        if self.hub.is_some() {
            self.browser(ui, acts, busy);
            if !self.direct_connect {
                return;
            }
            ui.add_space(S5);
            ui.label(caps("Direct connect (developer)"));
            ui.add_space(S1 / 2.0);
        }
        let vodka = self.is_vodka();
        if self.hub.is_none() {
            ui.label(display("FasterMP for GameRoo", T_LABEL).color(ACCENT));
            ui.label(display("Play GameRoo", T_HERO).color(TEXT));
            ui.add(
                egui::Label::new(RichText::new("FasterMP with the GameRoo game modes, installed beside any other FasterMP.").size(16.0).color(MUTED))
                    .wrap(),
            );
            ui.add_space(S4);
        }
        ui.add_enabled_ui(!busy, |ui| {
            card(ui, |ui| {
                ui.label(caps("Server"));
                ui.add_space(S1 / 2.0);
                ui.horizontal(|ui| {
                    let recent = self.profile.recent_servers.clone().unwrap_or_default();
                    let width = ui.available_width() - if recent.is_empty() { 0.0 } else { 140.0 };
                    ui.add_sized(
                        [width, 40.0],
                        TextEdit::singleline(&mut self.server)
                            .hint_text("Address to join, like 1.2.3.4:7777 (optional)")
                            .margin(vec2(12.0, 10.0)),
                    );
                    if !recent.is_empty() {
                        egui::ComboBox::from_id_salt("recent").selected_text(display("Recent", 13.0)).width(130.0).show_ui(ui, |ui| {
                            for s in recent {
                                if ui.selectable_label(self.server.trim() == s, s.as_str()).clicked() {
                                    self.server = s;
                                    self.join = true;
                                }
                            }
                        });
                    }
                });
                ui.add_space(S1 / 2.0);
                ui.checkbox(&mut self.join, "Join it when the game starts");
            });
            ui.add_space(S3);
            if !vodka && self.runner.trim().is_empty() && self.hub.is_none() {
                if notice(ui, WARN, "No runner chosen yet.", Some("Choose it in Settings")) {
                    acts.push(Act::Tab(Tab::Settings));
                }
                ui.add_space(S1);
            }
            let label = if busy { "Working…" } else { "Play" };
            let play = ui.vertical_centered(|ui| ui.add(primary(label, 26.0).min_size(vec2(ui.available_width(), 64.0)))).inner;
            if play.on_hover_text("Enter").clicked() {
                acts.push(Act::Task("Play", Opts::default()));
            }
            let mut what = vec!["Installs or updates FasterMP".to_owned()];
            what.push(if vodka { "opens VODKA's launcher (press Start there)".into() } else { "starts the game".into() });
            let server = self.server.trim();
            if self.join && !server.is_empty() {
                what.push(format!("joins {server}"));
            }
            ui.add_space(S1 / 2.0);
            ui.label(RichText::new(format!("{}.", what.join(", "))).color(FAINT).small());
        });
    }

    /// The Supporter tab: what supporting gives (a higher place in the queue,
    /// first of all), the account's tier, and the way to the payment page.
    fn supporter_tab(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        title(ui, "Supporter", "Help GameRoo grow, and get into full servers sooner.", |_| {});
        ui.add_space(S3);
        card(ui, |ui| {
            ui.label(caps("Where your support goes"));
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new("Supporting GameRoo is how we expand: more and bigger servers, more gamemodes and new features. Every payment goes toward running and growing GameRoo. As thanks, supporters move up the queue.")
                        .color(TEXT),
                )
                .wrap(),
            );
        });
        ui.add_space(S3);
        let Some(a) = self.account.as_ref() else { return };
        let f = &mut self.form;
        let busy = a.busy.is_some_and(|b| b != Op::Check);
        let me = match &a.who {
            Who::SignedIn(me) => Some(me),
            _ => None,
        };
        let offer = me.and_then(|m| m.supporter.as_ref());
        let mut buy = None;
        // A point: its heading, and what it means.
        let point = |ui: &mut egui::Ui, head: &str, text: &str| {
            ui.add_space(S1);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = S1;
                ui.add_space(2.0);
                ui.vertical(|ui| {
                    ui.add_space(5.0);
                    dot(ui, ACCENT);
                });
                ui.vertical(|ui| {
                    ui.label(display(head, 15.0).color(TEXT));
                    ui.add(egui::Label::new(RichText::new(text).color(MUTED)).wrap());
                });
            });
        };
        card(ui, |ui| {
            ui.label(caps("Your queue priority"));
            ui.add_space(2.0);
            let lead = match offer {
                Some(o) if o.tiers == 1 => format!("Every {} puts you 1 tier higher in the queue, for good.", o.price(1)),
                Some(o) => format!("Every {} puts you {} tiers higher in the queue, for good.", o.price(1), o.tiers),
                None => "Every supporter tier puts you higher in the queue, for good.".to_owned(),
            };
            ui.add(egui::Label::new(display(&lead, 22.0).color(ACCENT)).wrap());
            ui.add_space(S1);
            let (Some(me), Some(offer)) = (me, offer) else {
                let said = match &a.who {
                    Who::SignedOut => "Sign in to your GameRoo account to become a supporter: the queue tiers go on your account.",
                    _ if a.busy == Some(Op::Check) => "Checking your session…",
                    _ => "The hub can't be reached right now. Try again in a moment.",
                };
                ui.add(egui::Label::new(RichText::new(said).color(TEXT)).wrap());
                if matches!(a.who, Who::SignedOut) {
                    ui.add_space(S1);
                    if ui.add(primary("Sign in or create an account", 15.0)).clicked() {
                        acts.push(Act::Account);
                    }
                }
                return;
            };
            let most = offer.max_quantity.max(1);
            f.support_quantity = f.support_quantity.clamp(1, most);
            let tier = me.tier.unwrap_or(me.tier_bonus + me.supporter_tiers);
            let after = tier + f.support_quantity * offer.tiers;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = S2;
                ui.label(display(&format!("Tier {tier}"), 30.0).color(TEXT));
                ui.label(RichText::new("now").color(MUTED));
                ui.add_space(S2);
                ui.label(display(&format!("Tier {after}"), 30.0).color(ACCENT));
                ui.label(RichText::new("after this payment").color(MUTED));
            });
            let from_level = tier.saturating_sub(me.tier_bonus + me.supporter_tiers);
            let mut parts = vec![format!("{from_level} from your level"), format!("{} from supporting", me.supporter_tiers)];
            if me.tier_bonus > 0 {
                parts.push(format!("{} given by staff", me.tier_bonus));
            }
            ui.label(RichText::new(parts.join("  ·  ")).color(MUTED).small());
            if let Some(done) = &f.done {
                ui.add_space(S1);
                ui.horizontal(|ui| {
                    dot(ui, GOOD);
                    ui.add(egui::Label::new(RichText::new(done).color(GOOD).small()).wrap());
                });
            }
            general_error(ui, &f.error, &["display_name", "current", "new"]);
            ui.add_space(S2);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = S1;
                if ui.add_enabled(f.support_quantity > 1, ghost("−").min_size(vec2(44.0, 44.0))).clicked() {
                    f.support_quantity -= 1;
                }
                ui.label(display(&format!("× {}", f.support_quantity), 18.0).color(TEXT));
                if ui.add_enabled(f.support_quantity < most, ghost("+").min_size(vec2(44.0, 44.0))).clicked() {
                    f.support_quantity += 1;
                }
                ui.add_space(S1);
                let label = format!("Support · {}", offer.price(f.support_quantity));
                let go = ui.add_enabled(!busy, primary(&label, 18.0).min_size(vec2(220.0, 44.0))).on_hover_text("Opens the payment page in your browser");
                if go.clicked() {
                    buy = Some(f.support_quantity);
                }
                if busy {
                    ui.spinner();
                }
            });
            ui.add_space(S1);
            let mut gives = format!("This payment: +{} queue tier{}", f.support_quantity * offer.tiers, if f.support_quantity * offer.tiers == 1 { "" } else { "s" });
            if offer.credits > 0 {
                gives.push_str(&format!(" and {} credits", thousands(offer.credits * f.support_quantity as u64)));
            }
            gives.push('.');
            ui.label(RichText::new(gives).color(TEXT).small());
            ui.add(egui::Label::new(RichText::new("You pay on Stripe's page in your browser; the launcher never sees your card. Your tier goes up here within a minute of paying.").color(FAINT).small()).wrap());
        });
        ui.add_space(S3);
        card(ui, |ui| {
            ui.label(caps("How queue priority works"));
            ui.add_space(2.0);
            point(
                ui,
                "In before lower tiers",
                "When a server is full, players wait in a queue, and the queue lets the highest tier in first. Each supporter tier puts you ahead of everyone on a lower tier.",
            );
            point(
                ui,
                "Every server, for good",
                "Supporter tiers count on every GameRoo server and never run out. They go on top of the tiers your level earns, and you can buy as many as you like.",
            );
            if let Some(o) = offer.filter(|o| o.credits > 0) {
                point(ui, &format!("{} credits each time", thousands(o.credits)), "Each one also gives you credits to spend in game. They reach you in a game within a minute or two.");
            }
            ui.add_space(S1);
            ui.add(
                egui::Label::new(
                    RichText::new("Players on the same tier go in the order they joined the queue. Your tier is read when you join a queue: if you buy while waiting, leave the queue and join again to use it.")
                        .color(FAINT)
                        .small(),
                )
                .wrap(),
            );
        });
        if let (Some(n), Some(a)) = (buy, self.account.as_mut()) {
            self.form.error = None;
            self.form.done = None;
            a.support(n);
        }
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        let vodka = self.is_vodka();
        title(ui, "Settings", "Updates, your game and runner, and where Forge keeps its files.", |_| {});
        ui.add_space(S4);
        self.hub_card(ui, acts);
        ui.add_space(S3);
        ui.add_enabled_ui(!busy, |ui| {
            section(ui, "Game", |_| {}, |ui| {
                if vodka {
                    let runner = self.runner.clone();
                    setting_row(ui, "VODKA", &runner, MUTED, |ui| {
                        if ui.add(ghost("Change…")).clicked()
                            && let Some(f) = pick("The runner: vodka.exe or larp.exe", &self.runner)
                        {
                            self.runner = f;
                        }
                        ui.add_space(S1);
                        pill(ui, GOOD, "Found");
                    });
                    rule(ui);
                    ui.checkbox(&mut self.vodka_mods, "Let GameRoo set VODKA's extra mods folder");
                    ui.horizontal(|ui| {
                        ui.add_space(28.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "On unless you untick it: VODKA loads GameRoo's FasterMP from this folder. Done once; \
                                     VODKA's settings are backed up first, and your graphics, saves and shader cache \
                                     stay as they are.",
                                )
                                .small()
                                .color(MUTED),
                            )
                            .wrap(),
                        );
                    });
                    ui.add_space(S1 / 2.0);
                    ui.checkbox(&mut self.vodka_skip, "Start the game straight away (skip VODKA's launcher)");
                    ui.horizontal(|ui| {
                        ui.add_space(28.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(if self.vodka_skip {
                                    "Play starts the game through VODKA with your VODKA settings, without stopping at \
                                     its launcher. Untick it to change VODKA's settings before the game starts."
                                } else {
                                    "Play opens VODKA's launcher: press Start there to start the game."
                                })
                                .small()
                                .color(MUTED),
                            )
                            .wrap(),
                        );
                    });
                } else {
                    if file_row(ui, "Runner", &self.runner, "Not chosen: vodka.exe or larp.exe")
                        && let Some(f) = pick("The runner: vodka.exe or larp.exe", &self.runner)
                    {
                        self.runner = f;
                    }
                    rule(ui);
                    if file_row(ui, "Game", &self.game, "Not chosen: game_scarlett_master.exe")
                        && let Some(f) = pick("The game: game_scarlett_master.exe", &self.game)
                    {
                        self.game = f;
                    }
                }
                // The runners found on this PC: one press to use one.
                rule(ui);
                let looking = self.finding.is_some();
                let mut look = false;
                ui.horizontal(|ui| {
                    ui.set_min_height(32.0);
                    ui.label(caps("Runners found on this PC"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        look = ui.add_enabled(!looking, quiet(if looking { "Looking…" } else { "Look again" })).clicked();
                    });
                });
                if self.found.is_empty() {
                    let none = if looking {
                        "Looking in the usual places…"
                    } else {
                        "None found in the usual places (VODKA, AmericasLauncher, beside the game, Desktop, Downloads, Documents, \
                         Games and Program Files). Choose yours above."
                    };
                    ui.add(egui::Label::new(RichText::new(none).color(MUTED).small()).wrap());
                }
                let mut chosen = None;
                for f in &self.found {
                    let path = f.exe.display().to_string();
                    let used = path.eq_ignore_ascii_case(self.runner.trim());
                    setting_row(ui, &format!("{} ({})", f.kind(), f.from), &path, MUTED, |ui| {
                        if used {
                            pill(ui, GOOD, "In use");
                        } else if ui.add(ghost("Use")).clicked() {
                            chosen = Some(path.clone());
                        }
                    });
                }
                if let Some(path) = chosen {
                    self.runner = path;
                }
                if look {
                    self.find_runners();
                }
            });
            ui.add_space(S3);
            section(ui, "Mods", |_| {}, |ui| {
                ui.add(egui::Label::new(RichText::new("Extra LARP mods go beside sixm.dll in GameRoo's own mods folder.").color(MUTED)).wrap());
                ui.add_space(S1);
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
        ui.add_space(S3);
        section(ui, "Forge", |_| {}, |ui| {
            let found = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
            let (exe, res) = (found(&self.forge.exe), found(&self.forge.resource));
            for (name, value, missing) in [
                ("Server", &exe, "Not found: press Repair under GameRoo hub"),
                ("Forge resource", &res, "Not found: press Repair under GameRoo hub"),
            ] {
                let (shown, tone) = if value.is_empty() { (missing, WARN) } else { (value.as_str(), MUTED) };
                setting_row(ui, name, shown, tone, |_| {});
                rule(ui);
            }
            let ws = self.forge.server.ws.clone();
            setting_row(ui, "Workspace", &ws.display().to_string(), MUTED, |ui| {
                if ui.add(ghost("Open folder")).clicked() {
                    acts.push(Act::OpenFolder(ws.clone()));
                }
            });
        });
        ui.add_space(S3);
        self.developer(ui, acts, busy);
        ui.add_space(S3);
    }

    /// The hub: whether it answers, the channel, what is installed, and
    /// Check for updates.
    fn hub_card(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let Some(h) = &self.hub else {
            section(ui, "GameRoo hub", |_| {}, |ui| {
                ui.label(RichText::new("No hub in this build: FasterMP updates come from GitHub releases, and PLAY has a server box.").color(MUTED));
            });
            return;
        };
        let checking = h.checking;
        section(
            ui,
            "GameRoo hub",
            |ui| {
                if ui.add_enabled(!checking, ghost(if checking { "Checking…" } else { "Check for updates" })).clicked() {
                    acts.push(Act::CheckUpdates);
                }
                if ui
                    .add_enabled(!checking, quiet("Repair"))
                    .on_hover_text("Something not updating? Stops the Forge server and downloads Forge and its server again. Your maps are kept.")
                    .clicked()
                {
                    acts.push(Act::Repair);
                }
            },
            |ui| {
                let (color, said) = match h.reachable() {
                    _ if h.checking => (WARN, "Checking…"),
                    Some(true) => (GOOD, "Online"),
                    Some(false) => (BAD, "Can't be reached"),
                    None => (FAINT, "Not checked yet"),
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = S1 + 2.0;
                    dot(ui, color);
                    ui.label(display(said, 20.0).color(TEXT));
                    ui.label(RichText::new(format!("·   channel {}", h.channel)).color(MUTED));
                });
                let t = now();
                match &h.accepted {
                    Some(a) => {
                        let m = &a.manifest;
                        let mut line = format!("Update {} · published {}", m.seq, age(t, m.published));
                        if a.stale.is_some() && a.checked > 0 {
                            line.push_str(&format!(" · saved {}", age(t, a.checked)));
                        }
                        ui.label(RichText::new(line).color(FAINT).small());
                        if !m.notes.trim().is_empty() {
                            ui.add_space(S1 / 2.0);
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
                rule(ui);
                let offered = h.accepted.as_ref().map(|a| &a.manifest);
                let root = h.content_root();
                let launcher = match &h.launcher {
                    LauncherUpdate::Ready(r) => format!("Release {LAUNCHER_RELEASE}  (release {r} ready: restart)"),
                    LauncherUpdate::ReadOnly(r) => format!("Release {LAUNCHER_RELEASE}  (release {r} is out)"),
                    LauncherUpdate::Current => format!("Release {LAUNCHER_RELEASE}"),
                };
                let client = match (self.build, offered.and_then(|m| m.client.as_ref())) {
                    (Some(b), Some(c)) if b != c.release => format!("Build {b}  (build {} on Play)", c.release),
                    (Some(b), _) => format!("Build {b}"),
                    (None, _) => "Not installed yet".into(),
                };
                let seed = content::seed(&launcher_exe());
                let installed = |kind: Kind, shipped: &str| match content::current(&root, kind) {
                    Some((c, _)) => c.version,
                    None if seed.as_ref().is_some_and(|s| s.join(shipped).exists()) => "The one shipped with the launcher".into(),
                    None => "Not installed".into(),
                };
                let rows = [
                    ("Launcher", launcher),
                    ("FasterMP", client),
                    ("Forge resource", installed(Kind::Forge, "forge/resource.toml")),
                    ("Forge server", installed(Kind::Server, "server/sixm-server.exe")),
                ];
                ui.spacing_mut().interact_size.y = 22.0;
                egui::Grid::new("installed").num_columns(2).spacing([S5, S1]).show(ui, |ui| {
                    for (name, value) in rows {
                        ui.label(RichText::new(name).color(MUTED));
                        ui.label(RichText::new(value).color(TEXT));
                        ui.end_row();
                    }
                });
            },
        );
    }

    /// Closed by default: another hub or channel, and direct connect.
    fn developer(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        egui::CollapsingHeader::new(display("Developer", 14.0).color(MUTED)).id_salt("developer").default_open(false).show(ui, |ui| {
            ui.add_space(S1);
            section(ui, "Hub", |_| {}, |ui| {
                let built = hubs::BAKED.map_or("none built in", |_| "the built-in hub");
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [(ui.available_width() - 240.0).max(160.0), 36.0],
                            TextEdit::singleline(&mut self.dev_hub).hint_text(format!("Hub address ({built})")).margin(vec2(12.0, 9.0)),
                        );
                        ui.add_sized([120.0, 36.0], TextEdit::singleline(&mut self.dev_channel).hint_text("stable").margin(vec2(12.0, 9.0)));
                        if ui.add(ghost("Apply")).clicked() {
                            acts.push(Act::ApplyHub);
                        }
                    });
                });
                ui.label(RichText::new("Empty: the built-in hub and the stable channel.").color(FAINT).small());
                rule(ui);
                ui.checkbox(&mut self.direct_connect, "Direct connect: a server box on PLAY, to join any address");
            });
        });
    }

    fn server_strip(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let state = self.forge.server.state().clone();
        Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(S3 as i8, S2 as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = S1 + 2.0;
                let (color, said) = match &state {
                    State::Stopped => (FAINT, "Forge server stopped".to_owned()),
                    State::Starting => (WARN, "Forge server starting…".to_owned()),
                    State::Running(p) => (GOOD, format!("Forge server running on 127.0.0.1:{p}")),
                    State::Stopping => (WARN, "Forge server stopping (saving)…".to_owned()),
                    State::Crashed(_) => (BAD, "Forge server crashed".to_owned()),
                };
                dot(ui, color);
                ui.label(display(&said, 16.0).color(TEXT));
                if matches!(state, State::Starting | State::Stopping) {
                    ui.spinner();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match state {
                        State::Stopped => {
                            if ui.add(ghost("Start")).on_hover_text("Starts Forge's server on this PC only").clicked() {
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
                    if ui.add(quiet("Server log")).clicked() {
                        acts.push(Act::ShowLog);
                    }
                });
            });
            if let State::Crashed(why) = &state {
                ui.add_space(S1);
                ui.label(RichText::new(why).color(BAD));
                let tail = server::tail(&self.forge.server.log_file(), 6);
                if !tail.is_empty() {
                    Frame::new().fill(BG).inner_margin(Margin::same(12)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(egui::Label::new(RichText::new(tail).monospace().color(MUTED)).wrap());
                    });
                }
            }
            ui.label(RichText::new(self.forge_source()).color(FAINT).small());
            if self.forge_outdated() {
                ui.add_space(S1);
                if notice(ui, WARN, "A new Forge was downloaded: restart the server to use it.", Some("Restart now")) {
                    acts.push(Act::ServerRestart);
                }
            }
            if self.forge.exe.is_none() || self.forge.resource.is_none() {
                ui.add_space(S1);
                if self.hub.as_ref().is_some_and(|h| h.checking) {
                    notice(ui, MUTED, "Downloading Forge: it will be ready in a moment.", None);
                } else {
                    let what = if self.forge.exe.is_none() { "sixm-server.exe wasn't found." } else { "The forge resource wasn't found." };
                    if notice(ui, WARN, what, Some("Choose it in Settings")) {
                        acts.push(Act::Tab(Tab::Settings));
                    }
                }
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
        if self.publisher()
            && let Some(p) = self.pools.as_mut()
        {
            p.refresh();
        }
        let mut search_left = false;
        title(ui, "Map library", "Your Forge maps. Open one in Forge to build in the world itself.", |ui| {
            if ui.add_enabled(!busy, primary("New map", 15.0).min_size(vec2(132.0, 38.0))).clicked() {
                acts.push(Act::Dialog(Dialog::New { name: String::new() }));
            }
            if ui.add(ghost("Import…").min_size(vec2(0.0, 38.0))).on_hover_text("Adds .json maps; Forge takes them in when it next starts").clicked() {
                acts.push(Act::Import);
            }
        });
        ui.add_space(S3);
        self.server_strip(ui, acts);
        if locked {
            ui.add_space(S1);
            notice(ui, WARN, "Forge owns the map files while its server runs: changes here wait until it stops.", None);
        }
        ui.add_space(S3);
        // The toolbar.
        ui.horizontal(|ui| {
            let resp = ui.add(
                TextEdit::singleline(&mut self.forge.search)
                    .hint_text("Search maps")
                    .desired_width((ui.available_width() - 340.0).max(160.0))
                    .margin(vec2(12.0, 9.0)),
            );
            search_left = resp.lost_focus();
            egui::ComboBox::from_id_salt("sort")
                .selected_text(match self.forge.sort {
                    Sort::Recent => "Recent",
                    Sort::Name => "Name",
                    Sort::Size => "Size",
                })
                .width(110.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.forge.sort, Sort::Recent, "Recent");
                    ui.selectable_value(&mut self.forge.sort, Sort::Name, "Name");
                    ui.selectable_value(&mut self.forge.sort, Sort::Size, "Size");
                });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let f = &mut self.forge;
                let trash = format!("Trash ({})", f.trash.len());
                if segment(ui, &trash, f.show_trash && !f.show_pools && !f.show_community).clicked() {
                    (f.show_trash, f.show_pools, f.show_community) = (true, false, false);
                }
                if self.pools.is_some()
                    && segment(ui, "Published", f.show_pools).on_hover_text("The maps published to the official servers, by gamemode: edit them from here").clicked()
                {
                    (f.show_trash, f.show_pools, f.show_community) = (false, true, false);
                }
                if self.community.is_some()
                    && segment(ui, "Community", f.show_community).on_hover_text("Maps players submitted: try them in Forge and vote them up or down").clicked()
                {
                    (f.show_trash, f.show_pools, f.show_community) = (false, false, true);
                }
                if segment(ui, "Maps", !f.show_trash && !f.show_pools && !f.show_community).clicked() {
                    (f.show_trash, f.show_pools, f.show_community) = (false, false, false);
                }
            });
        });
        let inbox = self.forge.store.inbox_count();
        if inbox > 0 {
            ui.label(RichText::new(format!("{inbox} imported map(s) waiting: Forge adds them when its server next starts.")).color(MUTED).small());
        }
        ui.add_space(S2);
        if self.forge.show_pools {
            if let Some(p) = self.pools.as_mut() {
                p.refresh();
            }
            egui::ScrollArea::vertical().id_salt("pools").auto_shrink([false, false]).show(ui, |ui| self.pools_view(ui, acts));
            return search_left;
        }
        if self.forge.show_community {
            let token = self.token();
            if let Some(c) = self.community.as_mut() {
                c.refresh(token, false);
            }
            egui::ScrollArea::vertical().id_salt("community").auto_shrink([false, false]).show(ui, |ui| self.community_view(ui, acts));
            return search_left;
        }
        // The list says which of the library's maps are in the community list.
        if self.token().is_some() {
            let token = self.token();
            if let Some(c) = self.community.as_mut() {
                c.refresh(token, false);
            }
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
                ui.add_space(S1);
            }
        });
        search_left
    }

    /// The Pools view: per gamemode, the maps published into its pool and
    /// whether each is ready for it (what the servers' vote can offer).
    fn pools_view(&self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let Some(p) = self.pools.as_ref() else { return };
        let Some(list) = p.list.as_ref() else {
            let text = p.error.clone().unwrap_or_else(|| "Asking the hub…".to_owned());
            ui.label(RichText::new(text).color(MUTED));
            return;
        };
        ui.label(
            RichText::new("What the official servers play: each gamemode's map pool. A map is only offered for a mode it's ready for. The servers pick up changes within a minute.")
                .color(MUTED),
        );
        ui.add_space(S2);
        let search = self.forge.search.trim().to_lowercase();
        for mode in pools::MODES {
            let maps: Vec<&pools::Published> = list
                .values()
                .filter(|m| m.modes.iter().any(|x| x == mode.id))
                .filter(|m| search.is_empty() || m.name.to_lowercase().contains(&search))
                .collect();
            let ready = maps
                .iter()
                .filter(|m| p.checks.get(&m.id).and_then(|(_, c)| c.as_ref()).and_then(|c| c.get(mode.id)).is_some_and(Vec::is_empty))
                .count();
            ui.horizontal(|ui| {
                ui.label(display(mode.name, 20.0).color(TEXT));
                let (color, text) = match (maps.len(), ready) {
                    (0, _) => (FAINT, "no maps".to_owned()),
                    (n, r) if r == n => (GOOD, format!("{n} map{}", if n == 1 { "" } else { "s" })),
                    (n, r) => (WARN, format!("{r} of {n} ready")),
                };
                ui.label(RichText::new(text).color(color).small());
            });
            if maps.is_empty() {
                ui.label(RichText::new("Nothing published for this mode: the vote won't offer it.").color(FAINT).small());
            }
            for m in maps {
                Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(S3 as i8, S1 as i8 + 2)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&m.name).color(TEXT).strong());
                            let check = p.checks.get(&m.id).map(|(_, c)| c.as_ref().and_then(|c| c.get(mode.id)));
                            let (color, text) = match check {
                                None => (FAINT, "Checking…".to_owned()),
                                Some(None) => (WARN, "Couldn't read it to check".to_owned()),
                                Some(Some(need)) if need.is_empty() => (GOOD, "✓ Ready".to_owned()),
                                Some(Some(need)) => (WARN, format!("Not offered: {}", pools::needs_text(need).to_lowercase())),
                            };
                            ui.add(egui::Label::new(RichText::new(text).color(color).small()).wrap());
                            ui.label(RichText::new(format!("by {}", m.by)).color(FAINT).small());
                        });
                        let mine = self.forge.library.iter().any(|x| x.id == m.id);
                        if self.publisher() {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add_enabled(mine || p.maps.contains_key(&m.id), primary("Edit in Forge", 14.0))
                                    .on_hover_text(if mine {
                                        "Opens it in Forge. Save, then publish it again to update it here."
                                    } else {
                                        "Copies it into your Forge library and opens it. Save, then publish it again to update it here."
                                    })
                                    .clicked()
                                {
                                    acts.push(Act::EditPublished(m.id.clone()));
                                }
                                if mine && ui.add(ghost("Show in library")).clicked() {
                                    acts.push(Act::Select(m.id.clone()));
                                    acts.push(Act::ShowLibrary);
                                }
                            });
                        }
                    });
                });
                ui.add_space(4.0);
            }
            ui.add_space(S3);
        }
    }

    /// The Community view: maps players submitted, best voted first, to
    /// open in Forge and vote on.
    fn community_view(&self, ui: &mut egui::Ui, acts: &mut Vec<Act>) {
        let Some(c) = self.community.as_ref() else { return };
        let Some(list) = c.list.as_ref() else {
            let text = c.error.clone().unwrap_or_else(|| "Asking the hub…".to_owned());
            ui.label(RichText::new(text).color(MUTED));
            return;
        };
        let signed_in = self.token().is_some();
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Maps players made, best voted first. Open one in Forge to try it, then vote it up or down here. The best ones get published to the official servers.",
                )
                .color(MUTED),
            )
            .wrap(),
        );
        if !signed_in {
            ui.label(RichText::new("Sign in to vote, and to submit your own maps (under Maps: select one, then Submit to community…).").color(FAINT).small());
        }
        if let Some(e) = &c.error {
            ui.label(RichText::new(e).color(WARN).small());
        }
        ui.add_space(S2);
        let search = self.forge.search.trim().to_lowercase();
        let maps: Vec<&community::Entry> = list
            .maps
            .iter()
            .filter(|m| search.is_empty() || m.name.to_lowercase().contains(&search) || m.by.to_lowercase().contains(&search))
            .collect();
        if maps.is_empty() {
            ui.add_space(S4);
            ui.vertical_centered(|ui| {
                if list.maps.is_empty() {
                    ui.label(display("No community maps yet", T_HEADING).color(MUTED));
                    ui.label(RichText::new("Be the first: under Maps, select one of yours and press Submit to community…").color(FAINT));
                } else {
                    ui.label(display("No maps match", T_HEADING).color(MUTED));
                }
            });
            return;
        }
        let now = store::now_ms();
        let busy = c.busy.as_ref();
        for m in maps {
            let mine = c.is_mine(m);
            let published = c.published(&m.id);
            ui.push_id(&m.id, |ui| {
                Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(S3 as i8, S2 as i8)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        // The votes, on the left: up, the score, down.
                        ui.allocate_ui_with_layout(vec2(54.0, 84.0), Layout::top_down(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            let can = signed_in && !mine && busy.is_none();
                            let why = if !signed_in {
                                "Sign in to vote"
                            } else if mine {
                                "Your own map"
                            } else {
                                ""
                            };
                            let up = vote_arrow(ui, true, m.mine > 0, can).on_hover_text(if why.is_empty() { "Vote it up" } else { why });
                            if up.clicked() {
                                acts.push(Act::Vote(m.id.clone(), if m.mine > 0 { 0 } else { 1 }));
                            }
                            let score = m.score();
                            let color = match score {
                                1.. => GOOD,
                                ..0 => BAD,
                                0 => MUTED,
                            };
                            ui.label(display(&format!("{}{score}", if score > 0 { "+" } else { "" }), 20.0).color(color))
                                .on_hover_text(format!("{} up, {} down", m.up, m.down));
                            let down = vote_arrow(ui, false, m.mine < 0, can).on_hover_text(if why.is_empty() { "Vote it down" } else { why });
                            if down.clicked() {
                                acts.push(Act::Vote(m.id.clone(), if m.mine < 0 { 0 } else { -1 }));
                            }
                        });
                        ui.add_space(S1);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.horizontal(|ui| {
                                ui.label(display_name(&m.name, 22.0).color(TEXT));
                                if mine {
                                    badge(ui, ACCENT, "Yours");
                                }
                                if !published.is_empty() {
                                    let names: Vec<String> = published.iter().map(|m| m.to_uppercase()).collect();
                                    badge(ui, GOOD, &format!("Published: {}", names.join(" ")));
                                }
                            });
                            if !m.description.is_empty() {
                                ui.add(egui::Label::new(RichText::new(&m.description).color(TEXT)).wrap());
                            }
                            let mut meta = vec![format!("by {}", m.by), format!("submitted {}", store::ago(now, m.submitted * 1000))];
                            if m.updated > m.submitted {
                                meta.push(format!("updated {}", store::ago(now, m.updated * 1000)));
                            }
                            if !m.modes.is_empty() {
                                let names: Vec<&str> = m.modes.iter().map(|x| pools::mode_name(x)).collect();
                                meta.push(format!("for {}", names.join(", ")));
                            }
                            ui.add(egui::Label::new(RichText::new(meta.join("   ·   ")).color(MUTED).small()).wrap());
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let opening = busy.is_some_and(|(id, op)| *id == m.id && *op == community::Op::Open);
                            let have = self.forge.library.iter().any(|x| x.id == m.id);
                            if ui
                                .add_enabled(busy.is_none(), primary(if opening { "Reading…" } else { "Open in Forge" }, 15.0).min_size(vec2(150.0, 40.0)))
                                .on_hover_text(if have { "Opens your copy in Forge" } else { "Copies it into your Forge library and opens it" })
                                .clicked()
                            {
                                acts.push(Act::OpenCommunity(m.id.clone()));
                            }
                        });
                    });
                });
            });
            ui.add_space(S1);
        }
    }

    fn empty_state(&mut self, ui: &mut egui::Ui, acts: &mut Vec<Act>, busy: bool) {
        ui.add_space(S5);
        ui.vertical_centered(|ui| {
            if self.forge.show_trash {
                ui.label(display("The trash is empty", T_HEADING).color(MUTED));
                ui.label(RichText::new("Deleted maps wait here until you delete them for good.").color(FAINT));
            } else if !self.forge.search.trim().is_empty() {
                ui.label(display("No maps match", T_HEADING).color(MUTED));
                if ui.link("Clear the search").clicked() {
                    self.forge.search.clear();
                }
            } else {
                ui.label(display("No maps yet", 32.0).color(TEXT));
                ui.add_space(2.0);
                ui.label(RichText::new("Build arenas, races and hangouts in the world itself: fly around, place props and markers, save.").color(MUTED));
                ui.add_space(S4);
                if ui.add_enabled(!busy, primary("Create your first map", 20.0).min_size(vec2(300.0, 56.0))).clicked() {
                    acts.push(Act::Dialog(Dialog::New { name: String::new() }));
                }
            }
        });
    }

    fn map_row(&self, ui: &mut egui::Ui, m: &Summary, now: u64, acts: &mut Vec<Act>, busy: bool, locked: bool) {
        let selected = self.forge.selected.as_deref() == Some(m.id.as_str());
        let trash = self.forge.show_trash;
        let publisher = self.publisher();
        let resp = ui
            .push_id(&m.id, |ui| {
                ui.scope_builder(UiBuilder::new().sense(Sense::click()), |ui| {
                    ui.style_mut().interaction.selectable_labels = false;
                    let hovered = ui.response().hovered();
                    let r = Frame::new()
                        .fill(if hovered || selected { CARD_HOVER } else { CARD })
                        .stroke(Stroke::new(1.0, if selected || hovered { LINE_STRONG } else { LINE }))
                        .inner_margin(Margin::symmetric(S3 as i8, S2 as i8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 4.0;
                                    ui.horizontal(|ui| {
                                        ui.label(display_name(&m.name, 22.0).color(TEXT));
                                        if m.autosave && !trash {
                                            badge(ui, WARN, "Unsaved work");
                                        }
                                        if !trash
                                            && let Some(e) = self.community.as_ref().and_then(|c| c.get(&m.id).filter(|e| c.is_mine(e)))
                                        {
                                            badge(ui, ACCENT, &format!("Community {}{}", if e.score() > 0 { "+" } else { "" }, e.score()));
                                        }
                                        if publisher && !trash {
                                            let live = self.pools.as_ref().map_or(&[][..], |p| p.modes(&m.id));
                                            if !live.is_empty() {
                                                let names: Vec<String> = live.iter().map(|m| m.to_uppercase()).collect();
                                                badge(ui, GOOD, &format!("Published: {}", names.join(" ")));
                                            }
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
                                    ui.label(RichText::new(meta.join("   ·   ")).color(MUTED).small());
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if trash {
                                        if ui.add_enabled(!locked, ghost("Restore")).on_disabled_hover_text(READ_ONLY).clicked() {
                                            acts.push(Act::Undelete(m.id.clone()));
                                        }
                                        if ui.add_enabled(!locked, danger("Delete forever")).on_disabled_hover_text(READ_ONLY).clicked() {
                                            acts.push(Act::Dialog(Dialog::Purge { id: m.id.clone(), name: m.name.clone() }));
                                        }
                                    } else if ui.add_enabled(!busy, primary("Open in Forge", 15.0).min_size(vec2(150.0, 40.0))).clicked() {
                                        acts.push(Act::OpenForge { open: Some(m.id.clone()), new: None });
                                    }
                                });
                            });
                            if selected && !trash {
                                ui.add_space(S1);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = S1;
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
                                    if publisher {
                                        let live = self.pools.as_ref().map_or(Vec::new(), |p| p.modes(&m.id).to_vec());
                                        let label = if live.is_empty() { "Publish…" } else { "Map pools…" };
                                        if ui.add(ghost(label)).on_hover_text("Put this map in the official servers' gamemode map pools").clicked() {
                                            let checks = self.forge.store.load(&m.id).ok().map(|map| pools::MODES.iter().map(|x| pools::missing(&map, x.id)).collect());
                                            acts.push(Act::Dialog(Dialog::Publish { id: m.id.clone(), name: m.name.clone(), modes: live, unsaved: m.autosave, checks }));
                                        }
                                    }
                                    if let Some(c) = self.community.as_ref().filter(|_| self.token().is_some()) {
                                        let entry = c.get(&m.id);
                                        let theirs = entry.is_some_and(|e| !c.is_mine(e));
                                        let label = if entry.is_some() && !theirs { "Community…" } else { "Submit to community…" };
                                        let hover = if theirs {
                                            "Someone else submitted this map: Duplicate it to submit your own version"
                                        } else {
                                            "Share it in the launcher's Community list for players to try and vote on"
                                        };
                                        if ui.add_enabled(!theirs, ghost(label)).on_hover_text(hover).on_disabled_hover_text(hover).clicked() {
                                            let checks = self.forge.store.load(&m.id).ok().map(|map| pools::MODES.iter().map(|x| pools::missing(&map, x.id)).collect());
                                            acts.push(Act::Dialog(Dialog::Submit {
                                                id: m.id.clone(),
                                                name: m.name.clone(),
                                                description: entry.map(|e| e.description.clone()).unwrap_or_default(),
                                                modes: entry.map(|e| e.modes.clone()).unwrap_or_default(),
                                                unsaved: m.autosave,
                                                checks,
                                                live: entry.is_some(),
                                            }));
                                        }
                                    }
                                    if w(ui, danger("Delete")) {
                                        acts.push(Act::Delete(m.id.clone()));
                                    }
                                });
                            }
                        });
                    if selected {
                        accent_edge(ui, r.response.rect, 3.0);
                    }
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
        let pools = self.pools.as_ref();
        let pools_busy = pools.is_some_and(|p| p.busy.is_some());
        let community_busy = self.community.as_ref().is_some_and(|c| c.busy.is_some());
        let modal = egui::Modal::new(Id::unique("gameroo-dialog"))
            .frame(Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE_STRONG)).inner_margin(Margin::same(S4 as i8)))
            .backdrop_color(Color32::from_black_alpha(170))
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                let name_field = |ui: &mut egui::Ui, name: &mut String, own: Option<&str>| -> Result<String, String> {
                    ui.add_space(S1 / 2.0);
                    let r = ui.add(TextEdit::singleline(name).desired_width(f32::INFINITY).margin(vec2(12.0, 10.0)).hint_text("Map name"));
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
                        ui.label(display("New map", 28.0).color(TEXT));
                        let ok = name_field(ui, name, None);
                        ui.add_space(S1);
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
                            if ui.add(quiet("Cancel")).clicked() {
                                acts.push(Act::CloseDialog);
                            }
                        });
                    }
                    Dialog::Rename { id, name } => {
                        ui.label(display("Rename map", 28.0).color(TEXT));
                        let ok = name_field(ui, name, Some(id.as_str()));
                        if confirm(ui, "Rename", ok.is_ok(), locked, enter) {
                            acts.push(Act::Rename { id: id.clone(), name: ok.unwrap_or_default() });
                        } else if cancel(ui) {
                            acts.push(Act::CloseDialog);
                        }
                    }
                    Dialog::Duplicate { id, name } => {
                        ui.label(display("Duplicate map", 28.0).color(TEXT));
                        let ok = name_field(ui, name, None);
                        if confirm(ui, "Duplicate", ok.is_ok(), locked, enter) {
                            acts.push(Act::Duplicate { id: id.clone(), name: ok.unwrap_or_default() });
                        } else if cancel(ui) {
                            acts.push(Act::CloseDialog);
                        }
                    }
                    Dialog::Purge { id, name } => {
                        ui.label(display("Delete forever?", 28.0).color(TEXT));
                        ui.label(RichText::new(format!("\"{name}\" and its backups are deleted for good. This can't be undone.")).color(MUTED));
                        ui.add_space(S1);
                        ui.horizontal(|ui| {
                            if ui.add_enabled(!locked, danger("Delete forever")).on_disabled_hover_text(READ_ONLY).clicked() {
                                acts.push(Act::Purge(id.clone()));
                            }
                            if ui.add(quiet("Cancel")).clicked() {
                                acts.push(Act::CloseDialog);
                            }
                        });
                    }
                    Dialog::Backups { id, name, list } => {
                        ui.horizontal(|ui| {
                            ui.label(display("Backups", 28.0).color(TEXT));
                            ui.label(display_name(name, 28.0).color(MUTED));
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
                                Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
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
                    Dialog::Publish { id, name, modes, unsaved, checks } => {
                        ui.horizontal(|ui| {
                            ui.label(display("Publish", 28.0).color(TEXT));
                            ui.label(display_name(name, 28.0).color(MUTED));
                        });
                        ui.label(
                            RichText::new("Tick the gamemodes whose map pools this map joins. The official servers pick it up within a minute, and the vote offers it for those modes once it has what each mode needs.")
                                .color(MUTED)
                                .small(),
                        );
                        if *unsaved {
                            ui.add_space(S1 / 2.0);
                            Frame::new().fill(CARD).stroke(Stroke::new(1.0, WARN)).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new("This map has unsaved changes in Forge").color(WARN).strong());
                                ui.add(
                                    egui::Label::new(
                                        RichText::new("Publish sends the last saved version, without them. Save in Forge first (Ctrl+S, or the menu's Save), then publish.")
                                            .color(TEXT)
                                            .small(),
                                    )
                                    .wrap(),
                                );
                            });
                        }
                        ui.add_space(S1 / 2.0);
                        let mut blocked: Vec<&str> = Vec::new();
                        for (k, mode) in pools::MODES.iter().enumerate() {
                            let need = checks.as_ref().and_then(|c| c.get(k)).cloned().unwrap_or_default();
                            let mut on = modes.iter().any(|m| m == mode.id);
                            ui.horizontal(|ui| {
                                // A mode the map isn't ready for can't be ticked (only unticked).
                                if ui.add_enabled(need.is_empty() || on, egui::Checkbox::new(&mut on, mode.name)).changed() {
                                    if on {
                                        modes.push(mode.id.to_owned());
                                    } else {
                                        modes.retain(|m| m != mode.id);
                                    }
                                }
                                if checks.is_some() {
                                    if need.is_empty() {
                                        ui.label(RichText::new("✓ ready").color(GOOD).small());
                                    } else {
                                        ui.add(egui::Label::new(RichText::new(pools::needs_text(&need)).color(WARN).small()).wrap());
                                    }
                                }
                            });
                            if on && !need.is_empty() {
                                blocked.push(mode.name);
                            }
                        }
                        if checks.is_none() {
                            ui.label(RichText::new("The saved map couldn't be read to check it.").color(WARN).small());
                        } else {
                            ui.label(RichText::new("Checked on the last saved version. An any-team spawn counts for every team.").color(FAINT).small());
                        }
                        let live = pools.is_some_and(|p| !p.modes(id).is_empty());
                        if live {
                            ui.label(RichText::new("Publishing again replaces the published map and its pools.").color(FAINT).small());
                        }
                        ui.add_space(S1);
                        ui.horizontal(|ui| {
                            let label = if pools_busy { "Publishing…" } else if live { "Publish again" } else { "Publish" };
                            let why = if modes.is_empty() {
                                "Tick at least one gamemode".to_owned()
                            } else {
                                format!("It isn't ready for {}: untick it, or add what it needs in Forge", blocked.join(", "))
                            };
                            if ui
                                .add_enabled(!modes.is_empty() && blocked.is_empty() && !pools_busy, primary(label, 15.0))
                                .on_disabled_hover_text(why)
                                .clicked()
                            {
                                acts.push(Act::Publish { id: id.clone(), modes: modes.clone() });
                            }
                            if live && ui.add_enabled(!pools_busy, danger("Unpublish")).on_hover_text("Take it out of every map pool").clicked() {
                                acts.push(Act::Unpublish(id.clone()));
                            }
                            if ui.add(quiet("Cancel")).clicked() {
                                acts.push(Act::CloseDialog);
                            }
                        });
                    }
                    Dialog::Submit { id, name, description, modes, unsaved, checks, live } => {
                        ui.horizontal(|ui| {
                            ui.label(display(if *live { "Community" } else { "Submit" }, 28.0).color(TEXT));
                            ui.label(display_name(name, 28.0).color(MUTED));
                        });
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Shares the map in the Community list: players open it in Forge and vote on it, and the best ones get published to the official servers. It goes up as you last saved it, under your account's name.",
                                )
                                .color(MUTED)
                                .small(),
                            )
                            .wrap(),
                        );
                        if *unsaved {
                            ui.label(RichText::new("This map has unsaved changes in Forge: save there first to include them.").color(WARN).small());
                        }
                        ui.add_space(S1 / 2.0);
                        ui.label(caps("Description"));
                        ui.add(
                            TextEdit::multiline(description)
                                .desired_width(f32::INFINITY)
                                .desired_rows(3)
                                .char_limit(300)
                                .margin(vec2(12.0, 10.0))
                                .hint_text("What it is, and how it plays (optional)"),
                        );
                        ui.label(caps("Made for"));
                        for (k, mode) in pools::MODES.iter().enumerate() {
                            let need = checks.as_ref().and_then(|c| c.get(k)).cloned().unwrap_or_default();
                            let mut on = modes.iter().any(|m| m == mode.id);
                            ui.horizontal(|ui| {
                                if ui.add_enabled(need.is_empty() || on, egui::Checkbox::new(&mut on, mode.name)).changed() {
                                    if on {
                                        modes.push(mode.id.to_owned());
                                    } else {
                                        modes.retain(|m| m != mode.id);
                                    }
                                }
                                if checks.is_some() && !need.is_empty() {
                                    ui.add(egui::Label::new(RichText::new(pools::needs_text(&need)).color(FAINT).small()).wrap());
                                }
                            });
                        }
                        ui.label(RichText::new("Optional: the gamemodes it suits. Those it isn't ready for can't be ticked.").color(FAINT).small());
                        ui.add_space(S1);
                        ui.horizontal(|ui| {
                            let label = if community_busy { "Sending…" } else if *live { "Update" } else { "Submit" };
                            if ui.add_enabled(!community_busy, primary(label, 15.0)).clicked() {
                                acts.push(Act::Submit { id: id.clone(), description: description.clone(), modes: modes.clone() });
                            }
                            if *live && ui.add_enabled(!community_busy, danger("Withdraw")).on_hover_text("Take it off the community list, with its votes").clicked() {
                                acts.push(Act::Withdraw(id.clone()));
                            }
                            if ui.add(quiet("Cancel")).clicked() {
                                acts.push(Act::CloseDialog);
                            }
                        });
                    }
                    Dialog::VodkaFirstPlay { server, .. } => {
                        ui.label(display("Playing with VODKA", 28.0).color(TEXT));
                        ui.label(RichText::new("GameRoo runs on VODKA, which has a launcher of its own. Here's what happens next:").color(MUTED));
                        ui.add_space(S1 / 2.0);
                        let joins = match server {
                            Some(s) => format!("The game starts and joins {s} by itself."),
                            None => "The game starts.".to_owned(),
                        };
                        let steps = [
                            "GameRoo gets FasterMP ready and opens VODKA's launcher.".to_owned(),
                            "VODKA's launcher pops up: press START there.".to_owned(),
                            joins,
                        ];
                        for (n, step) in steps.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = S2;
                                let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                                let fill = if n == 1 { ACCENT } else { CARD };
                                ui.painter().rect_filled(rect, 0.0, fill);
                                if n != 1 {
                                    ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, LINE_STRONG), egui::StrokeKind::Inside);
                                }
                                let num = if n == 1 { ON_ACCENT } else { TEXT };
                                ui.painter().text(rect.center(), Align2::CENTER_CENTER, (n + 1).to_string(), FontId::new(16.0, FontFamily::Name(DISPLAY.into())), num);
                                let text = RichText::new(step).color(if n == 1 { TEXT } else { MUTED });
                                ui.add(egui::Label::new(if n == 1 { text.strong() } else { text }).wrap());
                            });
                        }
                        ui.add_space(S1 / 2.0);
                        ui.label(RichText::new("VODKA's launcher opens every time you press Play. This note only shows once.").color(FAINT).small());
                        ui.add_space(S1);
                        ui.horizontal(|ui| {
                            if ui.add(primary("Got it, continue", 15.0)).on_hover_text("Enter").clicked() || enter {
                                acts.push(Act::VodkaGo);
                            }
                            if ui.add(quiet("Cancel")).clicked() {
                                acts.push(Act::CloseDialog);
                            }
                        });
                    }
                    Dialog::ServerLog { text } => {
                        ui.set_width(640.0);
                        ui.label(display("Forge server log", 28.0).color(TEXT));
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
                ui.set_min_height(36.0);
                ui.spacing_mut().item_spacing.x = S2;
                ui.label(display("Downloading", T_LABEL).color(ACCENT));
                ui.label(RichText::new(&what).color(TEXT).small());
                let frac = if total == 0 { 1.0 } else { done as f32 / total as f32 };
                ui.add(
                    egui::ProgressBar::new(frac)
                        .fill(ACCENT)
                        .corner_radius(0)
                        .desired_height(6.0)
                        .text(RichText::new(format!("{} / {} KiB", done / 1024, total.div_ceil(1024))).color(MUTED).small()),
                );
            });
        }
        let resp = ui
            .scope_builder(UiBuilder::new().sense(Sense::click()), |ui| {
                ui.style_mut().interaction.selectable_labels = false;
                let hot = ui.response().hovered();
                ui.horizontal(|ui| {
                    ui.set_min_height(40.0);
                    ui.spacing_mut().item_spacing.x = S2;
                    ui.label(caps("Activity"));
                    if busy {
                        ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let said = if self.log_open { "Hide log" } else { "Show log" };
                        ui.label(display(said, 12.0).color(if hot { TEXT } else { MUTED }));
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| match self.log.last() {
                            Some((tone, last)) => {
                                let color = if *tone == Tone::Plain { MUTED } else { tone.color() };
                                ui.add(egui::Label::new(RichText::new(last).color(color).small()).truncate());
                            }
                            None => {
                                ui.label(RichText::new("Nothing yet.").color(FAINT).small());
                            }
                        });
                    });
                });
            })
            .response
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            self.log_open = !self.log_open;
        }
        if self.log_open {
            Frame::new().fill(BG).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::same(12)).show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("activity")
                    .stick_to_bottom(true)
                    .auto_shrink([false, true])
                    .max_height(200.0)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        if self.log.is_empty() {
                            ui.label(RichText::new("What the launcher does shows here.").monospace().color(FAINT));
                        }
                        for (tone, line) in &self.log {
                            ui.add(egui::Label::new(RichText::new(line).monospace().color(tone.color())).wrap());
                        }
                    });
            });
            ui.add_space(S2);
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
        egui::Area::new(Id::unique("gameroo-toast")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -72.0)).show(ctx, |ui| {
            Frame::new().fill(RAISED).stroke(Stroke::new(1.0, LINE_STRONG)).inner_margin(Margin::symmetric(S2 as i8, 12)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = S2;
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

    /// The top bar's account chip: Sign in, or the name. Whether it was clicked.
    fn account_chip(&self, ui: &mut egui::Ui) -> bool {
        let Some(a) = &self.account else { return false };
        let resp = ui
            .scope_builder(UiBuilder::new().sense(Sense::click()), |ui| {
                // A selectable label takes the click for itself: the whole chip is the button.
                ui.style_mut().interaction.selectable_labels = false;
                let line = if a.name().is_some() { LINE_STRONG } else { ACCENT };
                Frame::new().fill(CARD).stroke(Stroke::new(1.0, line)).inner_margin(Margin::symmetric(12, 6)).show(ui, |ui| {
                    ui.spacing_mut().interact_size.y = 20.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = S1;
                        match &a.who {
                            Who::SignedOut => {
                                ui.label(display("Sign in", 14.0).color(ACCENT));
                            }
                            // The top bar lays out right to left: the name first puts the square on its left.
                            Who::Saved(n) => {
                                ui.label(display_name(n, 15.0).color(MUTED));
                                avatar(ui, n, 20.0, FAINT);
                            }
                            Who::SignedIn(me) => {
                                ui.label(display_name(&me.display_name, 15.0).color(TEXT));
                                avatar(ui, &me.display_name, 20.0, ACCENT);
                            }
                        }
                    });
                });
            })
            .response;
        if resp.hovered() || resp.has_focus() {
            ui.painter().rect_stroke(resp.rect, 0.0, Stroke::new(1.0, if resp.has_focus() { ACCENT } else { MUTED }), egui::StrokeKind::Inside);
        }
        let tip = match a.who {
            Who::SignedOut => "Sign in or create a GameRoo account (optional)",
            _ => "Your GameRoo account",
        };
        resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked()
    }

    /// The account panel: Sign in | Create account, or the account itself.
    fn account_panel(&mut self, ctx: &egui::Context) {
        if !self.account_open {
            return;
        }
        let Some(a) = self.account.as_ref() else {
            self.account_open = false;
            return;
        };
        let f = &mut self.form;
        let working = a.busy.filter(|b| *b != Op::Check);
        let mut todo = None;
        let height = (ctx.content_rect().height() - 160.0).max(240.0);
        let modal = egui::Modal::new(Id::unique("gameroo-account"))
            .frame(Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE_STRONG)).inner_margin(Margin::same(S4 as i8)))
            .backdrop_color(Color32::from_black_alpha(170))
            .show(ctx, |ui| {
                ui.set_width(440.0);
                egui::ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = S1;
                    match &a.who {
                        Who::SignedOut => todo = signed_out_form(ui, f, working),
                        Who::Saved(name) => {
                            ui.horizontal(|ui| {
                                avatar(ui, name, 48.0, FAINT);
                                ui.vertical(|ui| {
                                    ui.label(display_name(name, 26.0).color(TEXT));
                                    let said = if a.busy == Some(Op::Check) { "Checking your session…" } else { "The hub can't be reached right now; you're still signed in." };
                                    ui.label(RichText::new(said).color(MUTED).small());
                                });
                            });
                            ui.add_space(S3);
                            if ui.add(danger("Sign out")).clicked() {
                                todo = Some(AccountDo::SignOut);
                            }
                        }
                        Who::SignedIn(me) => todo = signed_in_form(ui, f, me, &a.key, working),
                    }
                });
                ui.add_space(S2);
                ui.horizontal(|ui| {
                    if working.is_some() {
                        ui.spinner();
                        let what = match working {
                            Some(Op::SignIn) => "Signing in…",
                            Some(Op::Register) => "Creating your account…",
                            Some(Op::Rename) => "Saving your name…",
                            Some(Op::Password) => "Changing your password…",
                            Some(Op::Support) => "Opening the payment page…",
                            _ => "Working…",
                        };
                        ui.label(RichText::new(what).color(MUTED).small());
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(quiet("Close")).on_hover_text("Esc").clicked() {
                            todo = Some(AccountDo::Close);
                        }
                    });
                });
            });
        if modal.should_close() {
            todo = Some(AccountDo::Close);
        }
        let Some(todo) = todo else { return };
        let Some(a) = self.account.as_mut() else { return };
        let f = &mut self.form;
        if !matches!(todo, AccountDo::Close | AccountDo::Mode(_)) {
            f.error = None;
            f.done = None;
        }
        match todo {
            AccountDo::SignIn => a.sign_in(f.login.trim().to_owned(), f.password.clone()),
            AccountDo::Register => a.register(f.name.trim().to_owned(), f.email.trim().to_owned(), f.password.clone()),
            AccountDo::Rename => a.rename(f.new_name.trim().to_owned()),
            AccountDo::Password => a.change_password(f.current.clone(), f.new_password.clone()),
            AccountDo::SignOut => a.sign_out(),
            AccountDo::RetryLink => a.retry_link(),
            AccountDo::Supporter => {
                self.account_open = false;
                self.tab = Tab::Supporter;
            }
            AccountDo::Mode(create) => {
                f.create = create;
                f.error = None;
                f.done = None;
                f.focus = true;
            }
            AccountDo::Close => {
                self.account_open = false;
                f.clear_secrets();
                f.password_open = false;
                f.error = None;
                f.done = None;
            }
        }
    }

    /// Enter and Ctrl+1 through Ctrl+5 follow the visible tab order.
    fn keys(&self, ctx: &egui::Context, acts: &mut Vec<Act>, busy: bool, search_left: bool) {
        let mut tab = None;
        ctx.input_mut(|i| {
            for (t, key) in self.visible_tabs().zip([Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5]) {
                if i.consume_key(Modifiers::COMMAND, key) {
                    tab = Some(t);
                }
            }
        });
        if let Some(t) = tab {
            acts.push(Act::Tab(t));
            return;
        }
        if self.dialog.is_some() || self.account_open || busy || search_left {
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
                    // No server yet: the launch says to pick one.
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

/// Signed out: Sign in, or Create account.
fn signed_out_form(ui: &mut egui::Ui, f: &mut AccountForm, working: Option<Op>) -> Option<AccountDo> {
    let mut todo = None;
    ui.label(display("GameRoo account", 30.0).color(TEXT));
    ui.label(RichText::new("Optional: you can play without one.").color(MUTED));
    ui.add_space(S2);
    let row = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = S3;
            for (create, name) in [(false, "Sign in"), (true, "Create account")] {
                let on = f.create == create;
                let r = ui.add(Button::new(display(name, 16.0).color(if on { TEXT } else { MUTED })).frame(false).min_size(vec2(0.0, 40.0)));
                if on {
                    let rect = r.rect;
                    ui.painter().rect_filled(egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 3.0), rect.right_bottom()), 0.0, ACCENT);
                }
                if r.clicked() && !on {
                    todo = Some(AccountDo::Mode(create));
                }
            }
        })
        .response
        .rect;
    ui.painter().hline(row.left()..=ui.max_rect().right(), row.bottom(), Stroke::new(1.0, LINE));
    ui.add_space(S2);
    let busy = working.is_some();
    let mut focus = std::mem::take(&mut f.focus);
    let mut entered = false;
    let hub_error = f.error.as_ref().map(|(field, m)| (field.clone(), m.clone()));
    if f.create {
        let problems = account::register_problems(&f.name, &f.email, &f.password, &f.confirm);
        let says = |field: &str| problems.iter().find(|(p, _)| *p == field).map(|(_, m)| m.clone());
        let (_, e) = form_field(ui, "Display name", &mut f.name, "3 to 20 letters, digits, spaces, _ - .", false, None, &mut focus);
        entered |= e;
        problem(ui, says("display_name").as_deref().or(f.error_for(&["display_name"])));
        let (_, e) = form_field(ui, "Email", &mut f.email, "you@example.com", false, None, &mut false);
        entered |= e;
        problem(ui, says("email").as_deref().or(f.error_for(&["email"])));
        ui.label(RichText::new("Only for your account: never shown to other players.").color(FAINT).small());
        let (_, e) = form_field(ui, "Password", &mut f.password, "At least 10 characters", !f.show, Some(&mut f.show), &mut false);
        entered |= e;
        problem(ui, says("password").as_deref().or(f.error_for(&["password"])));
        let (_, e) = form_field(ui, "Confirm password", &mut f.confirm, "The same again", !f.show, None, &mut false);
        entered |= e;
        problem(ui, says("confirm").as_deref());
        let ready = account::register_ready(&f.name, &f.email, &f.password, &f.confirm);
        general_error(ui, &hub_error, &["display_name", "email", "password"]);
        ui.add_space(S1);
        let go = ui
            .vertical_centered(|ui| ui.add_enabled(ready && !busy, primary("Create account", 18.0).min_size(vec2(ui.available_width(), 48.0))))
            .inner
            .on_hover_text("Enter");
        if (go.clicked() || entered) && ready && !busy {
            todo = Some(AccountDo::Register);
        }
    } else {
        let (_, e) = form_field(ui, "Email or display name", &mut f.login, "", false, None, &mut focus);
        entered |= e;
        let (_, e) = form_field(ui, "Password", &mut f.password, "", !f.show, Some(&mut f.show), &mut false);
        entered |= e;
        general_error(ui, &hub_error, &[]);
        let ready = !f.login.trim().is_empty() && !f.password.is_empty();
        ui.add_space(S1);
        let go = ui
            .vertical_centered(|ui| ui.add_enabled(ready && !busy, primary("Sign in", 18.0).min_size(vec2(ui.available_width(), 48.0))))
            .inner
            .on_hover_text("Enter");
        if (go.clicked() || entered) && ready && !busy {
            todo = Some(AccountDo::SignIn);
        }
        ui.label(RichText::new("Forgot your password? Reset it from the sign-in section of the GameRoo website.").color(FAINT).small());
    }
    todo
}


/// `n` with thousands apart: 5,000.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The hub's error that isn't about one of `fields` (they show it themselves).
fn general_error(ui: &mut egui::Ui, error: &Option<(Option<String>, String)>, fields: &[&str]) {
    if let Some((field, m)) = error
        && !field.as_deref().is_some_and(|f| fields.contains(&f))
    {
        let r = Frame::new().fill(BAD_BG).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin { left: 16, right: 12, top: 10, bottom: 10 }).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(m).color(TEXT)).wrap());
        });
        edge(ui, r.response.rect, 3.0, BAD);
    }
}

/// Signed in: who, the FasterMP key, the name, the password, Sign out.
fn signed_in_form(ui: &mut egui::Ui, f: &mut AccountForm, me: &account::Me, key: &KeyLink, working: Option<Op>) -> Option<AccountDo> {
    let mut todo = None;
    let busy = working.is_some();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = S2;
        avatar(ui, &me.display_name, 52.0, ACCENT);
        ui.vertical(|ui| {
            ui.label(display_name(&me.display_name, 28.0).color(TEXT));
            ui.label(RichText::new(&me.email).color(MUTED).small());
            if let Some(tier) = me.tier_text() {
                ui.label(RichText::new(tier).color(ACCENT).small()).on_hover_text("A tier every 10 levels, and one for each time you support GameRoo. On a full server, higher tiers are let in first.");
            }
            let pcs = match me.linked_keys.len() {
                0 => "no linked PCs".to_owned(),
                1 => "1 linked PC".to_owned(),
                n => format!("{n} linked PCs"),
            };
            let joined = if me.created > 0 { format!("Joined {} · ", store::ago(store::now_ms(), me.created * 1000)) } else { String::new() };
            ui.label(RichText::new(format!("{joined}{pcs}")).color(FAINT).small());
        });
    });
    if let Some(done) = &f.done {
        ui.horizontal(|ui| {
            dot(ui, GOOD);
            ui.add(egui::Label::new(RichText::new(done).color(GOOD).small()).wrap());
        });
    }
    ui.add_space(S2);
    card(ui, |ui| {
        ui.label(caps("FasterMP key"));
        ui.add_space(2.0);
        let (color, said) = match key {
            KeyLink::Linked => (GOOD, "Linked: game servers can show your display name.".to_owned()),
            KeyLink::Linking | KeyLink::Unknown => (WARN, "Linking your FasterMP key…".to_owned()),
            KeyLink::NoKey => (FAINT, "No FasterMP key on this PC yet. It is made the first time you play online, and linked at the next start.".to_owned()),
            KeyLink::Failed(e) => (BAD, format!("Not linked: {e}")),
        };
        ui.horizontal(|ui| {
            dot(ui, color);
            ui.add(egui::Label::new(RichText::new(said).color(TEXT).small()).wrap());
        });
        if matches!(key, KeyLink::Failed(_)) && ui.add(ghost("Try again")).clicked() {
            todo = Some(AccountDo::RetryLink);
        }
    });
    if me.supporter.is_some() {
        ui.add_space(S2);
        card(ui, |ui| {
            ui.label(caps("Supporter"));
            ui.add_space(2.0);
            let said = match me.supporter_tiers {
                0 => "Support GameRoo so we can add servers, gamemodes and features, and move up the queue when a server is full.".to_owned(),
                1 => "You have 1 supporter tier: it moves you up the queue when a server is full. Thank you!".to_owned(),
                n => format!("You have {n} supporter tiers: they move you up the queue when a server is full. Thank you!"),
            };
            ui.add(egui::Label::new(RichText::new(said).color(TEXT).small()).wrap());
            if ui.add(ghost("Open the Supporter tab")).clicked() {
                todo = Some(AccountDo::Supporter);
            }
        });
    }
    ui.add_space(S3);
    let mut focus = std::mem::take(&mut f.focus);
    let mut entered = false;
    if !std::mem::replace(&mut f.name_filled, true) {
        f.new_name = me.display_name.clone();
    }
    ui.label(caps("Display name"));
    let name_problem = Some(f.new_name.as_str()).filter(|n| !n.trim().is_empty()).and_then(|n| gameroo_channel::account::check_display_name(n).err());
    ui.horizontal(|ui| {
        let r = ui.add(TextEdit::singleline(&mut f.new_name).desired_width(ui.available_width() - 90.0).margin(vec2(12.0, 10.0)));
        // Opening Change password focuses its first field instead.
        if !f.password_open && std::mem::take(&mut focus) {
            r.request_focus();
        }
        let changed = f.new_name.trim() != me.display_name && !f.new_name.trim().is_empty() && name_problem.is_none();
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if (ui.add_enabled(changed && !busy, ghost("Save")).clicked() || enter) && changed && !busy {
            todo = Some(AccountDo::Rename);
        }
    });
    problem(ui, name_problem.as_deref().or(f.error_for(&["display_name"])));
    ui.add_space(S3);
    if f.password_open {
        card(ui, |ui| {
            ui.label(caps("Change password"));
            ui.add_space(2.0);
            let new_problem = account::new_password_problem(&f.new_password, &me.email, &me.display_name);
            let mut first = std::mem::take(&mut focus);
            let (_, e) = form_field(ui, "Current password", &mut f.current, "", !f.show, Some(&mut f.show), &mut first);
            entered |= e;
            problem(ui, f.error_for(&["current"]));
            let (_, e) = form_field(ui, "New password", &mut f.new_password, "At least 10 characters", !f.show, None, &mut false);
            entered |= e;
            problem(ui, new_problem.as_deref().or(f.error_for(&["new"])));
            let (_, e) = form_field(ui, "Confirm new password", &mut f.new_confirm, "", !f.show, None, &mut false);
            entered |= e;
            let mismatch = !f.new_confirm.is_empty() && f.new_confirm != f.new_password;
            problem(ui, mismatch.then_some("The passwords don't match."));
            let ready = !f.current.is_empty() && !f.new_password.is_empty() && new_problem.is_none() && f.new_confirm == f.new_password;
            general_error(ui, &f.error, &["display_name", "current", "new"]);
            ui.label(RichText::new("Your other devices are signed out.").color(FAINT).small());
            ui.add_space(S1 / 2.0);
            ui.horizontal(|ui| {
                let go = ui.add_enabled(ready && !busy, primary("Save password", 15.0)).on_hover_text("Enter");
                if (go.clicked() || entered) && ready && !busy {
                    todo = Some(AccountDo::Password);
                }
                if ui.add_enabled(!busy, quiet("Cancel")).clicked() {
                    f.password_open = false;
                    f.clear_secrets();
                    f.error = None;
                }
            });
        });
    } else {
        general_error(ui, &f.error, &["display_name", "current", "new"]);
        ui.horizontal(|ui| {
            ui.label(caps("Password"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add_enabled(!busy, ghost("Change password…")).clicked() {
                    f.password_open = true;
                    f.focus = true;
                    f.done = None;
                    f.error = None;
                }
            });
        });
    }
    rule(ui);
    ui.add_space(S1);
    if ui.add(danger("Sign out")).clicked() {
        todo = Some(AccountDo::SignOut);
    }
    todo
}

/// A tab in the top bar: its name, and a thick accent line under the one shown.
fn tab_button(ui: &mut egui::Ui, name: &str, active: bool) -> egui::Response {
    let galley = |ui: &egui::Ui, color: Color32| {
        let text: egui::WidgetText = display(name, 17.0).color(color).into();
        text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, TextStyle::Button)
    };
    let width = galley(ui, TEXT).size().x;
    let pad = if ui.max_rect().width() < 1100.0 { S1 } else { S2 };
    let (rect, resp) = ui.allocate_exact_size(vec2(width + 2.0 * pad + 4.0, TOP_BAR), Sense::click());
    let hot = resp.hovered();
    let color = if active {
        TEXT
    } else if hot {
        Color32::from_rgb(0xc4, 0xc3, 0xc0)
    } else {
        MUTED
    };
    let g = galley(ui, color);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, color);
    let under = |height: f32| egui::Rect::from_min_max(egui::pos2(rect.left() + pad, rect.bottom() - height), egui::pos2(rect.right() - pad, rect.bottom()));
    if active {
        ui.painter().rect_filled(under(4.0), 0.0, ACCENT);
    } else if hot {
        ui.painter().rect_filled(under(2.0), 0.0, LINE_STRONG);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A line of the accent (or a tone) down the left of `rect`.
fn accent_edge(ui: &egui::Ui, rect: egui::Rect, width: f32) {
    edge(ui, rect, width, ACCENT);
}

fn edge(ui: &egui::Ui, rect: egui::Rect, width: f32, color: Color32) {
    ui.painter().rect_filled(egui::Rect::from_min_size(rect.min, vec2(width, rect.height())), 0.0, color);
}

/// A message across the page: the line of colour on its left says how much
/// it matters, the rest stays quiet.
fn strip(ui: &mut egui::Ui, tone: Color32, fill: Color32, add: impl FnOnce(&mut egui::Ui)) {
    let r = Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, LINE))
        .inner_margin(Margin { left: 20, right: 12, top: 8, bottom: 8 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(28.0);
            add(ui);
        })
        .response;
    edge(ui, r.rect, 3.0, tone);
}

/// A card for a list that has nothing to show yet: loading, empty, offline.
fn state_panel(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    Frame::new().fill(CARD).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(S4 as i8, S5 as i8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            add(ui);
        });
    });
}

/// One half of a two-way switch (Maps | Trash).
fn segment(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let b = Button::new(display(text, 13.0).color(if on { ON_ACCENT } else { MUTED }))
        .fill(if on { ACCENT } else { CARD })
        .stroke(Stroke::new(1.0, if on { ACCENT } else { LINE_STRONG }))
        .corner_radius(0)
        .min_size(vec2(84.0, 36.0));
    ui.add(b)
}

/// A vote arrow: a triangle up or down, filled when it is the player's vote.
fn vote_arrow(ui: &mut egui::Ui, up: bool, on: bool, enabled: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 24.0), if enabled { Sense::click() } else { Sense::hover() });
    let color = match (on, up, enabled && resp.hovered()) {
        (true, true, _) => GOOD,
        (true, false, _) => BAD,
        (false, _, true) => TEXT,
        (false, _, false) if enabled => MUTED,
        _ => FAINT,
    };
    if enabled && resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, CARD_HOVER);
    }
    let c = rect.center();
    let (w, h) = (9.0, 7.0);
    let pts = if up {
        vec![egui::pos2(c.x, c.y - h), egui::pos2(c.x + w, c.y + h), egui::pos2(c.x - w, c.y + h)]
    } else {
        vec![egui::pos2(c.x - w, c.y - h), egui::pos2(c.x + w, c.y - h), egui::pos2(c.x, c.y + h)]
    };
    let shape = if on { egui::Shape::convex_polygon(pts, color, Stroke::NONE) } else { egui::Shape::closed_line(pts, Stroke::new(1.5, color)) };
    ui.painter().add(shape);
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// How many are in, of how many: the number large, the most beside it.
fn players(ui: &mut egui::Ui, n: usize, most: u32, size: f32) {
    use egui::text::{LayoutJob, TextFormat};
    let face = |s: f32| FontId::new(s, FontFamily::Name(DISPLAY.into()));
    let mut job = LayoutJob::default();
    job.append(&n.to_string(), 0.0, TextFormat { font_id: face(size), color: TEXT, ..Default::default() });
    job.append(&format!("/{most}"), 4.0, TextFormat { font_id: face(size * 0.5), color: MUTED, ..Default::default() });
    ui.allocate_ui_with_layout(vec2(120.0, size + 20.0), Layout::top_down(Align::Max), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.label(job);
        ui.label(display("Players", 11.0).color(FAINT));
    });
}

/// The player's ping to a server: signal bars (green under 80 ms, yellow
/// under 150, red beyond) and the time; "—" while measuring or unanswered.
fn ping(ui: &mut egui::Ui, p: Ping) {
    let bars = p.bars();
    let color = match bars {
        Some(3) => GOOD,
        Some(2) => ACCENT,
        Some(_) => BAD,
        None => FAINT,
    };
    let tip = match p {
        Ping::Measuring => "Measuring your ping to this server…".to_owned(),
        Ping::Ms(_) => format!("Your ping to this server: {}, the round trip to its game port", p.text()),
        Ping::Unreachable => "No answer to a ping: the server's port may be blocked or down. Its status comes from the GameRoo hub.".to_owned(),
    };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(vec2(13.0, 11.0), Sense::hover());
        for i in 0..3u8 {
            let h = 5.0 + 3.0 * f32::from(i);
            let x = rect.left() + 5.0 * f32::from(i);
            let bar = egui::Rect::from_min_max(egui::pos2(x, rect.bottom() - h), egui::pos2(x + 3.0, rect.bottom()));
            ui.painter().rect_filled(bar, 0.0, if bars.is_some_and(|n| i < n) { color } else { LINE_STRONG });
        }
        ui.label(display(&p.text(), 13.0).color(if bars.is_some() { color } else { MUTED }));
    })
    .response
    .on_hover_text(tip);
}

/// Draws the player's eye to the launcher: its taskbar button flashes, with the system's sound.
fn attention(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
    #[cfg(windows)]
    // SAFETY: MessageBeep takes a sound type and touches nothing of ours.
    unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::MessageBeep(0x40);
    }
}

/// Seconds as m:ss.
fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The wait for a full server: the place, the tier it goes by, a guess at
/// the wait, and Leave; once a slot is held, the time left to join.
/// `prompt`: the player joins with a button (the game was running).
fn queue_panel(ui: &mut egui::Ui, w: &Waiter, prompt: bool, busy: bool, acts: &mut Vec<Act>) {
    let ready = w.ready;
    Frame::new().fill(CARD).stroke(Stroke::new(1.0, if ready { GOOD } else { ACCENT })).inner_margin(Margin::same(S3 as i8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let left = (ui.available_width() - 200.0).max(240.0);
            ui.vertical(|ui| {
                ui.set_width(left);
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.label(display(if ready { "Your spot is ready" } else { "In the queue" }, 12.0).color(if ready { GOOD } else { ACCENT }));
                ui.label(display_name(&w.card.name, 26.0).color(TEXT));
                match &w.place {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new("Taking a place in the queue…").color(MUTED));
                        });
                    }
                    Some(_) if ready => {
                        let left = w.left().map(|l| format!(" It is held for {} more.", clock(l))).unwrap_or_default();
                        let said = if prompt { "The game is already running: press Join now to go there." } else { "Starting the game and joining." };
                        ui.add(egui::Label::new(RichText::new(format!("{said}{left}")).color(MUTED)).wrap());
                    }
                    Some(p) => {
                        ui.label(display(&format!("Position {} of {}", p.position, p.of.max(p.position)), 20.0).color(TEXT));
                        let wait = queue::wait_text(p.eta).unwrap_or_else(|| "wait not known yet".to_owned());
                        let rank = if p.guest { "Guest".to_owned() } else { format!("Tier {} priority", p.tier) };
                        ui.label(RichText::new(format!("{rank}  ·  {wait}  ·  waiting {}", clock(w.since.elapsed().as_secs()))).color(MUTED));
                        let tip = if p.guest {
                            "Guests go after every signed-in player. Sign in with a GameRoo account to move up."
                        } else {
                            "Higher tiers go first. You earn a tier every 10 levels, and one each time you support GameRoo (Supporter tab). Keep the launcher open to keep your place."
                        };
                        ui.add(egui::Label::new(RichText::new(tip).color(FAINT).small()).wrap());
                    }
                }
                if let Some(t) = &w.trouble {
                    ui.add(egui::Label::new(RichText::new(format!("Asking the hub again… ({t})")).color(WARN).small()).wrap());
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = S2;
                if ready && prompt {
                    if ui.add_enabled(!busy, primary("Join now", 18.0).min_size(vec2(150.0, 48.0))).clicked() {
                        acts.push(Act::QueueJoin);
                    }
                }
                let leave = if ready { "Give up spot" } else { "Leave queue" };
                if ui.add(ghost(leave)).on_hover_text("Gives up your place in this queue").clicked() {
                    acts.push(Act::QueueLeave);
                }
            });
        });
    });
}

/// One official server: what it is, whether it is up, and Play. `featured`:
/// the server played last, first and larger.
/// `waiting`: the player has a place in this server's queue.
fn server_card(ui: &mut egui::Ui, c: &Card, featured: bool, busy: bool, waiting: bool, acts: &mut Vec<Act>) {
    let (color, status) = match c.status {
        Status::Online => (GOOD, "Online"),
        Status::Offline => (BAD, "Offline"),
        Status::Unknown => (FAINT, "Status unknown"),
    };
    ui.push_id(&c.key, |ui| {
        ui.scope_builder(UiBuilder::new().sense(Sense::hover()), |ui| {
            let hot = ui.response().contains_pointer();
            let pad = if featured { S4 } else { S3 };
            let r = Frame::new()
                .fill(if hot { CARD_HOVER } else { CARD })
                .stroke(Stroke::new(1.0, if hot || featured { LINE_STRONG } else { LINE }))
                .inner_margin(Margin {
                    left: (pad + if featured { 4.0 } else { 0.0 }) as i8,
                    right: pad as i8,
                    top: (pad - 4.0) as i8,
                    bottom: (pad - 4.0) as i8,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let right = if featured { 340.0 } else { 310.0 };
                        let left = (ui.available_width() - right).max(240.0);
                        ui.vertical(|ui| {
                            ui.set_width(left);
                            ui.spacing_mut().item_spacing.y = 6.0;
                            if featured {
                                ui.label(display("Last played", 12.0).color(ACCENT));
                            }
                            ui.label(display_name(&c.name, if featured { 34.0 } else { 26.0 }).color(TEXT));
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = S1;
                                dot(ui, color);
                                ui.label(display(status, 13.0).color(if c.status == Status::Unknown { MUTED } else { color }));
                                if let Some(r) = &c.region {
                                    ui.label(RichText::new("·").color(FAINT));
                                    ui.label(display(r, 13.0).color(MUTED));
                                }
                                ui.label(RichText::new("·").color(FAINT));
                                ping(ui, c.ping);
                            });
                            if !c.description.is_empty() {
                                ui.add(egui::Label::new(RichText::new(&c.description).color(MUTED)).wrap());
                            }
                            if !c.tags.is_empty() {
                                let tags: Vec<String> = c.tags.iter().take(6).map(|t| t.to_uppercase()).collect();
                                ui.add(egui::Label::new(display(&tags.join("   "), 11.0).color(FAINT)).wrap());
                            }
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = S4;
                            let size = if featured { vec2(184.0, 60.0) } else { vec2(150.0, 52.0) };
                            // A full server, or one others wait for, is joined by its queue.
                            let queued = c.status == Status::Online && queue::needed(c);
                            let (label, tip) = match (waiting, queued) {
                                (true, _) => ("In queue", "You have a place in this server's queue: the game starts when it's your turn".to_owned()),
                                (_, true) => ("Join queue", format!("{} is full. Wait in its queue here: the launcher starts the game and joins when it's your turn", c.name)),
                                _ => ("Play", format!("Installs or updates FasterMP, starts the game and joins {}", c.join)),
                            };
                            let text = if featured { 24.0 } else { 20.0 };
                            let play = ui
                                .add_enabled(!busy && !waiting, primary(label, if label == "Play" { text } else { text - 4.0 }).min_size(size))
                                .on_hover_text(tip.as_str())
                                .on_disabled_hover_text(if waiting { tip.as_str() } else { "Working…" });
                            if play.clicked() {
                                acts.push(Act::PlayServer(c.clone()));
                            }
                            if let Some((n, most)) = c.players {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    players(ui, n, most, if featured { 38.0 } else { 32.0 });
                                    if c.queued > 0 {
                                        ui.with_layout(Layout::top_down(Align::Max), |ui| {
                                            ui.label(display(&format!("{} in queue", c.queued), 11.0).color(ACCENT));
                                        });
                                    }
                                });
                            }
                        });
                    });
                });
            if featured {
                accent_edge(ui, r.response.rect, 4.0);
            }
        });
    });
}

fn confirm(ui: &mut egui::Ui, label: &str, ok: bool, locked: bool, enter: bool) -> bool {
    let mut go = false;
    ui.add_space(S1);
    ui.horizontal(|ui| {
        go = ui
            .add_enabled(ok && !locked, primary(label, 15.0))
            .on_disabled_hover_text(if locked { READ_ONLY } else { "Give it a valid name first" })
            .clicked();
    });
    go || (enter && ok && !locked)
}

fn cancel(ui: &mut egui::Ui) -> bool {
    ui.add(quiet("Close")).clicked()
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.poll_server(&ctx);
        self.poll_hub(&ctx);
        self.poll_runners(&ctx);
        self.poll_account(&ctx);
        self.poll_queue(&ctx);
        self.poll_pools(&ctx);
        self.poll_community(&ctx);
        if let Some(r) = ctx.input(|i| i.viewport().inner_rect) {
            self.size = Some([r.width(), r.height()]);
        }
        // Once, when the screen is known: a window bigger than it is brought inside.
        if !self.fitted
            && let (Some(r), Some(screen)) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().monitor_size))
        {
            self.fitted = true;
            let (maximized, full) = ctx.input(|i| (i.viewport().maximized == Some(true), i.viewport().fullscreen == Some(true)));
            if !maximized
                && !full
                && let Some([w, h]) = fit([r.width(), r.height()], [screen.x, screen.y])
            {
                // Smaller than the least size on a very small screen: fitting matters more.
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(vec2(w.min(MIN_SIZE[0]), h.min(MIN_SIZE[1]))));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(vec2(w, h)));
                let at = egui::pos2(((screen.x - w) / 2.0).max(0.0), ((screen.y - SCREEN_ROOM[1] - h) / 2.0).max(0.0));
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(at));
            }
        }
        if !self.tab_shown(self.tab) {
            self.tab = Tab::Play;
        }
        let busy = self.task.is_some();
        // Enter in a dialog confirms it; read before the dialog's field takes it.
        let enter = ctx.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
        let mut acts = Vec::new();
        let mut search_left = false;
        egui::Panel::top("top")
            .resizable(false)
            .exact_size(TOP_BAR)
            .frame(Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(S3 as i8, 0)))
            .show(ui, |ui| self.top_bar(ui, &mut acts));
        egui::Panel::bottom("activity")
            .resizable(false)
            .frame(Frame::new().fill(PANEL).stroke(Stroke::new(1.0, LINE)).inner_margin(Margin::symmetric(S3 as i8, 0)))
            .show(ui, |ui| self.activity(ui, busy));
        egui::CentralPanel::default().frame(Frame::new().fill(BG)).show(ui, |ui| match self.tab {
            // The map list scrolls by itself, under the library's heading.
            Tab::Forge => {
                ui.add_space(S4);
                page(ui, |ui| {
                    self.update_banner(ui, &mut acts, busy);
                    self.banner(ui);
                    search_left = self.forge_tab(ui, &mut acts, busy);
                });
            }
            tab => {
                egui::ScrollArea::vertical().id_salt(tab.name()).auto_shrink([false, false]).show(ui, |ui| {
                    ui.add_space(S4);
                    page(ui, |ui| {
                        self.update_banner(ui, &mut acts, busy);
                        self.banner(ui);
                        match tab {
                            Tab::Play => self.play_tab(ui, &mut acts, busy),
                            Tab::Addons => {
                                if let Some(hub) = &self.hub {
                                    self.addons.show(ui, &hub.url, &mut acts);
                                }
                            }
                            Tab::Supporter => self.supporter_tab(ui, &mut acts),
                            _ => self.settings_tab(ui, &mut acts, busy),
                        }
                        ui.add_space(S4);
                    });
                });
            }
        });
        self.dialog(&ctx, &mut acts, enter);
        self.account_panel(&ctx);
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
        if let Some(w) = self.queue.take() {
            w.close();
        }
        // Forge saves, then the server it runs on stops.
        self.forge.server.stop_blocking(Duration::from_secs(3));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addons_is_a_saved_tab() {
        assert_eq!(Tab::from(Some("addons")), Tab::Addons);
        for tab in Tab::ALL {
            assert_eq!(Tab::from(Some(tab.name())), tab);
        }
    }

    #[test]
    fn a_payment_pages_long_address_is_a_web_page() {
        let long = format!("https://checkout.example/c/pay/cs_live_abc#{}", "fid%2F".repeat(80));
        assert!(long.len() > 400);
        assert!(web_page(&long));
        assert!(web_page("http://127.0.0.1:8080/supporter/thanks"));
        assert!(!web_page("file:///C:/Windows/notepad.exe"));
        assert!(!web_page("https://a.example/ b"));
        assert!(!web_page("https://a.example/\" & calc"));
        assert!(!web_page(&format!("https://a.example/{}", "a".repeat(2000))));
    }

    #[test]
    fn the_window_icon_is_the_launchers_icon() {
        let icon = window_icon(include_bytes!("../assets/gameroo.ico"), 64).expect("a 64 px bitmap");
        assert_eq!((icon.width, icon.height, icon.rgba.len()), (64, 64, 64 * 64 * 4));
        // Yellow at the corner, top-down and opaque.
        assert_eq!(&icon.rgba[..4], &[0xff, 0xcb, 0x1f, 0xff]);
        assert!(window_icon(include_bytes!("../assets/gameroo.ico"), 65).is_none());
        assert!(window_icon(b"not an icon", 64).is_none());
    }
    #[test]
    fn a_saved_size_smaller_than_the_window_may_be_is_not_used() {
        assert_eq!(window_size(None), DEFAULT_SIZE);
        // An older launcher's 720 x 640.
        assert_eq!(window_size(Some([720.0, 640.0])), DEFAULT_SIZE);
        assert_eq!(window_size(Some([1400.0, 600.0])), DEFAULT_SIZE);
        assert_eq!(window_size(Some([f32::NAN, 900.0])), DEFAULT_SIZE);
        assert_eq!(window_size(Some(MIN_SIZE)), MIN_SIZE);
        assert_eq!(window_size(Some([1300.0, 820.0])), [1300.0, 820.0]);
        assert_eq!(window_size(Some([9000.0, 9000.0])), [4000.0, 3000.0]);
        // On the screen: one that fits is left alone; one too big is brought inside,
        // keeping room for its frame and the taskbar.
        assert_eq!(fit(DEFAULT_SIZE, [1920.0, 1080.0]), None);
        assert_eq!(fit([1180.0, 1000.0], [1280.0, 1037.0]), Some([1180.0, 933.0]));
        assert_eq!(fit(DEFAULT_SIZE, [1366.0, 768.0]), Some([1180.0, 664.0]));
        assert_eq!(fit([4000.0, 3000.0], [1920.0, 1080.0]), Some([1896.0, 976.0]));
    }

    #[test]
    fn play_with_the_game_running_says_what_happened() {
        let (tone, said) = running_message(&Launched::JoinedInGame("1.2.3.4:30120".into()), Some("GameRoo US #1"));
        assert_eq!((tone, said.as_str()), (Tone::Good, "The game is already running: joining GameRoo US #1 in game."));
        assert_eq!(running_message(&Launched::JoinedInGame("1.2.3.4:30120".into()), None).1, "The game is already running: joining 1.2.3.4:30120 in game.");
        assert_eq!(running_message(&Launched::CloseToUpdate, None), (Tone::Warn, CLOSE_TO_UPDATE.to_owned()));
        assert!(running_message(&Launched::AlreadyRunning(None), None).1.starts_with("The game is already running"));
    }
}