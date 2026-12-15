//! The arithmetic of hedging, apart from any exchange: which fills an executed hedge covers and what that cost,
//! how much ZANO is still owed a hedge, and the order to place for it.

use crate::dex::Side;
use crate::nonkyc::Rules;
use mm_ui::{HedgeOrderType, HedgeSettings, HedgeStatus};
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::{HashMap, VecDeque};

/// A fill as hedging sees it.
pub struct Exposure {
    /// The fill's ID.
    pub id: u64,
    pub time: i64,
    /// ZANO the fill brought in (positive) or took out (negative).
    pub zano: Decimal,
    /// USDT per ZANO when the fill happened: what a hedge is measured against.
    pub reference: Decimal,
    /// False for a fill taken while hedging was switched off. Such a fill is never hedged later.
    pub wanted: bool,
}

/// What one hedge order has traded so far.
pub struct Execution {
    pub time: i64,
    /// ZANO bought on the exchange (positive) or sold there (negative).
    pub zano: Decimal,
    /// USDT paid or received for it, before the fee.
    pub quote: Decimal,
    /// The exchange's fee in USDT.
    pub fee: Decimal,
}

/// A hedge that was given up: it failed, and one made later would be made at another price.
pub struct Cancellation {
    pub time: i64,
    /// The ZANO that was owed a hedge until then. Positive was to be sold.
    pub zano: Decimal,
    pub reason: String,
}

/// How one fill stands with its hedge.
#[derive(Debug, PartialEq)]
pub struct Cover {
    pub status: HedgeStatus,
    /// ZANO of the fill that hedge trades cover so far.
    pub hedged: Decimal,
    /// Why the hedge for the fill, or for the rest of it, was cancelled, if it was.
    pub cancelled: Option<String>,
    /// Average USDT per ZANO of the hedge trades covering it. Zero if none do.
    pub price: Decimal,
    /// What hedging away from the fill's reference price cost, in USDT. Negative when the hedge did better.
    pub slippage: Decimal,
    /// The same, in hundredths of a percent of the hedged value.
    pub slippage_bps: Decimal,
    /// This fill's share of the exchange fees, in USDT.
    pub fee: Decimal,
}

/// The state of the books: every fill's cover, and the ZANO still owed a hedge. Positive `owed` is ZANO to sell.
pub struct Books {
    pub covers: HashMap<u64, Cover>,
    pub owed: Decimal,
}

