//! Trades screen: the fills on record, and both legs of the selected one
//! (the Zano Trade swap and its hedge on the exchange).

use egui::{
    pos2, vec2, Align2, Color32, CursorIcon, Painter, Rangef, Rect, Role, ScrollArea, Sense, Ui,
    UiBuilder, Vec2, WidgetInfo,
};

use crate::chrome::{stats_strip, Stat};
use crate::fmt;
use crate::layout::{table_columns, Col, Cut as _};
use crate::model::{AppData, Fill, HedgeStatus, Side};
use crate::theme::{self, *};
use crate::widgets::{
    bar, button, caps, chip, hline, panel, panel_title, segmented, text, wrapped, Btn,
};
use crate::UiAction;

const ROW_H: f32 = 34.0;

#[derive(Default)]
pub struct State {
    /// `None` shows both sides.
    side: Option<Side>,
    /// [`Fill::id`] of the selected row.
    selected: Option<u64>,
}

/// Column x ranges of the fills table. Narrow panels drop the total and the
/// swap columns; both are still shown in the detail panel.
struct Cols {
    time: Rangef,
    side: Rangef,
    level: Rangef,
    price: Rangef,
    amount: Rangef,
    total: Option<Rangef>,
    swap: Option<Rangef>,
    hedge: Rangef,
    net: Rangef,
}

impl Cols {
    fn new(x: Rangef) -> Self {
        if x.span() >= 920.0 {
            let c = table_columns(
                x,
                12.0,
                &[
                    Col::Px(100.0),
                    Col::Px(78.0),
                    Col::Px(32.0),
                    Col::Flex(0.85),
                    Col::Flex(0.95),
                    Col::Flex(0.9),
                    Col::Flex(1.45),
                    Col::Flex(2.0),
                    Col::Flex(0.85),
                ],
            );
            Self {
                time: c[0],
                side: c[1],
                level: c[2],
                price: c[3],
                amount: c[4],
                total: Some(c[5]),
                swap: Some(c[6]),
                hedge: c[7],
                net: c[8],
            }
        } else {
            let c = table_columns(
                x,
                12.0,
                &[
                    Col::Px(100.0),
                    Col::Px(78.0),
                    Col::Px(32.0),
                    Col::Flex(0.9),
                    Col::Flex(1.0),
                    Col::Flex(2.3),
                    Col::Flex(0.8),
                ],
            );
            Self {
                time: c[0],
                side: c[1],
                level: c[2],
                price: c[3],
                amount: c[4],
                total: None,
                swap: None,
                hedge: c[5],
                net: c[6],
            }
        }
    }
}

fn hedge_chip(status: HedgeStatus) -> (&'static str, Color32) {
    match status {
        HedgeStatus::Filled => ("Filled", MUTED),
        HedgeStatus::Working => ("Working", WARN),
        HedgeStatus::Netted => ("Netted", DIM),
        HedgeStatus::Unhedged => ("Unhedged", DIM),
        HedgeStatus::Waiting => ("Waiting", DIM),
        HedgeStatus::Blocked => ("Blocked", DOWN),
        HedgeStatus::Cancelled => ("Cancelled", DOWN),
    }
}

/// True when the fill has not got its hedge in full and no order is out for it: it waits, is blocked, or the
/// hedge was cancelled.
fn hedge_open(f: &Fill) -> bool {
    matches!(
        f.hedge.status,
        HedgeStatus::Waiting | HedgeStatus::Blocked | HedgeStatus::Cancelled
    )
}

/// `Sold 0.96 of 2.69`: how much of the fill's ZANO the hedge trades cover so far.
fn hedged_of(f: &Fill) -> String {
    let verb = if f.side == Side::Sell {
        "Sold"
    } else {
        "Bought"
    };
    format!(
        "{verb} {} of {}",
        fmt::num(f.hedge.hedged_zano, 2),
        fmt::num(f.total_zano(), 2)
    )
}

