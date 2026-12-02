//! Rect slicing. The screens are laid out by cutting strips off a rect, which
//! keeps every panel on a fixed grid whatever the window size.

use egui::{pos2, Rangef, Rect};

pub trait Cut {
    /// Remove a strip of height `h` from the top and return it.
    fn cut_top(&mut self, h: f32) -> Rect;
    fn cut_bottom(&mut self, h: f32) -> Rect;
    fn cut_right(&mut self, w: f32) -> Rect;
}

impl Cut for Rect {
    fn cut_top(&mut self, h: f32) -> Rect {
        let h = h.min(self.height()).max(0.0);
        let cut = Rect::from_min_max(self.min, pos2(self.max.x, self.min.y + h));
        self.min.y += h;
        cut
    }

    fn cut_bottom(&mut self, h: f32) -> Rect {
        let h = h.min(self.height()).max(0.0);
        let cut = Rect::from_min_max(pos2(self.min.x, self.max.y - h), self.max);
        self.max.y -= h;
        cut
    }

    fn cut_right(&mut self, w: f32) -> Rect {
        let w = w.min(self.width()).max(0.0);
        let cut = Rect::from_min_max(pos2(self.max.x - w, self.min.y), self.max);
        self.max.x -= w;
        cut
    }
}

/// `n` equal columns across `rect` with `gap` between them.
pub fn columns(rect: Rect, n: usize, gap: f32) -> Vec<Rect> {
    let n = n.max(1);
    let w = (rect.width() - gap * (n as f32 - 1.0)) / n as f32;
    (0..n)
        .map(|i| {
            let x = rect.left() + i as f32 * (w + gap);
            Rect::from_min_max(pos2(x, rect.top()), pos2(x + w, rect.bottom()))
        })
        .collect()
}

/// A table column: fixed pixels or a share of what is left.
#[derive(Clone, Copy)]
pub enum Col {
    Px(f32),
    Flex(f32),
}

/// Resolve column specs to x ranges inside `x`, with `gap` between columns.
pub fn table_columns(x: Rangef, gap: f32, cols: &[Col]) -> Vec<Rangef> {
    let fixed: f32 = cols
        .iter()
        .map(|c| if let Col::Px(w) = c { *w } else { 0.0 })
        .sum();
    let flex: f32 = cols
        .iter()
        .map(|c| if let Col::Flex(w) = c { *w } else { 0.0 })
        .sum();
    let gaps = gap * (cols.len().saturating_sub(1)) as f32;
    let per_flex = if flex > 0.0 {
        ((x.span() - fixed - gaps) / flex).max(0.0)
    } else {
        0.0
    };
    let mut left = x.min;
    cols.iter()
        .map(|c| {
            let w = match c {
                Col::Px(w) => *w,
                Col::Flex(f) => f * per_flex,
            };
            let range = Rangef::new(left, left + w);
            left += w + gap;
            range
        })
        .collect()
}

/// Walks down a column handing out rows. Used by the settings cards.
pub struct Flow {
    pub left: f32,
    pub right: f32,
    pub y: f32,
}

impl Flow {
    pub fn new(left: f32, right: f32, top: f32) -> Self {
        Self {
            left,
            right,
            y: top,
        }
    }

    /// Take a row of height `h` and move down past it.
    pub fn row(&mut self, h: f32) -> Rect {
        let rect = Rect::from_min_max(pos2(self.left, self.y), pos2(self.right, self.y + h));
        self.y += h;
        rect
    }

    pub fn gap(&mut self, h: f32) {
        self.y += h;
    }

    pub fn width(&self) -> f32 {
        self.right - self.left
    }
}
