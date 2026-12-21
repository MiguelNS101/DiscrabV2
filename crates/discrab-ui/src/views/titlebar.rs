//! Frameless custom OS titlebar with vector icons, embedded brand logo, and audio spectrum widget.

use crate::icons::{icon_button, VectorIcon};
use crate::state::{DisCrabUiState, UiAction};
use crate::theme::ResolvedPalette;
use crossbeam_channel::Sender;
use discrab_core::APP_VERSION;
use egui::{Color32, CornerRadius, Frame, Margin, Rect, RichText, Sense, Stroke, Vec2, ViewportCommand};

/// Renders the custom frameless window header with drag-to-move, double-click maximize,
/// embedded DisCrab logo, quick tool icons, and native vector OS window controls.
pub fn render_titlebar(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    state: &mut DisCrabUiState,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
    brand_logo: Option<&egui::TextureHandle>,
) {
    let height = 40.0;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), height),
        Sense::click_and_drag(),
    );

    if response.drag_started_by(egui::PointerButton::Primary) {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if response.double_clicked() && state.in_room {
        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_max));
    }

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, pal.bg_secondary);
    painter.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, pal.border_subtle),
    );

    let inner_rect = rect.shrink2(Vec2::new(12.0, 4.0));
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(inner_rect), |ui| {
        ui.horizontal_centered(|ui| {
            // Left: Embedded DisCrab logo + brand label
            if let Some(tex) = brand_logo {
                ui.add(egui::Image::new((tex.id(), Vec2::splat(22.0))));
            }
            ui.label(
                RichText::new("DisCrab V2")
                    .strong()
                    .size(13.5)
                    .color(pal.text_primary),
            );
            ui.label(
                RichText::new(format!("v{APP_VERSION}"))
                    .size(10.5)
                    .color(pal.accent_primary),
            );

            if state.in_room {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                // Live room pill
                Frame::new()
                    .fill(pal.bg_tertiary)
                    .stroke(Stroke::new(1.0, pal.border_subtle))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(8, 2))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let dot_color = if state.peer_count > 0 {
                                pal.success
                            } else {
                                pal.accent_primary
                            };
                            let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                            ui.painter().circle_filled(dot_r.center(), 3.2, dot_color);
                            ui.label(
                                RichText::new(&state.active_room_name)
                                    .strong()
                                    .size(11.5)
                                    .color(pal.text_primary),
                            );
                            ui.label(
                                RichText::new(format!("• {} online", state.peer_count))
                                    .size(11.0)
                                    .color(if state.peer_count > 0 {
                                        pal.success
                                    } else {
                                        pal.text_muted
                                    }),
                            );
                            if state.memory_mb > 0.1 {
                                ui.label(
                                    RichText::new(format!("• {:.0} MB", state.memory_mb))
                                        .size(10.5)
                                        .color(pal.text_muted),
                                );
                            }
                        });
                    });
            }

            // Right-aligned toolbar & native vector OS window controls
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let win_btn_sz = Vec2::new(28.0, 24.0);

                // Close
                if icon_button(
                    ui,
                    VectorIcon::Close,
                    "Fechar DisCrab",
                    pal.danger,
                    false,
                    win_btn_sz,
                )
                .clicked()
                {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }

                // Maximize / Restore (in workspace mode)
                if state.in_room {
                    let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    if icon_button(
                        ui,
                        if is_max {
                            VectorIcon::Restore
                        } else {
                            VectorIcon::Maximize
                        },
                        "Maximizar / Restaurar",
                        pal.text_primary,
                        false,
                        win_btn_sz,
                    )
                    .clicked()
                    {
                        ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_max));
                    }
                }

                // Minimize
                if icon_button(
                    ui,
                    VectorIcon::Minimize,
                    "Minimizar",
                    pal.text_primary,
                    false,
                    win_btn_sz,
                )
                .clicked()
                {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                }

                ui.add_space(2.0);
                ui.separator();
                ui.add_space(2.0);

                // Always on top toggle
                if icon_button(
                    ui,
                    VectorIcon::Pin,
                    "Manter janela sempre no topo",
                    pal.accent_primary,
                    state.always_on_top,
                    win_btn_sz,
                )
                .clicked()
                {
                    state.always_on_top = !state.always_on_top;
                    ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if state.always_on_top {
                        egui::WindowLevel::AlwaysOnTop
                    } else {
                        egui::WindowLevel::Normal
                    }));
                }

                // Theme Customizer
                if icon_button(
                    ui,
                    VectorIcon::Palette,
                    "Temas e Cores",
                    pal.accent_primary,
                    state.show_theme_modal,
                    win_btn_sz,
                )
                .clicked()
                {
                    state.show_theme_modal = !state.show_theme_modal;
                }

                // Peer Health Inspector (when in room)
                if state.in_room {
                    if icon_button(
                        ui,
                        VectorIcon::Signal,
                        "Saude P2P (QUIC RTT, Perda, Relay/Direto)",
                        pal.success,
                        state.show_peer_health_modal,
                        win_btn_sz,
                    )
                    .clicked()
                    {
                        state.show_peer_health_modal = !state.show_peer_health_modal;
                    }
                }

                // Updater button with highlight if update is available
                let has_update = state
                    .update_info
                    .as_ref()
                    .map(|u| u.has_update)
                    .unwrap_or(false);
                let upd_color = if has_update {
                    pal.warning
                } else {
                    pal.text_muted
                };
                if icon_button(
                    ui,
                    VectorIcon::Download,
                    if has_update {
                        "Nova atualizacao disponivel!"
                    } else {
                        "Atualizador Automatico (GitHub Releases)"
                    },
                    upd_color,
                    state.show_updater_modal || has_update,
                    win_btn_sz,
                )
                .clicked()
                {
                    state.show_updater_modal = !state.show_updater_modal;
                    if state.show_updater_modal && state.update_info.is_none() {
                        state.update_checking = true;
                        let _ = action_tx.send(UiAction::CheckForUpdates);
                    }
                }
            });
        });
    });
}

/// Paints a smooth 14-bar real-time audio spectrum visualizer inside `rect`.
pub fn paint_audio_visualizer(
    painter: &egui::Painter,
    rect: Rect,
    bars: &[f32; 14],
    accent: Color32,
    secondary: Color32,
) {
    let count = bars.len() as f32;
    let gap = 2.0;
    let bar_w = ((rect.width() - gap * (count - 1.0)) / count).max(2.0);

    for (i, &level) in bars.iter().enumerate() {
        let clamped = level.clamp(0.06, 1.0);
        let h = rect.height() * clamped;
        let x = rect.left() + i as f32 * (bar_w + gap);
        let bar_rect = Rect::from_min_max(
            egui::pos2(x, rect.bottom() - h),
            egui::pos2(x + bar_w, rect.bottom()),
        );
        let t = i as f32 / (bars.len() - 1) as f32;
        let color = Color32::from_rgb(
            (accent.r() as f32 * (1.0 - t) + secondary.r() as f32 * t) as u8,
            (accent.g() as f32 * (1.0 - t) + secondary.g() as f32 * t) as u8,
            (accent.b() as f32 * (1.0 - t) + secondary.b() as f32 * t) as u8,
        );
        painter.rect_filled(bar_rect, CornerRadius::same(2), color);
    }
}
