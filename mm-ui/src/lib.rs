//! egui front end for the fUSD/ZANO market maker client.
//!
//! Five screens (Market, Trades, Wallet, Report, Settings) drawn from plain data structs.
//! The crate depends on `egui` (and `serde`, for the settings types), so it works with eframe or any other
//! egui integration.
//!
//! ```no_run
//! # fn frame(ui: &mut egui::Ui, mm: &mut mm_ui::MarketMakerUi, data: &mm_ui::AppData) {
//! // Once, at start-up:
//! mm_ui::install(ui.ctx());
//!
//! // Every frame:
//! for action in mm.show(ui, data) {
//!     match action {
//!         mm_ui::UiAction::SetQuoting(_on) => { /* start or pause the bot */ }
//!         _ => {}
//!     }
//! }
//! # }
//! ```

mod chrome;
mod fmt;
mod layout;
mod loading;
pub mod mock;
pub mod model;
mod screens;
pub mod theme;
mod widgets;

pub use loading::LoadingScreen;
pub use model::*;
pub use theme::{install, Palette};

use egui::Sense;
use layout::Cut as _;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    Market,
    Trades,
    Wallet,
    Report,
    Settings,
}

/// What the user asked for this frame. The UI changes nothing itself: apply
/// these in your engine and pass the updated [`AppData`] on the next frame.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // an action lives for one frame; boxing the settings would only add noise
pub enum UiAction {
    /// Start (`true`) or pause (`false`) quoting.
    SetQuoting(bool),
    CancelAllOrders,
    /// Cancel one order by [`Order::id`].
    CancelOrder(u64),
    /// Load candles for this interval and set [`Market::timeframe`].
    SetTimeframe(Timeframe),
    ExportFillsCsv,
    /// The edited settings. Store them and put them in [`AppData::settings`].
    SaveSettings(Settings),
    /// Test the Zano node address currently typed in the field.
    TestNode(String),
    TestExchange,
    /// Look up whether this alias is free and what it costs. Answer through [`Alias::check`].
    CheckAlias(String),
    /// Register this alias for the wallet. It costs ZANO and cannot be undone; the button that sends this shows
    /// the price from the last check. Report progress through [`Alias::status`].
    RegisterAlias(String),
    /// Store this as the exchange API key, replacing the one in use.
    SetApiKey(String),
    /// Store this as the exchange API secret.
    SetApiSecret(String),
}

/// UI state that lives between frames: the open screen, the selected fill,
/// the settings being edited.
#[derive(Default)]
pub struct MarketMakerUi {
    pub screen: Screen,
    pub palette: Palette,
    trades: screens::trades::State,
    wallet: screens::wallet::State,
    report: screens::report::State,
    settings: screens::settings::State,
}

impl MarketMakerUi {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_screen(mut self, screen: Screen) -> Self {
        self.screen = screen;
        self
    }

    /// Drop unsaved edits on the Settings screen. Call this if the settings
    /// in [`AppData`] change for a reason other than [`UiAction::SaveSettings`].
    pub fn reset_settings_draft(&mut self) {
        self.settings = screens::settings::State::default();
    }

    /// Draw the whole client into `ui` and return what the user did.
    pub fn show(&mut self, ui: &mut egui::Ui, data: &AppData) -> Vec<UiAction> {
        let mut actions = Vec::new();
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, theme::GROUND);

        let mut body = full;
        let header = body.cut_top(theme::HEADER_H);
        let status = body.cut_bottom(theme::STATUS_H);

        chrome::header(ui, header, &mut self.screen, data, &mut actions);
        if let Some(notice) = &data.notice {
            chrome::notice(ui, body.cut_top(theme::NOTICE_H), notice);
        }
        match self.screen {
            Screen::Market => {
                screens::market::show(ui, body, data, self.palette, &mut self.screen, &mut actions);
            }
            Screen::Trades => {
                screens::trades::show(ui, body, data, &mut self.trades, self.palette, &mut actions);
            }
            Screen::Wallet => screens::wallet::show(ui, body, data, &mut self.wallet),
            Screen::Report => screens::report::show(ui, body, data, &mut self.report),
            Screen::Settings => {
                screens::settings::show(ui, body, data, &mut self.settings, &mut actions);
            }
        }
        chrome::status_bar(ui, status, data);

        ui.allocate_rect(full, Sense::hover());
        actions
    }
}
