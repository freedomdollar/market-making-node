//! NonKYC exchange: public market data and, with an API key, the account's balances and orders.
//! API reference: https://api.nonkyc.io/openapi.json
//!
//! Every function takes `api`, the base address, which is `API` everywhere but in tests. Markets are named like
//! "ZANO_USDT"; prices are quote asset per base asset and quantities are base asset.

use crate::dex::Side;
use crate::rpc::AGENT;
use anyhow::{Context, Result, bail, ensure};
use hmac::{Hmac, KeyInit, Mac};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use ureq::RequestExt;

pub const API: &str = "https://api.nonkyc.io/api/v2";

/// An API key with its secret.
#[derive(Clone, Copy)]
pub struct Keys<'a> {
    pub key: &'a str,
    pub secret: &'a str,
}

#[derive(Deserialize)]
pub struct Book {
    bids: Vec<Level>,
    asks: Vec<Level>,
}

#[derive(Deserialize)]
struct Level {
    price: Decimal,
    /// Of the base asset, ZANO on the hedge market.
    #[serde(default)]
    quantity: Decimal,
}

impl Book {
    // max and min rather than the first entry: the order of the levels is the exchange's word, not a guarantee.
    pub fn best_bid(&self) -> Option<Decimal> {
        self.bids.iter().map(|level| level.price).max()
    }

    pub fn best_ask(&self) -> Option<Decimal> {
        self.asks.iter().map(|level| level.price).min()
    }

    /// Halfway between the best bid and the best ask. None for an empty or crossed book.
    pub fn mid(&self) -> Option<Decimal> {
        let (bid, ask) = (self.best_bid()?, self.best_ask()?);
        (bid > Decimal::ZERO && ask >= bid).then(|| (bid + ask) / Decimal::TWO)
    }

    /// How much is bid no lower, and how much offered no higher, than `reach_pct` percent from the middle of
    /// the book: the most an order priced that far through it could sell, and buy. As far as the levels that
    /// were read go. None for an empty or crossed book.
    pub fn depth_within(&self, reach_pct: Decimal) -> Option<(Decimal, Decimal)> {
        let mid = self.mid()?;
        let reach = mid
            .checked_mul(reach_pct)?
            .checked_div(Decimal::ONE_HUNDRED)?;
        let total = |levels: &[Level], within: &dyn Fn(Decimal) -> bool| -> Decimal {
            let reached = levels.iter().filter(|level| within(level.price));
            reached.map(|level| level.quantity).sum()
        };
        Some((
            total(&self.bids, &|price| price >= mid - reach),
            total(&self.asks, &|price| price <= mid + reach),
        ))
    }
}

/// What the exchange accepts as an order on a market.
#[derive(Deserialize, Debug, Clone, Copy)]
pub struct Rules {
    #[serde(rename = "priceDecimals")]
    pub price_decimals: u32,
    #[serde(rename = "quantityDecimals")]
    pub quantity_decimals: u32,
    /// The smallest order, in the quote asset.
    #[serde(rename = "minQuote", default)]
    pub min_quote: Decimal,
}

#[derive(Deserialize, Debug)]
pub struct Balance {
    pub asset: String,
    pub available: Decimal,
    /// Tied up in open orders.
    pub held: Decimal,
}

/// An order of ours as the exchange reports it.
#[derive(Debug, PartialEq)]
pub struct Order {
    pub id: String,
    /// How much of it has traded.
    pub executed: Decimal,
    /// False once it can trade no more: filled or cancelled.
    pub working: bool,
    /// When it was placed, Unix milliseconds.
    pub created: i64,
}

/// What an order's trades came to.
#[derive(Debug, PartialEq)]
pub struct Executed {
    /// Quote asset paid or received, before the fee.
    pub quote: Decimal,
    /// The exchange's fee, in the quote asset.
    pub fee: Decimal,
}

