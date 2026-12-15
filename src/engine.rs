use crate::config::{self, Config};
use crate::quote::Quote;
use crate::wallet::{SwapWallet, Wallet, ZANO, ZANO_DECIMALS, units};
use crate::{daemon, db, dex, hedge, nonkyc, quote, report, swap, take, wallet};
use anyhow::{Context, Result};
use mm_ui::{
    Alias, AliasCheck, AppData, Balance, BookLevel, Candle, ConnState, Connection, Connections,
    Fill, FillHedge, HedgeOrder, HedgeStatus, Loading, Market, Notice, ReferenceSource, Settings,
    Side, StepState, Timeframe, TxChange, TxKind, UiAction, WalletAsset, WalletTx, WalletView,
};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Asset ID of fUSD, the Freedom Dollar. Look-alike tokens carry the same ticker; only the ID identifies it.
pub const FUSD: &str = "86143388bd056a8f0bab669f78f14873fac8e2dd8d57898cdb725a2d5e2e4f8f";
/// The NonKYC market the reference price is read from, in USDT per ZANO.
pub const REFERENCE_MARKET: &str = "ZANO_USDT";
/// The NonKYC market that shows whether fUSD holds its peg, in USDT per fUSD.
const PEG_MARKET: &str = "FUSD_USDT";

/// Time between rounds.
const POLL: Duration = Duration::from_secs(10);
/// As many candles as the chart shows at a readable width.
const CANDLES_SHOWN: usize = 96;
/// Time between rounds while quoting: a taker's swap proposal should not wait longer than this for its answer.
const QUOTING_POLL: Duration = Duration::from_secs(3);
/// How often the "instant" badge on our orders is renewed. The site drops it after 30 seconds without.
const BADGE_RENEWAL: Duration = Duration::from_secs(10);
/// How long the engine rests between rounds while it starts up, so that the loading screen keeps moving.
const STARTUP_POLL: Duration = Duration::from_secs(2);
/// The steps of starting up as the loading screen lists them, by their place in the list.
const STEPS: [&str; 4] = ["Prices from NonKYC", "Zano node", "Wallet", "Zano Trade"];
const STEP_PRICES: usize = 0;
const STEP_NODE: usize = 1;
const STEP_WALLET: usize = 2;
const STEP_DEX: usize = 3;
/// How many of the wallet's newest transactions the window lists.
const HISTORY_SHOWN: usize = 100;
/// How many of the newest fills the window lists. The CSV export and the report cover them all.
// shortcut: the window is sent the whole list every round; page it if someone needs older fills on screen.
const FILLS_SHOWN: usize = 500;
/// The public node that stands in while the node from the settings does not answer.
const FALLBACK_NODE: &str = "https://node.zano.org:443";
/// How often the node from the settings is asked again while the fallback is in use. Not every round: a node
/// that hangs costs its whole time limit each time.
const NODE_RETRY: Duration = Duration::from_secs(60);
/// Why nothing is quoted while no node answers. Shown in the window.
const NO_NODE: &str = "no Zano node answers";
/// How long a hedge order priced to trade at once is given before what is left of it is cancelled, in seconds.
/// What it can fill, it fills at once; the rest would only sit at the edge of the allowed slippage.
const HEDGE_CROSS_WAIT: f64 = 3.0;
/// How long a hedge order that got no answer when it was sent is looked for on the exchange, in seconds, before
/// it is taken never to have arrived. Longer than a request can take, with room for the exchange to list it.
const HEDGE_LOST_AFTER: i64 = 120;
/// A hedge order goes out within this many seconds of the fill it is for, or of the order before it in the same
/// hedge, or not at all: made later, it would be made at another price.
const HEDGE_FRESH: i64 = 30;
/// Confirmations after which the window shows a swap as final.
const CONFIRMATIONS: u8 = 10;
/// How long the result of the "Test" button stands in for the wallet's own status line.
const TEST_SHOWN: Duration = Duration::from_secs(15);
/// How long a swap whose accept got no clear answer is looked for in the wallet's history, in seconds, before it
/// is taken never to have been sent. A swap our own wallet sends is in its history at once, unconfirmed.
const UNKNOWN_SWAP_GIVE_UP: i64 = 600;
/// The window over which swaps and given-up hedges are counted against their limits, in seconds.
const LIMIT_WINDOW: i64 = 3600;

/// How answering one swap proposal ended.
enum Answer {
    /// The wallet accepted it: what changed hands, and the swap's transaction.
    Accepted(swap::Fill, String),
    /// Turned down, by our checks or by the wallet. Zano Trade is told.
    Refused(anyhow::Error),
    /// The wallet was asked and gave no clear answer: the swap may be on the chain. Zano Trade is not told, and
    /// the wallet's history settles it, see `settle_unknown_swaps`.
    Unknown(anyhow::Error),
}

/// What the engine is told from outside.
pub enum Command {
    Stop,
    /// Something the user did in the window.
    Ui(Box<UiAction>),
}

/// What the engine looks up once the wallet is ready and keeps while it runs.
struct Session {
    address: String,
    fusd_decimals: u32,
    /// The wallet's alias on the chain, once it has one.
    alias: Option<String>,
    /// The Zano Trade login, as alias and token. None for as long as the wallet has no alias to log in with.
    login: Option<(String, String)>,
}

/// NonKYC's prices, read together.
#[derive(Clone, Copy)]
struct Reference {
    zano_usdt: Decimal,
    fusd_usdt: Decimal,
    at: Instant,
}

struct Engine<'a> {
    config: Config,
    config_file: &'a Path,
    wallet_file: &'a Path,
    password: &'a str,
    db: rusqlite::Connection,
    started: Instant,
    wallet: Option<Wallet>,
    session: Option<Session>,
    /// The fUSD pair on Zano Trade, once looked up.
    pair_id: Option<u64>,
    timeframe: Timeframe,
    /// Empty until loaded for `timeframe`; loading is expensive, see `dex::candles`.
    candles: Vec<Candle>,
    reference: Option<Reference>,
    node_test: Option<(Instant, Connection)>,
    /// The last report logged while paused, so an unchanged one is not repeated.
    reported: String,

    /// True while the engine keeps quotes on Zano Trade. Off, our orders there are left as they are.
    quoting: bool,
    /// Why quoting is on and yet no quotes are kept up. Shown in the window.
    hold: Option<String>,
    /// When our orders were last replaced.
    requoted: Option<Instant>,
    /// Replace the orders in the next round whatever their state: quoting was just switched on, or the settings
    /// changed.
    requote_now: bool,
    /// True once this run has replaced our orders. From then on every order of ours on the pair is the engine's.
    took_over: bool,

    /// The answer to the last alias check asked for in the window.
    alias_check: Option<AliasCheck>,
    /// The alias whose registration this run has sent and that has not shown up on the chain yet.
    // shortcut: kept in memory only. After a restart the form is open again while the first registration may
    // still confirm; the node then turns a second one down. Persist it if that ever costs someone a fee.
    alias_pending: Option<String>,
    /// What the window says about a registration under way or turned down.
    alias_status: String,

    /// When this run started, in Unix seconds. Fills count towards the session from here.
    session_start: i64,
    /// The Zano node in use: the one from the settings or, while that one does not answer, `fallback_node`.
    node_url: String,
    /// The public node to fall back on. Another address only in tests.
    fallback_node: String,
    /// False while no node answers. Nothing is asked of one then, and nothing can be quoted.
    node_up: bool,
    /// When the node from the settings was last asked.
    own_node_asked: Instant,
    /// What the node last reported: its height, and the network fee a swap proposal has to cover.
    node_height: u64,
    network_fee: Option<u64>,
    /// ZANO taken in by this session's fills, less ZANO paid out. Nothing hedges it yet.
    unhedged: Decimal,
    badges_renewed: Option<Instant>,

    /// The wallet as the window's Wallet screen shows it, from the last round that could read it.
    wallet_view: WalletView,
    /// Ticker and decimals of every asset met so far, by asset ID.
    assets: HashMap<String, (String, u32)>,

    /// Where the exchange is reached. Another address only in tests.
    exchange_api: String,
    /// The exchange account's ZANO, USDT and fUSD as last read. Empty without a working API key.
    exchange: Vec<nonkyc::Balance>,
    /// The hedge market's rules for orders, once read.
    hedge_rules: Option<nonkyc::Rules>,
    /// How every fill stands with its hedge, and the ZANO still owed one (positive: to sell), from the logs.
    covers: HashMap<u64, hedge::Cover>,
    owed: Decimal,
    /// The exchange's book of the hedge market as read this round. None when it could not be read.
    exchange_book: Option<nonkyc::Book>,
    /// The most our quotes may hold this round, as ZANO in bids and fUSD in asks, while they are sized to what
    /// the exchange could hedge. None when they are not.
    quote_caps: Option<(Decimal, Decimal)>,
    /// What the window is told when that sizing leaves a side without quotes.
    depth_notice: Option<String>,
    /// The public order book as read this round. None when it could not be read.
    book: Option<Vec<dex::BookOrder>>,
    /// What the wallet can spend, as read this round.
    spendable: take::Funds,
    /// Orders of others not to take, by ID: ones we withdrew from or were turned down on in this run.
    // shortcut: kept in memory only, so a restart may propose once more to an order that turned us down.
    untakeable: HashSet<u64>,
    /// The start as the loading screen shows it, until the wallet has been in sync once.
    startup: Option<Loading>,
    /// Told of every change to `startup`.
    on_loading: &'a dyn Fn(Loading),
    /// The first height the wallet reported, from which its progress is measured.
    sync_from: Option<u64>,
    /// When the newest fill that is owed a hedge came in, Unix seconds.
    newest_hedged_fill: Option<i64>,
    /// Why the exchange could not be asked about the hedge that is called for, if it could not.
    hedge_trouble: Option<String>,
    /// Swaps whose accept got no clear answer and that the wallet's history has not settled yet. Nothing is
    /// quoted or answered while there are any.
    unknown_swaps: usize,
    /// Unhedged exposure is counted from this moment, Unix seconds. Kept in the database, so that a restart does
    /// not wipe it; only a person accepting the exposure moves it, see `accept_exposure`.
    exposure_since: i64,
}

/// Runs until told to stop, handing every fresh view of the world to `publish` and, while it starts up, every
/// step of that to `on_loading`. `quoting` starts it with quotes switched on. Returns an error only for what
/// waiting cannot fix, such as a wallet that will not open.
#[allow(clippy::too_many_arguments)] // each is one thing the caller owns; a struct would only rename them
pub fn run(
    config: Config,
    config_file: &Path,
    wallet_file: &Path,
    password: &str,
    db: rusqlite::Connection,
    quoting: bool,
    commands: &Receiver<Command>,
    publish: &dyn Fn(AppData),
    on_loading: &dyn Fn(Loading),
) -> Result<()> {
    let exposure_since = db::exposure_since(&db)?;
    let mut engine = Engine {
        node_url: config.settings.node_url.clone(),
        fallback_node: FALLBACK_NODE.to_owned(),
        node_up: true,
        own_node_asked: Instant::now(),
        config,
        config_file,
        wallet_file,
        password,
        db,
        started: Instant::now(),
        wallet: None,
        session: None,
        pair_id: None,
        timeframe: Timeframe::default(),
        candles: Vec::new(),
        reference: None,
        node_test: None,
        reported: String::new(),
        quoting,
        hold: None,
        requoted: None,
        requote_now: quoting,
        took_over: false,
        alias_check: None,
        alias_pending: None,
        alias_status: String::new(),
        session_start: unix_now(),
        node_height: 0,
        network_fee: None,
        unhedged: Decimal::ZERO,
        badges_renewed: None,
        wallet_view: WalletView::default(),
        assets: HashMap::new(),
        exchange_api: nonkyc::API.to_owned(),
        exchange: Vec::new(),
        hedge_rules: None,
        covers: HashMap::new(),
        owed: Decimal::ZERO,
        exchange_book: None,
        quote_caps: None,
        depth_notice: None,
        book: None,
        spendable: take::Funds {
            zano: Decimal::ZERO,
            fusd: Decimal::ZERO,
        },
        untakeable: HashSet::new(),
        startup: Some(Loading::new(&STEPS)),
        on_loading,
        sync_from: None,
        newest_hedged_fill: None,
        hedge_trouble: None,
        unknown_swaps: 0,
        exposure_since,
    };
    let outcome = 'rounds: loop {
        let mut data = match engine.refresh() {
            Ok(data) => data,
            Err(error) => break Err(error),
        };
        publish(data.clone());
        // A user action ends the wait, and the round that follows shows its effect.
        let wait = if engine.quoting {
            QUOTING_POLL
        } else if engine.startup.is_some() {
            STARTUP_POLL
        } else {
            POLL
        };
        let first = match commands.recv_timeout(wait) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
        };
        // Everything done in the window while the round ran is carried out now, in order. One round per action
        // would keep a stop waiting behind every click made while the app was slow.
        for command in first.into_iter().chain(commands.try_iter()) {
            match command {
                Command::Ui(action) => engine.apply(*action, &mut data, publish),
                Command::Stop => break 'rounds Ok(()),
            }
        }
    };
    log::info!("stopping");
    engine.leave();
    outcome
}

