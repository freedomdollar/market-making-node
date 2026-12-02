use crate::dex::{self, Side};
use crate::wallet::ZANO_DECIMALS;
use mm_ui::Settings;
use rust_decimal::{Decimal, RoundingStrategy};

/// An order whose open amount is within this many percent of the wanted amount is left on the book. Without the
/// slack, a wallet-limited quote would be replaced every time its affordable size moved by a hair.
const AMOUNT_TOLERANCE_PCT: Decimal = Decimal::ONE;

/// An order we want on the DEX.
#[derive(Debug, Clone, PartialEq)]
pub struct Quote {
    pub side: Side,
    /// 1 is the level closest to fair value.
    pub level: usize,
    /// ZANO per fUSD.
    pub price: Decimal,
    /// fUSD.
    pub amount: Decimal,
}

/// A number from the settings as an exact decimal: 0.3 stays 0.3 instead of its binary neighbour.
pub fn decimal(number: f64) -> Option<Decimal> {
    number.to_string().parse().ok()
}

/// The settings' lean towards a 50/50 inventory: by how many percent to move both sides of the quotes. The two
/// values are what we hold in ZANO and in fUSD, in the same currency. Holding only ZANO gives the full
/// "largest lean" upwards (we bid more for fUSD and ask more for it), holding only fUSD the same downwards, an
/// even split or the switch being off gives zero.
pub fn lean(zano_value: Decimal, stable_value: Decimal, settings: &Settings) -> Decimal {
    let lean = || {
        let total = zano_value.checked_add(stable_value)?;
        if !settings.skew_enabled || total <= Decimal::ZERO {
            return None;
        }
        let imbalance = zano_value.checked_sub(stable_value)?.checked_div(total)?; // +1 all ZANO, -1 no ZANO
        decimal(settings.max_skew_pct)?
            .checked_mul(imbalance.clamp(Decimal::NEGATIVE_ONE, Decimal::ONE))
    };
    lean().unwrap_or_default()
}

/// The orders the settings ask for around `fair` (ZANO per fUSD): per level one bid below and one ask above.
///
/// `lean_pct` moves the centre the levels are measured from, see `lean`; whatever it is, no bid is ever above
/// fair value and no ask below it. Levels closest to fair value are funded first. Bids stop at what the wallet's
/// ZANO (`zano`) and the bid limit allow, asks at the wallet's fUSD (`fusd`) and the ask limit. Levels left with
/// nothing are omitted.
///
/// Returns None when the numbers cannot be used. `fair` comes from an exchange, so the arithmetic is checked: a
/// wild number must give no quote, not a panic.
pub fn quotes(
    fair: Decimal,
    lean_pct: Decimal,
    settings: &Settings,
    zano: Decimal,
    fusd: Decimal,
    fusd_decimals: u32,
) -> Option<Vec<Quote>> {
    if fair <= Decimal::ZERO {
        return None;
    }
    let whole_units =
        |amount: Decimal| amount.round_dp_with_strategy(fusd_decimals, RoundingStrategy::ToZero);
    let hundred = Decimal::ONE_HUNDRED;
    let centre = fair
        .checked_mul(hundred.checked_add(lean_pct)?)?
        .checked_div(hundred)?;
    let mut zano_left = zano.min(decimal(settings.risk.max_zano_in_bids)?);
    let mut fusd_left = fusd.min(decimal(settings.risk.max_fusd_in_asks)?);
    let mut quotes = Vec::new();
    for (index, level) in settings.levels.iter().enumerate() {
        let (offset, size) = (decimal(level.offset_pct)?, decimal(level.size)?);
        if offset < Decimal::ZERO || offset >= hundred {
            return None; // the bid would be above fair value, or at or below zero
        }
        // Each price is rounded in our favour, to ZANO's decimals: a finer price cannot be paid.
        let bid = centre
            .checked_mul(hundred - offset)?
            .checked_div(hundred)?
            .min(fair)
            .round_dp_with_strategy(ZANO_DECIMALS, RoundingStrategy::ToZero);
        let ask = centre
            .checked_mul(hundred + offset)?
            .checked_div(hundred)?
            .max(fair)
            .round_dp_with_strategy(ZANO_DECIMALS, RoundingStrategy::AwayFromZero);

        if settings.quote_bids && bid > Decimal::ZERO {
            let amount = whole_units(size.min(zano_left.checked_div(bid)?));
            zano_left -= amount.checked_mul(bid)?;
            if !amount.is_zero() {
                quotes.push(Quote {
                    side: Side::Buy,
                    level: index + 1,
                    price: bid,
                    amount,
                });
            }
        }
        if settings.quote_asks {
            let amount = whole_units(size.min(fusd_left));
            fusd_left -= amount;
            if !amount.is_zero() {
                quotes.push(Quote {
                    side: Side::Sell,
                    level: index + 1,
                    price: ask,
                    amount,
                });
            }
        }
    }
    Some(quotes)
}

