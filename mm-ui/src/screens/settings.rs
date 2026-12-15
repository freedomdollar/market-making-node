//! Settings screen: wallet and Zano Trade connection, quoting levels,
//! hedging on a centralized exchange, and risk limits.
//!
//! The screen edits a private copy of the settings. Nothing reaches the
//! engine until the user presses "Save and apply".

use egui::{
    layers::ShapeIdx, pos2, vec2, Align2, CursorIcon, Painter, Rangef, Rect, Role, ScrollArea,
    Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo,
};

use crate::chrome::conn_color;
use crate::fmt;
use crate::layout::{columns, table_columns, Col, Cut as _, Flow};
use crate::model::{
    AppData, ConnState, Connection, Exchange, HedgeMarket, HedgeOrderType, QuoteLevel,
    ReferenceSource, Settings,
};
use crate::theme::{self, *};
use crate::widgets::{
    button, caps, combo, dot, field_label, hline, num_field, panel_title, secret_field, segmented,
    switch, text, text_field, text_width, wrapped, x_button, Btn, SWITCH_SIZE,
};
use crate::UiAction;

const FIELD_ROW_H: f32 = 22.0 + FIELD_H;
const CARD_PAD: f32 = 14.0;
/// Space between two rows of fields.
const ROW_GAP: f32 = 10.0;
const MAX_LEVELS: usize = 5;

#[derive(Default)]
pub struct State {
    draft: Option<Settings>,
    /// The alias being typed into the registration form.
    alias: String,
    /// The exchange API key and secret while each is being replaced: what has been typed so far.
    api_key: Option<String>,
    api_secret: Option<String>,
}

pub fn show(
    ui: &mut Ui,
    rect: Rect,
    data: &AppData,
    state: &mut State,
    actions: &mut Vec<UiAction>,
) {
    let State {
        draft,
        alias,
        api_key,
        api_secret,
    } = state;
    let credentials = (api_key, api_secret);
    let draft = draft.get_or_insert_with(|| data.settings.clone());
    let mut area = rect;
    let save_bar = area.cut_bottom(60.0);

    ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
        ScrollArea::vertical()
            .id_salt("settings")
            .auto_shrink(false)
            .show(ui, |ui| {
                let origin = ui.cursor().min;
                let width = ui.available_width();
                let bottom = content(ui, origin, width, data, draft, alias, credentials, actions);
                ui.allocate_rect(
                    Rect::from_min_max(origin, pos2(origin.x + width, bottom)),
                    Sense::hover(),
                );
            });
    });

    // Save bar. It stays put while the cards scroll.
    let dirty = *draft != data.settings;
    let p = ui.painter_at(save_bar);
    p.rect_filled(save_bar, 0.0, BAR);
    hline(&p, save_bar.x_range(), save_bar.top() + 1.0, LINE);
    let cy = save_bar.center().y;
    let (message, color) = if dirty {
        (
            format!(
                "Unsaved changes. Applying cancels and replaces your {} open orders at the next requote.",
                data.market.orders.len()
            ),
            WARN,
        )
    } else {
        ("All changes saved.".to_owned(), MUTED)
    };
    text(
        &p,
        pos2(save_bar.left() + 16.0, cy),
        Align2::LEFT_CENTER,
        message,
        theme::ui(13.0),
        color,
    );

    let save = Rect::from_min_size(
        pos2(save_bar.right() - 16.0 - 140.0, cy - 18.0),
        vec2(140.0, 36.0),
    );
    let discard = Rect::from_min_size(pos2(save.left() - 8.0 - 92.0, cy - 18.0), vec2(92.0, 36.0));
    let save_kind = if dirty { Btn::Primary } else { Btn::Quiet };
    if button(
        ui,
        save,
        "save",
        "Save and apply",
        save_kind,
        theme::ui_semibold(13.0),
    )
    .clicked()
        && dirty
    {
        actions.push(UiAction::SaveSettings(draft.clone()));
    }
    if button(
        ui,
        discard,
        "discard",
        "Discard",
        Btn::Secondary,
        theme::ui_medium(13.0),
    )
    .clicked()
    {
        *draft = data.settings.clone();
    }
}