/// Why no order is out for a fill that is owed a hedge, or for the rest of it.
fn why_open(data: &AppData, f: &Fill) -> String {
    let subject = if f.hedge.hedged_zano > 0.0 {
        "The rest"
    } else {
        "This fill"
    };
    if f.hedge.status == HedgeStatus::Cancelled {
        return format!(
            "{subject} stays unhedged. The hedge was cancelled: {}. A hedge that fails is not made later, when the price may have moved.",
            f.hedge_cancelled.as_deref().unwrap_or("it failed")
        );
    }
    match &data.market.hedge_trouble {
        Some(trouble) if f.hedge.status == HedgeStatus::Blocked => format!(
            "{subject} is not hedged yet: {trouble}. The order goes out if the exchange answers in time, and is cancelled if not."
        ),
        _ if !data.settings.hedge.enabled => {
            format!("{subject} is not hedged: hedging has been switched off since.")
        }
        _ => format!(
            "{subject} is too small to send on its own: the unhedged exposure is within the {} ZANO hedge threshold, or under NonKYC's smallest order. It goes out with the next hedge order.",
            fmt::trimmed(data.settings.hedge.threshold_zano, 2)
        ),
    }
}

pub fn show(
    ui: &mut Ui,
    rect: Rect,
    data: &AppData,
    state: &mut State,
    palette: Palette,
    actions: &mut Vec<UiAction>,
) {
    let shown: Vec<&Fill> = data
        .fills
        .iter()
        .filter(|f| state.side.is_none_or(|side| f.side == side))
        .collect();
    let current = shown
        .iter()
        .find(|f| Some(f.id) == state.selected)
        .or(shown.first())
        .copied();

    let mut area = rect;
    stats_strip(ui, area.cut_top(STATS_H), &stats(&shown));

    let mut area = area.shrink(GAP);
    let detail_rect = area.cut_right(if rect.width() < 1320.0 { 312.0 } else { 340.0 });
    area.cut_right(GAP);
    table(ui, area, data, &shown, current, state, palette, actions);
    detail(ui, detail_rect, data, current, palette);
}

fn stats(shown: &[&Fill]) -> Vec<Stat> {
    let sum = |f: fn(&Fill) -> f64| -> f64 { shown.iter().map(|x| f(x)).sum() };
    let buys = shown.iter().filter(|f| f.side == Side::Buy).count();
    vec![
        Stat::new(
            "Fills",
            shown.len().to_string(),
            "",
            format!("{buys} buys · {} sells", shown.len() - buys),
        ),
        Stat::new(
            "Volume",
            fmt::num(sum(|f| f.amount), 2),
            "fUSD",
            format!("{} ZANO", fmt::num(sum(Fill::total_zano), 2)),
        )
        .mono(),
        Stat::new(
            "Spread captured",
            fmt::signed(sum(|f| f.gross_usd), 2),
            "USD",
            "Fill price against fair value".to_owned(),
        ),
        Stat::new(
            "Hedge cost",
            fmt::cost(sum(Fill::hedge_cost_usd), 2),
            "USD",
            "NonKYC fees and slippage".to_owned(),
        ),
        Stat::new(
            "Network fees",
            fmt::cost(sum(|f| f.network_fee_usd), 2),
            "USD",
            "The taker pays the swap's fee".to_owned(),
        ),
        Stat::new(
            "Net P&L",
            fmt::signed(sum(Fill::net_usd), 2),
            "USD",
            "After hedge and network fees".to_owned(),
        ),
    ]
}

