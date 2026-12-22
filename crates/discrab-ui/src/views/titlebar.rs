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

    if response.double_clicked() && state.in_room {
        if state.is_any_main_fullscreen() {
            state.exit_fullscreen();
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
        } else {
            let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(ViewportCommand::Resizable(true));
            ctx.send_viewport_cmd(ViewportCommand::EnableButtons {
                close: true,
                minimized: true,
                maximize: true,
            });
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_max));
        }
    } else if response.drag_started_by(egui::PointerButton::Primary)
        && !state.is_any_main_fullscreen()
    {
        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    }

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, pal.bg_secondary);
    painter.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, pal.border_subtle),
    );

    let inner_rect = rect.shrink2(Vec2::new(12.0, 4.0));
    let total_w = inner_rect.width();
    let compact_titlebar = state.in_room && total_w < 670.0;
    let ultra_narrow = state.in_room && total_w < 540.0;
    let right_controls_w = if state.in_room { 276.0 } else { 184.0 };
    let left_rect = Rect::from_min_max(
        inner_rect.min,
        egui::pos2(
            (inner_rect.max.x - right_controls_w - 6.0).max(inner_rect.min.x + 80.0),
            inner_rect.max.y,
        ),
    );
    let right_rect = Rect::from_min_max(
        egui::pos2(left_rect.max.x + 4.0, inner_rect.min.y),
        inner_rect.max,
    );

    // Left: Embedded DisCrab logo + brand label + responsive live room pill
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(left_rect), |ui| {
        ui.set_clip_rect(left_rect.intersect(ui.clip_rect()));
        ui.horizontal_centered(|ui| {
            if let Some(tex) = brand_logo {
                ui.add(egui::Image::new((tex.id(), Vec2::splat(22.0))));
            }
            if !ultra_narrow {
                ui.label(
                    RichText::new("DisCrab V2")
                        .strong()
                        .size(13.5)
                        .color(pal.text_primary),
                );
            }
            if !compact_titlebar {
                ui.label(
                    RichText::new(format!("v{APP_VERSION}"))
                        .size(10.5)
                        .color(pal.accent_primary),
                );
            }

            if state.in_room {
                if !ultra_narrow {
                    ui.add_space(4.0);
                    ui.separator();
                    ui.add_space(4.0);
                }

                // Live room pill (gracefully compacts on vertical/narrow windows)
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
                            let (dot_r, _) =
                                ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                            ui.painter().circle_filled(dot_r.center(), 3.2, dot_color);
                            let name_max_w = if ultra_narrow {
                                (ui.available_width() - 62.0).max(48.0)
                            } else if compact_titlebar {
                                (ui.available_width() - 78.0).max(60.0)
                            } else {
                                220.0
                            };
                            ui.scope(|ui| {
                                ui.set_max_width(name_max_w.min(220.0));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&state.active_room_name)
                                            .strong()
                                            .size(11.5)
                                            .color(pal.text_primary),
                                    )
                                    .truncate(),
                                );
                            });
                            let online_txt = if ultra_narrow {
                                format!("• {}", state.peer_count)
                            } else {
                                format!("• {} online", state.peer_count)
                            };
                            ui.label(
                                RichText::new(online_txt)
                                    .size(11.0)
                                    .color(if state.peer_count > 0 {
                                        pal.success
                                    } else {
                                        pal.text_muted
                                    }),
                            );
                            if !compact_titlebar && state.memory_mb > 0.1 {
                                ui.label(
                                    RichText::new(format!("• {:.0} MB", state.memory_mb))
                                        .size(10.5)
                                        .color(pal.text_muted),
                                );
                            }
                        });
                    });
            }
        });
    });

    // Right-aligned toolbar & native vector OS window controls (never collides with left content)
    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(right_rect), |ui| {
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
                        if is_max || state.is_any_main_fullscreen() {
                            VectorIcon::Restore
                        } else {
                            VectorIcon::Maximize
                        },
                        "Maximizar / Restaurar janela",
                        pal.text_primary,
                        false,
                        win_btn_sz,
                    )
                    .clicked()
                    {
                        if state.is_any_main_fullscreen() {
                            state.exit_fullscreen();
                            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                        } else {
                            ctx.send_viewport_cmd(ViewportCommand::Resizable(true));
                            ctx.send_viewport_cmd(ViewportCommand::EnableButtons {
                                close: true,
                                minimized: true,
                                maximize: true,
                            });
                            ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_max));
                        }
                    }

                    // True borderless OS Fullscreen toggle (F11)
                    let is_fs = state.is_any_main_fullscreen();
                    if icon_button(
                        ui,
                        if is_fs {
                            VectorIcon::ExitFullscreen
                        } else {
                            VectorIcon::Fullscreen
                        },
                        if is_fs {
                            "Sair da Tela Cheia (F11 / Esc)"
                        } else {
                            "Tela Cheia (F11)"
                        },
                        pal.accent_primary,
                        is_fs,
                        win_btn_sz,
                    )
                    .clicked()
                    {
                        if is_fs {
                            state.exit_fullscreen();
                        } else {
                            state.window_fullscreen = true;
                        }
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