/// Lays out the title and the three columns of cards. Returns the bottom y.
#[allow(clippy::too_many_arguments)] // where to draw, what to draw, and the three forms' own state
fn content(
    ui: &mut Ui,
    origin: egui::Pos2,
    width: f32,
    data: &AppData,
    s: &mut Settings,
    alias: &mut String,
    credentials: Credentials,
    actions: &mut Vec<UiAction>,
) -> f32 {
    let p = ui.painter().clone();
    let (l, r) = (origin.x + 16.0, origin.x + width - 16.0);
    let mut y = origin.y + 12.0;
    let title = text(
        &p,
        pos2(l, y + 12.0),
        Align2::LEFT_CENTER,
        "Settings",
        theme::heading(20.0),
        TEXT,
    );
    text(
        &p,
        pos2(title.right() + 16.0, y + 14.0),
        Align2::LEFT_CENTER,
        "Quote both sides of fUSD / ZANO on trade.zano.org and hedge fills on a centralized exchange.",
        theme::ui(13.0),
        MUTED,
    );
    y += 36.0;

    // Three columns when there is room, two otherwise.
    let across = Rect::from_min_max(pos2(l, y), pos2(r, y));
    let bottom = if width >= 1320.0 {
        let cols = columns(across, 3, GAP);
        let left = wallet_card(ui, cols[0].x_range(), y, data, s, alias, actions);
        let left = risk_card(ui, cols[0].x_range(), left + GAP, s);
        let middle = quoting_card(ui, cols[1].x_range(), y, data, s);
        let middle = taking_card(ui, cols[1].x_range(), middle + GAP, s);
        let right = hedging_card(ui, cols[2].x_range(), y, data, s, credentials, actions);
        left.max(middle).max(right)
    } else {
        let cols = columns(across, 2, GAP);
        let left = wallet_card(ui, cols[0].x_range(), y, data, s, alias, actions);
        let left = hedging_card(
            ui,
            cols[0].x_range(),
            left + GAP,
            data,
            s,
            credentials,
            actions,
        );
        let right = quoting_card(ui, cols[1].x_range(), y, data, s);
        let right = taking_card(ui, cols[1].x_range(), right + GAP, s);
        let right = risk_card(ui, cols[1].x_range(), right + GAP, s);
        left.max(right)
    };
    bottom + 12.0
}

// --- Card scaffolding -------------------------------------------------------

/// Reserve the card background and draw its title. The background is filled in
/// by [`card_end`] once the content height is known.
fn card_begin(ui: &Ui, x: Rangef, top: f32, title: &str) -> (ShapeIdx, Flow, Rect) {
    let p = ui.painter();
    let bg = p.add(Shape::Noop);
    let header = Rect::from_x_y_ranges(x, top..=top + 44.0);
    panel_title(p, header.shrink2(vec2(1.0, 0.0)), title);
    let flow = Flow::new(
        x.min + CARD_PAD,
        x.max - CARD_PAD,
        header.bottom() + CARD_PAD,
    );
    (bg, flow, header)
}

fn card_end(ui: &Ui, bg: ShapeIdx, x: Rangef, top: f32, flow: &Flow) -> f32 {
    let bottom = flow.y + CARD_PAD;
    ui.painter().set(
        bg,
        egui::epaint::RectShape::new(
            Rect::from_x_y_ranges(x, top..=bottom),
            PANEL_RADIUS,
            PANEL,
            Stroke::new(1.0, LINE),
            StrokeKind::Inside,
        ),
    );
    bottom
}

fn divider(p: &Painter, f: &mut Flow) {
    f.gap(CARD_PAD);
    hline(p, Rangef::new(f.left, f.right), f.y, LINE);
    f.gap(CARD_PAD);
}

fn two_up(row: Rect) -> (Rect, Rect) {
    let cells = columns(row, 2, 12.0);
    (cells[0], cells[1])
}

/// Draw the label of a field cell and return the rect for its control.
fn labeled(p: &Painter, cell: Rect, label: &str) -> Rect {
    field_label(
        &p.with_clip_rect(cell.intersect(p.clip_rect())),
        cell.min,
        label,
    );
    Rect::from_min_max(pos2(cell.left(), cell.bottom() - FIELD_H), cell.max)
}

fn number(ui: &mut Ui, cell: Rect, label: &str, salt: &str, value: &mut f64, decimals: usize) {
    let control = labeled(ui.painter(), cell, label);
    num_field(ui, control, salt, value, decimals);
}

fn toggle_row(ui: &Ui, row: Rect, salt: &str, label: &str, hint: &str, on: &mut bool) {
    let p = ui.painter();
    let cy = row.center().y;
    let t = text(
        p,
        pos2(row.left(), cy),
        Align2::LEFT_CENTER,
        label,
        theme::ui(13.0),
        TEXT,
    );
    if !hint.is_empty() {
        text(
            p,
            pos2(t.right() + 6.0, cy),
            Align2::LEFT_CENTER,
            hint,
            theme::ui(13.0),
            MUTED,
        );
    }
    let sw = Rect::from_min_size(
        pos2(row.right() - SWITCH_SIZE.x, cy - SWITCH_SIZE.y / 2.0),
        SWITCH_SIZE,
    );
    switch(ui, sw, salt, on, label);
    let state = if *on { "On" } else { "Off" };
    text(
        p,
        pos2(sw.left() - 8.0, cy),
        Align2::RIGHT_CENTER,
        state,
        theme::ui(12.0),
        MUTED,
    );
}

