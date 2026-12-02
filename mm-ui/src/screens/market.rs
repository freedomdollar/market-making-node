//! Market screen: candle chart with your quotes, order book, open orders,
//! balances, inventory and the live hedge order.

use egui::{
    pos2, vec2, Align2, Color32, CursorIcon, Rangef, Rect, Role, ScrollArea, Sense, Shape, Stroke,
    StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo,
};

use crate::chrome::{stats_strip, Stat};
use crate::fmt;
use crate::layout::{table_columns, Col, Cut as _};
use crate::model::{AppData, Balance, BookLevel, HedgeStatus, Market, Settings, Side, Timeframe};
use crate::theme::{self, *};
use crate::widgets::{
    bar, button, caps, chip, hline, panel, panel_title, pills, text, text_width, vline, wrapped,
    x_button, Btn,
};
use crate::{Screen, UiAction};

const BOOK_ROW_H: f32 = 22.0;
const ORDER_ROW_H: f32 = 32.0;
const AXIS_W: f32 = 64.0;
const INVENTORY_SPLIT_H: f32 = 64.0;

pub fn show(
    ui: &mut Ui,
    rect: Rect,
    data: &AppData,
    palette: Palette,
    screen: &mut Screen,
    actions: &mut Vec<UiAction>,
) {
    let m = &data.market;
    let mut area = rect;
    stats_strip(ui, area.cut_top(STATS_H), &stats(data));

    // Side columns give way first when the window is narrow.
    let narrow = rect.width() < 1320.0;
    let mut area = area.shrink(GAP);
    let mut right = area.cut_right(if narrow { 296.0 } else { 320.0 });
    area.cut_right(GAP);
    let book = area.cut_right(if narrow { 256.0 } else { 280.0 });
    area.cut_right(GAP);
    let orders_h =
        (44.0 + 30.0 + ORDER_ROW_H * m.orders.len().max(1) as f32 + 6.0).clamp(140.0, 272.0);
    let orders = area.cut_bottom(orders_h.min(area.height() * 0.5));
    area.cut_bottom(GAP);

    chart(ui, area, data, palette, actions);
    open_orders(ui, orders, data, palette, actions);
    order_book(ui, book, m, palette);

    let balances_h = 40.0 + 26.0 * 2.0 + 50.0 * (m.wallet.len() + m.exchange.len()) as f32 + 9.0;
    balances(ui, right.cut_top(balances_h), m);
    right.cut_top(GAP);
    let inventory_h = 40.0 + INVENTORY_SPLIT_H + if m.hedge_order.is_some() { 78.0 } else { 40.0 };
    inventory(ui, right.cut_top(inventory_h), m);
    right.cut_top(GAP);
    if right.height() >= 40.0 && strategy(ui, right, &data.settings, data.market.hedgeable_fusd) {
        *screen = Screen::Settings;
    }
}

fn best(levels: &[BookLevel]) -> Option<f64> {
    levels.first().map(|l| l.price)
}

fn stats(data: &AppData) -> Vec<Stat> {
    let m = &data.market;
    let bid = best(&m.bids).unwrap_or(m.last_price);
    let ask = best(&m.asks).unwrap_or(m.last_price);
    let mid = (bid + ask) / 2.0;
    let spread = ask - bid;
    let bps = if mid > 0.0 {
        spread / mid * 10_000.0
    } else {
        0.0
    };
    let hedge = match &m.hedge_order {
        Some(h) if h.status == HedgeStatus::Working => Stat::new(
            "Unhedged delta",
            fmt::signed(m.unhedged_delta, 2),
            "ZANO",
            "Hedge order working on NonKYC".to_owned(),
        )
        .sub_color(WARN),
        _ if m.hedge_trouble.is_some() => Stat::new(
            "Unhedged delta",
            fmt::signed(m.unhedged_delta, 2),
            "ZANO",
            "Hedge order cannot be placed".to_owned(),
        )
        .sub_color(WARN),
        _ => Stat::new(
            "Unhedged delta",
            fmt::signed(m.unhedged_delta, 2),
            "ZANO",
            if data.settings.hedge.enabled {
                format!(
                    "Hedges above {} ZANO",
                    fmt::trimmed(data.settings.hedge.threshold_zano, 2)
                )
            } else {
                "Hedging off".to_owned()
            },
        ),
    };
    vec![
        Stat::new(
            "Last price",
            fmt::price(m.last_price),
            "ZANO",
            format!("1 fUSD ≈ {:.4} USD", m.last_price * m.reference_price),
        ),
        Stat::new(
            "Mid",
            fmt::price(mid),
            "ZANO",
            format!("Bid {} · Ask {}", fmt::price(bid), fmt::price(ask)),
        )
        .mono(),
        Stat::new(
            "Spread",
            format!("{bps:.1}"),
            "bps",
            format!("{} ZANO", fmt::price(spread)),
        )
        .mono(),
        Stat::new(
            "Reference · NonKYC",
            format!("{:.4}", m.reference_price),
            "USDT per ZANO",
            format!("Fair fUSD/ZANO {}", fmt::price(m.fair_price)),
        )
        .mono(),
        Stat::new(
            "24h volume",
            fmt::num(m.volume_24h, 0),
            "fUSD",
            format!("≈ {} ZANO", fmt::num(m.volume_24h * mid, 0)),
        )
        .mono(),
        hedge,
    ]
}

