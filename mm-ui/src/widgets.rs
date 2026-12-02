//! Small painted controls shared by the screens.
//!
//! Everything takes an explicit `Rect`, so the screens stay on a fixed grid.

use egui::{
    pos2, vec2, Align2, AsIdSalt, Color32, CursorIcon, FontId, Margin, Painter, Pos2, Rangef, Rect,
    Response, Role, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, WidgetInfo,
};

use crate::theme::{self, *};

// --- Text -------------------------------------------------------------------

pub fn text(
    p: &Painter,
    pos: Pos2,
    anchor: Align2,
    s: impl ToString,
    font: FontId,
    color: Color32,
) -> Rect {
    p.text(pos, anchor, s, font, color)
}

pub fn text_width(p: &Painter, s: &str, font: FontId) -> f32 {
    p.layout_no_wrap(s.to_owned(), font, Color32::WHITE)
        .size()
        .x
}

/// Paint wrapped text and return its height.
pub fn wrapped(p: &Painter, pos: Pos2, width: f32, s: &str, font: FontId, color: Color32) -> f32 {
    let galley = p.layout(s.to_owned(), font, color, width);
    let height = galley.size().y;
    p.galley(pos, galley, color);
    height
}

/// Small upper-case label: column heads, stat labels, section labels.
pub fn caps(p: &Painter, pos: Pos2, anchor: Align2, s: &str) -> Rect {
    text(
        p,
        pos,
        anchor,
        s.to_uppercase(),
        theme::ui_medium(10.5),
        DIM,
    )
}

// --- Surfaces ---------------------------------------------------------------

pub fn panel(p: &Painter, rect: Rect) {
    p.rect(
        rect,
        PANEL_RADIUS,
        PANEL,
        Stroke::new(1.0, LINE),
        StrokeKind::Inside,
    );
}

pub fn hline(p: &Painter, x: Rangef, y: f32, color: Color32) {
    p.hline(x, y.round() - 0.5, Stroke::new(1.0, color));
}

pub fn vline(p: &Painter, x: f32, y: Rangef, color: Color32) {
    p.vline(x.round() - 0.5, y, Stroke::new(1.0, color));
}

/// Panel title at the left of a header strip, with the divider under it.
pub fn panel_title(p: &Painter, header: Rect, title: &str) -> Rect {
    hline(p, header.x_range(), header.bottom(), LINE);
    text(
        p,
        pos2(header.left() + 12.0, header.center().y),
        Align2::LEFT_CENTER,
        title,
        theme::heading(14.0),
        TEXT,
    )
}

pub fn dot(p: &Painter, center: Pos2, radius: f32, color: Color32) {
    p.circle_filled(center, radius, color);
}

/// Thin progress bar.
pub fn bar(p: &Painter, rect: Rect, fraction: f32, fg: Color32, bg: Color32) {
    let r = rect.height() / 2.0;
    p.rect_filled(rect, r, bg);
    let w = rect.width() * fraction.clamp(0.0, 1.0);
    if w > 0.5 {
        p.rect_filled(Rect::from_min_size(rect.min, vec2(w, rect.height())), r, fg);
    }
}

/// Outlined status chip. `anchor` says which point of the chip sits at `pos`.
pub fn chip(
    p: &Painter,
    pos: Pos2,
    anchor: Align2,
    label: &str,
    color: Color32,
    min_w: f32,
) -> Rect {
    let font = theme::ui_medium(11.0);
    let w = (text_width(p, label, font.clone()) + 16.0).max(min_w);
    let rect = anchor.anchor_size(pos, vec2(w, 18.0));
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, color), StrokeKind::Inside);
    text(p, rect.center(), Align2::CENTER_CENTER, label, font, color);
    rect
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

fn focus_ring(p: &Painter, rect: Rect, radius: f32) {
    p.rect_stroke(
        rect.expand(2.0),
        radius + 2.0,
        Stroke::new(2.0, TEXT),
        StrokeKind::Outside,
    );
}

// --- Buttons ----------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    /// Light fill. One per screen: the action you most likely want next.
    Primary,
    /// Light outline, no fill.
    Outline,
    /// Raised dark fill with a control border.
    Secondary,
    /// Text only until hovered.
    Quiet,
}