fn conn_title(conn: &Connection) -> &'static str {
    match conn.state {
        ConnState::Connected => "Connected",
        ConnState::Connecting => "Connecting",
        ConnState::Down => "Not connected",
    }
}

fn status_line(p: &Painter, left_center: egui::Pos2, conn: &Connection, detail: &str) {
    dot(
        p,
        pos2(left_center.x + 3.0, left_center.y),
        3.0,
        conn_color(conn),
    );
    let line = if detail.is_empty() || conn.state != ConnState::Connected {
        conn_title(conn).to_owned()
    } else {
        format!("{} · {detail}", conn_title(conn))
    };
    text(
        p,
        pos2(left_center.x + 12.0, left_center.y),
        Align2::LEFT_CENTER,
        line,
        theme::ui(11.0),
        MUTED,
    );
}

fn info_box(p: &Painter, rect: Rect) {
    p.rect(
        rect,
        CONTROL_RADIUS,
        BAR,
        Stroke::new(1.0, LINE),
        StrokeKind::Inside,
    );
}

fn masked(p: &Painter, rect: Rect, s: &str) {
    p.rect(
        rect,
        CONTROL_RADIUS,
        GROUND,
        Stroke::new(1.0, LINE_STRONG),
        StrokeKind::Inside,
    );
    text(
        &p.with_clip_rect(rect.shrink2(vec2(10.0, 0.0))),
        pos2(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        s,
        theme::mono(13.0),
        MUTED,
    );
}

// --- Cards ------------------------------------------------------------------

fn wallet_card(
    ui: &mut Ui,
    x: Rangef,
    top: f32,
    data: &AppData,
    s: &mut Settings,
    alias: &mut String,
    actions: &mut Vec<UiAction>,
) -> f32 {
    let (bg, mut f, _) = card_begin(ui, x, top, "Zano wallet and Zano Trade");
    let p = ui.painter().clone();

    let mut control = labeled(&p, f.row(FIELD_ROW_H), "Zano node address");
    let test = control.cut_right(64.0);
    control.cut_right(8.0);
    text_field(ui, control, "node-url", &mut s.node_url);
    if button(
        ui,
        test,
        "test-node",
        "Test",
        Btn::Secondary,
        theme::ui_medium(13.0),
    )
    .clicked()
    {
        actions.push(UiAction::TestNode(s.node_url.clone()));
    }
    let line = f.row(24.0);
    let wallet = &data.connections.wallet;
    status_line(
        &p,
        line.left_center(),
        wallet,
        &format!("wallet {} · {}", data.market.wallet_address, wallet.detail),
    );
    f.gap(ROW_GAP - 4.0);

    let control = labeled(&p, f.row(FIELD_ROW_H), "Zano Trade address");
    text_field(ui, control, "trade-endpoint", &mut s.trade_endpoint);
    let line = f.row(24.0);
    status_line(
        &p,
        line.left_center(),
        &data.connections.dex,
        &data.connections.dex.detail,
    );
    f.gap(ROW_GAP - 4.0);
    alias_rows(ui, &mut f, data, alias, actions);
    f.gap(CARD_PAD - 4.0);

    // The market is fixed, so it is shown rather than edited.
    let market = f.row(92.0);
    info_box(&p, market);
    let (l, r) = (market.left() + 12.0, market.right() - 12.0);
    text(
        &p,
        pos2(l, market.top() + 20.0),
        Align2::LEFT_CENTER,
        "Market",
        theme::ui(12.0),
        MUTED,
    );
    text(
        &p,
        pos2(r, market.top() + 20.0),
        Align2::RIGHT_CENTER,
        "fUSD / ZANO",
        theme::ui_semibold(13.0),
        TEXT,
    );
    text(
        &p,
        pos2(l, market.top() + 44.0),
        Align2::LEFT_CENTER,
        "fUSD asset ID",
        theme::ui(12.0),
        MUTED,
    );
    let id = &data.fusd_asset_id;
    let short = if id.len() > 16 && id.is_ascii() {
        format!("{}…{}", &id[..8], &id[id.len() - 8..])
    } else {
        id.clone()
    };
    text(
        &p,
        pos2(r, market.top() + 44.0),
        Align2::RIGHT_CENTER,
        short,
        theme::mono(12.0),
        TEXT,
    );

    let link_label = "Check this ID on the Zano explorer";
    let link_w = text_width(&p, link_label, theme::ui(12.0));
    let link = Rect::from_min_max(
        pos2(r - link_w, market.top() + 58.0),
        pos2(r, market.top() + 82.0),
    );
    let resp = ui
        .interact(link, ui.scope_id().with("explorer-link"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, link_label));
    let color = if resp.hovered() || resp.has_focus() {
        TEXT
    } else {
        MUTED
    };
    let drawn = text(
        &p,
        link.right_center(),
        Align2::RIGHT_CENTER,
        link_label,
        theme::ui(12.0),
        color,
    );
    hline(&p, drawn.x_range(), drawn.bottom() + 1.0, color);
    if resp.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
            "https://explorer.zano.org/assets?asset_id={id}"
        )));
    }

    card_end(ui, bg, x, top, &f)
}

