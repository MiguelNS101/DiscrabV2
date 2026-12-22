//! Crisp geometric vector icons painted via `egui::Painter` + embedded DisCrab logo texture.
//! Eliminates all missing-font tofu boxes (`□`) across Windows & Linux.

use crate::theme::with_alpha;
use egui::{pos2, vec2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Stroke, Vec2};

/// Loads the embedded DisCrab V2 PNG icon once as a GPU texture for Titlebar, Lobby, Overlay, and Modals.
pub fn load_brand_logo_texture(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let png_bytes = include_bytes!("../../../public/app-icon.png");
    let img = image::load_from_memory(png_bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let color_image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &img.into_raw());
    Some(ctx.load_texture("discrab_brand_logo", color_image, egui::TextureOptions::LINEAR))
}

/// Decodes and caches the embedded DisCrab V2 icon once as `egui::IconData` for OS windows (Pop-Outs, etc.).
pub fn load_brand_window_icon() -> Option<std::sync::Arc<egui::IconData>> {
    static ICON_CACHE: std::sync::OnceLock<Option<std::sync::Arc<egui::IconData>>> =
        std::sync::OnceLock::new();
    ICON_CACHE
        .get_or_init(|| {
            let png_bytes = include_bytes!("../../../public/app-icon.png");
            let img = image::load_from_memory(png_bytes).ok()?.to_rgba8();
            let (width, height) = img.dimensions();
            Some(std::sync::Arc::new(egui::IconData {
                rgba: img.into_raw(),
                width,
                height,
            }))
        })
        .clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorIcon {
    Minimize,
    Maximize,
    Restore,
    Close,
    Pin,
    Palette,
    Signal,
    Download,
    Refresh,
    Monitor,
    Window,
    Camera,
    Play,
    Stop,
    Pause,
    Eye,
    EyeOff,
    PopOut,
    Focus,
    Grid,
    Chat,
    Link,
    Attach,
    VolumeOn,
    VolumeMuted,
    Mirror,
    Sliders,
    Overlay,
    Fullscreen,
    ExitFullscreen,
}

/// Paints a crisp vector icon centered inside `rect`.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: VectorIcon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.5;
    let stroke = Stroke::new(1.5, color);
    let thin = Stroke::new(1.25, color);

    match icon {
        VectorIcon::Minimize => {
            painter.line_segment([pos2(c.x - s * 0.65, c.y + s * 0.15), pos2(c.x + s * 0.65, c.y + s * 0.15)], stroke);
        }
        VectorIcon::Maximize => {
            let r = Rect::from_center_size(c, Vec2::splat(s * 1.25));
            painter.rect_stroke(r, CornerRadius::same(2), thin, egui::StrokeKind::Middle);
        }
        VectorIcon::Restore => {
            let back = Rect::from_center_size(c + vec2(s * 0.18, -s * 0.18), Vec2::splat(s * 0.95));
            let front = Rect::from_center_size(c + vec2(-s * 0.14, s * 0.14), Vec2::splat(s * 0.95));
            painter.rect_stroke(back, CornerRadius::same(1), thin, egui::StrokeKind::Middle);
            painter.rect_stroke(front, CornerRadius::same(1), thin, egui::StrokeKind::Middle);
        }
        VectorIcon::Close => {
            let d = s * 0.56;
            painter.line_segment([pos2(c.x - d, c.y - d), pos2(c.x + d, c.y + d)], stroke);
            painter.line_segment([pos2(c.x + d, c.y - d), pos2(c.x - d, c.y + d)], stroke);
        }
        VectorIcon::Pin => {
            painter.circle_stroke(pos2(c.x, c.y - s * 0.28), s * 0.34, thin);
            painter.line_segment([pos2(c.x - s * 0.45, c.y + s * 0.12), pos2(c.x + s * 0.45, c.y + s * 0.12)], thin);
            painter.line_segment([pos2(c.x, c.y + s * 0.12), pos2(c.x, c.y + s * 0.72)], stroke);
        }
        VectorIcon::Palette => {
            painter.circle_stroke(c, s * 0.72, thin);
            painter.circle_filled(pos2(c.x - s * 0.24, c.y - s * 0.2), s * 0.14, color);
            painter.circle_filled(pos2(c.x + s * 0.24, c.y - s * 0.2), s * 0.14, color);
            painter.circle_filled(pos2(c.x, c.y + s * 0.24), s * 0.14, color);
        }
        VectorIcon::Signal => {
            let w = s * 0.24;
            let base_y = c.y + s * 0.62;
            for (i, frac) in [(0, 0.42_f32), (1, 0.72_f32), (2, 1.05_f32)] {
                let x = c.x - s * 0.55 + i as f32 * s * 0.44;
                let h = s * frac;
                let bar = Rect::from_min_max(pos2(x, base_y - h), pos2(x + w, base_y));
                painter.rect_filled(bar, CornerRadius::same(1), color);
            }
        }
        VectorIcon::Download => {
            painter.line_segment([pos2(c.x, c.y - s * 0.62), pos2(c.x, c.y + s * 0.28)], stroke);
            painter.line_segment([pos2(c.x - s * 0.36, c.y - s * 0.04), pos2(c.x, c.y + s * 0.32)], stroke);
            painter.line_segment([pos2(c.x + s * 0.36, c.y - s * 0.04), pos2(c.x, c.y + s * 0.32)], stroke);
            painter.line_segment([pos2(c.x - s * 0.55, c.y + s * 0.62), pos2(c.x + s * 0.55, c.y + s * 0.62)], stroke);
        }
        VectorIcon::Refresh => {
            let pts: Vec<Pos2> = (0..=10)
                .map(|i| {
                    let a = -0.35 + (i as f32 / 10.0) * std::f32::consts::PI * 1.55;
                    pos2(c.x + a.cos() * s * 0.58, c.y + a.sin() * s * 0.58)
                })
                .collect();
            painter.add(egui::Shape::line(pts, thin));
            let tip = pos2(c.x + s * 0.55, c.y - s * 0.2);
            painter.line_segment([tip, pos2(tip.x - s * 0.32, tip.y - s * 0.08)], thin);
            painter.line_segment([tip, pos2(tip.x - s * 0.04, tip.y - s * 0.35)], thin);
        }
        VectorIcon::Monitor => {
            let screen = Rect::from_center_size(pos2(c.x, c.y - s * 0.14), vec2(s * 1.45, s * 1.0));
            painter.rect_stroke(screen, CornerRadius::same(2), thin, egui::StrokeKind::Middle);
            painter.line_segment([pos2(c.x, c.y + s * 0.38), pos2(c.x, c.y + s * 0.66)], thin);
            painter.line_segment([pos2(c.x - s * 0.42, c.y + s * 0.66), pos2(c.x + s * 0.42, c.y + s * 0.66)], thin);
        }
        VectorIcon::Window => {
            let win = Rect::from_center_size(c, vec2(s * 1.4, s * 1.15));
            painter.rect_stroke(win, CornerRadius::same(2), thin, egui::StrokeKind::Middle);
            let bar_y = win.top() + s * 0.35;
            painter.line_segment([pos2(win.left(), bar_y), pos2(win.right(), bar_y)], thin);
            painter.circle_filled(pos2(win.left() + s * 0.24, win.top() + s * 0.18), 1.3, color);
            painter.circle_filled(pos2(win.left() + s * 0.48, win.top() + s * 0.18), 1.3, color);
        }
        VectorIcon::Camera => {
            let body = Rect::from_center_size(pos2(c.x - s * 0.16, c.y), vec2(s * 1.05, s * 0.88));
            painter.rect_stroke(body, CornerRadius::same(2), thin, egui::StrokeKind::Middle);
            let lens = vec![
                pos2(body.right(), c.y - s * 0.14),
                pos2(c.x + s * 0.72, c.y - s * 0.36),
                pos2(c.x + s * 0.72, c.y + s * 0.36),
                pos2(body.right(), c.y + s * 0.14),
            ];
            painter.add(egui::Shape::closed_line(lens, thin));
        }
        VectorIcon::Play => {
            let tri = vec![
                pos2(c.x - s * 0.38, c.y - s * 0.56),
                pos2(c.x + s * 0.56, c.y),
                pos2(c.x - s * 0.38, c.y + s * 0.56),
            ];
            painter.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        VectorIcon::Stop => {
            let sq = Rect::from_center_size(c, Vec2::splat(s * 0.96));
            painter.rect_filled(sq, CornerRadius::same(2), color);
        }
        VectorIcon::Pause => {
            let bw = s * 0.28;
            let bh = s * 1.05;
            let left = Rect::from_center_size(pos2(c.x - s * 0.28, c.y), vec2(bw, bh));
            let right = Rect::from_center_size(pos2(c.x + s * 0.28, c.y), vec2(bw, bh));
            painter.rect_filled(left, CornerRadius::same(1), color);
            painter.rect_filled(right, CornerRadius::same(1), color);
        }
        VectorIcon::Eye | VectorIcon::EyeOff => {
            let oval = Rect::from_center_size(c, vec2(s * 1.45, s * 0.82));
            painter.rect_stroke(oval, CornerRadius::same((s * 0.45) as u8), thin, egui::StrokeKind::Middle);
            painter.circle_filled(c, s * 0.22, color);
            if icon == VectorIcon::EyeOff {
                painter.line_segment([pos2(c.x - s * 0.65, c.y + s * 0.52), pos2(c.x + s * 0.65, c.y - s * 0.52)], stroke);
            }
        }
        VectorIcon::PopOut => {
            let box_r = Rect::from_center_size(c + vec2(-s * 0.1, s * 0.1), Vec2::splat(s * 1.05));
            painter.rect_stroke(box_r, CornerRadius::same(2), thin, egui::StrokeKind::Middle);
            let tip = pos2(c.x + s * 0.66, c.y - s * 0.66);
            painter.line_segment([pos2(c.x, c.y), tip], stroke);
            painter.line_segment([tip, pos2(tip.x - s * 0.42, tip.y)], thin);
            painter.line_segment([tip, pos2(tip.x, tip.y + s * 0.42)], thin);
        }
        VectorIcon::Focus => {
            let d = s * 0.62;
            let leg = s * 0.34;
            // 4 corner brackets
            painter.line_segment([pos2(c.x - d, c.y - d), pos2(c.x - d + leg, c.y - d)], thin);
            painter.line_segment([pos2(c.x - d, c.y - d), pos2(c.x - d, c.y - d + leg)], thin);
            painter.line_segment([pos2(c.x + d, c.y - d), pos2(c.x + d - leg, c.y - d)], thin);
            painter.line_segment([pos2(c.x + d, c.y - d), pos2(c.x + d, c.y - d + leg)], thin);
            painter.line_segment([pos2(c.x - d, c.y + d), pos2(c.x - d + leg, c.y + d)], thin);
            painter.line_segment([pos2(c.x - d, c.y + d), pos2(c.x - d, c.y + d - leg)], thin);
            painter.line_segment([pos2(c.x + d, c.y + d), pos2(c.x + d - leg, c.y + d)], thin);
            painter.line_segment([pos2(c.x + d, c.y + d), pos2(c.x + d, c.y + d - leg)], thin);
        }
        VectorIcon::Grid => {
            let sz = s * 0.48;
            let off = s * 0.34;
            for (dx, dy) in [(-off, -off), (off, -off), (-off, off), (off, off)] {
                let r = Rect::from_center_size(c + vec2(dx, dy), Vec2::splat(sz));
                painter.rect_stroke(r, CornerRadius::same(1), thin, egui::StrokeKind::Middle);
            }
        }
        VectorIcon::Chat => {
            let r = Rect::from_center_size(pos2(c.x, c.y - s * 0.08), vec2(s * 1.4, s * 1.05));
            painter.rect_stroke(r, CornerRadius::same(3), thin, egui::StrokeKind::Middle);
            painter.line_segment([pos2(c.x - s * 0.3, r.bottom()), pos2(c.x - s * 0.48, c.y + s * 0.72)], thin);
            painter.line_segment([pos2(c.x - s * 0.48, c.y + s * 0.72), pos2(c.x - s * 0.02, r.bottom())], thin);
        }
        VectorIcon::Link => {
            let l = Rect::from_center_size(pos2(c.x - s * 0.28, c.y), vec2(s * 0.78, s * 0.56));
            let r = Rect::from_center_size(pos2(c.x + s * 0.28, c.y), vec2(s * 0.78, s * 0.56));
            painter.rect_stroke(l, CornerRadius::same(4), thin, egui::StrokeKind::Middle);
            painter.rect_stroke(r, CornerRadius::same(4), thin, egui::StrokeKind::Middle);
        }
        VectorIcon::Attach => {
            let r = Rect::from_center_size(c, vec2(s * 0.68, s * 1.3));
            painter.rect_stroke(r, CornerRadius::same(4), thin, egui::StrokeKind::Middle);
        }
        VectorIcon::VolumeOn | VectorIcon::VolumeMuted => {
            let cone = vec![
                pos2(c.x - s * 0.62, c.y - s * 0.22),
                pos2(c.x - s * 0.28, c.y - s * 0.22),
                pos2(c.x + s * 0.08, c.y - s * 0.56),
                pos2(c.x + s * 0.08, c.y + s * 0.56),
                pos2(c.x - s * 0.28, c.y + s * 0.22),
                pos2(c.x - s * 0.62, c.y + s * 0.22),
            ];
            painter.add(egui::Shape::closed_line(cone, thin));
            if icon == VectorIcon::VolumeOn {
                painter.line_segment([pos2(c.x + s * 0.34, c.y - s * 0.28), pos2(c.x + s * 0.34, c.y + s * 0.28)], thin);
                painter.line_segment([pos2(c.x + s * 0.6, c.y - s * 0.46), pos2(c.x + s * 0.6, c.y + s * 0.46)], thin);
            } else {
                painter.line_segment([pos2(c.x + s * 0.26, c.y - s * 0.3), pos2(c.x + s * 0.68, c.y + s * 0.3)], stroke);
                painter.line_segment([pos2(c.x + s * 0.68, c.y - s * 0.3), pos2(c.x + s * 0.26, c.y + s * 0.3)], stroke);
            }
        }
        VectorIcon::Mirror => {
            painter.line_segment([pos2(c.x - s * 0.62, c.y), pos2(c.x + s * 0.62, c.y)], thin);
            painter.line_segment([pos2(c.x - s * 0.62, c.y), pos2(c.x - s * 0.28, c.y - s * 0.32)], thin);
            painter.line_segment([pos2(c.x - s * 0.62, c.y), pos2(c.x - s * 0.28, c.y + s * 0.32)], thin);
            painter.line_segment([pos2(c.x + s * 0.62, c.y), pos2(c.x + s * 0.28, c.y - s * 0.32)], thin);
            painter.line_segment([pos2(c.x + s * 0.62, c.y), pos2(c.x + s * 0.28, c.y + s * 0.32)], thin);
        }
        VectorIcon::Sliders => {
            for (dy, knob_x) in [(-s * 0.42, -s * 0.2), (0.0, s * 0.25), (s * 0.42, -s * 0.1)] {
                painter.line_segment([pos2(c.x - s * 0.62, c.y + dy), pos2(c.x + s * 0.62, c.y + dy)], thin);
                painter.circle_filled(pos2(c.x + knob_x, c.y + dy), s * 0.16, color);
            }
        }
        VectorIcon::Overlay => {
            let outer = Rect::from_center_size(c, vec2(s * 1.48, s * 1.16));
            painter.rect_stroke(outer, CornerRadius::same(2), thin, egui::StrokeKind::Middle);
            let hud = Rect::from_center_size(pos2(c.x + s * 0.22, c.y + s * 0.12), vec2(s * 0.72, s * 0.54));
            painter.rect_filled(hud, CornerRadius::same(1), with_alpha(color, 95));
            painter.rect_stroke(hud, CornerRadius::same(1), thin, egui::StrokeKind::Middle);
        }
        VectorIcon::Fullscreen => {
            let d = s * 0.66;
            let leg = s * 0.42;
            // 4 crisp outward corner brackets + diagonal hint
            painter.line_segment([pos2(c.x - d, c.y - d), pos2(c.x - d + leg, c.y - d)], stroke);
            painter.line_segment([pos2(c.x - d, c.y - d), pos2(c.x - d, c.y - d + leg)], stroke);
            painter.line_segment([pos2(c.x + d, c.y - d), pos2(c.x + d - leg, c.y - d)], stroke);
            painter.line_segment([pos2(c.x + d, c.y - d), pos2(c.x + d, c.y - d + leg)], stroke);
            painter.line_segment([pos2(c.x - d, c.y + d), pos2(c.x - d + leg, c.y + d)], stroke);
            painter.line_segment([pos2(c.x - d, c.y + d), pos2(c.x - d, c.y + d - leg)], stroke);
            painter.line_segment([pos2(c.x + d, c.y + d), pos2(c.x + d - leg, c.y + d)], stroke);
            painter.line_segment([pos2(c.x + d, c.y + d), pos2(c.x + d, c.y + d - leg)], stroke);
        }
        VectorIcon::ExitFullscreen => {
            let d = s * 0.22;
            let leg = s * 0.46;
            // 4 inward-pointing corner brackets
            painter.line_segment([pos2(c.x - d, c.y - d), pos2(c.x - d - leg, c.y - d)], stroke);
            painter.line_segment([pos2(c.x - d, c.y - d), pos2(c.x - d, c.y - d - leg)], stroke);
            painter.line_segment([pos2(c.x + d, c.y - d), pos2(c.x + d + leg, c.y - d)], stroke);
            painter.line_segment([pos2(c.x + d, c.y - d), pos2(c.x + d, c.y - d - leg)], stroke);
            painter.line_segment([pos2(c.x - d, c.y + d), pos2(c.x - d - leg, c.y + d)], stroke);
            painter.line_segment([pos2(c.x - d, c.y + d), pos2(c.x - d, c.y + d + leg)], stroke);
            painter.line_segment([pos2(c.x + d, c.y + d), pos2(c.x + d + leg, c.y + d)], stroke);
            painter.line_segment([pos2(c.x + d, c.y + d), pos2(c.x + d, c.y + d + leg)], stroke);
        }
    }
}

/// Compact clickable icon button with crisp vector glyph and hover/active feedback.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: VectorIcon,
    tooltip: &str,
    tint: Color32,
    active: bool,
    size: Vec2,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let fill = if active {
            with_alpha(tint, 44)
        } else if hovered {
            with_alpha(tint, 28)
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if active {
            Stroke::new(1.0, with_alpha(tint, 180))
        } else if hovered {
            Stroke::new(1.0, with_alpha(tint, 90))
        } else {
            Stroke::NONE
        };
        ui.painter().rect(rect, CornerRadius::same(6), fill, stroke, egui::StrokeKind::Middle);
        let icon_color = if active || hovered {
            tint
        } else {
            ui.visuals().text_color()
        };
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(size.y.min(size.x) * 0.56));
        paint_icon(ui.painter(), icon_rect, icon, icon_color);
    }
    response.on_hover_text(tooltip)
}

