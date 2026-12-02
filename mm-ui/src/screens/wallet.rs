//! Wallet screen: what the wallet holds, its transactions, and the address to deposit to.

use egui::{
    pos2, vec2, Align2, Color32, CursorIcon, Rangef, Rect, Role, ScrollArea, Sense, Ui, UiBuilder,
    Vec2, WidgetInfo,
};
use qrcode::{Color, QrCode};

use crate::chrome::{stats_strip, Stat};
use crate::fmt;
use crate::layout::{table_columns, Col, Cut as _};
use crate::model::{AppData, WalletAsset, WalletTx};
use crate::theme::{self, *};
use crate::widgets::{button, caps, hline, panel, panel_title, text, wrapped, Btn};

const ROW_H: f32 = 34.0;
/// How long the copy button says "Copied", in seconds.
const COPIED_SHOWN: f64 = 2.0;

#[derive(Default)]
pub struct State {
    /// The QR code, with the address it was made for.
    qr: Option<(String, QrCode)>,
    /// When the address was last copied, in egui's clock.
    copied: Option<f64>,
}

pub fn show(ui: &mut Ui, rect: Rect, data: &AppData, state: &mut State) {
    let mut area = rect;
    stats_strip(ui, area.cut_top(STATS_H), &stats(data));

    let mut area = area.shrink(GAP);
    let deposit_rect = area.cut_right(if rect.width() < 1320.0 { 312.0 } else { 340.0 });
    area.cut_right(GAP);
    let assets = &data.wallet.assets;
    // Room for every asset up to four; more than that scroll.
    let rows = assets.len().clamp(2, 4) as f32;
    balances(ui, area.cut_top(52.0 + 32.0 + rows * ROW_H + 2.0), assets);
    area.cut_top(GAP);
    transactions(ui, area, data);
    deposit(ui, deposit_rect, data, state);
}

fn stats(data: &AppData) -> Vec<Stat> {
    let wallet = &data.wallet;
    let value: f64 = wallet.assets.iter().map(|a| a.total * a.usd_price).sum();
    let unpriced = wallet.assets.iter().filter(|a| a.usd_price <= 0.0).count();
    let asset = |ticker: &str| {
        wallet
            .assets
            .iter()
            .find(|a| a.ticker.eq_ignore_ascii_case(ticker))
    };
    let holding = |label: &'static str, ticker: &'static str| {
        let (total, spendable, decimals) =
            asset(ticker).map_or((0.0, 0.0, 2), |a| (a.total, a.spendable, a.decimals));
        Stat::new(
            label,
            fmt::num(total, decimals.into()),
            ticker,
            format!("{} can be spent now", fmt::num(spendable, decimals.into())),
        )
        .mono()
    };
    vec![
        Stat::new(
            "Wallet value",
            fmt::num(value, 2),
            "USD",
            match unpriced {
                0 => "At the reference price".to_owned(),
                1 => "Without 1 asset that has no price".to_owned(),
                n => format!("Without {n} assets that have no price"),
            },
        ),
        holding("ZANO", "ZANO"),
        holding("fUSD", "fUSD"),
        Stat::new(
            "Read up to block",
            fmt::num(wallet.height as f64, 0),
            "",
            data.connections.wallet.detail.clone(),
        ),
    ]
}

