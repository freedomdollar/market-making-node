//! Sample data matching the design mock-ups. Use it to run the UI before the
//! engine exists, then replace it with live data.
//!
//! Every figure here is illustrative.

use crate::model::*;

/// 2026-12-01 00:00 UTC.
const DAY: i64 = 1_796_083_200;
const UTC_OFFSET: i32 = 3_600;
/// "Now" in the mock: 19:54 local time.
const NOW: i64 = DAY + 19 * 3_600 + 54 * 60 - UTC_OFFSET as i64;

/// The fUSD asset ID published at launch. Check it against the Zano explorer
/// before trading with real funds.
pub const FUSD_ASSET_ID: &str = "86143388bd056a8f0bab669f78f14873fac8e2dd8d57898cdb725a2d5e2e4f8f";

fn local(h: i64, m: i64, s: i64) -> i64 {
    DAY + h * 3_600 + m * 60 + s - i64::from(UTC_OFFSET)
}

pub fn settings() -> Settings {
    Settings {
        node_url: "http://localhost:11211".to_owned(),
        trade_endpoint: "https://trade.zano.org".to_owned(),
        reference: ReferenceSource::ExchangeMid,
        fusd_value_usd: 1.0,
        quote_bids: true,
        quote_asks: true,
        levels: vec![
            QuoteLevel {
                offset_pct: 0.30,
                size: 500.0,
            },
            QuoteLevel {
                offset_pct: 0.60,
                size: 1_000.0,
            },
            QuoteLevel {
                offset_pct: 1.00,
                size: 2_000.0,
            },
        ],
        requote_move_pct: 0.15,
        min_requote_secs: 30.0,
        skew_enabled: true,
        max_skew_pct: 0.20,
        hedge: HedgeSettings {
            enabled: true,
            exchange: Exchange::NonKyc,
            market: HedgeMarket::ZanoUsdt,
            order_type: HedgeOrderType::LimitThenMarket,
            threshold_zano: 25.0,
            limit_wait_secs: 20.0,
            max_slippage_pct: 0.25,
            fee_pct: 0.20,
            size_to_depth: true,
        },
        taking: TakingSettings::default(),
        risk: RiskSettings {
            max_zano_in_bids: 1_000.0,
            max_fusd_in_asks: 5_000.0,
            pause_unhedged_zano: 150.0,
            stale_reference_secs: 15.0,
            peg_deviation_pct: 2.0,
            min_usdt_warning: 500.0,
            cancel_on_quit: true,
            notify_hedge_failure: true,
            max_fills_per_hour: 30.0,
            max_hedge_failures_per_hour: 3.0,
            max_daily_loss_usd: 100.0,
        },
    }
}

/// 64 candles ending at the mock "now". Deterministic per timeframe.
pub fn candles(tf: Timeframe) -> Vec<Candle> {
    let mut seed: u64 = match tf {
        Timeframe::M5 => 11,
        Timeframe::M15 => 7,
        Timeframe::H1 => 23,
        Timeframe::H4 => 41,
        Timeframe::D1 => 59,
    };
    let mut rnd = move || {
        seed = (seed * 1_664_525 + 1_013_904_223) % 4_294_967_296;
        seed as f64 / 4_294_967_296.0
    };
    let step = tf.seconds();
    let end = NOW.div_euclid(step) * step;
    let n = 64;
    let mut close = 0.17937;
    let mut out = Vec::with_capacity(n);
    // Walk backwards so the last candle closes on the last traded price.
    for i in 0..n {
        let open = close + (rnd() - 0.5) * 0.0011 + (0.1787 - close) * 0.1;
        let high = open.max(close) + rnd() * 0.00032;
        let low = open.min(close) - rnd() * 0.00032;
        let volume = 180.0 + rnd() * rnd() * 2_600.0;
        out.push(Candle {
            time: end - i as i64 * step,
            open,
            high,
            low,
            close,
            volume,
        });
        close = open;
    }
    out.reverse();
    out
}

fn book(levels: &[(f64, f64, bool)]) -> Vec<BookLevel> {
    levels
        .iter()
        .map(|&(price, amount, mine)| BookLevel {
            price,
            amount,
            mine,
        })
        .collect()
}