impl Engine<'_> {
    /// One round: reads everything anew, keeps our quotes up if quoting is on, and returns the result in the shape
    /// the window draws.
    fn refresh(&mut self) -> Result<AppData> {
        let settings = self.config.settings.clone();
        let mut market = Market {
            timeframe: self.timeframe,
            candles: Vec::new(),
            asks: Vec::new(),
            bids: Vec::new(),
            last_price: 0.0,
            last_was_uptick: true,
            reference_price: 0.0,
            fair_price: 0.0,
            volume_24h: 0.0,
            orders: Vec::new(),
            last_requote_secs: 0,
            wallet_address: String::new(),
            wallet: Vec::new(),
            exchange: Vec::new(),
            unhedged_delta: 0.0,
            hedge_order: None,
            hedge_trouble: None,
            hedgeable_fusd: None,
        };
        // A failed step is logged and leaves its part of the view empty. The next round tries again.
        let failed = |what: &str, error: anyhow::Error| {
            log::warn!("{what}: {error:#}");
            connection(ConnState::Down, "")
        };

        let api = self.exchange_api.clone();
        // Both prices, and the book of the hedge market itself: its depth says how much could be hedged.
        let prices = || {
            let mid = |book: &nonkyc::Book, market: &str| {
                book.mid()
                    .with_context(|| format!("the {market} book is empty or crossed"))
            };
            let book = nonkyc::book(&api, REFERENCE_MARKET)?;
            let zano_usdt = mid(&book, REFERENCE_MARKET)?;
            let fusd_usdt = mid(&nonkyc::book(&api, PEG_MARKET)?, PEG_MARKET)?;
            anyhow::Ok((book, zano_usdt, fusd_usdt))
        };
        self.step(STEP_PRICES, StepState::Running, "", None);
        self.exchange_book = None;
        let mut exchange = match prices() {
            Ok((book, zano_usdt, fusd_usdt)) => {
                self.exchange_book = Some(book);
                self.reference = Some(Reference {
                    zano_usdt,
                    fusd_usdt,
                    at: Instant::now(),
                });
                let price = format!("ZANO at {} USDT", zano_usdt.round_dp(4));
                self.step(STEP_PRICES, StepState::Done, &price, None);
                connection(ConnState::Connected, "prices only · no API key")
            }
            Err(error) => {
                self.step(STEP_PRICES, StepState::Failed, "no answer", None);
                failed("NonKYC prices", error)
            }
        };
        let reference = self.reference.map(|reference| reference.zano_usdt);
        market.reference_price = reference.map_or(0.0, float);
        if let Some(detail) = self.read_exchange_account(&settings) {
            exchange = match detail {
                Ok(detail) => connection(ConnState::Connected, &detail),
                Err(error) => failed("NonKYC account", error),
            };
        }

        let mut wallet = self.sync()?;
        let synced = wallet.state == ConnState::Connected;
        // Before the quotes are looked at: the exposure from fills can put them on hold.
        self.update_books();
        if synced && self.session.is_none() {
            match self.open_session() {
                Ok(session) => self.session = Some(session),
                Err(error) => log::warn!("wallet session: {error:#}"),
            }
        }
        let address = self
            .session
            .as_ref()
            .map_or("", |session| &session.address)
            .to_owned();
        market.wallet_address = shorten(&address, 4);

        self.step(STEP_DEX, StepState::Running, "", None);
        let (mut dex, dex_mid) =
            match self.read_market(&settings.trade_endpoint, &address, &mut market) {
                Ok(mid) => {
                    self.step(STEP_DEX, StepState::Done, "market read", None);
                    (
                        connection(ConnState::Connected, "read-only · waiting for the wallet"),
                        mid,
                    )
                }
                Err(error) => {
                    self.step(STEP_DEX, StepState::Failed, "no answer", None);
                    (failed("Zano Trade market data", error), None)
                }
            };
        let fair = self.fair(settings.reference, dex_mid);
        market.fair_price = fair.map_or(0.0, float);

        if synced {
            match self.read_account(&settings, fair, &mut market) {
                Ok(detail) if dex.state == ConnState::Connected => dex.detail = detail,
                Ok(_) => {}
                Err(error) => log::warn!("wallet and orders: {error:#}"),
            }
        } else if self.quoting {
            // Without a wallet in sync no swap could be honoured, so our quotes come off the book.
            let orders = match (
                self.session
                    .as_ref()
                    .and_then(|session| session.login.as_ref()),
                self.pair_id,
            ) {
                (Some((_, token)), Some(pair)) => {
                    dex::user_page(&settings.trade_endpoint, token, pair)
                        .map(|page| page.orders)
                        .unwrap_or_else(|error| {
                            log::warn!(
                                "could not read our orders to take them off the book: {error:#}"
                            );
                            Vec::new()
                        })
                }
                _ => Vec::new(),
            };
            let reason = if self.node_up {
                "the wallet is not in sync"
            } else {
                NO_NODE
            };
            self.hold(&orders, reason.to_owned());
        }
        // After the swaps of this round, so that a fill is hedged in the round it came in.
        if let Err(error) = self.hedge_round(&settings) {
            log::warn!("hedging: {error:#}");
        }
        let fills = self.fills_view();
        market.unhedged_delta = float(self.unhedged);
        market.hedge_order = self.hedge_order_view(&settings);
        market.hedge_trouble = self.hedge_trouble.clone();
        market.exchange = self.exchange_view(reference, &settings);
        if let Some((at, result)) = &self.node_test
            && at.elapsed() < TEST_SHOWN
        {
            wallet = result.clone();
        }
        market.last_requote_secs = self.requoted.map_or(0, |at| at.elapsed().as_secs());
        // With the wallet in sync the start is over, whatever else is still missing: the screens say that.
        if synced && let Some(mut loading) = self.startup.take() {
            loading.finished = true;
            (self.on_loading)(loading);
        }

        Ok(AppData {
            notice: self.node_notice().or_else(|| {
                let text = match &self.hedge_trouble {
                    Some(trouble) => format!("A fill is not hedged: {trouble}."),
                    None => self.depth_notice.clone().filter(|_| self.quoting)?,
                };
                Some(Notice {
                    text,
                    blocking: false,
                })
            }),
            quoting: self.quoting,
            quote_hold: self.hold.clone().filter(|_| self.quoting),
            uptime_secs: self.started.elapsed().as_secs(),
            connections: Connections {
                wallet,
                dex,
                exchange,
            },
            reference_age_secs: self
                .reference
                .map_or(0, |reference| reference.at.elapsed().as_secs()),
            utc_offset_secs: jiff::ZonedDateTime::now().offset().seconds(),
            market,
            fills,
            session_start: self.session_start,
            required_confirmations: CONFIRMATIONS,
            settings,
            alias: self.alias_view(),
            api_key_hint: last_four(&self.config.nonkyc_api_key),
            api_secret_set: !self.config.nonkyc_api_secret.is_empty(),
            fusd_asset_id: FUSD.to_owned(),
            wallet: self.wallet_view.clone(),
            report: self.report_view(),
        })
    }

    /// The sync gate: connected when the node is online and the wallet has scanned up to it, so balances are
    /// current. Starts the wallet once the node is synced.
    fn sync(&mut self) -> Result<Connection> {
        self.step(STEP_NODE, StepState::Running, "", None);
        let Some(node) = self.find_node() else {
            self.step(STEP_NODE, StepState::Failed, "no node answers", None);
            return Ok(connection(ConnState::Down, ""));
        };
        let host = self.node_url.rsplit("://").next().unwrap_or_default();
        if !node.synced {
            log::info!(
                "waiting for the Zano node to sync, now at block {}",
                node.height
            );
            let catching_up = format!("{host} is catching up · block {}", node.height);
            self.step(STEP_NODE, StepState::Running, &catching_up, None);
            return Ok(connection(ConnState::Connecting, ""));
        }
        let found = format!("{host} · block {}", node.height);
        self.step(STEP_NODE, StepState::Done, &found, None);
        if self.wallet.is_none() {
            log::info!(
                "Zano node {} is synced at block {}, starting the wallet",
                self.node_url,
                node.height
            );
            self.step(STEP_WALLET, StepState::Running, "starting", None);
            let wallet = Wallet::start(
                &self.config.simplewallet(),
                self.wallet_file,
                self.password,
                &self.node_url,
            )?;
            self.wallet = Some(wallet);
        }
        (self.node_height, self.network_fee) = (node.height, Some(node.default_fee));
        let wallet = self.wallet.as_mut().expect("started above");
        wallet.check_alive()?;
        Ok(match wallet.height() {
            // The wallet scans on its own timer, so right after a new block it trails the node by a block or two.
            Ok(height) if height + 2 >= node.height => {
                let read = format!("in sync · block {height}");
                self.step(STEP_WALLET, StepState::Done, &read, None);
                connection(ConnState::Connected, "synced")
            }
            Ok(height) => {
                log::info!("wallet syncing, block {height} of {}", node.height);
                let from = *self.sync_from.get_or_insert(height);
                let reading = format!("reading the chain · block {height} of {}", node.height);
                let fraction = sync_fraction(from, height, node.height);
                self.step(STEP_WALLET, StepState::Running, &reading, Some(fraction));
                connection(ConnState::Connecting, "")
            }
            Err(error) => {
                log::warn!("wallet not answering: {error:#}");
                self.step(STEP_WALLET, StepState::Failed, "not answering", None);
                connection(ConnState::Down, "")
            }
        })
    }

    /// Notes how a step of the start stands and tells the loading screen. Does nothing once the start is over.
    fn step(&mut self, index: usize, state: StepState, detail: &str, fraction: Option<f32>) {
        let Some(loading) = &mut self.startup else {
            return;
        };
        let step = &mut loading.steps[index];
        // Every round goes through the steps again; one that is done does not go back to being under way.
        if state == StepState::Running && step.state == StepState::Done {
            return;
        }
        (step.state, step.detail, step.fraction) = (state, detail.to_owned(), fraction);
        (self.on_loading)(loading.clone());
    }

    /// Asks the node to use for its state, choosing that node first: the one from the settings while it answers,
    /// otherwise the public fallback, and from there back once the user's own is in sync again. None while
    /// neither answers.
    // shortcut: a node of the user's own that answers but is still catching up is waited for, not replaced. Fall
    // back in that case too if long syncs keep quoting off.
    fn find_node(&mut self) -> Option<daemon::Info> {
        let own = self.config.settings.node_url.clone();
        let fallback = self.fallback_node.clone();
        let ask = |url: &str| {
            daemon::info(url)
                .inspect_err(|error| log::warn!("Zano node not answering: {error:#}"))
                .ok()
        };
        let using_own = self.node_url == own;
        let mut found = None;
        if using_own || self.own_node_asked.elapsed() >= NODE_RETRY {
            self.own_node_asked = Instant::now();
            // A working fallback is not left for a node that is still catching up.
            found = ask(&own)
                .filter(|node| using_own || node.synced)
                .map(|node| (own.clone(), node));
        }
        if found.is_none() && fallback != own {
            found = ask(&fallback).map(|node| (fallback, node));
        }
        self.node_up = found.is_some();
        let (url, node) = found?;
        if url != self.node_url {
            log::warn!(
                "using the Zano node {url} from now on, in place of {}",
                self.node_url
            );
            // The wallet is tied to its node; it is started again on this one.
            self.wallet = None;
            self.node_url = url;
        }
        Some(node)
    }

    /// What the window says about the node, unless it is simply the one from the settings answering.
    fn node_notice(&self) -> Option<Notice> {
        let own = &self.config.settings.node_url;
        if !self.node_up {
            let tried = if *own == self.fallback_node {
                own.clone()
            } else {
                format!("{own} or {}", self.fallback_node)
            };
            return Some(Notice {
                text: format!(
                    "No Zano node answers at {tried}. Quoting cannot start until one does; the app keeps trying."
                ),
                blocking: true,
            });
        }
        (self.node_url != *own).then(|| Notice {
            text: format!(
                "Your Zano node at {own} does not answer. Using {} until it does.",
                self.node_url
            ),
            blocking: false,
        })
    }

    fn open_session(&self) -> Result<Session> {
        let address = self.wallet.as_ref().context("no wallet")?.address()?;
        let fusd_decimals = daemon::asset_decimals(&self.node_url, FUSD)?;
        log::info!("wallet {address}; fUSD has {fusd_decimals} decimals");
        Ok(Session {
            address,
            fusd_decimals,
            alias: None,
            login: None,
        })
    }

    /// The public side of Zano Trade: last price, volume, order book and candles. Returns the mid price of the
    /// orders that are not ours, if both sides have one.
    fn read_market(
        &mut self,
        site: &str,
        our_address: &str,
        market: &mut Market,
    ) -> Result<Option<Decimal>> {
        self.book = None;
        let pair = match self.pair_id {
            Some(pair) => pair,
            None => *self.pair_id.insert(dex::find_pair(site, FUSD)?),
        };
        let stats = dex::pair_stats(site, pair)?;
        market.last_price = stats.rate.unwrap_or(0.0);
        if market.last_price > 0.0 {
            // The site reports the day's volume in ZANO and the window shows fUSD.
            market.volume_24h = stats.volume.unwrap_or(0.0) / market.last_price;
        }

        let orders = dex::orders_page(site, pair)?;
        market.asks = book_levels(&orders, dex::Side::Sell, our_address);
        market.bids = book_levels(&orders, dex::Side::Buy, our_address);
        let others = |side| {
            orders
                .iter()
                .filter(move |order| order.side == side && order.user.address != our_address)
        };
        let best_bid = others(dex::Side::Buy).map(|order| order.price).max();
        let best_ask = others(dex::Side::Sell).map(|order| order.price).min();
        let mid = best_bid
            .zip(best_ask)
            .filter(|(bid, ask)| ask >= bid)
            .map(|(bid, ask)| (bid + ask) / Decimal::TWO);
        self.book = Some(orders);

        if self.candles.is_empty() {
            let period = match self.timeframe {
                Timeframe::M5 => "5min",
                Timeframe::M15 => "15min",
                Timeframe::H1 => "1h",
                Timeframe::H4 => "4h",
                Timeframe::D1 => "1d",
            };
            let all = dex::candles(site, pair, period)?;
            self.candles = all[all.len().saturating_sub(CANDLES_SHOWN)..]
                .iter()
                .map(|candle| Candle {
                    time: candle.timestamp / 1000,
                    open: candle.body_first,
                    high: candle.shadow_top,
                    low: candle.shadow_bottom,
                    close: candle.body_second,
                    volume: 0.0, // the site keeps none per candle
                })
                .collect();
        }
        roll_forward(
            &mut self.candles,
            market.last_price,
            unix_now(),
            self.timeframe.seconds(),
        );
        market.candles = self.candles.clone();
        if let [.., previous, last] = &market.candles[..] {
            market.last_was_uptick = last.close >= previous.close;
        }
        Ok(mid)
    }

    /// The private side: balances, the Zano Trade login, and our orders there, which are brought in line with
    /// the settings while quoting is on. Returns the status line for Zano Trade.
    fn read_account(
        &mut self,
        settings: &Settings,
        fair: Option<Decimal>,
        market: &mut Market,
    ) -> Result<String> {
        let site = &settings.trade_endpoint;
        let (login, fusd_decimals, balances) = {
            let (Some(wallet), Some(session)) = (&self.wallet, &mut self.session) else {
                anyhow::bail!("the wallet session is not open yet");
            };
            // Looked up every round until it is there, so a registration is noticed as soon as it confirms.
            if session.alias.is_none() {
                session.alias = daemon::alias_of(&self.node_url, &session.address)?;
                if let Some(alias) = &session.alias {
                    log::info!("this wallet's alias is @{alias}");
                    (self.alias_check, self.alias_pending) = (None, None);
                    self.alias_status.clear();
                }
            }
            if session.login.is_none()
                && let Some(alias) = &session.alias
            {
                let token = dex::login(site, wallet, &session.address, alias)?;
                log::info!("logged in to Zano Trade as @{alias}");
                session.login = Some((alias.clone(), token));
            }
            (
                session.login.clone(),
                session.fusd_decimals,
                wallet.balances()?,
            )
        };
        self.update_wallet_view(&balances, settings);
        let balance = |asset_id: &str| match balances
            .iter()
            .find(|balance| balance.asset_info.asset_id == asset_id)
        {
            Some(found) => {
                let decimals = found.asset_info.decimal_point;
                anyhow::Ok((
                    units(found.total, decimals)?,
                    units(found.unlocked, decimals)?,
                ))
            }
            None => Ok((Decimal::ZERO, Decimal::ZERO)),
        };
        let ((zano_total, zano), (fusd_total, fusd)) = (balance(ZANO)?, balance(FUSD)?);
        self.spendable = take::Funds { zano, fusd };

        // What the settings ask for right now. The lean weighs what we hold of each asset, in USD.
        // It counts the exchange account as well: ZANO against fUSD and USDT, wherever they are.
        let reference = self.reference.map(|reference| reference.zano_usdt);
        let on_exchange = |asset: &str| {
            self.exchange
                .iter()
                .find(|balance| balance.asset == asset)
                .map_or(Decimal::ZERO, |balance| balance.available + balance.held)
        };
        let zano_value =
            reference.and_then(|price| (zano_total + on_exchange("ZANO")).checked_mul(price));
        let fusd_usd = self
            .reference
            .map(|prices| prices.fusd_usdt)
            .or_else(|| quote::decimal(settings.fusd_value_usd));
        let stable_value = fusd_usd
            .and_then(|value| (fusd_total + on_exchange("FUSD")).checked_mul(value))
            .map(|fusd_value| fusd_value + on_exchange("USDT"));
        let lean = match (zano_value, stable_value) {
            (Some(zano_value), Some(stable_value)) => {
                quote::lean(zano_value, stable_value, settings)
            }
            _ => Decimal::ZERO,
        };
        // The dearest our asks can be, so that fUSD sized from ZANO by it is never more than meant.
        let dearest = |fair: Decimal| {
            let widest = settings
                .levels
                .iter()
                .map(|level| level.offset_pct)
                .fold(0.0, f64::max);
            let over_fair = Decimal::ONE_HUNDRED + quote::decimal(widest)? + lean.abs();
            fair.checked_mul(over_fair)?
                .checked_div(Decimal::ONE_HUNDRED)
        };
        // Sized to what could be hedged, if that is asked for: bids by the ZANO a hedge could buy back, asks by
        // the fUSD whose ZANO a hedge could sell, counted at the dearest ask so that it is never more.
        self.quote_caps = self
            .hedge_capacity(settings)
            .zip(fair)
            .and_then(|((buy, sell), fair)| Some((buy, sell.checked_div(dearest(fair)?)?)));
        // With hedging off nothing covers a fill, so no side offers more than the unhedged exposure limit leaves
        // room for: bids by the ZANO they may still pay out, asks by the fUSD whose ZANO they may still take in.
        let hedging = settings.hedge.enabled && self.exchange_keys().is_some();
        let room = if hedging {
            None
        } else {
            quote::decimal(settings.risk.pause_unhedged_zano)
                .zip(fair)
                .and_then(|(limit, fair)| {
                    let pay_out = (limit + self.unhedged).max(Decimal::ZERO);
                    let take_in = (limit - self.unhedged).max(Decimal::ZERO);
                    Some((pay_out, take_in.checked_div(dearest(fair)?)?))
                })
        };
        let (quotable_zano, quotable_fusd) = match room {
            Some((zano_room, fusd_room)) => (zano.min(zano_room), fusd.min(fusd_room)),
            None => (zano, fusd),
        };
        let quotes_for = |zano, fusd| {
            fair.and_then(|fair| quote::quotes(fair, lean, settings, zano, fusd, fusd_decimals))
        };
        let wanted = match self.quote_caps {
            Some((zano_cap, fusd_cap)) => {
                quotes_for(quotable_zano.min(zano_cap), quotable_fusd.min(fusd_cap))
            }
            None => quotes_for(quotable_zano, quotable_fusd),
        };
        // A side the settings and the wallet would quote and that sizing leaves empty is worth a word.
        let lacks = |quotes: &Option<Vec<Quote>>, side| {
            quotes
                .as_ref()
                .is_some_and(|quotes| !quotes.iter().any(|quote| quote.side == side))
        };
        let full = self
            .quote_caps
            .and_then(|_| quotes_for(quotable_zano, quotable_fusd));
        let cut = |side| full.is_some() && !lacks(&full, side) && lacks(&wanted, side);
        let unhedgeable = match (cut(dex::Side::Buy), cut(dex::Side::Sell)) {
            (true, true) => Some(("any quote", "nothing is")),
            (true, false) => Some(("bids", "none are")),
            (false, true) => Some(("asks", "none are")),
            (false, false) => None,
        };
        self.depth_notice = unhedgeable.map(|(what, outcome)| {
            format!(
                "NonKYC could not hedge {what} within {} % of its price right now, so {outcome} quoted. To quote \
                 anyway, switch off \"Quote no more than can be hedged\" in Settings.",
                settings.hedge.max_slippage_pct
            )
        });
        market.hedgeable_fusd =
            self.quote_caps
                .zip(fair)
                .and_then(|((zano_cap, fusd_cap), fair)| {
                    Some((float(zano_cap.checked_div(fair)?), float(fusd_cap)))
                });

        let page = match (&login, self.pair_id) {
            (Some((_, token)), Some(pair)) => {
                // The round needs all of `self` and the wallet at once, so the wallet steps out for its length.
                let wallet = self.wallet.take();
                let swaps = wallet.as_ref().map(|wallet| wallet as &dyn SwapWallet);
                let round = self.quote_round(settings, token, pair, fair, wanted.as_deref(), swaps);
                self.wallet = wallet;
                match round {
                    Ok(page) => Some(page),
                    Err(error) => {
                        if format!("{error:#}").contains("HTTP 401")
                            && let Some(session) = &mut self.session
                        {
                            session.login = None; // the token is no longer accepted; the next round logs in afresh
                        }
                        return Err(error);
                    }
                }
            }
            (login, _) => {
                if self.quoting {
                    let reason = if login.is_some() {
                        "Zano Trade is not reachable"
                    } else {
                        "this wallet has no alias to log in with"
                    };
                    self.hold(&[], reason.to_owned());
                }
                None
            }
        };
        let orders = page.as_ref().map_or(&[][..], |page| &page.orders);
        market.orders = our_orders(orders, unix_now(), self.take_order());

        // Nothing is locked on-chain for an order on Zano Trade; "in orders" is what our open orders would take.
        let committed = |side| orders.iter().filter(move |order| order.side == side);
        let zano_in_bids: Decimal = committed(dex::Side::Buy)
            .filter_map(|order| order.left.checked_mul(order.price))
            .sum();
        let fusd_in_asks: Decimal = committed(dex::Side::Sell).map(|order| order.left).sum();
        market.wallet = vec![
            Balance {
                asset: "ZANO".to_owned(),
                total: float(zano_total),
                in_orders: float(zano_in_bids),
                usd_price: reference.map_or(0.0, float),
                stable: false,
            },
            Balance {
                asset: "fUSD".to_owned(),
                total: float(fusd_total),
                in_orders: float(fusd_in_asks),
                usd_price: settings.fusd_value_usd,
                stable: true,
            },
        ];

        // Logged whenever it changes. While quoting, prices move all the time and each requote is logged on its
        // own, so the report then covers only what Zano Trade holds for us.
        let mut report = String::new();
        if self.quoting {
            write!(report, "quoting.")?;
        } else {
            write!(
                report,
                "paused, nothing is placed. The wallet can spend {zano} ZANO and {fusd} fUSD."
            )?;
            match (fair, &wanted) {
                (Some(fair), Some(wanted)) => {
                    write!(
                        report,
                        " Fair value is {} ZANO per fUSD, lean {} %. Quoting would place:",
                        fair.round_dp(12),
                        lean.round_dp(4)
                    )?;
                    for Quote {
                        side,
                        level,
                        price,
                        amount,
                    } in wanted
                    {
                        write!(
                            report,
                            "\n  {side:?} {amount} fUSD at {price} ZANO, level {level}"
                        )?;
                    }
                    if wanted.is_empty() {
                        write!(
                            report,
                            "\n  nothing: there is nothing to spend, or both sides are switched off"
                        )?;
                    }
                }
                _ => write!(
                    report,
                    "\n  no fair value to quote around: the reference price is missing or unusable"
                )?,
            }
        }
        match &page {
            None => write!(
                report,
                "\n  not logged in to Zano Trade: it only accepts wallets with an alias"
            )?,
            Some(page) => {
                write!(
                    report,
                    "\n  on Zano Trade: {} open order(s), {} match(es)",
                    page.orders.len(),
                    page.apply_tips.len()
                )?;
            }
        }
        for tip in page.iter().flat_map(|page| &page.apply_tips) {
            let dex::ApplyTip {
                id,
                side,
                price,
                left,
                connected_order_id,
                ..
            } = tip;
            let state = match (tip.transaction, &tip.hex_raw_proposal) {
                (false, _) => format!("their order {id} has sent no swap proposal yet"),
                (true, Some(_)) => format!(
                    "swap proposal waiting in transaction {id}; it is not answered while quoting is paused"
                ),
                (true, None) => format!("transaction {id} carries no swap proposal"),
            };
            write!(
                report,
                "\n    match on order {connected_order_id}: {side:?} {left} fUSD at {price} ZANO, {state}"
            )?;
        }
        if report != self.reported {
            log::info!("{report}");
            self.reported = report;
        }
        Ok(match &login {
            Some((alias, _)) => format!("trading as @{alias}"),
            None => "read-only · this wallet has no alias".to_owned(),
        })
    }

    /// One round on Zano Trade: reads our orders there and, while quoting is on, answers the swap proposals
    /// waiting on them and brings them in line with `wanted`. Returns our orders as they stand afterwards.
    /// Without `swaps`, the wallet's side of a swap, proposals are left alone.
    fn quote_round(
        &mut self,
        settings: &Settings,
        token: &str,
        pair: u64,
        fair: Option<Decimal>,
        wanted: Option<&[Quote]>,
        swaps: Option<&dyn SwapWallet>,
    ) -> Result<dex::UserPage> {
        let site = &settings.trade_endpoint;
        let mut page = dex::user_page(site, token, pair)?;
        // Before anything else, swaps whose outcome is unknown are looked for in the wallet: they decide what we
        // hold and what is owed a hedge, and while any is open nothing is quoted or answered.
        if let Some(wallet) = swaps {
            self.settle_unknown_swaps(wallet, site, token);
        }
        // Taking first. A take that is out is looked after even when nothing else is done: it is withdrawn
        // when quoting is paused or on hold, since nobody then watches its price.
        if let Some(wallet) = swaps {
            let active = self.quoting
                && settings.taking.enabled
                && fair.is_some()
                && self.hold_reason(settings).is_none();
            if self.take_round(settings, token, pair, fair, wallet, &page, active) {
                page = dex::user_page(site, token, pair)?;
            }
        }
        if !self.quoting {
            return Ok(page);
        }
        let (fair, wanted) = match (self.hold_reason(settings), fair, wanted) {
            (None, Some(fair), Some(wanted)) => (fair, wanted),
            (reason, ..) => {
                self.hold(
                    &page.orders,
                    reason.unwrap_or_else(|| "no fair value to quote around".to_owned()),
                );
                return if page.orders.is_empty() {
                    Ok(page)
                } else {
                    dex::user_page(site, token, pair)
                };
            }
        };

        // Swaps come before quotes: a taker is waiting, and an accepted swap changes what we can quote. After
        // one, this round ends here and the next quotes on fresh balances.
        if let Some(wallet) = swaps {
            let answered = self.answer_swaps(wallet, settings, token, &page, fair);
            self.confirm_fills(site, token);
            if answered {
                return dex::user_page(site, token, pair);
            }
        }

        // The order placed for a take is not a quote: it is neither compared with what is wanted nor replaced.
        let take_order = self.take_order();
        let quoted: Vec<dex::Order> = page
            .orders
            .iter()
            .filter(|order| Some(order.id) != take_order)
            .cloned()
            .collect();
        // More on the book than could be hedged does not wait for the gap between requotes.
        if let Some((zano_cap, fusd_cap)) = self.quote_caps {
            let slack = Decimal::new(101, 2);
            let side = |side| quoted.iter().filter(move |order| order.side == side);
            let in_bids: Decimal = side(dex::Side::Buy)
                .filter_map(|order| order.left.checked_mul(order.price))
                .sum();
            let in_asks: Decimal = side(dex::Side::Sell).map(|order| order.left).sum();
            if in_bids > zano_cap * slack || in_asks > fusd_cap * slack {
                self.requote_now = true;
            }
        }
        let move_pct = quote::decimal(settings.requote_move_pct).unwrap_or_default();
        let stale = quote::stale(&quoted, wanted, move_pct);
        let gap_over = self
            .requoted
            .is_none_or(|at| at.elapsed().as_secs_f64() >= settings.min_requote_secs);
        if !(self.requote_now || gap_over && stale) {
            // Orders that no longer fit wait here for the minimum gap between requotes to pass.
            if !stale && self.hold.take().is_some() {
                log::info!("quoting again, the orders on the book still fit");
            }
            if swaps.is_some() {
                self.renew_badges(site, token, &page.orders);
            }
            return Ok(page);
        }

        // Replace the lot. From here on every order of ours on this pair is one the engine placed.
        self.cancel(&quoted.iter().map(|order| order.id).collect::<Vec<_>>());
        (self.took_over, self.requote_now, self.requoted) = (true, false, Some(Instant::now()));
        let mut refused = 0;
        for quote in wanted {
            let Quote {
                side,
                level,
                price,
                amount,
            } = quote;
            match dex::create(site, token, pair, *side, *price, *amount) {
                Ok(id) => {
                    log::info!(
                        "placed order {id}: {side:?} {amount} fUSD at {price} ZANO, level {level}"
                    );
                    if let Err(error) = db::order_placed(&self.db, id, quote, fair, unix_now()) {
                        log::error!(
                            "order {id} is on the book but could not be written to the order log: {error:#}"
                        );
                    }
                }
                Err(error) => {
                    log::warn!("{side:?} order at level {level} was not placed: {error:#}");
                    refused += 1;
                }
            }
        }
        log::info!(
            "requoted around a fair value of {} ZANO per fUSD: {} order(s)",
            fair.round_dp(12),
            wanted.len() - refused
        );
        // Missing orders make the next round try again; until one succeeds the window says why some are missing.
        self.hold = (refused > 0).then(|| "Zano Trade refused an order, see the log".to_owned());
        let page = dex::user_page(site, token, pair)?;
        if swaps.is_some() {
            self.badges_renewed = None; // new orders carry no badge yet
            self.renew_badges(site, token, &page.orders);
        }
        Ok(page)
    }

    /// The ID of our order placed for the take that is out, if one is.
    fn take_order(&self) -> Option<u64> {
        let open = db::open_take(&self.db).ok()?;
        open.map(|take| take.order_id)
    }

    /// One round of market taking, with its errors logged. Returns true if it changed our orders on the site.
    #[allow(clippy::too_many_arguments)] // the round's facts, handed on from `quote_round`
    fn take_round(
        &mut self,
        settings: &Settings,
        token: &str,
        pair: u64,
        fair: Option<Decimal>,
        wallet: &dyn SwapWallet,
        page: &dex::UserPage,
        active: bool,
    ) -> bool {
        self.take_step(settings, token, pair, fair, wallet, page, active)
            .unwrap_or_else(|error| {
                log::warn!("market taking: {error:#}");
                true // our orders may have changed before it went wrong
            })
    }

    /// First looks in the wallet for the swap of a take that is waiting or was withdrawn: the other side
    /// completes a take, and one who fetched the proposal in time can do so after it was withdrawn. Then the
    /// take that is out is withdrawn if it is no longer
    /// wanted. With none out and `active`, the order of someone else priced furthest under fair value is taken:
    /// we place an order of our own to match it and propose the swap to its owner.
    #[allow(clippy::too_many_arguments)]
    fn take_step(
        &mut self,
        settings: &Settings,
        token: &str,
        pair: u64,
        fair: Option<Decimal>,
        wallet: &dyn SwapWallet,
        page: &dex::UserPage,
        active: bool,
    ) -> Result<bool> {
        let Some(session) = &self.session else {
            return Ok(false);
        };
        let (address, decimals) = (session.address.clone(), session.fusd_decimals);
        let site = &settings.trade_endpoint;

        let waiting = db::unsettled_takes(&self.db)?;
        if !waiting.is_empty() {
            let recent = wallet.recent(HISTORY_SHOWN)?;
            // The fee is ours to pay; twice today's leaves room for it to have changed since the proposal.
            let max_fee = self.network_fee.map_or(20_000_000_000, |fee| fee * 2);
            for waiting in &waiting {
                let ours = |transfer: &&wallet::Transfer| {
                    take::settles(transfer, waiting, FUSD, decimals, max_fee)
                        && !db::swap_known(&self.db, &transfer.tx_hash).unwrap_or(true)
                };
                if let Some(transfer) = recent.iter().find(ours) {
                    self.take_settled(waiting, &transfer.tx_hash, settings, fair)?;
                }
            }
        }

        let Some(open) = db::open_take(&self.db)? else {
            return match fair {
                Some(fair) if active => {
                    self.take_new(settings, token, pair, fair, wallet, &address, decimals)
                }
                _ => Ok(false),
            };
        };
        let fee = self
            .network_fee
            .and_then(|fee| units(fee, ZANO_DECIMALS).ok());
        let edge = fair
            .zip(fee)
            .and_then(|(fair, fee)| take::edge_pct(open.side, open.fusd, open.zano, fair, fee));
        let good = edge
            .zip(quote::decimal(settings.taking.min_edge_pct))
            .is_some_and(|(edge, least)| edge >= least);
        let ours = page.orders.iter().find(|order| order.id == open.order_id);
        // A match on our order that carries no proposal: ours is no longer pending there.
        let turned_down = page.apply_tips.iter().any(|tip| {
            !tip.transaction
                && tip.id == open.their_order_id
                && tip.connected_order_id == open.order_id
        });
        let theirs_gone = self.book.as_ref().is_some_and(|book| {
            let theirs = book.iter().find(|order| order.id == open.their_order_id);
            theirs.is_none_or(|order| order.left < open.fusd)
        });
        let reason = if !active {
            "taking is switched off, or quoting is paused or on hold"
        } else if ours.is_none_or(|order| order.left < open.fusd) {
            "our order for it is no longer on the book"
        } else if turned_down {
            "its owner turned the proposal down"
        } else if theirs_gone {
            "their order is no longer there"
        } else if !good {
            "the price is no longer good enough"
        } else {
            return Ok(false); // still wanted: wait for its owner
        };
        self.withdraw_take(&open, reason, site, token)?;
        Ok(true)
    }

    /// Takes the order of someone else that is priced furthest under fair value, if one is worth it. Returns
    /// true if that put an order of ours on the book.
    #[allow(clippy::too_many_arguments)]
    fn take_new(
        &mut self,
        settings: &Settings,
        token: &str,
        pair: u64,
        fair: Decimal,
        wallet: &dyn SwapWallet,
        address: &str,
        decimals: u32,
    ) -> Result<bool> {
        // The book and the fee are this round's, or not there.
        let (Some(book), Some(fee_units)) = (&self.book, self.network_fee) else {
            return Ok(false);
        };
        let fee = units(fee_units, ZANO_DECIMALS)?;
        // A take that settles is hedged like a fill, so it is no larger than could be hedged either.
        let funds = match self.quote_caps {
            Some((zano_cap, fusd_cap)) => take::Funds {
                zano: self.spendable.zano.min(zano_cap + fee),
                fusd: self.spendable.fusd.min(fusd_cap),
            },
            None => take::Funds {
                zano: self.spendable.zano,
                fusd: self.spendable.fusd,
            },
        };
        let found = take::candidate(
            book,
            address,
            fair,
            &settings.taking,
            &funds,
            fee,
            decimals,
            &self.untakeable,
        );
        let Some(found) = found else {
            return Ok(false);
        };
        let (Some(fusd_units), Some(zano_units)) = (
            take::atomic(found.fusd, decimals),
            take::atomic(found.zano, ZANO_DECIMALS),
        ) else {
            return Ok(false);
        };
        // Whatever comes of it, the order is not tried again in this run unless the take settles.
        self.untakeable.insert(found.their_order);
        let site = &settings.trade_endpoint;
        let now = unix_now();
        let order_id = dex::create(site, token, pair, found.side, found.price, found.fusd)?;
        let quote = Quote {
            side: found.side,
            level: 0,
            price: found.price,
            amount: found.fusd,
        };
        // In the order log like a quote, so that a proposal on it from their side is answered like any other.
        if let Err(error) = db::order_placed(&self.db, order_id, &quote, fair, now) {
            log::error!("order {order_id} could not be written to the order log: {error:#}");
        }
        let (give, get) = match found.side {
            dex::Side::Buy => ((ZANO, zano_units), (FUSD, fusd_units)),
            dex::Side::Sell => ((FUSD, fusd_units), (ZANO, zano_units)),
        };
        let proposed = wallet
            .propose_swap(&found.their_address, give, get, fee_units)
            .and_then(|proposal| dex::apply(site, token, found.their_order, order_id, &proposal));
        let transaction_id = match proposed {
            Ok(transaction_id) => transaction_id,
            Err(error) => {
                self.cancel(&[order_id]);
                return Err(error.context(format!("order {} was not taken", found.their_order)));
            }
        };
        let taken = take::Take {
            transaction_id,
            order_id,
            their_order_id: found.their_order,
            side: found.side,
            price: found.price,
            fusd: found.fusd,
            zano: found.zano,
            fee: Some(fee_units),
            proposed_at: now,
        };
        if let Err(error) = db::take_proposed(&self.db, &taken) {
            // Without a record it could not be followed, so it is taken back at once.
            let _ = dex::cancel_transaction(site, token, transaction_id);
            self.cancel(&[order_id]);
            return Err(error.context("the take could not be put on record"));
        }
        let verb = if found.side == dex::Side::Buy {
            "buy"
        } else {
            "sell"
        };
        log::info!(
            "take {transaction_id}: proposed to {verb} {} fUSD for {} ZANO on order {} of someone else, {} % \
             better than fair value. Waiting for its owner to accept.",
            found.fusd,
            found.zano,
            found.their_order,
            found.edge_pct.round_dp(2)
        );
        Ok(true)
    }

    /// Records the fill of a take whose swap has shown up in the wallet as `swap_tx`. The hedge follows as for
    /// any fill.
    fn take_settled(
        &mut self,
        taken: &take::Take,
        swap_tx: &str,
        settings: &Settings,
        fair: Option<Decimal>,
    ) -> Result<()> {
        let now = unix_now();
        let order = db::LoggedOrder {
            side: taken.side,
            level: 0,
            price: taken.price,
        };
        let fill = swap::Fill {
            fusd: taken.fusd,
            zano: taken.zano,
        };
        let zano_usd = self
            .reference
            .map_or(Decimal::ZERO, |reference| reference.zano_usdt);
        let hedge = settings.hedge.enabled && self.exchange_keys().is_some();
        let id = taken.transaction_id;
        db::fill_started(
            &self.db,
            id,
            taken.order_id,
            &order,
            &fill,
            fair.unwrap_or(taken.price),
            zano_usd,
            hedge,
            now,
        )?;
        db::fill_answered(&self.db, id, Ok(swap_tx))?;
        db::fill_confirmed(&self.db, id, now)?; // telling the site is the other side's part
        db::take_ended(&self.db, id, "settled", now)?;
        self.untakeable.remove(&taken.their_order_id);
        let verb = if taken.side == dex::Side::Buy {
            "bought"
        } else {
            "sold"
        };
        log::info!(
            "take {id} settled: {verb} {} fUSD for {} ZANO, transaction {swap_tx}",
            taken.fusd,
            taken.zano
        );
        Ok(())
    }

    /// Takes a take back on the site: the proposed swap is cancelled there and our order comes off the book.
    /// The site hands a cancelled proposal out no more, so an owner who had not fetched it never gets it. One
    /// who had still holds it, which is why the wallet goes on being watched for its swap.
    fn withdraw_take(
        &mut self,
        taken: &take::Take,
        reason: &str,
        site: &str,
        token: &str,
    ) -> Result<()> {
        if let Err(error) = dex::cancel_transaction(site, token, taken.transaction_id) {
            log::debug!(
                "take {}: its transaction was no longer pending: {error:#}",
                taken.transaction_id
            );
        }
        self.cancel(&[taken.order_id]);
        db::take_ended(&self.db, taken.transaction_id, reason, unix_now())?;
        self.untakeable.insert(taken.their_order_id);
        log::info!("take {} withdrawn: {reason}", taken.transaction_id);
        Ok(())
    }

    /// Asks the site for the "instant" badge on our orders, which tells takers a bot answers at once. Only called
    /// while that is true: quoting is on, nothing holds it, and the wallet is there to answer.
    fn renew_badges(&mut self, site: &str, token: &str, orders: &[dex::Order]) {
        if self
            .badges_renewed
            .is_some_and(|at| at.elapsed() < BADGE_RENEWAL)
        {
            return;
        }
        self.badges_renewed = Some(Instant::now());
        for order in orders {
            if let Err(error) = dex::renew(site, token, order.id) {
                log::warn!(
                    "the instant badge of order {} was not renewed: {error:#}",
                    order.id
                );
            }
        }
    }

    /// Answers every swap proposal waiting on our orders: accepts those that are exactly our trade and turns the
    /// rest down. Returns true if it did either, which changes our orders, our balances or both. A swap the wallet
    /// gave no clear answer on ends the round: nothing more is answered until its outcome is known.
    fn answer_swaps(
        &mut self,
        wallet: &dyn SwapWallet,
        settings: &Settings,
        token: &str,
        page: &dex::UserPage,
        fair: Decimal,
    ) -> bool {
        let mut answered = false;
        for tip in &page.apply_tips {
            // A match without a proposal is the taker's move, not ours.
            let (true, Some(proposal_hex)) = (tip.transaction, &tip.hex_raw_proposal) else {
                continue;
            };
            match db::fill_known(&self.db, tip.id) {
                Ok(false) => {}
                // Taken on before. If the wallet accepted it, telling the site is retried elsewhere; if the app
                // stopped mid-way, the outcome is unknown and the swap must not be answered a second time.
                Ok(true) => continue,
                Err(error) => {
                    log::error!(
                        "swap {} not answered, the fill log cannot be read: {error:#}",
                        tip.id
                    );
                    continue;
                }
            }
            answered = true;
            let hedge = settings.hedge.enabled && self.exchange_keys().is_some();
            match self.answer_swap(wallet, settings, page, tip, proposal_hex, fair, hedge) {
                Answer::Accepted(fill, swap_tx) => {
                    let verb = if tip.side == dex::Side::Buy {
                        "sold"
                    } else {
                        "bought"
                    };
                    log::info!(
                        "swap {}: {verb} {} fUSD for {} ZANO on order {}, transaction {swap_tx}",
                        tip.id,
                        fill.fusd,
                        fill.zano,
                        tip.connected_order_id
                    );
                    // The next proposal in this round is judged against the exposure this one left.
                    self.update_books();
                }
                Answer::Refused(reason) => {
                    log::warn!(
                        "swap {} on order {} refused: {reason:#}",
                        tip.id,
                        tip.connected_order_id
                    );
                    if let Err(error) =
                        dex::cancel_transaction(&settings.trade_endpoint, token, tip.id)
                    {
                        log::warn!(
                            "the refusal of swap {} did not reach Zano Trade: {error:#}",
                            tip.id
                        );
                    }
                }
                Answer::Unknown(error) => {
                    log::error!(
                        "swap {} on order {}: the wallet gave no clear answer and the swap may have gone through \
                         ({error:#}). Nothing more is answered until the wallet's history settles it",
                        tip.id,
                        tip.connected_order_id
                    );
                    self.unknown_swaps += 1;
                    break;
                }
            }
        }
        answered
    }

    /// Checks one proposal and, if it passes, has the wallet accept it. A wallet that turned it down, like a check
    /// that failed, refuses it; a wallet that gave no clear answer leaves its outcome unknown.
    #[allow(clippy::too_many_arguments)]
    fn answer_swap(
        &self,
        wallet: &dyn SwapWallet,
        settings: &Settings,
        page: &dex::UserPage,
        tip: &dex::ApplyTip,
        proposal_hex: &str,
        fair: Decimal,
        hedge: bool,
    ) -> Answer {
        let (order_id, logged, fill, zano_usd) =
            match self.judge_swap(wallet, settings, page, tip, proposal_hex, fair, hedge) {
                Ok(judged) => judged,
                Err(reason) => return Answer::Refused(reason),
            };

        // From here the swap is ours to finish. It is noted before the wallet is asked, so that no crash in
        // between can lead to it being answered twice.
        let noted = db::fill_started(
            &self.db, tip.id, order_id, &logged, &fill, fair, zano_usd, hedge, unix_now(),
        );
        if let Err(error) = noted {
            return Answer::Refused(error.context("the fill log cannot take it"));
        }
        match wallet.accept_swap(proposal_hex) {
            Ok(swap_tx) => {
                if let Err(error) = db::fill_answered(&self.db, tip.id, Ok(&swap_tx)) {
                    log::error!(
                        "swap {} went through as {swap_tx} but the fill log could not take it: {error:#}",
                        tip.id
                    );
                }
                Answer::Accepted(fill, swap_tx)
            }
            // The wallet answered no: nothing was sent.
            Err(error) if crate::rpc::refused(&error) => {
                let reason = format!("{error:#}");
                if let Err(error) = db::fill_answered(&self.db, tip.id, Err(&reason)) {
                    log::error!(
                        "the fill log could not take the failure of swap {}: {error:#}",
                        tip.id
                    );
                }
                Answer::Refused(error.context("the wallet did not accept it"))
            }
            // No answer in time, or one that cannot be read: the swap may be on the chain. The fill stays without
            // an outcome, which is how the log marks an unknown one.
            Err(error) => Answer::Unknown(error),
        }
    }

    /// Everything a proposal must pass before the wallet is asked: it names an order the engine placed, it is
    /// exactly that order's trade within what is still open of it, and taking it breaks no risk limit. Returns
    /// the order's ID and record, what would change hands, and the reference price to note with it.
    #[allow(clippy::too_many_arguments)]
    fn judge_swap(
        &self,
        wallet: &dyn SwapWallet,
        settings: &Settings,
        page: &dex::UserPage,
        tip: &dex::ApplyTip,
        proposal_hex: &str,
        fair: Decimal,
        hedge: bool,
    ) -> Result<(u64, db::LoggedOrder, swap::Fill, Decimal)> {
        let (Some(session), Some(reference), Some(network_fee)) =
            (&self.session, &self.reference, self.network_fee)
        else {
            anyhow::bail!("the engine is not ready to judge it");
        };
        let on_site = page
            .orders
            .iter()
            .find(|order| order.id == tip.connected_order_id);
        let on_site = on_site.context("it names an order of ours that is not open")?;
        let logged = db::order(&self.db, on_site.id)?
            .context("it is for an order the engine did not place")?;
        // The trade is judged by our own record of the order. The site's copy only has to agree with it.
        anyhow::ensure!(
            on_site.side == logged.side && on_site.price == logged.price && tip.side != logged.side,
            "the site's view of the order does not match the order log"
        );
        let proposal = wallet
            .swap_info(proposal_hex)
            .context("the wallet cannot read the proposal")?;
        // The site takes a swap off the order only once it is confirmed there. Swaps accepted before, in this
        // round or in one whose confirmation did not get through, are spoken for all the same.
        let spoken_for = db::unconfirmed_on(&self.db, on_site.id)?;
        let ours = swap::Ours {
            side: logged.side,
            price: logged.price,
            left: on_site.left - spoken_for,
        };
        let fill = swap::check(
            &proposal,
            &ours,
            tip.left,
            fair,
            FUSD,
            session.fusd_decimals,
            network_fee,
        )
        .map_err(anyhow::Error::msg)?;
        if let Some(reason) = self.swap_limit(settings, logged.side, fill.zano, hedge) {
            anyhow::bail!(reason);
        }
        Ok((on_site.id, logged, fill, reference.zano_usdt))
    }

    /// Why taking a swap of `zano` on our `side` would break a risk limit, if it would. Checked before each swap,
    /// so that no number of swaps in one round can go past a limit that the round's hold check saw as clear.
    fn swap_limit(
        &self,
        settings: &Settings,
        side: dex::Side,
        zano: Decimal,
        hedge: bool,
    ) -> Option<String> {
        let most = settings.risk.max_fills_per_hour;
        if most > 0.0 {
            match db::fills_since(&self.db, unix_now() - LIMIT_WINDOW) {
                Ok(count) if (count as f64) < most => {}
                Ok(count) => {
                    return Some(format!(
                        "{count} swaps in the last hour already, the most allowed is {most}"
                    ));
                }
                Err(error) => return Some(format!("the fill log cannot be read: {error:#}")),
            }
        }
        // With hedging on, the swap is hedged at once and quotes are sized to what the exchange can take. With it
        // off, nothing covers it: it may not take unhedged exposure past the limit, though it may bring it back.
        if !hedge {
            let after = self.unhedged
                + match side {
                    dex::Side::Sell => zano,
                    dex::Side::Buy => -zano,
                };
            let Some(limit) = quote::decimal(settings.risk.pause_unhedged_zano) else {
                return Some("the unhedged exposure limit is not a usable number".to_owned());
            };
            if after.abs() > limit && after.abs() > self.unhedged.abs() {
                return Some(format!(
                    "it would take unhedged exposure to {} ZANO, past the limit of {limit}",
                    after.round_dp(2)
                ));
            }
        }
        None
    }

    /// Looks in the wallet's history for the swaps whose accept got no clear answer. One found there went through:
    /// it is booked as a fill, so it is confirmed to Zano Trade, counted and hedged like any other (a hedge that
    /// is too late by then is given up and its ZANO stays as exposure). One still missing long after its accept was
    /// never sent, and is turned down on the site. Until all are settled, nothing is quoted or answered.
    fn settle_unknown_swaps(&mut self, wallet: &dyn SwapWallet, site: &str, token: &str) {
        let unknown = match db::unanswered_fills(&self.db) {
            Ok(unknown) => unknown,
            Err(error) => {
                log::error!("the fill log cannot be read for swaps of unknown outcome: {error:#}");
                return;
            }
        };
        self.unknown_swaps = unknown.len();
        let Some(decimals) = self.session.as_ref().map(|session| session.fusd_decimals) else {
            return;
        };
        if unknown.is_empty() {
            return;
        }
        let recent = match wallet.recent(HISTORY_SHOWN) {
            Ok(recent) => recent,
            Err(error) => {
                log::warn!(
                    "{} swap(s) of unknown outcome wait, the wallet's history cannot be read: {error:#}",
                    unknown.len()
                );
                return;
            }
        };
        // The proposer pays the network fee in full (see swap::check); any fee on our side up to twice today's
        // still counts, as for takes.
        let max_fee = self.network_fee.map_or(20_000_000_000, |fee| fee * 2);
        let now = unix_now();
        let (mut waiting, mut settled) = (0, false);
        for swap in &unknown {
            let found = recent.iter().find(|transfer| {
                take::moved(
                    transfer,
                    swap.side,
                    swap.fusd,
                    swap.zano,
                    None,
                    max_fee,
                    swap.started_at,
                    FUSD,
                    decimals,
                ) && !db::swap_known(&self.db, &transfer.tx_hash).unwrap_or(true)
            });
            let outcome = match found {
                Some(transfer) => {
                    log::warn!(
                        "swap {} went through after all, as {}: it is in the wallet's history",
                        swap.transaction_id,
                        transfer.tx_hash
                    );
                    db::fill_answered(&self.db, swap.transaction_id, Ok(&transfer.tx_hash))
                }
                None if now - swap.started_at >= UNKNOWN_SWAP_GIVE_UP => {
                    log::warn!(
                        "swap {} is not in the wallet's history {} s after it was accepted: the wallet never sent \
                         it, so it is turned down",
                        swap.transaction_id,
                        now - swap.started_at
                    );
                    if let Err(error) = dex::cancel_transaction(site, token, swap.transaction_id) {
                        log::warn!(
                            "the refusal of swap {} did not reach Zano Trade: {error:#}",
                            swap.transaction_id
                        );
                    }
                    db::fill_answered(
                        &self.db,
                        swap.transaction_id,
                        Err("the wallet gave no clear answer and the swap never showed in its history"),
                    )
                }
                None => {
                    waiting += 1;
                    continue;
                }
            };
            match outcome {
                Ok(()) => settled = true,
                Err(error) => {
                    log::error!(
                        "the fill log could not take how swap {} ended: {error:#}",
                        swap.transaction_id
                    );
                    waiting += 1;
                }
            }
        }
        self.unknown_swaps = waiting;
        // A swap found to have gone through changes the exposure the next proposal is judged against.
        if settled {
            self.update_books();
        }
    }

    /// Tells Zano Trade about the swaps the wallet accepted, so the site takes them off the orders. A swap whose
    /// message did not get through is tried again every round; the swap itself is done either way.
    fn confirm_fills(&self, site: &str, token: &str) {
        let pending = db::fills_to_confirm(&self.db).unwrap_or_else(|error| {
            log::error!("the fill log cannot be read for swaps to confirm: {error:#}");
            Vec::new()
        });
        for transaction_id in pending {
            let told = match dex::confirm(site, token, transaction_id) {
                Ok(()) => true,
                Err(error) => {
                    let reason = format!("{error:#}");
                    // Cancelled on the site in the meantime, or confirmed by an earlier try whose reply was lost.
                    let over = reason.contains("not pending") || reason.contains("doesn't exist");
                    log::warn!(
                        "Zano Trade did not take the confirmation of swap {transaction_id}{}: {reason}",
                        if over {
                            ", and never will"
                        } else {
                            ", trying again"
                        }
                    );
                    over
                }
            };
            if told && let Err(error) = db::fill_confirmed(&self.db, transaction_id, unix_now()) {
                log::error!(
                    "the fill log could not note that swap {transaction_id} is confirmed: {error:#}"
                );
            }
        }
    }

    /// Works out from the logs how every fill stands with its hedge and how much ZANO is still owed one, and
    /// from that the exposure nothing covers: what is owed a hedge, plus the fills taken with hedging off and the
    /// hedges given up since `exposure_since`. That moment is kept in the database, so a restart, which may
    /// happen with nobody watching, does not wipe the exposure; a person accepts it, see `accept_exposure`.
    fn update_books(&mut self) {
        let read = || {
            anyhow::Ok((
                db::exposures(&self.db)?,
                db::executions(&self.db)?,
                db::hedge_cancellations(&self.db)?,
                db::open_hedge(&self.db)?.is_some(),
            ))
        };
        let (fills, executions, cancellations, working) = match read() {
            Ok(logs) => logs,
            Err(error) => {
                log::error!("the fill and hedge logs cannot be read: {error:#}");
                return;
            }
        };
        let pending = match (working, &self.hedge_trouble) {
            (true, _) => HedgeStatus::Working,
            (false, Some(_)) => HedgeStatus::Blocked,
            (false, None) => HedgeStatus::Waiting,
        };
        let books = hedge::books(&fills, &executions, &cancellations, pending);
        // Exposure nothing will hedge: fills taken with hedging off, and hedges that were given up.
        let unwanted = fills
            .iter()
            .filter(|fill| !fill.wanted && fill.time >= self.exposure_since)
            .map(|fill| fill.zano);
        let given_up = cancellations
            .iter()
            .filter(|cancelled| cancelled.time >= self.exposure_since)
            .map(|cancelled| cancelled.zano);
        self.unhedged = books.owed + unwanted.chain(given_up).sum::<Decimal>();
        self.newest_hedged_fill = fills
            .iter()
            .filter(|fill| fill.wanted)
            .map(|fill| fill.time)
            .max();
        (self.covers, self.owed) = (books.covers, books.owed);
    }

    /// The fills on record as the window lists them, newest first: from this run and from earlier ones.
    fn fills_view(&mut self) -> Vec<Fill> {
        self.update_books();
        let mut fills = db::fills(&self.db).unwrap_or_else(|error| {
            log::error!("the fill log cannot be read: {error:#}");
            Vec::new()
        });
        fills.truncate(FILLS_SHOWN);
        let mut view = Vec::new();
        for fill in fills {
            let sold = fill.side == dex::Side::Sell;
            let mut height = fill.height;
            if height.is_none() && self.node_up {
                match daemon::tx_height(&self.node_url, &fill.swap_tx) {
                    Ok(Some(found)) => {
                        height = Some(found);
                        if let Err(error) = db::fill_mined(&self.db, fill.transaction_id, found) {
                            log::error!("a swap's block could not be noted: {error:#}");
                        }
                    }
                    Ok(None) => {}
                    Err(error) => log::debug!(
                        "swap transaction {} not found on the node yet: {error:#}",
                        fill.swap_tx
                    ),
                }
            }
            let confirmations = height.map_or(0, |height| self.node_height.saturating_sub(height));
            view.push(Fill {
                id: fill.transaction_id,
                time: fill.time,
                side: if sold { Side::Sell } else { Side::Buy },
                level: fill.level.try_into().unwrap_or(u8::MAX),
                price: float(fill.price),
                amount: float(fill.fusd),
                swap_tx: shorten(&fill.swap_tx, 8),
                confirmations: confirmations.try_into().unwrap_or(u8::MAX),
                hedge: match self.covers.get(&fill.transaction_id) {
                    Some(cover) => FillHedge {
                        status: cover.status,
                        hedged_zano: float(cover.hedged),
                        price: float(cover.price),
                        slippage_bps: float(cover.slippage_bps),
                        slippage_usd: float(cover.slippage),
                        fee_usd: float(cover.fee),
                    },
                    None => FillHedge {
                        status: HedgeStatus::Unhedged,
                        hedged_zano: 0.0,
                        price: 0.0,
                        slippage_bps: 0.0,
                        slippage_usd: 0.0,
                        fee_usd: 0.0,
                    },
                },
                hedge_cancelled: self
                    .covers
                    .get(&fill.transaction_id)
                    .and_then(|cover| cover.cancelled.clone()),
                gross_usd: float(fill.spread_usd()),
                network_fee_usd: 0.0, // the taker pays the swap's fee, or the swap is refused
            });
        }
        view
    }

    /// Why quotes must not be on the book right now, if there is a reason: the prices they rest on cannot be
    /// trusted, what we hold is not known, or a risk limit has been reached.
    fn hold_reason(&self, settings: &Settings) -> Option<String> {
        if self.unknown_swaps > 0 {
            return Some(format!(
                "the outcome of {} swap(s) is not known yet; looking for them in the wallet's history",
                self.unknown_swaps
            ));
        }
        let Some(reference) = &self.reference else {
            return Some("no reference price yet".to_owned());
        };
        let age = reference.at.elapsed().as_secs_f64();
        if age > settings.risk.stale_reference_secs {
            return Some(format!("the reference price is {age:.0} s old"));
        }
        // How far fUSD trades from 1 USDT, in percent. A number too wild to compute counts as off the peg.
        let off_peg = (reference.fusd_usdt - Decimal::ONE)
            .abs()
            .checked_mul(Decimal::ONE_HUNDRED);
        let limit = quote::decimal(settings.risk.peg_deviation_pct);
        if !matches!((off_peg, limit), (Some(off_peg), Some(limit)) if off_peg <= limit) {
            return Some(format!(
                "fUSD trades at {} USDT",
                reference.fusd_usdt.round_dp(4)
            ));
        }
        let limit = quote::decimal(settings.risk.pause_unhedged_zano);
        if !limit.is_some_and(|limit| self.unhedged.abs() <= limit) {
            return Some(format!(
                "unhedged exposure is {} ZANO, past the limit of {}. To accept it and carry on, pause quoting and \
                 switch it on again",
                self.unhedged.round_dp(2),
                settings.risk.pause_unhedged_zano
            ));
        }
        self.limit_reached(settings, reference)
    }

    /// Which of the limits on activity has been reached, if one has: swaps or given-up hedges in the last hour, or
    /// today's loss. Each lifts by itself, as the hour moves on or at midnight UTC.
    fn limit_reached(&self, settings: &Settings, reference: &Reference) -> Option<String> {
        let now = unix_now();
        let risk = &settings.risk;
        if risk.max_fills_per_hour > 0.0 {
            match db::fills_since(&self.db, now - LIMIT_WINDOW) {
                Ok(count) if (count as f64) < risk.max_fills_per_hour => {}
                Ok(count) => {
                    return Some(format!(
                        "{count} swaps in the last hour, the most allowed is {}",
                        risk.max_fills_per_hour
                    ));
                }
                Err(error) => return Some(format!("the fill log cannot be read: {error:#}")),
            }
        }
        if risk.max_hedge_failures_per_hour > 0.0 {
            match db::hedge_cancellations(&self.db) {
                Ok(cancellations) => {
                    let failed = cancellations
                        .iter()
                        .filter(|cancelled| cancelled.time >= now - LIMIT_WINDOW)
                        .count();
                    if failed as f64 >= risk.max_hedge_failures_per_hour {
                        return Some(format!(
                            "{failed} hedges given up in the last hour, the most allowed is {}",
                            risk.max_hedge_failures_per_hour
                        ));
                    }
                }
                Err(error) => return Some(format!("the hedge log cannot be read: {error:#}")),
            }
        }
        if risk.max_daily_loss_usd > 0.0 {
            let read = || anyhow::Ok((db::fills(&self.db)?, db::executions(&self.db)?));
            match read() {
                Ok((fills, executions)) => {
                    let today = report::today_usd(
                        &fills,
                        &executions,
                        now,
                        reference.zano_usdt,
                        reference.fusd_usdt,
                    );
                    if quote::decimal(risk.max_daily_loss_usd).is_some_and(|most| -today > most) {
                        return Some(format!(
                            "today's trading is down {} USD at today's prices, past the daily limit of {}; \
                             quoting resumes at midnight UTC",
                            (-today).round_dp(2),
                            risk.max_daily_loss_usd
                        ));
                    }
                }
                Err(error) => {
                    return Some(format!("the fill and hedge logs cannot be read: {error:#}"));
                }
            }
        }
        None
    }

    /// Fair value in ZANO per fUSD by the reference the settings name, `dex_mid` being Zano Trade's own mid price.
    fn fair(&self, source: ReferenceSource, dex_mid: Option<Decimal>) -> Option<Decimal> {
        match source {
            // fUSD at what it trades for on NonKYC, not at a fixed value: off its peg by less than the hold allows,
            // it is still worth only that, and quotes around a fixed dollar would overpay for it.
            ReferenceSource::ExchangeMid => self
                .reference
                .and_then(|prices| fair_value(prices.fusd_usdt, prices.zano_usdt)),
            ReferenceSource::DexMid => dex_mid,
            // shortcut: the settings have no field for a manual price yet, so this choice gives no fair value.
            ReferenceSource::Manual => None,
        }
    }

    /// Whether unhedged exposure is past the limit the settings set for it.
    fn exposure_past_limit(&self) -> bool {
        !quote::decimal(self.config.settings.risk.pause_unhedged_zano)
            .is_some_and(|limit| self.unhedged.abs() <= limit)
    }

    /// A person has accepted the unhedged exposure that built up: it is counted afresh from `now`, in this run and
    /// the next. What is still owed a hedge stays owed.
    fn accept_exposure(&mut self, now: i64) {
        log::warn!(
            "unhedged exposure of {} ZANO accepted, counting afresh from now",
            self.unhedged.round_dp(2)
        );
        if let Err(error) = db::set_exposure_since(&self.db, now) {
            log::error!("the accepted exposure could not be written down, a restart counts it again: {error:#}");
        }
        self.exposure_since = now;
        self.update_books();
    }

    /// Stops keeping quotes up for `reason` and takes `orders`, ours on the book, off it: with nobody pricing
    /// them they would be picked off.
    fn hold(&mut self, orders: &[dex::Order], reason: String) {
        if self.hold.is_none() {
            log::warn!("quoting on hold: {reason}");
        }
        self.hold = Some(reason);
        self.cancel(&orders.iter().map(|order| order.id).collect::<Vec<_>>());
    }

    /// On the way out: takes the engine's orders off the book if the settings say so. Orders it never touched,
    /// placed by hand on the site, are left alone.
    fn leave(&mut self) {
        let (Some((_, token)), Some(pair)) = (
            self.session
                .as_ref()
                .and_then(|session| session.login.clone()),
            self.pair_id,
        ) else {
            return;
        };
        let token = &token;
        // A take is withdrawn whatever the settings say of our orders: nobody will watch its price.
        if let Ok(Some(open)) = db::open_take(&self.db) {
            let site = self.config.settings.trade_endpoint.clone();
            if let Err(error) = self.withdraw_take(&open, "the app is closing", &site, token) {
                log::error!("the take that was out could not be withdrawn: {error:#}");
            }
        }
        if !(self.took_over && self.config.settings.risk.cancel_on_quit) {
            return;
        }
        match dex::user_page(&self.config.settings.trade_endpoint, token, pair) {
            Ok(page) => {
                log::info!(
                    "taking {} order(s) off the book before quitting",
                    page.orders.len()
                );
                self.cancel(&page.orders.iter().map(|order| order.id).collect::<Vec<_>>());
            }
            Err(error) => log::error!(
                "our orders are still on Zano Trade, they could not be read to cancel them: {error:#}"
            ),
        }
    }

    /// Carries out what the user did in the window. `data` is the view they acted on; where the effect is known at
    /// once it is published straight away, ahead of the full round that follows.
    fn apply(&mut self, action: UiAction, data: &mut AppData, publish: &dyn Fn(AppData)) {
        match action {
            UiAction::SetQuoting(on) => {
                // Switching quoting on in the window while unhedged exposure is past its limit is a person
                // accepting it: it is counted afresh from here.
                if on && self.exposure_past_limit() {
                    self.accept_exposure(unix_now());
                }
                // Without a node the switch is taken but nothing can be quoted, and the window says so at once.
                let hold = (on && !self.node_up).then(|| NO_NODE.to_owned());
                (self.quoting, self.requote_now, self.hold) = (on, on, hold.clone());
                log::info!(
                    "{}",
                    if on {
                        "quoting switched on"
                    } else {
                        "quoting paused, the orders stay on the book"
                    }
                );
                (data.quoting, data.quote_hold) = (on, hold);
                publish(data.clone());
            }
            UiAction::SetTimeframe(timeframe) => {
                self.timeframe = timeframe;
                self.candles.clear();
                data.market.timeframe = timeframe;
                data.market.candles.clear();
                publish(data.clone());
            }
            UiAction::SaveSettings(mut settings) => {
                config::sanitize(&mut settings);
                let old = std::mem::replace(&mut self.config.settings, settings.clone());
                if let Err(error) = config::save(self.config_file, &self.config) {
                    log::error!(
                        "the settings are in force but could not be written to disk: {error:#}"
                    );
                }
                if old.node_url != settings.node_url {
                    // The wallet is tied to its node; the next round starts it again on the new one.
                    self.wallet = None;
                    self.session = None;
                    self.node_url = settings.node_url.clone();
                }
                if old.trade_endpoint != settings.trade_endpoint {
                    self.pair_id = None;
                    self.candles.clear();
                    if let Some(session) = &mut self.session {
                        session.login = None;
                    }
                }
                self.requote_now = self.quoting; // new settings are quoted at once, not when the price next moves
                data.settings = settings;
                publish(data.clone());
            }
            UiAction::CancelOrder(id) => self.cancel(&[id]),
            UiAction::CancelAllOrders => {
                self.cancel(
                    &data
                        .market
                        .orders
                        .iter()
                        .map(|order| order.id)
                        .collect::<Vec<_>>(),
                );
            }
            UiAction::TestNode(url) => {
                let result = match daemon::info(&url) {
                    Ok(node) if node.synced => connection(
                        ConnState::Connected,
                        &format!("test: {url} answers, synced at block {}", node.height),
                    ),
                    Ok(node) => connection(
                        ConnState::Connected,
                        &format!(
                            "test: {url} answers, still syncing at block {}",
                            node.height
                        ),
                    ),
                    Err(error) => {
                        log::warn!("node test: {error:#}");
                        connection(ConnState::Down, "")
                    }
                };
                self.node_test = Some((Instant::now(), result));
            }
            // The round that follows every action reads the exchange again; that is the test.
            UiAction::TestExchange => {}
            UiAction::CheckAlias(name) => {
                self.alias_check = Some(self.check_alias(&name));
                if self.alias_pending.is_none() {
                    self.alias_status.clear(); // a new check ends the message of an earlier refusal
                }
                data.alias = self.alias_view();
                publish(data.clone());
            }
            UiAction::RegisterAlias(name) => {
                self.register_alias(&name);
                data.alias = self.alias_view();
                publish(data.clone());
            }
            UiAction::SetApiKey(text) | UiAction::SetApiSecret(text) if text.trim().is_empty() => {
                drop(text); // nothing typed, nothing changes
            }
            action @ (UiAction::SetApiKey(_) | UiAction::SetApiSecret(_)) => {
                match action {
                    UiAction::SetApiKey(key) => self.config.nonkyc_api_key = key.trim().to_owned(),
                    UiAction::SetApiSecret(secret) => {
                        self.config.nonkyc_api_secret = secret.trim().to_owned()
                    }
                    _ => unreachable!("matched above"),
                }
                if let Err(error) = config::save(self.config_file, &self.config) {
                    log::error!(
                        "the API key is in use but could not be written to disk: {error:#}"
                    );
                }
                self.exchange.clear(); // read again with the new credentials
                data.api_key_hint = last_four(&self.config.nonkyc_api_key);
                data.api_secret_set = !self.config.nonkyc_api_secret.is_empty();
                publish(data.clone());
            }
            UiAction::ExportFillsCsv => {} // the window writes the file itself, see gui.rs
        }
    }

    fn alias_view(&self) -> Alias {
        Alias {
            name: self
                .session
                .as_ref()
                .and_then(|session| session.alias.clone()),
            check: self.alias_check.clone(),
            status: self.alias_status.clone(),
        }
    }

    /// Whether `name` can be registered as this wallet's alias right now, and what that costs.
    fn check_alias(&self, name: &str) -> AliasCheck {
        let check = || {
            let no = |problem: &str| anyhow::Ok((Some(problem.to_owned()), Decimal::ZERO));
            if let Some(problem) = alias_problem(name) {
                return no(problem);
            }
            let (Some(wallet), Some(_)) = (&self.wallet, &self.session) else {
                return no("the wallet is not ready yet");
            };
            let node_url = &self.node_url;
            if daemon::alias_owner(node_url, name)?.is_some() {
                return no("it is taken");
            }
            let cost = units(daemon::alias_cost(node_url, name)?, ZANO_DECIMALS)?.normalize();
            let balances = wallet.balances()?;
            let zano = balances
                .iter()
                .find(|balance| balance.asset_info.asset_id == ZANO);
            let zano = zano.map_or(Ok(Decimal::ZERO), |zano| {
                units(zano.unlocked, zano.asset_info.decimal_point)
            })?;
            let short = zano < cost;
            let problem = short.then(|| {
                format!(
                    "it costs {cost} ZANO and the wallet can spend {}",
                    zano.normalize()
                )
            });
            Ok((problem, cost))
        };
        let (problem, cost) = check().unwrap_or_else(|error| {
            log::warn!("alias check for @{name}: {error:#}");
            (
                Some("the node or the wallet could not be asked, see the log".to_owned()),
                Decimal::ZERO,
            )
        });
        AliasCheck {
            name: name.to_owned(),
            problem,
            cost_zano: float(cost),
        }
    }

    /// Registers `name` as the wallet's alias, which spends ZANO for good. It goes ahead only if a fresh check
    /// agrees with the one the user saw: the same name, free, at the same price.
    fn register_alias(&mut self, name: &str) {
        if let Some(pending) = &self.alias_pending {
            log::warn!("@{pending} is already being registered, not registering @{name} as well");
            return;
        }
        let fresh = self.check_alias(name);
        let shown = self.alias_check.replace(fresh.clone());
        let confirmed = shown.is_some_and(|shown| {
            shown.name == name && shown.problem.is_none() && shown.cost_zano == fresh.cost_zano
        });
        let refused = |reason: &str| format!("@{name} was not registered: {reason}.");
        self.alias_status = match (&fresh.problem, &self.wallet, &self.session) {
            (Some(problem), ..) => refused(problem),
            (None, ..) if !confirmed => refused(&format!(
                "its price is now {} ZANO, please confirm again",
                fresh.cost_zano
            )),
            (None, Some(wallet), Some(session)) => {
                match wallet.register_alias(&session.address, name) {
                    Ok(transaction) => {
                        log::info!(
                            "registering alias @{name} for {} ZANO, transaction {transaction}",
                            fresh.cost_zano
                        );
                        self.alias_pending = Some(name.to_owned());
                        format!(
                            "@{name} is being registered. It takes effect once transaction {} confirms, usually within a few minutes.",
                            shorten(&transaction, 8)
                        )
                    }
                    Err(error) => {
                        log::warn!("alias @{name} was not registered: {error:#}");
                        refused("the wallet turned it down, see the log")
                    }
                }
            }
            (None, ..) => refused("the wallet is not ready yet"),
        };
    }

    /// Brings the Wallet screen's view up to date: address, what the wallet holds, its newest transactions.
    fn update_wallet_view(&mut self, balances: &[wallet::Balance], settings: &Settings) {
        let (Some(wallet), Some(session)) = (&self.wallet, &self.session) else {
            return;
        };
        for balance in balances {
            let info = &balance.asset_info;
            let known = (info.ticker.clone(), info.decimal_point);
            self.assets.insert(info.asset_id.clone(), known);
        }
        let reference = self.reference.map(|reference| reference.zano_usdt);
        let mut assets: Vec<WalletAsset> = balances
            .iter()
            // The wallet also lists assets it merely knows of. ZANO and fUSD are shown even when empty.
            .filter(|balance| {
                let id = balance.asset_info.asset_id.as_str();
                balance.total > 0 || balance.awaiting_in > 0 || id == ZANO || id == FUSD
            })
            .map(|balance| {
                let info = &balance.asset_info;
                let amount = |atomic: u64| units(atomic, info.decimal_point).map_or(0.0, float);
                WalletAsset {
                    ticker: ticker(&info.asset_id, &info.ticker),
                    name: info.full_name.clone(),
                    total: amount(balance.total),
                    spendable: amount(balance.unlocked),
                    incoming: amount(balance.awaiting_in),
                    usd_price: match info.asset_id.as_str() {
                        ZANO => reference.map_or(0.0, float),
                        FUSD => settings.fusd_value_usd,
                        _ => 0.0,
                    },
                    decimals: info.decimal_point.min(4) as u8,
                }
            })
            .collect();
        let rank = |asset: &WalletAsset| ["ZANO", "fUSD"].iter().position(|t| *t == asset.ticker);
        assets.sort_by_key(|asset| (rank(asset).unwrap_or(2), asset.ticker.clone()));

        // The list of a round that could not read the history stays as it was.
        let (mut transactions, mut total) = (None, self.wallet_view.transactions_total);
        match wallet.history(HISTORY_SHOWN) {
            Ok((transfers, count)) => {
                // An asset the wallet no longer holds is not among its balances; the node knows it.
                let unknown = transfers
                    .iter()
                    .flat_map(|transfer| &transfer.subtransfers)
                    .filter(|part| !self.assets.contains_key(&part.asset_id))
                    .map(|part| part.asset_id.clone())
                    .collect::<std::collections::BTreeSet<_>>();
                for id in unknown {
                    match daemon::asset(&self.node_url, &id) {
                        Ok(asset) => drop(self.assets.insert(id, asset)),
                        Err(error) => log::debug!("asset {id} could not be looked up: {error:#}"),
                    }
                }
                let view = |transfer| wallet_tx(transfer, self.node_height, &self.assets);
                (transactions, total) = (Some(transfers.iter().map(view).collect()), count);
            }
            Err(error) => log::warn!("the wallet's transactions could not be read: {error:#}"),
        }
        self.wallet_view = WalletView {
            address: session.address.clone(),
            height: self.node_height,
            assets,
            transactions: transactions
                .unwrap_or_else(|| std::mem::take(&mut self.wallet_view.transactions)),
            transactions_total: total,
        };
    }

    /// What trading changed in the holdings, day by day, for the Report screen.
    // shortcut: adds up the whole history every round, like the books. Keep the finished days once that is slow.
    fn report_view(&self) -> Vec<mm_ui::ReportDay> {
        let read = || anyhow::Ok((db::fills(&self.db)?, db::executions(&self.db)?));
        match read() {
            Ok((fills, executions)) => {
                let offset = jiff::ZonedDateTime::now().offset().seconds();
                report::days(&fills, &executions, offset.into())
            }
            Err(error) => {
                log::error!("the fill and hedge logs cannot be read: {error:#}");
                Vec::new()
            }
        }
    }

    /// The exchange API key and secret, if both are set.
    fn exchange_keys(&self) -> Option<nonkyc::Keys<'_>> {
        let (key, secret) = (&self.config.nonkyc_api_key, &self.config.nonkyc_api_secret);
        (!key.is_empty() && !secret.is_empty()).then_some(nonkyc::Keys { key, secret })
    }

    /// Reads the exchange account's balances. None without an API key; otherwise the account's status line, or
    /// the error that kept it from being read.
    fn read_exchange_account(&mut self, settings: &Settings) -> Option<Result<String>> {
        let keys = self.exchange_keys()?;
        let balances = match nonkyc::balances(&self.exchange_api, keys) {
            Ok(balances) => balances,
            Err(error) => {
                self.exchange.clear();
                return Some(Err(error));
            }
        };
        let first = self.exchange.is_empty(); // since the start, an error or new credentials
        self.exchange = balances
            .into_iter()
            .filter(|balance| ["ZANO", "USDT", "FUSD"].contains(&balance.asset.as_str()))
            .collect();
        let available = |asset: &str| {
            self.exchange
                .iter()
                .find(|balance| balance.asset == asset)
                .map_or(Decimal::ZERO, |balance| balance.available)
        };
        let usdt = available("USDT");
        if first {
            let zano = available("ZANO");
            log::info!("NonKYC took the API key. Free to trade there: {zano} ZANO and {usdt} USDT");
        }
        let low =
            quote::decimal(settings.risk.min_usdt_warning).is_some_and(|warning| usdt < warning);
        let detail = match (&self.hedge_trouble, low) {
            (Some(trouble), _) => format!("cannot hedge: {trouble}"),
            (None, true) => format!(
                "API key accepted · only {} USDT on the account",
                usdt.round_dp(2)
            ),
            (None, false) => "API key accepted".to_owned(),
        };
        Some(Ok(detail))
    }

    /// The exchange account as the window lists it.
    fn exchange_view(&self, reference: Option<Decimal>, settings: &Settings) -> Vec<Balance> {
        let row = |balance: &nonkyc::Balance| {
            let stable = balance.asset != "ZANO";
            let usd_price = match balance.asset.as_str() {
                "ZANO" => reference.map_or(0.0, float),
                "FUSD" => settings.fusd_value_usd,
                _ => 1.0,
            };
            let asset = if balance.asset == "FUSD" {
                "fUSD".to_owned()
            } else {
                balance.asset.clone()
            };
            Balance {
                asset,
                total: float(balance.available + balance.held),
                in_orders: float(balance.held),
                usd_price,
                stable,
            }
        };
        // ZANO and USDT always, fUSD only if there is some: it plays no part in hedging.
        let listed = |balance: &&nonkyc::Balance| {
            balance.asset != "FUSD" || !(balance.available + balance.held).is_zero()
        };
        let mut rows: Vec<Balance> = self.exchange.iter().filter(listed).map(row).collect();
        rows.sort_by_key(|row| {
            ["ZANO", "USDT", "fUSD"]
                .iter()
                .position(|asset| *asset == row.asset)
        });
        rows
    }

    /// The hedge order that is out, as the window shows it.
    fn hedge_order_view(&self, settings: &Settings) -> Option<HedgeOrder> {
        let open = db::open_hedge(&self.db).ok()??;
        let note = if open.crossing {
            "Priced to trade at once, within your largest slippage.".to_owned()
        } else {
            format!(
                "Resting at the best price. What is left after {} s is priced to trade at once.",
                settings.hedge.limit_wait_secs
            )
        };
        Some(HedgeOrder {
            side: if open.side == dex::Side::Sell {
                Side::Sell
            } else {
                Side::Buy
            },
            amount_zano: float(open.quantity),
            price: float(open.price),
            status: HedgeStatus::Working,
            age_secs: (unix_now() - open.placed_at).max(0) as u64,
            note,
        })
    }

    /// One round of hedging on the exchange: follows the hedge order that is out, if there is one, and otherwise
    /// places the order the books call for. One step a round, so each decision rests on fresh figures.
    fn hedge_round(&mut self, settings: &Settings) -> Result<()> {
        let (key, secret, api) = (
            self.config.nonkyc_api_key.clone(),
            self.config.nonkyc_api_secret.clone(),
            self.exchange_api.clone(),
        );
        if key.is_empty() || secret.is_empty() {
            return Ok(());
        }
        let keys = nonkyc::Keys {
            key: &key,
            secret: &secret,
        };
        let now = unix_now();

        // An order that is out is followed to its end even if hedging has been switched off since.
        if let Some(open) = db::open_hedge(&self.db)? {
            let name = open.client_id();
            let lookup = open
                .on_exchange
                .as_ref()
                .map_or(name.as_str(), |(id, _)| id.as_str());
            let Some(order) = nonkyc::order(&api, keys, lookup)? else {
                // Dropping an order that exists would have it placed a second time, so that takes certainty.
                // An order the exchange gave an ID exists, whatever it says now.
                anyhow::ensure!(
                    open.on_exchange.is_none(),
                    "the exchange does not find hedge order {name}, which it took"
                );
                // One that got no answer may yet turn up: the exchange lists an order a moment after taking it.
                if now - open.placed_at < HEDGE_LOST_AFTER {
                    return Ok(());
                }
                log::warn!("hedge order {name} never reached the exchange, nothing came of it");
                return db::hedge_dropped(&self.db, open.id);
            };
            if open.on_exchange.is_none() {
                db::hedge_sent(&self.db, open.id, &order.id, order.created)?;
            }
            if order.executed != open.filled {
                let executed = nonkyc::executed(&api, keys, &order)?;
                db::hedge_progress(
                    &self.db,
                    open.id,
                    order.executed,
                    executed.quote,
                    executed.fee,
                )?;
                log::info!(
                    "hedge order {name}: {} of {} ZANO traded for {} USDT, fee {}",
                    order.executed,
                    open.quantity,
                    executed.quote,
                    executed.fee
                );
            }
            if !order.working {
                log::info!(
                    "hedge order {name} is done with {} of {} ZANO traded",
                    order.executed,
                    open.quantity
                );
                db::hedge_closed(&self.db, open.id, now)?;
                // One attempt, not a chase after the price: what an order priced to trade at once did not fill
                // is given up.
                if open.crossing && order.executed < open.quantity {
                    let reason = format!(
                        "the order traded {} of {} ZANO within the largest slippage of {} %",
                        order.executed, open.quantity, settings.hedge.max_slippage_pct
                    );
                    let unfilled = (open.side, open.quantity, order.executed);
                    return self.cancel_hedge(&reason, now, Some(unfilled));
                }
                return Ok(());
            }
            let patience = if open.crossing {
                HEDGE_CROSS_WAIT
            } else {
                settings.hedge.limit_wait_secs
            };
            if (now - open.placed_at) as f64 >= patience {
                // The order reads as cancelled a moment later; a coming round records what it traded and closes it.
                log::info!(
                    "hedge order {name} has had its {patience} s, cancelling what is left of it"
                );
                nonkyc::cancel_order(&api, keys, &order.id)?;
            }
            return Ok(());
        }

        if !settings.hedge.enabled {
            self.hedge_trouble = None; // switched off, nothing is called for
            return Ok(());
        }
        self.update_books();
        let planned = match self.hedge_plan(settings, &api, now) {
            Ok(planned) => planned,
            // The exchange could not be asked. It is asked again next round, and what is done is decided then.
            Err(error) => {
                let trouble = format!("{error:#}");
                if self.hedge_trouble.as_ref() != Some(&trouble) {
                    log::warn!("cannot hedge yet: {trouble}");
                }
                self.hedge_trouble = Some(trouble);
                return Ok(());
            }
        };
        self.hedge_trouble = None;
        let plan = match planned {
            Ok(None) => return Ok(()),
            Ok(Some(plan)) if self.hedge_fresh(now)? => plan,
            Ok(Some(_)) => {
                let reason = format!("no order went out within {HEDGE_FRESH} s of the fill");
                return self.cancel_hedge(&reason, now, None);
            }
            Err(reason) => return self.cancel_hedge(&reason, now, None),
        };
        // On record before it is sent, under a name the exchange keeps: should the answer get lost, the order is
        // found again under that name instead of being placed a second time.
        let planned = db::hedge_planned(&self.db, &plan, now)?;
        let name = planned.client_id();
        let sent = nonkyc::create_order(
            &api,
            keys,
            &name,
            REFERENCE_MARKET,
            plan.side,
            plan.quantity,
            plan.price,
        );
        match sent {
            Ok(order) => {
                db::hedge_sent(&self.db, planned.id, &order.id, order.created)?;
                let manner = if plan.crossing {
                    "priced to trade at once"
                } else {
                    "resting at the best price"
                };
                log::info!(
                    "hedge order {name}: {:?} {} ZANO at {} USDT, {manner}, for {} ZANO owed",
                    plan.side,
                    plan.quantity,
                    plan.price,
                    self.owed.round_dp(4)
                );
                Ok(())
            }
            Err(error) if nonkyc::turned_down(&error) => {
                db::hedge_dropped(&self.db, planned.id)?;
                self.cancel_hedge(
                    &format!("the exchange turned the order down ({error:#})"),
                    now,
                    None,
                )
            }
            Err(error) => {
                log::warn!(
                    "hedge order {name} got no answer, looking for it on the exchange next: {error:#}"
                );
                Ok(())
            }
        }
    }

    /// True while a hedge order may still go out: the newest fill that is owed a hedge, or the order before
    /// this one in the same hedge, is fresh.
    fn hedge_fresh(&self, now: i64) -> Result<bool> {
        let last_order = db::last_hedge(&self.db)?.and_then(|order| order.closed_at);
        let newest = self.newest_hedged_fill.max(last_order);
        Ok(newest.is_some_and(|at| now - at <= HEDGE_FRESH))
    }

    /// Gives up on hedging what is owed one: it is noted as cancelled and stays as exposure. A hedge that failed
    /// is not made later, when the price may have moved: that would be another trade than the fill was quoted for.
    ///
    /// `unfilled` names the order that failed, by its side, quantity and what it traded, when only its part is to
    /// be given up: fills that came in while it was out were not part of it and are owed an attempt of their own.
    /// Without it, everything owed is given up.
    fn cancel_hedge(
        &mut self,
        reason: &str,
        now: i64,
        unfilled: Option<(dex::Side, Decimal, Decimal)>,
    ) -> Result<()> {
        self.update_books();
        let zano = match unfilled {
            Some((side, quantity, executed)) => {
                hedge::unfilled_part(self.owed, side, quantity, executed)
            }
            None => self.owed,
        };
        if zano.is_zero() {
            return Ok(());
        }
        db::hedge_cancelled(&self.db, zano, reason, now)?;
        let what = format!(
            "{} ZANO that were to be {} stay unhedged: {reason}",
            zano.abs().round_dp(4),
            if zano.is_sign_positive() {
                "sold"
            } else {
                "bought back"
            }
        );
        log::warn!("hedge cancelled, {what}");
        if self.config.settings.risk.notify_hedge_failure {
            notify("Hedge cancelled", &what);
        }
        self.update_books();
        Ok(())
    }

    /// The most ZANO a hedge could buy and could sell on the exchange right now, in that order, when our sizes
    /// are to follow it: what its book holds within the largest slippage, and no more than the account can pay
    /// for. None when they are not to follow it: hedging or that option is off, or there is no API key.
    fn hedge_capacity(&self, settings: &Settings) -> Option<(Decimal, Decimal)> {
        let hedge = &settings.hedge;
        if !(hedge.enabled && hedge.size_to_depth) || self.exchange_keys().is_none() {
            return None;
        }
        let capacity = || {
            let book = self.exchange_book.as_ref()?;
            let reach = quote::decimal(hedge.max_slippage_pct)?;
            let (bid, offered) = book.depth_within(reach)?;
            let hundred = Decimal::ONE_HUNDRED;
            // A purchase is counted at the far end of the reach with the fee on top, as `hedge::plan` prices it.
            let dearest = book
                .mid()?
                .checked_mul(hundred + reach)?
                .checked_div(hundred)?
                .checked_mul(hundred + quote::decimal(hedge.fee_pct)?)?
                .checked_div(hundred)?;
            let available = |asset: &str| {
                self.exchange
                    .iter()
                    .find(|balance| balance.asset == asset)
                    .map_or(Decimal::ZERO, |balance| balance.available)
            };
            Some((
                offered.min(available("USDT").checked_div(dearest)?),
                bid.min(available("ZANO")),
            ))
        };
        // What is not known counts as nothing: without the book or the balances no hedge can be relied on.
        Some(capacity().unwrap_or_default())
    }

    /// The hedge order to place now, None if none is called for, or the reason one is called for and cannot be
    /// placed. Errors when the exchange could not be asked, which says nothing either way.
    fn hedge_plan(
        &mut self,
        settings: &Settings,
        api: &str,
        now: i64,
    ) -> Result<Result<Option<hedge::Plan>, String>> {
        let threshold = quote::decimal(settings.hedge.threshold_zano).unwrap_or(Decimal::MAX);
        if self.owed.abs() <= threshold {
            return Ok(Ok(None)); // the usual case, settled without asking the exchange anything
        }
        if settings.hedge.exchange != mm_ui::Exchange::NonKyc
            || settings.hedge.market != mm_ui::HedgeMarket::ZanoUsdt
        {
            return Ok(Err(
                "only NonKYC's ZANO/USDT market is supported so far".to_owned()
            ));
        }
        let rules = match self.hedge_rules {
            Some(rules) => rules,
            None => *self
                .hedge_rules
                .insert(nonkyc::rules(api, REFERENCE_MARKET)?),
        };
        let book = nonkyc::book(api, REFERENCE_MARKET)?;
        let (Some(best_bid), Some(best_ask)) = (book.best_bid(), book.best_ask()) else {
            return Ok(Err("the exchange's order book has an empty side".to_owned()));
        };
        // "Limit, then market": the follow-up to a resting order that has just run out of time with ZANO left.
        let cross = db::last_hedge(&self.db)?.is_some_and(|last| {
            !last.crossing
                && last.filled < last.quantity
                && last.closed_at.is_some_and(|closed| now - closed <= 60)
        });
        let available = |asset: &str| {
            self.exchange
                .iter()
                .find(|balance| balance.asset == asset)
                .map_or(Decimal::ZERO, |balance| balance.available)
        };
        let venue = hedge::Venue {
            best_bid,
            best_ask,
            rules,
            zano: available("ZANO"),
            usdt: available("USDT"),
        };
        Ok(hedge::plan(self.owed, &settings.hedge, cross, &venue))
    }

    /// Takes orders of ours off the book and notes it in the order log.
    fn cancel(&self, order_ids: &[u64]) {
        let Some((_, token)) = self
            .session
            .as_ref()
            .and_then(|session| session.login.as_ref())
        else {
            if !order_ids.is_empty() {
                log::warn!("cannot cancel: not logged in to Zano Trade");
            }
            return;
        };
        for id in order_ids {
            match dex::cancel(&self.config.settings.trade_endpoint, token, *id) {
                Ok(()) => {
                    log::info!("cancelled order {id}");
                    if let Err(error) = db::order_cancelled(&self.db, *id, unix_now()) {
                        log::error!(
                            "the cancelling of order {id} could not be written to the order log: {error:#}"
                        );
                    }
                }
                Err(error) => log::warn!("order {id} was not cancelled: {error:#}"),
            }
        }
    }
}