// --- Chart ------------------------------------------------------------------

fn nice_step(raw: f64) -> f64 {
    if raw <= 0.0 || !raw.is_finite() {
        return 1.0;
    }
    let mag = 10f64.powf(raw.log10().floor());
    let norm = raw / mag;
    let mult = if norm < 1.5 {
        1.0
    } else if norm < 3.5 {
        2.0
    } else if norm < 7.5 {
        5.0
    } else {
        10.0
    };
    mult * mag
}

fn chart(ui: &mut Ui, rect: Rect, data: &AppData, palette: Palette, actions: &mut Vec<UiAction>) {
    let m = &data.market;
    let p = ui.painter_at(rect);
    panel(&p, rect);

    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(44.0);
    let time_axis = inner.cut_bottom(22.0);
    let mut volume = inner.cut_bottom(52.0);
    let mut plot = inner;
    let axis = plot.cut_right(AXIS_W);
    let volume_axis = volume.cut_right(AXIS_W);

    // Header: market, interval picker, OHLC read-out.
    let title = panel_title(&p, head, "fUSD / ZANO");
    let labels: Vec<&str> = Timeframe::ALL.iter().map(|t| t.label()).collect();
    let selected = Timeframe::ALL
        .iter()
        .position(|t| *t == m.timeframe)
        .unwrap_or(0);
    let pills_left = title.right() + 16.0;
    let (clicked, pills_w) = pills(
        ui,
        pos2(pills_left, head.center().y),
        "interval",
        &labels,
        selected,
        28.0,
    );
    if let Some(i) = clicked {
        actions.push(UiAction::SetTimeframe(Timeframe::ALL[i]));
    }

    hline(&p, rect.shrink(1.0).x_range(), volume.top(), LINE);
    hline(&p, rect.shrink(1.0).x_range(), time_axis.top(), LINE);
    vline(&p, axis.left(), axis.y_range(), LINE);
    vline(&p, volume_axis.left(), volume_axis.y_range(), LINE);
    text(
        &p,
        pos2(volume_axis.right() - 8.0, volume_axis.top() + 12.0),
        Align2::RIGHT_CENTER,
        "Vol",
        theme::ui(11.0),
        DIM,
    );

    let n = m.candles.len();
    if n == 0 {
        text(
            &p,
            plot.center(),
            Align2::CENTER_CENTER,
            "No candles yet",
            theme::ui(13.0),
            MUTED,
        );
        return;
    }

    // Price scale: candles plus your quotes, so every level is on screen.
    let mut lo = m
        .candles
        .iter()
        .map(|c| c.low)
        .fold(f64::INFINITY, f64::min);
    let mut hi = m
        .candles
        .iter()
        .map(|c| c.high)
        .fold(f64::NEG_INFINITY, f64::max);
    for o in &m.orders {
        lo = lo.min(o.price);
        hi = hi.max(o.price);
    }
    lo = lo.min(m.last_price);
    hi = hi.max(m.last_price);
    let pad = ((hi - lo) * 0.08).max(hi.abs() * 1e-4).max(1e-9);
    lo -= pad;
    hi += pad;
    let y = |price: f64| plot.top() + ((hi - price) / (hi - lo)) as f32 * plot.height();
    let slot = plot.width() / n as f32;
    let max_volume = m
        .candles
        .iter()
        .map(|c| c.volume)
        .fold(0.0, f64::max)
        .max(1e-9);

    // Hover picks the candle under the pointer.
    let hover_rect = Rect::from_min_max(plot.min, volume.max);
    let hover = ui.interact(
        hover_rect,
        ui.scope_id().with("chart-hover"),
        Sense::hover(),
    );
    let hovered = hover
        .hover_pos()
        .map(|pos| ((((pos.x - plot.left()) / slot).floor().max(0.0)) as usize).min(n - 1));
    let pointer_y = hover
        .hover_pos()
        .map(|pos| pos.y)
        .filter(|py| plot.y_range().contains(*py));

    let shown = &m.candles[hovered.unwrap_or(n - 1)];
    // Close first, then as many of L, H, O as fit beside the interval picker.
    let mut x = head.right() - 12.0;
    let item_w = text_width(&p, "C 0.00000", theme::mono(12.0)) + 12.0;
    for (tag, value) in [
        ("C", shown.close),
        ("L", shown.low),
        ("H", shown.high),
        ("O", shown.open),
    ] {
        if x - item_w < pills_left + pills_w + 8.0 {
            break;
        }
        let cy = head.center().y;
        let v = text(
            &p,
            pos2(x, cy),
            Align2::RIGHT_CENTER,
            fmt::price(value),
            theme::mono(12.0),
            TEXT,
        );
        let t = text(
            &p,
            pos2(v.left() - 5.0, cy),
            Align2::RIGHT_CENTER,
            tag,
            theme::mono(12.0),
            MUTED,
        );
        x = t.left() - 12.0;
    }

    // Grid and price axis.
    let step = nice_step((hi - lo) / 5.0);
    let decimals = ((-step.log10().floor()).max(0.0) as usize).max(4);
    let plot_p = p.with_clip_rect(plot);
    let axis_p = p.with_clip_rect(axis);
    let mut tick = (lo / step).ceil() * step;
    while tick < hi {
        let ty = y(tick);
        hline(&plot_p, plot.x_range(), ty, LINE_SOFT);
        text(
            &axis_p,
            pos2(axis.right() - 8.0, ty),
            Align2::RIGHT_CENTER,
            format!("{tick:.decimals$}"),
            theme::mono(11.0),
            DIM,
        );
        tick += step;
    }

    // Candles and volume.
    let volume_p = p.with_clip_rect(volume);
    let body_w = (slot * 0.64).max(1.0);
    for (i, c) in m.candles.iter().enumerate() {
        let color = if c.close >= c.open {
            palette.bid()
        } else {
            palette.ask()
        };
        let cx = plot.left() + (i as f32 + 0.5) * slot;
        plot_p.line_segment(
            [pos2(cx, y(c.high)), pos2(cx, y(c.low))],
            Stroke::new(1.0, color),
        );
        let top = y(c.open.max(c.close));
        let bottom = y(c.open.min(c.close)).max(top + 1.0);
        plot_p.rect_filled(
            Rect::from_min_max(
                pos2(cx - body_w / 2.0, top),
                pos2(cx + body_w / 2.0, bottom),
            ),
            0.0,
            color,
        );
        let vh = (c.volume / max_volume) as f32 * (volume.height() - 6.0);
        volume_p.rect_filled(
            Rect::from_min_max(
                pos2(cx - body_w / 2.0, volume.bottom() - vh),
                pos2(cx + body_w / 2.0, volume.bottom()),
            ),
            0.0,
            color.gamma_multiply(0.5),
        );
    }

    // Your resting quotes.
    for o in &m.orders {
        let color = match o.side {
            Side::Buy => palette.bid(),
            Side::Sell => palette.ask(),
        };
        let oy = y(o.price).round() + 0.5;
        plot_p.extend(Shape::dashed_line(
            &[pos2(plot.left(), oy), pos2(plot.right(), oy)],
            Stroke::new(1.0, color.gamma_multiply(0.7)),
            4.0,
            3.0,
        ));
    }
    // Last price.
    let last_y = y(m.last_price).round() + 0.5;
    plot_p.extend(Shape::dashed_line(
        &[pos2(plot.left(), last_y), pos2(plot.right(), last_y)],
        Stroke::new(1.0, TEXT.gamma_multiply(0.55)),
        2.0,
        3.0,
    ));
    let tag = Rect::from_min_max(
        pos2(axis.left(), last_y - 9.0),
        pos2(axis.right(), last_y + 9.0),
    );
    axis_p.rect_filled(tag, 0.0, TEXT);
    text(
        &axis_p,
        tag.center(),
        Align2::CENTER_CENTER,
        fmt::price(m.last_price),
        theme::mono_semibold(11.0),
        GROUND,
    );

    // Quote tags go on top of the lines.
    for o in &m.orders {
        let (color, side) = match o.side {
            Side::Buy => (palette.bid(), "BID"),
            Side::Sell => (palette.ask(), "ASK"),
        };
        // Level 0 is the order placed to take someone else's.
        let label = if o.level == 0 {
            format!("TAKE · {}", fmt::num(o.amount - o.filled, 0))
        } else {
            format!("{side} {} · {}", o.level, fmt::num(o.amount - o.filled, 0))
        };
        let font = theme::mono(10.0);
        let w = text_width(&plot_p, &label, font.clone()) + 12.0;
        let tag = Rect::from_min_size(
            pos2(plot.left() + 8.0, y(o.price).round() - 8.0),
            vec2(w, 16.0),
        );
        plot_p.rect(tag, 3.0, PANEL, Stroke::new(1.0, color), StrokeKind::Inside);
        text(
            &plot_p,
            tag.center(),
            Align2::CENTER_CENTER,
            label,
            font,
            color,
        );
    }

    // Time axis.
    let daily = m.timeframe.seconds() >= Timeframe::H4.seconds();
    let mut i = n as i64 - 5;
    while i >= 0 {
        let c = &m.candles[i as usize];
        let label = if daily {
            fmt::day_month(c.time, data.utc_offset_secs)
        } else {
            fmt::hm(c.time, data.utc_offset_secs)
        };
        text(
            &p,
            pos2(plot.left() + (i as f32 + 0.5) * slot, time_axis.center().y),
            Align2::CENTER_CENTER,
            label,
            theme::mono(10.0),
            DIM,
        );
        i -= 8;
    }

    // Crosshair.
    if let Some(i) = hovered {
        let cx = (plot.left() + (i as f32 + 0.5) * slot).round() + 0.5;
        p.line_segment(
            [pos2(cx, plot.top()), pos2(cx, volume.bottom())],
            Stroke::new(1.0, LINE_STRONG),
        );
        if let Some(py) = pointer_y {
            plot_p.line_segment(
                [pos2(plot.left(), py), pos2(plot.right(), py)],
                Stroke::new(1.0, LINE_STRONG),
            );
            let price = hi - f64::from((py - plot.top()) / plot.height()) * (hi - lo);
            let tag = Rect::from_min_max(pos2(axis.left(), py - 9.0), pos2(axis.right(), py + 9.0));
            axis_p.rect_filled(tag, 0.0, CHIP);
            text(
                &axis_p,
                tag.center(),
                Align2::CENTER_CENTER,
                fmt::price(price),
                theme::mono(11.0),
                TEXT,
            );
        }
    }
}

