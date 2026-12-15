//! What trading changed in the holdings, day by day, for the Report screen.

use crate::dex::Side;
use crate::{db, hedge};
use mm_ui::ReportDay;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use std::collections::BTreeMap;

#[derive(Default)]
struct Day {
    fills: u32,
    volume: Decimal,
    fusd: Decimal,
    zano: Decimal,
    usdt: Decimal,
    spread: Decimal,
    fees: Decimal,
}

/// Every day that had a swap or a hedge trade, newest first. A day runs from midnight to midnight at
/// `utc_offset` seconds east of UTC.
// shortcut: one offset for all of history, so around a clock change a trade near midnight can land on the
// neighbouring day. Use the zone's rules per day if that hour ever matters.
pub fn days(
    fills: &[db::Fill],
    executions: &[hedge::Execution],
    utc_offset: i64,
) -> Vec<ReportDay> {
    let float = |number: Decimal| number.to_f64().unwrap_or(0.0); // for display only
    let report = tally(fills, executions, utc_offset)
        .into_iter()
        .rev()
        .map(|(start, day)| ReportDay {
            day: start,
            fills: day.fills,
            volume_fusd: float(day.volume),
            fusd: float(day.fusd),
            zano: float(day.zano),
            usdt: float(day.usdt),
            spread_usd: float(day.spread),
            fees_usd: float(day.fees),
        });
    report.collect()
}

/// What the UTC day around `now` has done to the holdings, in USD at today's prices: `zano_usd` per ZANO and
/// `fusd_usd` per fUSD, USDT counted at par. Below zero is a loss. The figure the daily loss limit is held to.
pub fn today_usd(
    fills: &[db::Fill],
    executions: &[hedge::Execution],
    now: i64,
    zano_usd: Decimal,
    fusd_usd: Decimal,
) -> Decimal {
    let today = now.div_euclid(86_400) * 86_400;
    tally(fills, executions, 0)
        .get(&today)
        .map_or(Decimal::ZERO, |day| {
            day.fusd * fusd_usd + day.zano * zano_usd + day.usdt
        })
}