#[allow(clippy::too_many_arguments)]
fn table(
    ui: &mut Ui,
    rect: Rect,
    data: &AppData,
    shown: &[&Fill],
    current: Option<&Fill>,
    state: &mut State,
    palette: Palette,
    actions: &mut Vec<UiAction>,
) {
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(52.0);
    let cols_head = inner.cut_top(32.0);
    let foot = inner.cut_bottom(36.0);
    let body = inner;
    let cy = head.center().y;

    panel_title(&p, head, "Fills");

    let export = Rect::from_min_size(
        pos2(head.right() - 12.0 - 96.0, cy - 17.0),
        vec2(96.0, 34.0),
    );
    if button(
        ui,
        export,
        "export",
        "Export CSV",
        Btn::Secondary,
        theme::ui_medium(12.0),
    )
    .clicked()
    {
        actions.push(UiAction::ExportFillsCsv);
    }
    let filter = Rect::from_min_size(
        pos2(export.left() - 8.0 - 186.0, cy - 17.0),
        vec2(186.0, 34.0),
    );
    let selected = match state.side {
        None => 0,
        Some(Side::Buy) => 1,
        Some(Side::Sell) => 2,
    };
    if let Some(i) = segmented(
        ui,
        filter,
        "side-filter",
        &["All", "Buys", "Sells"],
        selected,
    ) {
        state.side = [None, Some(Side::Buy), Some(Side::Sell)][i];
    }

    let cols = Cols::new(Rangef::new(body.left() + 12.0, body.right() - 12.0));
    let wide = cols.total.is_some();
    let hy = cols_head.center().y;
    hline(&p, cols_head.x_range(), cols_head.bottom(), LINE);
    caps(&p, pos2(cols.time.min, hy), Align2::LEFT_CENTER, "Time");
    caps(&p, pos2(cols.side.min, hy), Align2::LEFT_CENTER, "Side");
    caps(&p, pos2(cols.level.min, hy), Align2::LEFT_CENTER, "Lvl");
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
    if let Some(total) = cols.total {
        caps(
            &p,
            pos2(total.max, hy),
            Align2::RIGHT_CENTER,
            "Total · ZANO",
        );
    }
    if let Some(swap) = cols.swap {
        caps(
            &p,
            pos2(swap.min, hy),
            Align2::LEFT_CENTER,
            "Swap · confirmations",
        );
    }
    let hedge_head = if wide {
        "Hedge on NonKYC · ZANO @ USDT"
    } else {
        "Hedge on NonKYC"
    };
    caps(
        &p,
        pos2(cols.hedge.min, hy),
        Align2::LEFT_CENTER,
        hedge_head,
    );
    caps(
        &p,
        pos2(cols.net.max, hy),
        Align2::RIGHT_CENTER,
        "Net · USD",
    );

    hline(&p, foot.x_range(), foot.top() + 1.0, LINE);
    text(
        &p,
        pos2(foot.left() + 12.0, foot.center().y),
        Align2::LEFT_CENTER,
        format!("{} of {} fills shown", shown.len(), data.fills.len()),
        theme::ui(12.0),
        MUTED,
    );
    text(
        &p,
        pos2(foot.right() - 12.0, foot.center().y),
        Align2::RIGHT_CENTER,
        "Select a fill to see both legs",
        theme::ui(12.0),
        MUTED,
    );

    if shown.is_empty() {
        text(
            &p,
            body.center(),
            Align2::CENTER_CENTER,
            "No fills yet.",
            theme::ui(13.0),
            MUTED,
        );
        return;
    }

    let needed = data.required_confirmations;
    ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ScrollArea::vertical()
            .id_salt("fills")
            .auto_shrink(false)
            .show(ui, |ui| {
                for f in shown {
                    let (row, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                    let on = current.is_some_and(|c| c.id == f.id);
                    let (color, side) = match f.side {
                        Side::Buy => (palette.bid(), "Buy fUSD"),
                        Side::Sell => (palette.ask(), "Sell fUSD"),
                    };
                    let time = format!(
                        "{} {}",
                        fmt::day_month(f.time, data.utc_offset_secs),
                        fmt::hm(f.time, data.utc_offset_secs)
                    );
                    resp.widget_info(|| {
                        WidgetInfo::selected(
                            Role::Row,
                            true,
                            on,
                            format!("{time} {side} {}", fmt::num(f.amount, 2)),
                        )
                    });
                    if resp.clicked() {
                        state.selected = Some(f.id);
                    }

                    let p = ui.painter().clone();
                    let cy = row.center().y;
                    if on {
                        p.rect_filled(row, 0.0, SELECTED);
                    } else if resp.hovered() {
                        p.rect_filled(row, 0.0, RAISED);
                    }
                    if resp.has_focus() {
                        p.rect_stroke(
                            row.shrink(1.0),
                            0.0,
                            egui::Stroke::new(2.0, TEXT),
                            egui::StrokeKind::Inside,
                        );
                    }
                    hline(&p, row.x_range(), row.bottom(), LINE_SOFT);

                    let mono = theme::mono(12.0);
                    text(
                        &p,
                        pos2(cols.time.min, cy),
                        Align2::LEFT_CENTER,
                        time,
                        mono.clone(),
                        MUTED,
                    );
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
                        if f.level == 0 {
                            "Take".to_owned()
                        } else {
                            format!("L{}", f.level)
                        },
                        mono.clone(),
                        MUTED,
                    );
                    text(
                        &p,
                        pos2(cols.price.max, cy),
                        Align2::RIGHT_CENTER,
                        fmt::price(f.price),
                        mono.clone(),
                        TEXT,
                    );
                    text(
                        &p,
                        pos2(cols.amount.max, cy),
                        Align2::RIGHT_CENTER,
                        fmt::num(f.amount, 2),
                        mono.clone(),
                        TEXT,
                    );
                    if let Some(total) = cols.total {
                        text(
                            &p,
                            pos2(total.max, cy),
                            Align2::RIGHT_CENTER,
                            fmt::num(f.total_zano(), 2),
                            mono.clone(),
                            TEXT,
                        );
                    }
                    if let Some(swap) = cols.swap {
                        let cell = clipped(&p, swap, row);
                        let tx = text(
                            &cell,
                            pos2(swap.min, cy),
                            Align2::LEFT_CENTER,
                            &f.swap_tx,
                            mono.clone(),
                            TEXT,
                        );
                        text(
                            &cell,
                            pos2(tx.right() + 8.0, cy),
                            Align2::LEFT_CENTER,
                            format!("{}/{needed}", f.confirmations),
                            mono.clone(),
                            if f.confirmations < needed {
                                WARN
                            } else {
                                MUTED
                            },
                        );
                    }

                    let hedge = clipped(&p, cols.hedge, row);
                    let (label, chip_color) = hedge_chip(f.hedge.status);
                    let c = chip(
                        &hedge,
                        pos2(cols.hedge.min, cy),
                        Align2::LEFT_CENTER,
                        label,
                        chip_color,
                        60.0,
                    );
                    let partly = hedge_open(f) && f.hedge.hedged_zano > 0.0;
                    let no_order = !partly
                        && matches!(
                            f.hedge.status,
                            HedgeStatus::Netted
                                | HedgeStatus::Unhedged
                                | HedgeStatus::Waiting
                                | HedgeStatus::Blocked
                                | HedgeStatus::Cancelled
                        );
                    let summary = if f.hedge.status == HedgeStatus::Unhedged {
                        "Hedging is off".to_owned()
                    } else if partly {
                        hedged_of(f)
                    } else if f.hedge.status == HedgeStatus::Waiting {
                        "Waits for the next order".to_owned()
                    } else if f.hedge.status == HedgeStatus::Blocked {
                        "Order cannot be placed".to_owned()
                    } else if f.hedge.status == HedgeStatus::Cancelled {
                        "Hedge cancelled".to_owned()
                    } else if f.hedge.status == HedgeStatus::Netted {
                        "Offset by an opposite fill".to_owned()
                    } else {
                        // Selling fUSD brings in ZANO, so the hedge sells ZANO; and the reverse.
                        let verb = if f.side == Side::Sell { "Sell" } else { "Buy" };
                        format!(
                            "{verb} {} @ {:.4}",
                            fmt::num(f.total_zano(), 2),
                            f.hedge.price
                        )
                    };
                    let (font, tone) = if no_order {
                        (theme::ui(12.0), MUTED)
                    } else {
                        (mono.clone(), TEXT_2)
                    };
                    text(
                        &hedge,
                        pos2(c.right() + 8.0, cy),
                        Align2::LEFT_CENTER,
                        summary,
                        font,
                        tone,
                    );

                    let net = f.net_usd();
                    text(
                        &p,
                        pos2(cols.net.max, cy),
                        Align2::RIGHT_CENTER,
                        fmt::signed(net, 2),
                        theme::mono_semibold(12.0),
                        if net < -0.005 { WARN } else { TEXT },
                    );
                }
            });
    });
}

