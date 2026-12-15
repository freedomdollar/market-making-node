use crate::dex::Side;
use crate::hedge;
use crate::quote::Quote;
use crate::swap;
use crate::take::Take;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};
use rust_decimal::Decimal;
use std::path::Path;

/// The database's file name inside the data directory.
pub const FILE: &str = "mmnode.db";

// One SQL batch per schema version, append only. Each table is added by the milestone that first writes to it.
const MIGRATIONS: &[&str] = &[
    // Every order the engine placed on Zano Trade. Decimal numbers are kept as text so no digit is lost.
    "CREATE TABLE orders (
        id INTEGER PRIMARY KEY, -- the order's ID on Zano Trade
        side TEXT NOT NULL, -- 'buy' or 'sell', of fUSD
        level INTEGER NOT NULL,
        price TEXT NOT NULL, -- ZANO per fUSD
        amount TEXT NOT NULL, -- fUSD
        fair TEXT NOT NULL, -- the fair value it was priced from, ZANO per fUSD
        placed_at INTEGER NOT NULL, -- Unix seconds
        cancelled_at INTEGER -- Unix seconds, once the engine took it off the book
    ) STRICT;",
    // Every swap the engine decided to accept, from the moment before the wallet was asked. A row without
    // swap_tx and without failure is a swap whose outcome is unknown: the app stopped while the wallet worked.
    "CREATE TABLE fills (
        transaction_id INTEGER PRIMARY KEY, -- Zano Trade's ID of the proposed swap
        order_id INTEGER NOT NULL, -- our order it fills
        side TEXT NOT NULL, -- our side: 'buy' or 'sell', of fUSD
        level INTEGER NOT NULL,
        price TEXT NOT NULL, -- our order's price, ZANO per fUSD
        fusd TEXT NOT NULL, -- what changed hands
        zano TEXT NOT NULL,
        fair TEXT NOT NULL, -- fair value when we answered, ZANO per fUSD
        zano_usd TEXT NOT NULL, -- the reference price then, USDT per ZANO
        started_at INTEGER NOT NULL, -- Unix seconds
        swap_tx TEXT, -- the swap's transaction on the chain, once the wallet accepted
        failure TEXT, -- why the wallet did not accept, if it did not
        confirmed_at INTEGER -- Unix seconds, once Zano Trade was told
    ) STRICT;",
    // Hedging: which fills are owed a hedge, and every order sent to the exchange for one. A hedge row is
    // written before its order is sent; the order carries the row's ID as its client ID, so a row without an
    // exchange ID can be looked up there after a crash.
    "ALTER TABLE fills ADD COLUMN hedge INTEGER NOT NULL DEFAULT 0; -- 1 if hedging was on when the fill came in
    CREATE TABLE hedges (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        side TEXT NOT NULL, -- 'buy' or 'sell', of ZANO
        quantity TEXT NOT NULL, -- ZANO asked for
        price TEXT NOT NULL, -- limit price, USDT per ZANO
        crossing INTEGER NOT NULL, -- 1 if priced to trade at once, 0 if resting at the best price
        placed_at INTEGER NOT NULL, -- Unix seconds
        exchange_id TEXT, -- the exchange's order ID, once it answered
        created_ms INTEGER, -- when the exchange took the order, Unix milliseconds
        filled TEXT NOT NULL DEFAULT '0', -- ZANO traded so far
        quote TEXT NOT NULL DEFAULT '0', -- USDT paid or received for it, before the fee
        fee TEXT NOT NULL DEFAULT '0', -- the exchange's fee, USDT
        closed_at INTEGER -- Unix seconds, once the order can trade no more
    ) STRICT;",
    // Kept so that the node is asked once per swap, not again for the whole history at every start.
    "ALTER TABLE fills ADD COLUMN height INTEGER; -- the block the swap's transaction went into, once known",
    // Hedges that failed and were given up. What they were for is owed a hedge no longer.
    "CREATE TABLE hedge_cancellations (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        time INTEGER NOT NULL, -- Unix seconds
        zano TEXT NOT NULL, -- what was owed a hedge until then: positive was to be sold, negative to be bought
        reason TEXT NOT NULL
    ) STRICT;",
    // Market taking: every swap we proposed to the owner of another order. One that settles becomes a fill.
    "CREATE TABLE takes (
        transaction_id INTEGER PRIMARY KEY, -- Zano Trade's ID for the proposed swap
        order_id INTEGER NOT NULL, -- our order placed to match theirs
        their_order_id INTEGER NOT NULL,
        side TEXT NOT NULL, -- ours: 'buy' or 'sell', of fUSD
        price TEXT NOT NULL, -- their price, ZANO per fUSD
        fusd TEXT NOT NULL,
        zano TEXT NOT NULL,
        proposed_at INTEGER NOT NULL, -- Unix seconds
        ended_at INTEGER, -- once it settled or was withdrawn
        outcome TEXT -- 'settled', or why it was withdrawn
    ) STRICT;",
    // With the fee a take's swap is told from that of another take a hair apart in price.
    "ALTER TABLE takes ADD COLUMN fee INTEGER; -- the network fee the proposal set, atomic units of ZANO",
    // Values the engine keeps between runs. exposure_since: unhedged exposure is counted from this moment, Unix
    // seconds, until a person accepts what has built up. A database that existed before starts counting now.
    "CREATE TABLE meta (
        key TEXT PRIMARY KEY,
        value INTEGER NOT NULL
    ) STRICT;
    INSERT INTO meta (key, value) VALUES ('exposure_since', CAST(strftime('%s', 'now') AS INTEGER));",
];