/// The wallet's alias, or, while it has none, the form to register one: type a name, check it, then confirm
/// the price shown on the register button.
fn alias_rows(
    ui: &mut Ui,
    f: &mut Flow,
    data: &AppData,
    typed: &mut String,
    actions: &mut Vec<UiAction>,
) {
    let p = ui.painter().clone();
    if let Some(name) = &data.alias.name {
        let row = f.row(24.0);
        text(
            &p,
            row.left_center(),
            Align2::LEFT_CENTER,
            "Alias",
            theme::ui(12.0),
            MUTED,
        );
        text(
            &p,
            row.right_center(),
            Align2::RIGHT_CENTER,
            format!("@{name}"),
            theme::mono(12.0),
            TEXT,
        );
        return;
    }

    let mut control = labeled(&p, f.row(FIELD_ROW_H), "Alias for this wallet");
    let check = control.cut_right(64.0);
    control.cut_right(8.0);
    text_field(ui, control, "alias", typed);
    if button(
        ui,
        check,
        "alias-check",
        "Check",
        Btn::Secondary,
        theme::ui_medium(13.0),
    )
    .clicked()
    {
        actions.push(UiAction::CheckAlias(typed.clone()));
    }
    f.gap(8.0);

    // A check answers for one name only. Once the field says something else it no longer applies.
    let checked = data
        .alias
        .check
        .as_ref()
        .filter(|check| check.name == *typed);
    let busy = !data.alias.status.is_empty();
    let (note, color) = match checked {
        _ if busy => (data.alias.status.clone(), WARN),
        Some(check) => match &check.problem {
            Some(problem) => (
                format!("@{} cannot be registered: {problem}.", check.name),
                WARN,
            ),
            None => (
                format!(
                    "@{} is free. Registering it costs {} ZANO and cannot be undone.",
                    check.name,
                    fmt::num(check.cost_zano, 2)
                ),
                TEXT_2,
            ),
        },
        None => (
            "Zano Trade only accepts wallets with an alias. Use 6 or more of a-z, 0-9, - and . then check the name to see its price."
                .to_owned(),
            MUTED,
        ),
    };
    let h = wrapped(
        &p,
        pos2(f.left, f.y),
        f.width(),
        &note,
        theme::ui(11.0),
        color,
    );
    f.gap(h);

    if let Some(check) = checked.filter(|check| check.problem.is_none() && !busy) {
        f.gap(10.0);
        let label = format!("Register for {} ZANO", fmt::num(check.cost_zano, 2));
        let font = theme::ui_semibold(13.0);
        let width = text_width(&p, &label, font.clone()) + 28.0;
        let rect = Rect::from_min_size(f.row(FIELD_H).min, vec2(width, FIELD_H));
        if button(ui, rect, "alias-register", &label, Btn::Primary, font).clicked() {
            actions.push(UiAction::RegisterAlias(check.name.clone()));
        }
    }
}

fn taking_card(ui: &mut Ui, x: Rangef, top: f32, s: &mut Settings) -> f32 {
    let (bg, mut f, header) = card_begin(ui, x, top, "Market taking");
    let p = ui.painter().clone();
    let taking = &mut s.taking;

    let cy = header.center().y;
    let sw = Rect::from_min_size(
        pos2(
            header.right() - CARD_PAD - SWITCH_SIZE.x,
            cy - SWITCH_SIZE.y / 2.0,
        ),
        SWITCH_SIZE,
    );
    switch(
        ui,
        sw,
        "taking-enabled",
        &mut taking.enabled,
        "Take orders priced better than fair value",
    );
    let state = if taking.enabled { "On" } else { "Off" };
    text(
        &p,
        pos2(sw.left() - 8.0, cy),
        Align2::RIGHT_CENTER,
        state,
        theme::ui(12.0),
        MUTED,
    );

    let (a, b) = two_up(f.row(FIELD_ROW_H));
    number(
        ui,
        a,
        "Take if better than fair by, %",
        "take-edge",
        &mut taking.min_edge_pct,
        2,
    );
    number(
        ui,
        b,
        "Most per take, fUSD",
        "take-size",
        &mut taking.max_fusd,
        2,
    );
    f.gap(8.0);
    let h = wrapped(
        &p,
        pos2(f.left, f.y),
        f.width(),
        "Proposes a swap to the owner of an order priced better than fair value, one at a time, and withdraws it when the order goes or the price stops being good. Most owners approve by hand, so many takes never settle. Withdrawing cancels the proposal on Zano Trade; an owner who had already fetched it can still complete it.",
        theme::ui(11.0),
        MUTED,
    );
    f.gap(h + CARD_PAD - 4.0);

    card_end(ui, bg, x, top, &f)
}

