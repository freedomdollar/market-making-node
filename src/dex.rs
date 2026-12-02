//! Client for Zano Trade (trade.zano.org). Its docs are thin, so the shapes here follow the server's source,
//! github.com/hyle-team/zano_trade_backend. That source allows each IP 6000 requests per 10 minutes.
//!
//! Every function takes `site`, the address from the settings, such as "https://trade.zano.org".

use crate::rpc::AGENT;
use crate::wallet::{Wallet, ZANO};
use anyhow::{Context, Result, ensure};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Buy,
    Sell,
}

#[derive(Deserialize, Debug)]
pub struct UserPage {
    pub orders: Vec<Order>,
    #[serde(rename = "applyTips")]
    pub apply_tips: Vec<ApplyTip>,
}

/// One of our own open orders. Prices are ZANO per token, amounts are tokens.
#[derive(Deserialize, Debug, Clone)]
pub struct Order {
    pub id: u64,
    #[serde(rename = "type")] // the API says "type" for buy/sell and "side" for limit/market
    pub side: Side,
    pub price: Decimal,
    pub amount: Decimal,
    pub left: Decimal,
    /// When it was placed, in Unix milliseconds. The API sends this number as a string.
    pub timestamp: String,
}

/// Someone else's order that crosses one of ours.
#[derive(Deserialize, Debug)]
pub struct ApplyTip {
    /// The other order's ID. Once `transaction` is true it is instead the ID of the transaction to confirm.
    pub id: u64,
    #[serde(rename = "type")]
    pub side: Side,
    pub price: Decimal,
    pub left: Decimal,
    /// Our order.
    pub connected_order_id: u64,
    /// True once the other party has sent a swap proposal, which is then in `hex_raw_proposal`.
    pub transaction: bool,
    pub hex_raw_proposal: Option<String>,
}

/// An open order of anyone on the pair, as the public order book lists it.
#[derive(Deserialize, Debug)]
pub struct BookOrder {
    pub id: u64,
    #[serde(rename = "type")]
    pub side: Side,
    pub price: Decimal,
    pub left: Decimal,
    /// The least and the most of it that one match may take, where its owner has set that.
    pub min_per_apply_amount: Option<Decimal>,
    pub max_per_apply_amount: Option<Decimal>,
    pub user: BookUser,
}

#[derive(Deserialize, Debug)]
pub struct BookUser {
    pub address: String,
}

/// A price candle. The server builds them from trades and keeps no volume.
#[derive(Deserialize, Debug)]
pub struct Candle {
    /// Open time, Unix milliseconds.
    pub timestamp: i64,
    pub shadow_top: f64,
    pub shadow_bottom: f64,
    /// Open.
    pub body_first: f64,
    /// Close.
    pub body_second: f64,
}

#[derive(Deserialize, Debug)]
pub struct PairStats {
    /// Last traded price, ZANO per token.
    pub rate: Option<f64>,
    /// Traded in the last 24 hours, in ZANO.
    pub volume: Option<f64>,
}

/// The ID of the pair that trades `token_asset_id` against ZANO.
pub fn find_pair(site: &str, token_asset_id: &str) -> Result<u64> {
    post(
        site,
        "/dex/find-pair",
        json!({"first": token_asset_id, "second": ZANO}),
    )?
    .as_u64()
    .context("Zano Trade find-pair reply is not a pair ID")
}

/// Every open order on the pair, ours included.
pub fn orders_page(site: &str, pair_id: u64) -> Result<Vec<BookOrder>> {
    let data = post(site, "/orders/get-page", json!({"pairId": pair_id}))?;
    serde_json::from_value(data).context("Zano Trade get-page reply")
}

pub fn pair_stats(site: &str, pair_id: u64) -> Result<PairStats> {
    let data = post(site, "/dex/get-pair", json!({"id": pair_id}))?;
    serde_json::from_value(data).context("Zano Trade get-pair reply")
}

/// All candles of the pair since it was listed, oldest first. `period` is one of the server's names, such as
/// "15min". The reply runs to tens of megabytes for short periods, so call this rarely.
pub fn candles(site: &str, pair_id: u64, period: &str) -> Result<Vec<Candle>> {
    let data = post(
        site,
        "/orders/get-candles",
        json!({"pairId": pair_id, "period": period}),
    )?;
    serde_json::from_value(data).context("Zano Trade get-candles reply")
}

/// Logs the wallet in under its alias (the server accepts no wallet without one) and returns the session token
/// that every private call takes.
pub fn login(site: &str, wallet: &Wallet, address: &str, alias: &str) -> Result<String> {
    let message = challenge(site, address, alias)?;
    let (signature, pkey) = wallet.sign(&message)?;
    let data = json!({"address": address, "alias": alias, "message": message, "signature": signature, "pkey": pkey});
    let token = post(site, "/auth", json!({"data": data, "neverExpires": true}))?;
    Ok(token
        .as_str()
        .context("Zano Trade auth reply has no token")?
        .to_owned())
}

