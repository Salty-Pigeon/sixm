//! Public listings only. The browser handles accounts, purchases and downloads.
use super::{
    ACCENT, Act, Align, Layout, MUTED, RichText, S1, S2, S3, T_HEADING, T_HERO, T_LABEL, TEXT,
    TextEdit, WARN, card, display, display_name, egui, ghost, notice, primary,
};
use crate::hub::fetch;
use serde::Deserialize;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
struct Listing {
    id: u64,
    title: String,
    summary: String,
    category: String,
    by: String,
    price: u64,
}

impl Listing {
    fn matches(&self, query: &str) -> bool {
        query.is_empty()
            || [&self.title, &self.summary, &self.category, &self.by]
                .iter()
                .any(|v| v.to_lowercase().contains(query))
    }

    fn price(&self) -> String {
        if self.price == 0 {
            "Free".into()
        } else {
            format!("USD ${}.{:02}", self.price / 100, self.price % 100)
        }
    }
}

#[derive(Deserialize)]
struct Page {
    addons: Vec<Listing>,
}

#[derive(Default)]
pub(super) struct Catalog {
    query: String,
    page: Option<Page>,
    pending: Option<Receiver<Result<Page, String>>>,
    error: Option<String>,
    checked: Option<Instant>,
}

fn link(hub: &str, route: &str) -> Act {
    // The browser carries the fragment through the hub's marketplace redirect.
    Act::OpenUrl(format!("{hub}/addons?from=launcher#/{route}"))
}

