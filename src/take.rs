//! Market taking, apart from the site and the wallet: which order of someone else is worth taking, and whether
//! a wallet transaction is the swap a take was waiting for.

use crate::dex::{BookOrder, Side};
use crate::wallet::{Transfer, ZANO};
use mm_ui::TakingSettings;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::HashSet;

/// A swap we proposed to the owner of another order, as it is kept on record.
#[derive(Debug, Clone, PartialEq)]
pub struct Take {
    /// Zano Trade's ID for the proposed swap.
    pub transaction_id: u64,
    /// Our order placed to match theirs.
    pub order_id: u64,
    pub their_order_id: u64,
    /// Our side, of fUSD.
    pub side: Side,
    pub price: Decimal,
    pub fusd: Decimal,
    pub zano: Decimal,
    /// The network fee the proposal set for us to pay, in atomic units of ZANO. None for a take from before
    /// it was kept.
    pub fee: Option<u64>,
    pub proposed_at: i64,
}

/// An order worth taking, and how.
#[derive(Debug, PartialEq)]
pub struct Candidate {
    pub their_order: u64,
    pub their_address: String,
    /// Our side, of fUSD: we buy from their ask and sell into their bid.
    pub side: Side,
    /// Their price, ZANO per fUSD.
    pub price: Decimal,
    pub fusd: Decimal,
    /// The ZANO that changes hands, a fraction of the smallest unit rounded in their favour.
    pub zano: Decimal,
    /// How much better than fair value that is, percent, after the network fee.
    pub edge_pct: Decimal,
}

/// What the wallet can spend right now.
pub struct Funds {
    pub zano: Decimal,
    pub fusd: Decimal,
}

/// How much better than fair value a swap of `fusd` for `zano` is for us, in percent of its worth, once the
/// network `fee` in ZANO is paid: the initiator of a swap pays it, and that is us. None for figures too wild
/// to compute.
pub fn edge_pct(
    side: Side,
    fusd: Decimal,
    zano: Decimal,
    fair: Decimal,
    fee: Decimal,
) -> Option<Decimal> {
    let worth = fusd.checked_mul(fair).filter(|worth| !worth.is_zero())?;
    let gain = match side {
        Side::Buy => worth.checked_sub(zano)?,
        Side::Sell => zano.checked_sub(worth)?,
    };
    gain.checked_sub(fee)?
        .checked_div(worth)?
        .checked_mul(Decimal::ONE_HUNDRED)
}

/// The order in `book` most worth taking at a fair value of `fair` ZANO per fUSD, if any is worth it under the
/// settings. Orders of our own and those in `skip` are passed over. No more is taken than the order has left,
/// its owner allows per match, the settings allow, or `funds` can pay for with the `fee` on top.
#[allow(clippy::too_many_arguments)] // each is one fact about the moment; a struct would only rename them
pub fn candidate(
    book: &[BookOrder],
    our_address: &str,
    fair: Decimal,
    settings: &TakingSettings,
    funds: &Funds,
    fee: Decimal,
    fusd_decimals: u32,
    skip: &HashSet<u64>,
) -> Option<Candidate> {
    let limit = crate::quote::decimal(settings.max_fusd)?;
    let min_edge = crate::quote::decimal(settings.min_edge_pct)?;
    let worth_taking = |order: &BookOrder| {
        if order.user.address == our_address || skip.contains(&order.id) {
            return None;
        }
        let (side, affordable) = match order.side {
            Side::Sell => (
                Side::Buy,
                funds.zano.checked_sub(fee)?.checked_div(order.price)?,
            ),
            Side::Buy if funds.zano >= fee => (Side::Sell, funds.fusd),
            Side::Buy => return None,
        };
        let fusd = order
            .left
            .min(order.max_per_apply_amount.unwrap_or(Decimal::MAX))
            .min(limit)
            .min(affordable)
            .round_dp_with_strategy(fusd_decimals, RoundingStrategy::ToZero);
        if fusd <= Decimal::ZERO || order.min_per_apply_amount.is_some_and(|least| fusd < least) {
            return None;
        }
        // What we pay is rounded up and what we get rounded down: a bot on the other side checks the amounts
        // against its own price to the last unit.
        let rounding = match side {
            Side::Buy => RoundingStrategy::AwayFromZero,
            Side::Sell => RoundingStrategy::ToZero,
        };
        let zano = fusd
            .checked_mul(order.price)?
            .round_dp_with_strategy(crate::wallet::ZANO_DECIMALS, rounding);
        let edge_pct = edge_pct(side, fusd, zano, fair, fee)?;
        (zano > Decimal::ZERO && edge_pct >= min_edge).then(|| Candidate {
            their_order: order.id,
            their_address: order.user.address.clone(),
            side,
            price: order.price,
            fusd,
            zano,
            edge_pct,
        })
    };
    book.iter()
        .filter_map(worth_taking)
        .max_by_key(|candidate| candidate.edge_pct)
}