/// Matches fills against each other and against the hedge trades, oldest first. A fill that brings ZANO in is
/// offset by a later fill that takes ZANO out, and the reverse; what is left over is what hedge trades cover.
/// A cancelled hedge settles what was owed just as a trade would, at no cost and with nothing hedged.
/// `pending` is how a fill stands that is still owed a hedge: `Working` while a hedge order is on the exchange,
/// `Blocked` when one is called for and cannot be placed, `Waiting` otherwise.
pub fn books(
    fills: &[Exposure],
    executions: &[Execution],
    cancellations: &[Cancellation],
    pending: HedgeStatus,
) -> Books {
    #[derive(Default, Clone)]
    struct Tally {
        hedged: Decimal,
        quote: Decimal,
        fee: Decimal,
        /// The cancellation that settled part of the fill, if one did.
        cancelled: Option<usize>,
    }
    // What is still open of each fill, oldest first. An open amount without a fill is a hedge that traded more
    // than was owed; later fills are matched against it like against any other.
    let mut open: VecDeque<(Option<usize>, Decimal)> = VecDeque::new();
    let mut tallies = vec![Tally::default(); fills.len()];
    // Takes `amount` (signed) out of the open amounts of the opposite sign, oldest first, and returns the rest.
    let settle = |open: &mut VecDeque<(Option<usize>, Decimal)>,
                  mut amount: Decimal,
                  mut each: Box<dyn FnMut(usize, Decimal) + '_>| {
        while let Some((fill, left)) = open.front_mut() {
            if amount.is_zero() || left.is_sign_negative() == amount.is_sign_negative() {
                break;
            }
            let take = amount.abs().min(left.abs());
            if let Some(fill) = *fill {
                each(fill, take);
            }
            *left += if left.is_sign_negative() { take } else { -take };
            amount += if amount.is_sign_negative() {
                take
            } else {
                -take
            };
            if left.is_zero() {
                open.pop_front();
            }
        }
        amount
    };

    // All three lists in one order of time. At the same second a fill goes first, since its hedge cannot precede
    // it, and a cancellation last: it gives up what the trades before it left.
    const FILL: u8 = 0;
    const EXECUTION: u8 = 1;
    const CANCELLATION: u8 = 2;
    let mut events: Vec<(i64, u8, usize)> = (0..fills.len())
        .map(|index| (fills[index].time, FILL, index))
        .collect();
    events.extend((0..executions.len()).map(|index| (executions[index].time, EXECUTION, index)));
    events.extend(
        (0..cancellations.len()).map(|index| (cancellations[index].time, CANCELLATION, index)),
    );
    events.sort();
    for (_, kind, index) in events {
        if kind == CANCELLATION {
            settle(
                &mut open,
                -cancellations[index].zano,
                Box::new(|fill, _| tallies[fill].cancelled = Some(index)),
            );
        } else if kind == EXECUTION {
            let execution = &executions[index];
            let total = execution.zano.abs();
            if total.is_zero() {
                continue;
            }
            let rest = settle(
                &mut open,
                execution.zano,
                Box::new(|fill, take| {
                    // Multiplied before divided, so that a share like 10/24 loses nothing to rounding.
                    tallies[fill].hedged += take;
                    tallies[fill].quote += execution.quote * take / total;
                    tallies[fill].fee += execution.fee * take / total;
                }),
            );
            if !rest.is_zero() {
                open.push_back((None, rest));
            }
        } else if fills[index].wanted {
            let rest = settle(&mut open, fills[index].zano, Box::new(|_, _| {}));
            if !rest.is_zero() {
                open.push_back((Some(index), rest));
            }
        }
    }

    let still_open = |index: usize| open.iter().any(|(fill, _)| *fill == Some(index));
    let covers = fills.iter().enumerate().map(|(index, fill)| {
        let Tally {
            hedged,
            quote,
            fee,
            cancelled,
        } = tallies[index].clone();
        let status = match (fill.wanted, still_open(index), hedged.is_zero()) {
            (false, ..) => HedgeStatus::Unhedged,
            (true, true, _) => pending,
            (true, false, _) if cancelled.is_some() => HedgeStatus::Cancelled,
            (true, false, true) => HedgeStatus::Netted,
            (true, false, false) => HedgeStatus::Filled,
        };
        let price = if hedged.is_zero() {
            Decimal::ZERO
        } else {
            quote / hedged
        };
        // ZANO that came in is sold on the exchange, so a price under the reference is the cost; ZANO that went
        // out is bought back, so a price over it is.
        let at_reference = fill.reference * hedged;
        let slippage = if fill.zano.is_sign_negative() {
            quote - at_reference
        } else {
            at_reference - quote
        };
        let slippage_bps = if at_reference.is_zero() {
            Decimal::ZERO
        } else {
            slippage / at_reference * Decimal::from(10_000)
        };
        (
            fill.id,
            Cover {
                status,
                hedged,
                cancelled: cancelled.map(|index| cancellations[index].reason.clone()),
                price,
                slippage,
                slippage_bps,
                fee,
            },
        )
    });
    Books {
        covers: covers.collect(),
        owed: open.iter().map(|(_, left)| *left).sum(),
    }
}

/// A hedge order to place.
#[derive(Debug, PartialEq)]
pub struct Plan {
    /// Of ZANO, on the exchange.
    pub side: Side,
    pub quantity: Decimal,
    /// Limit price, USDT per ZANO.
    pub price: Decimal,
    /// True for an order priced to trade at once, false for one that rests at the best price on its own side.
    pub crossing: bool,
}