impl Catalog {
    fn refresh(&mut self, ui: &egui::Ui, hub: &str) {
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        self.error = None;
        let ctx = ui.ctx().clone();
        let hub = hub.to_owned();
        std::thread::spawn(move || {
            let result =
                fetch::get(&hub, "v1/market/addons", fetch::TEXT_LIMIT).and_then(|bytes| {
                    serde_json::from_slice(&bytes)
                        .map_err(|_| "Invalid catalog response".to_owned())
                });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.error = Some("Catalog request interrupted".into())
            }
            Ok(Err(e)) => self.error = Some(e),
            Ok(Ok(page)) => self.page = Some(page),
        }
        self.pending = None;
        self.checked = Some(Instant::now());
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, hub: &str, acts: &mut Vec<Act>) {
        self.poll();
        if self.pending.is_none()
            && self
                .checked
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(300))
        {
            self.refresh(ui, hub);
        }
        ui.label(display("Marketplace", T_LABEL).color(ACCENT));
        ui.horizontal(|ui| {
            ui.label(display("Addons", T_HERO).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(primary("Open marketplace", 14.0)).clicked() {
                    acts.push(link(hub, ""));
                }
                if ui
                    .add_enabled(self.pending.is_none(), ghost("Refresh"))
                    .clicked()
                {
                    self.refresh(ui, hub);
                }
            });
        });
        ui.label(RichText::new("Browse community addons for servers. Listing details, purchases and downloads open in your browser.").color(MUTED));
        ui.add_space(S2);
        ui.horizontal_wrapped(|ui| {
            for (label, route) in [
                ("My purchases", "account/purchases"),
                ("My listings", "sell"),
                ("List an addon", "edit/new"),
                ("Requests", "requests"),
            ] {
                if ui.add(ghost(label)).clicked() {
                    acts.push(link(hub, route));
                }
            }
        });
        ui.add_space(S3);
        if self.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Refreshing addons...");
            });
        }
        if let Some(e) = &self.error {
            let note = if self.page.is_some() {
                "Showing the last results."
            } else {
                "Try Refresh or open the marketplace."
            };
            notice(
                ui,
                WARN,
                &format!("Could not load addons. {note} ({e})"),
                None,
            );
        }
        let Some(page) = &self.page else { return };
        if page.addons.is_empty() {
            card(ui, |ui| {
                ui.label(display("No addons listed yet", T_HEADING).color(TEXT));
                ui.label(
                    RichText::new(
                        "Have an idea for a map, vehicle or script? Ask a creator to make it.",
                    )
                    .color(MUTED),
                );
                ui.add_space(S1);
                if ui.add(ghost("Post a request")).clicked() {
                    acts.push(link(hub, "new-request"));
                }
            });
            return;
        }
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.query)
                    .hint_text("Search by name, category or creator")
                    .desired_width(420.0),
            );
            if !self.query.is_empty() && ui.add(ghost("Clear")).clicked() {
                self.query.clear();
            }
        });
        if page.addons.len() == 200 {
            ui.label(
                RichText::new(
                    "Searching the newest 200 listings. Open the marketplace for the full catalog.",
                )
                .color(MUTED),
            );
        }
        let query = self.query.trim().to_lowercase();
        let mut found = false;
        for item in page.addons.iter().filter(|item| item.matches(&query)) {
            found = true;
            ui.add_space(S2);
            ui.push_id(item.id, |ui| {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(display(&item.category, T_LABEL).color(ACCENT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(display(&item.price(), 16.0).color(TEXT));
                        });
                    });
                    ui.add(
                        egui::Label::new(display_name(&item.title, T_HEADING).color(TEXT)).wrap(),
                    );
                    ui.add(egui::Label::new(RichText::new(&item.summary).color(MUTED)).wrap());
                    ui.add_space(S1);
                    ui.horizontal(|ui| {
                        if ui.add(ghost("View listing")).clicked() {
                            acts.push(link(hub, &format!("addon/{}", item.id)));
                        }
                        ui.label(RichText::new(format!("by {}", item.by)).color(MUTED));
                    });
                })
            });
        }
        if !found {
            ui.add_space(S2);
            ui.label("No matching addons. Try a different search.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addons_fits_the_small_window_and_has_a_shortcut() {
        use super::super::{App, MIN_SIZE, Profile, TOP_BAR, Tab, fonts, page, style};
        use crate::hub::{
            account::{Account, Who},
            worker::Hub,
        };
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let profile = Profile {
            hub: Some("disabled".into()),
            ..Default::default()
        };
        let mut app = App::new(dir.into(), dir.join("settings.json"), profile);
        assert!(!app.tab_shown(Tab::Addons));
        let base = "https://hub.example";
        app.hub = Some(Hub::new(
            base.into(),
            "stable".into(),
            dir.into(),
            dir.join("launcher.exe"),
        ));
        let mut account = Account::new(base.into(), dir.join("session"), dir.join("key"));
        account.who = Who::Saved("W".repeat(20));
        app.account = Some(account);
        assert_eq!(app.visible_tabs().nth(2), Some(Tab::Addons));
        let ctx = egui::Context::default();
        fonts(&ctx);
        style(&ctx);
        let mut acts = vec![];
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, MIN_SIZE.into()));
        input.events.push(egui::Event::Key {
            key: egui::Key::Num3,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        });
        app.addons.checked = Some(Instant::now());
        app.addons.page = Some(Page { addons: vec![] });
        let mut output = ctx.run_ui(input, |ui| {
            app.keys(&ctx, &mut acts, false, false);
            for act in acts.drain(..) {
                app.apply(act, &ctx);
            }
            assert_eq!(app.tab, Tab::Addons);
            egui::Panel::top("tabs")
                .exact_size(TOP_BAR)
                .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(super::S3 as i8, 0)))
                .show(ui, |ui| {
                    app.top_bar(ui, &mut acts);
                    assert!(
                        ui.min_rect().width() <= MIN_SIZE[0] - 2.0 * super::S3,
                        "bar {:?}",
                        ui.min_rect()
                    );
                });
            egui::CentralPanel::default().show(ui, |ui| {
                page(ui, |ui| app.addons.show(ui, base, &mut acts));
                assert!(ui.min_rect().width() <= MIN_SIZE[0]);
            });
        });
        output.textures_delta.clear();
        assert_eq!(app.chosen().tab.as_deref(), Some("addons"));
        app.addons.page = Some(Page {
            addons: vec![Listing {
                id: 1,
                title: "W".repeat(80),
                summary: "X".repeat(160),
                by: "Creator".into(),
                category: "script".into(),
                price: 0,
            }],
        });
        let mut populated = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(MIN_SIZE[0]);
            page(ui, |ui| app.addons.show(ui, base, &mut acts));
            assert!(ui.min_rect().width() <= MIN_SIZE[0]);
        });
        populated.textures_delta.clear();
    }

    #[test]
    fn catalog_search_price_and_destination() {
        let page: Page = serde_json::from_str(r#"{"addons":[{"id":7,"category":"map","title":"City Sprint","summary":"Night racing","by":"Creator","price":105,"got":2}]}"#).unwrap();
        let mut listing = page.addons.into_iter().next().unwrap();
        for q in ["", "city", "map", "night", "creator"] {
            assert!(listing.matches(q));
        }
        assert!(!listing.matches("vehicle"));
        assert_eq!(listing.price(), "USD $1.05");
        listing.price = 0;
        assert_eq!(listing.price(), "Free");
        assert!(
            matches!(link("https://hub.example", "addon/7"), Act::OpenUrl(url) if url == "https://hub.example/addons?from=launcher#/addon/7")
        );
    }

    #[test]
    fn refresh_failure_retains_previous_results() {
        let (tx, rx) = mpsc::channel();
        let mut catalog = Catalog {
            pending: Some(rx),
            ..Default::default()
        };
        tx.send(Ok(Page { addons: vec![] })).unwrap();
        catalog.poll();
        assert!(catalog.page.is_some() && catalog.pending.is_none());
        let (tx, rx) = mpsc::channel();
        catalog.pending = Some(rx);
        tx.send(Err("offline".into())).unwrap();
        catalog.poll();
        assert!(catalog.page.is_some() && catalog.pending.is_none());
        assert_eq!(catalog.error.as_deref(), Some("offline"));
    }
}