/// An order from the order log: what we know we placed, whatever a server says about it now.
#[derive(Debug, PartialEq)]
pub struct LoggedOrder {
    pub side: Side,
    pub level: usize,
    pub price: Decimal,
}

/// A swap the wallet accepted.
#[derive(Debug)]
pub struct Fill {
    pub transaction_id: u64,
    pub time: i64,
    pub side: Side,
    pub level: usize,
    pub price: Decimal,
    pub fusd: Decimal,
    pub zano: Decimal,
    pub fair: Decimal,
    pub zano_usd: Decimal,
    pub swap_tx: String,
    /// The block the swap's transaction went into, once the node has said.
    pub height: Option<u64>,
}

impl Fill {
    /// What the fill earned against the fair value of its moment, in USD: the ZANO beyond what the fUSD was
    /// worth, at the ZANO price of the time.
    pub fn spread_usd(&self) -> Decimal {
        let worth = self.fusd * self.fair;
        let edge = match self.side {
            Side::Sell => self.zano - worth,
            Side::Buy => worth - self.zano,
        };
        edge * self.zano_usd
    }
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

/// Reads a column written by this module. What it finds there is either what it wrote or a damaged database.
fn column<T: std::str::FromStr>(row: &Row, name: &str) -> rusqlite::Result<T> {
    let text: String = row.get(name)?;
    let invalid =
        || rusqlite::Error::InvalidColumnType(0, name.to_owned(), rusqlite::types::Type::Text);
    text.parse().map_err(|_| invalid())
}

fn side_column(row: &Row) -> rusqlite::Result<Side> {
    Ok(if row.get::<_, String>("side")? == "buy" {
        Side::Buy
    } else {
        Side::Sell
    })
}

/// The order with this Zano Trade ID, if the engine placed it.
pub fn order(db: &Connection, id: u64) -> Result<Option<LoggedOrder>> {
    let read = |row: &Row| {
        Ok(LoggedOrder {
            side: side_column(row)?,
            level: row.get::<_, i64>("level")? as usize,
            price: column(row, "price")?,
        })
    };
    Ok(db
        .query_row(
            "SELECT side, level, price FROM orders WHERE id = ?1",
            [id as i64],
            read,
        )
        .optional()?)
}

/// Notes that the engine is about to have the wallet accept a swap. Written before the wallet is asked, so that
/// a swap is never answered twice, whatever happens in between. `hedge` says whether hedging is on: only then
/// does the fill's ZANO count as owed a hedge.
#[allow(clippy::too_many_arguments)] // one row's worth of columns
pub fn fill_started(
    db: &Connection,
    transaction_id: u64,
    order_id: u64,
    order: &LoggedOrder,
    fill: &swap::Fill,
    fair: Decimal,
    zano_usd: Decimal,
    hedge: bool,
    now: i64,
) -> Result<()> {
    db.execute(
        "INSERT INTO fills (transaction_id, order_id, side, level, price, fusd, zano, fair, zano_usd, hedge, started_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            transaction_id as i64,
            order_id as i64,
            side_name(order.side),
            order.level as i64,
            order.price.to_string(),
            fill.fusd.to_string(),
            fill.zano.to_string(),
            fair.to_string(),
            zano_usd.to_string(),
            hedge,
            now
        ],
    )?;
    Ok(())
}

/// Notes how the wallet answered: with the swap's transaction on the chain, or with the reason it did not accept.
pub fn fill_answered(
    db: &Connection,
    transaction_id: u64,
    outcome: std::result::Result<&str, &str>,
) -> Result<()> {
    let (swap_tx, failure) = (outcome.ok(), outcome.err());
    db.execute(
        "UPDATE fills SET swap_tx = ?2, failure = ?3 WHERE transaction_id = ?1",
        params![transaction_id as i64, swap_tx, failure],
    )?;
    Ok(())
}