/// What the exchange offers right now, as far as an order's plan needs it.
pub struct Venue {
    pub best_bid: Decimal,
    pub best_ask: Decimal,
    pub rules: Rules,
    /// What the account can spend.
    pub zano: Decimal,
    pub usdt: Decimal,
}

/// The order that hedges `owed` ZANO under the settings, or None while `owed` is within the threshold or under
/// the exchange's smallest order: what a hedge leaves over to rounding waits for the next one. Errors with the
/// reason when an order is called for and cannot be placed, for want of funds or of a sane price.
///
/// `cross` says the patient attempt has been made: under "limit, then market" the first order rests at the
/// best price on its own side, and only its follow-up is priced to trade at once. That one may reach as far as
/// the largest slippage from the middle of the book and no further; whatever it cannot fill there stays unfilled.
pub fn plan(
    owed: Decimal,
    settings: &HedgeSettings,
    cross: bool,
    venue: &Venue,
) -> Result<Option<Plan>, String> {
    let decimal =
        |number: f64| crate::quote::decimal(number).ok_or("a hedge setting is not a number");
    if owed.abs() <= decimal(settings.threshold_zano)? {
        return Ok(None);
    }
    let Venue {
        best_bid,
        best_ask,
        rules,
        ..
    } = *venue;
    if best_bid <= Decimal::ZERO || best_ask < best_bid {
        return Err("the exchange's order book is empty or crossed".to_owned());
    }
    let side = if owed.is_sign_positive() {
        Side::Sell
    } else {
        Side::Buy
    };
    let crossing = cross || settings.order_type == HedgeOrderType::Market;
    let mid = (best_bid + best_ask) / Decimal::TWO;
    let reach = mid * decimal(settings.max_slippage_pct)? / Decimal::ONE_HUNDRED;
    // A crossing price is rounded towards the middle of the book: never further out than the slippage allows.
    let price = match (side, crossing) {
        (Side::Sell, false) => best_ask,
        (Side::Buy, false) => best_bid,
        (Side::Sell, true) => (mid - reach)
            .round_dp_with_strategy(rules.price_decimals, RoundingStrategy::AwayFromZero),
        (Side::Buy, true) => {
            (mid + reach).round_dp_with_strategy(rules.price_decimals, RoundingStrategy::ToZero)
        }
    };
    if price <= Decimal::ZERO {
        return Err("the hedge price works out at zero".to_owned());
    }
    // No more than the account can pay for. A purchase also has to leave room for the exchange's fee.
    let with_fee = price * (Decimal::ONE + decimal(settings.fee_pct)? / Decimal::ONE_HUNDRED);
    let affordable = match side {
        Side::Sell => venue.zano,
        Side::Buy => venue.usdt / with_fee,
    };
    let whole = |zano: Decimal| {
        zano.round_dp_with_strategy(rules.quantity_decimals, RoundingStrategy::ToZero)
    };
    let wanted = whole(owed.abs());
    if wanted * price < rules.min_quote {
        return Ok(None); // too small for the exchange to take: it waits for more, as under the threshold
    }
    let quantity = whole(wanted.min(affordable));
    if quantity * price < rules.min_quote {
        let (have, asset) = if side == Side::Sell {
            (venue.zano, "ZANO")
        } else {
            (venue.usdt, "USDT")
        };
        return Err(format!(
            "{} ZANO need hedging and the exchange account has only {} {asset}",
            owed.abs().round_dp(2),
            have.round_dp(2)
        ));
    }
    Ok(Some(Plan {
        side,
        quantity,
        price,
        crossing,
    }))
}