/// True when our orders on the book are no longer the quotes we want and should be replaced: a different number
/// of them, a price more than `move_pct` percent off, or an open amount that differs by more than the tolerance,
/// which is also what a fill leaves behind.
pub fn stale(live: &[dex::Order], wanted: &[Quote], move_pct: Decimal) -> bool {
    if live.len() != wanted.len() {
        return true;
    }
    // Paired by side and price order. Numbers from the server are compared with checked arithmetic.
    let mut live: Vec<_> = live
        .iter()
        .map(|order| (order.side == Side::Sell, order.price, order.left))
        .collect();
    let mut wanted: Vec<_> = wanted
        .iter()
        .map(|quote| (quote.side == Side::Sell, quote.price, quote.amount))
        .collect();
    live.sort();
    wanted.sort();
    let differs = |have: Decimal, want: Decimal, tolerance_pct: Decimal| {
        let difference = have
            .checked_sub(want)
            .and_then(|d| d.abs().checked_mul(Decimal::ONE_HUNDRED));
        match (difference, want.checked_mul(tolerance_pct)) {
            (Some(difference), Some(allowed)) => difference > allowed,
            _ => true,
        }
    };
    live.iter().zip(&wanted).any(
        |(&(live_is_ask, live_price, left), &(is_ask, price, amount))| {
            live_is_ask != is_ask
                || differs(live_price, price, move_pct)
                || differs(left, amount, AMOUNT_TOLERANCE_PCT)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(number: &str) -> Decimal {
        number.parse().unwrap()
    }

    fn settings() -> Settings {
        // Levels at 0.3 %, 0.6 % and 1 % for 500, 1000 and 2000 fUSD; at most 1000 ZANO in bids, 5000 fUSD in
        // asks; lean on, at most 0.2 %.
        crate::config::tests::sample().settings
    }

    fn line(quote: &Quote) -> (Side, usize, Decimal, Decimal) {
        (quote.side, quote.level, quote.price, quote.amount)
    }

    #[test]
    fn levels_sit_around_fair_value() {
        // Expected prices computed by hand: 0.18 x 0.997, 0.18 x 1.003 and so on.
        let quotes = quotes(d("0.18"), d("0"), &settings(), d("100000"), d("100000"), 4).unwrap();
        assert_eq!(
            quotes.iter().map(line).collect::<Vec<_>>(),
            [
                (Side::Buy, 1, d("0.17946"), d("500")),
                (Side::Sell, 1, d("0.18054"), d("500")),
                (Side::Buy, 2, d("0.17892"), d("1000")),
                (Side::Sell, 2, d("0.18108"), d("1000")),
                (Side::Buy, 3, d("0.1782"), d("2000")),
                (Side::Sell, 3, d("0.1818"), d("2000")),
            ]
        );
    }

    #[test]
    fn never_offers_more_than_the_wallet_or_the_limits_allow() {
        // 150 ZANO buy 500 fUSD at level 1 (89.73 ZANO); what is left buys 336.8544 fUSD at level 2; level 3 gets none.
        // 1200.55555 fUSD fill level 1 and leave 700.5555 for level 2, cut to fUSD's 4 decimals.
        let quotes = quotes(d("0.18"), d("0"), &settings(), d("150"), d("1200.55555"), 4).unwrap();
        let amounts = |side| {
            quotes
                .iter()
                .filter(|q| q.side == side)
                .map(|q| (q.level, q.amount))
                .collect::<Vec<_>>()
        };
        assert_eq!(amounts(Side::Buy), [(1, d("500")), (2, d("336.8544"))]);
        assert_eq!(amounts(Side::Sell), [(1, d("500")), (2, d("700.5555"))]);
        let zano_committed: Decimal = quotes
            .iter()
            .filter(|q| q.side == Side::Buy)
            .map(|q| q.amount * q.price)
            .sum();
        assert!(zano_committed <= d("150"));

        // The risk limits cap a rich wallet the same way: 1000 ZANO in bids, 5000 fUSD in asks.
        let quotes =
            super::quotes(d("0.5"), d("0"), &settings(), d("1000000"), d("1000000"), 4).unwrap();
        let zano_in_bids: Decimal = quotes
            .iter()
            .filter(|q| q.side == Side::Buy)
            .map(|q| q.amount * q.price)
            .sum();
        let fusd_in_asks: Decimal = quotes
            .iter()
            .filter(|q| q.side == Side::Sell)
            .map(|q| q.amount)
            .sum();
        assert!(zano_in_bids <= d("1000") && zano_in_bids > d("999"));
        assert_eq!(fusd_in_asks, d("3500")); // all three levels, under the limit

        let mut one_sided = settings();
        one_sided.quote_bids = false;
        let quotes = super::quotes(d("0.18"), d("0"), &one_sided, d("150"), d("1200"), 4).unwrap();
        assert!(quotes.iter().all(|q| q.side == Side::Sell));
    }

    #[test]
    fn the_lean_follows_the_inventory() {
        let settings = settings();
        assert_eq!(lean(d("1000"), d("0"), &settings), d("0.2")); // all ZANO: quote higher, to buy fUSD
        assert_eq!(lean(d("0"), d("1000"), &settings), d("-0.2")); // all fUSD: quote lower, to sell it
        assert_eq!(lean(d("500"), d("500"), &settings), d("0"));
        assert_eq!(lean(d("750"), d("250"), &settings), d("0.1")); // half-way out, half the lean
        assert_eq!(lean(d("0"), d("0"), &settings), d("0"));
        let mut off = settings.clone();
        off.skew_enabled = false;
        assert_eq!(lean(d("1000"), d("0"), &off), d("0"));

        // A lean of +0.2 % moves every price up by that much: 0.18 x 1.002 x 0.997 and x 1.003.
        let leaned = quotes(d("0.18"), d("0.2"), &settings, d("100000"), d("100000"), 4).unwrap();
        assert_eq!(
            (leaned[0].price, leaned[1].price),
            (d("0.17981892"), d("0.18090108"))
        );
    }

    #[test]
    fn no_quote_ever_crosses_fair_value() {
        // Whatever the lean, including ones far beyond the first level's 0.3 % offset.
        for fair in ["0.18", "0.000123456789", "31234.987654321"] {
            for lean in ["-5", "-0.2", "0", "0.2", "5"] {
                let fair = d(fair);
                let quotes =
                    quotes(fair, d(lean), &settings(), d("1000000"), d("1000000"), 4).unwrap();
                // Both sides are quoted (at the highest fair value the bid limit leaves room for one bid only).
                assert!(
                    quotes.iter().any(|q| q.side == Side::Buy)
                        && quotes.iter().any(|q| q.side == Side::Sell)
                );
                for quote in quotes {
                    match quote.side {
                        Side::Buy => {
                            assert!(quote.price <= fair, "bid above fair {fair} at lean {lean}")
                        }
                        Side::Sell => {
                            assert!(quote.price >= fair, "ask below fair {fair} at lean {lean}")
                        }
                    }
                }
            }
        }
        // Without a lean every quote keeps its full distance.
        let fair = d("0.18");
        for quote in quotes(fair, d("0"), &settings(), d("1000000"), d("1000000"), 4).unwrap() {
            let offset = d(["0.3", "0.6", "1"][quote.level - 1]) / d("100");
            match quote.side {
                Side::Buy => assert!(quote.price <= fair * (Decimal::ONE - offset)),
                Side::Sell => assert!(quote.price >= fair * (Decimal::ONE + offset)),
            }
        }
    }

    #[test]
    fn unusable_numbers_give_no_quote() {
        let quotes = |fair| quotes(fair, d("0"), &settings(), d("100"), d("100"), 4);
        assert_eq!(quotes(d("0")), None);
        assert_eq!(quotes(d("-1")), None);
        assert_eq!(quotes(Decimal::MAX), None); // overflows instead of panicking

        let mut loss_making = settings();
        loss_making.levels[0].offset_pct = -0.3;
        assert_eq!(
            super::quotes(d("0.18"), d("0"), &loss_making, d("100"), d("100"), 4),
            None
        );
    }

    #[test]
    fn orders_are_replaced_only_when_they_drifted() {
        let wanted = quotes(d("0.18"), d("0"), &settings(), d("100000"), d("100000"), 4).unwrap();
        let on_book = |quotes: &[Quote]| -> Vec<dex::Order> {
            let order = |(id, quote): (usize, &Quote)| dex::Order {
                id: id as u64,
                side: quote.side,
                price: quote.price,
                amount: quote.amount,
                left: quote.amount,
                timestamp: "0".to_owned(),
            };
            quotes.iter().enumerate().map(order).collect()
        };
        let move_pct = d("0.15");
        let mut live = on_book(&wanted);
        live.reverse(); // the order they are listed in does not matter
        assert!(!stale(&live, &wanted, move_pct));

        // Fair value up 0.1 %: within the threshold. Up 0.2 %: beyond it.
        let nudged = quotes(
            d("0.18018"),
            d("0"),
            &settings(),
            d("100000"),
            d("100000"),
            4,
        )
        .unwrap();
        assert!(!stale(&live, &nudged, move_pct));
        let moved = quotes(
            d("0.18036"),
            d("0"),
            &settings(),
            d("100000"),
            d("100000"),
            4,
        )
        .unwrap();
        assert!(stale(&live, &moved, move_pct));

        // A fill of 180 of the 500 fUSD at one level, or an order gone, calls for replacement; 4 of 500 does not.
        let mut filled = on_book(&wanted);
        filled[0].left = d("320");
        assert!(stale(&filled, &wanted, move_pct));
        filled[0].left = d("496");
        assert!(!stale(&filled, &wanted, move_pct));
        assert!(stale(&live[1..], &wanted, move_pct));
        assert!(stale(&[], &wanted, move_pct));
        assert!(!stale(&[], &[], move_pct));

        // A bid where an ask is wanted is never a match, whatever the numbers.
        let mut wrong_side = on_book(&wanted);
        wrong_side[0].side = Side::Sell;
        assert!(stale(&wrong_side, &wanted, move_pct));
    }
}