/// Notes that Zano Trade has been told about an accepted swap.
pub fn fill_confirmed(db: &Connection, transaction_id: u64, now: i64) -> Result<()> {
    db.execute(
        "UPDATE fills SET confirmed_at = ?2 WHERE transaction_id = ?1",
        params![transaction_id as i64, now],
    )?;
    Ok(())
}

/// Notes the block a swap's transaction went into.
pub fn fill_mined(db: &Connection, transaction_id: u64, height: u64) -> Result<()> {
    db.execute(
        "UPDATE fills SET height = ?2 WHERE transaction_id = ?1",
        params![transaction_id as i64, height as i64],
    )?;
    Ok(())
}

/// Whether the engine has already taken this proposed swap on, however that went.
pub fn fill_known(db: &Connection, transaction_id: u64) -> Result<bool> {
    Ok(db
        .query_row(
            "SELECT 1 FROM fills WHERE transaction_id = ?1",
            [transaction_id as i64],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// The swaps the wallet accepted that Zano Trade has not been told about yet.
pub fn fills_to_confirm(db: &Connection) -> Result<Vec<u64>> {
    let mut query = db.prepare(
        "SELECT transaction_id FROM fills WHERE swap_tx IS NOT NULL AND confirmed_at IS NULL",
    )?;
    let ids = query.query_map([], |row| Ok(row.get::<_, i64>(0)? as u64))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// A swap the wallet was asked to accept that gave no clear answer: it may be on the chain or not.
#[derive(Debug, PartialEq)]
pub struct Unanswered {
    pub transaction_id: u64,
    /// Our side, of fUSD.
    pub side: Side,
    pub fusd: Decimal,
    pub zano: Decimal,
    pub started_at: i64,
}

/// The swaps whose outcome is unknown, oldest first: the wallet's answer was lost, or the app stopped while the
/// wallet worked.
pub fn unanswered_fills(db: &Connection) -> Result<Vec<Unanswered>> {
    let mut query = db.prepare(
        "SELECT * FROM fills WHERE swap_tx IS NULL AND failure IS NULL ORDER BY started_at, transaction_id",
    )?;
    let rows = query.query_map([], |row| {
        Ok(Unanswered {
            transaction_id: row.get::<_, i64>("transaction_id")? as u64,
            side: side_column(row)?,
            fusd: column(row, "fusd")?,
            zano: column(row, "zano")?,
            started_at: row.get("started_at")?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The fUSD of swaps on `order_id` that Zano Trade has not taken off the order yet: accepted and not confirmed
/// there, or with an outcome still unknown. The site's `left` for the order still counts them.
pub fn unconfirmed_on(db: &Connection, order_id: u64) -> Result<Decimal> {
    let mut query = db.prepare(
        "SELECT fusd FROM fills WHERE order_id = ?1 AND failure IS NULL AND confirmed_at IS NULL",
    )?;
    let amounts = query.query_map([order_id as i64], |row| column::<Decimal>(row, "fusd"))?;
    Ok(amounts.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().sum())
}

/// How many swaps the wallet accepted, or may have, since `since` (Unix seconds).
pub fn fills_since(db: &Connection, since: i64) -> Result<u64> {
    let count: i64 = db.query_row(
        "SELECT COUNT(*) FROM fills WHERE failure IS NULL AND started_at >= ?1",
        [since],
        |row| row.get(0),
    )?;
    Ok(count as u64)
}

/// The moment from which unhedged exposure is counted, Unix seconds.
pub fn exposure_since(db: &Connection) -> Result<i64> {
    Ok(db.query_row(
        "SELECT value FROM meta WHERE key = 'exposure_since'",
        [],
        |row| row.get(0),
    )?)
}

/// Starts counting unhedged exposure afresh from `since`: a person has accepted what built up before it.
pub fn set_exposure_since(db: &Connection, since: i64) -> Result<()> {
    db.execute(
        "UPDATE meta SET value = ?1 WHERE key = 'exposure_since'",
        [since],
    )?;
    Ok(())
}

/// Every swap the wallet accepted, newest first.
pub fn fills(db: &Connection) -> Result<Vec<Fill>> {
    let mut query = db.prepare("SELECT * FROM fills WHERE swap_tx IS NOT NULL ORDER BY started_at DESC, transaction_id DESC")?;
    let fills = query.query_map([], |row| {
        Ok(Fill {
            transaction_id: row.get::<_, i64>("transaction_id")? as u64,
            time: row.get("started_at")?,
            side: side_column(row)?,
            level: row.get::<_, i64>("level")? as usize,
            price: column(row, "price")?,
            fusd: column(row, "fusd")?,
            zano: column(row, "zano")?,
            fair: column(row, "fair")?,
            zano_usd: column(row, "zano_usd")?,
            swap_tx: row.get("swap_tx")?,
            height: row
                .get::<_, Option<i64>>("height")?
                .map(|height| height as u64),
        })
    })?;
    Ok(fills.collect::<rusqlite::Result<_>>()?)
}

/// Records an order the engine has just placed.
pub fn order_placed(
    db: &Connection,
    id: u64,
    quote: &Quote,
    fair: Decimal,
    now: i64,
) -> Result<()> {
    let side = side_name(quote.side);
    db.execute(
        "INSERT INTO orders (id, side, level, price, amount, fair, placed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![id as i64, side, quote.level as i64, quote.price.to_string(), quote.amount.to_string(), fair.to_string(), now],
    )?;
    Ok(())
}

/// Records that the engine cancelled an order. Orders it did not place are not in the table; that is no error.
pub fn order_cancelled(db: &Connection, id: u64, now: i64) -> Result<()> {
    db.execute(
        "UPDATE orders SET cancelled_at = ?2 WHERE id = ?1",
        params![id as i64, now],
    )?;
    Ok(())
}

pub fn open(path: &Path) -> Result<Connection> {
    let mut db = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    migrate(&mut db, MIGRATIONS).with_context(|| format!("migrating {}", path.display()))?;
    Ok(db)
}

/// Applies the migrations this database has not seen yet. SQLite's user_version counts the ones already applied.
fn migrate(db: &mut Connection, migrations: &[&str]) -> Result<()> {
    let applied: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        applied as usize <= migrations.len(),
        "the database was written by a newer version of mmnode"
    );
    for (version, sql) in (applied + 1..).zip(&migrations[applied as usize..]) {
        let tx = db.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", version)?;
        tx.commit()?;
    }
    Ok(())
}

/// A hedge order as recorded here.
#[derive(Debug, PartialEq)]
pub struct Hedge {
    pub id: u64,
    /// Of ZANO.
    pub side: Side,
    pub quantity: Decimal,
    pub price: Decimal,
    pub crossing: bool,
    pub placed_at: i64,
    /// The exchange's order ID with the time it gave the order. None until its answer is recorded.
    pub on_exchange: Option<(String, i64)>,
    pub filled: Decimal,
    /// When the order stopped being able to trade. None while it still can.
    pub closed_at: Option<i64>,
}

impl Hedge {
    /// The name the order carries on the exchange, by which it is found there even if its ID never came back.
    /// The time is in it so that a new database, which numbers its rows from 1 again, never reuses a name.
    pub fn client_id(&self) -> String {
        format!("mm{}x{}", self.placed_at, self.id)
    }
}

/// Notes a hedge order that is about to be sent, and returns it as recorded.
pub fn hedge_planned(db: &Connection, plan: &hedge::Plan, now: i64) -> Result<Hedge> {
    db.execute(
        "INSERT INTO hedges (side, quantity, price, crossing, placed_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![side_name(plan.side), plan.quantity.to_string(), plan.price.to_string(), plan.crossing, now],
    )?;
    Ok(db.query_row(
        "SELECT * FROM hedges WHERE id = ?1",
        [db.last_insert_rowid()],
        hedge_row,
    )?)
}

/// Notes the exchange's own ID for a hedge order and when the exchange took it.
pub fn hedge_sent(db: &Connection, id: u64, exchange_id: &str, created_ms: i64) -> Result<()> {
    db.execute(
        "UPDATE hedges SET exchange_id = ?2, created_ms = ?3 WHERE id = ?1",
        params![id as i64, exchange_id, created_ms],
    )?;
    Ok(())
}

/// Notes what a hedge order has traded so far: ZANO, the USDT for it, and the fee.
pub fn hedge_progress(
    db: &Connection,
    id: u64,
    filled: Decimal,
    quote: Decimal,
    fee: Decimal,
) -> Result<()> {
    db.execute(
        "UPDATE hedges SET filled = ?2, quote = ?3, fee = ?4 WHERE id = ?1",
        params![
            id as i64,
            filled.to_string(),
            quote.to_string(),
            fee.to_string()
        ],
    )?;
    Ok(())
}

/// Forgets a hedge order that was planned and never came to exist on the exchange. What stays in the table
/// is then exactly the orders the exchange had.
pub fn hedge_dropped(db: &Connection, id: u64) -> Result<()> {
    db.execute("DELETE FROM hedges WHERE id = ?1", [id as i64])?;
    Ok(())
}

/// Notes that a hedge order can trade no more.
pub fn hedge_closed(db: &Connection, id: u64, now: i64) -> Result<()> {
    db.execute(
        "UPDATE hedges SET closed_at = ?2 WHERE id = ?1",
        params![id as i64, now],
    )?;
    Ok(())
}

fn hedge_row(row: &Row) -> rusqlite::Result<Hedge> {
    let exchange_id: Option<String> = row.get("exchange_id")?;
    let created_ms: Option<i64> = row.get("created_ms")?;
    Ok(Hedge {
        id: row.get::<_, i64>("id")? as u64,
        side: side_column(row)?,
        quantity: column(row, "quantity")?,
        price: column(row, "price")?,
        crossing: row.get("crossing")?,
        placed_at: row.get("placed_at")?,
        on_exchange: exchange_id.zip(created_ms),
        filled: column(row, "filled")?,
        closed_at: row.get("closed_at")?,
    })
}

/// The hedge order that may still trade, if there is one. There is never more than one at a time.
pub fn open_hedge(db: &Connection) -> Result<Option<Hedge>> {
    Ok(db
        .query_row(
            "SELECT * FROM hedges WHERE closed_at IS NULL ORDER BY id LIMIT 1",
            [],
            hedge_row,
        )
        .optional()?)
}

/// The newest hedge order, open or closed.
pub fn last_hedge(db: &Connection) -> Result<Option<Hedge>> {
    Ok(db
        .query_row(
            "SELECT * FROM hedges ORDER BY id DESC LIMIT 1",
            [],
            hedge_row,
        )
        .optional()?)
}

/// Every accepted swap as hedging sees it, oldest first.
// shortcut: a swap counts from the moment the wallet sent it. One that never makes it into a block stays counted
// and hedged; take it out again if that is ever seen to happen.
// shortcut: reads the whole history every time, as `executions` does. Keep a running balance, or start from
// the last moment nothing was owed, once there are enough fills for that to be slow.
pub fn exposures(db: &Connection) -> Result<Vec<hedge::Exposure>> {
    let mut query = db.prepare(
        "SELECT * FROM fills WHERE swap_tx IS NOT NULL ORDER BY started_at, transaction_id",
    )?;
    let fills = query.query_map([], |row| {
        let zano: Decimal = column(row, "zano")?;
        Ok(hedge::Exposure {
            id: row.get::<_, i64>("transaction_id")? as u64,
            time: row.get("started_at")?,
            // Selling fUSD brings ZANO in, buying it sends ZANO out.
            zano: if side_column(row)? == Side::Sell {
                zano
            } else {
                -zano
            },
            reference: column(row, "zano_usd")?,
            wanted: row.get("hedge")?,
        })
    })?;
    Ok(fills.collect::<rusqlite::Result<_>>()?)
}

/// Records a swap we have just proposed to the owner of another order.
pub fn take_proposed(db: &Connection, take: &Take) -> Result<()> {
    db.execute(
        "INSERT INTO takes (transaction_id, order_id, their_order_id, side, price, fusd, zano, proposed_at, fee)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            take.transaction_id as i64,
            take.order_id as i64,
            take.their_order_id as i64,
            side_name(take.side),
            take.price.to_string(),
            take.fusd.to_string(),
            take.zano.to_string(),
            take.proposed_at,
            take.fee.map(|fee| fee as i64)
        ],
    )?;
    Ok(())
}

/// Notes how a take ended: "settled", or why it was withdrawn. One that was withdrawn can still settle later.
pub fn take_ended(db: &Connection, transaction_id: u64, outcome: &str, now: i64) -> Result<()> {
    db.execute(
        "UPDATE takes SET ended_at = ?2, outcome = ?3 WHERE transaction_id = ?1",
        params![transaction_id as i64, now, outcome],
    )?;
    Ok(())
}

fn take_row(row: &Row) -> rusqlite::Result<Take> {
    Ok(Take {
        transaction_id: row.get::<_, i64>("transaction_id")? as u64,
        order_id: row.get::<_, i64>("order_id")? as u64,
        their_order_id: row.get::<_, i64>("their_order_id")? as u64,
        side: side_column(row)?,
        price: column(row, "price")?,
        fusd: column(row, "fusd")?,
        zano: column(row, "zano")?,
        fee: row.get::<_, Option<i64>>("fee")?.map(|fee| fee as u64),
        proposed_at: row.get("proposed_at")?,
    })
}

/// The take that is out, waiting for the other side to accept. There is at most one.
pub fn open_take(db: &Connection) -> Result<Option<Take>> {
    Ok(db
        .query_row(
            "SELECT * FROM takes WHERE ended_at IS NULL ORDER BY proposed_at LIMIT 1",
            [],
            take_row,
        )
        .optional()?)
}

/// The takes whose swap may yet show up in the wallet: the one that is out and the newest that were withdrawn,
/// since an owner who fetched the proposal before it was withdrawn can still complete it.
// shortcut: the newest 20. One withdrawn longer ago that settles after all shows in the wallet and in no fill.
pub fn unsettled_takes(db: &Connection) -> Result<Vec<Take>> {
    let mut query = db.prepare(
        "SELECT * FROM takes WHERE outcome IS NOT 'settled' ORDER BY proposed_at DESC LIMIT 20",
    )?;
    let takes = query.query_map([], take_row)?;
    Ok(takes.collect::<rusqlite::Result<_>>()?)
}

/// Whether a fill is already on record for this transaction on the chain.
pub fn swap_known(db: &Connection, swap_tx: &str) -> Result<bool> {
    Ok(db
        .query_row("SELECT 1 FROM fills WHERE swap_tx = ?1", [swap_tx], |_| {
            Ok(())
        })
        .optional()?
        .is_some())
}

/// Notes that the hedge for `zano`, the ZANO owed one, has been given up.
pub fn hedge_cancelled(db: &Connection, zano: Decimal, reason: &str, now: i64) -> Result<()> {
    db.execute(
        "INSERT INTO hedge_cancellations (time, zano, reason) VALUES (?1, ?2, ?3)",
        params![now, zano.to_string(), reason],
    )?;
    Ok(())
}

/// Every hedge that was given up, oldest first.
pub fn hedge_cancellations(db: &Connection) -> Result<Vec<hedge::Cancellation>> {
    let mut query = db.prepare("SELECT * FROM hedge_cancellations ORDER BY time, id")?;
    let cancellations = query.query_map([], |row| {
        Ok(hedge::Cancellation {
            time: row.get("time")?,
            zano: column(row, "zano")?,
            reason: row.get("reason")?,
        })
    })?;
    Ok(cancellations.collect::<rusqlite::Result<_>>()?)
}

/// What every hedge order has traded, oldest first.
pub fn executions(db: &Connection) -> Result<Vec<hedge::Execution>> {
    let mut query = db.prepare("SELECT * FROM hedges ORDER BY placed_at, id")?;
    let executions = query.query_map([], |row| {
        let filled: Decimal = column(row, "filled")?;
        Ok(hedge::Execution {
            time: row.get("placed_at")?,
            zano: if side_column(row)? == Side::Buy {
                filled
            } else {
                -filled
            },
            quote: column(row, "quote")?,
            fee: column(row, "fee")?,
        })
    })?;
    Ok(executions.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A database with the real schema that lives only as long as the test.
    pub fn memory() -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        migrate(&mut db, MIGRATIONS).unwrap();
        db
    }

    #[test]
    fn a_fill_is_followed_from_decision_to_confirmation() {
        let db = memory();
        let d = |number: &str| number.parse::<Decimal>().unwrap();
        let quote = Quote {
            side: Side::Sell,
            level: 2,
            price: d("0.319043827567"),
            amount: d("50"),
        };
        order_placed(&db, 3679873, &quote, d("0.3185"), 1_800_000_000).unwrap();
        // The order log answers for orders the engine placed, and only for those.
        let logged = order(&db, 3679873).unwrap().unwrap();
        assert_eq!(
            logged,
            LoggedOrder {
                side: Side::Sell,
                level: 2,
                price: d("0.319043827567")
            }
        );
        assert_eq!(order(&db, 7).unwrap(), None);

        // Decided, but the wallet has not answered: known, so never taken on again, yet not a fill to show.
        let fill = swap::Fill {
            fusd: d("12.3456"),
            zano: d("3.938787477611"),
        };
        assert!(!fill_known(&db, 51234).unwrap());
        fill_started(
            &db,
            51234,
            3679873,
            &logged,
            &fill,
            d("0.3185"),
            d("3.14"),
            true,
            1_800_000_100,
        )
        .unwrap();
        assert!(fill_known(&db, 51234).unwrap());
        assert!(
            fill_started(
                &db,
                51234,
                3679873,
                &logged,
                &fill,
                d("0.3185"),
                d("3.14"),
                true,
                1_800_000_100
            )
            .is_err()
        );
        assert!(fills(&db).unwrap().is_empty() && fills_to_confirm(&db).unwrap().is_empty());

        // The wallet accepted: now it is a fill, and Zano Trade still has to be told.
        fill_answered(&db, 51234, Ok("9e41c07a")).unwrap();
        assert_eq!(fills_to_confirm(&db).unwrap(), [51234]);
        let shown = fills(&db).unwrap();
        let shown = &shown[0];
        assert_eq!(
            (shown.transaction_id, shown.time, shown.side, shown.level),
            (51234, 1_800_000_100, Side::Sell, 2)
        );
        assert_eq!(
            (shown.price, shown.fusd, shown.zano),
            (d("0.319043827567"), d("12.3456"), d("3.938787477611"))
        );
        assert_eq!(
            (shown.fair, shown.zano_usd, shown.swap_tx.as_str()),
            (d("0.3185"), d("3.14"), "9e41c07a")
        );
        // Its block is not known until the node has said, and is kept from then on.
        assert_eq!(shown.height, None);
        fill_mined(&db, 51234, 3_928_131).unwrap();
        assert_eq!(fills(&db).unwrap()[0].height, Some(3_928_131));
        fill_confirmed(&db, 51234, 1_800_000_105).unwrap();
        assert!(fills_to_confirm(&db).unwrap().is_empty());

        // A swap the wallet turned down is known too, and is neither shown nor confirmed.
        fill_started(
            &db,
            51235,
            3679873,
            &logged,
            &fill,
            d("0.3185"),
            d("3.14"),
            false,
            1_800_000_200,
        )
        .unwrap();
        fill_answered(&db, 51235, Err("not enough money")).unwrap();
        assert!(fill_known(&db, 51235).unwrap());
        assert_eq!(fills(&db).unwrap().len(), 1);
        assert!(fills_to_confirm(&db).unwrap().is_empty());
    }

    #[test]
    fn hedges_are_followed_from_plan_to_close() {
        let db = memory();
        let d = |number: &str| number.parse::<Decimal>().unwrap();
        assert_eq!(
            (open_hedge(&db).unwrap(), last_hedge(&db).unwrap()),
            (None, None)
        );

        // Planned: on record before anything is sent, findable on the exchange by its client ID.
        let plan = hedge::Plan {
            side: Side::Sell,
            quantity: d("30.12"),
            price: d("3.196"),
            crossing: false,
        };
        let planned = hedge_planned(&db, &plan, 1_800_000_000).unwrap();
        let id = planned.id;
        assert_eq!(open_hedge(&db).unwrap().as_ref(), Some(&planned));
        assert_eq!(
            (planned.client_id().as_str(), planned.on_exchange.clone()),
            ("mm1800000000x1", None)
        );
        assert_eq!(
            (
                planned.side,
                planned.quantity,
                planned.price,
                planned.crossing
            ),
            (Side::Sell, d("30.12"), d("3.196"), false)
        );

        // Sent, partly traded, closed.
        hedge_sent(&db, id, "6b09445d", 1_800_000_000_123).unwrap();
        hedge_progress(&db, id, d("12"), d("38.352"), d("0.0767")).unwrap();
        let working = open_hedge(&db).unwrap().unwrap();
        assert_eq!(
            (working.on_exchange, working.filled),
            (Some(("6b09445d".to_owned(), 1_800_000_000_123)), d("12"))
        );
        hedge_closed(&db, id, 1_800_000_020).unwrap();
        assert_eq!(open_hedge(&db).unwrap(), None);
        assert_eq!(
            last_hedge(&db).unwrap().unwrap().closed_at,
            Some(1_800_000_020)
        );

        // A take is on record from its proposal. While it is out it is the open one; withdrawn, it is still
        // looked for in the wallet, and settled, no longer.
        let proposed = Take {
            transaction_id: 500,
            order_id: 1000,
            their_order_id: 42,
            side: Side::Buy,
            price: d("0.171"),
            fusd: d("25"),
            zano: d("4.275"),
            fee: Some(10_000_000_000),
            proposed_at: 1_800_000_040,
        };
        assert_eq!(open_take(&db).unwrap(), None);
        take_proposed(&db, &proposed).unwrap();
        assert_eq!(open_take(&db).unwrap().as_ref(), Some(&proposed));
        take_ended(&db, 500, "their order is no longer there", 1_800_000_050).unwrap();
        assert_eq!(open_take(&db).unwrap(), None);
        assert_eq!(unsettled_takes(&db).unwrap(), [proposed]);
        take_ended(&db, 500, "settled", 1_800_000_060).unwrap();
        assert!(unsettled_takes(&db).unwrap().is_empty());
        assert!(!swap_known(&db, "9e41c07a").unwrap());

        // A hedge that was given up is on record with what it was for and why.
        assert!(hedge_cancellations(&db).unwrap().is_empty());
        hedge_cancelled(&db, d("-8.5"), "no funds", 1_800_000_030).unwrap();
        let cancelled = &hedge_cancellations(&db).unwrap()[0];
        assert_eq!(
            (cancelled.time, cancelled.zano, cancelled.reason.as_str()),
            (1_800_000_030, d("-8.5"), "no funds")
        );

        // What hedging works from: the sale of 12 ZANO, and the fills with which way their ZANO went.
        let executions = executions(&db).unwrap();
        assert_eq!(
            (
                executions[0].time,
                executions[0].zano,
                executions[0].quote,
                executions[0].fee
            ),
            (1_800_000_000, d("-12"), d("38.352"), d("0.0767"))
        );
        let order = LoggedOrder {
            side: Side::Sell,
            level: 1,
            price: d("0.32"),
        };
        let fill = swap::Fill {
            fusd: d("100"),
            zano: d("32"),
        };
        fill_started(
            &db,
            1,
            7,
            &order,
            &fill,
            d("0.3185"),
            d("3.14"),
            true,
            1_799_999_990,
        )
        .unwrap();
        fill_answered(&db, 1, Ok("aa")).unwrap();
        let bought = LoggedOrder {
            side: Side::Buy,
            level: 1,
            price: d("0.31"),
        };
        let small = swap::Fill {
            fusd: d("10"),
            zano: d("3.1"),
        };
        fill_started(
            &db,
            2,
            8,
            &bought,
            &small,
            d("0.3185"),
            d("3.15"),
            false,
            1_799_999_995,
        )
        .unwrap();
        fill_answered(&db, 2, Ok("bb")).unwrap();
        fill_started(
            &db,
            3,
            8,
            &bought,
            &fill,
            d("0.3185"),
            d("3.15"),
            true,
            1_799_999_999,
        )
        .unwrap(); // never accepted
        let exposures = exposures(&db).unwrap();
        assert_eq!(exposures.len(), 2);
        assert_eq!(
            (
                exposures[0].id,
                exposures[0].zano,
                exposures[0].reference,
                exposures[0].wanted
            ),
            (1, d("32"), d("3.14"), true)
        );
        assert_eq!(
            (exposures[1].id, exposures[1].zano, exposures[1].wanted),
            (2, d("-3.1"), false)
        );
    }

    #[test]
    fn orders_are_logged_exactly() {
        let db = memory();
        let quote = Quote {
            side: Side::Sell,
            level: 2,
            price: "0.181080000001".parse().unwrap(),
            amount: "1000.5".parse().unwrap(),
        };
        order_placed(&db, 3677515, &quote, "0.18".parse().unwrap(), 1_800_000_000).unwrap();
        order_cancelled(&db, 3677515, 1_800_000_060).unwrap();
        order_cancelled(&db, 42, 1_800_000_060).unwrap(); // not ours, nothing to mark
        let row: (String, i64, String, String, String, i64, Option<i64>) = db
            .query_row("SELECT side, level, price, amount, fair, placed_at, cancelled_at FROM orders WHERE id = 3677515", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?))
            })
            .unwrap();
        assert_eq!(
            row,
            (
                "sell".to_owned(),
                2,
                "0.181080000001".to_owned(),
                "1000.5".to_owned(),
                "0.18".to_owned(),
                1_800_000_000,
                Some(1_800_000_060)
            )
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM orders", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    fn migrations_apply_once_and_in_order() {
        let mut db = Connection::open_in_memory().unwrap();
        let first = "CREATE TABLE a (x INTEGER); INSERT INTO a VALUES (1);";
        migrate(&mut db, &[first]).unwrap();
        // Run again with one more: only the new one may run, or `a` would hold two rows.
        migrate(
            &mut db,
            &[
                first,
                "CREATE TABLE b AS SELECT count(*) AS rows_in_a FROM a;",
            ],
        )
        .unwrap();
        migrate(
            &mut db,
            &[
                first,
                "CREATE TABLE b AS SELECT count(*) AS rows_in_a FROM a;",
            ],
        )
        .unwrap();
        let rows_in_a: i64 = db
            .query_row("SELECT rows_in_a FROM b", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows_in_a, 1);

        // A failing migration leaves the version where it was, so it runs again once fixed.
        assert!(
            migrate(
                &mut db,
                &[first, "", "CREATE TABLE c (x); THIS IS NOT SQL;"]
            )
            .is_err()
        );
        let version: u32 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 2);

        // An older build must not touch a newer database.
        assert!(migrate(&mut db, &[first]).is_err());
    }
}