fn risk_card(ui: &mut Ui, x: Rangef, top: f32, s: &mut Settings) -> f32 {
    let (bg, mut f, _) = card_begin(ui, x, top, "Risk limits");
    let risk = &mut s.risk;

    let (a, b) = two_up(f.row(FIELD_ROW_H));
    number(
        ui,
        a,
        "Most ZANO in open bids",
        "max-zano",
        &mut risk.max_zano_in_bids,
        0,
    );
    number(
        ui,
        b,
        "Most fUSD in open asks",
        "max-fusd",
        &mut risk.max_fusd_in_asks,
        0,
    );
    f.gap(ROW_GAP);
    let (a, b) = two_up(f.row(FIELD_ROW_H));
    number(
        ui,
        a,
        "Pause above unhedged, ZANO",
        "pause-delta",
        &mut risk.pause_unhedged_zano,
        0,
    );
    number(
        ui,
        b,
        "Pause if reference is older than, s",
        "stale",
        &mut risk.stale_reference_secs,
        0,
    );
    f.gap(ROW_GAP);
    let (a, b) = two_up(f.row(FIELD_ROW_H));
    number(
        ui,
        a,
        "Pause if fUSD is off 1 USD by, %",
        "peg-dev",
        &mut risk.peg_deviation_pct,
        1,
    );
    number(
        ui,
        b,
        "Warn below USDT on exchange",
        "min-usdt",
        &mut risk.min_usdt_warning,
        0,
    );
    f.gap(ROW_GAP);
    let (a, b) = two_up(f.row(FIELD_ROW_H));
    number(
        ui,
        a,
        "Pause after swaps in an hour",
        "max-fills",
        &mut risk.max_fills_per_hour,
        0,
    );
    number(
        ui,
        b,
        "Pause after failed hedges in an hour",
        "max-hedge-fails",
        &mut risk.max_hedge_failures_per_hour,
        0,
    );
    f.gap(ROW_GAP);
    let (a, _) = two_up(f.row(FIELD_ROW_H));
    number(
        ui,
        a,
        "Pause for the day after a loss of, USD",
        "max-daily-loss",
        &mut risk.max_daily_loss_usd,
        0,
    );
    f.gap(CARD_PAD - 4.0);

    toggle_row(
        ui,
        f.row(36.0),
        "cancel-on-quit",
        "Cancel all orders when the app quits",
        "",
        &mut risk.cancel_on_quit,
    );
    toggle_row(
        ui,
        f.row(36.0),
        "notify",
        "Desktop alert when a hedge fails",
        "",
        &mut risk.notify_hedge_failure,
    );
    f.gap(-6.0);

    card_end(ui, bg, x, top, &f)
}