pub fn button(
    ui: &Ui,
    rect: Rect,
    salt: impl AsIdSalt,
    label: &str,
    kind: Btn,
    font: FontId,
) -> Response {
    let resp = ui
        .interact(rect, ui.scope_id().with(salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let p = ui.painter();
    let hot = resp.hovered();
    let (fill, stroke, fg) = match kind {
        Btn::Primary => (
            if hot { Color32::WHITE } else { TEXT },
            Stroke::new(1.0, TEXT),
            GROUND,
        ),
        Btn::Outline => (
            if hot { SELECTED } else { Color32::TRANSPARENT },
            Stroke::new(1.0, TEXT),
            TEXT,
        ),
        Btn::Secondary => (
            if hot { SELECTED } else { RAISED },
            Stroke::new(1.0, LINE_STRONG),
            TEXT,
        ),
        Btn::Quiet => (
            if hot { SELECTED } else { Color32::TRANSPARENT },
            Stroke::new(1.0, LINE_STRONG),
            if hot { TEXT } else { MUTED },
        ),
    };
    p.rect(rect, CONTROL_RADIUS, fill, stroke, StrokeKind::Inside);
    text(p, rect.center(), Align2::CENTER_CENTER, label, font, fg);
    if resp.has_focus() {
        focus_ring(p, rect, CONTROL_RADIUS);
    }
    resp
}

/// Icon-only "×" button. `label` is what a screen reader announces.
pub fn x_button(ui: &Ui, rect: Rect, salt: impl AsIdSalt, label: &str) -> Response {
    let resp = ui
        .interact(rect, ui.scope_id().with(salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(label);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let p = ui.painter();
    if resp.hovered() {
        p.rect_filled(rect, CONTROL_RADIUS, SELECTED);
    }
    let c = rect.center();
    let stroke = Stroke::new(1.6, if resp.hovered() { TEXT } else { MUTED });
    p.line_segment([c + vec2(-4.0, -4.0), c + vec2(4.0, 4.0)], stroke);
    p.line_segment([c + vec2(4.0, -4.0), c + vec2(-4.0, 4.0)], stroke);
    if resp.has_focus() {
        focus_ring(p, rect, CONTROL_RADIUS);
    }
    resp
}

/// A row of pills sized to their labels (interval picker, side filter).
/// Returns the clicked index and the total width used.
pub fn pills(
    ui: &Ui,
    left_center: Pos2,
    salt: impl AsIdSalt,
    labels: &[&str],
    selected: usize,
    height: f32,
) -> (Option<usize>, f32) {
    let font = theme::ui_medium(12.0);
    let id = ui.scope_id().with(salt);
    let mut x = left_center.x;
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let w = (text_width(ui.painter(), label, font.clone()) + 18.0).max(38.0);
        let rect = Rect::from_min_size(pos2(x, left_center.y - height / 2.0), vec2(w, height));
        let resp = ui
            .interact(rect, id.with(i), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, i == selected, *label));
        let p = ui.painter();
        let on = i == selected;
        if on || resp.hovered() {
            p.rect_filled(rect, 3.0, if on { CHIP } else { RAISED });
        }
        text(
            p,
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            font.clone(),
            if on { TEXT } else { MUTED },
        );
        if resp.has_focus() {
            focus_ring(p, rect, 3.0);
        }
        if resp.clicked() {
            clicked = Some(i);
        }
        x += w + 2.0;
    }
    (clicked, x - 2.0 - left_center.x)
}

/// Bordered segmented control with equal segments filling `rect`.
pub fn segmented(
    ui: &Ui,
    rect: Rect,
    salt: impl AsIdSalt,
    labels: &[&str],
    selected: usize,
) -> Option<usize> {
    let p = ui.painter();
    p.rect_stroke(rect, 5.0, Stroke::new(1.0, LINE_STRONG), StrokeKind::Inside);
    let inner = rect.shrink(3.0);
    let n = labels.len().max(1) as f32;
    let w = (inner.width() - 2.0 * (n - 1.0)) / n;
    let id = ui.scope_id().with(salt);
    let font = theme::ui_medium(12.0);
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let seg = Rect::from_min_size(
            pos2(inner.left() + i as f32 * (w + 2.0), inner.top()),
            vec2(w, inner.height()),
        );
        let resp = ui
            .interact(seg, id.with(i), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, i == selected, *label));
        let on = i == selected;
        if on || resp.hovered() {
            p.rect_filled(seg, 3.0, if on { CHIP } else { RAISED });
        }
        text(
            p,
            seg.center(),
            Align2::CENTER_CENTER,
            label,
            font.clone(),
            if on { TEXT } else { MUTED },
        );
        if resp.has_focus() {
            focus_ring(p, seg, 3.0);
        }
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

pub const SWITCH_SIZE: egui::Vec2 = vec2(40.0, 24.0);

/// On/off switch. The knob position carries the state, so it does not rely on colour.
pub fn switch(ui: &Ui, rect: Rect, salt: impl AsIdSalt, on: &mut bool, label: &str) -> Response {
    let mut resp = ui
        .interact(rect, ui.scope_id().with(salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let state = *on;
    resp.widget_info(|| WidgetInfo::selected(Role::Switch, true, state, label));
    let t = ui.ctx().animate_bool(resp.id, state);
    let p = ui.painter();
    let radius = rect.height() / 2.0;
    p.rect(
        rect,
        radius,
        mix(Color32::from_rgb(0x1A, 0x20, 0x28), TEXT, t),
        Stroke::new(1.0, LINE_STRONG),
        StrokeKind::Inside,
    );
    let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
    p.circle_filled(
        pos2(x, rect.center().y),
        radius - 4.0,
        mix(MUTED, GROUND, t),
    );
    if resp.has_focus() {
        focus_ring(p, rect, radius);
    }
    resp
}

// --- Fields -----------------------------------------------------------------

/// Field label above a control.
pub fn field_label(p: &Painter, pos: Pos2, s: &str) {
    text(p, pos, Align2::LEFT_TOP, s, theme::ui_medium(12.0), TEXT_2);
}

pub fn text_field(ui: &mut Ui, rect: Rect, salt: impl AsIdSalt, value: &mut String) -> Response {
    let id = ui.scope_id().with(salt);
    ui.put(
        rect,
        TextEdit::singleline(value)
            .id(id)
            .font(theme::mono(13.0))
            .margin(Margin::symmetric(10, 0))
            .align(Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY)
            .min_size(rect.size()),
    )
}

/// A text field that shows dots for what is typed, for keys and secrets.
pub fn secret_field(ui: &mut Ui, rect: Rect, salt: impl AsIdSalt, value: &mut String) -> Response {
    let id = ui.scope_id().with(salt);
    ui.put(
        rect,
        TextEdit::singleline(value)
            .id(id)
            .password(true)
            .font(theme::mono(13.0))
            .margin(Margin::symmetric(10, 0))
            .align(Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY)
            .min_size(rect.size()),
    )
}

/// Numeric field. While focused it keeps what you typed; when focus leaves it
/// shows the stored value again, formatted to `decimals`.
pub fn num_field(
    ui: &mut Ui,
    rect: Rect,
    salt: impl AsIdSalt,
    value: &mut f64,
    decimals: usize,
) -> Response {
    let id = ui.scope_id().with(salt);
    let stored: Option<String> = ui.data(|d| d.get_temp(id));
    let mut buf = stored.unwrap_or_else(|| format!("{:.*}", decimals, *value));
    let resp = ui.put(
        rect,
        TextEdit::singleline(&mut buf)
            .id(id)
            .font(theme::mono(13.0))
            .margin(Margin::symmetric(10, 0))
            .align(Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY)
            .min_size(rect.size()),
    );
    if resp.changed() {
        if let Ok(parsed) = buf.replace(',', "").trim().parse::<f64>() {
            if parsed.is_finite() {
                *value = parsed;
            }
        }
    }
    if resp.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, buf));
    } else {
        ui.data_mut(|d| d.remove::<String>(id));
    }
    resp
}

/// Drop-down filling `rect`. `add_options` lists the choices with
/// `ui.selectable_value`.
pub fn combo(
    ui: &mut Ui,
    rect: Rect,
    salt: impl AsIdSalt,
    selected: &str,
    add_options: impl FnOnce(&mut Ui),
) {
    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        ui.spacing_mut().interact_size.y = rect.height();
        ui.spacing_mut().button_padding = vec2(10.0, 0.0);
        ui.visuals_mut().widgets.inactive.weak_bg_fill = GROUND;
        ui.visuals_mut().widgets.hovered.weak_bg_fill = RAISED;
        egui::ComboBox::from_id_salt(salt)
            .width(rect.width())
            .truncate()
            .selected_text(egui::RichText::new(selected).font(theme::mono(13.0)))
            .show_ui(ui, add_options);
    });
}