/// The day-by-day sums behind the report, by the start of each day.
fn tally(
    fills: &[db::Fill],
    executions: &[hedge::Execution],
    utc_offset: i64,
) -> BTreeMap<i64, Day> {
    let start = |time: i64| (time + utc_offset).div_euclid(86_400) * 86_400 - utc_offset;
    let mut days: BTreeMap<i64, Day> = BTreeMap::new();
    for fill in fills {
        let day = days.entry(start(fill.time)).or_default();
        day.fills += 1;
        day.volume += fill.fusd;
        day.spread += fill.spread_usd();
        // Selling fUSD brings ZANO in, buying it sends ZANO out.
        match fill.side {
            Side::Sell => (day.fusd, day.zano) = (day.fusd - fill.fusd, day.zano + fill.zano),
            Side::Buy => (day.fusd, day.zano) = (day.fusd + fill.fusd, day.zano - fill.zano),
        }
    }
    for execution in executions
        .iter()
        .filter(|execution| !execution.zano.is_zero())
    {
        let day = days.entry(start(execution.time)).or_default();
        day.zano += execution.zano;
        // ZANO bought is paid for in USDT, ZANO sold is paid in it; the fee comes off either way.
        let paid = execution.zano.is_sign_positive();
        day.usdt += if paid {
            -execution.quote
        } else {
            execution.quote
        } - execution.fee;
        day.fees += execution.fee;
    }
    days
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_and_hedge_trades_are_added_up_by_local_day() {
        let d = |number: &str| number.parse::<Decimal>().unwrap();
        // 2026-12-01 00:00 UTC. At UTC+1 that day began an hour earlier.
        let midnight_utc = 1_796_083_200;
        let fill = |time, side, fusd: &str, zano: &str, fair: &str| db::Fill {
            transaction_id: 1,
            time,
            side,
            level: 1,
            price: d(zano) / d(fusd),
            fusd: d(fusd),
            zano: d(zano),
            fair: d(fair),
            zano_usd: d("3.15"),
            swap_tx: String::new(),
            height: None,
        };
        let fills = [
            // 1 Dec, 12:00 UTC: 10 fUSD sold for 3.2 ZANO when 10 fUSD were worth 3.17 ZANO. The 0.03 ZANO
            // beyond that were worth 0.0945 USD at 3.15.
            fill(midnight_utc + 43_200, Side::Sell, "10", "3.2", "0.317"),
            // The same day: 20 fUSD bought for 6.3 ZANO when they were worth 6.34. 0.04 ZANO, 0.126 USD.
            fill(midnight_utc + 50_000, Side::Buy, "20", "6.3", "0.317"),
            // 30 Nov 23:30 UTC, which at UTC+1 is already 1 Dec.
            fill(midnight_utc - 1_800, Side::Sell, "5", "1.6", "0.317"),
        ];
        let executions = [
            // 1 Dec: 3 ZANO bought back for 9.45 USDT, fee 0.02.
            hedge::Execution {
                time: midnight_utc + 50_100,
                zano: d("3"),
                quote: d("9.45"),
                fee: d("0.02"),
            },
            // 2 Dec: 1 ZANO sold for 3.2 USDT, fee 0.01. And an order that traded nothing.
            hedge::Execution {
                time: midnight_utc + 90_000,
                zano: d("-1"),
                quote: d("3.2"),
                fee: d("0.01"),
            },
            hedge::Execution {
                time: midnight_utc + 90_500,
                zano: d("0"),
                quote: d("0"),
                fee: d("0"),
            },
        ];

        // In UTC the late fill belongs to 30 Nov: three days, newest first.
        let utc = days(&fills, &executions, 0);
        let starts: Vec<i64> = utc.iter().map(|day| day.day).collect();
        assert_eq!(
            starts,
            [midnight_utc + 86_400, midnight_utc, midnight_utc - 86_400]
        );
        assert_eq!((utc[2].fills, utc[2].fusd, utc[2].zano), (1, -5.0, 1.6));
        // 2 Dec has a hedge trade and no fill.
        let expected = ReportDay {
            day: midnight_utc + 86_400,
            zano: -1.0,
            usdt: 3.19,
            fees_usd: 0.01,
            ..ReportDay::default()
        };
        assert_eq!(utc[0], expected);

        // At UTC+1 it belongs to 1 Dec, with the two others. fUSD: −10 + 20 − 5. ZANO: 3.2 − 6.3 + 1.6 from
        // the swaps and 3 bought. USDT: 9.45 and the fee paid. Spread: 0.0945 + 0.126 + (1.6 − 1.585) × 3.15.
        let local = days(&fills, &executions, 3_600);
        assert_eq!(local.len(), 2);
        let day = local[1];
        assert_eq!(
            (day.day, day.fills, day.volume_fusd),
            (midnight_utc - 3_600, 3, 35.0)
        );
        assert_eq!(
            (day.fusd, day.zano, day.usdt, day.fees_usd),
            (5.0, 1.5, -9.47, 0.02)
        );
        assert!((day.spread_usd - 0.26775).abs() < 1e-12);

        // What the daily loss limit sees for 1 Dec, UTC: 10 fUSD, −0.1 ZANO (3.2 − 6.3 + 3) and −9.47 USDT.
        let on_1_dec = midnight_utc + 60_000;
        assert_eq!(
            today_usd(&fills, &executions, on_1_dec, d("3.15"), d("1")),
            d("0.215")
        );
        // The same trades are a loss once fUSD is worth less than the USDT paid for it.
        assert_eq!(
            today_usd(&fills, &executions, on_1_dec, d("3.15"), d("0.9")),
            d("-0.785")
        );
        // A day without trades has done nothing.
        assert_eq!(
            today_usd(&fills, &executions, midnight_utc + 2 * 86_400, d("3.15"), d("1")),
            Decimal::ZERO
        );
    }
}