// --- Open orders ------------------------------------------------------------

/// Column x ranges of the open-orders table. Narrow panels drop the bar,
/// the total and the age so the rest stays readable.
struct OrderCols {
    side: Rangef,
    level: Rangef,
    price: Rangef,
    amount: Rangef,
    filled: Rangef,
    total: Option<Rangef>,
    from_mid: Rangef,
    age: Option<Rangef>,
    cancel: Rangef,
}

impl OrderCols {
    fn new(x: Rangef) -> Self {
        if x.span() >= 680.0 {
            let c = table_columns(
                x,
                8.0,
                &[
                    Col::Px(88.0),
                    Col::Px(44.0),
                    Col::Flex(1.0),
                    Col::Flex(1.0),
                    Col::Flex(1.5),
                    Col::Flex(1.0),
                    Col::Px(76.0),
                    Col::Px(72.0),
                    Col::Px(40.0),
                ],
            );
            Self {
                side: c[0],
                level: c[1],
                price: c[2],
                amount: c[3],
                filled: c[4],
                total: Some(c[5]),
                from_mid: c[6],
                age: Some(c[7]),
                cancel: c[8],
            }
        } else {
            let c = table_columns(
                x,
                8.0,
                &[
                    Col::Px(74.0),
                    Col::Px(30.0),
                    Col::Flex(1.0),
                    Col::Flex(1.1),
                    Col::Flex(1.2),
                    Col::Px(64.0),
                    Col::Px(32.0),
                ],
            );
            Self {
                side: c[0],
                level: c[1],
                price: c[2],
                amount: c[3],
                filled: c[4],
                total: None,
                from_mid: c[5],
                age: None,
                cancel: c[6],
            }
        }
    }
}

