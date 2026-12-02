//! Report screen: whether the trading makes money. It adds up what the swaps and the hedge trades changed in
//! the holdings, values that at today's prices, and says where the result came from.

use egui::{pos2, vec2, Align2, Color32, Rangef, Rect, ScrollArea, Sense, Ui, UiBuilder, Vec2};

use crate::chrome::{stats_strip, Stat};
use crate::fmt;
use crate::layout::{table_columns, Col, Cut as _};
use crate::model::{AppData, ReportDay};
use crate::theme::{self, *};
use crate::widgets::{caps, hline, panel, panel_title, segmented, text, wrapped};

const ROW_H: f32 = 34.0;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Period {
    Today,
    Week,
    Month,
    #[default]
    All,
}

impl Period {
    const ALL: [Self; 4] = [Self::Today, Self::Week, Self::Month, Self::All];
    const LABELS: [&'static str; 4] = ["Today", "7 days", "30 days", "All time"];

    /// How many days it reaches back, today included. None for no limit.
    fn days(self) -> Option<i64> {
        match self {
            Self::Today => Some(1),
            Self::Week => Some(7),
            Self::Month => Some(30),
            Self::All => None,
        }
    }
}

#[derive(Default)]
pub struct State {
    period: Period,
}

/// The days of `report` that fall in `period`, counted back from the newest moment the data knows of.
fn in_period(data: &AppData, period: Period) -> Vec<&ReportDay> {
    // The start of today in local time, from the clock the engine's times are in.
    let now = data.session_start + data.uptime_secs as i64;
    let offset = i64::from(data.utc_offset_secs);
    let today = (now + offset).div_euclid(86_400) * 86_400 - offset;
    let first = period.days().map(|days| today - (days - 1) * 86_400);
    data.report
        .iter()
        .filter(|day| first.is_none_or(|first| day.day >= first))
        .collect()
}

pub fn show(ui: &mut Ui, rect: Rect, data: &AppData, state: &mut State) {
    let days = in_period(data, state.period);
    let total = ReportDay::total(days.iter().copied());
    // Without a reference price nothing can be valued.
    let prices = (data.market.reference_price > 0.0)
        .then_some((data.market.reference_price, data.settings.fusd_value_usd));

    let mut area = rect;
    stats_strip(ui, area.cut_top(STATS_H), &stats(data, &total, prices));

    let mut area = area.shrink(GAP);
    let result_rect = area.cut_right(if rect.width() < 1320.0 { 312.0 } else { 340.0 });
    area.cut_right(GAP);
    by_day(ui, area, data, &days, state);
    result(ui, result_rect, &total, prices);
}

fn stats(data: &AppData, total: &ReportDay, prices: Option<(f64, f64)>) -> Vec<Stat> {
    let usd = |value: Option<f64>| value.map_or("–".to_owned(), |value| fmt::signed(value, 2));
    let net = prices.map(|(zano, fusd)| total.net_usd(zano, fusd));
    let moves = prices.map(|(zano, fusd)| total.price_moves_usd(zano, fusd));
    let holdings: f64 = data
        .market
        .wallet
        .iter()
        .chain(&data.market.exchange)
        .map(|b| b.total * b.usd_price)
        .sum();
    vec![
        Stat::new(
            "Net result",
            usd(net),
            "USD",
            match net {
                Some(net) if net < -0.005 => "Trading has lost money".to_owned(),
                Some(_) => "Valued at today's prices".to_owned(),
                None => "Needs a reference price".to_owned(),
            },
        )
        .sub_color(if net.is_some_and(|net| net < -0.005) {
            WARN
        } else {
            MUTED
        }),
        Stat::new(
            "Spread earned",
            fmt::signed(total.spread_usd, 2),
            "USD",
            "Fill prices against fair value".to_owned(),
        ),
        Stat::new(
            "Exchange fees",
            fmt::cost(total.fees_usd, 2),
            "USD",
            "On hedge trades".to_owned(),
        ),
        Stat::new(
            "Price moves",
            usd(moves),
            "USD",
            "On ZANO held after a fill".to_owned(),
        ),
        Stat::new(
            "Volume",
            fmt::num(total.volume_fusd, 2),
            "fUSD",
            format!(
                "{} fill{}",
                total.fills,
                if total.fills == 1 { "" } else { "s" }
            ),
        )
        .mono(),
        Stat::new(
            "Holdings now",
            fmt::num(holdings, 2),
            "USD",
            "Wallet and exchange together".to_owned(),
        ),
    ]
}

fn by_day(ui: &mut Ui, rect: Rect, data: &AppData, days: &[&ReportDay], state: &mut State) {
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(52.0);
    let cols_head = inner.cut_top(32.0);
    let foot = inner.cut_bottom(36.0);
    let body = inner;
    let cy = head.center().y;
    panel_title(&p, head, "Trading by day");

    let picker = Rect::from_min_size(
        pos2(head.right() - 12.0 - 320.0, cy - 17.0),
        vec2(320.0, 34.0),
    );
    let selected = Period::ALL
        .iter()
        .position(|p| *p == state.period)
        .unwrap_or(0);
    if let Some(i) = segmented(ui, picker, "period", &Period::LABELS, selected) {
        state.period = Period::ALL[i];
    }

    let c = table_columns(
        Rangef::new(body.left() + 12.0, body.right() - 12.0),
        12.0,
        &[
            Col::Px(84.0),
            Col::Px(44.0),
            Col::Flex(1.0),
            Col::Flex(1.0),
            Col::Flex(1.0),
            Col::Flex(1.0),
            Col::Flex(1.0),
            Col::Flex(0.8),
        ],
    );
    let hy = cols_head.center().y;
    hline(&p, cols_head.x_range(), cols_head.bottom(), LINE);
    caps(&p, pos2(c[0].min, hy), Align2::LEFT_CENTER, "Day");
    caps(&p, pos2(c[1].max, hy), Align2::RIGHT_CENTER, "Fills");
    for (col, label) in [
        (2, "Volume · fUSD"),
        (3, "fUSD"),
        (4, "ZANO"),
        (5, "USDT"),
        (6, "Spread · USD"),
        (7, "Fees · USD"),
    ] {
        caps(&p, pos2(c[col].max, hy), Align2::RIGHT_CENTER, label);
    }

    hline(&p, foot.x_range(), foot.top() + 1.0, LINE);
    text(
        &p,
        pos2(foot.left() + 12.0, foot.center().y),
        Align2::LEFT_CENTER,
        "fUSD, ZANO and USDT are what the day's swaps and hedge trades added to or took from your holdings",
        theme::ui(12.0),
        MUTED,
    );

    if days.is_empty() {
        text(
            &p,
            body.center(),
            Align2::CENTER_CENTER,
            "No fills in this period.",
            theme::ui(13.0),
            MUTED,
        );
        return;
    }
    ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ScrollArea::vertical()
            .id_salt("report-days")
            .auto_shrink(false)
            .show(ui, |ui| {
                for day in days {
                    let (row, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
                    let p = ui.painter().clone();
                    let cy = row.center().y;
                    hline(&p, row.x_range(), row.bottom(), LINE_SOFT);
                    let mono = theme::mono(12.0);
                    text(
                        &p,
                        pos2(c[0].min, cy),
                        Align2::LEFT_CENTER,
                        // Noon, so that a day a clock change made shorter or longer still gets its own date.
                        fmt::day_month(day.day + 43_200, data.utc_offset_secs),
                        mono.clone(),
                        TEXT,
                    );
                    let figure = |col: usize, value: String, color: Color32| {
                        text(
                            &p,
                            pos2(c[col].max, cy),
                            Align2::RIGHT_CENTER,
                            value,
                            mono.clone(),
                            color,
                        );
                    };
                    figure(1, day.fills.to_string(), MUTED);
                    figure(2, fmt::num(day.volume_fusd, 2), TEXT);
                    figure(3, fmt::signed(day.fusd, 2), TEXT_2);
                    figure(4, fmt::signed(day.zano, 4), TEXT_2);
                    figure(5, fmt::signed(day.usdt, 2), TEXT_2);
                    figure(
                        6,
                        fmt::signed(day.spread_usd, 2),
                        if day.spread_usd < -0.005 { WARN } else { TEXT },
                    );
                    figure(7, fmt::cost(day.fees_usd, 2), TEXT);
                }
            });
    });
}