pub fn market() -> Market {
    Market {
        timeframe: Timeframe::M15,
        candles: candles(Timeframe::M15),
        asks: book(&[
            (0.17937, 320.0, true),
            (0.17952, 150.0, false),
            (0.17964, 742.5, false),
            (0.17990, 1_000.0, true),
            (0.18011, 410.0, false),
            (0.18025, 96.2, false),
            (0.18062, 2_000.0, true),
            (0.18080, 1_315.0, false),
            (0.18104, 250.0, false),
            (0.18133, 880.0, false),
            (0.18170, 2_400.0, false),
            (0.18215, 505.75, false),
            (0.18260, 3_100.0, false),
            (0.18310, 1_240.0, false),
            (0.18375, 2_900.0, false),
            (0.18440, 760.0, false),
        ]),
        bids: book(&[
            (0.17829, 500.0, true),
            (0.17815, 210.0, false),
            (0.17802, 640.0, false),
            (0.17776, 1_000.0, true),
            (0.17760, 325.4, false),
            (0.17741, 120.0, false),
            (0.17704, 2_000.0, true),
            (0.17688, 975.0, false),
            (0.17662, 300.0, false),
            (0.17630, 1_450.0, false),
            (0.17595, 2_250.0, false),
            (0.17550, 610.0, false),
            (0.17500, 3_600.0, false),
            (0.17455, 1_180.0, false),
            (0.17390, 2_700.0, false),
            (0.17320, 940.0, false),
        ]),
        last_price: 0.17937,
        last_was_uptick: true,
        reference_price: 5.5919,
        fair_price: 0.17883,
        volume_24h: 48_210.0,
        orders: vec![
            Order {
                id: 6,
                side: Side::Sell,
                level: 3,
                price: 0.18062,
                amount: 2_000.0,
                filled: 0.0,
                age_secs: 372,
            },
            Order {
                id: 5,
                side: Side::Sell,
                level: 2,
                price: 0.17990,
                amount: 1_000.0,
                filled: 0.0,
                age_secs: 372,
            },
            Order {
                id: 4,
                side: Side::Sell,
                level: 1,
                price: 0.17937,
                amount: 500.0,
                filled: 180.0,
                age_secs: 372,
            },
            Order {
                id: 1,
                side: Side::Buy,
                level: 1,
                price: 0.17829,
                amount: 500.0,
                filled: 0.0,
                age_secs: 372,
            },
            Order {
                id: 2,
                side: Side::Buy,
                level: 2,
                price: 0.17776,
                amount: 1_000.0,
                filled: 0.0,
                age_secs: 372,
            },
            Order {
                id: 3,
                side: Side::Buy,
                level: 3,
                price: 0.17704,
                amount: 2_000.0,
                filled: 0.0,
                age_secs: 372,
            },
        ],
        last_requote_secs: 372,
        wallet_address: "ZxC4…9tQe".to_owned(),
        wallet: vec![
            Balance {
                asset: "ZANO".to_owned(),
                total: 2_480.52,
                in_orders: 620.99,
                usd_price: 5.5919,
                stable: false,
            },
            Balance {
                asset: "fUSD".to_owned(),
                total: 12_640.0,
                in_orders: 3_320.0,
                usd_price: 1.0,
                stable: true,
            },
        ],
        exchange: vec![
            Balance {
                asset: "ZANO".to_owned(),
                total: 1_150.0,
                in_orders: 32.29,
                usd_price: 5.5919,
                stable: false,
            },
            Balance {
                asset: "USDT".to_owned(),
                total: 6_420.35,
                in_orders: 0.0,
                usd_price: 1.0,
                stable: true,
            },
        ],
        unhedged_delta: 32.29,
        hedge_order: Some(HedgeOrder {
            side: Side::Sell,
            amount_zano: 32.29,
            price: 5.5920,
            status: HedgeStatus::Working,
            age_secs: 8,
            note: "NonKYC limit order. Covers your ask fill of 180.00 fUSD at 0.17937.".to_owned(),
        }),
        hedge_trouble: None,
        hedgeable_fusd: None,
    }
}

/// (hour, minute, second, side, level, price, amount, swap tx, confirmations, hedge, slippage bps)
type FillRow = (
    i64,
    i64,
    i64,
    Side,
    u8,
    f64,
    f64,
    &'static str,
    u8,
    HedgeStatus,
    f64,
);