fn quoting_card(ui: &mut Ui, x: Rangef, top: f32, data: &AppData, s: &mut Settings) -> f32 {
    let (bg, mut f, _) = card_begin(ui, x, top, "Quoting");
    let p = ui.painter().clone();

    let (a, b) = two_up(f.row(FIELD_ROW_H));
    let control = labeled(&p, a, "Reference price");
    combo(ui, control, "reference", s.reference.label(), |ui| {
        for source in ReferenceSource::ALL {
            ui.selectable_value(&mut s.reference, source, source.label());
        }
    });
    number(
        ui,
        b,
        "Value of 1 fUSD, USD",
        "fusd-value",
        &mut s.fusd_value_usd,
        4,
    );
    f.gap(8.0);

    // fUSD is priced at what it trades for on NonKYC; the value above counts it only where that is not known.
    let (reference, fair) = (data.market.reference_price, data.market.fair_price);
    let rule = match s.reference {
        ReferenceSource::ExchangeMid => {
            "Fair fUSD/ZANO is fUSD's price on NonKYC divided by the reference price"
        }
        ReferenceSource::DexMid => "Fair fUSD/ZANO is Zano Trade's own mid price",
        ReferenceSource::Manual => "A manual price cannot be set yet, so nothing is quoted",
    };
    let note = if s.reference == ReferenceSource::ExchangeMid && reference > 0.0 && fair > 0.0 {
        format!(
            "{rule}. Now: {:.4} / {:.4} = {}",
            fair * reference,
            reference,
            fmt::price(fair)
        )
    } else {
        format!("{rule}.")
    };
    let h = wrapped(
        &p,
        pos2(f.left, f.y),
        f.width(),
        &note,
        theme::ui(11.0),
        MUTED,
    );
    f.gap(h);

    divider(&p, &mut f);
    f.gap(-8.0);
    toggle_row(
        ui,
        f.row(36.0),
        "quote-bids",
        "Quote bids",
        "· buy fUSD with ZANO",
        &mut s.quote_bids,
    );
    toggle_row(
        ui,
        f.row(36.0),
        "quote-asks",
        "Quote asks",
        "· sell fUSD for ZANO",
        &mut s.quote_asks,
    );
    f.gap(-8.0);
    divider(&p, &mut f);

    // Levels.
    let heading = f.row(20.0);
    text(
        &p,
        heading.left_center(),
        Align2::LEFT_CENTER,
        "Levels, each side",
        theme::ui_semibold(13.0),
        TEXT,
    );
    text(
        &p,
        heading.right_center(),
        Align2::RIGHT_CENTER,
        "Offsets are measured from fair value",
        theme::ui(11.0),
        MUTED,
    );
    f.gap(6.0);
    let cols = table_columns(
        Rangef::new(f.left, f.right),
        8.0,
        &[
            Col::Px(22.0),
            Col::Flex(1.0),
            Col::Flex(1.0),
            Col::Flex(1.5),
            Col::Px(28.0),
        ],
    );
    let head = f.row(22.0);
    caps(
        &p,
        pos2(cols[1].min, head.center().y),
        Align2::LEFT_CENTER,
        "Offset · %",
    );
    caps(
        &p,
        pos2(cols[2].min, head.center().y),
        Align2::LEFT_CENTER,
        "Size · fUSD",
    );
    caps(
        &p,
        pos2(cols[3].max, head.center().y),
        Align2::RIGHT_CENTER,
        "Bid / ask now",
    );

    let mut remove = None;
    let can_remove = s.levels.len() > 1;
    for (i, level) in s.levels.iter_mut().enumerate() {
        let row = f.row(FIELD_H);
        f.gap(6.0);
        let cy = row.center().y;
        let name = format!("L{}", i + 1);
        text(
            &p,
            pos2(cols[0].min, cy),
            Align2::LEFT_CENTER,
            &name,
            theme::mono(12.0),
            MUTED,
        );
        let cell = |c: Rangef| Rect::from_x_y_ranges(c, row.y_range());
        num_field(
            ui,
            cell(cols[1]),
            ("level-offset", i),
            &mut level.offset_pct,
            2,
        );
        num_field(ui, cell(cols[2]), ("level-size", i), &mut level.size, 0);
        text(
            &p,
            pos2(cols[3].max, cy),
            Align2::RIGHT_CENTER,
            format!(
                "{} / {}",
                fmt::price(fair * (1.0 - level.offset_pct / 100.0)),
                fmt::price(fair * (1.0 + level.offset_pct / 100.0))
            ),
            theme::mono(11.0),
            TEXT_2,
        );
        if can_remove {
            let rect = Rect::from_center_size(pos2(cols[4].center(), cy), vec2(28.0, 28.0));
            if x_button(ui, rect, ("level-remove", i), &format!("Remove {name}")).clicked() {
                remove = Some(i);
            }
        }
    }
    if let Some(i) = remove {
        s.levels.remove(i);
    }

    let row = f.row(32.0);
    if s.levels.len() < MAX_LEVELS {
        let add = Rect::from_min_size(row.min, vec2(96.0, 32.0));
        if button(
            ui,
            add,
            "level-add",
            "Add level",
            Btn::Secondary,
            theme::ui_medium(12.0),
        )
        .clicked()
        {
            let last = s.levels.last().copied().unwrap_or(QuoteLevel {
                offset_pct: 0.0,
                size: 500.0,
            });
            s.levels.push(QuoteLevel {
                offset_pct: last.offset_pct + 0.5,
                size: last.size,
            });
        }
    }
    let per_side: f64 = s.levels.iter().map(|l| l.size).sum();
    let reserve: f64 = s
        .levels
        .iter()
        .map(|l| l.size * fair * (1.0 - l.offset_pct / 100.0))
        .sum();
    text(
        &p,
        row.right_center(),
        Align2::RIGHT_CENTER,
        format!(
            "{} fUSD per side · ≈ {} ZANO in bids",
            fmt::num(per_side, 0),
            fmt::num(reserve, 0)
        ),
        theme::mono(11.0),
        MUTED,
    );

    divider(&p, &mut f);
    let (a, b) = two_up(f.row(FIELD_ROW_H));
    number(
        ui,
        a,
        "Requote when fair moves by, %",
        "requote-move",
        &mut s.requote_move_pct,
        2,
    );
    number(
        ui,
        b,
        "Shortest time between requotes, s",
        "requote-gap",
        &mut s.min_requote_secs,
        0,
    );

    divider(&p, &mut f);
    f.gap(-8.0);
    toggle_row(
        ui,
        f.row(36.0),
        "skew",
        "Lean quotes toward the 50 / 50 inventory target",
        "",
        &mut s.skew_enabled,
    );
    f.gap(6.0);
    let (a, _) = two_up(f.row(FIELD_ROW_H));
    number(ui, a, "Largest lean, %", "max-skew", &mut s.max_skew_pct, 2);

    card_end(ui, bg, x, top, &f)
}