fn open_orders(
    ui: &mut Ui,
    rect: Rect,
    data: &AppData,
    palette: Palette,
    actions: &mut Vec<UiAction>,
) {
    let m = &data.market;
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(44.0);
    let cols_head = inner.cut_top(30.0);
    let body = inner;
    let cy = head.center().y;

    let title = panel_title(&p, head, "Open orders");
    let count = m.orders.len().to_string();
    let badge_w = text_width(&p, &count, theme::mono(11.0)) + 14.0;
    let badge = Rect::from_min_size(pos2(title.right() + 10.0, cy - 9.0), vec2(badge_w, 18.0));
    p.rect_filled(badge, 9.0, CHIP);
    text(
        &p,
        badge.center(),
        Align2::CENTER_CENTER,
        count,
        theme::mono(11.0),
        TEXT,
    );
    let cancel_all = Rect::from_min_size(
        pos2(head.right() - 12.0 - 88.0, cy - 14.0),
        vec2(88.0, 28.0),
    );
    let bids = m.orders.iter().filter(|o| o.side == Side::Buy).count();
    text(
        &p.with_clip_rect(Rect::from_min_max(
            head.min,
            pos2(cancel_all.left() - 8.0, head.bottom()),
        )),
        pos2(badge.right() + 10.0, cy),
        Align2::LEFT_CENTER,
        if data.quoting {
            format!(
                "{bids} bids · {} asks · requoted {} ago",
                m.orders.len() - bids,
                fmt::duration(m.last_requote_secs)
            )
        } else {
            format!("{bids} bids · {} asks", m.orders.len() - bids)
        },
        theme::ui(12.0),
        MUTED,
    );
    if button(
        ui,
        cancel_all,
        "cancel-all",
        "Cancel all",
        Btn::Secondary,
        theme::ui_medium(12.0),
    )
    .clicked()
    {
        actions.push(UiAction::CancelAllOrders);
    }

    let cols = OrderCols::new(Rangef::new(body.left() + 12.0, body.right() - 12.0));
    let wide = cols.total.is_some();
    let hy = cols_head.center().y;
    hline(&p, cols_head.x_range(), cols_head.bottom(), LINE);
    caps(&p, pos2(cols.side.min, hy), Align2::LEFT_CENTER, "Side");
    caps(
        &p,
        pos2(cols.level.min, hy),
        Align2::LEFT_CENTER,
        if wide { "Level" } else { "Lvl" },
    );
    caps(
        &p,
        pos2(cols.price.max, hy),
        Align2::RIGHT_CENTER,
        if wide { "Price · ZANO" } else { "Price" },
    );
    caps(
        &p,
        pos2(cols.amount.max, hy),
        Align2::RIGHT_CENTER,
        if wide { "Amount · fUSD" } else { "fUSD" },
    );
    caps(&p, pos2(cols.filled.min, hy), Align2::LEFT_CENTER, "Filled");
    if let Some(total) = cols.total {
        caps(
            &p,
            pos2(total.max, hy),
            Align2::RIGHT_CENTER,
            "Total · ZANO",
        );
    }
    caps(
        &p,
        pos2(cols.from_mid.max, hy),
        Align2::RIGHT_CENTER,
        "From mid",
    );
    if let Some(age) = cols.age {
        caps(&p, pos2(age.max, hy), Align2::RIGHT_CENTER, "Age");
    }

    if m.orders.is_empty() {
        text(
            &p,
            body.center(),
            Align2::CENTER_CENTER,
            "No open orders. Start quoting to place your levels.",
            theme::ui(13.0),
            MUTED,
        );
        return;
    }

    let mid = match (best(&m.bids), best(&m.asks)) {
        (Some(b), Some(a)) => (a + b) / 2.0,
        _ => m.fair_price,
    };
    ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ScrollArea::vertical()
            .id_salt("open-orders")
            .auto_shrink(false)
            .show(ui, |ui| {
                for o in &m.orders {
                    let (row, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), ORDER_ROW_H),
                        Sense::hover(),
                    );
                    let p = ui.painter().clone();
                    let cy = row.center().y;
                    hline(&p, row.x_range(), row.bottom(), LINE_SOFT);
                    let (color, side) = match o.side {
                        Side::Buy => (palette.bid(), "Buy fUSD"),
                        Side::Sell => (palette.ask(), "Sell fUSD"),
                    };
                    let mono = theme::mono(12.0);
                    text(
                        &p,
                        pos2(cols.side.min, cy),
                        Align2::LEFT_CENTER,
                        side,
                        theme::ui_semibold(12.0),
                        color,
                    );
                    text(
                        &p,
                        pos2(cols.level.min, cy),
                        Align2::LEFT_CENTER,
                        if o.level == 0 {
                            "Take".to_owned()
                        } else {
                            format!("L{}", o.level)
                        },
                        mono.clone(),
                        MUTED,
                    );
                    text(
                        &p,
                        pos2(cols.price.max, cy),
                        Align2::RIGHT_CENTER,
                        fmt::price(o.price),
                        mono.clone(),
                        TEXT,
                    );
                    text(
                        &p,
                        pos2(cols.amount.max, cy),
                        Align2::RIGHT_CENTER,
                        fmt::num(o.amount, 2),
                        mono.clone(),
                        TEXT,
                    );

                    let mut filled_x = cols.filled.min;
                    if wide {
                        let track = Rect::from_min_size(pos2(filled_x, cy - 2.0), vec2(44.0, 4.0));
                        let fraction = if o.amount > 0.0 {
                            (o.filled / o.amount) as f32
                        } else {
                            0.0
                        };
                        bar(&p, track, fraction, TEXT, CHIP);
                        filled_x = track.right() + 8.0;
                    }
                    text(
                        &p,
                        pos2(filled_x, cy),
                        Align2::LEFT_CENTER,
                        format!("{} / {}", fmt::num(o.filled, 0), fmt::num(o.amount, 0)),
                        mono.clone(),
                        if o.filled > 0.0 { TEXT } else { MUTED },
                    );
                    if let Some(total) = cols.total {
                        text(
                            &p,
                            pos2(total.max, cy),
                            Align2::RIGHT_CENTER,
                            fmt::num(o.price * o.amount, 2),
                            mono.clone(),
                            TEXT,
                        );
                    }
                    let distance = if mid > 0.0 {
                        (o.price / mid - 1.0) * 100.0
                    } else {
                        0.0
                    };
                    text(
                        &p,
                        pos2(cols.from_mid.max, cy),
                        Align2::RIGHT_CENTER,
                        format!("{}%", fmt::signed(distance, 2)),
                        mono.clone(),
                        MUTED,
                    );
                    if let Some(age) = cols.age {
                        text(
                            &p,
                            pos2(age.max, cy),
                            Align2::RIGHT_CENTER,
                            fmt::duration(o.age_secs),
                            mono,
                            MUTED,
                        );
                    }
                    let cancel =
                        Rect::from_center_size(pos2(cols.cancel.max - 14.0, cy), vec2(28.0, 28.0));
                    let label = format!("Cancel {side} order at {}", fmt::price(o.price));
                    if x_button(ui, cancel, ("cancel", o.id), &label).clicked() {
                        actions.push(UiAction::CancelOrder(o.id));
                    }
                }
            });
    });
}