/// Sixteen fills from the mock session, newest first.
pub fn fills() -> Vec<Fill> {
    use HedgeStatus::{Filled, Netted, Working};
    let rows: [FillRow; 16] = [
        (
            19,
            47,
            38,
            Side::Sell,
            1,
            0.17937,
            180.0,
            "9e41c07a…5b2d",
            3,
            Working,
            0.0,
        ),
        (
            19,
            21,
            5,
            Side::Buy,
            1,
            0.17818,
            500.0,
            "41d7b3e0…88fa",
            10,
            Filled,
            2.0,
        ),
        (
            18,
            58,
            44,
            Side::Buy,
            2,
            0.17765,
            1_000.0,
            "c0a95f12…e317",
            10,
            Filled,
            4.0,
        ),
        (
            18,
            40,
            12,
            Side::Sell,
            1,
            0.17902,
            500.0,
            "7be2014d…0c6a",
            10,
            Filled,
            1.0,
        ),
        (
            18,
            2,
            27,
            Side::Sell,
            1,
            0.17915,
            500.0,
            "f3186ac9…d4b1",
            10,
            Filled,
            12.0,
        ),
        (
            17,
            31,
            50,
            Side::Buy,
            1,
            0.17842,
            320.0,
            "2a70e5bb…91c4",
            10,
            Filled,
            3.0,
        ),
        (
            17,
            30,
            2,
            Side::Buy,
            1,
            0.17842,
            180.0,
            "88c4d1f6…3ae0",
            10,
            Filled,
            3.0,
        ),
        (
            16,
            55,
            19,
            Side::Sell,
            2,
            0.18011,
            1_000.0,
            "5d09b7a3…f72e",
            10,
            Filled,
            5.0,
        ),
        (
            16,
            20,
            41,
            Side::Sell,
            1,
            0.17958,
            500.0,
            "b61ce480…2d59",
            10,
            Filled,
            2.0,
        ),
        (
            15,
            48,
            3,
            Side::Buy,
            1,
            0.17861,
            500.0,
            "0e7f3c25…a6b8",
            10,
            Filled,
            6.0,
        ),
        (
            15,
            12,
            36,
            Side::Buy,
            2,
            0.17790,
            640.0,
            "d4a2916e…7c03",
            10,
            Filled,
            2.0,
        ),
        (
            14,
            39,
            58,
            Side::Sell,
            1,
            0.17921,
            500.0,
            "63f8e0d7…b94f",
            10,
            Filled,
            1.0,
        ),
        (
            14,
            5,
            22,
            Side::Buy,
            1,
            0.17835,
            120.0,
            "a95b2c4f…1e60",
            10,
            Netted,
            0.0,
        ),
        (
            13,
            51,
            9,
            Side::Sell,
            1,
            0.17940,
            120.0,
            "1c6de893…45d2",
            10,
            Netted,
            0.0,
        ),
        (
            13,
            20,
            47,
            Side::Sell,
            3,
            0.18095,
            2_000.0,
            "e2b40a61…c8f7",
            10,
            Filled,
            3.0,
        ),
        (
            12,
            44,
            15,
            Side::Buy,
            1,
            0.17850,
            500.0,
            "74c9f1ab…0d3e",
            10,
            Filled,
            2.0,
        ),
    ];
    rows.iter()
        .enumerate()
        .map(
            |(i, &(h, m, s, side, level, price, amount, tx, conf, status, slip_bps))| {
                let edge = match level {
                    1 => 0.003,
                    2 => 0.006,
                    _ => 0.010,
                };
                let sell = side == Side::Sell;
                let fair = price / if sell { 1.0 + edge } else { 1.0 - edge };
                let slip = slip_bps / 10_000.0;
                let hedged = status != Netted;
                Fill {
                    id: (rows.len() - i) as u64,
                    time: local(h, m, s),
                    side,
                    level,
                    price,
                    amount,
                    swap_tx: tx.to_owned(),
                    confirmations: conf,
                    hedge_cancelled: None,
                    hedge: FillHedge {
                        status,
                        hedged_zano: if status == Filled {
                            amount * price
                        } else {
                            0.0
                        },
                        // The working hedge rests at the exchange's best ask.
                        price: if status == Working {
                            5.5920
                        } else {
                            (1.0 / fair) * if sell { 1.0 - slip } else { 1.0 + slip }
                        },
                        slippage_bps: slip_bps,
                        slippage_usd: if hedged { amount * slip } else { 0.0 },
                        fee_usd: if hedged { amount * 0.002 } else { 0.0 },
                    },
                    gross_usd: amount * edge,
                    network_fee_usd: 0.056,
                }
            },
        )
        .collect()
}

/// A made-up address of the right length and alphabet.
pub const WALLET_ADDRESS: &str =
    "ZxC4mock1address2for3the4sample5data6only7do8not9send1funds2here3mock4address5for6the7sample89tQe";