/// The API key and secret being typed, each None unless it is being replaced.
type Credentials<'a> = (&'a mut Option<String>, &'a mut Option<String>);

/// One exchange credential. Normally a masked read-out with a "Replace" button; after that button, a field that
/// shows dots for what is typed and a "Save" button. Returns what was saved. Saving nothing changes nothing.
fn credential_row(
    ui: &mut Ui,
    f: &mut Flow,
    label: &str,
    salt: &str,
    shown: &str,
    entry: &mut Option<String>,
) -> Option<String> {
    let p = ui.painter().clone();
    let mut control = labeled(&p, f.row(FIELD_ROW_H), label);
    let action = control.cut_right(76.0);
    control.cut_right(8.0);
    let replacing = entry.is_some();
    match entry {
        Some(typed) => {
            secret_field(ui, control, (salt, "input"), typed);
        }
        None => masked(&p, control, shown),
    }
    let (caption, kind) = if replacing {
        ("Save", Btn::Primary)
    } else {
        ("Replace", Btn::Secondary)
    };
    if !button(
        ui,
        action,
        (salt, "button"),
        caption,
        kind,
        theme::ui_medium(13.0),
    )
    .clicked()
    {
        return None;
    }
    if !replacing {
        *entry = Some(String::new());
        return None;
    }
    let typed = entry.take()?.trim().to_owned();
    (!typed.is_empty()).then_some(typed)
}

