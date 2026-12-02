//! Design tokens: colours, type and the egui style built from them.
//!
//! Chrome is monochrome graphite. Colour is reserved for bid and ask, plus
//! two status colours (`OK`, `WARN`).

use std::sync::Arc;

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};

// --- Surfaces ---------------------------------------------------------------

/// Window background.
pub const GROUND: Color32 = Color32::from_rgb(0x0A, 0x0D, 0x10);
/// Header, stats strip and status bar.
pub const BAR: Color32 = Color32::from_rgb(0x0D, 0x11, 0x15);
/// Panels and cards.
pub const PANEL: Color32 = Color32::from_rgb(0x10, 0x14, 0x1A);
/// Secondary buttons.
pub const RAISED: Color32 = Color32::from_rgb(0x16, 0x1B, 0x22);
/// Selected table row, hovered secondary button.
pub const SELECTED: Color32 = Color32::from_rgb(0x1B, 0x22, 0x2B);
/// Selected segment, count badges, progress tracks.
pub const CHIP: Color32 = Color32::from_rgb(0x23, 0x2A, 0x34);

// --- Lines ------------------------------------------------------------------

/// Row separators inside a table.
pub const LINE_SOFT: Color32 = Color32::from_rgb(0x17, 0x1C, 0x23);
/// Panel borders and section dividers.
pub const LINE: Color32 = Color32::from_rgb(0x1E, 0x25, 0x2E);
/// Control borders.
pub const LINE_STRONG: Color32 = Color32::from_rgb(0x2A, 0x32, 0x3D);

// --- Text -------------------------------------------------------------------

pub const TEXT: Color32 = Color32::from_rgb(0xE6, 0xEA, 0xF0);
/// Field labels and secondary figures.
pub const TEXT_2: Color32 = Color32::from_rgb(0xC3, 0xCA, 0xD4);
pub const MUTED: Color32 = Color32::from_rgb(0x9A, 0xA4, 0xB2);
/// Column heads and axis labels. Darkest text that still passes 4.5:1 on `PANEL`.
pub const DIM: Color32 = Color32::from_rgb(0x7C, 0x87, 0x96);

// --- Status -----------------------------------------------------------------

pub const OK: Color32 = Color32::from_rgb(0x4A, 0xDE, 0x80);
pub const WARN: Color32 = Color32::from_rgb(0xF5, 0xC4, 0x51);
pub const DOWN: Color32 = Color32::from_rgb(0xF8, 0x71, 0x71);

// --- Metrics ----------------------------------------------------------------

pub const HEADER_H: f32 = 52.0;
pub const NOTICE_H: f32 = 34.0;
pub const STATS_H: f32 = 72.0;
pub const STATUS_H: f32 = 28.0;
pub const GAP: f32 = 12.0;
pub const PANEL_RADIUS: f32 = 6.0;
pub const CONTROL_RADIUS: f32 = 4.0;
pub const FIELD_H: f32 = 36.0;

/// Bid and ask colours.
///
/// The default pair differs in lightness as well as hue, so it stays readable
/// for colour-blind users. `GreenRed` is there for traders who expect it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Palette {
    #[default]
    TealOrange,
    GreenRed,
}

impl Palette {
    pub fn bid(self) -> Color32 {
        match self {
            Self::TealOrange => Color32::from_rgb(0x5E, 0xEA, 0xD4),
            Self::GreenRed => Color32::from_rgb(0x34, 0xD3, 0x99),
        }
    }

    pub fn ask(self) -> Color32 {
        match self {
            Self::TealOrange => Color32::from_rgb(0xF9, 0x73, 0x16),
            Self::GreenRed => Color32::from_rgb(0xF8, 0x71, 0x71),
        }
    }

    /// Depth-bar fill behind bid rows.
    pub fn bid_soft(self) -> Color32 {
        self.bid().gamma_multiply(0.14)
    }

    /// Depth-bar fill behind ask rows.
    pub fn ask_soft(self) -> Color32 {
        self.ask().gamma_multiply(0.17)
    }
}

// --- Type -------------------------------------------------------------------

const UI_MEDIUM: &str = "mm-ui-medium";
const UI_SEMIBOLD: &str = "mm-ui-semibold";
const HEADING: &str = "mm-heading";
const MONO_SEMIBOLD: &str = "mm-mono-semibold";

/// Inter Regular. Body text.
pub fn ui(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// Inter Medium. Buttons and field labels.
pub fn ui_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(UI_MEDIUM.into()))
}

/// Inter SemiBold. Emphasis and side labels.
pub fn ui_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(UI_SEMIBOLD.into()))
}

/// Space Grotesk Bold. App name and panel titles.
pub fn heading(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(HEADING.into()))
}

/// JetBrains Mono Regular. Every figure.
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// JetBrains Mono SemiBold. Your own orders in the book, the last price.
pub fn mono_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MONO_SEMIBOLD.into()))
}