pub fn wallet() -> WalletView {
    let asset =
        |ticker: &str, name: &str, total, spendable, incoming, usd_price, decimals| WalletAsset {
            ticker: ticker.to_owned(),
            name: name.to_owned(),
            total,
            spendable,
            incoming,
            usd_price,
            decimals,
        };
    let change = |ticker: &str, amount, decimals| TxChange {
        ticker: ticker.to_owned(),
        amount,
        decimals,
    };
    let tx = |time, kind, changes: Vec<TxChange>, confirmations, hash: &str| WalletTx {
        time,
        kind,
        changes,
        confirmations,
        hash: hash.repeat(8),
    };
    let (zano, fusd) = (
        |amount| change("ZANO", amount, 4),
        |amount| change("fUSD", amount, 4),
    );
    WalletView {
        address: WALLET_ADDRESS.to_owned(),
        height: 3_928_140,
        assets: vec![
            asset("ZANO", "Zano", 2_480.52, 2448.3355, 0.0, 5.5919, 4),
            asset("fUSD", "Freedom Dollar", 12_640.0, 12_460.0, 250.0, 1.0, 4),
        ],
        transactions: vec![
            tx(
                local(19, 50, 2),
                TxKind::Received,
                vec![fusd(250.0)],
                None,
                "7c1f0a3e",
            ),
            tx(
                local(19, 47, 38),
                TxKind::Swap,
                vec![zano(32.2866), fusd(-180.0)],
                Some(3),
                "9e41c07a",
            ),
            tx(
                local(19, 31, 4),
                TxKind::Swap,
                vec![zano(-88.72), fusd(500.0)],
                Some(19),
                "b84d2e61",
            ),
            tx(
                local(18, 2, 51),
                TxKind::Sent,
                vec![zano(-400.01)],
                Some(108),
                "0c77aa12",
            ),
            tx(
                local(12, 20, 9),
                TxKind::AliasRegistration,
                vec![zano(-0.11)],
                Some(450),
                "3fa9c05d",
            ),
            tx(
                local(12, 1, 30),
                TxKind::Received,
                vec![fusd(12_570.0)],
                Some(469),
                "e60b17c2",
            ),
            tx(
                local(12, 1, 30),
                TxKind::Received,
                vec![zano(2937.0634)],
                Some(469),
                "25d8f4a9",
            ),
        ],
        transactions_total: 7,
    }
}

/// Four days of trading, newest first. The newest matches the fills of the mock session.
pub fn report() -> Vec<ReportDay> {
    let day =
        |days_ago: i64, fills, volume_fusd, fusd, zano, usdt, spread_usd, fees_usd| ReportDay {
            day: local(0, 0, 0) - days_ago * 86_400,
            fills,
            volume_fusd,
            fusd,
            zano,
            usdt,
            spread_usd,
            fees_usd,
        };
    vec![
        day(0, 16, 9_120.0, -340.0, 32.29, 192.75, 38.42, 3.61),
        day(1, 23, 14_300.0, 1_120.0, 0.0, -1_066.95, 61.07, 5.92),
        day(2, 9, 4_410.0, -610.0, 0.0, 625.36, 17.9, 1.84),
        day(5, 31, 19_880.0, 240.0, -4.1, -147.49, 80.33, 7.75),
    ]
}

/// A start halfway through: the wallet is reading the chain.
pub fn loading() -> Loading {
    let mut loading = Loading::new(&["Prices from NonKYC", "Zano node", "Wallet", "Zano Trade"]);
    let mut set = |index: usize, state, detail: &str, fraction| {
        let step = &mut loading.steps[index];
        (step.state, step.detail, step.fraction) = (state, detail.to_owned(), fraction);
    };
    set(0, StepState::Done, "ZANO at 5.5919 USDT", None);
    set(1, StepState::Done, "localhost:11211 · block 3928140", None);
    set(
        2,
        StepState::Running,
        "reading the chain · block 3927912 of 3928140",
        Some(0.62),
    );
    loading
}

pub fn app_data() -> AppData {
    AppData {
        notice: None,
        quoting: true,
        quote_hold: None,
        uptime_secs: 4 * 3_600 + 12 * 60,
        connections: Connections {
            wallet: Connection {
                state: ConnState::Connected,
                detail: "synced".to_owned(),
            },
            dex: Connection {
                state: ConnState::Connected,
                detail: "orders are signed by your wallet".to_owned(),
            },
            exchange: Connection {
                state: ConnState::Connected,
                detail: "trading on · withdrawals off".to_owned(),
            },
        },
        reference_age_secs: 2,
        utc_offset_secs: UTC_OFFSET,
        market: market(),
        fills: fills(),
        session_start: local(12, 35, 0),
        required_confirmations: 10,
        settings: settings(),
        alias: Alias {
            name: Some("zanomm".to_owned()),
            ..Alias::default()
        },
        api_key_hint: "a41f".to_owned(),
        api_secret_set: true,
        fusd_asset_id: FUSD_ASSET_ID.to_owned(),
        wallet: wallet(),
        report: report(),
    }
}