/// Why Zano would not take `name` as an alias, if it would not. Names under 6 characters are reserved.
fn alias_problem(name: &str) -> Option<&'static str> {
    let allowed = |byte: u8| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'.'
    };
    if name.len() < 6 {
        Some("it needs 6 or more characters")
    } else if name.len() > 255 {
        Some("it is longer than 255 characters")
    } else if !name.bytes().all(allowed) {
        Some("only a-z, 0-9, - and . are allowed")
    } else {
        None
    }
}

fn connection(state: ConnState, detail: &str) -> Connection {
    Connection {
        state,
        detail: detail.to_owned(),
    }
}

/// Shows a desktop alert through the system's own notifier, where there is one.
// shortcut: Linux desktops only, through notify-send. macOS and Windows each need their own call; add them with
// the first release for those systems.
fn notify(title: &str, text: &str) {
    if cfg!(test) || !cfg!(target_os = "linux") {
        return;
    }
    // Stays on screen until dismissed. The text can quote the exchange, so it goes as an argument, never through
    // a shell.
    let sent = std::process::Command::new("notify-send")
        .args([
            "--app-name=Market Maker",
            "--urgency=critical",
            "--",
            title,
            text,
        ])
        .status();
    if let Err(error) = sent {
        log::debug!("no desktop alert: {error}");
    }
}