/// What to give up of `owed` when a hedge order priced to trade at once, on `side` of ZANO, traded only
/// `executed` of its `quantity`: the part it was for and did not trade. Fills that came in while it was out were
/// not part of it, and stay owed for an attempt of their own. Never more than is owed, nor the other way.
pub fn unfilled_part(owed: Decimal, side: Side, quantity: Decimal, executed: Decimal) -> Decimal {
    let left = (quantity - executed).max(Decimal::ZERO);
    // Selling ZANO hedges ZANO owed to be sold, which is positive.
    match side {
        Side::Sell if owed > Decimal::ZERO => left.min(owed),
        Side::Buy if owed < Decimal::ZERO => -left.min(-owed),
        _ => Decimal::ZERO,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(number: &str) -> Decimal {
        number.parse().unwrap()
    }

    #[test]
    fn only_what_a_failed_order_was_for_is_given_up() {
        // An order to sell 100 ZANO traded 60. Meanwhile a fill of 300 came in: 340 are owed, 40 are given up.
        assert_eq!(unfilled_part(d("340"), Side::Sell, d("100"), d("60")), d("40"));
        // The same the other way round: buying back.
        assert_eq!(unfilled_part(d("-340"), Side::Buy, d("100"), d("60")), d("-40"));
        // Never more than is owed: fills the other way have since brought it down to 25.
        assert_eq!(unfilled_part(d("25"), Side::Sell, d("100"), d("60")), d("25"));
        // Nothing when the order filled, or when what is owed now runs the other way.
        assert_eq!(unfilled_part(d("340"), Side::Sell, d("100"), d("100")), d("0"));
        assert_eq!(unfilled_part(d("-50"), Side::Sell, d("100"), d("60")), d("0"));
        assert_eq!(unfilled_part(d("0"), Side::Buy, d("100"), d("60")), d("0"));
    }

    /// A fill of `zano` at second `time`, taken at a reference of 3 USDT per ZANO with hedging on.
    fn fill(id: u64, time: i64, zano: &str) -> Exposure {
        Exposure {
            id,
            time,
            zano: d(zano),
            reference: d("3"),
            wanted: true,
        }
    }

    fn sold(time: i64, zano: &str, quote: &str, fee: &str) -> Execution {
        Execution {
            time,
            zano: -d(zano),
            quote: d(quote),
            fee: d(fee),
        }
    }

    #[test]
    fn opposite_fills_offset_each_other_before_anything_is_hedged() {
        // 10 ZANO in, then 4 out, then 6 out: nothing is left to hedge, and no fill needed the exchange.
        let fills = [fill(1, 100, "10"), fill(2, 110, "-4"), fill(3, 120, "-6")];
        let books = books(&fills, &[], &[], HedgeStatus::Waiting);
        assert_eq!(books.owed, d("0"));
        assert!(
            books
                .covers
                .values()
                .all(|cover| cover.status == HedgeStatus::Netted && cover.fee.is_zero())
        );

        // Stop after the second fill and 6 ZANO are owed a sale. The first fill waits for it; the second is settled.
        let books = super::books(&fills[..2], &[], &[], HedgeStatus::Waiting);
        assert_eq!(books.owed, d("6"));
        assert_eq!(
            (books.covers[&1].status, books.covers[&2].status),
            (HedgeStatus::Waiting, HedgeStatus::Netted)
        );
        // With an order on the exchange the first fill is being worked; with one that cannot be placed it is stuck.
        for pending in [HedgeStatus::Working, HedgeStatus::Blocked] {
            let books = super::books(&fills[..2], &[], &[], pending);
            assert_eq!(
                (books.covers[&1].status, books.covers[&2].status),
                (pending, HedgeStatus::Netted)
            );
        }
    }

    #[test]
    fn a_hedge_covers_the_oldest_fills_first_and_its_cost_is_shared_out() {
        // 10 and 20 ZANO in at a reference of 3 USDT. Then 24 ZANO are sold at 2.97 for 71.28 USDT, fee 0.24.
        let fills = [fill(1, 100, "10"), fill(2, 110, "20")];
        let books = books(
            &fills,
            &[sold(120, "24", "71.28", "0.24")],
            &[],
            HedgeStatus::Waiting,
        );
        assert_eq!(books.owed, d("6")); // of the second fill

        // The first fill is covered in full: 10 ZANO, sold 0.03 under the reference, a cost of 0.30 USDT or
        // 100 bps, and 10/24 of the fee.
        let first = &books.covers[&1];
        assert_eq!(
            (
                first.status,
                first.price,
                first.slippage,
                first.slippage_bps,
                first.fee
            ),
            (HedgeStatus::Filled, d("2.97"), d("0.3"), d("100"), d("0.1"))
        );
        // The second has 14 of its 20 ZANO covered and waits for the rest.
        let second = &books.covers[&2];
        assert_eq!(
            (
                second.status,
                second.hedged,
                second.price,
                second.slippage,
                second.fee
            ),
            (
                HedgeStatus::Waiting,
                d("14"),
                d("2.97"),
                d("0.42"),
                d("0.14")
            )
        );

        // A purchase is measured the other way round: buying 5 ZANO back at 3.06 costs 0.30 over the reference.
        let bought = Execution {
            time: 120,
            zano: d("5"),
            quote: d("15.3"),
            fee: d("0.03"),
        };
        let books = super::books(&[fill(1, 100, "-5")], &[bought], &[], HedgeStatus::Waiting);
        let cover = &books.covers[&1];
        assert_eq!(
            (
                books.owed,
                cover.status,
                cover.price,
                cover.slippage,
                cover.slippage_bps
            ),
            (d("0"), HedgeStatus::Filled, d("3.06"), d("0.3"), d("200"))
        );
    }

    #[test]
    fn fills_taken_with_hedging_off_are_never_hedged() {
        let mut unhedged = fill(1, 100, "10");
        unhedged.wanted = false;
        let books = books(
            &[unhedged, fill(2, 110, "-3")],
            &[],
            &[],
            HedgeStatus::Waiting,
        );
        assert_eq!(books.owed, d("-3")); // the first fill does not offset the second either
        assert_eq!(
            (books.covers[&1].status, books.covers[&2].status),
            (HedgeStatus::Unhedged, HedgeStatus::Waiting)
        );
    }

    #[test]
    fn a_hedge_that_traded_too_much_is_carried_as_owed_the_other_way() {
        // 10 ZANO in, 12 sold: 2 ZANO are now owed a purchase, and the next fill bringing ZANO in settles them.
        let fills = [fill(1, 100, "10"), fill(2, 130, "2")];
        let executions = [sold(120, "12", "36", "0.12")];
        let waiting = HedgeStatus::Waiting;
        assert_eq!(books(&fills[..1], &executions, &[], waiting).owed, d("-2"));
        let books = books(&fills, &executions, &[], waiting);
        assert_eq!(
            (books.owed, books.covers[&2].status),
            (d("0"), HedgeStatus::Netted)
        );
    }

    #[test]
    fn a_cancelled_hedge_is_owed_no_longer_and_its_fills_say_so() {
        // 10 and 20 ZANO in. 12 are sold; the hedge for the other 18 fails and is given up.
        let fills = [fill(1, 100, "10"), fill(2, 110, "20")];
        let executions = [sold(120, "12", "35.64", "0.12")];
        let cancelled = [Cancellation {
            time: 125,
            zano: d("18"),
            reason: "no funds".to_owned(),
        }];
        let books = books(&fills, &executions, &cancelled, HedgeStatus::Waiting);
        assert_eq!(books.owed, d("0"));
        // The first fill was sold in full. The second had 2 of its 20 ZANO sold, and carries the reason for
        // the rest.
        let (first, second) = (&books.covers[&1], &books.covers[&2]);
        assert_eq!(
            (first.status, first.hedged, first.cancelled.as_deref()),
            (HedgeStatus::Filled, d("10"), None)
        );
        assert_eq!(
            (second.status, second.hedged, second.cancelled.as_deref()),
            (HedgeStatus::Cancelled, d("2"), Some("no funds"))
        );

        // A later fill starts from nothing owed: what was given up is not hedged along with it.
        let later = [fill(1, 100, "10"), fill(2, 110, "20"), fill(3, 130, "-5")];
        let books = super::books(&later, &executions, &cancelled, HedgeStatus::Waiting);
        assert_eq!(
            (books.owed, books.covers[&3].status),
            (d("-5"), HedgeStatus::Waiting)
        );
    }

    fn settings() -> HedgeSettings {
        // Hedges above 25 ZANO, "limit, then market", at most 0.25 % slippage, 0.2 % fee.
        crate::config::tests::sample().settings.hedge
    }

    fn venue(zano: &str, usdt: &str) -> Venue {
        let rules = Rules {
            price_decimals: 4,
            quantity_decimals: 2,
            min_quote: d("1"),
        };
        Venue {
            best_bid: d("3.18"),
            best_ask: d("3.196"),
            rules,
            zano: d(zano),
            usdt: d(usdt),
        }
    }

    #[test]
    fn the_first_order_rests_and_the_follow_up_crosses_within_the_slippage() {
        let venue = venue("1000", "10000");
        assert_eq!(plan(d("25"), &settings(), false, &venue), Ok(None)); // at the threshold, not above it
        assert_eq!(plan(d("-25"), &settings(), true, &venue), Ok(None));

        // 30.129 ZANO to sell: cut to the market's 2 decimals, first resting at the best ask...
        let resting = plan(d("30.129"), &settings(), false, &venue)
            .unwrap()
            .unwrap();
        assert_eq!(
            resting,
            Plan {
                side: Side::Sell,
                quantity: d("30.12"),
                price: d("3.196"),
                crossing: false
            }
        );
        // ...then crossing, no lower than 0.25 % under the mid of 3.188: 3.18003, rounded up to 3.1801.
        let crossing = plan(d("30.129"), &settings(), true, &venue)
            .unwrap()
            .unwrap();
        assert_eq!(
            crossing,
            Plan {
                side: Side::Sell,
                quantity: d("30.12"),
                price: d("3.1801"),
                crossing: true
            }
        );

        // Buying: rests at the best bid, then crosses no higher than 3.19597, rounded down to 3.1959.
        let resting = plan(d("-40"), &settings(), false, &venue).unwrap().unwrap();
        assert_eq!(
            (resting.side, resting.price, resting.crossing),
            (Side::Buy, d("3.18"), false)
        );
        assert_eq!(
            plan(d("-40"), &settings(), true, &venue)
                .unwrap()
                .unwrap()
                .price,
            d("3.1959")
        );

        // With the order type set to market there is no patient attempt.
        let mut market = settings();
        market.order_type = HedgeOrderType::Market;
        assert!(
            plan(d("30"), &market, false, &venue)
                .unwrap()
                .unwrap()
                .crossing
        );
    }

    #[test]
    fn an_order_is_cut_to_what_the_account_holds_or_refused() {
        // 30 ZANO to sell, 12.345 on the account: sell those.
        assert_eq!(
            plan(d("30"), &settings(), true, &venue("12.345", "0"))
                .unwrap()
                .unwrap()
                .quantity,
            d("12.34")
        );
        // 40 ZANO to buy at up to 3.1959, with 53.34 USDT: 53.34 / (3.1959 x 1.002) is 16.65 ZANO.
        assert_eq!(
            plan(d("-40"), &settings(), true, &venue("0", "53.34"))
                .unwrap()
                .unwrap()
                .quantity,
            d("16.65")
        );

        // Nothing to sell with: the reason says so.
        let reason = plan(d("30"), &settings(), true, &venue("0", "53.34")).unwrap_err();
        assert_eq!(
            reason,
            "30 ZANO need hedging and the exchange account has only 0 ZANO"
        );
        // An amount under the market's smallest order, which is 1 USDT, is no trouble: it waits for more, as it
        // does with a threshold of zero after every hedge that rounding left a little short.
        let mut tiny = settings();
        tiny.threshold_zano = 0.0;
        for funds in [venue("1000", "10000"), venue("0", "0")] {
            assert_eq!(plan(d("0.2"), &tiny, true, &funds), Ok(None));
        }
        // A book that makes no sense is no basis for a price.
        let mut crossed = venue("1000", "10000");
        crossed.best_ask = d("3.1");
        assert!(
            plan(d("30"), &settings(), true, &crossed)
                .unwrap_err()
                .contains("crossed")
        );
    }
}
