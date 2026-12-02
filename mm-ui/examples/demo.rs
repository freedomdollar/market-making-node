//! Runs the screens on the bundled sample data.
//!
//! ```text
//! cargo run --example demo              # opens on Market
//! cargo run --example demo -- trades    # or: wallet, report, settings
//! cargo run --example demo -- market green-red
//! cargo run --example demo -- settings 1180x760   # window size
//! cargo run --example demo -- market no-node      # or: fallback-node, for the line shown about the Zano node
//! cargo run --example demo -- trades hedge-blocked  # a fill whose hedge is partly done and stuck
//! cargo run --example demo -- trades hedge-cancelled  # one whose hedge failed and was given up
//! cargo run --example demo -- loading             # the loading screen, halfway through a start
//! cargo run --example demo -- market hedge-depth  # sizes cut to what the exchange could hedge
//! ```

use eframe::egui;
use mm_ui::{mock, AppData, MarketMakerUi, Palette, Screen, UiAction};

struct Demo {
    ui: MarketMakerUi,
    data: AppData,
    /// The loading screen, shown until "Open the app" is clicked.
    loading: Option<mm_ui::LoadingScreen>,
}

impl Demo {
    /// Stand-in for the engine: apply each action to the sample data.
    fn apply(&mut self, action: UiAction) {
        match action {
            UiAction::SetQuoting(on) => self.data.quoting = on,
            UiAction::CancelAllOrders => self.remove_orders(|_| true),
            UiAction::CancelOrder(id) => self.remove_orders(|o| o.id == id),
            UiAction::SetTimeframe(tf) => {
                self.data.market.timeframe = tf;
                self.data.market.candles = mock::candles(tf);
            }
            UiAction::SaveSettings(settings) => self.data.settings = settings,
            other => println!("unhandled in the demo: {other:?}"),
        }
    }

    fn remove_orders(&mut self, cancel: impl Fn(&mm_ui::Order) -> bool) {
        let m = &mut self.data.market;
        let cancelled: Vec<mm_ui::Order> = m.orders.iter().copied().filter(|o| cancel(o)).collect();
        m.orders.retain(|o| !cancel(o));
        for o in cancelled {
            let book = if o.side == mm_ui::Side::Buy {
                &mut m.bids
            } else {
                &mut m.asks
            };
            for level in book
                .iter_mut()
                .filter(|l| l.mine && (l.price - o.price).abs() < 1e-9)
            {
                level.mine = false;
            }
        }
    }
}

impl eframe::App for Demo {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if let Some(loading) = &mut self.loading {
            ui.ctx().request_repaint();
            if loading.show(ui, &mock::loading(), true) {
                self.loading = None;
            }
            return;
        }
        for action in self.ui.show(ui, &self.data) {
            self.apply(action);
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let screen = match args.first().map(String::as_str) {
        Some("trades") => Screen::Trades,
        Some("wallet") => Screen::Wallet,
        Some("report") => Screen::Report,
        Some("settings") => Screen::Settings,
        _ => Screen::Market,
    };
    let palette = if args.iter().any(|a| a == "green-red") {
        Palette::GreenRed
    } else {
        Palette::TealOrange
    };

    let size = args
        .iter()
        .find_map(|a| {
            let (w, h) = a.split_once('x')?;
            Some([w.parse().ok()?, h.parse().ok()?])
        })
        .unwrap_or([1440.0, 900.0]);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Market Maker")
            .with_inner_size(size)
            .with_min_inner_size([1180.0, 720.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Market Maker",
        options,
        Box::new(move |cc| {
            mm_ui::install(&cc.egui_ctx);
            let mut ui = MarketMakerUi::new().with_screen(screen);
            ui.palette = palette;
            let mut data = mock::app_data();
            let notice = |blocking, text: &str| {
                Some(mm_ui::Notice {
                    text: text.to_owned(),
                    blocking,
                })
            };
            if args.iter().any(|a| a == "no-node") {
                (data.quoting, data.notice) = (false, notice(true, "No Zano node answers at http://localhost:11211 or https://node.zano.org:443. Quoting cannot start until one does; the app keeps trying."));
            } else if args.iter().any(|a| a == "fallback-node") {
                data.notice = notice(false, "Your Zano node at http://localhost:11211 does not answer. Using https://node.zano.org:443 until it does.");
            }
            if args.iter().any(|a| a == "hedge-blocked") {
                let trouble = "32.29 ZANO need hedging and the exchange account has only 0 ZANO";
                data.settings.hedge.threshold_zano = 0.5;
                (data.market.hedge_order, data.market.hedge_trouble) =
                    (None, Some(trouble.to_owned()));
                data.notice = notice(false, &format!("A fill is not hedged: {trouble}."));
                let fill = &mut data.fills[0];
                fill.hedge.status = mm_ui::HedgeStatus::Blocked;
                fill.hedge.hedged_zano = 0.3 * fill.total_zano();
            }
            if args.iter().any(|a| a == "hedge-depth") {
                data.market.hedgeable_fusd = Some((3.11, 0.0));
                data.notice = notice(false, "NonKYC could not hedge asks within 0.25 % of its price right now, so none are quoted. To quote anyway, switch off \"Quote no more than can be hedged\" in Settings.");
            }
            if args.iter().any(|a| a == "hedge-cancelled") {
                data.market.hedge_order = None;
                let fill = &mut data.fills[0];
                fill.hedge.status = mm_ui::HedgeStatus::Cancelled;
                fill.hedge.hedged_zano = 0.3 * fill.total_zano();
                fill.hedge_cancelled = Some(
                    "22.6 ZANO need hedging and the exchange account has only 0 ZANO".to_owned(),
                );
            }
            let loading = args
                .iter()
                .any(|a| a == "loading")
                .then(mm_ui::LoadingScreen::default);
            Ok(Box::new(Demo { ui, data, loading }))
        }),
    )
}
