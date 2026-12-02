use crate::rpc;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;

/// A node answers these lookups at once or is in trouble. A node that hangs must not hold the rest up for long:
/// the engine asks it in every round.
const TIMEOUT: Duration = Duration::from_secs(10);

fn call(url: &str, method: &str, params: Value) -> Result<Value> {
    rpc::call_within(TIMEOUT, url, method, params, None)
}

/// The alias registered for `address`, if it has one.
pub fn alias_of(url: &str, address: &str) -> Result<Option<String>> {
    let reply = call(url, "get_alias_by_address", json!(address))?;
    let alias = reply["default_alias"]
        .as_str()
        .filter(|alias| !alias.is_empty());
    Ok(alias.map(str::to_owned))
}

/// The address `alias` is registered to, or None when nobody has it.
pub fn alias_owner(url: &str, alias: &str) -> Result<Option<String>> {
    let reply = call(url, "get_alias_details", json!({"alias": alias}))?;
    let address = reply["alias_details"]["address"]
        .as_str()
        .filter(|address| !address.is_empty());
    match reply["status"].as_str() {
        Some("OK") => Ok(Some(
            address
                .context("get_alias_details reply has no address")?
                .to_owned(),
        )),
        Some("NOT_FOUND") => Ok(None),
        status => anyhow::bail!("get_alias_details answered {status:?}"),
    }
}

/// What registering `alias` costs right now, in atomic units of ZANO: the alias fee, which the chain burns, plus
/// the fee of the transaction that carries it.
pub fn alias_cost(url: &str, alias: &str) -> Result<u64> {
    let reward = call(url, "get_alias_reward", json!({"alias": alias}))?;
    ensure!(
        reward["status"] == "OK",
        "get_alias_reward answered {}",
        reward["status"]
    );
    let alias_fee = reward["reward"]
        .as_u64()
        .context("get_alias_reward reply has no reward")?;
    alias_fee
        .checked_add(info(url)?.default_fee)
        .context("alias cost overflows")
}

/// How many decimals the asset's atomic unit has, from the chain: this number scales every amount we trade.
pub fn asset_decimals(url: &str, asset_id: &str) -> Result<u32> {
    Ok(asset(url, asset_id)?.1)
}

/// An asset's ticker and how many decimals its atomic unit has, from the chain.
pub fn asset(url: &str, asset_id: &str) -> Result<(String, u32)> {
    let reply = call(url, "get_asset_info", json!({"asset_id": asset_id}))?;
    // An unknown asset comes back as an all-zero descriptor; only the status tells.
    ensure!(
        reply["status"] == "OK",
        "the Zano node does not know asset {asset_id}"
    );
    let descriptor = &reply["asset_descriptor"];
    let decimals = descriptor["decimal_point"].as_u64();
    Ok((
        descriptor["ticker"].as_str().unwrap_or_default().to_owned(),
        decimals
            .context("get_asset_info reply has no decimal_point")?
            .try_into()?,
    ))
}

/// The block a transaction is in, or None while it waits in the pool.
pub fn tx_height(url: &str, tx_id: &str) -> Result<Option<u64>> {
    let reply = call(url, "get_tx_details", json!({"tx_hash": tx_id}))?;
    Ok(reply["tx_info"]["keeper_block"].as_u64()) // -1 in the pool, which is no u64
}

pub struct Info {
    pub height: u64,
    pub synced: bool,
    /// The network fee of an ordinary transaction, in atomic units of ZANO.
    pub default_fee: u64,
}

pub fn info(url: &str) -> Result<Info> {
    let reply = call(url, "getinfo", json!({}))?;
    let height = reply["height"]
        .as_u64()
        .context("getinfo reply has no height")?;
    // State 2 is "online". Every other state (connecting, synchronizing, loading, error) means the node's view of
    // the chain can be stale. Same rule as the old bot.
    Ok(Info {
        height,
        synced: height > 0 && reply["daemon_network_state"] == 2,
        default_fee: reply["default_fee"]
            .as_u64()
            .context("getinfo reply has no default_fee")?,
    })
}