// --- Order book -------------------------------------------------------------

fn order_book(ui: &Ui, rect: Rect, m: &Market, palette: Palette) {
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(40.0);
    let cols_head = inner.cut_top(28.0);

    panel_title(&p, head, "Order book");
    let legend = text(
        &p,
        pos2(head.right() - 12.0, head.center().y),
        Align2::RIGHT_CENTER,
        "Your orders",
        theme::ui(11.0),
        MUTED,
    );
    p.rect_filled(
        Rect::from_center_size(pos2(legend.left() - 9.0, head.center().y), vec2(6.0, 6.0)),
        0.0,
        TEXT,
    );

    // Columns: marker, price, fUSD, ZANO.
    let left = inner.left() + 12.0;
    let right = inner.right() - 12.0;
    let price_x = left + 14.0;
    let third = (right - price_x) / 3.0;
    let amount_x = price_x + 2.0 * third;
    let hy = cols_head.center().y;
    caps(&p, pos2(price_x, hy), Align2::LEFT_CENTER, "Price");
    caps(&p, pos2(amount_x, hy), Align2::RIGHT_CENTER, "fUSD");
    caps(&p, pos2(right, hy), Align2::RIGHT_CENTER, "ZANO");

    // As many rows per side as fit, the rest of the height goes to the footer.
    let rows = (((inner.height() - 44.0 - 28.0) / 2.0 / BOOK_ROW_H)
        .floor()
        .max(1.0)) as usize;
    let asks = &m.asks[..rows.min(m.asks.len())];
    let bids = &m.bids[..rows.min(m.bids.len())];
    let sum_asks: f64 = asks.iter().map(|l| l.amount).sum();
    let sum_bids: f64 = bids.iter().map(|l| l.amount).sum();
    let max_depth = sum_asks.max(sum_bids).max(1e-9);

    let asks_rect = inner.cut_top(rows as f32 * BOOK_ROW_H);
    let mid_row = inner.cut_top(44.0);
    let bids_rect = inner.cut_top(rows as f32 * BOOK_ROW_H);
    let foot = inner;

    let draw_row =
        |row: Rect, level: &BookLevel, cumulative: f64, color: Color32, soft: Color32| {
            let cy = row.center().y;
            if level.mine {
                p.rect_filled(row, 0.0, TEXT.gamma_multiply(0.06));
            }
            let depth = (cumulative / max_depth) as f32 * row.width();
            p.rect_filled(
                Rect::from_min_max(
                    pos2(row.right() - depth, row.top() + 1.0),
                    pos2(row.right(), row.bottom() - 1.0),
                ),
                0.0,
                soft,
            );
            let font = if level.mine {
                theme::mono_semibold(12.0)
            } else {
                theme::mono(12.0)
            };
            if level.mine {
                p.rect_filled(
                    Rect::from_center_size(pos2(left + 3.0, cy), vec2(6.0, 6.0)),
                    0.0,
                    TEXT,
                );
            }
            text(
                &p,
                pos2(price_x, cy),
                Align2::LEFT_CENTER,
                fmt::price(level.price),
                font.clone(),
                color,
            );
            text(
                &p,
                pos2(amount_x, cy),
                Align2::RIGHT_CENTER,
                fmt::num(level.amount, 2),
                font,
                TEXT,
            );
            text(
                &p,
                pos2(right, cy),
                Align2::RIGHT_CENTER,
                fmt::num(level.price * level.amount, 2),
                theme::mono(12.0),
                MUTED,
            );
        };

    // Asks: best ask sits just above the mid row.
    let mut cumulative = 0.0;
    for (i, level) in asks.iter().enumerate() {
        cumulative += level.amount;
        let row = Rect::from_min_size(
            pos2(
                asks_rect.left(),
                asks_rect.bottom() - (i as f32 + 1.0) * BOOK_ROW_H,
            ),
            vec2(asks_rect.width(), BOOK_ROW_H),
        );
        draw_row(row, level, cumulative, palette.ask(), palette.ask_soft());
    }
    let mut cumulative = 0.0;
    for (i, level) in bids.iter().enumerate() {
        cumulative += level.amount;
        let row = Rect::from_min_size(
            pos2(bids_rect.left(), bids_rect.top() + i as f32 * BOOK_ROW_H),
            vec2(bids_rect.width(), BOOK_ROW_H),
        );
        draw_row(row, level, cumulative, palette.bid(), palette.bid_soft());
    }

    // Last price and spread.
    p.rect_filled(mid_row, 0.0, BAR);
    hline(&p, mid_row.x_range(), mid_row.top() + 1.0, LINE);
    hline(&p, mid_row.x_range(), mid_row.bottom(), LINE);
    let last_color = if m.last_was_uptick {
        palette.bid()
    } else {
        palette.ask()
    };
    let last = text(
        &p,
        pos2(left, mid_row.center().y),
        Align2::LEFT_CENTER,
        fmt::price(m.last_price),
        theme::mono_semibold(17.0),
        last_color,
    );
    if let (Some(bid), Some(ask)) = (best(&m.bids), best(&m.asks)) {
        let spread = ask - bid;
        let bps = spread / ((ask + bid) / 2.0) * 10_000.0;
        // Fall back to basis points alone when the panel is narrow.
        let full = format!("Spread {} · {bps:.1} bps", fmt::price(spread));
        let label = if text_width(&p, &full, theme::mono(11.0)) <= right - last.right() - 12.0 {
            full
        } else {
            format!("{bps:.1} bps")
        };
        text(
            &p,
            pos2(right, mid_row.center().y),
            Align2::RIGHT_CENTER,
            label,
            theme::mono(11.0),
            MUTED,
        );
    }

    // Depth balance of the rows shown.
    if foot.height() >= 24.0 {
        hline(&p, foot.x_range(), foot.top() + 1.0, LINE);
        let total = (sum_asks + sum_bids).max(1e-9);
        let bid_share = sum_bids / total;
        let cy = foot.top() + 16.0;
        let l = text(
            &p,
            pos2(left, cy),
            Align2::LEFT_CENTER,
            format!("Bids {:.1}%", bid_share * 100.0),
            theme::mono(11.0),
            palette.bid(),
        );
        let r = text(
            &p,
            pos2(right, cy),
            Align2::RIGHT_CENTER,
            format!("{:.1}% Asks", (1.0 - bid_share) * 100.0),
            theme::mono(11.0),
            palette.ask(),
        );
        let track = Rect::from_min_max(
            pos2(l.right() + 8.0, cy - 2.0),
            pos2(r.left() - 8.0, cy + 2.0),
        );
        bar(&p, track, bid_share as f32, palette.bid(), palette.ask());
    }
}