/// Install the fonts and the dark style. Call once at start-up.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.all_styles_mut(apply_style);
}

fn fonts() -> FontDefinitions {
    // Start from the defaults so egui's bundled fonts (if the host app enables
    // them) stay available as glyph fallbacks behind ours.
    let mut defs = FontDefinitions::default();

    let files: [(&str, &'static [u8]); 6] = [
        (
            "Inter-Regular",
            include_bytes!("../assets/fonts/Inter-Regular.ttf"),
        ),
        (
            "Inter-Medium",
            include_bytes!("../assets/fonts/Inter-Medium.ttf"),
        ),
        (
            "Inter-SemiBold",
            include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
        ),
        (
            "SpaceGrotesk-Bold",
            include_bytes!("../assets/fonts/SpaceGrotesk-Bold.ttf"),
        ),
        (
            "JetBrainsMono-Regular",
            include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
        ),
        (
            "JetBrainsMono-SemiBold",
            include_bytes!("../assets/fonts/JetBrainsMono-SemiBold.ttf"),
        ),
    ];
    for (name, bytes) in files {
        defs.font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }

    let fallbacks = |defs: &FontDefinitions, family: &FontFamily| -> Vec<String> {
        defs.families.get(family).cloned().unwrap_or_default()
    };
    let prop_fallbacks = fallbacks(&defs, &FontFamily::Proportional);
    let mono_fallbacks = fallbacks(&defs, &FontFamily::Monospace);

    let family = |defs: &mut FontDefinitions, family: FontFamily, first: &str, rest: &[String]| {
        let mut list = vec![first.to_owned()];
        // Inter covers the punctuation the mono and heading faces may lack.
        if first != "Inter-Regular" {
            list.push("Inter-Regular".to_owned());
        }
        list.extend(rest.iter().cloned());
        defs.families.insert(family, list);
    };
    family(
        &mut defs,
        FontFamily::Proportional,
        "Inter-Regular",
        &prop_fallbacks,
    );
    family(
        &mut defs,
        FontFamily::Name(UI_MEDIUM.into()),
        "Inter-Medium",
        &prop_fallbacks,
    );
    family(
        &mut defs,
        FontFamily::Name(UI_SEMIBOLD.into()),
        "Inter-SemiBold",
        &prop_fallbacks,
    );
    family(
        &mut defs,
        FontFamily::Name(HEADING.into()),
        "SpaceGrotesk-Bold",
        &prop_fallbacks,
    );
    family(
        &mut defs,
        FontFamily::Monospace,
        "JetBrainsMono-Regular",
        &mono_fallbacks,
    );
    family(
        &mut defs,
        FontFamily::Name(MONO_SEMIBOLD.into()),
        "JetBrainsMono-SemiBold",
        &mono_fallbacks,
    );
    defs
}

fn apply_style(style: &mut egui::Style) {
    style.text_styles = [
        (TextStyle::Small, ui(11.0)),
        (TextStyle::Body, ui(13.0)),
        (TextStyle::Button, ui_medium(13.0)),
        (TextStyle::Heading, heading(20.0)),
        (TextStyle::Monospace, mono(13.0)),
    ]
    .into();

    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.interact_size = egui::vec2(40.0, FIELD_H);

    let v = &mut style.visuals;
    v.dark_mode = true;
    v.override_text_color = Some(TEXT);
    v.panel_fill = GROUND;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0, LINE_STRONG);
    v.extreme_bg_color = GROUND;
    v.text_edit_bg_color = Some(GROUND);
    v.faint_bg_color = RAISED;
    v.hyperlink_color = MUTED;
    v.warn_fg_color = WARN;
    v.error_fg_color = DOWN;
    v.selection.bg_fill = Color32::from_rgb(0x3A, 0x45, 0x53);
    v.selection.stroke = Stroke::new(1.0, TEXT);

    let radius = egui::CornerRadius::same(CONTROL_RADIUS as u8);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = PANEL;
    w.noninteractive.weak_bg_fill = PANEL;
    w.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    w.noninteractive.fg_stroke = Stroke::new(1.0, MUTED);
    w.noninteractive.corner_radius = radius;

    w.inactive.bg_fill = RAISED;
    w.inactive.weak_bg_fill = RAISED;
    w.inactive.bg_stroke = Stroke::new(1.0, LINE_STRONG);
    w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    w.inactive.corner_radius = radius;
    w.inactive.expansion = 0.0;

    w.hovered.bg_fill = SELECTED;
    w.hovered.weak_bg_fill = SELECTED;
    w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x3A, 0x45, 0x53));
    w.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    w.hovered.corner_radius = radius;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = CHIP;
    w.active.weak_bg_fill = CHIP;
    w.active.bg_stroke = Stroke::new(1.0, TEXT);
    w.active.fg_stroke = Stroke::new(1.0, TEXT);
    w.active.corner_radius = radius;
    w.active.expansion = 0.0;

    w.open = w.active;
}
