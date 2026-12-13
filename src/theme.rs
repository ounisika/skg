//! 全局配色与 egui 主题。
//!
//! 两套调色板：浅色玻璃 / 深色玻璃，跟随系统外观实时切换。
//! 面板都是半透明的，配合 macOS 的 NSVisualEffectView 材质。

use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui;
use egui::{Color32, CornerRadius, FontId, Margin, Stroke};

pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub surface_soft: Color32,
    pub ink: Color32,
    pub strong: Color32,
    pub muted: Color32,
    pub hairline: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub hover: Color32,
    pub type_concept: Color32,
    pub type_concept_bg: Color32,
    pub type_formula: Color32,
    pub type_formula_bg: Color32,
    pub type_problem: Color32,
    pub type_problem_bg: Color32,
    pub type_pitfall: Color32,
    pub type_pitfall_bg: Color32,
    pub danger: Color32,
    pub ok: Color32,
    pub md_code_bg: Color32,
    pub md_math_bg: Color32,
    pub md_quote_bg: Color32,
}

pub static LIGHT: Palette = Palette {
    bg: Color32::from_rgba_premultiplied(146, 145, 143, 152),
    surface: Color32::from_rgba_premultiplied(208, 208, 208, 208),
    surface_soft: Color32::from_rgba_premultiplied(150, 150, 150, 150),
    ink: Color32::from_rgb(35, 37, 42),
    strong: Color32::from_rgb(16, 17, 20),
    muted: Color32::from_rgba_premultiplied(99, 103, 112, 230),
    hairline: Color32::from_rgba_premultiplied(0, 0, 0, 36),
    accent: Color32::from_rgb(58, 85, 192),
    accent_soft: Color32::from_rgba_premultiplied(10, 15, 35, 46),
    hover: Color32::from_rgba_premultiplied(0, 0, 0, 18),
    type_concept: Color32::from_rgb(58, 85, 192),
    type_concept_bg: Color32::from_rgba_premultiplied(184, 187, 198, 200),
    type_formula: Color32::from_rgb(29, 122, 107),
    type_formula_bg: Color32::from_rgba_premultiplied(179, 191, 187, 200),
    type_problem: Color32::from_rgb(160, 100, 12),
    type_problem_bg: Color32::from_rgba_premultiplied(197, 189, 174, 200),
    type_pitfall: Color32::from_rgb(169, 59, 59),
    type_pitfall_bg: Color32::from_rgba_premultiplied(196, 182, 182, 200),
    danger: Color32::from_rgb(176, 58, 58),
    ok: Color32::from_rgb(46, 125, 91),
    md_code_bg: Color32::from_rgba_premultiplied(130, 130, 130, 130),
    md_math_bg: Color32::from_rgba_premultiplied(120, 120, 120, 120),
    md_quote_bg: Color32::from_rgba_premultiplied(120, 120, 120, 120),
};

pub static DARK: Palette = Palette {
    bg: Color32::from_rgba_premultiplied(13, 14, 15, 150),
    surface: Color32::from_rgba_premultiplied(30, 31, 34, 200),
    surface_soft: Color32::from_rgba_premultiplied(31, 32, 36, 160),
    ink: Color32::from_rgb(232, 234, 240),
    strong: Color32::from_rgb(255, 255, 255),
    muted: Color32::from_rgba_premultiplied(131, 134, 143, 230),
    hairline: Color32::from_rgba_premultiplied(26, 26, 26, 26),
    accent: Color32::from_rgb(105, 140, 255),
    accent_soft: Color32::from_rgba_premultiplied(23, 30, 55, 55),
    hover: Color32::from_rgba_premultiplied(14, 14, 14, 14),
    type_concept: Color32::from_rgb(120, 155, 255),
    type_concept_bg: Color32::from_rgba_premultiplied(26, 33, 55, 55),
    type_formula: Color32::from_rgb(75, 200, 165),
    type_formula_bg: Color32::from_rgba_premultiplied(15, 39, 32, 50),
    type_problem: Color32::from_rgb(230, 170, 75),
    type_problem_bg: Color32::from_rgba_premultiplied(45, 33, 15, 50),
    type_pitfall: Color32::from_rgb(240, 105, 105),
    type_pitfall_bg: Color32::from_rgba_premultiplied(47, 21, 21, 50),
    danger: Color32::from_rgb(240, 105, 105),
    ok: Color32::from_rgb(90, 200, 150),
    md_code_bg: Color32::from_rgba_premultiplied(16, 16, 16, 16),
    md_math_bg: Color32::from_rgba_premultiplied(12, 16, 30, 30),
    md_quote_bg: Color32::from_rgba_premultiplied(12, 12, 12, 12),
};

static DARK_MODE: AtomicBool = AtomicBool::new(true);

pub fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

pub fn set_mode(dark: bool) {
    DARK_MODE.store(dark, Ordering::Relaxed);
}

pub fn current() -> &'static Palette {
    if is_dark() {
        &DARK
    } else {
        &LIGHT
    }
}

/// 给界面代码用的快捷函数。
pub mod palette {
    use eframe::egui::Color32;

    macro_rules! color {
        ($name:ident, $field:ident) => {
            pub fn $name() -> Color32 {
                super::current().$field
            }
        };
    }