fn balances(ui: &mut Ui, rect: Rect, assets: &[WalletAsset]) {
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(52.0);
    let cols_head = inner.cut_top(32.0);
    panel_title(&p, head, "Balances");

    let c = table_columns(
        Rangef::new(inner.left() + 12.0, inner.right() - 12.0),
        12.0,
        &[
            Col::Flex(1.6),
            Col::Flex(1.0),
            Col::Flex(1.0),
            Col::Flex(1.0),
            Col::Flex(1.0),
        ],
    );
    let hy = cols_head.center().y;
    hline(&p, cols_head.x_range(), cols_head.bottom(), LINE);
    caps(&p, pos2(c[0].min, hy), Align2::LEFT_CENTER, "Asset");
    caps(&p, pos2(c[1].max, hy), Align2::RIGHT_CENTER, "Total");
    caps(&p, pos2(c[2].max, hy), Align2::RIGHT_CENTER, "Can be spent");
    caps(
        &p,
        pos2(c[3].max, hy),
        Align2::RIGHT_CENTER,
        "On its way in",
    );
    caps(&p, pos2(c[4].max, hy), Align2::RIGHT_CENTER, "Value · USD");

    if assets.is_empty() {
        text(
            &p,
            inner.center(),
            Align2::CENTER_CENTER,
            "The wallet opens once the Zano node is in sync.",
            theme::ui(13.0),
            MUTED,
        );
        return;
    }
    ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ScrollArea::vertical()
            .id_salt("balances")
            .auto_shrink(false)
            .show(ui, |ui| {
                for a in assets {
                    let (row, _) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::hover());
                    let p = ui.painter().clone();
                    let cy = row.center().y;
                    hline(&p, row.x_range(), row.bottom(), LINE_SOFT);
                    let ticker = text(
                        &p,
                        pos2(c[0].min, cy),
                        Align2::LEFT_CENTER,
                        &a.ticker,
                        theme::ui_semibold(13.0),
                        TEXT,
                    );
                    text(
                        &p.with_clip_rect(Rect::from_x_y_ranges(c[0], row.y_range())),
                        pos2(ticker.right() + 8.0, cy),
                        Align2::LEFT_CENTER,
                        &a.name,
                        theme::ui(12.0),
                        MUTED,
                    );
                    let decimals = usize::from(a.decimals);
                    let figure = |x: Rangef, value: String, color: Color32| {
                        text(
                            &p,
                            pos2(x.max, cy),
                            Align2::RIGHT_CENTER,
                            value,
                            theme::mono(12.0),
                            color,
                        );
                    };
                    figure(c[1], fmt::num(a.total, decimals), TEXT);
                    figure(
                        c[2],
                        fmt::num(a.spendable, decimals),
                        if a.spendable < a.total { TEXT_2 } else { TEXT },
                    );
                    if a.incoming > 0.0 {
                        figure(c[3], fmt::signed(a.incoming, decimals), WARN);
                    } else {
                        figure(c[3], "–".to_owned(), DIM);
                    }
                    if a.usd_price > 0.0 {
                        figure(c[4], fmt::num(a.total * a.usd_price, 2), TEXT);
                    } else {
                        figure(c[4], "no price".to_owned(), DIM);
                    }
                }
            });
    });
}

/// `1 Dec 19:47`.
fn date_time(unix: i64, utc_offset_secs: i32) -> String {
    format!(
        "{} {}",
        fmt::day_month(unix, utc_offset_secs),
        fmt::hm(unix, utc_offset_secs)
    )
}

/// `+32.2866 ZANO · −180.00 fUSD`.
fn changes(tx: &WalletTx) -> String {
    let parts: Vec<String> = tx
        .changes
        .iter()
        .map(|c| format!("{} {}", fmt::signed(c.amount, c.decimals.into()), c.ticker))
        .collect();
    parts.join("  ·  ")
}

/// The first and last characters of a transaction ID.
fn short(hash: &str) -> String {
    if hash.len() > 20 && hash.is_ascii() {
        format!("{}…{}", &hash[..10], &hash[hash.len() - 6..])
    } else {
        hash.to_owned()
    }
}

