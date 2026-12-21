//! Maps DisCrab's `ThemeConfig` (all 6 presets + custom overrides) onto `egui::Visuals`.

use discrab_core::theme::ThemeConfig;
use egui::{Color32, CornerRadius, Stroke, Style, Visuals};

#[derive(Debug, Clone, Copy)]
pub struct ResolvedPalette {
    pub bg_primary: Color32,
    pub bg_secondary: Color32,
    pub bg_tertiary: Color32,
    pub text_primary: Color32,
    pub text_muted: Color32,
    pub accent_primary: Color32,
    pub accent_secondary: Color32,
    pub border_subtle: Color32,
    pub danger: Color32,
    pub success: Color32,
    pub warning: Color32,
    pub radius: u8,
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

impl ResolvedPalette {
    pub fn from_config(cfg: &ThemeConfig) -> Self {
        Self {
            bg_primary: rgb(cfg.bg_primary),
            bg_secondary: rgb(cfg.bg_surface),
            bg_tertiary: rgb(cfg.bg_elevated),
            text_primary: rgb(cfg.text_primary),
            text_muted: rgb(cfg.text_muted),
            accent_primary: rgb(cfg.accent_primary),
            accent_secondary: rgb(cfg.accent_secondary),
            border_subtle: rgb(cfg.border_color),
            danger: Color32::from_rgb(239, 68, 68),
            success: Color32::from_rgb(16, 185, 129),
            warning: Color32::from_rgb(245, 158, 11),
            radius: cfg.card_radius.clamp(0.0, 20.0) as u8,
        }
    }
}

pub fn with_alpha(c: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
}

pub fn apply_theme(ctx: &egui::Context, cfg: &ThemeConfig) -> ResolvedPalette {
    let pal = ResolvedPalette::from_config(cfg);
    let btn_radius = cfg.button_radius.clamp(0.0, 16.0) as u8;

    let mut visuals = Visuals::dark();
    visuals.window_fill = pal.bg_secondary;
    visuals.panel_fill = pal.bg_primary;
    visuals.faint_bg_color = pal.bg_secondary;
    visuals.extreme_bg_color = pal.bg_primary;
    visuals.override_text_color = Some(pal.text_primary);
    visuals.window_corner_radius = CornerRadius::same(pal.radius);
    visuals.window_stroke = Stroke::new(1.0, pal.border_subtle);

    visuals.selection.bg_fill = with_alpha(pal.accent_primary, 70);
    visuals.selection.stroke = Stroke::new(1.2, pal.accent_primary);

    visuals.widgets.noninteractive.bg_fill = pal.bg_secondary;
    visuals.widgets.noninteractive.weak_bg_fill = pal.bg_secondary;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, pal.text_primary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(btn_radius);

    visuals.widgets.inactive.bg_fill = pal.bg_tertiary;
    visuals.widgets.inactive.weak_bg_fill = pal.bg_tertiary;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border_subtle);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, pal.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(btn_radius);

    visuals.widgets.hovered.bg_fill = with_alpha(pal.accent_primary, 45);
    visuals.widgets.hovered.weak_bg_fill = with_alpha(pal.accent_primary, 35);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.2, pal.accent_primary);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, pal.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(btn_radius);

    visuals.widgets.active.bg_fill = with_alpha(pal.accent_primary, 90);
    visuals.widgets.active.weak_bg_fill = with_alpha(pal.accent_primary, 75);
    visuals.widgets.active.bg_stroke = Stroke::new(1.4, pal.accent_primary);
    visuals.widgets.active.fg_stroke = Stroke::new(1.2, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(btn_radius);

    let mut style = Style::default();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    ctx.set_style(style);

    ctx.set_pixels_per_point(
        ctx.native_pixels_per_point().unwrap_or(1.0) * cfg.ui_scale.clamp(0.85, 1.35),
    );

    pal
}