// --- Right column -----------------------------------------------------------

fn usd(balances: &[Balance], stable: bool) -> f64 {
    balances
        .iter()
        .filter(|b| b.stable == stable)
        .map(|b| b.total * b.usd_price)
        .sum()
}

fn balances(ui: &Ui, rect: Rect, m: &Market) {
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(40.0);
    panel_title(&p, head, "Balances");
    let total = usd(&m.wallet, true)
        + usd(&m.wallet, false)
        + usd(&m.exchange, true)
        + usd(&m.exchange, false);
    text(
        &p,
        pos2(head.right() - 12.0, head.center().y),
        Align2::RIGHT_CENTER,
        format!("≈ {} USD", fmt::num(total, 0)),
        theme::mono(12.0),
        MUTED,
    );

    let group = |inner: &mut Rect, label: &str, note: &str, rows: &[Balance]| {
        let title = inner.cut_top(26.0);
        caps(
            &p,
            pos2(title.left() + 12.0, title.center().y + 2.0),
            Align2::LEFT_CENTER,
            label,
        );
        text(
            &p,
            pos2(title.right() - 12.0, title.center().y + 2.0),
            Align2::RIGHT_CENTER,
            note,
            theme::mono(11.0),
            DIM,
        );
        for b in rows {
            let row = inner.cut_top(50.0);
            let (l, r) = (row.left() + 12.0, row.right() - 12.0);
            text(
                &p,
                pos2(l, row.top() + 14.0),
                Align2::LEFT_CENTER,
                &b.asset,
                theme::ui_semibold(13.0),
                TEXT,
            );
            text(
                &p,
                pos2(r, row.top() + 14.0),
                Align2::RIGHT_CENTER,
                fmt::num(b.total, 2),
                theme::mono_semibold(14.0),
                TEXT,
            );
            let track = Rect::from_min_max(pos2(l, row.top() + 26.0), pos2(r, row.top() + 29.0));
            let fraction = if b.total > 0.0 {
                (b.in_orders / b.total) as f32
            } else {
                0.0
            };
            bar(&p, track, fraction, TEXT, CHIP);
            text(
                &p,
                pos2(l, row.top() + 40.0),
                Align2::LEFT_CENTER,
                format!("In orders {}", fmt::num(b.in_orders, 2)),
                theme::mono(11.0),
                MUTED,
            );
            text(
                &p,
                pos2(r, row.top() + 40.0),
                Align2::RIGHT_CENTER,
                format!("Available {}", fmt::num(b.total - b.in_orders, 2)),
                theme::mono(11.0),
                MUTED,
            );
        }
    };
    group(&mut inner, "Zano wallet", &m.wallet_address, &m.wallet);
    inner.cut_top(4.0);
    hline(&p, inner.x_range(), inner.top(), LINE);
    group(&mut inner, "NonKYC.io · hedge account", "", &m.exchange);
}