/// The message the server wants signed to log in. The wallet signs with its spend key, so anything that is not
/// plainly a login to this very site for this very address is refused: a signature over other text could be
/// replayed as our login somewhere else.
fn challenge(site: &str, address: &str, alias: &str) -> Result<String> {
    let reply = post(
        site,
        "/auth/request-auth",
        json!({"address": address, "alias": alias, "path": "/"}),
    )?;
    let message = reply
        .as_str()
        .context("Zano Trade request-auth reply is not a message")?;
    let host = site
        .split("://")
        .last()
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default();
    let expected_start =
        format!("{host} wants you to sign in with your Zano account:\n{address}\n");
    ensure!(
        !host.is_empty() && message.starts_with(&expected_start),
        "refusing to sign an unexpected login message: {message:?}"
    );
    Ok(message.to_owned())
}

/// Our open orders on a pair and the orders of others that cross them.
pub fn user_page(site: &str, token: &str, pair_id: u64) -> Result<UserPage> {
    let data = post(
        site,
        "/orders/get-user-page",
        json!({"token": token, "pairId": pair_id}),
    )?;
    serde_json::from_value(data).context("Zano Trade get-user-page reply")
}

/// Takes one of our orders off the book.
pub fn cancel(site: &str, token: &str, order_id: u64) -> Result<()> {
    post(
        site,
        "/orders/cancel",
        json!({"token": token, "orderId": order_id}),
    )
    .map(drop)
}

/// Places a limit order and returns its ID. `price` is ZANO per token with at most 12 decimals, `amount` is
/// tokens with at most the token's decimals; the server refuses anything finer, and an 11th order per side.
pub fn create(
    site: &str,
    token: &str,
    pair_id: u64,
    side: Side,
    price: Decimal,
    amount: Decimal,
) -> Result<u64> {
    let kind = match side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    };
    // The API says "type" for buy/sell and "side" for limit/market. Numbers go as plain decimal strings.
    let order = json!({"type": kind, "side": "limit", "price": price.normalize().to_string(), "amount": amount.normalize().to_string(), "pairId": pair_id});
    post(
        site,
        "/orders/create",
        json!({"token": token, "orderData": order}),
    )?["id"]
        .as_u64()
        .context("Zano Trade create reply has no order ID")
}

/// Applies to someone else's order with one of ours that crosses it, handing over the swap proposal for its
/// owner to accept. Returns the ID of the transaction this opens on the site. It is for the smaller of what the
/// two orders have left, capped by the other order's most per match; the server refuses a pair of orders that
/// already has a proposal pending.
pub fn apply(
    site: &str,
    token: &str,
    their_order_id: u64,
    our_order_id: u64,
    proposal_hex: &str,
) -> Result<u64> {
    let order = json!({"id": their_order_id.to_string(), "connected_order_id": our_order_id.to_string(),
        "hex_raw_proposal": proposal_hex});
    post(
        site,
        "/orders/apply-order",
        json!({"token": token, "orderData": order}),
    )?["transactionId"]
        .as_u64()
        .context("Zano Trade apply-order reply has no transaction ID")
}

/// Tells Zano Trade that we completed the swap of `transaction_id`, the `id` of the match that carried the
/// proposal. The site then takes the swapped amount off both orders. It does not look at the chain.
pub fn confirm(site: &str, token: &str, transaction_id: u64) -> Result<()> {
    post(
        site,
        "/transactions/confirm",
        json!({"token": token, "transactionId": transaction_id}),
    )
    .map(drop)
}

/// Turns a proposed swap down, which frees both orders for other matches.
pub fn cancel_transaction(site: &str, token: &str, transaction_id: u64) -> Result<()> {
    post(
        site,
        "/transactions/cancel",
        json!({"token": token, "transactionId": transaction_id}),
    )
    .map(drop)
}

/// Keeps the "instant" badge on one of our orders, which tells takers a bot will answer at once. The server drops
/// the badge 30 seconds after the last renewal and refuses renewals less than 5 seconds apart.
pub fn renew(site: &str, token: &str, order_id: u64) -> Result<()> {
    post(
        site,
        "/dex/renew-bot",
        json!({"token": token, "orderId": order_id}),
    )
    .map(drop)
}

