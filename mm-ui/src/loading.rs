//! The loading screen: what the app is doing while it starts, and a bar for how far that has come.

use egui::{pos2, vec2, Align2, Rect, Role, Sense, Stroke, Ui, WidgetInfo};

use crate::model::{LoadStep, Loading, StepState};
use crate::theme::{self, *};
use crate::widgets::{bar, button, caps, hline, panel, text, wrapped, Btn};

const WIDTH: f32 = 480.0;
const ROW_H: f32 = 40.0;
/// Mark, name and what is traded, above the bar.
const HEAD_H: f32 = 132.0;
/// The line over the bar, the bar and the space under it.
const BAR_H: f32 = 50.0;
/// The note under the steps and the button.
const FOOT_H: f32 = 96.0;

/// The screen and the little it keeps between frames.
#[derive(Default)]
pub struct LoadingScreen {
    /// What the bar shows. It glides towards the real figure instead of jumping there.
    shown: f32,
}

impl LoadingScreen {
    /// Draws the screen over all of `ui`. With `can_open` it offers a way on to the app before the start is
    /// over, for a step that takes long or has failed. Returns true when that was taken.
    ///
    /// The screen moves, so ask for a repaint every frame while it is shown.
    pub fn show(&mut self, ui: &mut Ui, loading: &Loading, can_open: bool) -> bool {
        let full = ui.max_rect();
        let p = ui.painter().clone();
        p.rect_filled(full, 0.0, GROUND);
        let (time, dt) = ui.input(|input| (input.time as f32, input.stable_dt.min(0.1)));
        self.shown += (loading.progress() - self.shown) * (1.0 - (-6.0 * dt).exp());

        let rows = loading.steps.len().max(1) as f32;
        let width = WIDTH.min(full.width() - 48.0);
        let height = HEAD_H + BAR_H + rows * ROW_H + FOOT_H;
        let block = Rect::from_center_size(full.center(), vec2(width, height));
        let (l, r, cx) = (block.left(), block.right(), block.center().x);
        let mut y = block.top();

        // The mark from the header, larger: a bid and an ask chevron. The spread between them breathes.
        let gap = 5.0 + 1.5 * (time * 1.6).sin();
        let mark = pos2(cx, y + 30.0);
        for side in [-1.0, 1.0] {
            let at = |dx: f32, dy: f32| pos2(mark.x + dx, mark.y + side * (gap + dy));
            p.line(
                vec![at(-17.0, 0.0), at(0.0, 12.0), at(17.0, 0.0)],
                Stroke::new(3.0, TEXT),
            );
        }
        text(
            &p,
            pos2(cx, y + 78.0),
            Align2::CENTER_CENTER,
            "Market Maker",
            theme::heading(22.0),
            TEXT,
        );
        text(
            &p,
            pos2(cx, y + 104.0),
            Align2::CENTER_CENTER,
            "fUSD / ZANO on trade.zano.org",
            theme::ui(13.0),
            MUTED,
        );
        y += HEAD_H;

        // The bar, with what is being done over its left end and how far it has come over its right.
        let running = loading
            .steps
            .iter()
            .find(|step| step.state == StepState::Running);
        let doing = match running {
            _ if loading.finished => "Ready",
            Some(step) => step.label.as_str(),
            None => "Starting",
        };
        caps(&p, pos2(l, y + 6.0), Align2::LEFT_CENTER, doing);
        let percent = format!("{:.0} %", self.shown * 100.0);
        text(
            &p,
            pos2(r, y + 6.0),
            Align2::RIGHT_CENTER,
            &percent,
            theme::mono(12.0),
            TEXT_2,
        );
        let track = Rect::from_min_max(pos2(l, y + 20.0), pos2(r, y + 26.0));
        bar(&p, track, self.shown, TEXT, CHIP);
        // A runner on the rest of the track shows the start is alive between one figure and the next. It stops
        // when nothing is under way: then a step has failed and the start stands still.
        if !loading.finished && (running.is_some() || loading.steps.is_empty()) {
            let from = track.left() + track.width() * self.shown;
            let free = track.right() - from;
            let length = (free * 0.25).min(72.0);
            let phase = 0.5 - 0.5 * (time * 2.2).cos();
            let x = from + (free - length) * phase;
            p.rect_filled(
                Rect::from_min_max(pos2(x, track.top()), pos2(x + length, track.bottom())),
                track.height() / 2.0,
                DIM,
            );
        }
        ui.interact(track, ui.scope_id().with("loading-bar"), Sense::hover())
            .widget_info(|| {
                WidgetInfo::labeled(Role::ProgressIndicator, true, format!("{doing}, {percent}"))
            });
        y += BAR_H;

        // The steps, each with how it stands.
        let list = Rect::from_min_max(pos2(l, y), pos2(r, y + rows * ROW_H));
        panel(&p, list);
        if loading.steps.is_empty() {
            text(
                &p,
                pos2(l + 16.0, list.center().y),
                Align2::LEFT_CENTER,
                "Starting…",
                theme::ui(13.0),
                MUTED,
            );
        }
        for (index, step) in loading.steps.iter().enumerate() {
            let row = Rect::from_min_size(pos2(l, y), vec2(width, ROW_H));
            if index > 0 {
                hline(
                    &p,
                    row.shrink2(vec2(1.0, 0.0)).x_range(),
                    row.top(),
                    LINE_SOFT,
                );
            }
            step_row(ui, row, step, time);
            y += ROW_H;
        }
        y += 16.0;

        let failed = loading
            .steps
            .iter()
            .any(|step| step.state == StepState::Failed);
        let note = if failed {
            "A step has failed. The app keeps trying; open it to look at the settings."
        } else {
            "Nothing is quoted until the wallet has read the chain up to the newest block."
        };
        let note_width = if can_open { width - 140.0 } else { width };
        wrapped(&p, pos2(l, y), note_width, note, theme::ui(12.0), MUTED);
        let open = Rect::from_min_size(pos2(r - 124.0, y - 2.0), vec2(124.0, 34.0));
        let opened = can_open
            && button(
                ui,
                open,
                "open-app",
                "Open the app",
                Btn::Outline,
                theme::ui_medium(13.0),
            )
            .clicked();

        ui.allocate_rect(full, Sense::hover());
        opened
    }
}