fn transactions(ui: &mut Ui, rect: Rect, data: &AppData) {
    let wallet = &data.wallet;
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(52.0);
    let cols_head = inner.cut_top(32.0);
    let foot = inner.cut_bottom(36.0);
    let body = inner;
    panel_title(&p, head, "Transactions");

    let c = table_columns(
        Rangef::new(body.left() + 12.0, body.right() - 12.0),
        12.0,
        &[
            Col::Px(96.0),
            Col::Px(124.0),
            Col::Flex(2.2),
            Col::Px(104.0),
            Col::Flex(1.0),
        ],
    );
    let hy = cols_head.center().y;
    hline(&p, cols_head.x_range(), cols_head.bottom(), LINE);
    caps(&p, pos2(c[0].min, hy), Align2::LEFT_CENTER, "Time");
    caps(&p, pos2(c[1].min, hy), Align2::LEFT_CENTER, "What");
    caps(
        &p,
        pos2(c[2].min, hy),
        Align2::LEFT_CENTER,
        "Change in the wallet",
    );
    caps(&p, pos2(c[3].min, hy), Align2::LEFT_CENTER, "Confirmations");
    caps(&p, pos2(c[4].max, hy), Align2::RIGHT_CENTER, "Transaction");

    hline(&p, foot.x_range(), foot.top() + 1.0, LINE);
    let shown = wallet.transactions.len();
    let count = if shown < wallet.transactions_total {
        format!(
            "The newest {shown} of {} transactions",
            wallet.transactions_total
        )
    } else {
        format!("{shown} transactions")
    };
    text(
        &p,
        pos2(foot.left() + 12.0, foot.center().y),
        Align2::LEFT_CENTER,
        count,
        theme::ui(12.0),
        MUTED,
    );
    text(
        &p,
        pos2(foot.right() - 12.0, foot.center().y),
        Align2::RIGHT_CENTER,
        "Select a transaction to open it in the Zano explorer",
        theme::ui(12.0),
        MUTED,
    );

    if wallet.transactions.is_empty() {
        text(
            &p,
            body.center(),
            Align2::CENTER_CENTER,
            "No transactions yet.",
            theme::ui(13.0),
            MUTED,
        );
        return;
    }

    let needed = u64::from(data.required_confirmations);
    ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ScrollArea::vertical()
            .id_salt("transactions")
            .auto_shrink(false)
            .show(ui, |ui| {
                for tx in &wallet.transactions {
                    let (row, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                    let time = date_time(tx.time, data.utc_offset_secs);
                    let change = changes(tx);
                    resp.widget_info(|| {
                        WidgetInfo::labeled(
                            Role::Link,
                            true,
                            format!("{time} {} {change}", tx.kind.label()),
                        )
                    });
                    if resp.clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                            "https://explorer.zano.org/transaction/{}",
                            tx.hash
                        )));
                    }

                    let p = ui.painter().clone();
                    let cy = row.center().y;
                    if resp.hovered() {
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
                        pos2(c[0].min, cy),
                        Align2::LEFT_CENTER,
                        time,
                        mono.clone(),
                        MUTED,
                    );
                    text(
                        &p,
                        pos2(c[1].min, cy),
                        Align2::LEFT_CENTER,
                        tx.kind.label(),
                        theme::ui_medium(12.0),
                        TEXT,
                    );
                    text(
                        &p.with_clip_rect(Rect::from_x_y_ranges(c[2], row.y_range())),
                        pos2(c[2].min, cy),
                        Align2::LEFT_CENTER,
                        change,
                        mono.clone(),
                        TEXT,
                    );
                    let (confirmations, tone) = match tx.confirmations {
                        None => ("Waiting".to_owned(), WARN),
                        Some(n) if n < needed => (format!("{n}/{needed}"), WARN),
                        Some(n) => (fmt::num(n as f64, 0), MUTED),
                    };
                    text(
                        &p,
                        pos2(c[3].min, cy),
                        Align2::LEFT_CENTER,
                        confirmations,
                        mono.clone(),
                        tone,
                    );
                    text(
                        &p,
                        pos2(c[4].max, cy),
                        Align2::RIGHT_CENTER,
                        short(&tx.hash),
                        mono,
                        TEXT_2,
                    );
                }
            });
    });
}