fn hedging_card(
    ui: &mut Ui,
    x: Rangef,
    top: f32,
    data: &AppData,
    s: &mut Settings,
    credentials: Credentials,
    actions: &mut Vec<UiAction>,
) -> f32 {
    let (bg, mut f, header) = card_begin(ui, x, top, "Hedging on an exchange");
    let p = ui.painter().clone();
    let hedge = &mut s.hedge;

    // The master switch lives in the card header.
    let cy = header.center().y;
    let sw = Rect::from_min_size(
        pos2(
            header.right() - CARD_PAD - SWITCH_SIZE.x,
            cy - SWITCH_SIZE.y / 2.0,
        ),
        SWITCH_SIZE,
    );
    switch(
        ui,
        sw,
        "hedge-enabled",
        &mut hedge.enabled,
        "Hedge fills on an exchange",
    );
    let state = if hedge.enabled { "On" } else { "Off" };
    text(
        &p,
        pos2(sw.left() - 8.0, cy),
        Align2::RIGHT_CENTER,
        state,
        theme::ui(12.0),
        MUTED,
    );

    let (a, b) = two_up(f.row(FIELD_ROW_H));
    let control = labeled(&p, a, "Exchange");
    combo(ui, control, "exchange", hedge.exchange.label(), |ui| {
        for exchange in Exchange::ALL {
            ui.selectable_value(&mut hedge.exchange, exchange, exchange.label());
        }
    });
    let control = labeled(&p, b, "Hedge market");
    combo(ui, control, "hedge-market", hedge.market.label(), |ui| {
        for market in HedgeMarket::ALL {
            ui.selectable_value(&mut hedge.market, market, market.label());
        }
    });
    f.gap(ROW_GAP);

    // What is stored is never shown, only whether there is something and the key's last characters.
    let (api_key, api_secret) = credentials;
    let key_shown = if data.api_key_hint.is_empty() {
        "not set".to_owned()
    } else {
        format!("•••••••••••••••• {}", data.api_key_hint)
    };
    if let Some(key) = credential_row(ui, &mut f, "API key", "api-key", &key_shown, api_key) {
        actions.push(UiAction::SetApiKey(key));
    }
    f.gap(ROW_GAP);
    let secret_shown = if data.api_secret_set {
        "••••••••••••••••••••••••"
    } else {
        "not set"
    };
    if let Some(secret) = credential_row(
        ui,
        &mut f,
        "API secret",
        "api-secret",
        secret_shown,
        api_secret,
    ) {
        actions.push(UiAction::SetApiSecret(secret));
    }
    f.gap(8.0);
    let h = wrapped(
        &p,
        pos2(f.left, f.y),
        f.width(),
        "Kept in the app's config file, which only your user can read. Use a key that can trade and cannot withdraw.",
        theme::ui(11.0),
        MUTED,
    );
    f.gap(h + 12.0);

    let row = f.row(FIELD_H);
    let test = Rect::from_min_size(row.min, vec2(132.0, FIELD_H));
    if button(
        ui,
        test,
        "test-exchange",
        "Test connection",
        Btn::Secondary,
        theme::ui_medium(13.0),
    )
    .clicked()
    {
        actions.push(UiAction::TestExchange);
    }
    let exchange = &data.connections.exchange;
    let beside =
        Rect::from_min_max(pos2(test.right(), row.top()), row.max).intersect(p.clip_rect());
    status_line(
        &p.with_clip_rect(beside),
        pos2(test.right() + 12.0, row.center().y),
        exchange,
        &exchange.detail,
    );

    divider(&p, &mut f);
    let cell = f.row(FIELD_ROW_H);
    let control = labeled(&p, cell, "Hedge order type");
    let selected = usize::from(hedge.order_type == HedgeOrderType::Market);
    if let Some(i) = segmented(
        ui,
        control,
        "order-type",
        &["Limit, then market", "Market"],
        selected,
    ) {
        hedge.order_type = [HedgeOrderType::LimitThenMarket, HedgeOrderType::Market][i];
    }
    f.gap(ROW_GAP);
    let (a, b) = two_up(f.row(FIELD_ROW_H));
    number(
        ui,
        a,
        "Hedge above unhedged, ZANO",
        "hedge-threshold",
        &mut hedge.threshold_zano,
        2,
    );
    number(
        ui,
        b,
        "Limit order wait, s",
        "limit-wait",
        &mut hedge.limit_wait_secs,
        0,
    );
    f.gap(ROW_GAP);
    let (a, b) = two_up(f.row(FIELD_ROW_H));
    number(
        ui,
        a,
        "Largest slippage, %",
        "max-slippage",
        &mut hedge.max_slippage_pct,
        2,
    );
    number(ui, b, "Exchange fee, %", "fee", &mut hedge.fee_pct, 2);
    f.gap(ROW_GAP);
    toggle_row(
        ui,
        f.row(36.0),
        "size-to-depth",
        "Quote no more than can be hedged",
        "",
        &mut hedge.size_to_depth,
    );
    let h = wrapped(
        &p,
        pos2(f.left, f.y),
        f.width(),
        "Sizes are cut to what the exchange's book holds within the largest slippage and the account can pay for. Off, the full sizes are quoted and a fill may stay unhedged.",
        theme::ui(11.0),
        MUTED,
    );
    f.gap(h + ROW_GAP + 2.0);

    // How it works, in two lines.
    let box_bg = p.add(Shape::Noop);
    let box_top = f.y;
    let (l, w) = (f.left + 12.0, f.width() - 24.0);
    f.gap(12.0);
    caps(
        &p,
        pos2(l, f.y + 6.0),
        Align2::LEFT_CENTER,
        "How a fill is hedged",
    );
    f.gap(22.0);
    for (title, body) in [
        (
            "Your bid fills",
            "You paid ZANO for fUSD. The app buys the same ZANO back with USDT.",
        ),
        (
            "Your ask fills",
            "You received ZANO for fUSD. The app sells that ZANO for USDT.",
        ),
    ] {
        text(
            &p,
            pos2(l, f.y + 7.0),
            Align2::LEFT_CENTER,
            title,
            theme::ui_semibold(12.0),
            TEXT,
        );
        f.gap(18.0);
        let h = wrapped(&p, pos2(l, f.y), w, body, theme::ui(12.0), MUTED);
        f.gap(h + 8.0);
    }
    f.gap(4.0);
    p.set(
        box_bg,
        egui::epaint::RectShape::new(
            Rect::from_min_max(pos2(f.left, box_top), pos2(f.right, f.y)),
            CONTROL_RADIUS,
            BAR,
            Stroke::new(1.0, LINE),
            StrokeKind::Inside,
        ),
    );

    card_end(ui, bg, x, top, &f)
}