/// The name an asset goes by in the window: fUSD as this app writes it, anything else as the chain has it.
fn ticker(asset_id: &str, chain_ticker: &str) -> String {
    match asset_id {
        FUSD => "fUSD".to_owned(),
        _ if chain_ticker.is_empty() => shorten(asset_id, 6),
        _ => chain_ticker.to_owned(),
    }
}

/// One transaction of the wallet as the Wallet screen lists it. `assets` gives ticker and decimals by asset ID.
fn wallet_tx(
    transfer: &wallet::Transfer,
    node_height: u64,
    assets: &HashMap<String, (String, u32)>,
) -> WalletTx {
    // What it changed per asset, in atomic units, in the order the wallet lists the assets.
    let mut net: Vec<(&str, i128)> = Vec::new();
    for part in &transfer.subtransfers {
        let amount = i128::from(part.amount) * if part.is_income { 1 } else { -1 };
        match net.iter_mut().find(|(id, _)| *id == part.asset_id) {
            Some((_, sum)) => *sum += amount,
            None => net.push((&part.asset_id, amount)),
        }
    }
    let (came_in, went_out) = (
        net.iter().any(|(_, amount)| *amount > 0),
        net.iter().any(|(_, amount)| *amount < 0),
    );
    let kind = if transfer.is_mining {
        TxKind::Reward
    } else if transfer.tx_type == 4 {
        TxKind::AliasRegistration
    } else if came_in && went_out {
        TxKind::Swap
    } else if went_out {
        TxKind::Sent
    } else {
        TxKind::Received
    };
    let changes = net.into_iter().map(|(id, amount)| match assets.get(id) {
        Some((chain_ticker, decimals)) => TxChange {
            ticker: ticker(id, chain_ticker),
            amount: Decimal::try_from_i128_with_scale(amount, *decimals).map_or(0.0, float),
            decimals: (*decimals).min(4) as u8,
        },
        // Without its decimals the amount cannot be scaled, and a guess would show a wrong figure.
        None => TxChange {
            ticker: format!("smallest units of {}", shorten(id, 6)),
            amount: amount as f64,
            decimals: 0,
        },
    });
    WalletTx {
        time: transfer.timestamp,
        kind,
        changes: changes.collect(),
        confirmations: (transfer.height > 0).then(|| node_height.saturating_sub(transfer.height)),
        hash: transfer.tx_hash.clone(),
    }
}

