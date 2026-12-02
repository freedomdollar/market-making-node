//! The parts every screen shares: header, stats strip, status bar.

use egui::{
    pos2, vec2, Align2, Color32, CursorIcon, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo,
};

use crate::fmt;
use crate::layout::columns;
use crate::model::{AppData, ConnState, Connection, Notice};
use crate::theme::{self, *};
use crate::widgets::{button, caps, dot, hline, text, text_width, vline, Btn};
use crate::{Screen, UiAction};

pub fn header(
    ui: &Ui,
    rect: Rect,
    screen: &mut Screen,
    data: &AppData,
    actions: &mut Vec<UiAction>,
) {
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, BAR);
    hline(&p, rect.x_range(), rect.bottom(), LINE);
    let cy = rect.center().y;
    let mut x = rect.left() + 16.0;

    // Mark: a bid and an ask chevron with the spread between them.
    let stroke = Stroke::new(1.8, TEXT);
    p.line(
        vec![
            pos2(x + 3.0, cy - 2.0),
            pos2(x + 10.0, cy - 7.0),
            pos2(x + 17.0, cy - 2.0),
        ],
        stroke,
    );
    p.line(
        vec![
            pos2(x + 3.0, cy + 2.0),
            pos2(x + 10.0, cy + 7.0),
            pos2(x + 17.0, cy + 2.0),
        ],
        stroke,
    );
    x += 30.0;
    let name = text(
        &p,
        pos2(x, cy),
        Align2::LEFT_CENTER,
        "Market Maker",
        theme::heading(15.0),
        TEXT,
    );
    x = name.right() + 20.0;

    for (tab, label) in [
        (Screen::Market, "Market"),
        (Screen::Trades, "Trades"),
        (Screen::Wallet, "Wallet"),
        (Screen::Report, "Report"),
        (Screen::Settings, "Settings"),
    ] {
        let on = *screen == tab;
        let font = if on {
            theme::ui_semibold(13.0)
        } else {
            theme::ui_medium(13.0)
        };
        let w = text_width(&p, label, font.clone()) + 28.0;
        let tab_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(w, rect.height()));
        let resp = ui
            .interact(tab_rect, ui.scope_id().with(("tab", label)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, on, label));
        let color = if on || resp.hovered() { TEXT } else { MUTED };
        text(
            &p,
            tab_rect.center(),
            Align2::CENTER_CENTER,
            label,
            font,
            color,
        );
        if on {
            let underline = Rect::from_min_max(
                pos2(tab_rect.left(), tab_rect.bottom() - 3.0),
                pos2(tab_rect.right(), tab_rect.bottom() - 1.0),
            );
            p.rect_filled(underline, 0.0, TEXT);
        }
        if resp.has_focus() {
            p.rect_stroke(
                tab_rect.shrink(3.0),
                3.0,
                Stroke::new(2.0, TEXT),
                StrokeKind::Inside,
            );
        }
        if resp.clicked() {
            *screen = tab;
        }
        x += w + 2.0;
    }
    x += 18.0;

    // Market chip.
    let pair_font = theme::ui_semibold(12.0);
    let venue_font = theme::ui(12.0);
    let pair_w = text_width(&p, "fUSD / ZANO", pair_font.clone());
    let venue_w = text_width(&p, "trade.zano.org", venue_font.clone());
    let chip = Rect::from_min_size(pos2(x, cy - 13.0), vec2(pair_w + venue_w + 28.0, 26.0));
    p.rect_stroke(
        chip,
        CONTROL_RADIUS,
        Stroke::new(1.0, LINE_STRONG),
        StrokeKind::Inside,
    );
    text(
        &p,
        pos2(chip.left() + 10.0, cy),
        Align2::LEFT_CENTER,
        "fUSD / ZANO",
        pair_font,
        TEXT,
    );
    text(
        &p,
        pos2(chip.right() - 10.0, cy),
        Align2::RIGHT_CENTER,
        "trade.zano.org",
        venue_font,
        MUTED,
    );

    // Quoting state and its one action.
    let label = if data.quoting {
        "Pause quoting"
    } else {
        "Start quoting"
    };
    let font = theme::ui_semibold(13.0);
    let w = text_width(&p, label, font.clone()) + 28.0;
    let btn = Rect::from_min_size(pos2(rect.right() - 16.0 - w, cy - 16.0), vec2(w, 32.0));
    let kind = if data.quoting {
        Btn::Outline
    } else {
        Btn::Primary
    };
    if button(ui, btn, "quoting", label, kind, font).clicked() {
        actions.push(UiAction::SetQuoting(!data.quoting));
    }
    let (status, color) = if let (true, Some(reason)) = (data.quoting, &data.quote_hold) {
        (format!("On hold · {reason}"), WARN)
    } else if data.quoting {
        (format!("Quoting · {}", fmt::duration(data.uptime_secs)), OK)
    } else {
        ("Paused · orders stay on the book".to_owned(), WARN)
    };
    let status_rect = text(
        &p,
        pos2(btn.left() - 14.0, cy),
        Align2::RIGHT_CENTER,
        status,
        theme::ui(12.0),
        MUTED,
    );
    dot(&p, pos2(status_rect.left() - 10.0, cy), 4.0, color);
}

