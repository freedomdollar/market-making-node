//! The data the UI draws. Your engine fills these structs; the UI never
//! talks to the wallet, Zano Trade or the exchange itself.
//!
//! Conventions for the fUSD/ZANO market on trade.zano.org:
//! - prices are ZANO per 1 fUSD,
//! - amounts are fUSD, totals are ZANO,
//! - a *bid* buys fUSD with ZANO, an *ask* sells fUSD for ZANO.

use serde::{Deserialize, Serialize};

/// Side of an order or fill on the fUSD/ZANO market.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    /// Bid: buy fUSD, pay ZANO.
    Buy,
    /// Ask: sell fUSD, receive ZANO.
    Sell,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Timeframe {
    M5,
    #[default]
    M15,
    H1,
    H4,
    D1,
}

impl Timeframe {
    pub const ALL: [Self; 5] = [Self::M5, Self::M15, Self::H1, Self::H4, Self::D1];

    pub fn label(self) -> &'static str {
        match self {
            Self::M5 => "5m",
            Self::M15 => "15m",
            Self::H1 => "1h",
            Self::H4 => "4h",
            Self::D1 => "1d",
        }
    }

    pub fn seconds(self) -> i64 {
        match self {
            Self::M5 => 300,
            Self::M15 => 900,
            Self::H1 => 3_600,
            Self::H4 => 14_400,
            Self::D1 => 86_400,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candle {
    /// Open time, unix seconds (UTC).
    pub time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    /// fUSD traded.
    pub volume: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BookLevel {
    pub price: f64,
    /// fUSD resting at this price.
    pub amount: f64,
    /// True when one of your orders sits at this price.
    pub mine: bool,
}

/// One of your resting orders on Zano Trade.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Order {
    pub id: u64,
    pub side: Side,
    /// Quote level, 1 is closest to fair value. 0 for an order placed to take someone else's.
    pub level: u8,
    pub price: f64,
    pub amount: f64,
    pub filled: f64,
    pub age_secs: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Balance {
    pub asset: String,
    pub total: f64,
    pub in_orders: f64,
    /// Used for the portfolio total and the inventory split.
    pub usd_price: f64,
    /// True for fUSD and USDT. The inventory bar splits ZANO from these.
    pub stable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HedgeStatus {
    /// Resting or being worked on the exchange.
    Working,
    Filled,
    /// Offset by an opposite fill before the hedge threshold was reached.
    Netted,
    /// Not hedged at all: hedging was switched off when the fill came in.
    Unhedged,
    /// To be hedged, but what is left is within the hedge threshold or under the exchange's smallest order, so
    /// no order is out for it yet.
    Waiting,
    /// To be hedged, and the order cannot be placed yet. [`Market::hedge_trouble`] says why.
    Blocked,
    /// The hedge failed and was given up, for all of the fill or the rest of it: that part stays unhedged.
    /// [`Fill::hedge_cancelled`] says why.
    Cancelled,
}

/// The hedge order currently on the exchange, if any.
#[derive(Clone, Debug, PartialEq)]
pub struct HedgeOrder {
    /// Side on the hedge market: `Sell` sells ZANO for USDT.
    pub side: Side,
    pub amount_zano: f64,
    /// USDT per ZANO.
    pub price: f64,
    pub status: HedgeStatus,
    pub age_secs: u64,
    /// One line saying what this order covers.
    pub note: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Market {
    pub timeframe: Timeframe,
    /// Oldest first.
    pub candles: Vec<Candle>,
    /// Best (lowest) ask first.
    pub asks: Vec<BookLevel>,
    /// Best (highest) bid first.
    pub bids: Vec<BookLevel>,
    pub last_price: f64,
    /// Colours the last price in the book.
    pub last_was_uptick: bool,
    /// Hedge-market price, USDT per ZANO.
    pub reference_price: f64,
    /// fUSD value / reference price.
    pub fair_price: f64,
    /// fUSD traded on the pair in the last 24 hours.
    pub volume_24h: f64,
    pub orders: Vec<Order>,
    pub last_requote_secs: u64,
    pub wallet_address: String,
    pub wallet: Vec<Balance>,
    pub exchange: Vec<Balance>,
    /// ZANO exposure not yet hedged. Positive means long ZANO.
    pub unhedged_delta: f64,
    pub hedge_order: Option<HedgeOrder>,
    /// Why the hedge order that is called for cannot be placed yet, for example that the exchange does not answer.
    pub hedge_trouble: Option<String>,
    /// The most fUSD the quotes may hold in bids and in asks right now, while they are sized to what the
    /// exchange could hedge. None when they are not.
    pub hedgeable_fusd: Option<(f64, f64)>,
}

/// How a fill was hedged, and what that cost.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FillHedge {
    pub status: HedgeStatus,
    /// ZANO of the fill that hedge trades cover so far. Less than the fill while it waits or is blocked, and
    /// for good once the rest was cancelled.
    pub hedged_zano: f64,
    /// USDT per ZANO. Ignored when netted.
    pub price: f64,
    pub slippage_bps: f64,
    pub slippage_usd: f64,
    pub fee_usd: f64,
}

/// One fill of one of your orders, settled by an ionic swap.
#[derive(Clone, Debug, PartialEq)]
pub struct Fill {
    pub id: u64,
    /// Unix seconds (UTC).
    pub time: i64,
    pub side: Side,
    /// The quote level of the order that was filled. 0 for a take: an order of someone else that we took.
    pub level: u8,
    pub price: f64,
    pub amount: f64,
    /// Shortened swap transaction hash.
    pub swap_tx: String,
    pub confirmations: u8,
    pub hedge: FillHedge,
    /// Why the hedge for this fill, or for the rest of it, was cancelled, if it was.
    pub hedge_cancelled: Option<String>,
    /// Fill price against fair value at the time, in USD.
    pub gross_usd: f64,
    pub network_fee_usd: f64,
}

impl Fill {
    pub fn total_zano(&self) -> f64 {
        self.price * self.amount
    }

    pub fn hedge_cost_usd(&self) -> f64 {
        self.hedge.slippage_usd + self.hedge.fee_usd
    }

    pub fn net_usd(&self) -> f64 {
        self.gross_usd - self.hedge_cost_usd() - self.network_fee_usd
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnState {
    Connected,
    Connecting,
    Down,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    pub state: ConnState,
    /// Short status, for example `synced` or `trading on · withdrawals off`.
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Connections {
    pub wallet: Connection,
    pub dex: Connection,
    pub exchange: Connection,
}

// --- Settings ---------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceSource {
    ExchangeMid,
    DexMid,
    Manual,
}

impl ReferenceSource {
    pub const ALL: [Self; 3] = [Self::ExchangeMid, Self::DexMid, Self::Manual];

    pub fn label(self) -> &'static str {
        match self {
            Self::ExchangeMid => "NonKYC ZANO/USDT mid",
            Self::DexMid => "Zano Trade mid",
            Self::Manual => "Manual price",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exchange {
    NonKyc,
    Other,
}

impl Exchange {
    pub const ALL: [Self; 2] = [Self::NonKyc, Self::Other];

    pub fn label(self) -> &'static str {
        match self {
            Self::NonKyc => "NonKYC.io",
            Self::Other => "Another exchange",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HedgeMarket {
    ZanoUsdt,
    ZanoBtc,
}

impl HedgeMarket {
    pub const ALL: [Self; 2] = [Self::ZanoUsdt, Self::ZanoBtc];

    pub fn label(self) -> &'static str {
        match self {
            Self::ZanoUsdt => "ZANO / USDT",
            Self::ZanoBtc => "ZANO / BTC",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HedgeOrderType {
    /// Rest a limit order at the touch, cross to market after the wait.
    LimitThenMarket,
    Market,
}

/// One quote level, applied to both sides.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuoteLevel {
    /// Distance from fair value, percent.
    pub offset_pct: f64,
    /// fUSD.
    pub size: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HedgeSettings {
    pub enabled: bool,
    pub exchange: Exchange,
    pub market: HedgeMarket,
    pub order_type: HedgeOrderType,
    /// Hedge once unhedged exposure exceeds this many ZANO.
    pub threshold_zano: f64,
    pub limit_wait_secs: f64,
    pub max_slippage_pct: f64,
    pub fee_pct: f64,
    /// Quote, and take, no more than the exchange could hedge right now: what its book holds within the
    /// largest slippage and the account can pay for. On unless switched off, also for settings saved before
    /// it existed.
    #[serde(default = "on")]
    pub size_to_depth: bool,
}

fn on() -> bool {
    true
}

/// Market taking: grabbing orders of others that are priced better than fair value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TakingSettings {
    pub enabled: bool,
    /// Take an order only if it is at least this much better than fair value, percent, after the network fee.
    pub min_edge_pct: f64,
    /// The most fUSD to take in one go.
    pub max_fusd: f64,
}

impl Default for TakingSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            min_edge_pct: 1.0,
            max_fusd: 25.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RiskSettings {
    pub max_zano_in_bids: f64,
    pub max_fusd_in_asks: f64,
    /// Pause quoting above this unhedged exposure, ZANO.
    pub pause_unhedged_zano: f64,
    pub stale_reference_secs: f64,
    /// Pause when fUSD trades this far from 1 USD, percent.
    pub peg_deviation_pct: f64,
    pub min_usdt_warning: f64,
    pub cancel_on_quit: bool,
    pub notify_hedge_failure: bool,
    /// Pause once this many swaps came in within an hour. 0 for no limit. Settings saved before this limit
    /// existed get the default.
    #[serde(default = "default_max_fills_per_hour")]
    pub max_fills_per_hour: f64,
    /// Pause once this many hedges were given up within an hour. 0 for no limit.
    #[serde(default = "default_max_hedge_failures_per_hour")]
    pub max_hedge_failures_per_hour: f64,
    /// Pause for the rest of the UTC day once its trading is down this much, USD at today's prices. 0 for no
    /// limit.
    #[serde(default = "default_max_daily_loss_usd")]
    pub max_daily_loss_usd: f64,
}

pub fn default_max_fills_per_hour() -> f64 {
    30.0
}

pub fn default_max_hedge_failures_per_hour() -> f64 {
    3.0
}

pub fn default_max_daily_loss_usd() -> f64 {
    100.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// JSON-RPC address of the Zano node the wallet syncs from.
    pub node_url: String,
    pub trade_endpoint: String,
    pub reference: ReferenceSource,
    pub fusd_value_usd: f64,
    pub quote_bids: bool,
    pub quote_asks: bool,
    pub levels: Vec<QuoteLevel>,
    /// Requote when fair value moves by this much, percent.
    pub requote_move_pct: f64,
    pub min_requote_secs: f64,
    pub skew_enabled: bool,
    pub max_skew_pct: f64,
    pub hedge: HedgeSettings,
    /// Absent from settings saved before taking existed, which then read as switched off.
    #[serde(default)]
    pub taking: TakingSettings,
    pub risk: RiskSettings,
}

/// The wallet's alias on the Zano chain. Zano Trade only lets wallets with an alias log in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Alias {
    /// The registered alias, without the `@`. None while the wallet has none; the Settings screen then shows
    /// the form to register one.
    pub name: Option<String>,
    /// The answer to the last [`UiAction::CheckAlias`](crate::UiAction::CheckAlias).
    pub check: Option<AliasCheck>,
    /// One line about a registration that is under way or was turned down. Empty otherwise.
    pub status: String,
}

/// Whether a name can be registered, and at what price.
#[derive(Clone, Debug, PartialEq)]
pub struct AliasCheck {
    /// The name that was checked, as typed.
    pub name: String,
    /// Why it cannot be registered, for example `it is taken`. None when it can.
    pub problem: Option<String>,
    /// What registering costs in ZANO, network fee included.
    pub cost_zano: f64,
}

// --- Wallet -----------------------------------------------------------------

/// One asset the wallet holds.
#[derive(Clone, Debug, PartialEq)]
pub struct WalletAsset {
    pub ticker: String,
    /// The asset's full name, for example `Freedom Dollar`.
    pub name: String,
    pub total: f64,
    /// What can be spent right now. The rest is locked until its transaction has enough confirmations.
    pub spendable: f64,
    /// On its way in: seen, not yet in a block.
    pub incoming: f64,
    /// Zero when the asset has no known price.
    pub usd_price: f64,
    /// How many decimals to print amounts of this asset with.
    pub decimals: u8,
}

/// What a wallet transaction was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxKind {
    Received,
    Sent,
    /// One asset in and another out in the same transaction: a fill of one of your orders.
    Swap,
    AliasRegistration,
    /// A staking or mining reward.
    Reward,
}

impl TxKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Received => "Received",
            Self::Sent => "Sent",
            Self::Swap => "Swap",
            Self::AliasRegistration => "Alias registration",
            Self::Reward => "Reward",
        }
    }
}

/// How one transaction changed the holdings of one asset.
#[derive(Clone, Debug, PartialEq)]
pub struct TxChange {
    pub ticker: String,
    /// Positive for what came in, negative for what went out, network fee included.
    pub amount: f64,
    pub decimals: u8,
}

/// One transaction of the wallet.
#[derive(Clone, Debug, PartialEq)]
pub struct WalletTx {
    /// Unix seconds (UTC).
    pub time: i64,
    pub kind: TxKind,
    pub changes: Vec<TxChange>,
    /// None while the transaction waits for its first block.
    pub confirmations: Option<u64>,
    /// The full transaction ID.
    pub hash: String,
}

/// The wallet itself: where to send funds, what it holds and what happened in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WalletView {
    /// The full address. Empty until the wallet is open.
    pub address: String,
    /// The block the wallet has read up to.
    pub height: u64,
    pub assets: Vec<WalletAsset>,
    /// Newest first.
    pub transactions: Vec<WalletTx>,
    /// How many transactions the wallet has in all; `transactions` holds the newest of them.
    pub transactions_total: usize,
}

// --- Report -----------------------------------------------------------------

/// What one day of trading changed in the holdings: the swaps on Zano Trade and the hedge trades on the
/// exchange. Deposits and withdrawals are not trading and are not in here.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ReportDay {
    /// Unix seconds (UTC) of the day's start in local time.
    pub day: i64,
    pub fills: u32,
    /// fUSD bought and sold, added up.
    pub volume_fusd: f64,
    /// Net change in fUSD: bought less sold.
    pub fusd: f64,
    /// Net change in ZANO, from swaps and hedge trades together.
    pub zano: f64,
    /// Net change in USDT from hedge trades, after the exchange's fees.
    pub usdt: f64,
    /// The fills valued at the fair price each had when it happened, in USD: what the quoted spread earned.
    pub spread_usd: f64,
    /// The exchange's fees on hedge trades, in USD.
    pub fees_usd: f64,
}

impl ReportDay {
    /// The sum of several days.
    pub fn total<'a>(days: impl IntoIterator<Item = &'a ReportDay>) -> ReportDay {
        days.into_iter()
            .fold(ReportDay::default(), |sum, day| ReportDay {
                day: sum.day,
                fills: sum.fills + day.fills,
                volume_fusd: sum.volume_fusd + day.volume_fusd,
                fusd: sum.fusd + day.fusd,
                zano: sum.zano + day.zano,
                usdt: sum.usdt + day.usdt,
                spread_usd: sum.spread_usd + day.spread_usd,
                fees_usd: sum.fees_usd + day.fees_usd,
            })
    }

    /// What the changes in holdings are worth at these prices, in USD: the result of the trading.
    pub fn net_usd(&self, zano_usd: f64, fusd_usd: f64) -> f64 {
        self.fusd * fusd_usd + self.zano * zano_usd + self.usdt
    }

    /// The part of the result that neither the spread nor the fees explain: what prices did between a fill
    /// and its hedge, or until now for ZANO that was never hedged.
    pub fn price_moves_usd(&self, zano_usd: f64, fusd_usd: f64) -> f64 {
        self.net_usd(zano_usd, fusd_usd) - self.spread_usd + self.fees_usd
    }
}

// --- Starting up ---------------------------------------------------------------

#[cfg(test)]
mod loading_tests {
    use super::*;

    #[test]
    fn progress_counts_finished_steps_and_how_far_the_running_one_has_come() {
        let mut loading = Loading::new(&["a", "b", "c", "d"]);
        assert_eq!(loading.progress(), 0.0);
        loading.steps[0].state = StepState::Done;
        loading.steps[1].state = StepState::Running; // not measurable: counts for nothing yet
        assert_eq!(loading.progress(), 0.25);
        loading.steps[1].fraction = Some(0.5);
        assert_eq!(loading.progress(), 0.375);
        loading.steps[2].state = StepState::Failed;
        assert_eq!(loading.progress(), 0.375);
        loading.finished = true;
        assert_eq!(loading.progress(), 1.0);
        assert_eq!(Loading::default().progress(), 0.0); // before the engine has said anything
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    Waiting,
    Running,
    Done,
    Failed,
}

/// One line of the loading screen: something the app does while it starts.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadStep {
    pub label: String,
    /// What is known so far, for example `reading the chain · block 3928412 of 3928800`. May be empty.
    pub detail: String,
    pub state: StepState,
    /// How far a running step has come, 0 to 1, where that can be measured.
    pub fraction: Option<f32>,
}

/// The start of the app as the loading screen shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loading {
    /// In the order they are listed. Empty until the engine has said what it is going to do.
    pub steps: Vec<LoadStep>,
    /// True once the start is over and the screens have something to show.
    pub finished: bool,
}

impl Loading {
    /// A start with these steps ahead of it, none begun.
    pub fn new(labels: &[&str]) -> Self {
        let step = |label: &&str| LoadStep {
            label: (*label).to_owned(),
            detail: String::new(),
            state: StepState::Waiting,
            fraction: None,
        };
        Self {
            steps: labels.iter().map(step).collect(),
            finished: false,
        }
    }

    /// How far the start has come, 0 to 1. A finished step counts in full and the running one as far as it
    /// has come, which is nothing where that cannot be measured.
    pub fn progress(&self) -> f32 {
        if self.finished {
            return 1.0;
        }
        let done: f32 = self
            .steps
            .iter()
            .map(|step| match step.state {
                StepState::Done => 1.0,
                StepState::Running => step.fraction.unwrap_or(0.0).clamp(0.0, 1.0),
                StepState::Waiting | StepState::Failed => 0.0,
            })
            .sum();
        done / self.steps.len().max(1) as f32
    }
}

/// One line shown across the top of every screen while something needs the user's eye.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub text: String,
    /// True when quoting cannot run until this is put right. Drawn as an error, otherwise as a warning.
    pub blocking: bool,
}

/// Everything one frame needs.
#[derive(Clone, Debug, PartialEq)]
pub struct AppData {
    /// For example that no Zano node answers. None when all is well.
    pub notice: Option<Notice>,
    /// True while the bot is placing and refreshing quotes.
    pub quoting: bool,
    /// Why no quotes are kept up although `quoting` is on, for example a stale reference price. Shown in the
    /// header in place of the uptime. Keep it short.
    pub quote_hold: Option<String>,
    pub uptime_secs: u64,
    pub connections: Connections,
    pub reference_age_secs: u64,
    /// Local time zone offset, used to print times.
    pub utc_offset_secs: i32,
    pub market: Market,
    /// Newest first. The fills on record, from this run of the app and from earlier ones.
    pub fills: Vec<Fill>,
    /// When this run of the app started, Unix seconds (UTC).
    pub session_start: i64,
    /// Confirmations after which a swap counts as final.
    pub required_confirmations: u8,
    /// The settings currently in force. The Settings screen edits a copy.
    pub settings: Settings,
    pub alias: Alias,
    /// Last characters of the stored API key, for the masked field. Empty when no key is stored.
    pub api_key_hint: String,
    /// Whether an API secret is stored.
    pub api_secret_set: bool,
    /// Full fUSD asset ID, shown shortened.
    pub fusd_asset_id: String,
    pub wallet: WalletView,
    /// Every day with a fill or a hedge trade, newest first.
    pub report: Vec<ReportDay>,
}