/// `amount` in the smallest units of an asset with `decimals` decimals. None if it is finer than that or too
/// large.
pub fn atomic(amount: Decimal, decimals: u32) -> Option<u64> {
    let units = amount.checked_mul(Decimal::from(10u64.checked_pow(decimals)?))?;
    units.fract().is_zero().then(|| units.to_u64()).flatten()
}

/// Whether `transfer`, a transaction of our wallet, is the swap `take` proposed: the fUSD it moved is the
/// take's to the unit, and so is the ZANO with the take's fee on top. Two takes a hair apart in price are told
/// apart by that. A take whose fee was not kept is allowed any fee up to `max_fee`. A transaction from before
/// the proposal is not it.
pub fn settles(
    transfer: &Transfer,
    take: &Take,
    fusd_asset: &str,
    fusd_decimals: u32,
    max_fee: u64,
) -> bool {
    moved(
        transfer,
        take.side,
        take.fusd,
        take.zano,
        take.fee,
        max_fee,
        take.proposed_at,
        fusd_asset,
        fusd_decimals,
    )
}

/// Whether `transfer`, a transaction of our wallet, is a swap on our `side` (of fUSD) for exactly `fusd` and
/// `zano`: the fUSD to the unit, and the ZANO with a network fee on our side of `fee`, or of anything up to
/// `max_fee` when that is not known. A transaction from more than a minute before `since` is not it.
#[allow(clippy::too_many_arguments)] // the swap's own figures, each one compared
pub fn moved(
    transfer: &Transfer,
    side: Side,
    fusd: Decimal,
    zano: Decimal,
    fee: Option<u64>,
    max_fee: u64,
    since: i64,
    fusd_asset: &str,
    fusd_decimals: u32,
) -> bool {
    let (Some(fusd), Some(zano)) = (
        atomic(fusd, fusd_decimals),
        atomic(zano, crate::wallet::ZANO_DECIMALS),
    ) else {
        return false;
    };
    let net = |asset: &str| -> i128 {
        let moved = transfer
            .subtransfers
            .iter()
            .filter(|part| part.asset_id == asset);
        moved
            .map(|part| {
                let amount = i128::from(part.amount);
                if part.is_income { amount } else { -amount }
            })
            .sum()
    };
    let (fusd, zano) = match side {
        Side::Buy => (i128::from(fusd), -i128::from(zano)),
        Side::Sell => (-i128::from(fusd), i128::from(zano)),
    };
    let fee_paid = zano - net(ZANO);
    let fee_fits = match fee {
        Some(fee) => fee_paid == i128::from(fee),
        None => (0..=i128::from(max_fee)).contains(&fee_paid),
    };
    // A minute of leeway: the wallet stamps a transaction with the time it first saw it.
    transfer.timestamp + 60 >= since && net(fusd_asset) == fusd && fee_fits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dex::BookUser;
    use crate::wallet::Subtransfer;

    const FUSD: &str = "fusd";

    fn d(number: &str) -> Decimal {
        number.parse().unwrap()
    }

    fn order(id: u64, side: Side, price: &str, left: &str, owner: &str) -> BookOrder {
        BookOrder {
            id,
            side,
            price: d(price),
            left: d(left),
            min_per_apply_amount: None,
            max_per_apply_amount: None,
            user: BookUser {
                address: owner.to_owned(),
            },
        }
    }

    fn settings() -> TakingSettings {
        TakingSettings {
            enabled: true,
            min_edge_pct: 1.0,
            max_fusd: 25.0,
        }
    }

    fn pick(book: &[BookOrder], funds: (&str, &str)) -> Option<Candidate> {
        let funds = Funds {
            zano: d(funds.0),
            fusd: d(funds.1),
        };
        // Fair value 0.30 ZANO per fUSD, a network fee of 0.01 ZANO, fUSD with 4 decimals.
        candidate(
            book,
            "us",
            d("0.3"),
            &settings(),
            &funds,
            d("0.01"),
            4,
            &HashSet::from([9]),
        )
    }

    #[test]
    fn the_order_most_under_fair_value_is_taken_within_every_limit() {
        // An ask 5 % under fair value, a bid 4 % over it, an ask too close to fair to bother with, an ask of
        // our own, and a cheap one that is to be passed over.
        let book = [
            order(1, Side::Sell, "0.285", "100", "ann"),
            order(2, Side::Buy, "0.312", "100", "bob"),
            order(3, Side::Sell, "0.299", "100", "cat"),
            order(4, Side::Sell, "0.2", "100", "us"),
            order(9, Side::Sell, "0.2", "100", "dan"),
        ];
        // The ask wins. We buy the 25 fUSD the settings allow, for 7.125 ZANO: worth 7.5, so 0.375 gained,
        // less the fee of 0.01, which is 4.8667 % of the worth.
        let take = pick(&book, ("1000", "1000")).unwrap();
        assert_eq!(
            (
                take.their_order,
                take.their_address.as_str(),
                take.side,
                take.fusd,
                take.zano
            ),
            (1, "ann", Side::Buy, d("25"), d("7.125"))
        );
        assert_eq!(take.edge_pct.round_dp(4), d("4.8667"));

        // With too little ZANO to buy, the bid is next: we sell 25 fUSD into it for 7.8 ZANO.
        let take = pick(&book, ("0.5", "1000")).unwrap();
        assert_eq!(
            (take.their_order, take.side, take.fusd, take.zano),
            (2, Side::Sell, d("25"), d("7.8"))
        );
        // No more is offered than the wallet holds, and nothing without ZANO for the fee.
        assert_eq!(pick(&book[1..2], ("0.5", "10.5")).unwrap().fusd, d("10.5"));
        assert_eq!(pick(&book[1..2], ("0.005", "1000")), None);
        // Buying, the fee comes out of the ZANO first: 1.435 ZANO buy 5 fUSD at 0.285 and not a unit more.
        assert_eq!(pick(&book[..1], ("1.435", "0")).unwrap().fusd, d("5"));

        // The owner's own limits per match are kept: no more than their most, and nothing under their least.
        let mut capped = order(1, Side::Sell, "0.285", "100", "ann");
        capped.max_per_apply_amount = Some(d("10"));
        assert_eq!(pick(&[capped], ("1000", "0")).unwrap().fusd, d("10"));
        let mut floored = order(1, Side::Sell, "0.285", "100", "ann");
        floored.min_per_apply_amount = Some(d("50"));
        assert_eq!(pick(&[floored], ("1000", "0")), None);

        // A take so small that the fee eats the edge is not worth it: 0.5 fUSD gain 0.0075 ZANO, the fee is 0.01.
        assert_eq!(
            pick(
                &[order(1, Side::Sell, "0.285", "0.5", "ann")],
                ("1000", "0")
            ),
            None
        );
        // What we pay is rounded up to the smallest unit of ZANO and what we get is rounded down.
        let odd = "0.285000000000";
        let third = [order(1, Side::Sell, "0.2850000000005", "25", "ann")];
        assert_eq!(
            pick(&third, ("1000", "0")).unwrap().zano,
            d("7.125000000013")
        );
        let third = [order(2, Side::Buy, "0.3120000000005", "25", "bob")];
        assert_eq!(
            pick(&third, ("1000", "1000")).unwrap().zano,
            d("7.800000000012")
        );
        assert_eq!(atomic(d(odd), 12), Some(285_000_000_000));
        assert_eq!(atomic(d("0.00001"), 4), None);
    }

    #[test]
    fn a_wallet_transaction_is_matched_to_the_take_it_settles() {
        let take = Take {
            transaction_id: 7,
            order_id: 70,
            their_order_id: 1,
            side: Side::Buy,
            price: d("0.285"),
            fusd: d("25"),
            zano: d("7.125"),
            fee: Some(10_000_000_000),
            proposed_at: 1_000,
        };
        let transfer = |timestamp, parts: &[(&str, u64, bool)]| Transfer {
            tx_hash: "aa".to_owned(),
            height: 0,
            timestamp,
            tx_type: 0,
            is_mining: false,
            subtransfers: parts
                .iter()
                .map(|(asset, amount, is_income)| Subtransfer {
                    amount: *amount,
                    asset_id: (*asset).to_owned(),
                    is_income: *is_income,
                })
                .collect(),
        };
        let settles = |transfer: &Transfer, take: &Take| {
            super::settles(transfer, take, FUSD, 4, 20_000_000_000)
        };
        // We bought: 25 fUSD came in, and 7.125 ZANO went out with the fee of 0.01 on top.
        let bought = [(FUSD, 250_000, true), (ZANO, 7_135_000_000_000, false)];
        assert!(settles(&transfer(1_010, &bought), &take));
        // Not the same swap: from before the proposal, another amount of fUSD, or far more ZANO gone.
        assert!(!settles(&transfer(900, &bought), &take));
        let other = [(FUSD, 250_001, true), (ZANO, 7_135_000_000_000, false)];
        assert!(!settles(&transfer(1_010, &other), &take));
        let dear = [(FUSD, 250_000, true), (ZANO, 7_500_000_000_000, false)];
        assert!(!settles(&transfer(1_010, &dear), &take));
        // Nor the swap of another take for the same fUSD at a price a hair higher: 7.126 ZANO and the fee.
        let near = [(FUSD, 250_000, true), (ZANO, 7_136_000_000_000, false)];
        assert!(!settles(&transfer(1_010, &near), &take));
        // A take from before the fee was kept cannot be that exact, and is matched within the largest fee.
        let old = Take {
            fee: None,
            ..take.clone()
        };
        assert!(settles(&transfer(1_010, &near), &old) && settles(&transfer(1_010, &bought), &old));

        // We sold: the fUSD went out, the ZANO came in, and the fee went out of the ZANO as a part of its own.
        let sale = Take {
            side: Side::Sell,
            ..take.clone()
        };
        let sold = [
            (FUSD, 250_000, false),
            (ZANO, 7_125_000_000_000, true),
            (ZANO, 10_000_000_000, false),
        ];
        assert!(settles(&transfer(1_010, &sold), &sale));
        assert!(!settles(&transfer(1_010, &sold), &take));
    }
}