/// The line under the header for what needs the user's eye, see [`Notice`].
pub fn notice(ui: &Ui, rect: Rect, notice: &Notice) {
    let p = ui.painter_at(rect);
    let color = if notice.blocking { DOWN } else { WARN };
    p.rect_filled(rect, 0.0, color.gamma_multiply(0.12));
    hline(&p, rect.x_range(), rect.bottom() - 1.0, LINE);
    let cy = rect.center().y;
    dot(&p, pos2(rect.left() + 19.0, cy), 3.0, color);
    text(
        &p,
        pos2(rect.left() + 30.0, cy),
        Align2::LEFT_CENTER,
        &notice.text,
        theme::ui_medium(12.0),
        TEXT,
    );
}

pub fn status_bar(ui: &Ui, rect: Rect, data: &AppData) {
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, BAR);
    hline(&p, rect.x_range(), rect.top() + 1.0, LINE);
    let cy = rect.center().y;
    let mut x = rect.left() + 16.0;
    let c = &data.connections;
    for (label, conn) in [
        ("Zano wallet RPC", &c.wallet),
        ("Zano Trade", &c.dex),
        ("NonKYC API", &c.exchange),
    ] {
        dot(&p, pos2(x + 3.0, cy), 3.0, conn_color(conn));
        let r = text(
            &p,
            pos2(x + 12.0, cy),
            Align2::LEFT_CENTER,
            format!("{label} · {}", conn_word(conn)),
            theme::ui(11.0),
            MUTED,
        );
        x = r.right() + 20.0;
    }
    text(
        &p,
        pos2(rect.right() - 16.0, cy),
        Align2::RIGHT_CENTER,
        if data.market.reference_price > 0.0 {
            format!(
                "Reference price updated {} ago",
                fmt::duration(data.reference_age_secs)
            )
        } else {
            "No reference price yet".to_owned()
        },
        theme::ui(11.0),
        MUTED,
    );
}

pub fn conn_color(conn: &Connection) -> Color32 {
    match conn.state {
        ConnState::Connected => OK,
        ConnState::Connecting => WARN,
        ConnState::Down => DOWN,
    }
}

pub fn conn_word(conn: &Connection) -> &'static str {
    match conn.state {
        ConnState::Connected => "connected",
        ConnState::Connecting => "connecting",
        ConnState::Down => "not connected",
    }
}

/// One cell of the stats strip under the header.
pub struct Stat {
    pub label: &'static str,
    pub value: String,
    pub unit: &'static str,
    pub sub: String,
    pub sub_color: Color32,
    /// Draw the sub line in the mono face (when it is all figures).
    pub sub_mono: bool,
}

impl Stat {
    pub fn new(label: &'static str, value: String, unit: &'static str, sub: String) -> Self {
        Self {
            label,
            value,
            unit,
            sub,
            sub_color: MUTED,
            sub_mono: false,
        }
    }

    pub fn mono(mut self) -> Self {
        self.sub_mono = true;
        self
    }

    pub fn sub_color(mut self, color: Color32) -> Self {
        self.sub_color = color;
        self
    }
}

pub fn stats_strip(ui: &Ui, rect: Rect, stats: &[Stat]) {
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 0.0, BAR);
    hline(&p, rect.x_range(), rect.bottom(), LINE);
    for (i, (cell, stat)) in columns(rect, stats.len(), 0.0)
        .iter()
        .zip(stats)
        .enumerate()
    {
        if i > 0 {
            vline(&p, cell.left(), cell.y_range(), LINE);
        }
        let x = cell.left() + 16.0;
        let cp = p.with_clip_rect(cell.shrink2(vec2(8.0, 0.0)));
        caps(
            &cp,
            pos2(x, cell.top() + 17.0),
            Align2::LEFT_CENTER,
            stat.label,
        );
        let value = text(
            &cp,
            pos2(x, cell.top() + 36.0),
            Align2::LEFT_CENTER,
            &stat.value,
            theme::mono_semibold(16.0),
            TEXT,
        );
        text(
            &cp,
            pos2(value.right() + 6.0, cell.top() + 38.0),
            Align2::LEFT_CENTER,
            stat.unit,
            theme::mono(11.0),
            MUTED,
        );
        let sub_font = if stat.sub_mono {
            theme::mono(11.0)
        } else {
            theme::ui(11.0)
        };
        text(
            &cp,
            pos2(x, cell.top() + 56.0),
            Align2::LEFT_CENTER,
            &stat.sub,
            sub_font,
            stat.sub_color,
        );
    }
}