/// Every endpoint answers `{success, data}`, with the failure reason as `data` and a 4xx or 5xx status.
fn post(site: &str, path: &str, body: Value) -> Result<Value> {
    let mut response = AGENT
        .post(format!("{}/api{path}", site.trim_end_matches('/')))
        .config()
        .http_status_as_error(false) // the reason is in the body
        .build()
        .send_json(&body)
        .with_context(|| format!("Zano Trade {path}"))?;
    let status = response.status();
    let mut reply: Value = response
        .body_mut()
        .with_config()
        .limit(64 << 20) // the candle history is larger than ureq's default cap of 10 MB
        .read_json()
        .with_context(|| format!("Zano Trade {path}: HTTP {status} without a JSON body"))?;
    ensure!(
        reply["success"] == true,
        "Zano Trade {path}: HTTP {status}: {reply}"
    );
    Ok(reply["data"].take())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{rpc, wallet};
    use base64::{Engine, engine::general_purpose::STANDARD};

    const SITE: &str = "https://trade.zano.org";

    fn fixture<T: serde::de::DeserializeOwned>(json: &str) -> T {
        let mut reply: Value = serde_json::from_str(json).unwrap();
        serde_json::from_value(reply["data"].take()).unwrap()
    }

    #[test]
    fn user_page_parses() {
        // The order row is a real one from the public order book of pair 643. The two tips are written after the
        // server's ApplyTip type, because recording real ones takes a logged-in wallet with a live match.
        let page: UserPage = fixture(include_str!("../fixtures/dex_user_page.json"));

        let order = &page.orders[0];
        assert_eq!((order.id, order.side), (3677515, Side::Buy));
        assert_eq!(
            (order.price, order.amount, order.left),
            ("0.271".parse().unwrap(), Decimal::ONE, Decimal::ONE)
        );
        assert_eq!(order.timestamp, "1793881980198");

        let [waiting, proposed] = &page.apply_tips[..] else {
            panic!("expected two tips")
        };
        assert!(!waiting.transaction && waiting.hex_raw_proposal.is_none());
        assert_eq!(
            (waiting.id, waiting.connected_order_id, waiting.side),
            (3677600, 3677515, Side::Sell)
        );
        assert!(proposed.transaction);
        assert_eq!(proposed.hex_raw_proposal.as_deref(), Some("0a0b0c"));
        assert_eq!(
            (proposed.price, proposed.left),
            ("0.27".parse().unwrap(), "0.5".parse().unwrap())
        );
    }

    #[test]
    fn public_market_data_parses() {
        // Real replies for pair 643, recorded 2026-12-01. User names and addresses in the order page are replaced.
        let orders: Vec<BookOrder> = fixture(include_str!("../fixtures/dex_orders_page.json"));
        assert_eq!(orders.len(), 4);
        assert_eq!(
            (orders[2].side, orders[2].price, orders[2].left),
            (
                Side::Sell,
                "0.2679".parse().unwrap(),
                "250".parse().unwrap()
            )
        );
        assert_eq!(orders[0].user.address, "ZxExampleAddress");

        let candles: Vec<Candle> = fixture(include_str!("../fixtures/dex_candles.json"));
        let last = candles.last().unwrap();
        assert_eq!(
            (last.timestamp, last.body_first, last.body_second),
            (1796154355053, 0.271, 0.271)
        );
        assert!(last.shadow_bottom <= last.body_first && last.body_first <= last.shadow_top);
    }

    /// Talks to the real trade.zano.org with a throwaway wallet. That wallet has no alias, so the login itself
    /// cannot succeed; this checks every step up to the server's alias lookup.
    #[test]
    #[ignore = "needs simplewallet, a synced Zano node and trade.zano.org: cargo test -- --ignored"]
    fn login_steps_work_against_the_live_server() {
        let (wallet, daemon_url, dir) = wallet::tests::throwaway();
        let address = wallet.address().unwrap();

        let pair = find_pair(SITE, crate::engine::FUSD).unwrap();
        assert_eq!(pair, 643);
        assert!(find_pair(SITE, "00").is_err());
        // The public data the Market screen draws from.
        assert!(pair_stats(SITE, pair).unwrap().rate.unwrap() > 0.0);
        orders_page(SITE, pair).unwrap();
        assert!(candles(SITE, pair, "1d").unwrap().len() > 100);

        // The server's challenge passes our check, and the signature we make over it is one the server will accept:
        // validate_signature with these parameters is the exact call it makes to its own node.
        let message = challenge(SITE, &address, "mmnode-selftest").unwrap();
        let (signature, pkey) = wallet.sign(&message).unwrap();
        let params = json!({"buff": STANDARD.encode(&message), "sig": signature, "pkey": pkey});
        assert_eq!(
            rpc::call(&daemon_url, "validate_signature", params, None).unwrap()["status"],
            "OK"
        );
        // The same challenge is refused when it comes from a site we did not mean to log in to.
        assert!(challenge("https://api.trade.zano.org", &address, "mmnode-selftest").is_err());

        // A complete login is turned down for the one reason left, an alias that is not this wallet's.
        let refusal = login(SITE, &wallet, &address, "mmnode-selftest")
            .unwrap_err()
            .to_string();
        assert!(refusal.contains("Invalid auth data"), "{refusal}");
        // And private calls without a valid token are turned down as such.
        let refusal = user_page(SITE, "not-a-token", pair)
            .unwrap_err()
            .to_string();
        assert!(refusal.contains("401"), "{refusal}");
        assert!(
            cancel(SITE, "not-a-token", 1)
                .unwrap_err()
                .to_string()
                .contains("401")
        );
        let price = "0.2".parse().unwrap();
        let refusal = create(SITE, "not-a-token", pair, Side::Buy, price, Decimal::ONE)
            .unwrap_err()
            .to_string();
        assert!(refusal.contains("401"), "{refusal}");
        for refusal in [
            confirm(SITE, "not-a-token", 1),
            cancel_transaction(SITE, "not-a-token", 1),
            renew(SITE, "not-a-token", 1),
        ] {
            assert!(refusal.unwrap_err().to_string().contains("401"));
        }

        drop(wallet);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