fn result(ui: &Ui, rect: Rect, total: &ReportDay, prices: Option<(f64, f64)>) {
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(52.0);
    panel_title(&p, head, "How it adds up");
    let (l, r) = (inner.left() + 14.0, inner.right() - 14.0);
    let mut y = inner.top() + 14.0;
    let row = |y: f32, label: &str, middle: String, value: String| {
        text(
            &p,
            pos2(l, y),
            Align2::LEFT_CENTER,
            label,
            theme::ui(12.0),
            MUTED,
        );
        text(
            &p,
            pos2(r - 96.0, y),
            Align2::RIGHT_CENTER,
            middle,
            theme::mono(12.0),
            TEXT_2,
        );
        text(
            &p,
            pos2(r, y),
            Align2::RIGHT_CENTER,
            value,
            theme::mono(12.0),
            TEXT,
        );
    };
    let usd = |value: Option<f64>| value.map_or("–".to_owned(), |value| fmt::signed(value, 2));

    // 1. The holdings, before and after.
    caps(
        &p,
        pos2(l, y + 6.0),
        Align2::LEFT_CENTER,
        "1 · What trading changed · worth in USD",
    );
    y += 30.0;
    let (zano_usd, fusd_usd) = prices.unzip();
    for (label, amount, decimals, price) in [
        ("fUSD", total.fusd, 2, fusd_usd),
        ("ZANO", total.zano, 4, zano_usd),
        ("USDT", total.usdt, 2, Some(1.0)),
    ] {
        row(
            y,
            label,
            fmt::signed(amount, decimals),
            usd(price.map(|price| amount * price)),
        );
        y += 22.0;
    }
    y += 2.0;
    y += wrapped(
        &p,
        pos2(l, y),
        r - l,
        &match prices {
            Some((zano, fusd)) => format!(
                "At today's prices: {zano:.4} USD for a ZANO, {fusd:.2} USD for an fUSD. Deposits and \
                 withdrawals are left out."
            ),
            None => "There is no reference price yet to value these with.".to_owned(),
        },
        theme::ui(11.0),
        MUTED,
    );
    y += 14.0;
    hline(&p, inner.x_range(), y, LINE);
    y += 14.0;

    // 2. Where the result came from.
    caps(
        &p,
        pos2(l, y + 6.0),
        Align2::LEFT_CENTER,
        "2 · Result in USD",
    );
    y += 30.0;
    let net = prices.map(|(zano, fusd)| total.net_usd(zano, fusd));
    let moves = prices.map(|(zano, fusd)| total.price_moves_usd(zano, fusd));
    row(
        y,
        "Spread earned",
        String::new(),
        fmt::signed(total.spread_usd, 2),
    );
    y += 22.0;
    row(
        y,
        "Exchange fees",
        String::new(),
        fmt::cost(total.fees_usd, 2),
    );
    y += 22.0;
    row(y, "Price moves", String::new(), usd(moves));
    y += 16.0;
    hline(&p, Rangef::new(l, r), y, LINE);
    y += 16.0;
    text(
        &p,
        pos2(l, y),
        Align2::LEFT_CENTER,
        "Net result",
        theme::ui_semibold(13.0),
        TEXT,
    );
    text(
        &p,
        pos2(r, y),
        Align2::RIGHT_CENTER,
        usd(net),
        theme::mono_semibold(13.0),
        if net.is_some_and(|net| net < -0.005) {
            WARN
        } else {
            TEXT
        },
    );
    y += 24.0;
    wrapped(
        &p,
        pos2(l, y),
        r - l,
        "Spread earned is each fill valued at the fair price it had when it happened. Price moves is what \
         ZANO did after that: until the hedge traded, or until now for ZANO that was not hedged. Hedging keeps \
         that line small; without it the result follows ZANO's price.",
        theme::ui(11.0),
        MUTED,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock;

    #[test]
    fn the_result_is_what_the_holdings_changed_by_and_its_parts_add_up_to_it() {
        // One swap: 10 fUSD sold for 3.2 ZANO while a ZANO was worth 3.15 USD and an fUSD 1 USD, so the spread
        // earned 3.2 × 3.15 − 10 = 0.08. No hedge.
        let day = ReportDay {
            fills: 1,
            volume_fusd: 10.0,
            fusd: -10.0,
            zano: 3.2,
            spread_usd: 0.08,
            ..ReportDay::default()
        };
        // With ZANO still at 3.15 the result is the spread alone.
        assert!((day.net_usd(3.15, 1.0) - 0.08).abs() < 1e-9);
        assert!(day.price_moves_usd(3.15, 1.0).abs() < 1e-9);
        // ZANO falls to 3.00: the 3.2 ZANO lost 0.48, more than the spread earned.
        assert!((day.net_usd(3.0, 1.0) + 0.4).abs() < 1e-9);
        assert!((day.price_moves_usd(3.0, 1.0) + 0.48).abs() < 1e-9);

        // Hedged instead: the 3.2 ZANO sold at 3.14 for 10.048 USDT less a fee of 0.02. The hedge was 0.01 a
        // ZANO under the reference, 0.032 in all, and that is what price moves comes to at any price.
        let hedged = ReportDay {
            zano: 0.0,
            usdt: 10.028,
            fees_usd: 0.02,
            ..day
        };
        for price in [3.15, 3.0, 9.0] {
            assert!((hedged.net_usd(price, 1.0) - 0.028).abs() < 1e-9);
            assert!((hedged.price_moves_usd(price, 1.0) + 0.032).abs() < 1e-9);
        }
        let both = ReportDay::total([&day, &hedged]);
        assert_eq!((both.fills, both.volume_fusd, both.fusd), (2, 20.0, -20.0));
    }

    #[test]
    fn periods_count_back_from_today() {
        // The mock's days are today, yesterday, two and five days ago.
        let data = mock::app_data();
        let count = |period| in_period(&data, period).len();
        assert_eq!(
            [Period::Today, Period::Week, Period::Month, Period::All].map(count),
            [1, 4, 4, 4]
        );
        let mut data = data;
        data.report[3].day -= 10 * 86_400; // fifteen days ago now
        let count = |period| in_period(&data, period).len();
        assert_eq!([Period::Week, Period::Month].map(count), [3, 4]);
    }
}