fn inventory(ui: &Ui, rect: Rect, m: &Market) {
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(40.0);
    panel_title(&p, head, "Inventory and hedge");
    text(
        &p,
        pos2(head.right() - 12.0, head.center().y),
        Align2::RIGHT_CENTER,
        "Target 50 / 50",
        theme::ui(11.0),
        MUTED,
    );

    let zano = usd(&m.wallet, false) + usd(&m.exchange, false);
    let stable = usd(&m.wallet, true) + usd(&m.exchange, true);
    let share = if zano + stable > 0.0 {
        zano / (zano + stable)
    } else {
        0.5
    };
    let split = inner.cut_top(INVENTORY_SPLIT_H);
    let (l, r) = (split.left() + 12.0, split.right() - 12.0);
    let track = Rect::from_min_max(pos2(l, split.top() + 12.0), pos2(r, split.top() + 20.0));
    p.rect_filled(track, 2.0, Color32::from_rgb(0x3A, 0x45, 0x53));
    p.rect_filled(
        Rect::from_min_size(
            track.min,
            vec2(track.width() * share as f32, track.height()),
        ),
        2.0,
        TEXT,
    );
    // Target tick.
    p.rect_filled(
        Rect::from_center_size(track.center(), vec2(2.0, track.height())),
        0.0,
        GROUND,
    );
    let ty = split.top() + 34.0;
    text(
        &p,
        pos2(l, ty),
        Align2::LEFT_CENTER,
        format!("ZANO {:.1}%", share * 100.0),
        theme::mono(11.0),
        TEXT,
    );
    text(
        &p,
        pos2(r, ty),
        Align2::RIGHT_CENTER,
        format!("fUSD + USDT {:.1}%", (1.0 - share) * 100.0),
        theme::mono(11.0),
        TEXT,
    );
    let ty = ty + 16.0;
    text(
        &p,
        pos2(l, ty),
        Align2::LEFT_CENTER,
        format!("{} USD", fmt::num(zano, 0)),
        theme::mono(11.0),
        MUTED,
    );
    text(
        &p,
        pos2(r, ty),
        Align2::RIGHT_CENTER,
        format!("{} USD", fmt::num(stable, 0)),
        theme::mono(11.0),
        MUTED,
    );

    hline(&p, inner.x_range(), inner.top(), LINE);
    match &m.hedge_order {
        Some(h) => {
            let cy = inner.top() + 22.0;
            let verb = if h.side == Side::Sell { "Sell" } else { "Buy" };
            let title = text(
                &p,
                pos2(l, cy),
                Align2::LEFT_CENTER,
                format!("{verb} {} ZANO", fmt::num(h.amount_zano, 2)),
                theme::ui_semibold(13.0),
                TEXT,
            );
            text(
                &p,
                pos2(title.right() + 6.0, cy),
                Align2::LEFT_CENTER,
                format!("@ {:.4}", h.price),
                theme::mono(12.0),
                MUTED,
            );
            let (label, color) = match h.status {
                HedgeStatus::Working => (format!("Working {}", fmt::duration(h.age_secs)), WARN),
                HedgeStatus::Filled => ("Filled".to_owned(), MUTED),
                HedgeStatus::Netted => ("Netted".to_owned(), DIM),
                HedgeStatus::Unhedged => ("Unhedged".to_owned(), DIM),
                HedgeStatus::Waiting => ("Waiting".to_owned(), DIM),
                HedgeStatus::Blocked => ("Blocked".to_owned(), DOWN),
                HedgeStatus::Cancelled => ("Cancelled".to_owned(), DOWN),
            };
            chip(&p, pos2(r, cy), Align2::RIGHT_CENTER, &label, color, 0.0);
            wrapped(
                &p,
                pos2(l, inner.top() + 38.0),
                r - l,
                &h.note,
                theme::ui(11.0),
                MUTED,
            );
        }
        None => {
            // The line under the header gives the reason; this panel has room for one line.
            let (line, color) = if m.hedge_trouble.is_some() {
                ("The hedge order cannot be placed.", WARN)
            } else {
                ("No hedge order open.", MUTED)
            };
            text(
                &p,
                pos2(l, inner.top() + 20.0),
                Align2::LEFT_CENTER,
                line,
                theme::ui(12.0),
                color,
            );
        }
    }
}