/// One step: how it stands, its name, and what is known of it so far.
fn step_row(ui: &Ui, row: Rect, step: &LoadStep, time: f32) {
    let p = ui.painter_at(row);
    let cy = row.center().y;
    let icon = pos2(row.left() + 22.0, cy);
    let at = |dx: f32, dy: f32| pos2(icon.x + dx, icon.y + dy);
    let (name, detail) = match step.state {
        StepState::Done => {
            let tick = vec![at(-5.0, 0.0), at(-1.5, 3.5), at(5.0, -4.0)];
            p.line(tick, Stroke::new(1.8, OK));
            (TEXT, MUTED)
        }
        StepState::Running => {
            // Three quarters of a ring, turning.
            let turn = time * 5.0;
            let arc = (0..=18)
                .map(|i| {
                    let angle = turn + i as f32 * (1.5 * std::f32::consts::PI / 18.0);
                    at(5.5 * angle.cos(), 5.5 * angle.sin())
                })
                .collect();
            p.line(arc, Stroke::new(1.8, TEXT));
            (TEXT, TEXT_2)
        }
        StepState::Waiting => {
            p.circle_stroke(icon, 5.0, Stroke::new(1.5, LINE_STRONG));
            (MUTED, DIM)
        }
        StepState::Failed => {
            let stroke = Stroke::new(1.8, DOWN);
            p.line_segment([at(-4.0, -4.0), at(4.0, 4.0)], stroke);
            p.line_segment([at(-4.0, 4.0), at(4.0, -4.0)], stroke);
            (TEXT, DOWN)
        }
    };
    let label = text(
        &p,
        pos2(row.left() + 44.0, cy),
        Align2::LEFT_CENTER,
        &step.label,
        theme::ui_medium(13.0),
        name,
    );
    // The detail keeps clear of the name; what does not fit is cut off at its left.
    let room = Rect::from_min_max(
        pos2(label.right() + 16.0, row.top()),
        pos2(row.right() - 16.0, row.bottom()),
    );
    text(
        &ui.painter_at(room),
        pos2(room.right(), cy),
        Align2::RIGHT_CENTER,
        &step.detail,
        theme::mono(12.0),
        detail,
    );
    let state = match step.state {
        StepState::Waiting => "waiting",
        StepState::Running => "under way",
        StepState::Done => "done",
        StepState::Failed => "failed",
    };
    ui.interact(
        row,
        ui.scope_id().with(("loading-step", &step.label)),
        Sense::hover(),
    )
    .widget_info(|| {
        WidgetInfo::labeled(
            Role::ListItem,
            true,
            format!("{}: {state}. {}", step.label, step.detail),
        )
    });
}