/// The order book of a market, a hundred levels deep on each side: enough to see how much could be traded
/// within any slippage one would accept.
pub fn book(api: &str, market: &str) -> Result<Book> {
    let reply = request(
        api,
        "GET",
        &format!("/market/orderbook?symbol={market}&limit=100"),
        None,
        None,
    )?;
    serde_json::from_value(reply).with_context(|| format!("NonKYC order book {market}"))
}

pub fn rules(api: &str, market: &str) -> Result<Rules> {
    let reply = request(
        api,
        "GET",
        &format!("/market/getbysymbol/{market}"),
        None,
        None,
    )?;
    serde_json::from_value(reply).with_context(|| format!("NonKYC market {market}"))
}

/// Every asset of the account, most of them with nothing in it.
pub fn balances(api: &str, keys: Keys) -> Result<Vec<Balance>> {
    serde_json::from_value(request(api, "GET", "/balances", None, Some(keys))?)
        .context("NonKYC balances")
}

/// Places a limit order. NonKYC has market orders too, but they fill at the best price only and leave the rest
/// on the book, so an order meant to fill at once is a limit order priced through the book instead.
/// `client_id` is our own name for the order, by which `order` finds it again even if this call's reply is lost.
pub fn create_order(
    api: &str,
    keys: Keys,
    client_id: &str,
    market: &str,
    side: Side,
    quantity: Decimal,
    price: Decimal,
) -> Result<Order> {
    let side = if side == Side::Buy { "buy" } else { "sell" };
    let body = json!({
        "userProvidedId": client_id,
        "symbol": market.replace('_', "/"),
        "side": side,
        "type": "limit",
        "quantity": quantity.normalize().to_string(),
        "price": price.normalize().to_string(),
    });
    to_order(&request(
        api,
        "POST",
        "/createorder",
        Some(body),
        Some(keys),
    )?)
}