/// How far the wallet has read the chain since it was started, 0 to 1: from the first height it reported to
/// the node's.
fn sync_fraction(from: u64, height: u64, target: u64) -> f32 {
    let span = target.saturating_sub(from);
    if span == 0 {
        return 1.0;
    }
    (height.saturating_sub(from) as f32 / span as f32).min(1.0)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

/// The last four characters of an API key, which is all of it the window shows.
fn last_four(key: &str) -> String {
    // A key too short to show four characters of is shown as set, and no more.
    match key.chars().count() {
        0 => String::new(),
        count if count < 8 => "…".to_owned(),
        count => key.chars().skip(count - 4).collect(),
    }
}

/// For display only. Money is never calculated in floating point.
fn float(value: Decimal) -> f64 {
    value.to_f64().unwrap_or(0.0)
}

/// Fair value in ZANO per fUSD from NonKYC's prices: USDT per fUSD over USDT per ZANO. None unless both are
/// prices a market could have.
fn fair_value(fusd_usdt: Decimal, zano_usdt: Decimal) -> Option<Decimal> {
    if fusd_usdt <= Decimal::ZERO || zano_usdt <= Decimal::ZERO {
        return None;
    }
    fusd_usdt.checked_div(zano_usdt)
}

/// The first `head` characters and the last 4 of a long address or hash: "ZxC4…9tQe".
fn shorten(text: &str, head: usize) -> String {
    match (
        text.get(..head),
        text.len()
            .checked_sub(4)
            .and_then(|start| text.get(start..)),
    ) {
        (Some(head_part), Some(tail)) if text.len() > head + 4 => format!("{head_part}…{tail}"),
        _ => text.to_owned(),
    }
}

/// One side of the order book as price levels, best price first. A level is `mine` when one of its orders is ours.
fn book_levels(orders: &[dex::BookOrder], side: dex::Side, our_address: &str) -> Vec<BookLevel> {
    let mut levels = BTreeMap::new();
    for order in orders.iter().filter(|order| order.side == side) {
        let (amount, mine) = levels.entry(order.price).or_insert((Decimal::ZERO, false));
        *amount += order.left;
        *mine |= order.user.address == our_address;
    }
    let level = |(price, (amount, mine))| BookLevel {
        price: float(price),
        amount: float(amount),
        mine,
    };
    match side {
        dex::Side::Sell => levels.into_iter().map(level).collect(),
        dex::Side::Buy => levels.into_iter().rev().map(level).collect(),
    }
}

/// Our open orders as the window lists them: highest price first, each numbered by how close it is to the other
/// side, 1 being the closest.
fn our_orders(orders: &[dex::Order], now: i64, take_order: Option<u64>) -> Vec<mm_ui::Order> {
    let is_take = |order: &&dex::Order| Some(order.id) == take_order;
    // The quotes are numbered among themselves; the order placed for a take, level 0, comes after them.
    let mut sorted: Vec<&dex::Order> = orders.iter().filter(|order| !is_take(order)).collect();
    sorted.sort_by_key(|order| std::cmp::Reverse(order.price));
    let asks = sorted
        .iter()
        .filter(|order| order.side == dex::Side::Sell)
        .count();
    let quotes = sorted.len();
    sorted.extend(orders.iter().filter(is_take));
    sorted
        .iter()
        .enumerate()
        .map(|(position, order)| {
            // Asks come first, highest on top, so the lowest ask is the last of them; bids follow, highest first.
            let (side, level) = match order.side {
                dex::Side::Sell if position < quotes => (Side::Sell, asks.saturating_sub(position)),
                dex::Side::Buy if position < quotes => {
                    (Side::Buy, position.saturating_sub(asks) + 1)
                }
                dex::Side::Sell => (Side::Sell, 0),
                dex::Side::Buy => (Side::Buy, 0),
            };
            let placed = order
                .timestamp
                .parse::<i64>()
                .map_or(now, |millis| millis / 1000);
            mm_ui::Order {
                id: order.id,
                side,
                level: level.try_into().unwrap_or(u8::MAX),
                price: float(order.price),
                amount: float(order.amount),
                filled: float(order.amount - order.left),
                age_secs: (now - placed).max(0) as u64,
            }
        })
        .collect()
}

/// Brings the candles up to `now` using the last traded price, so the chart stays current without loading the
/// whole history again: flat candles fill the time since the newest one, and the newest takes the price in.
fn roll_forward(candles: &mut Vec<Candle>, last_price: f64, now: i64, step: i64) {
    let Some(&newest) = candles.last() else {
        return;
    };
    if last_price <= 0.0 || step <= 0 {
        return;
    }
    // More missing candles than the chart shows means a fresh start at `now` looks the same.
    let missing = ((now - newest.time) / step).clamp(0, CANDLES_SHOWN as i64);
    for index in (0..missing).rev() {
        let time = now - (now - newest.time) % step - index * step;
        candles.push(Candle {
            time,
            open: newest.close,
            high: newest.close,
            low: newest.close,
            close: newest.close,
            volume: 0.0,
        });
    }
    let newest = candles.last_mut().expect("not empty");
    newest.close = last_price;
    newest.high = newest.high.max(last_price);
    newest.low = newest.low.min(last_price);
    let surplus = candles.len().saturating_sub(CANDLES_SHOWN);
    candles.drain(..surplus);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Read, Write as _};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn d(number: &str) -> Decimal {
        number.parse().unwrap()
    }

    /// An engine as it is once the wallet is in sync and logged in, with fresh NonKYC prices on the peg. Nothing
    /// in it reaches the network unless a test points `trade_endpoint` somewhere.
    fn engine(config_file: &Path) -> Engine<'_> {
        Engine {
            config: crate::config::tests::sample(),
            config_file,
            wallet_file: Path::new("unused"),
            password: "",
            db: db::tests::memory(),
            started: Instant::now(),
            wallet: None,
            session: Some(Session {
                address: "Zx".to_owned(),
                fusd_decimals: 4,
                alias: Some("alias".to_owned()),
                login: Some(("alias".to_owned(), "token".to_owned())),
            }),
            pair_id: Some(643),
            timeframe: Timeframe::M15,
            candles: vec![Candle {
                time: 0,
                open: 0.27,
                high: 0.27,
                low: 0.27,
                close: 0.27,
                volume: 0.0,
            }],
            reference: Some(Reference {
                zano_usdt: d("5.5"),
                fusd_usdt: d("1.001"),
                at: Instant::now(),
            }),
            node_test: None,
            reported: String::new(),
            quoting: false,
            hold: None,
            requoted: None,
            requote_now: false,
            took_over: false,
            alias_check: None,
            alias_pending: None,
            alias_status: String::new(),
            session_start: 0,
            node_url: "http://127.0.0.1:1".to_owned(), // nothing listens there: no node is asked
            fallback_node: "http://127.0.0.1:1".to_owned(),
            node_up: true,
            own_node_asked: Instant::now(),
            node_height: 0,
            network_fee: Some(10_000_000_000),
            unhedged: Decimal::ZERO,
            badges_renewed: None,
            wallet_view: WalletView::default(),
            assets: HashMap::new(),
            exchange_api: "http://127.0.0.1:1".to_owned(), // nothing listens there
            exchange: Vec::new(),
            hedge_rules: None,
            covers: HashMap::new(),
            owed: Decimal::ZERO,
            exchange_book: None,
            quote_caps: None,
            depth_notice: None,
            book: None,
            spendable: take::Funds {
                zano: Decimal::ZERO,
                fusd: Decimal::ZERO,
            },
            untakeable: HashSet::new(),
            startup: None,
            on_loading: &|_| {},
            sync_from: None,
            newest_hedged_fill: None,
            hedge_trouble: None,
            unknown_swaps: 0,
            exposure_since: 0,
        }
    }

    /// Starts an HTTP server on a local port that answers each request with what `answer` makes of its method,
    /// path, headers and JSON body: a status and a JSON reply. Returns its address. It lives as long as the tests run.
    fn serve(
        answer: impl Fn(&str, &str, &HashMap<String, String>, Value) -> (u16, Value) + Send + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let mut headers = HashMap::new();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let Some((name, value)) = header.trim().split_once(':') else {
                        break;
                    };
                    headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
                }
                let length = headers
                    .get("content-length")
                    .map_or(0, |length| length.parse().unwrap());
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let mut request = request_line.split(' ');
                let (method, path) = (request.next().unwrap(), request.next().unwrap());
                let (status, reply) = answer(
                    method,
                    path,
                    &headers,
                    serde_json::from_slice(&body).unwrap_or(Value::Null),
                );
                let reply = reply.to_string();
                write!(stream, "HTTP/1.1 {status} -\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            }
        });
        address
    }

    /// A stand-in for Zano Trade's private calls. It keeps orders and proposed swaps in memory and notes every
    /// call that changes something.
    #[derive(Default)]
    struct FakeDex {
        orders: Vec<Value>,
        /// What the site lists as matches on our orders.
        tips: Vec<Value>,
        calls: Vec<String>,
        orders_created: u64,
        /// Makes the site answer a confirmation with an error, as when it is down.
        confirm_fails: bool,
        /// How many times we applied to an order of someone else.
        applied: u64,
    }

    /// Starts the stand-in and returns its address and its state.
    fn fake_dex() -> (String, Arc<Mutex<FakeDex>>) {
        let state = Arc::new(Mutex::new(FakeDex::default()));
        let shared = state.clone();
        let site = serve(move |_, path, _, body| {
            assert_eq!(
                body["token"], "token",
                "every private call carries the login token"
            );
            let mut dex = shared.lock().unwrap();
            let data = match path {
                "/api/orders/get-user-page" => json!({"orders": dex.orders, "applyTips": dex.tips}),
                "/api/orders/create" => {
                    let order = &body["orderData"];
                    assert_eq!(
                        (&order["side"], &order["pairId"]),
                        (&json!("limit"), &json!(643))
                    );
                    let id = 1000 + dex.orders_created;
                    dex.orders_created += 1;
                    let (kind, price, amount) = (
                        order["type"].as_str().unwrap(),
                        order["price"].as_str().unwrap(),
                        order["amount"].as_str().unwrap(),
                    );
                    dex.calls.push(format!("create {kind} {amount} at {price}"));
                    dex.orders.push(json!({"id": id, "type": kind, "price": price, "amount": amount, "left": amount, "timestamp": "0"}));
                    json!({"id": id})
                }
                "/api/orders/cancel" => {
                    dex.calls.push(format!("cancel {}", body["orderId"]));
                    dex.orders.retain(|order| order["id"] != body["orderId"]);
                    Value::Null
                }
                "/api/dex/renew-bot" => {
                    dex.calls.push(format!("renew {}", body["orderId"]));
                    Value::Null
                }
                "/api/orders/apply-order" => {
                    let order = &body["orderData"];
                    dex.calls.push(format!(
                        "apply to {} with {}: {}",
                        order["id"].as_str().unwrap(),
                        order["connected_order_id"].as_str().unwrap(),
                        order["hex_raw_proposal"].as_str().unwrap()
                    ));
                    dex.applied += 1;
                    json!({"transactionId": 499 + dex.applied})
                }
                "/api/transactions/confirm" if dex.confirm_fails => {
                    return (500, json!({"success": false, "data": "Internal error"}));
                }
                "/api/transactions/confirm" | "/api/transactions/cancel" => {
                    let confirmed = path.ends_with("confirm");
                    dex.calls.push(format!(
                        "{} {}",
                        if confirmed { "confirm" } else { "refuse" },
                        body["transactionId"]
                    ));
                    let listed = dex
                        .tips
                        .iter()
                        .position(|tip| tip["id"] == body["transactionId"]);
                    if let Some(tip) = listed.map(|index| dex.tips.remove(index))
                        && confirmed
                    {
                        // A confirmed swap comes off the order it filled.
                        let order = dex
                            .orders
                            .iter_mut()
                            .find(|order| order["id"] == tip["connected_order_id"])
                            .unwrap();
                        let left =
                            d(order["left"].as_str().unwrap()) - d(tip["left"].as_str().unwrap());
                        order["left"] = json!(left.to_string());
                    }
                    Value::Null
                }
                other => panic!("unexpected call to {other}"),
            };
            (200, json!({"success": true, "data": data}))
        });
        (site, state)
    }

    /// A stand-in for NonKYC: a book around 3.188 USDT per ZANO, an account holding 100 ZANO and 420 USDT, and
    /// orders that trade when a test says so.
    #[derive(Default)]
    struct FakeExchange {
        orders: Vec<Value>,
        trades: Vec<Value>,
        calls: Vec<String>,
        /// Makes the exchange turn new orders down.
        refuses: bool,
    }

    /// Starts the stand-in and returns its address and its state.
    fn fake_exchange() -> (String, Arc<Mutex<FakeExchange>>) {
        let state = Arc::new(Mutex::new(FakeExchange::default()));
        let shared = state.clone();
        let api = serve(move |method, path, headers, body| {
            if path.starts_with("/market/orderbook") {
                return (
                    200,
                    json!({"bids": [{"price": "3.18", "quantity": "5"}], "asks": [{"price": "3.196", "quantity": "5"}]}),
                );
            }
            if path.starts_with("/market/getbysymbol") {
                return (
                    200,
                    json!({"priceDecimals": 4, "quantityDecimals": 2, "minQuote": 1}),
                );
            }
            // Everything else is the account's and must be signed.
            assert_eq!(headers.get("x-api-key").map(String::as_str), Some("key"));
            assert!(
                headers.contains_key("x-api-nonce")
                    && headers
                        .get("x-api-sign")
                        .is_some_and(|sign| sign.len() == 64)
            );
            let mut exchange = shared.lock().unwrap();
            match (method, path) {
                ("GET", "/balances") => {
                    let row = |asset: &str, available: &str, held: &str| json!({"asset": asset, "available": available, "held": held});
                    (
                        200,
                        json!([
                            row("XMR", "1", "0"),
                            row("USDT", "400", "20"),
                            row("ZANO", "100", "0"),
                            row("FUSD", "0", "0")
                        ]),
                    )
                }
                ("POST", "/createorder") if exchange.refuses => (
                    400,
                    json!({"error": {"code": 20001, "message": "Insufficient funds", "description": ""}}),
                ),
                ("POST", "/createorder") => {
                    assert_eq!(
                        (&body["symbol"], &body["type"]),
                        (&json!("ZANO/USDT"), &json!("limit"))
                    );
                    let (side, quantity, price) = (
                        body["side"].as_str().unwrap(),
                        body["quantity"].as_str().unwrap(),
                        body["price"].as_str().unwrap(),
                    );
                    exchange
                        .calls
                        .push(format!("create {side} {quantity} at {price}"));
                    let id = format!("ex{}", exchange.orders.len() + 1);
                    let order = json!({"id": id, "userProvidedId": body["userProvidedId"], "side": side, "quantity": quantity, "price": price,
                        "executedQuantity": "0.00", "status": "New", "createdAt": 1_800_000_000_000i64});
                    exchange.orders.push(order.clone());
                    (200, order)
                }
                ("POST", "/cancelorder") => {
                    exchange
                        .calls
                        .push(format!("cancel {}", body["id"].as_str().unwrap()));
                    let order = exchange
                        .orders
                        .iter_mut()
                        .find(|order| order["id"] == body["id"])
                        .unwrap();
                    order["status"] = json!("Cancelled");
                    (200, json!({"success": true, "id": body["id"]}))
                }
                ("GET", "/getorder/ex9") => (
                    400,
                    json!({"error": {"code": 20002, "message": "Error", "description": "Order pending creation"}}),
                ),
                ("GET", path) if path.starts_with("/getorder/") => {
                    let id = &path["/getorder/".len()..];
                    match exchange
                        .orders
                        .iter()
                        .find(|order| order["id"] == id || order["userProvidedId"] == id)
                    {
                        Some(order) => (200, order.clone()),
                        None => (
                            400,
                            json!({"error": {"code": 20002, "message": "Not Found", "description": "Order not found"}}),
                        ),
                    }
                }
                ("GET", path) if path.starts_with("/account/trades") => {
                    (200, json!(exchange.trades))
                }
                other => panic!("unexpected call {other:?}"),
            }
        });
        (api, state)
    }

    /// A stand-in for the wallet's side of a swap. It can read the proposals it was given, by their hex, and notes
    /// the ones it is told to accept.
    #[derive(Default)]
    struct FakeWallet {
        proposals: HashMap<String, swap::Proposal>,
        accepted: std::cell::RefCell<Vec<String>>,
        out_of_funds: std::cell::Cell<bool>,
        /// Makes it send the swap and lose its answer, as when the call times out after the wallet acted.
        loses_answer: std::cell::Cell<bool>,
        /// Makes it give no answer and do nothing.
        hangs: std::cell::Cell<bool>,
        /// The swaps it was asked to propose.
        proposed: std::cell::RefCell<Vec<String>>,
        /// Its transactions, newest first.
        transfers: std::cell::RefCell<Vec<wallet::Transfer>>,
    }

    impl SwapWallet for FakeWallet {
        fn swap_info(&self, proposal_hex: &str) -> Result<swap::Proposal> {
            self.proposals
                .get(proposal_hex)
                .cloned()
                .context("not a proposal this wallet can read")
        }

        fn accept_swap(&self, proposal_hex: &str) -> Result<String> {
            if self.out_of_funds.get() {
                // The wallet's own answer: it turned the call down.
                return Err(crate::rpc::Refused(
                    "ionic_swap_accept_proposal: WALLET_RPC_ERROR_CODE_NOT_ENOUGH_MONEY".to_owned(),
                )
                .into());
            }
            anyhow::ensure!(
                !self.hangs.get(),
                "ionic_swap_accept_proposal: timed out"
            );
            self.accepted.borrow_mut().push(proposal_hex.to_owned());
            let swap_tx = format!("{proposal_hex}{}", "0".repeat(62));
            if self.loses_answer.get() {
                // Sent, so it is in the wallet's history, as what it changed there.
                let proposal = &self.proposals[proposal_hex];
                let part = |funds: &swap::Funds, is_income| wallet::Subtransfer {
                    amount: funds.amount,
                    asset_id: funds.asset_id.clone(),
                    is_income,
                };
                let parts = (proposal.to_finalizer.iter().map(|funds| part(funds, true)))
                    .chain(proposal.to_initiator.iter().map(|funds| part(funds, false)));
                self.transfers.borrow_mut().insert(
                    0,
                    wallet::Transfer {
                        tx_hash: swap_tx,
                        height: 0,
                        timestamp: unix_now(),
                        tx_type: 0,
                        is_mining: false,
                        subtransfers: parts.collect(),
                    },
                );
                anyhow::bail!("ionic_swap_accept_proposal: timed out");
            }
            Ok(swap_tx)
        }

        fn propose_swap(
            &self,
            to: &str,
            give: (&str, u64),
            get: (&str, u64),
            fee: u64,
        ) -> Result<String> {
            let name = |asset: &str| if asset == ZANO { "ZANO" } else { "fUSD" };
            self.proposed.borrow_mut().push(format!(
                "to {to}: {} {} for {} {}, fee {fee}",
                give.1,
                name(give.0),
                get.1,
                name(get.0)
            ));
            Ok(format!("c0ffee{:02}", self.proposed.borrow().len()))
        }

        fn recent(&self, _count: usize) -> Result<Vec<wallet::Transfer>> {
            Ok(self.transfers.borrow().clone())
        }
    }

    #[test]
    fn orders_priced_under_fair_value_are_taken_and_withdrawn_when_no_longer_good() {
        let (site, dex) = fake_dex();
        let mut engine = engine(Path::new("unused"));
        engine.config.settings.trade_endpoint = site;
        engine.config.settings.min_requote_secs = 3600.0; // one set of quotes for the whole test
        engine.config.settings.taking = mm_ui::TakingSettings {
            enabled: true,
            min_edge_pct: 1.0,
            max_fusd: 25.0,
        };
        let settings = engine.config.settings.clone();
        (engine.quoting, engine.requote_now) = (true, true);
        engine.spendable = take::Funds {
            zano: d("1000"),
            fusd: d("1000"),
        };
        let wallet = FakeWallet::default();
        // What was asked of the site, apart from keeping the badges on our orders.
        let calls = || {
            let mut calls = std::mem::take(&mut dex.lock().unwrap().calls);
            calls.retain(|call| !call.starts_with("renew"));
            calls
        };
        let theirs = |id: u64,
                      kind: &str,
                      price: &str,
                      left: &str,
                      owner: &str|
         -> dex::BookOrder {
            serde_json::from_value(json!({"id": id, "type": kind, "price": price, "left": left,
                "min_per_apply_amount": null, "max_per_apply_amount": null, "user": {"address": owner}}))
            .unwrap()
        };
        // One round at a fair value, with these orders of others on the public book.
        let round = |engine: &mut Engine, fair: &str, book: Vec<dex::BookOrder>| {
            let wanted =
                quote::quotes(d(fair), d("0"), &settings, d("100000"), d("100000"), 4).unwrap();
            engine.book = Some(book);
            engine
                .quote_round(
                    &settings,
                    "token",
                    643,
                    Some(d(fair)),
                    Some(&wanted),
                    Some(&wallet),
                )
                .unwrap()
        };
        let swap = |fusd: i64, zano: i64, hash: &str| {
            let part = |asset: &str, amount: i64| wallet::Subtransfer {
                amount: amount.unsigned_abs(),
                asset_id: asset.to_owned(),
                is_income: amount > 0,
            };
            wallet::Transfer {
                tx_hash: hash.to_owned(),
                height: 0,
                timestamp: unix_now(),
                tx_type: 0,
                is_mining: false,
                subtransfers: vec![part(FUSD, fusd), part(ZANO, zano)],
            }
        };

        // Someone asks 0.171 ZANO for fUSD worth 0.18: 5 % under fair value. We place a bid of our own at their
        // price for the 25 fUSD the settings allow, and propose the swap to them: 4.275 ZANO for 25 fUSD, the
        // fee ours. Only then do the quotes go out, and the order for the take is not one of them.
        let ask = || theirs(42, "sell", "0.171", "100", "ZxAnn");
        let page = round(&mut engine, "0.18", vec![ask()]);
        let noted = calls();
        assert_eq!(
            noted[..2],
            ["create buy 25 at 0.171", "apply to 42 with 1000: c0ffee01"]
        );
        assert_eq!(noted.len(), 8); // and the six quotes
        assert_eq!(
            *wallet.proposed.borrow(),
            ["to ZxAnn: 4275000000000 ZANO for 250000 fUSD, fee 10000000000"]
        );
        let open = db::open_take(&engine.db).unwrap().unwrap();
        assert_eq!(
            (open.transaction_id, open.order_id, open.their_order_id),
            (500, 1000, 42)
        );
        // In the window it is level 0, and the quotes are numbered as if it were not there.
        let shown = our_orders(&page.orders, unix_now(), engine.take_order());
        let levels = |side| {
            let mut levels: Vec<u8> = shown
                .iter()
                .filter(|order| order.side == side)
                .map(|order| order.level)
                .collect();
            levels.sort();
            levels
        };
        assert_eq!(
            (levels(Side::Buy), levels(Side::Sell)),
            (vec![0, 1, 2, 3], vec![1, 2, 3])
        );

        // While their order stands and the price is good, we wait for its owner. Nothing more is asked, and
        // the quotes leave the order for the take alone.
        assert_eq!(round(&mut engine, "0.18", vec![ask()]).orders.len(), 7);
        assert_eq!(calls(), Vec::<String>::new());

        // Fair value falls to 0.172. Buying at 0.171 is now 0.35 % good after the fee, under the 1 % asked for:
        // the take is withdrawn, on the site and from the book. Their order is not tried again.
        assert_eq!(round(&mut engine, "0.172", vec![ask()]).orders.len(), 6);
        assert_eq!(calls(), ["refuse 500", "cancel 1000"]);
        assert_eq!(db::open_take(&engine.db).unwrap(), None);
        round(&mut engine, "0.18", vec![ask()]);
        assert_eq!(calls(), Vec::<String>::new());

        // Someone bids 0.19 for 10 fUSD: we sell into it. Its owner accepts, and the swap shows in the wallet:
        // 10 fUSD out, 1.9 ZANO in less the fee. That is a fill like any other, at level 0.
        let bid = || theirs(43, "buy", "0.19", "10", "ZxBob");
        round(&mut engine, "0.18", vec![ask(), bid()]);
        assert_eq!(
            calls(),
            ["create sell 10 at 0.19", "apply to 43 with 1007: c0ffee02"]
        );
        dex.lock()
            .unwrap()
            .orders
            .retain(|order| order["id"] != 1007); // filled, as the site sees it
        wallet
            .transfers
            .borrow_mut()
            .push(swap(-100_000, 1_890_000_000_000, "aa01"));
        round(&mut engine, "0.18", vec![ask()]);
        let fills = db::fills(&engine.db).unwrap();
        assert_eq!(
            (
                fills.len(),
                fills[0].transaction_id,
                fills[0].side,
                fills[0].level
            ),
            (1, 501, dex::Side::Sell, 0)
        );
        assert_eq!(
            (fills[0].fusd, fills[0].zano, fills[0].swap_tx.as_str()),
            (d("10"), d("1.9"), "aa01")
        );
        assert_eq!(db::open_take(&engine.db).unwrap(), None);
        calls();

        // The owner of the order we withdrew from had fetched our proposal while it was pending, and completes
        // it after all. That swap is found in the wallet and put on record too.
        wallet
            .transfers
            .borrow_mut()
            .insert(0, swap(250_000, -4_285_000_000_000, "aa02"));
        round(&mut engine, "0.18", vec![]);
        let fills = db::fills(&engine.db).unwrap();
        assert_eq!(fills.len(), 2);
        assert!(
            fills
                .iter()
                .any(|fill| fill.transaction_id == 500 && fill.swap_tx == "aa02")
        );
        assert_eq!(calls(), Vec::<String>::new());

        // A take that is out when quoting is paused is withdrawn: nobody would watch its price.
        round(
            &mut engine,
            "0.18",
            vec![theirs(44, "sell", "0.17", "5", "ZxCat")],
        );
        assert_eq!(
            calls(),
            ["create buy 5 at 0.17", "apply to 44 with 1008: c0ffee03"]
        );
        engine.quoting = false;
        round(
            &mut engine,
            "0.18",
            vec![theirs(44, "sell", "0.17", "5", "ZxCat")],
        );
        assert_eq!(calls(), ["refuse 502", "cancel 1008"]);
        assert_eq!(db::open_take(&engine.db).unwrap(), None);
    }

    #[test]
    fn swaps_are_answered_once_and_only_when_they_are_our_trade() {
        let (site, dex) = fake_dex();
        let mut engine = engine(Path::new("unused"));
        engine.config.settings.trade_endpoint = site;
        engine.config.settings.min_requote_secs = 3600.0; // one set of orders for the whole test
        let settings = engine.config.settings.clone();
        let wanted =
            quote::quotes(d("0.18"), d("0"), &settings, d("100000"), d("100000"), 4).unwrap();
        let funds = |(asset_id, amount): (&str, u64)| {
            vec![swap::Funds {
                asset_id: asset_id.to_owned(),
                amount,
            }]
        };
        let proposal = |receive, pay| swap::Proposal {
            to_finalizer: funds(receive),
            to_initiator: funds(pay),
            fee_paid_by_a: 10_000_000_000,
        };
        let mut wallet = FakeWallet::default();
        // "aa" takes 100 fUSD from our ask at 0.18054: we pay 100 fUSD and receive 18.054 ZANO. "bb" is the same
        // with one atomic unit of ZANO missing. "cc" sells 50 fUSD into our bid at 0.17946 for 8.973 ZANO.
        wallet.proposals.insert(
            "aa".to_owned(),
            proposal((ZANO, 18_054_000_000_000), (FUSD, 1_000_000)),
        );
        wallet.proposals.insert(
            "bb".to_owned(),
            proposal((ZANO, 18_053_999_999_999), (FUSD, 1_000_000)),
        );
        wallet.proposals.insert(
            "cc".to_owned(),
            proposal((FUSD, 500_000), (ZANO, 8_973_000_000_000)),
        );
        let round = |engine: &mut Engine, fair: &str| {
            engine
                .quote_round(
                    &settings,
                    "token",
                    643,
                    Some(d(fair)),
                    Some(&wanted),
                    Some(&wallet),
                )
                .unwrap()
        };
        let calls = || std::mem::take(&mut dex.lock().unwrap().calls);
        let list = |tips: Vec<Value>| dex.lock().unwrap().tips = tips;
        // A match on one of our orders as the site lists it, with or without the taker's proposal.
        let tip = |id: u64, taker: &str, order: u64, left: &str, proposal: Option<&str>| json!({"id": id, "type": taker, "price": "0", "left": left, "connected_order_id": order, "transaction": proposal.is_some(), "hex_raw_proposal": proposal});
        let accepted = || wallet.accepted.borrow().clone();

        // Quotes go up as orders 1000 to 1005; 1000 is the bid and 1001 the ask of level 1. With a wallet there
        // to answer swaps, they get the instant badge.
        (engine.quoting, engine.requote_now) = (true, true);
        round(&mut engine, "0.18");
        let noted = calls();
        assert_eq!(
            noted
                .iter()
                .filter(|call| call.starts_with("renew"))
                .count(),
            6
        );
        assert!(
            noted.contains(&"create buy 500 at 0.17946".to_owned())
                && noted.contains(&"create sell 500 at 0.18054".to_owned())
        );

        // A taker matched our ask but has sent no proposal: that is their move.
        list(vec![tip(9000, "buy", 1001, "100", None)]);
        round(&mut engine, "0.18");
        assert_eq!((calls(), accepted()), (vec![], vec![]));

        // The honest proposal is accepted, the site is told, and the fill shows with what it earned:
        // 18.054 ZANO for fUSD worth 18 at fair value, at 5.5 USDT per ZANO.
        list(vec![tip(9001, "buy", 1001, "100", Some("aa"))]);
        let orders = round(&mut engine, "0.18").orders;
        assert_eq!(
            (calls(), accepted()),
            (vec!["confirm 9001".to_owned()], vec!["aa".to_owned()])
        );
        assert_eq!(
            orders.iter().find(|order| order.id == 1001).unwrap().left,
            d("400")
        );
        let fills = engine.fills_view();
        let fill = &fills[0];
        assert_eq!(
            (
                fills.len(),
                fill.id,
                fill.side,
                fill.level,
                fill.price,
                fill.amount
            ),
            (1, 9001, Side::Sell, 1, 0.18054, 100.0)
        );
        assert_eq!(
            (
                fill.swap_tx.as_str(),
                fill.hedge.status,
                fill.network_fee_usd
            ),
            ("aa000000…0000", HedgeStatus::Unhedged, 0.0)
        );
        assert!((fill.gross_usd - 0.297).abs() < 1e-9, "{}", fill.gross_usd);
        assert_eq!(engine.unhedged, d("18.054"));

        // Should the site list that swap again, it is not answered a second time.
        list(vec![tip(9001, "buy", 1001, "100", Some("aa"))]);
        round(&mut engine, "0.18");
        assert_eq!((calls(), accepted().len()), (vec![], 1));

        // The site is down when it should hear of the next swap: the swap is done, and the site is told later.
        dex.lock().unwrap().confirm_fails = true;
        list(vec![tip(9003, "sell", 1000, "50", Some("cc"))]);
        round(&mut engine, "0.18");
        assert_eq!((calls(), accepted().len()), (vec![], 2));
        assert_eq!(db::fills_to_confirm(&engine.db).unwrap(), [9003]);
        dex.lock().unwrap().confirm_fails = false;
        round(&mut engine, "0.18");
        assert_eq!(
            (calls(), accepted().len()),
            (vec!["confirm 9003".to_owned()], 2)
        );
        engine.fills_view();
        assert_eq!(engine.unhedged, d("9.081")); // 18.054 in, 8.973 out

        // Turned down, each for its own reason: one unit short of our price; a proposal the wallet cannot read;
        // one for an order the engine never placed; and a taker on the same side as our order.
        dex.lock().unwrap().orders.push(json!({"id": 7, "type": "sell", "price": "0.2", "amount": "100", "left": "100", "timestamp": "0"}));
        list(vec![
            tip(9004, "buy", 1001, "100", Some("bb")),
            tip(9005, "buy", 1001, "100", Some("zz")),
            tip(9006, "buy", 7, "100", Some("aa")),
            tip(9007, "sell", 1001, "100", Some("aa")),
        ]);
        round(&mut engine, "0.18");
        assert_eq!(
            calls(),
            ["refuse 9004", "refuse 9005", "refuse 9006", "refuse 9007"]
        );
        // A good proposal the wallet cannot pay for is turned down on the site too, and remembered as dealt with.
        wallet.out_of_funds.set(true);
        list(vec![tip(9008, "buy", 1001, "100", Some("aa"))]);
        round(&mut engine, "0.18");
        wallet.out_of_funds.set(false);
        assert_eq!(calls(), ["refuse 9008"]);
        assert!(db::fill_known(&engine.db, 9008).unwrap());
        // So is a good proposal that arrives after fair value has risen above our ask.
        list(vec![tip(9009, "buy", 1001, "100", Some("aa"))]);
        round(&mut engine, "0.19");
        assert_eq!(calls(), ["refuse 9009"]);
        assert_eq!((accepted().len(), engine.fills_view().len()), (2, 2));

        // The fills are listed in a later run of the app too. A swap's block, once the node has given it, is on
        // record: its confirmations are counted without asking the node again, which here does not answer.
        engine.session_start = unix_now() + 1_000;
        engine.node_height = 3_928_141;
        db::fill_mined(&engine.db, 9001, 3_928_131).unwrap();
        let fills = engine.fills_view();
        let confirmations: Vec<u8> = fills.iter().map(|fill| fill.confirmations).collect();
        assert_eq!((fills[1].id, confirmations), (9001, vec![0, 10]));

        // Paused, or on hold, the engine answers nothing.
        list(vec![tip(9010, "buy", 1001, "100", Some("aa"))]);
        engine.quoting = false;
        round(&mut engine, "0.18");
        assert_eq!((calls(), accepted().len()), (vec![], 2));
        engine.quoting = true;
        engine.reference.as_mut().unwrap().at = Instant::now() - Duration::from_secs(60);
        round(&mut engine, "0.18");
        assert!(
            calls().iter().all(|call| call.starts_with("cancel ")),
            "only our orders come off the book"
        );
        assert_eq!(accepted().len(), 2);
    }

    #[test]
    fn fills_are_hedged_patiently_then_at_once_and_never_twice() {
        let (api, exchange) = fake_exchange();
        let mut engine = engine(Path::new("unused"));
        engine.exchange_api = api;
        engine.config.nonkyc_api_key = "key".to_owned();
        engine.config.nonkyc_api_secret = "secret".to_owned();
        let mut settings = engine.config.settings.clone();
        // "Limit, then market" with 20 s of patience and 0.25 % of slippage, for exposure above 15 ZANO.
        settings.hedge.enabled = true;
        settings.hedge.threshold_zano = 15.0;
        let calls = || std::mem::take(&mut exchange.lock().unwrap().calls);
        // A swap of ours that brought `zano` in or, if negative, took it out, logged as the engine logs one. The
        // reference price at the time was 3.2 USDT per ZANO.
        let fill = |engine: &Engine, id: u64, zano: &str, hedge: bool| {
            let side = if zano.starts_with('-') {
                dex::Side::Buy
            } else {
                dex::Side::Sell
            };
            let order = db::LoggedOrder {
                side,
                level: 1,
                price: d("0.32"),
            };
            let fill = swap::Fill {
                fusd: d("100"),
                zano: d(zano).abs(),
            };
            db::fill_started(
                &engine.db,
                id,
                1,
                &order,
                &fill,
                d("0.3185"),
                d("3.2"),
                hedge,
                unix_now(),
            )
            .unwrap();
            db::fill_answered(&engine.db, id, Ok(&format!("tx{id}"))).unwrap();
        };
        // Lets `secs` seconds pass: everything on record becomes that much older.
        let pass = |engine: &Engine, secs: i64| {
            let older = format!(
                "UPDATE fills SET started_at = started_at - {secs};
                 UPDATE hedges SET placed_at = placed_at - {secs}, closed_at = closed_at - {secs};
                 UPDATE hedge_cancellations SET time = time - {secs};"
            );
            engine.db.execute_batch(&older).unwrap();
        };
        let cancelled = |engine: &Engine| db::hedge_cancellations(&engine.db).unwrap();
        // Has the exchange trade `quantity` more of one of its orders, at `price`.
        let trade = |order: usize, quantity: &str, price: &str, fee: &str, done: bool| {
            let mut exchange = exchange.lock().unwrap();
            let traded =
                d(exchange.orders[order]["executedQuantity"].as_str().unwrap()) + d(quantity);
            exchange.orders[order]["executedQuantity"] = json!(traded.to_string());
            exchange.orders[order]["status"] = json!(if done { "Filled" } else { "Partly Filled" });
            let id = exchange.orders[order]["id"].clone();
            exchange
                .trades
                .push(json!({"orderid": id, "quantity": quantity, "price": price, "fee": fee}));
        };
        let open = |engine: &Engine| db::open_hedge(&engine.db).unwrap();

        // The account is read with the key. Its ZANO and USDT are kept, and the USDT is noted as low: 400 free,
        // under the warning level of 500.
        let detail = engine.read_exchange_account(&settings).unwrap().unwrap();
        assert_eq!(detail, "API key accepted · only 400 USDT on the account");
        let rows = engine.exchange_view(Some(d("3.2")), &settings);
        let listed: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row.asset.as_str(),
                    row.total,
                    row.in_orders,
                    row.usd_price,
                    row.stable,
                )
            })
            .collect();
        assert_eq!(
            listed,
            [
                ("ZANO", 100.0, 0.0, 3.2, false),
                ("USDT", 420.0, 20.0, 1.0, true)
            ]
        );

        // 10 ZANO in: under the threshold, so nothing is sent and the fill waits.
        fill(&engine, 1, "10", true);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(
            (calls(), engine.owed, engine.covers[&1].status),
            (vec![], d("10"), HedgeStatus::Waiting)
        );

        // 22 more: 32 ZANO are owed a sale. The first order rests at the best ask and shows in the window.
        fill(&engine, 2, "22", true);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["create sell 32 at 3.196"]);
        engine.update_books();
        assert_eq!(engine.covers[&1].status, HedgeStatus::Working);
        let shown = engine.hedge_order_view(&settings).unwrap();
        assert_eq!(
            (shown.side, shown.amount_zano, shown.price, shown.status),
            (Side::Sell, 32.0, 3.196, HedgeStatus::Working)
        );
        // While it rests nothing more is sent.
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), Vec::<String>::new());

        // 10 ZANO of it trade. That is recorded, and the order rests on.
        trade(0, "10", "3.196", "0.06392", false);
        engine.hedge_round(&settings).unwrap();
        assert_eq!((open(&engine).unwrap().filled, calls()), (d("10"), vec![]));

        // Its 20 seconds are up: what is left is cancelled, and the order is closed with what it traded.
        pass(&engine, 25);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["cancel ex1"]);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(open(&engine), None);
        // The 22 ZANO still owed go out priced to trade at once, no lower than 0.25 % under the mid of 3.188.
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["create sell 22 at 3.1801"]);
        trade(1, "22", "3.185", "0.14014", true);
        engine.hedge_round(&settings).unwrap();
        assert_eq!((open(&engine), calls()), (None, vec![]));

        // Nothing is owed now, and each fill carries its own share of the cost. The first, the older, was
        // covered by the 10 ZANO sold at 3.196: 0.04 USDT under its reference of 3.2. The second by the 22 at
        // 3.185: 0.33 under.
        engine.update_books();
        assert_eq!(engine.owed, d("0"));
        let (first, second) = (&engine.covers[&1], &engine.covers[&2]);
        assert_eq!(
            (first.status, first.price, first.slippage, first.fee),
            (HedgeStatus::Filled, d("3.196"), d("0.04"), d("0.06392"))
        );
        assert_eq!(
            (second.status, second.price, second.slippage, second.fee),
            (HedgeStatus::Filled, d("3.185"), d("0.33"), d("0.14014"))
        );

        // 30 ZANO out, to be bought back, and the exchange turns the order down. The hedge is given up at once:
        // nothing is owed, the fill says why, no order is left on record, and no later round tries again.
        pass(&engine, 10);
        fill(&engine, 3, "-30", true);
        exchange.lock().unwrap().refuses = true;
        engine.hedge_round(&settings).unwrap();
        exchange.lock().unwrap().refuses = false;
        let third = &engine.covers[&3];
        assert_eq!(
            (engine.owed, third.status, cancelled(&engine)[0].zano),
            (d("0"), HedgeStatus::Cancelled, d("-30"))
        );
        assert!(
            third
                .cancelled
                .as_ref()
                .unwrap()
                .contains("turned the order down")
        );
        assert_eq!(
            db::last_hedge(&engine.db)
                .unwrap()
                .unwrap()
                .on_exchange
                .unwrap()
                .0,
            "ex2"
        );
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), Vec::<String>::new());
        // The next fill is hedged for itself alone: 30 more ZANO out, and a purchase of 30 rests at the best bid.
        pass(&engine, 10);
        fill(&engine, 6, "-30", true);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["create buy 30 at 3.18"]);

        // Had the exchange's answer to that order been lost, it would be on record without the exchange's ID.
        // The next round finds it under its own name instead of placing it again.
        engine
            .db
            .execute(
                "UPDATE hedges SET exchange_id = NULL, created_ms = NULL WHERE closed_at IS NULL",
                [],
            )
            .unwrap();
        engine.hedge_round(&settings).unwrap();
        assert_eq!(
            (
                open(&engine).unwrap().on_exchange.unwrap().0.as_str(),
                calls()
            ),
            ("ex3", vec![])
        );
        trade(2, "30", "3.18", "0.1908", true);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(open(&engine), None);
        // An order on record that the exchange does not know may yet turn up there, so it is kept at first.
        let lost = hedge::Plan {
            side: dex::Side::Sell,
            quantity: d("50"),
            price: d("3.2"),
            crossing: false,
        };
        let lost = db::hedge_planned(&engine.db, &lost, unix_now()).unwrap();
        engine.hedge_round(&settings).unwrap();
        assert_eq!(open(&engine).map(|open| open.id), Some(lost.id));
        // Had the exchange given it an ID, it would be kept for good: such an order exists.
        let age = "UPDATE hedges SET placed_at = placed_at - 200 WHERE closed_at IS NULL";
        engine.db.execute(age, []).unwrap();
        db::hedge_sent(&engine.db, lost.id, "ex9", 0).unwrap();
        assert!(engine.hedge_round(&settings).is_err());
        assert_eq!(open(&engine).map(|open| open.id), Some(lost.id));
        // Without one, and long after any answer could still come, it is dropped, and nothing is owed for it.
        let unanswered = "UPDATE hedges SET exchange_id = NULL WHERE closed_at IS NULL";
        engine.db.execute(unanswered, []).unwrap();
        engine.hedge_round(&settings).unwrap();
        engine.update_books();
        assert_eq!(
            (open(&engine), engine.owed, calls()),
            (None, d("0"), vec![])
        );

        // A fill taken with hedging off is not hedged later; it only counts as exposure, as does the hedge that
        // was given up: 50 ZANO in and those 30 out. And with the switch off, ZANO that is owed a hedge stays
        // owed, with no order sent.
        pass(&engine, 10);
        fill(&engine, 4, "50", false);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(
            (
                calls(),
                engine.covers[&4].status,
                engine.owed,
                engine.unhedged
            ),
            (vec![], HedgeStatus::Unhedged, d("0"), d("20"))
        );
        fill(&engine, 5, "40", true);
        settings.hedge.enabled = false;
        engine.hedge_round(&settings).unwrap();
        engine.update_books();
        assert_eq!(
            (calls(), engine.owed, engine.unhedged),
            (vec![], d("40"), d("60"))
        );

        // A fill that is owed a hedge reads as waiting. It reads as stuck only while an order is called for and
        // the exchange cannot be asked; switched off, hedging is in no trouble.
        assert_eq!(engine.covers[&5].status, HedgeStatus::Waiting);
        engine.hedge_trouble = Some("no answer".to_owned());
        engine.update_books();
        assert_eq!(engine.covers[&5].status, HedgeStatus::Blocked);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(engine.hedge_trouble, None);

        // Switched on again a minute later, that fill is no longer fresh. Its hedge is not made late, at
        // whatever the price is by then: it is given up, with nothing sent, and stays as exposure.
        settings.hedge.enabled = true;
        pass(&engine, 60);
        engine.hedge_round(&settings).unwrap();
        let fifth = &engine.covers[&5];
        assert_eq!(
            (calls(), engine.owed, engine.unhedged, fifth.status),
            (vec![], d("0"), d("60"), HedgeStatus::Cancelled)
        );
        assert!(fifth.cancelled.as_ref().unwrap().contains("within 30 s"));

        // 40 ZANO in, fresh. The resting order runs out of time untouched, and the one that follows, priced to
        // trade at once, has sold 15 when it is cancelled in its turn. The other 25 are given up: one attempt,
        // and no chasing after the price.
        fill(&engine, 7, "40", true);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["create sell 40 at 3.196"]);
        pass(&engine, 25);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["cancel ex4"]);
        engine.hedge_round(&settings).unwrap();
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["create sell 40 at 3.1801"]);
        trade(4, "15", "3.185", "0.09555", false);
        pass(&engine, 5);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["cancel ex5"]);
        engine.hedge_round(&settings).unwrap();
        let seventh = &engine.covers[&7];
        assert_eq!(
            (open(&engine), engine.owed, seventh.status, seventh.hedged),
            (None, d("0"), HedgeStatus::Cancelled, d("15"))
        );
        assert!(seventh.cancelled.as_ref().unwrap().contains("15 of 40"));
        engine.hedge_round(&settings).unwrap();
        assert_eq!((calls(), engine.unhedged), (vec![], d("85")));
    }

    #[test]
    fn wallet_transactions_read_as_what_they_changed() {
        // As simplewallet lists them, with made-up IDs: a swap that brought ZANO in for fUSD, the registration
        // of an alias (0.1 ZANO and the 0.01 fee), and a deposit of an asset nobody has named, still waiting
        // for its block.
        let stranger = "f".repeat(64);
        let transfers: Vec<wallet::Transfer> = serde_json::from_value(json!([
            {"tx_hash": "aa11", "height": 3_928_131, "timestamp": 1_796_163_878, "tx_type": 0, "is_mining": false,
             "fee": 10_000_000_000u64, "remote_aliases": ["somebody"], "comment": "",
             "subtransfers": [{"amount": 3_197_569_859_820u64, "asset_id": ZANO, "is_income": true},
                              {"amount": 100_000, "asset_id": FUSD, "is_income": false}]},
            {"tx_hash": "bb22", "height": 3_928_047, "timestamp": 1_796_159_354, "tx_type": 4, "is_service": true,
             "subtransfers": [{"amount": 110_000_000_000u64, "asset_id": ZANO, "is_income": false}]},
            {"tx_hash": "cc33", "height": 0, "timestamp": 1_796_164_000,
             "subtransfers": [{"amount": 5, "asset_id": stranger, "is_income": true}]},
        ]))
        .unwrap();
        let assets = HashMap::from([
            (ZANO.to_owned(), ("ZANO".to_owned(), 12)),
            (FUSD.to_owned(), ("FUSD".to_owned(), 4)),
        ]);
        let view: Vec<WalletTx> = transfers
            .iter()
            .map(|transfer| wallet_tx(transfer, 3_928_141, &assets))
            .collect();
        let change = |ticker: &str, amount, decimals| TxChange {
            ticker: ticker.to_owned(),
            amount,
            decimals,
        };

        let swap = &view[0];
        assert_eq!(
            (swap.kind, swap.confirmations, swap.hash.as_str()),
            (TxKind::Swap, Some(10), "aa11")
        );
        assert_eq!(
            swap.changes,
            [change("ZANO", 3.19756985982, 4), change("fUSD", -10.0, 4)]
        );
        assert_eq!(
            (view[1].kind, &view[1].changes),
            (TxKind::AliasRegistration, &vec![change("ZANO", -0.11, 4)])
        );
        // No block yet, and an asset without known decimals is shown unscaled and says so.
        assert_eq!(
            (view[2].kind, view[2].confirmations),
            (TxKind::Received, None)
        );
        assert_eq!(
            view[2].changes,
            [change("smallest units of ffffff…ffff", 5.0, 0)]
        );

        // Plain transfers of ZANO out and in.
        let plain = |is_income| wallet::Transfer {
            tx_hash: String::new(),
            height: 1,
            timestamp: 0,
            tx_type: 0,
            is_mining: false,
            subtransfers: vec![wallet::Subtransfer {
                amount: 1,
                asset_id: ZANO.to_owned(),
                is_income,
            }],
        };
        assert_eq!(wallet_tx(&plain(false), 5, &assets).kind, TxKind::Sent);
        assert_eq!(wallet_tx(&plain(true), 5, &assets).kind, TxKind::Received);
    }

    #[test]
    fn the_public_node_stands_in_while_our_own_does_not_answer() {
        // Two stand-in nodes whose state the test sets: 0 is not answering, 1 catching up, 2 in sync.
        use std::sync::atomic::{AtomicU64, Ordering};
        let node = || {
            let state = Arc::new(AtomicU64::new(2));
            let shared = state.clone();
            let url = serve(move |_, _, _, _| match shared.load(Ordering::Relaxed) {
                0 => (500, json!({})),
                state => (
                    200,
                    json!({"result": {"height": 100, "daemon_network_state": state, "default_fee": 1}}),
                ),
            });
            (url, state)
        };
        let ((own, own_state), (public, public_state)) = (node(), node());
        let mut engine = engine(Path::new("unused"));
        engine.config.settings.node_url = own.clone();
        (engine.node_url, engine.fallback_node) = (own.clone(), public.clone());
        let retry_due = |engine: &mut Engine| {
            engine.own_node_asked = Instant::now().checked_sub(NODE_RETRY).unwrap()
        };

        // While our own node answers it is the one used, and the window has nothing to say.
        assert!(engine.find_node().unwrap().synced);
        assert_eq!((&engine.node_url, engine.node_notice()), (&own, None));

        // It stops answering: the public node takes over, and the window says so without calling it an error.
        own_state.store(0, Ordering::Relaxed);
        assert!(engine.find_node().unwrap().synced);
        let notice = engine.node_notice().unwrap();
        assert_eq!(engine.node_url, public);
        assert!(!notice.blocking && notice.text.contains(&own) && notice.text.contains(&public));

        // Our own node is asked again only now and then, and taken back only once it is in sync.
        own_state.store(2, Ordering::Relaxed);
        engine.find_node();
        assert_eq!(engine.node_url, public);
        own_state.store(1, Ordering::Relaxed);
        retry_due(&mut engine);
        engine.find_node();
        assert_eq!(engine.node_url, public);
        own_state.store(2, Ordering::Relaxed);
        retry_due(&mut engine);
        engine.find_node();
        assert_eq!((&engine.node_url, engine.node_notice()), (&own, None));

        // Neither answers: that is an error, and switching quoting on shows at once why nothing is quoted.
        own_state.store(0, Ordering::Relaxed);
        public_state.store(0, Ordering::Relaxed);
        assert!(engine.find_node().is_none());
        assert!(engine.node_notice().unwrap().blocking);
        let published = std::cell::RefCell::new(Vec::new());
        let publish = |data: AppData| published.borrow_mut().push(data);
        engine.apply(
            UiAction::SetQuoting(true),
            &mut mm_ui::mock::app_data(),
            &publish,
        );
        assert_eq!(published.borrow()[0].quote_hold.as_deref(), Some(NO_NODE));
        assert_eq!(engine.hold.as_deref(), Some(NO_NODE));
    }

    #[test]
    fn the_loading_screen_is_told_how_the_start_stands() {
        let seen = std::cell::RefCell::new(Vec::new());
        let on_loading = |loading: Loading| seen.borrow_mut().push(loading);
        let mut engine = engine(Path::new("unused"));
        engine.on_loading = &on_loading;
        engine.startup = Some(Loading::new(&STEPS));

        // The wallet's progress is measured from where it started reading, not from the first block.
        assert_eq!(sync_fraction(100, 100, 200), 0.0);
        assert_eq!(sync_fraction(100, 150, 200), 0.5);
        assert_eq!(sync_fraction(100, 260, 200), 1.0);
        assert_eq!(sync_fraction(200, 200, 200), 1.0);

        engine.step(
            STEP_NODE,
            StepState::Done,
            "localhost:11211 · block 200",
            None,
        );
        engine.step(
            STEP_WALLET,
            StepState::Running,
            "block 150 of 200",
            Some(0.5),
        );
        // A later round goes through the node step again: it stays done, and nothing new is told.
        engine.step(STEP_NODE, StepState::Running, "", None);
        let last = seen.borrow().last().unwrap().clone();
        assert_eq!(seen.borrow().len(), 2);
        assert_eq!(
            (last.steps[STEP_NODE].state, last.progress(), last.finished),
            (StepState::Done, 0.375, false)
        );
        // Once the start is over nothing more is told.
        engine.startup = None;
        engine.step(STEP_DEX, StepState::Done, "", None);
        assert_eq!(seen.borrow().len(), 2);
    }

    #[test]
    fn too_much_unhedged_exposure_puts_quoting_on_hold() {
        let mut engine = engine(Path::new("unused"));
        let settings = engine.config.settings.clone(); // pauses above 150 ZANO
        engine.unhedged = d("150");
        assert_eq!(engine.hold_reason(&settings), None);
        engine.unhedged = d("-150.01");
        assert_eq!(
            engine.hold_reason(&settings).as_deref(),
            Some(
                "unhedged exposure is -150.01 ZANO, past the limit of 150. To accept it and carry on, pause \
                 quoting and switch it on again"
            )
        );
    }

    #[test]
    fn quotes_are_sized_to_what_the_exchange_could_hedge() {
        let (site, dex) = fake_dex();
        let mut engine = engine(Path::new("unused"));
        engine.config.settings.trade_endpoint = site;
        engine.config.settings.min_requote_secs = 3600.0; // no requote for an hour, unless something overrides
        engine.config.nonkyc_api_key = "key".to_owned();
        engine.config.nonkyc_api_secret = "secret".to_owned();
        let mut settings = engine.config.settings.clone();
        settings.hedge.enabled = true;

        // The exchange's book around 3.2 USDT per ZANO. Within the 0.25 % a hedge may reach, 4 ZANO are bid
        // and 6 offered; much more waits further out. The account holds 100 ZANO and 10 USDT.
        let book = json!({
            "bids": [{"price": "3.196", "quantity": "4"}, {"price": "3.19", "quantity": "50"}],
            "asks": [{"price": "3.204", "quantity": "6"}, {"price": "3.22", "quantity": "50"}]});
        engine.exchange_book = Some(serde_json::from_value(book).unwrap());
        engine.exchange = serde_json::from_value(json!([
            {"asset": "ZANO", "available": "100", "held": "0"},
            {"asset": "USDT", "available": "10", "held": "0"}]))
        .unwrap();
        // A hedge could sell the 4 ZANO that are bid. It could buy only what 10 USDT pay for at the far end of
        // its reach with the fee on top, 3.2144 a ZANO, and that is less than the 6 on offer.
        let (buy, sell) = engine.hedge_capacity(&settings).unwrap();
        assert_eq!((buy.round_dp(4), sell), (d("3.111"), d("4")));
        // What is not known counts as nothing, and with the option or hedging off there is no limit at all.
        engine.exchange.clear();
        assert_eq!(engine.hedge_capacity(&settings), Some((d("0"), d("0"))));
        settings.hedge.size_to_depth = false;
        assert_eq!(engine.hedge_capacity(&settings), None);
        settings.hedge.size_to_depth = true;
        settings.hedge.enabled = false;
        assert_eq!(engine.hedge_capacity(&settings), None);

        // Quotes at the full sizes are on the book.
        let calls = || {
            let calls = std::mem::take(&mut dex.lock().unwrap().calls);
            let count = |kind: &str| calls.iter().filter(|call| call.starts_with(kind)).count();
            (count("create"), count("cancel"))
        };
        let wanted_with = |zano: &str, fusd: &str| {
            quote::quotes(d("0.18"), d("0"), &settings, d(zano), d(fusd), 4).unwrap()
        };
        let round = |engine: &mut Engine, wanted: &[Quote]| {
            let orders =
                engine.quote_round(&settings, "token", 643, Some(d("0.18")), Some(wanted), None);
            orders.unwrap().orders.len()
        };
        (engine.quoting, engine.requote_now) = (true, true);
        assert_eq!(round(&mut engine, &wanted_with("100000", "100000")), 6);
        assert_eq!(calls(), (6, 0));

        // Smaller sizes are wanted. As a matter of the wallet alone, the orders wait for the gap between
        // requotes to pass.
        let smaller = wanted_with("10", "20");
        assert_eq!(round(&mut engine, &smaller), 6);
        assert_eq!(calls(), (0, 0));
        // When it is the exchange that could no longer hedge what is on the book, they do not wait: the six
        // come off at once and the two that 10 ZANO and 20 fUSD allow go on.
        engine.quote_caps = Some((d("10"), d("20")));
        assert_eq!(round(&mut engine, &smaller), 2);
        assert_eq!(calls(), (2, 6));
        // Within the limit, nothing more is done.
        assert_eq!(round(&mut engine, &smaller), 2);
        assert_eq!(calls(), (0, 0));
    }

    #[test]
    fn quotes_are_placed_kept_replaced_and_pulled() {
        let (site, dex) = fake_dex();
        let file = std::env::temp_dir().join("unused-by-this-test.toml");
        let mut engine = engine(&file);
        engine.config.settings.trade_endpoint = site;
        engine.config.settings.min_requote_secs = 0.0;
        let settings = engine.config.settings.clone();
        // Takes the calls noted so far: how many creates, how many cancels, and the list.
        let calls = || {
            let calls = std::mem::take(&mut dex.lock().unwrap().calls);
            let count = |kind: &str| calls.iter().filter(|call| call.starts_with(kind)).count();
            (count("create"), count("cancel"), calls)
        };
        let wanted_at = |fair: &str| {
            quote::quotes(d(fair), d("0"), &settings, d("100000"), d("100000"), 4).unwrap()
        };
        let round = |engine: &mut Engine, settings: &Settings, fair: &str| {
            engine
                .quote_round(
                    settings,
                    "token",
                    643,
                    Some(d(fair)),
                    Some(&wanted_at(fair)),
                    None,
                )
                .unwrap()
                .orders
        };
        // An order someone placed by hand on the site before the app ran.
        dex.lock().unwrap().orders.push(json!({"id": 7, "type": "buy", "price": "0.1", "amount": "1", "left": "1", "timestamp": "0"}));

        // Paused: the book is read and nothing is touched.
        assert_eq!(round(&mut engine, &settings, "0.18").len(), 1);
        assert_eq!(calls().2, Vec::<String>::new());

        // Switched on: the old order goes and the six quotes of the settings are placed.
        (engine.quoting, engine.requote_now) = (true, true);
        let orders = round(&mut engine, &settings, "0.18");
        let (creates, cancels, noted) = calls();
        assert_eq!((creates, cancels), (6, 1));
        assert_eq!(noted[..2], ["cancel 7", "create buy 500 at 0.17946"]);
        assert!(noted.contains(&"create sell 2000 at 0.1818".to_owned()));
        assert_eq!(orders.len(), 6);
        assert!(engine.took_over && engine.hold.is_none());
        let logged: i64 = engine
            .db
            .query_row(
                "SELECT count(*) FROM orders WHERE fair = '0.18'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(logged, 6);

        // Nothing moved: the orders stay untouched. The same for a move within 0.15 %.
        round(&mut engine, &settings, "0.18");
        round(&mut engine, &settings, "0.18018");
        assert_eq!(calls().2, Vec::<String>::new());

        // Fair value up 0.2 %: all six are replaced, and the order log knows the old ones were cancelled.
        let orders = round(&mut engine, &settings, "0.18036");
        let (creates, cancels, ..) = calls();
        assert_eq!((creates, cancels, orders.len()), (6, 6, 6));
        assert_eq!(
            orders.iter().map(|order| order.price).min(),
            Some(d("0.1785564"))
        );
        let cancelled: i64 = engine
            .db
            .query_row(
                "SELECT count(*) FROM orders WHERE cancelled_at IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(cancelled, 6);

        // The same move inside the minimum gap between requotes changes nothing yet.
        let mut slow = settings.clone();
        slow.min_requote_secs = 3600.0;
        round(&mut engine, &slow, "0.19");
        assert_eq!(calls().2, Vec::<String>::new());
        // Saved settings, though, are quoted at once.
        engine.apply(
            UiAction::SaveSettings(slow.clone()),
            &mut mm_ui::mock::app_data(),
            &|_| {},
        );
        std::fs::remove_file(&file).unwrap();
        round(&mut engine, &slow, "0.19");
        assert_eq!(calls().0, 6);

        // A fill takes 180 fUSD off one order: the quotes are put back in full.
        dex.lock().unwrap().orders[0]["left"] = json!("320");
        round(&mut engine, &settings, "0.19");
        let (creates, cancels, ..) = calls();
        assert_eq!((creates, cancels), (6, 6));

        // The reference price goes stale: every order comes off the book and the reason is kept for the window.
        engine.reference.as_mut().unwrap().at = Instant::now() - Duration::from_secs(60);
        assert_eq!(round(&mut engine, &settings, "0.19").len(), 0);
        let (creates, cancels, ..) = calls();
        assert_eq!((creates, cancels), (0, 6));
        assert!(
            engine
                .hold
                .as_ref()
                .unwrap()
                .contains("reference price is 60 s old")
        );
        // Fresh prices, but fUSD at 0.95 USDT is off its peg by more than the 2 % allowed: still nothing is placed.
        engine.reference = Some(Reference {
            zano_usdt: d("5.5"),
            fusd_usdt: d("0.95"),
            at: Instant::now(),
        });
        assert_eq!(round(&mut engine, &settings, "0.19").len(), 0);
        assert_eq!(engine.hold.as_deref(), Some("fUSD trades at 0.95 USDT"));
        assert_eq!(calls().0, 0);
        // Back on the peg, the quotes return.
        engine.reference.as_mut().unwrap().fusd_usdt = d("0.999");
        assert_eq!(round(&mut engine, &settings, "0.19").len(), 6);
        assert!(engine.hold.is_none());
        calls();

        // Pausing leaves the orders alone; quitting takes them off, as the settings ask.
        engine.quoting = false;
        assert_eq!(round(&mut engine, &settings, "0.5").len(), 6);
        assert_eq!(calls().2, Vec::<String>::new());
        engine.leave();
        assert_eq!((calls().1, dex.lock().unwrap().orders.len()), (6, 0));
    }

    #[test]
    fn orders_placed_by_hand_survive_a_quit_without_quoting() {
        let (site, dex) = fake_dex();
        let mut engine = engine(Path::new("unused"));
        engine.config.settings.trade_endpoint = site;
        dex.lock().unwrap().orders.push(json!({"id": 7, "type": "buy", "price": "0.1", "amount": "1", "left": "1", "timestamp": "0"}));
        engine.leave(); // the engine never took the pair over
        assert_eq!(dex.lock().unwrap().orders.len(), 1);

        // With the setting off, even the engine's own orders stay.
        engine.took_over = true;
        engine.config.settings.risk.cancel_on_quit = false;
        engine.leave();
        assert_eq!(dex.lock().unwrap().orders.len(), 1);
    }

    fn book_orders() -> Vec<dex::BookOrder> {
        // Buys at 0.271, 0.2679 and 0.2423, one sell at 0.2679, all by "ZxExampleAddress".
        let mut reply: Value =
            serde_json::from_str(include_str!("../fixtures/dex_orders_page.json")).unwrap();
        serde_json::from_value(reply["data"].take()).unwrap()
    }

    #[test]
    fn book_levels_are_best_first_and_know_our_orders() {
        let mut orders = book_orders();
        orders[1].user.address = "ZxUs".to_owned(); // the buy at 0.2679
        let bids = book_levels(&orders, dex::Side::Buy, "ZxUs");
        assert_eq!(
            bids.iter().map(|level| level.price).collect::<Vec<_>>(),
            [0.271, 0.2679, 0.2423]
        );
        assert_eq!(
            bids.iter().map(|level| level.mine).collect::<Vec<_>>(),
            [false, true, false]
        );
        assert_eq!(bids[1].amount, 250.0);
        let asks = book_levels(&orders, dex::Side::Sell, "ZxUs");
        assert_eq!(
            (asks.len(), asks[0].price, asks[0].mine),
            (1, 0.2679, false)
        );

        // Two orders at one price are one level.
        orders[0].price = orders[1].price;
        let bids = book_levels(&orders, dex::Side::Buy, "ZxUs");
        assert_eq!((bids.len(), bids[0].amount, bids[0].mine), (2, 251.0, true));
    }

    #[test]
    fn our_orders_are_numbered_from_the_middle_out() {
        let order = |id, side, price: &str, left: &str| dex::Order {
            id,
            side,
            price: d(price),
            amount: d("100"),
            left: d(left),
            timestamp: "1000000".to_owned(), // 1000 s after the epoch
        };
        let orders = [
            order(1, dex::Side::Buy, "0.17", "100"),
            order(2, dex::Side::Sell, "0.19", "100"),
            order(3, dex::Side::Buy, "0.175", "40"),
            order(4, dex::Side::Sell, "0.185", "100"),
        ];
        let listed = our_orders(&orders, 1060, None);
        let line = |order: &mm_ui::Order| (order.id, order.side, order.level);
        assert_eq!(
            listed.iter().map(line).collect::<Vec<_>>(),
            [
                (2, Side::Sell, 2),
                (4, Side::Sell, 1),
                (3, Side::Buy, 1),
                (1, Side::Buy, 2)
            ]
        );
        assert_eq!((listed[2].filled, listed[2].age_secs), (60.0, 60));
    }

    #[test]
    fn candles_roll_forward_with_the_last_price() {
        let flat = |time, price| Candle {
            time,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: 0.0,
        };
        let mut candles = vec![flat(1000, 0.27)];

        // Within the newest candle's interval the price moves that candle.
        roll_forward(&mut candles, 0.28, 1100, 900);
        assert_eq!(candles.len(), 1);
        assert_eq!(
            (
                candles[0].open,
                candles[0].high,
                candles[0].low,
                candles[0].close
            ),
            (0.27, 0.28, 0.27, 0.28)
        );

        // Two and a bit intervals later there are two more candles, opening where the last one closed.
        roll_forward(&mut candles, 0.26, 1000 + 2 * 900 + 50, 900);
        assert_eq!(
            candles.iter().map(|candle| candle.time).collect::<Vec<_>>(),
            [1000, 1900, 2800]
        );
        assert_eq!((candles[1].open, candles[1].close), (0.28, 0.28));
        assert_eq!(
            (candles[2].open, candles[2].low, candles[2].close),
            (0.28, 0.26, 0.26)
        );

        // A long gap never grows the list past what the chart shows, and no price leaves it alone.
        roll_forward(&mut candles, 0.26, 10_000_050, 900);
        assert_eq!(candles.len(), CANDLES_SHOWN);
        assert_eq!(candles.last().unwrap().time, 10_000_000); // 2800 plus a whole number of 900 s steps
        let before = candles.clone();
        roll_forward(&mut candles, 0.0, 20_000_000, 900);
        assert_eq!(candles, before);
    }

    #[test]
    fn alias_names_follow_zano_rules() {
        assert_eq!(alias_problem("mm-node.01"), None);
        assert_eq!(alias_problem("abcdef"), None);
        assert_eq!(
            alias_problem("abcde"),
            Some("it needs 6 or more characters")
        );
        assert_eq!(alias_problem(""), Some("it needs 6 or more characters"));
        assert_eq!(
            alias_problem("MyAlias"),
            Some("only a-z, 0-9, - and . are allowed")
        );
        assert_eq!(
            alias_problem("with space"),
            Some("only a-z, 0-9, - and . are allowed")
        );
        assert_eq!(
            alias_problem("under_score"),
            Some("only a-z, 0-9, - and . are allowed")
        );
        assert_eq!(
            alias_problem("zañomm"),
            Some("only a-z, 0-9, - and . are allowed")
        );
        assert_eq!(
            alias_problem(&"a".repeat(256)),
            Some("it is longer than 255 characters")
        );
    }

    #[test]
    fn addresses_are_shortened_for_display() {
        assert_eq!(shorten("ZxC4abcdefgh9tQe", 4), "ZxC4…9tQe");
        assert_eq!(shorten("9e41c07a0123456789abcdef5b2d", 8), "9e41c07a…5b2d");
        assert_eq!(shorten("", 4), "");
        assert_eq!(shorten("short", 4), "short");
    }

    #[test]
    fn user_actions_take_effect() {
        let file =
            std::env::temp_dir().join(format!("mmnode-engine-{}.toml", crate::rpc::random_hex()));
        let mut engine = engine(&file);
        let published = std::cell::RefCell::new(Vec::new());
        let publish = |data: AppData| published.borrow_mut().push(data);
        let view = mm_ui::mock::app_data; // stands in for the view the user acted on

        // Saving puts the settings in force, corrected where they were unsafe, shows them and writes them to disk.
        let mut edited = engine.config.settings.clone();
        edited.levels[0].offset_pct = -1.0;
        edited.trade_endpoint = "https://example.invalid".to_owned();
        engine.apply(UiAction::SaveSettings(edited), &mut view(), &publish);
        assert_eq!(engine.config.settings.levels[0].offset_pct, 0.0);
        assert!(published.borrow()[0].settings == engine.config.settings);
        assert!(config::load(&file).unwrap().settings == engine.config.settings);
        // Another Zano Trade address means looking the pair up and logging in again there. The wallet stays.
        assert!(engine.pair_id.is_none() && engine.candles.is_empty());
        assert!(engine.session.as_ref().unwrap().login.is_none());

        // Another node means a new wallet session altogether.
        let mut edited = engine.config.settings.clone();
        edited.node_url = "http://other.invalid:11211".to_owned();
        engine.apply(UiAction::SaveSettings(edited), &mut view(), &publish);
        assert!(engine.session.is_none());

        // A new interval shows at once, with its candles to be loaded by the next round.
        engine.apply(UiAction::SetTimeframe(Timeframe::H1), &mut view(), &publish);
        let shown = published.borrow().last().unwrap().market.clone();
        assert_eq!(
            (engine.timeframe, shown.timeframe, shown.candles.len()),
            (Timeframe::H1, Timeframe::H1, 0)
        );

        // The Start button switches quoting on and asks for quotes at once; Pause switches it off again.
        engine.apply(UiAction::SetQuoting(true), &mut view(), &publish);
        assert!(engine.quoting && engine.requote_now && published.borrow().last().unwrap().quoting);
        engine.apply(UiAction::SetQuoting(false), &mut view(), &publish);
        assert!(
            !engine.quoting && !engine.requote_now && !published.borrow().last().unwrap().quoting
        );

        // The alias form: a name Zano would not take is answered at once, and never registered. Neither is a
        // good name the wallet cannot be asked about, nor one whose price the user has not been shown.
        engine.apply(
            UiAction::CheckAlias("Bad Name".to_owned()),
            &mut view(),
            &publish,
        );
        let shown = published.borrow().last().unwrap().alias.clone();
        assert_eq!(shown.name, None);
        let check = shown.check.unwrap();
        assert_eq!(
            (check.name.as_str(), check.problem.as_deref()),
            ("Bad Name", Some("only a-z, 0-9, - and . are allowed"))
        );
        for name in ["Bad Name", "good-name"] {
            engine.apply(
                UiAction::RegisterAlias(name.to_owned()),
                &mut view(),
                &publish,
            );
            let shown = published.borrow().last().unwrap().alias.clone();
            assert!(
                shown
                    .status
                    .starts_with(&format!("@{name} was not registered: ")),
                "{}",
                shown.status
            );
            assert!(engine.alias_pending.is_none());
        }
        // A new check clears the message of the refusal.
        engine.apply(
            UiAction::CheckAlias("other-name".to_owned()),
            &mut view(),
            &publish,
        );
        assert_eq!(published.borrow().last().unwrap().alias.status, "");
        // While one registration is under way no second one is started.
        engine.alias_pending = Some("first-name".to_owned());
        engine.alias_status = "under way".to_owned();
        engine.apply(
            UiAction::RegisterAlias("second-name".to_owned()),
            &mut view(),
            &publish,
        );
        assert_eq!(
            (
                engine.alias_pending.as_deref(),
                engine.alias_status.as_str()
            ),
            (Some("first-name"), "under way")
        );

        std::fs::remove_file(&file).unwrap();
    }

    /// A swap proposal that pays us `receive` for `pay`, each an asset and an amount in atomic units, with the
    /// network fee paid by the proposer.
    fn proposal(receive: (&str, u64), pay: (&str, u64)) -> swap::Proposal {
        let funds = |(asset_id, amount): (&str, u64)| {
            vec![swap::Funds {
                asset_id: asset_id.to_owned(),
                amount,
            }]
        };
        swap::Proposal {
            to_finalizer: funds(receive),
            to_initiator: funds(pay),
            fee_paid_by_a: 10_000_000_000,
        }
    }

    /// A match on one of our orders as Zano Trade lists it, with the taker's proposal.
    fn tip(id: u64, taker: &str, order: u64, left: &str, proposal: &str) -> Value {
        json!({"id": id, "type": taker, "price": "0", "left": left, "connected_order_id": order,
            "transaction": true, "hex_raw_proposal": proposal})
    }

    /// An engine quoting on a fake Zano Trade around a fair value of 0.18, its six orders placed: level 1 is the
    /// bid 1000 at 0.17946 and the ask 1001 at 0.18054, 500 fUSD each; level 2 the bid 1002 and the ask 1003 at
    /// 0.18108, 1000 fUSD each. `adjust` changes the settings first.
    fn swap_desk(
        adjust: impl FnOnce(&mut Settings),
    ) -> (Engine<'static>, Arc<Mutex<FakeDex>>, Settings, Vec<Quote>) {
        let (site, dex) = fake_dex();
        let mut engine = engine(Path::new("unused"));
        engine.config.settings.trade_endpoint = site;
        engine.config.settings.min_requote_secs = 3600.0; // one set of orders for the whole test
        adjust(&mut engine.config.settings);
        let settings = engine.config.settings.clone();
        let wanted =
            quote::quotes(d("0.18"), d("0"), &settings, d("100000"), d("100000"), 4).unwrap();
        (engine.quoting, engine.requote_now) = (true, true);
        swap_round(&mut engine, &settings, &wanted, &FakeWallet::default());
        dex.lock().unwrap().calls.clear();
        (engine, dex, settings, wanted)
    }

    fn swap_round(
        engine: &mut Engine,
        settings: &Settings,
        wanted: &[Quote],
        wallet: &FakeWallet,
    ) -> dex::UserPage {
        engine
            .quote_round(settings, "token", 643, Some(d("0.18")), Some(wanted), Some(wallet))
            .unwrap()
    }

    /// Logs a swap on our order 1 as the engine logs an accepted one, `ago` seconds back: we sold `fusd` for `zano`
    /// or, with `zano` negative, bought it. `hedge` says whether hedging was on.
    fn log_fill(engine: &Engine, id: u64, fusd: &str, zano: &str, hedge: bool, ago: i64) {
        let side = if zano.starts_with('-') {
            dex::Side::Buy
        } else {
            dex::Side::Sell
        };
        let order = db::LoggedOrder {
            side,
            level: 1,
            price: d("0.18"),
        };
        let fill = swap::Fill {
            fusd: d(fusd),
            zano: d(zano).abs(),
        };
        let started = unix_now() - ago;
        db::fill_started(&engine.db, id, 1, &order, &fill, d("0.18"), d("5.5"), hedge, started).unwrap();
        db::fill_answered(&engine.db, id, Ok(&format!("tx{id}"))).unwrap();
    }

    #[test]
    fn a_swap_whose_answer_was_lost_is_found_in_the_wallet_and_booked_not_refused() {
        // Hedging is off and unhedged exposure may reach 20 ZANO.
        let (mut engine, dex, settings, wanted) =
            swap_desk(|settings| settings.risk.pause_unhedged_zano = 20.0);
        let calls = || std::mem::take(&mut dex.lock().unwrap().calls);
        let mut wallet = FakeWallet::default();
        // "aa" takes 100 fUSD from our ask 1001 at 0.18054 for 18.054 ZANO, "bb" 50 fUSD of it for 9.027.
        wallet.proposals.insert("aa".to_owned(), proposal((ZANO, 18_054_000_000_000), (FUSD, 1_000_000)));
        wallet.proposals.insert("bb".to_owned(), proposal((ZANO, 9_027_000_000_000), (FUSD, 500_000)));
        dex.lock().unwrap().tips =
            vec![tip(9001, "buy", 1001, "100", "aa"), tip(9002, "buy", 1001, "50", "bb")];

        // The wallet sends "aa" but its answer is lost. The swap is neither confirmed nor refused, and nothing
        // more is answered: "bb" waits.
        wallet.loses_answer.set(true);
        swap_round(&mut engine, &settings, &wanted, &wallet);
        wallet.loses_answer.set(false);
        assert_eq!(calls(), Vec::<String>::new());
        assert_eq!(*wallet.accepted.borrow(), ["aa"]);
        assert!(!db::fill_known(&engine.db, 9002).unwrap());
        assert_eq!(
            engine.hold_reason(&settings).as_deref(),
            Some("the outcome of 1 swap(s) is not known yet; looking for them in the wallet's history")
        );

        // The next round finds it in the wallet's history: it went through, so it is confirmed to the site and
        // counted at once. "bb" is judged on the exposure "aa" added, and would take it to 27.081 ZANO.
        swap_round(&mut engine, &settings, &wanted, &wallet);
        assert_eq!(calls(), ["refuse 9002", "confirm 9001"]);
        assert_eq!(*wallet.accepted.borrow(), ["aa"]);
        assert_eq!((engine.unknown_swaps, engine.unhedged), (0, d("18.054")));
        let fills = engine.fills_view();
        assert_eq!((fills.len(), fills[0].id, fills[0].swap_tx.as_str()), (1, 9001, "aa000000…0000"));
        // Its transaction is now on record and cannot settle another swap.
        assert!(db::swap_known(&engine.db, &format!("aa{}", "0".repeat(62))).unwrap());
    }

    #[test]
    fn a_swap_that_never_shows_in_the_wallet_holds_quoting_and_is_then_turned_down() {
        let (mut engine, dex, settings, wanted) = swap_desk(|_| {});
        let calls = || std::mem::take(&mut dex.lock().unwrap().calls);
        let mut wallet = FakeWallet::default();
        wallet.proposals.insert("aa".to_owned(), proposal((ZANO, 18_054_000_000_000), (FUSD, 1_000_000)));
        wallet.proposals.insert("bb".to_owned(), proposal((ZANO, 9_027_000_000_000), (FUSD, 500_000)));
        dex.lock().unwrap().tips = vec![tip(9001, "buy", 1001, "100", "aa")];

        // The wallet gives no answer at all.
        wallet.hangs.set(true);
        swap_round(&mut engine, &settings, &wanted, &wallet);
        wallet.hangs.set(false);
        assert_eq!((calls(), engine.unknown_swaps), (vec![], 1));

        // While its outcome is unknown, our orders come off the book and no swap is answered.
        dex.lock().unwrap().tips.push(tip(9002, "buy", 1001, "50", "bb"));
        swap_round(&mut engine, &settings, &wanted, &wallet);
        let noted = calls();
        assert!(noted.len() == 6 && noted.iter().all(|call| call.starts_with("cancel ")), "{noted:?}");
        assert!(engine.hold.as_deref().unwrap().starts_with("the outcome of 1 swap(s) is not known yet"));
        assert!(wallet.accepted.borrow().is_empty());

        // Ten minutes on it is still not in the wallet's history: the wallet never sent it, so it is turned down
        // on the site. Quoting may go on. "bb" is refused as well, its order having come off the book.
        engine
            .db
            .execute("UPDATE fills SET started_at = started_at - 601 WHERE transaction_id = 9001", [])
            .unwrap();
        swap_round(&mut engine, &settings, &wanted, &wallet);
        assert_eq!(calls(), ["refuse 9001", "refuse 9002"]);
        assert_eq!((engine.unknown_swaps, engine.hold_reason(&settings)), (0, None));
        assert!(db::unanswered_fills(&engine.db).unwrap().is_empty());
        // A swap that never happened counts as no fill at all.
        assert_eq!(db::fills_since(&engine.db, 0).unwrap(), 0);
        assert!(engine.fills_view().is_empty() && wallet.accepted.borrow().is_empty());
    }

    #[test]
    fn swaps_in_one_round_are_judged_on_what_those_before_them_left() {
        // Hedging is off and unhedged exposure may reach 120 ZANO.
        let (mut engine, dex, settings, wanted) =
            swap_desk(|settings| settings.risk.pause_unhedged_zano = 120.0);
        let calls = || std::mem::take(&mut dex.lock().unwrap().calls);
        let mut wallet = FakeWallet::default();
        // "dd" and "ee" each take 300 fUSD of the 500 that our ask 1001 offers at 0.18054, for 54.162 ZANO. "ff"
        // takes 600 fUSD from the ask 1003 at 0.18108 for 108.648 ZANO. "cc" sells 50 fUSD into our bid 1000 at
        // 0.17946 for 8.973 ZANO.
        wallet.proposals.insert("dd".to_owned(), proposal((ZANO, 54_162_000_000_000), (FUSD, 3_000_000)));
        wallet.proposals.insert("ee".to_owned(), proposal((ZANO, 54_162_000_000_000), (FUSD, 3_000_000)));
        wallet.proposals.insert("ff".to_owned(), proposal((ZANO, 108_648_000_000_000), (FUSD, 6_000_000)));
        wallet.proposals.insert("cc".to_owned(), proposal((FUSD, 500_000), (ZANO, 8_973_000_000_000)));

        // All three arrive in one round, and the site still shows 500 fUSD on 1001 until it hears of the first.
        // "dd" is taken. "ee" would keep exposure within the limit but no longer fits in what is left of the
        // order. "ff" fits its order and would take unhedged exposure to 162.81 ZANO.
        dex.lock().unwrap().tips = vec![
            tip(9001, "buy", 1001, "300", "dd"),
            tip(9002, "buy", 1001, "300", "ee"),
            tip(9003, "buy", 1003, "600", "ff"),
        ];
        swap_round(&mut engine, &settings, &wanted, &wallet);
        assert_eq!(calls(), ["refuse 9002", "refuse 9003", "confirm 9001"]);
        assert_eq!((wallet.accepted.borrow().clone(), engine.unhedged), (vec!["dd".to_owned()], d("54.162")));

        // A swap that brings exposure down is taken.
        dex.lock().unwrap().tips = vec![tip(9004, "sell", 1000, "50", "cc")];
        swap_round(&mut engine, &settings, &wanted, &wallet);
        assert_eq!(calls(), ["confirm 9004"]);
        assert_eq!(engine.unhedged, d("45.189"));

        // Past the limit, a swap may still bring exposure back, never take it further. With hedging on, the
        // hedge covers it.
        let mut tighter = settings.clone();
        tighter.risk.pause_unhedged_zano = 40.0;
        assert_eq!(engine.swap_limit(&tighter, dex::Side::Buy, d("1"), false), None);
        assert_eq!(
            engine.swap_limit(&tighter, dex::Side::Sell, d("1"), false).as_deref(),
            Some("it would take unhedged exposure to 46.19 ZANO, past the limit of 40")
        );
        assert_eq!(engine.swap_limit(&tighter, dex::Side::Sell, d("1"), true), None);
        // Two swaps were taken this hour; with two allowed, a third is not.
        tighter.risk.max_fills_per_hour = 2.0;
        assert_eq!(
            engine.swap_limit(&tighter, dex::Side::Sell, d("1"), true).as_deref(),
            Some("2 swaps in the last hour already, the most allowed is 2")
        );
    }

    #[test]
    fn quoting_holds_at_the_activity_limits_until_they_lift() {
        /// The engine's settings with one activity limit set as `set` sets it and the others off.
        fn only(engine: &Engine, set: impl FnOnce(&mut mm_ui::RiskSettings)) -> Settings {
            let mut settings = engine.config.settings.clone();
            settings.risk.max_fills_per_hour = 0.0;
            settings.risk.max_hedge_failures_per_hour = 0.0;
            settings.risk.max_daily_loss_usd = 0.0;
            set(&mut settings.risk);
            settings
        }

        // Swaps in the last hour. Each brings in ZANO worth what it cost: 100 fUSD for 18.2 ZANO at 5.5 USDT.
        let engine = engine(Path::new("unused"));
        let settings = only(&engine, |risk| risk.max_fills_per_hour = 2.0);
        log_fill(&engine, 1, "100", "18.2", true, 0);
        assert_eq!(engine.hold_reason(&settings), None);
        log_fill(&engine, 2, "100", "18.2", true, 0);
        assert_eq!(
            engine.hold_reason(&settings).as_deref(),
            Some("2 swaps in the last hour, the most allowed is 2")
        );
        engine.db.execute_batch("UPDATE fills SET started_at = started_at - 3601").unwrap();
        assert_eq!(engine.hold_reason(&settings), None);

        // Hedges given up in the last hour.
        let engine = self::engine(Path::new("unused"));
        let settings = only(&engine, |risk| risk.max_hedge_failures_per_hour = 3.0);
        let give_up = || db::hedge_cancelled(&engine.db, d("5"), "the exchange refused it", unix_now()).unwrap();
        give_up();
        give_up();
        assert_eq!(engine.hold_reason(&settings), None);
        give_up();
        assert_eq!(
            engine.hold_reason(&settings).as_deref(),
            Some("3 hedges given up in the last hour, the most allowed is 3")
        );
        engine.db.execute_batch("UPDATE hedge_cancellations SET time = time - 3601").unwrap();
        assert_eq!(engine.hold_reason(&settings), None);

        // Today's loss. 100 fUSD sold for 10 ZANO: at today's 1.001 USDT a fUSD and 5.5 a ZANO, 45.10 USD down.
        let engine = self::engine(Path::new("unused"));
        let settings = only(&engine, |risk| risk.max_daily_loss_usd = 40.0);
        log_fill(&engine, 1, "100", "10", false, 0);
        let held = engine.hold_reason(&settings).unwrap();
        assert!(
            held.starts_with("today's trading is down 45.1")
                && held.ends_with(" USD at today's prices, past the daily limit of 40; quoting resumes at midnight UTC"),
            "{held}"
        );
        assert_eq!(engine.hold_reason(&only(&engine, |risk| risk.max_daily_loss_usd = 50.0)), None);
        // A loss from an earlier day does not count.
        engine.db.execute_batch("UPDATE fills SET started_at = started_at - 86400").unwrap();
        assert_eq!(engine.hold_reason(&settings), None);
    }

    #[test]
    fn unhedged_exposure_outlives_a_restart_until_a_person_accepts_it() {
        let mut engine = engine(Path::new("unused"));
        let settings = engine.config.settings.clone(); // pauses above 150 ZANO
        db::set_exposure_since(&engine.db, unix_now() - 3600).unwrap();
        engine.exposure_since = db::exposure_since(&engine.db).unwrap();
        // A swap taken with hedging off brought in 200 ZANO that nothing will hedge.
        log_fill(&engine, 1, "1000", "200", false, 10);
        engine.update_books();
        assert_eq!(engine.unhedged, d("200"));
        assert!(engine.hold_reason(&settings).unwrap().starts_with("unhedged exposure is 200 ZANO"));

        // The app restarts, perhaps with nobody watching. The exposure is still there and still holds quoting.
        engine.session_start = unix_now();
        engine.exposure_since = db::exposure_since(&engine.db).unwrap();
        engine.unhedged = Decimal::ZERO;
        engine.update_books();
        assert_eq!(engine.unhedged, d("200"));

        // Switching quoting on in the window is a person accepting it: it is counted afresh from now, in this run
        // and in the next.
        let publish = |_: AppData| {};
        engine.apply(UiAction::SetQuoting(true), &mut mm_ui::mock::app_data(), &publish);
        assert_eq!(engine.unhedged, d("0"));
        assert!(engine.quoting && engine.hold_reason(&settings).is_none());
        assert_eq!(db::exposure_since(&engine.db).unwrap(), engine.exposure_since);
        // Exposure taken on after that counts. Under the limit, switching quoting on again does not wipe it.
        log_fill(&engine, 2, "250", "50", false, 0);
        engine.update_books();
        let accepted_at = engine.exposure_since;
        engine.apply(UiAction::SetQuoting(false), &mut mm_ui::mock::app_data(), &publish);
        engine.apply(UiAction::SetQuoting(true), &mut mm_ui::mock::app_data(), &publish);
        assert_eq!((engine.unhedged, engine.exposure_since), (d("50"), accepted_at));
    }

    #[test]
    fn a_hedge_that_trades_in_part_gives_up_only_what_it_was_for() {
        let (api, exchange) = fake_exchange();
        let mut engine = engine(Path::new("unused"));
        engine.exchange_api = api;
        engine.config.nonkyc_api_key = "key".to_owned();
        engine.config.nonkyc_api_secret = "secret".to_owned();
        let mut settings = engine.config.settings.clone();
        settings.hedge.enabled = true;
        settings.hedge.threshold_zano = 15.0;
        engine.read_exchange_account(&settings).unwrap().unwrap();
        let calls = || std::mem::take(&mut exchange.lock().unwrap().calls);
        // A swap of ours that brought in `zano`, owed a sale, at a reference of 3.2 USDT per ZANO.
        let fill = |engine: &Engine, id: u64, zano: &str| {
            let order = db::LoggedOrder {
                side: dex::Side::Sell,
                level: 1,
                price: d("0.32"),
            };
            let fill = swap::Fill {
                fusd: d("100"),
                zano: d(zano),
            };
            db::fill_started(&engine.db, id, 1, &order, &fill, d("0.3185"), d("3.2"), true, unix_now())
                .unwrap();
            db::fill_answered(&engine.db, id, Ok(&format!("tx{id}"))).unwrap();
        };
        let pass = |engine: &Engine, secs: i64| {
            let older = format!(
                "UPDATE fills SET started_at = started_at - {secs};
                 UPDATE hedges SET placed_at = placed_at - {secs}, closed_at = closed_at - {secs};"
            );
            engine.db.execute_batch(&older).unwrap();
        };

        // 40 ZANO in. The resting order goes unfilled, and the 40 go out priced to trade at once.
        fill(&engine, 1, "40");
        engine.hedge_round(&settings).unwrap();
        pass(&engine, 25);
        engine.hedge_round(&settings).unwrap();
        engine.hedge_round(&settings).unwrap();
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["create sell 40 at 3.196", "cancel ex1", "create sell 40 at 3.1801"]);

        // While it works, a swap brings in 20 ZANO more. The order trades 30 of its 40, and its time runs out.
        fill(&engine, 2, "20");
        let mut book = exchange.lock().unwrap();
        book.orders[1]["executedQuantity"] = json!("30");
        book.orders[1]["status"] = json!("Partly Filled");
        book.trades.push(json!({"orderid": "ex2", "quantity": "30", "price": "3.185", "fee": "0.1911"}));
        drop(book);
        engine.hedge_round(&settings).unwrap();
        pass(&engine, 5);
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["cancel ex2"]);

        // Closed with 30 traded. The 10 it missed are given up; the later 20 were never part of it and are
        // still owed, so they get an order of their own.
        engine.hedge_round(&settings).unwrap();
        let cancelled = db::hedge_cancellations(&engine.db).unwrap();
        assert_eq!((cancelled.len(), cancelled[0].zano, engine.owed), (1, d("10"), d("20")));
        assert_eq!(engine.unhedged, d("30"));
        engine.hedge_round(&settings).unwrap();
        assert_eq!(calls(), ["create sell 20 at 3.196"]);
    }

    #[test]
    fn fair_value_follows_fusd_off_its_peg() {
        // fUSD at 1.001 USDT and ZANO at 5.5: a fUSD is worth 0.182 ZANO.
        assert_eq!(fair_value(d("1.001"), d("5.5")), Some(d("0.182")));
        // fUSD at 0.99 is counted at 0.99, not at 1 USD.
        assert_eq!(fair_value(d("0.99"), d("5.5")), Some(d("0.18")));
        assert_eq!(fair_value(d("1"), d("0")), None);
        assert_eq!(fair_value(d("0"), d("5.5")), None);
        // The engine quotes around it: its NonKYC prices are 1.001 USDT a fUSD and 5.5 a ZANO.
        let engine = engine(Path::new("unused"));
        assert_eq!(engine.fair(ReferenceSource::ExchangeMid, Some(d("0.2"))), Some(d("0.182")));
        assert_eq!(engine.fair(ReferenceSource::DexMid, Some(d("0.2"))), Some(d("0.2")));
        assert_eq!(engine.fair(ReferenceSource::Manual, Some(d("0.2"))), None);
    }
}