/// A painter clipped to one table cell.
fn clipped(p: &Painter, x: Rangef, row: Rect) -> Painter {
    p.with_clip_rect(Rect::from_x_y_ranges(x, row.y_range()).intersect(p.clip_rect()))
}

fn detail(ui: &Ui, rect: Rect, data: &AppData, fill: Option<&Fill>, palette: Palette) {
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(52.0);
    panel_title(&p, head, "Fill detail");
    let Some(f) = fill else {
        text(
            &p,
            inner.center(),
            Align2::CENTER_CENTER,
            "No fill selected.",
            theme::ui(13.0),
            MUTED,
        );
        return;
    };
    text(
        &p,
        pos2(head.right() - 14.0, head.center().y),
        Align2::RIGHT_CENTER,
        format!(
            "{} · {}",
            fmt::day_month(f.time, data.utc_offset_secs),
            fmt::hms(f.time, data.utc_offset_secs)
        ),
        theme::mono(12.0),
        MUTED,
    );

    let (l, r) = (inner.left() + 14.0, inner.right() - 14.0);
    let sell = f.side == Side::Sell;
    let side_color = if sell { palette.ask() } else { palette.bid() };
    let zano = f.total_zano();
    let mut y = inner.top() + 14.0;
    let row = |y: f32, label: &str, value: String| {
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
            pos2(r, y),
            Align2::RIGHT_CENTER,
            value,
            theme::mono(12.0),
            TEXT,
        );
    };

    // 1. The swap on Zano Trade.
    caps(
        &p,
        pos2(l, y + 6.0),
        Align2::LEFT_CENTER,
        &if f.level == 0 {
            format!(
                "1 · Zano Trade · someone's {} you took",
                if sell { "bid" } else { "ask" }
            )
        } else {
            format!(
                "1 · Zano Trade · your {} at level {}",
                if sell { "ask" } else { "bid" },
                f.level
            )
        },
    );
    y += 26.0;
    text(
        &p,
        pos2(l, y + 8.0),
        Align2::LEFT_CENTER,
        format!(
            "{} {} fUSD",
            if sell { "Sold" } else { "Bought" },
            fmt::num(f.amount, 2)
        ),
        theme::ui_semibold(16.0),
        side_color,
    );
    y += 28.0;
    text(
        &p,
        pos2(l, y + 6.0),
        Align2::LEFT_CENTER,
        format!(
            "{} {} ZANO at {}",
            if sell { "Received" } else { "Paid" },
            fmt::num(zano, 2),
            fmt::price(f.price)
        ),
        theme::mono(12.0),
        TEXT_2,
    );
    y += 28.0;
    row(y + 6.0, "Ionic swap", f.swap_tx.clone());
    y += 20.0;
    let needed = data.required_confirmations.max(1);
    bar(
        &p,
        Rect::from_min_max(pos2(l, y), pos2(r, y + 4.0)),
        f32::from(f.confirmations) / f32::from(needed),
        TEXT,
        CHIP,
    );
    y += 16.0;
    let confirmations = if f.confirmations < needed {
        format!("{} of {needed} confirmations", f.confirmations)
    } else {
        format!("Confirmed · {needed} of {needed}")
    };
    text(
        &p,
        pos2(l, y),
        Align2::LEFT_CENTER,
        confirmations,
        theme::ui(11.0),
        MUTED,
    );
    y += 18.0;
    hline(&p, inner.x_range(), y, LINE);
    y += 14.0;

    // 2. The hedge on the exchange.
    caps(
        &p,
        pos2(l, y + 6.0),
        Align2::LEFT_CENTER,
        "2 · Hedge · NonKYC.io ZANO/USDT",
    );
    y += 26.0;
    let partly = hedge_open(f) && f.hedge.hedged_zano > 0.0;
    if f.hedge.status == HedgeStatus::Unhedged || (hedge_open(f) && !partly) {
        text(
            &p,
            pos2(l, y + 8.0),
            Align2::LEFT_CENTER,
            "No exchange order",
            theme::ui_semibold(16.0),
            TEXT,
        );
        if hedge_open(f) {
            let (label, color) = hedge_chip(f.hedge.status);
            chip(
                &p,
                pos2(r, y + 8.0),
                Align2::RIGHT_CENTER,
                label,
                color,
                0.0,
            );
        }
        y += 26.0;
        let why = if hedge_open(f) {
            why_open(data, f)
        } else {
            "Hedging was switched off, so the ZANO from this fill stays in the wallet as exposure."
                .to_owned()
        };
        y += wrapped(&p, pos2(l, y), r - l, &why, theme::ui(12.0), MUTED);
    } else if f.hedge.status == HedgeStatus::Netted {
        text(
            &p,
            pos2(l, y + 8.0),
            Align2::LEFT_CENTER,
            "No exchange order",
            theme::ui_semibold(16.0),
            TEXT,
        );
        y += 26.0;
        y += wrapped(
            &p,
            pos2(l, y),
            r - l,
            &format!(
                "This fill stayed under the {} ZANO hedge threshold and was offset by an opposite fill, so nothing was sent to NonKYC.",
                fmt::trimmed(data.settings.hedge.threshold_zano, 2)
            ),
            theme::ui(12.0),
            MUTED,
        );
    } else {
        text(
            &p,
            pos2(l, y + 8.0),
            Align2::LEFT_CENTER,
            if partly {
                format!("{} ZANO", hedged_of(f))
            } else {
                format!(
                    "{} {} ZANO",
                    if sell { "Sell" } else { "Buy" },
                    fmt::num(zano, 2)
                )
            },
            theme::ui_semibold(16.0),
            TEXT,
        );
        let (label, color) = hedge_chip(f.hedge.status);
        chip(
            &p,
            pos2(r, y + 8.0),
            Align2::RIGHT_CENTER,
            label,
            color,
            0.0,
        );
        y += 28.0;
        text(
            &p,
            pos2(l, y + 6.0),
            Align2::LEFT_CENTER,
            format!(
                "{} {} USDT at {:.4}",
                if sell { "For" } else { "With" },
                fmt::num(
                    if partly { f.hedge.hedged_zano } else { zano } * f.hedge.price,
                    2
                ),
                f.hedge.price
            ),
            theme::mono(12.0),
            TEXT_2,
        );
        y += 22.0;
        let note = if partly {
            why_open(data, f)
        } else if f.hedge.status == HedgeStatus::Working {
            format!(
                "Limit order resting at the touch. It crosses to market after {} s.",
                fmt::num(data.settings.hedge.limit_wait_secs, 0)
            )
        } else {
            format!(
                "Filled {:.1} bps from the reference price.",
                f.hedge.slippage_bps
            )
        };
        y += wrapped(&p, pos2(l, y), r - l, &note, theme::ui(11.0), MUTED);
    }
    y += 14.0;
    hline(&p, inner.x_range(), y, LINE);
    y += 14.0;

    // 3. What it earned.
    caps(
        &p,
        pos2(l, y + 6.0),
        Align2::LEFT_CENTER,
        "3 · Result in USD",
    );
    y += 30.0;
    row(y, "Spread captured", fmt::signed(f.gross_usd, 2));
    y += 22.0;
    row(y, "Hedge slippage", fmt::cost(f.hedge.slippage_usd, 2));
    y += 22.0;
    row(y, "NonKYC fee", fmt::cost(f.hedge.fee_usd, 2));
    y += 22.0;
    row(y, "Network fee", fmt::cost(f.network_fee_usd, 2));
    y += 16.0;
    hline(&p, Rangef::new(l, r), y, LINE);
    y += 16.0;
    let net_label = if f.hedge.status == HedgeStatus::Working {
        "Net, estimated"
    } else {
        "Net"
    };
    text(
        &p,
        pos2(l, y),
        Align2::LEFT_CENTER,
        net_label,
        theme::ui_semibold(13.0),
        TEXT,
    );
    text(
        &p,
        pos2(r, y),
        Align2::RIGHT_CENTER,
        fmt::signed(f.net_usd(), 2),
        theme::mono_semibold(13.0),
        TEXT,
    );
}