/// Centered full-width or compact pill button with optional vector icon and crisp centered label.
#[allow(clippy::too_many_arguments)]
pub fn centered_action_button(
    ui: &mut egui::Ui,
    icon: Option<VectorIcon>,
    label: &str,
    fill: Color32,
    stroke_color: Color32,
    text_color: Color32,
    size: Vec2,
    enabled: bool,
) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let hovered = enabled && response.hovered();
        let bg = if !enabled {
            with_alpha(fill, 95)
        } else if hovered {
            Color32::from_rgba_unmultiplied(
                fill.r().saturating_add(16),
                fill.g().saturating_add(16),
                fill.b().saturating_add(16),
                fill.a().max(220),
            )
        } else {
            fill
        };
        let border = if hovered {
            Stroke::new(1.2, text_color)
        } else {
            Stroke::new(1.0, stroke_color)
        };
        ui.painter()
            .rect(rect, CornerRadius::same(8), bg, border, egui::StrokeKind::Middle);

        let fg = if enabled {
            text_color
        } else {
            with_alpha(text_color, 130)
        };
        let font = FontId::proportional(13.0);
        let galley = ui.painter().layout_no_wrap(label.to_string(), font, fg);
        let icon_w = if icon.is_some() { 15.0 } else { 0.0 };
        let gap = if icon.is_some() && !label.is_empty() { 7.0 } else { 0.0 };
        let total_w = icon_w + gap + galley.size().x;
        let start_x = rect.center().x - total_w * 0.5;

        if let Some(ic) = icon {
            let icon_rect = Rect::from_center_size(
                pos2(start_x + icon_w * 0.5, rect.center().y),
                Vec2::splat(13.0),
            );
            paint_icon(ui.painter(), icon_rect, ic, fg);
        }

        let text_pos = pos2(
            start_x + icon_w + gap,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text_pos, galley, fg);
    }
    response
}