/// Returns true when "Edit in Settings" was clicked.
fn strategy(ui: &Ui, rect: Rect, s: &Settings, hedgeable: Option<(f64, f64)>) -> bool {
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(40.0);
    panel_title(&p, head, "Strategy");

    let link_font = theme::ui(12.0);
    let link_w = text_width(&p, "Edit in Settings", link_font.clone());
    let link = Rect::from_min_max(
        pos2(head.right() - 12.0 - link_w, head.top() + 6.0),
        pos2(head.right() - 12.0, head.bottom() - 6.0),
    );
    let resp = ui
        .interact(link, ui.scope_id().with("edit-settings"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, "Edit in Settings"));
    let color = if resp.hovered() || resp.has_focus() {
        TEXT
    } else {
        MUTED
    };
    let drawn = text(
        &p,
        link.right_center(),
        Align2::RIGHT_CENTER,
        "Edit in Settings",
        link_font,
        color,
    );
    hline(&p, drawn.x_range(), drawn.bottom() + 1.0, color);

    let join = |values: Vec<String>| values.join(" · ");
    let mut rows: Vec<(&str, String, bool)> = vec![
        ("Reference price", s.reference.label().to_owned(), false),
        ("Levels per side", s.levels.len().to_string(), true),
        (
            "Offsets from fair",
            format!(
                "{} %",
                join(
                    s.levels
                        .iter()
                        .map(|l| format!("{:.2}", l.offset_pct))
                        .collect()
                )
            ),
            true,
        ),
        (
            "Sizes",
            format!(
                "{} fUSD",
                join(s.levels.iter().map(|l| fmt::num(l.size, 0)).collect())
            ),
            true,
        ),
        (
            "Requote when fair moves",
            format!("{:.2} %", s.requote_move_pct),
            true,
        ),
        (
            "Hedge threshold",
            if s.hedge.enabled {
                format!("{} ZANO", fmt::trimmed(s.hedge.threshold_zano, 2))
            } else {
                "Hedging off".to_owned()
            },
            s.hedge.enabled,
        ),
    ];
    // While the sizes follow what the exchange could hedge, what that comes to right now. Under the sizes
    // it limits, where a short panel still shows it.
    if let Some((bids, asks)) = hedgeable {
        let figures = format!("bids {} · asks {}", fmt::num(bids, 2), fmt::num(asks, 2));
        rows.insert(4, ("Hedgeable now, fUSD", figures, true));
    }
    inner.cut_top(6.0);
    for (label, value, mono) in rows {
        let row = inner.cut_top(26.0);
        if row.height() < 20.0 {
            break;
        }
        text(
            &p,
            pos2(row.left() + 12.0, row.center().y),
            Align2::LEFT_CENTER,
            label,
            theme::ui(12.0),
            MUTED,
        );
        let font = if mono {
            theme::mono(12.0)
        } else {
            theme::ui(12.0)
        };
        text(
            &p,
            pos2(row.right() - 12.0, row.center().y),
            Align2::RIGHT_CENTER,
            value,
            font,
            TEXT,
        );
    }
    resp.clicked()
}
