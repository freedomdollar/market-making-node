# mm-ui

The egui front end for the fUSD/ZANO market maker client: Market, Trades, Wallet,
Report and Settings screens, dark theme, fonts included. It draws from plain data structs
and reports what the user did as a list of actions. It does not talk to the
wallet, Zano Trade or the exchange.

| Market | Trades | Settings |
| --- | --- | --- |
| ![Market](docs/market.png) | ![Trades](docs/trades.png) | ![Settings](docs/settings.png) |

| Wallet | Report |
| --- | --- |
| ![Wallet](docs/wallet.png) | ![Report](docs/report.png) |

## Add it to your project

Put this folder next to your `src/`:

```text
your-project/
├── Cargo.toml
├── src/
└── mm-ui/        <- this folder
```

```toml
# your-project/Cargo.toml
[dependencies]
mm-ui  = { path = "mm-ui" }
eframe = "0.38"
```

The crate itself depends on `egui` 0.38 and, for the settings types, `serde`,
so any egui integration works.
Rust 1.95 or newer is needed (egui 0.38's minimum).

See it running on the bundled sample data:

```sh
cd mm-ui
cargo run --example demo                    # opens on Market
cargo run --example demo -- trades          # or: settings
cargo run --example demo -- market green-red
```

## Use it

```rust
use eframe::egui;
use mm_ui::{AppData, MarketMakerUi, UiAction};

struct App {
    ui: MarketMakerUi,
    data: AppData, // refreshed by your engine
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        for action in self.ui.show(ui, &self.data) {
            match action {
                UiAction::SetQuoting(on) => { /* start or pause the bot */ }
                UiAction::CancelOrder(id) => { /* cancel on Zano Trade */ }
                UiAction::SaveSettings(s) => { /* persist, then self.data.settings = s */ }
                _ => {}
            }
        }
    }
}

fn main() -> eframe::Result {
    eframe::run_native(
        "Market Maker",
        eframe::NativeOptions::default(),
        Box::new(|cc| {
            mm_ui::install(&cc.egui_ctx); // fonts and style, once
            Ok(Box::new(App { ui: MarketMakerUi::new(), data: mm_ui::mock::app_data() }))
        }),
    )
}
```

`examples/demo.rs` is the same thing with every action wired to the sample
data. Start from `mock::app_data()` and replace fields with live values as your
engine grows.

### What you supply: `AppData`

All types are in `src/model.rs`. Prices are ZANO per 1 fUSD, amounts are fUSD,
totals are ZANO.

| Field | Drawn as |
| --- | --- |
| `quoting`, `quote_hold`, `uptime_secs` | Header status and the Pause/Start button |
| `notice` | A line under the header on every screen, for example that no Zano node answers |
| `connections` | Status bar dots, connection lines in Settings |
| `market.candles`, `market.timeframe` | Candle chart, volume, interval picker |
| `market.orders` | Dashed quote lines on the chart, the open-orders table |
| `market.asks`, `market.bids` | Order book. Set `mine` on levels holding your orders |
| `market.wallet`, `market.exchange` | Balances, portfolio total, inventory split |
| `market.unhedged_delta`, `market.hedge_order`, `market.hedge_trouble` | Stats strip, hedge card, and the reason on a blocked fill in Trades |
| `Fill::hedge_cancelled` | The reason on a fill whose hedge failed and was given up |
| `Order::level` and `Fill::level` of 0 | An order placed to take someone else's, and its fill: shown as "Take" |
| `settings.taking` | The "Market taking" card in Settings |
| `fills` | Trades table, summary strip, fill detail |
| `settings` | Strategy summary; the Settings screen edits a copy |
| `alias` | The wallet's alias in Settings, or the form to register one |

### What you get back: `UiAction`

| Action | When |
| --- | --- |
| `SetQuoting(bool)` | Pause/Start button |
| `CancelOrder(id)`, `CancelAllOrders` | Open-orders table |
| `SetTimeframe(tf)` | Interval picker. Load candles and set `market.timeframe` |
| `SaveSettings(settings)` | "Save and apply". Store it and put it in `AppData::settings` |
| `TestNode(url)`, `TestExchange` | Test buttons. Report the result through `connections` |
| `CheckAlias(name)`, `RegisterAlias(name)` | Alias form in Settings. Answer the check through `alias.check`; registering spends ZANO, so do it only for the name and price last checked |
| `SetApiKey(key)`, `SetApiSecret(secret)` | "Replace" on the hedging card opens a masked field; "Save" sends what was typed. Store it and report back through `api_key_hint` and `api_secret_set` |
| `ExportFillsCsv` | Export button on Trades |

The UI changes nothing by itself. A click shows up on screen only after you
apply the action and pass updated data on the next frame.

### While the app starts: `LoadingScreen`

Until you have a first `AppData`, draw `LoadingScreen::show(ui, &loading, can_open)` instead. `Loading` lists
the steps of your start with how each stands; the bar shows `Loading::progress()`, gliding between figures.
Give a running step a `fraction` where its progress can be measured, as for a wallet reading the chain. With
`can_open` the screen offers "Open the app" and returns true when it is clicked, for a step that takes long
or has failed. The screen is animated, so request a repaint every frame while it is up.

![The loading screen](docs/loading.png)

## Files

```text
src/
├── lib.rs            MarketMakerUi, Screen, UiAction
├── model.rs          the data structs
├── mock.rs           sample data (illustrative figures)
├── theme.rs          colours, sizes, fonts, egui style
├── widgets.rs        buttons, switch, pills, fields, chips
├── layout.rs         rect slicing, table columns
├── chrome.rs         header, stats strip, status bar
├── loading.rs        the loading screen
├── fmt.rs            number and time formatting
└── screens/
    ├── market.rs     chart, order book, open orders, balances, hedge
    ├── trades.rs     fills table and fill detail
    ├── wallet.rs     balances, transactions, deposit address with its QR code
    ├── report.rs     what trading earned: by day, and how the result adds up
    └── settings.rs   wallet, quoting, hedging, risk
assets/fonts/         Inter, JetBrains Mono, Space Grotesk + licences
examples/demo.rs      runnable demo
docs/                 reference renders of the screens
```

## Theme

Chrome is monochrome graphite. Colour is kept for bid and ask and two status
colours. All tokens are constants in `src/theme.rs`.

| Token | Hex | Use |
| --- | --- | --- |
| `GROUND` | `#0A0D10` | Window, input backgrounds |
| `BAR` | `#0D1115` | Header, stats strip, status bar |
| `PANEL` | `#10141A` | Panels and cards |
| `RAISED` | `#161B22` | Secondary buttons |
| `SELECTED` | `#1B222B` | Selected row |
| `LINE` / `LINE_STRONG` | `#1E252E` / `#2A323D` | Panel borders / control borders |
| `TEXT` | `#E6EAF0` | Primary text, primary button fill |
| `MUTED` / `DIM` | `#9AA4B2` / `#7C8796` | Secondary text / column heads |
| `OK` / `WARN` | `#4ADE80` / `#F5C451` | Connected / needs attention |
| bid / ask | `#5EEAD4` / `#F97316` | `Palette::TealOrange` (default) |
| bid / ask | `#34D399` / `#F87171` | `Palette::GreenRed` |

Set the palette with `ui.palette = Palette::GreenRed`. The default pair differs
in lightness as well as hue, so it stays readable for colour-blind users.

Type: Inter for text, JetBrains Mono for every figure, Space Grotesk for the
app name and panel titles. Use `theme::ui`, `theme::mono`, `theme::heading`
and their heavier variants.

## Window size

Laid out for 1440 x 900. Below 1320 wide the side columns narrow, the tables
drop their least important columns and Settings goes from three columns to two.
It stays usable down to about 1180 x 720; set that as the minimum window size.

## What was checked

- Builds with Rust 1.97 and egui/eframe 0.38.0; `cargo clippy --all-targets`
  and `cargo test` are clean.
- Rendered on Linux (X11, software GL) at 1440 x 900 and 1180 x 720. The
  renders in `docs/` come from that run.
- Clicked through: screen tabs, Pause/Start, cancelling an order, a
  drop-down, typing in a numeric field and the unsaved-changes bar.
- Not run on Windows or macOS. Nothing here is platform-specific, but check
  font rendering and window scaling there.

## Fonts

Inter, JetBrains Mono and Space Grotesk are under the SIL Open Font License
1.1. Their licence files are in `assets/fonts/`; keep them with the fonts when
you ship.