/// An order by the exchange's ID or by the `client_id` it was placed with. None if the exchange has no such order.
pub fn order(api: &str, keys: Keys, id: &str) -> Result<Option<Order>> {
    match request(api, "GET", &format!("/getorder/{id}"), None, Some(keys)) {
        Ok(reply) => to_order(&reply).map(Some),
        Err(error) if error.to_string().contains(NOT_FOUND) => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn cancel_order(api: &str, keys: Keys, id: &str) -> Result<()> {
    request(
        api,
        "POST",
        "/cancelorder",
        Some(json!({"id": id})),
        Some(keys),
    )
    .map(drop)
}

/// What the trades of `order` came to. Errors while the exchange's list of trades is behind the order itself,
/// rather than report a part of the money: asking again a moment later gets the whole.
pub fn executed(api: &str, keys: Keys, order: &Order) -> Result<Executed> {
    // shortcut: looks at the account's 500 newest trades since the order was placed, on all markets (the API's
    // market filter does nothing). Page through them if one order's trades can ever be older than that.
    let trades = request(
        api,
        "GET",
        &format!("/account/trades?limit=500&since={}", order.created - 1000),
        None,
        Some(keys),
    )?;
    let decimal = |trade: &Value, field: &str| {
        let text = trade[field]
            .as_str()
            .with_context(|| format!("a NonKYC trade has no {field}"))?;
        text.parse::<Decimal>()
            .with_context(|| format!("NonKYC trade {field} {text:?}"))
    };
    let (mut base, mut quote, mut fee) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for trade in trades.as_array().context("NonKYC trades are not a list")? {
        if trade["orderid"] == order.id.as_str() {
            let quantity = decimal(trade, "quantity")?;
            base += quantity;
            quote += quantity
                .checked_mul(decimal(trade, "price")?)
                .context("NonKYC trade amount overflows")?;
            fee += decimal(trade, "fee")?;
        }
    }
    ensure!(
        base == order.executed,
        "NonKYC lists trades for {base} of the {} that order {} has filled",
        order.executed,
        order.id
    );
    Ok(Executed { quote, fee })
}

fn to_order(order: &Value) -> Result<Order> {
    let status = order["status"]
        .as_str()
        .unwrap_or_default()
        .to_lowercase()
        .replace(|c: char| !c.is_ascii_lowercase(), "");
    let working = match status.as_str() {
        "new" | "active" | "partlyfilled" => true,
        "filled" | "cancelled" => false,
        // Guessing whether an order still works would settle it wrongly.
        _ => bail!("NonKYC order with an unknown status: {order}"),
    };
    Ok(Order {
        id: order["id"]
            .as_str()
            .context("NonKYC order without an ID")?
            .to_owned(),
        executed: order["executedQuantity"]
            .as_str()
            .and_then(|text| text.parse().ok())
            .context("NonKYC order without an executed quantity")?,
        working,
        created: order["createdAt"]
            .as_i64()
            .context("NonKYC order without a creation time")?,
    })
}

/// Whether a failed call was turned down by the exchange itself, in its own words. An order whose placing was
/// turned down does not exist. One that got no answer may, and so may one answered by something in between,
/// such as a gateway reporting a timeout.
pub fn turned_down(error: &anyhow::Error) -> bool {
    error.to_string().contains(": error ")
}

/// How the error for an unknown order reads, see `request`. The code alone does not say it: an order the
/// exchange has taken and not yet listed gets the same one, as "Order pending creation".
const NOT_FOUND: &str = "error 20002 \"Not Found\"";

/// One call. With `keys` it is signed: the exchange wants a number that only ever grows (the nonce) and the
/// HMAC-SHA256, under the secret, of key + address + body + nonce.
fn request(
    api: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
    keys: Option<Keys>,
) -> Result<Value> {
    let url = format!("{api}{path}");
    let body = body.map(|body| body.to_string()).unwrap_or_default();
    let mut builder = ureq::http::Request::builder()
        .method(method)
        .uri(&url)
        .header("Content-Type", "application/json");
    if let Some(keys) = keys {
        static LAST_NONCE: AtomicU64 = AtomicU64::new(0);
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        // Never the same twice, also for two requests in one millisecond.
        let last = LAST_NONCE.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |last| {
            Some(now.max(last + 1))
        });
        let nonce = now.max(last.unwrap_or(0) + 1).to_string();
        builder = builder
            .header("X-API-KEY", keys.key)
            .header("X-API-NONCE", &nonce)
            .header("X-API-SIGN", sign(keys, &url, &body, &nonce));
    }
    let sent = if body.is_empty() {
        builder
            .body(())?
            .with_agent(&*AGENT)
            .configure()
            .http_status_as_error(false)
            .run()
    } else {
        builder
            .body(body)?
            .with_agent(&*AGENT)
            .configure()
            .http_status_as_error(false)
            .run()
    };
    // The address is safe to show; the key travels in a header.
    let mut response = sent.with_context(|| format!("NonKYC {method} {path}"))?;
    let status = response.status();
    let text = response
        .body_mut()
        .read_to_string()
        .with_context(|| format!("NonKYC {method} {path}"))?;
    let reply: Option<Value> = serde_json::from_str(&text).ok();
    if let Some(error) = reply
        .as_ref()
        .map(|reply| &reply["error"])
        .filter(|error| !error.is_null())
    {
        bail!(
            "NonKYC {method} {path}: error {} {} ({})",
            error["code"],
            error["message"],
            error["description"]
        );
    }
    match reply {
        Some(reply) if status.is_success() => Ok(reply),
        _ => bail!(
            "NonKYC {method} {path}: HTTP {status}: {}",
            text.chars().take(200).collect::<String>()
        ),
    }
}

fn sign(keys: Keys, url: &str, body: &str, nonce: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(keys.secret.as_bytes())
        .expect("HMAC takes a key of any length");
    mac.update(format!("{}{url}{body}{nonce}", keys.key).as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(number: &str) -> Decimal {
        number.parse().unwrap()
    }

    #[test]
    fn book_parses() {
        // A real reply, recorded 2026-12-01 with limit=3.
        let book: Book =
            serde_json::from_str(include_str!("../fixtures/nonkyc_orderbook.json")).unwrap();
        assert_eq!(book.best_bid(), Some(d("3.1641")));
        assert_eq!(book.best_ask(), Some(d("3.1801")));
        assert_eq!(book.mid(), Some(d("3.1721")));
        // Within 0.3 % of the middle only the best bid and the best ask are in reach; within 0.6 % the next
        // of each as well. The third level of each is further out still.
        assert_eq!(book.depth_within(d("0.3")), Some((d("0.28"), d("0.28"))));
        assert_eq!(book.depth_within(d("0.6")), Some((d("0.56"), d("0.55"))));
        assert_eq!(book.depth_within(d("0.1")), Some((d("0"), d("0"))));
        let crossed = Book {
            bids: book.asks,
            asks: book.bids,
        };
        assert_eq!(crossed.mid(), None);
    }

    #[test]
    fn requests_are_signed_as_the_exchange_expects() {
        // The vector the TradeBotV2 client is checked with, which trades on this exchange.
        let keys = Keys {
            key: "testkey",
            secret: "testsecret",
        };
        let signature = sign(
            keys,
            "https://api.nonkyc.io/api/v2/cancelorder",
            r#"{"id":"5845454765457"}"#,
            "1700000000000",
        );
        assert_eq!(
            signature,
            "e4be9ece835b19fd1026b2e5497a4d2a9e479d487fd8535551176e33ec40cc9e"
        );
    }

    #[test]
    fn orders_and_rules_parse() {
        // What /createorder answered for a real order on 2026-11-27, and a partly filled order as /getorder
        // reports it; both from the TradeBotV2 client's own checks.
        let created: Value = serde_json::from_str(
            r#"{"userProvidedId":"hgdtrade2784","market":"64518c2cc2e8d9e1538b9021","side":"sell","type":"market","price":"3.8100",
            "numberprice":3.81,"quantity":"1.00","executedQuantity":"0.00","remainQuantity":"1.00","lastTradeAt":0,"status":"New",
            "isActive":true,"isNew":true,"createdAt":1795769437488,"updatedAt":1795769437488,"id":"6b09445dcd8650cdbbb97861"}"#,
        )
        .unwrap();
        let order = to_order(&created).unwrap();
        assert_eq!(
            order,
            Order {
                id: "6b09445dcd8650cdbbb97861".to_owned(),
                executed: d("0"),
                working: true,
                created: 1795769437488
            }
        );

        let mut partly = created.clone();
        partly["status"] = json!("Partly Filled");
        partly["executedQuantity"] = json!("4.00");
        assert_eq!(
            (
                to_order(&partly).unwrap().executed,
                to_order(&partly).unwrap().working
            ),
            (d("4"), true)
        );
        for done in ["Filled", "Cancelled"] {
            partly["status"] = json!(done);
            assert!(!to_order(&partly).unwrap().working);
        }
        partly["status"] = json!("Queued");
        assert!(to_order(&partly).is_err()); // a status we do not know is not guessed at

        // The market's rules as the live API gave them on 2026-12-02, cut to what is used.
        let rules: Rules = serde_json::from_str(r#"{"symbol":"ZANO/USDT","priceDecimals":4,"quantityDecimals":2,"minimumQuantity":0,"minQuote":1}"#).unwrap();
        assert_eq!(
            (
                rules.price_decimals,
                rules.quantity_decimals,
                rules.min_quote
            ),
            (4, 2, d("1"))
        );
    }

    #[test]
    #[ignore = "needs api.nonkyc.io: cargo test -- --ignored"]
    fn live_market_data_reads() {
        let book = book(API, crate::engine::REFERENCE_MARKET).unwrap();
        assert!(book.best_bid().unwrap() < book.best_ask().unwrap());
        // The book comes with quantities, deep enough that 5 % from the middle holds something on both sides.
        let (bid, offered) = book.depth_within(d("5")).unwrap();
        println!(
            "ZANO within 5 % of the middle: {bid} bid, {offered} offered; within 0.25 %: {:?}",
            book.depth_within(d("0.25")).unwrap()
        );
        assert!(bid > Decimal::ZERO && offered > Decimal::ZERO && book.bids.len() > 5);
        assert!(super::book(API, "NOSUCH_MARKET").is_err());
        let rules = rules(API, crate::engine::REFERENCE_MARKET).unwrap();
        assert!(rules.price_decimals > 0 && rules.min_quote > Decimal::ZERO);
        // Without a key the account is closed.
        let nobody = Keys {
            key: "nobody",
            secret: "nothing",
        };
        assert!(
            balances(API, nobody)
                .unwrap_err()
                .to_string()
                .contains("401")
        );
    }

    /// Uses a real account: reads its balances, then places one order far below the market, finds it again by
    /// both of its names, and cancels it. The order is for the smallest amount the market takes and cannot fill
    /// unless ZANO loses two thirds of its price within the second it exists.
    #[test]
    #[ignore = "needs a NonKYC key with at least 1 USDT: MM_TEST_NONKYC_KEY=... MM_TEST_NONKYC_SECRET=... cargo test -- --ignored"]
    fn live_account_places_and_cancels_an_order() {
        let (Ok(key), Ok(secret)) = (
            std::env::var("MM_TEST_NONKYC_KEY"),
            std::env::var("MM_TEST_NONKYC_SECRET"),
        ) else {
            eprintln!("skipped: MM_TEST_NONKYC_KEY and MM_TEST_NONKYC_SECRET are not set");
            return;
        };
        let keys = Keys {
            key: &key,
            secret: &secret,
        };
        let market = crate::engine::REFERENCE_MARKET;
        let usdt = |balances: Vec<Balance>| {
            balances
                .into_iter()
                .find(|balance| balance.asset == "USDT")
                .unwrap()
        };
        let before = usdt(balances(API, keys).unwrap());
        assert!(
            before.available >= Decimal::ONE,
            "the test account needs 1 USDT"
        );

        // A third of the best bid, rounded to the market's price step, for just over the 1 USDT minimum.
        let rules = rules(API, market).unwrap();
        let price = (book(API, market).unwrap().best_bid().unwrap() / d("3"))
            .round_dp(rules.price_decimals);
        let quantity = (d("1.05") / price).round_dp_with_strategy(
            rules.quantity_decimals,
            rust_decimal::RoundingStrategy::AwayFromZero,
        );
        let client_id = format!("mmtest{}", &crate::rpc::random_hex()[..12]);
        assert_eq!(order(API, keys, &client_id).unwrap(), None); // not there yet

        let placed =
            create_order(API, keys, &client_id, market, Side::Buy, quantity, price).unwrap();
        // Cancelled first of all, whatever the checks below say, and until the exchange says it is: seen on
        // 2026-12-02, a cancel sent right after the order was refused and the order stayed on the book.
        let cancelled = (0..20).any(|attempt| {
            std::thread::sleep(std::time::Duration::from_millis(250 * attempt));
            cancel_order(API, keys, &placed.id)
                .inspect_err(|error| eprintln!("cancel attempt {attempt}: {error:#}"))
                .is_ok()
        });
        assert!(
            cancelled,
            "order {} is still on the book, cancel it by hand",
            placed.id
        );
        assert!(placed.working && placed.executed.is_zero());

        // A cancel takes a moment to show in the order's status: seen on 2026-12-02, the same order read as
        // working and, milliseconds later, as cancelled.
        let settled = (0..20).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(250));
            order(API, keys, &placed.id)
                .unwrap()
                .filter(|order| !order.working)
        });
        let by_id = settled.expect("the order did not show as cancelled within 5 s");
        let by_client_id = order(API, keys, &client_id).unwrap().unwrap();
        assert_eq!(by_id, by_client_id);
        assert!(by_id.executed.is_zero());
        assert_eq!(
            executed(API, keys, &by_id).unwrap(),
            Executed {
                quote: d("0"),
                fee: d("0")
            }
        );
        assert_eq!(
            usdt(balances(API, keys).unwrap()).available,
            before.available
        ); // nothing left on hold
    }
}