fn deposit(ui: &mut Ui, rect: Rect, data: &AppData, state: &mut State) {
    let p = ui.painter_at(rect);
    panel(&p, rect);
    let mut inner = rect.shrink(1.0);
    let head = inner.cut_top(52.0);
    panel_title(&p, head, "Deposit");
    let address = &data.wallet.address;
    if address.is_empty() {
        text(
            &p,
            inner.center(),
            Align2::CENTER_CENTER,
            "The wallet is not open yet.",
            theme::ui(13.0),
            MUTED,
        );
        return;
    }
    let (l, r) = (inner.left() + 14.0, inner.right() - 14.0);
    let mut y = inner.top() + 16.0;

    // The code is made once per address, not once per frame.
    if state
        .qr
        .as_ref()
        .is_none_or(|(made_for, _)| made_for != address)
    {
        state.qr = QrCode::new(address.as_bytes())
            .ok()
            .map(|code| (address.clone(), code));
    }
    if let Some((_, code)) = &state.qr {
        // Dark on white whatever the theme, with the blank margin scanners expect, on whole pixels so that
        // no module comes out wider than its neighbour.
        const MARGIN: usize = 4;
        let modules = code.width();
        let side = (r - l).min(inner.bottom() - y - 190.0).max(120.0);
        let module = (side / (modules + 2 * MARGIN) as f32).floor().max(1.0);
        let side = module * (modules + 2 * MARGIN) as f32;
        let square = Rect::from_min_size(
            pos2((inner.center().x - side / 2.0).round(), y.round()),
            vec2(side, side),
        );
        p.rect_filled(square, 4.0, Color32::WHITE);
        let origin = square.min + vec2(module, module) * MARGIN as f32;
        for (i, color) in code.to_colors().into_iter().enumerate() {
            if color == Color::Dark {
                let at = origin + vec2((i % modules) as f32, (i / modules) as f32) * module;
                p.rect_filled(
                    Rect::from_min_size(at, vec2(module, module)),
                    0.0,
                    Color32::BLACK,
                );
            }
        }
        ui.interact(square, ui.scope_id().with("address-qr"), Sense::hover())
            .widget_info(|| {
                WidgetInfo::labeled(Role::Image, true, "QR code of the wallet's address")
            });
        y = square.bottom() + 18.0;
    }

    caps(&p, pos2(l, y), Align2::LEFT_CENTER, "Your Zano address");
    y += 14.0;
    y += wrapped(&p, pos2(l, y), r - l, address, theme::mono(12.0), TEXT);
    if let Some(alias) = &data.alias.name {
        y += 8.0;
        text(
            &p,
            pos2(l, y + 6.0),
            Align2::LEFT_CENTER,
            format!("or its alias  @{alias}"),
            theme::mono(12.0),
            TEXT_2,
        );
        y += 14.0;
    }
    y += 14.0;

    let now = ui.input(|i| i.time);
    let copied = state.copied.is_some_and(|at| now - at < COPIED_SHOWN);
    let copy = Rect::from_min_size(pos2(l, y), vec2(r - l, 34.0));
    let label = if copied { "Copied" } else { "Copy address" };
    if button(
        ui,
        copy,
        "copy-address",
        label,
        Btn::Secondary,
        theme::ui_medium(12.0),
    )
    .clicked()
    {
        ui.ctx().copy_text(address.clone());
        state.copied = Some(now);
    }
    if copied {
        ui.ctx().request_repaint_after_secs(COPIED_SHOWN as f32); // to turn the label back
    }
    y += 34.0 + 14.0;
    wrapped(
        &p,
        pos2(l, y),
        r - l,
        &format!(
            "Send ZANO or fUSD here from another wallet or an exchange. A deposit shows up within a \
             minute or two and can be spent after {} confirmations.",
            data.required_confirmations
        ),
        theme::ui(12.0),
        MUTED,
    );
}