    color!(bg, bg);
    color!(surface, surface);
    color!(surface_soft, surface_soft);
    color!(ink, ink);
    color!(strong, strong);
    color!(muted, muted);
    color!(hairline, hairline);
    color!(accent, accent);
    color!(accent_soft, accent_soft);
    color!(hover, hover);
    color!(type_concept, type_concept);
    color!(type_concept_bg, type_concept_bg);
    color!(type_formula, type_formula);
    color!(type_formula_bg, type_formula_bg);
    color!(type_problem, type_problem);
    color!(type_problem_bg, type_problem_bg);
    color!(type_pitfall, type_pitfall);
    color!(type_pitfall_bg, type_pitfall_bg);
    color!(danger, danger);
    color!(ok, ok);
    color!(md_code_bg, md_code_bg);
    color!(md_math_bg, md_math_bg);
    color!(md_quote_bg, md_quote_bg);
}

pub use crate::db::{NODE_TYPES, REL_TYPES};

pub fn type_palette(node_type: &str) -> (Color32, Color32) {
    match node_type {
        "Formula" => (palette::type_formula(), palette::type_formula_bg()),
        "Problem" => (palette::type_problem(), palette::type_problem_bg()),
        "Pitfall" => (palette::type_pitfall(), palette::type_pitfall_bg()),
        _ => (palette::type_concept(), palette::type_concept_bg()),
    }
}

pub fn type_zh(node_type: &str) -> &'static str {
    NODE_TYPES
        .iter()
        .find(|(k, _)| *k == node_type)
        .map(|(_, v)| *v)
        .unwrap_or("未知")
}

pub fn rel_zh(rel: &str) -> &'static str {
    REL_TYPES
        .iter()
        .find(|(k, _)| *k == rel)
        .map(|(_, v)| *v)
        .unwrap_or("未知")
}

fn make_style(dark: bool) -> egui::Style {
    let p = if dark { &DARK } else { &LIGHT };
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };

    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.extreme_bg_color = if dark {
        Color32::from_rgba_unmultiplied(255, 255, 255, 18)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 150)
    };
    v.faint_bg_color = p.surface_soft;
    v.override_text_color = Some(p.ink);
    v.weak_text_color = Some(p.muted);
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.hyperlink_color = p.accent;
    v.error_fg_color = p.danger;
    v.warn_fg_color = if dark {
        Color32::from_rgb(230, 170, 75)
    } else {
        Color32::from_rgb(160, 100, 12)
    };
    v.window_corner_radius = CornerRadius::same(12);
    v.window_stroke = Stroke::new(1.0, p.hairline);
    v.menu_corner_radius = CornerRadius::same(8);
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 10],
        blur: 30,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 90 } else { 26 }),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 20,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 70 } else { 20 }),
    };

    {
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = p.surface;
        w.noninteractive.bg_stroke = Stroke::new(1.0, p.hairline);
        w.noninteractive.fg_stroke = Stroke::new(1.0, p.ink);

        if dark {
            w.inactive.weak_bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 10);
            w.inactive.bg_fill = Color32::from_rgb(52, 54, 60);
            w.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(80, 82, 90));
            w.hovered.bg_fill = Color32::from_rgb(66, 68, 76);
            w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(110, 114, 124));
            w.open.bg_fill = Color32::from_rgb(66, 68, 76);
            w.open.bg_stroke = Stroke::new(1.0, Color32::from_rgb(110, 114, 124));
        } else {
            w.inactive.weak_bg_fill = Color32::TRANSPARENT;
            w.inactive.bg_fill = Color32::from_rgb(240, 238, 233);
            w.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(231, 228, 221));
            w.hovered.bg_fill = Color32::from_rgb(242, 240, 235);
            w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(214, 210, 202));
            w.open.bg_fill = Color32::from_rgb(242, 240, 235);
            w.open.bg_stroke = Stroke::new(1.0, Color32::from_rgb(214, 210, 202));
        }
        w.hovered.weak_bg_fill = p.hover;
        w.open.weak_bg_fill = p.hover;
        w.inactive.corner_radius = CornerRadius::same(8);
        w.inactive.fg_stroke = Stroke::new(1.0, p.ink);
        w.hovered.corner_radius = CornerRadius::same(8);
        w.hovered.fg_stroke = Stroke::new(1.5, p.ink);
        w.active.weak_bg_fill = p.accent_soft;
        w.active.bg_fill = p.accent_soft;
        w.active.bg_stroke = Stroke::new(1.0, p.accent);
        w.active.corner_radius = CornerRadius::same(8);
        w.active.fg_stroke = Stroke::new(1.5, p.accent);
        w.open.corner_radius = CornerRadius::same(8);
        w.open.fg_stroke = Stroke::new(1.0, p.ink);
    }

    let mut style = egui::Style {
        visuals: v,
        ..Default::default()
    };
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size.y = 26.0;
    style.spacing.menu_margin = Margin::same(8);
    style.spacing.window_margin = Margin::same(16);
    style.spacing.indent = 16.0;
    style.text_styles = [
        (egui::TextStyle::Heading, FontId::new(24.0, egui::FontFamily::Proportional)),
        (egui::TextStyle::Body, FontId::new(14.5, egui::FontFamily::Proportional)),
        (egui::TextStyle::Button, FontId::new(14.0, egui::FontFamily::Proportional)),
        (egui::TextStyle::Small, FontId::new(11.5, egui::FontFamily::Proportional)),
        (egui::TextStyle::Monospace, FontId::new(13.0, egui::FontFamily::Monospace)),
    ]
    .into();
    style
}

/// 安装两套 style，并让 egui 跟随系统外观。
pub fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::System);
    set_mode(ctx.theme() == egui::Theme::Dark);
    ctx.set_style_of(egui::Theme::Dark, make_style(true));
    ctx.set_style_of(egui::Theme::Light, make_style(false));
}
