//! Main Resizable Workspace view:
//! - Simplified Top Bar (`Transmitir Tela` opens lateral popup + `Chat` + `Copiar Convite` + `Sair`)
//! - Unified Lateral Broadcast Popup (Tela / Janela + auto audio / Camera & HDMI with Stop / Quality & FPS / Audio with default Discord exclusion / Anti-Tela Preta / Anti-Ping)
//! - Clean 16:9 GPU StreamGrid with non-overlapping truncated headers and Stop buttons on local streams
//! - Bottom-anchored P2P Chat + Kaomoji + Unlimited File Transfer drawer

use crate::gpu_video::{paint_gpu_video_rect, GpuVideoRegistry};
use crate::icons::{centered_action_button, icon_button, VectorIcon};
use crate::state::{
    ease_out_cubic, ease_out_quart, ActiveDrawer, BroadcastSourceTab, DisCrabUiState,
    StreamDisplayItem, UiAction,
};
use crate::theme::{with_alpha, ResolvedPalette};
use crate::views::hotkey::{poll_hotkey_capture, HotkeyCaptureOutcome};
use crate::views::modals::render_inline_color_controls;
use crate::views::titlebar::paint_audio_visualizer;
use crossbeam_channel::Sender;
use discrab_core::bandwidth::NetworkBandwidthProfile;
use discrab_core::kaomoji::KAOMOJI_CATEGORIES;
use discrab_core::room::{format_shareable_invite, format_shareable_invite_from_ticket};
use discrab_core::types::{
    AudioSourceMode, OverlayHotkey, StreamFps, StreamResolution, StreamSourceKind, WindowCategory,
};
use egui::{Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use std::sync::Arc;
use std::time::Instant;

/// Returns `true` when the workspace is displayed on a vertical/portrait monitor
/// or a narrow window, switching to the mobile-style layout (1-column stacked videos,
/// bottom-docked Chat/Config drawer, and compact 2-row top bar).
pub fn is_portrait_layout(screen_rect: egui::Rect) -> bool {
    let w = screen_rect.width();
    let h = screen_rect.height();
    h > w * 1.05 || w < 820.0
}

pub fn render_workspace(
    ctx: &egui::Context,
    state: &mut DisCrabUiState,
    registry: &Arc<GpuVideoRegistry>,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
    brand_logo: Option<&egui::TextureHandle>,
) {
    let screen_rect = ctx.screen_rect();
    let is_portrait = is_portrait_layout(screen_rect);
    let top_bar_compact = is_portrait || screen_rect.width() < 860.0;

    let view_entering = state.anim.view_entering_room && state.anim.view_t < 0.999;
    let topbar_ease = if view_entering {
        ease_out_cubic((state.anim.view_t / 0.65).clamp(0.0, 1.0))
    } else {
        1.0
    };
    let stage_ease = if view_entering {
        ease_out_quart(((state.anim.view_t - 0.08) / 0.86).clamp(0.0, 1.0))
    } else {
        1.0
    };

    egui::TopBottomPanel::top("broadcast_controls_bar")
        .frame(
            Frame::new()
                .fill(pal.bg_secondary)
                .stroke(Stroke::new(1.0, pal.border_subtle))
                .inner_margin(Margin::symmetric(12, 8)),
        )
        .show(ctx, |ui| {
            if topbar_ease < 0.999 {
                let anim_bar_h = if top_bar_compact { 66.0 } else { 32.0 };
                let (bar_rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), anim_bar_h),
                    egui::Sense::hover(),
                );
                let shifted = bar_rect.translate(Vec2::new(0.0, -(1.0 - topbar_ease) * 10.0));
                let mut child_ui = ui.new_child(egui::UiBuilder::new().max_rect(shifted));
                child_ui.set_clip_rect(
                    bar_rect
                        .expand2(Vec2::new(4.0, 8.0))
                        .intersect(ui.clip_rect()),
                );
                child_ui.multiply_opacity(topbar_ease);
                render_simplified_top_bar(
                    &mut child_ui,
                    state,
                    registry,
                    pal,
                    action_tx,
                    is_portrait,
                );
            } else {
                render_simplified_top_bar(ui, state, registry, pal, action_tx, is_portrait);
            }
        });

    // Animated Workspace Drawer (Transmitir & Opcoes / Chat P2P):
    // - Landscape monitor: docked on the right (`SidePanel::right`)
    // - Portrait / Vertical monitor: docked at the bottom (`TopBottomPanel::bottom`), mobile bottom-sheet style
    let open_t = state.anim.drawer_open_t;
    let open_ease = ease_out_cubic(open_t);
    let tab_ease = ease_out_cubic(state.anim.drawer_tab_t);
    let drawer_to_render = if state.active_drawer != ActiveDrawer::None {
        state.active_drawer
    } else {
        state.anim.displayed_drawer
    };
    let show_drawer = drawer_to_render != ActiveDrawer::None && open_t > 0.001;

    if show_drawer {
        if is_portrait {
            let max_drawer_h = (screen_rect.height() * 0.56).clamp(240.0, 620.0);
            let target_h = state
                .anim
                .target_height_for(drawer_to_render)
                .min(max_drawer_h);
            let current_h = state.anim.drawer_current_height.min(max_drawer_h);
            let is_drawer_animating = (state.active_drawer != ActiveDrawer::None && open_t < 0.999)
                || (state.active_drawer == ActiveDrawer::None && open_t > 0.001)
                || (state.active_drawer != ActiveDrawer::None
                    && (current_h - target_h).abs() > 0.5)
                || state.anim.drawer_tab_t < 0.999;

            if is_drawer_animating {
                let animated_h = (current_h * open_ease).max(1.0);
                let border_alpha = (open_ease * 255.0).round().clamp(0.0, 255.0) as u8;
                egui::TopBottomPanel::bottom("workspace_bottom_drawer")
                    .resizable(false)
                    .exact_height(animated_h)
                    .frame(
                        Frame::new()
                            .fill(pal.bg_secondary)
                            .stroke(Stroke::new(
                                1.0,
                                with_alpha(pal.border_subtle, border_alpha),
                            ))
                            .inner_margin(Margin::ZERO),
                    )
                    .show(ctx, |ui| {
                        let panel_rect = ui.max_rect();
                        ui.set_min_size(panel_rect.size());

                        // Subtle mobile-sheet grab handle pill centered near the top border
                        let handle_alpha = (open_ease * 165.0).round().clamp(0.0, 255.0) as u8;
                        let handle_rect = egui::Rect::from_center_size(
                            egui::pos2(panel_rect.center().x, panel_rect.top() + 7.0),
                            Vec2::new(38.0, 3.5),
                        );
                        ui.painter().rect_filled(
                            handle_rect,
                            CornerRadius::same(2),
                            with_alpha(pal.text_muted, handle_alpha),
                        );

                        let inner_w = (panel_rect.width() - 24.0).max(260.0);
                        let inner_h = (current_h - 26.0).max(120.0);
                        let slide_y = (1.0 - open_ease) * 24.0;
                        let slide_x = (1.0 - tab_ease) * 20.0 * state.anim.drawer_tab_dir;
                        let inner_rect = egui::Rect::from_min_size(
                            egui::pos2(
                                panel_rect.left() + 12.0 + slide_x,
                                panel_rect.top() + 14.0 + slide_y,
                            ),
                            Vec2::new(inner_w, inner_h),
                        );

                        let mut child_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
                        child_ui.set_clip_rect(panel_rect.intersect(ui.clip_rect()));
                        let content_alpha =
                            (open_ease * (0.20 + 0.80 * tab_ease)).clamp(0.0, 1.0);
                        child_ui.multiply_opacity(content_alpha);

                        match drawer_to_render {
                            ActiveDrawer::Broadcast => render_broadcast_drawer(
                                &mut child_ui,
                                state,
                                registry,
                                pal,
                                action_tx,
                            ),
                            ActiveDrawer::Chat => {
                                render_chat_drawer(&mut child_ui, state, pal, action_tx)
                            }
                            ActiveDrawer::None => {}
                        }

                        // Top accent gleam along the rising bottom-sheet edge
                        let motion_intensity =
                            ((1.0 - open_ease).max(1.0 - tab_ease)).clamp(0.0, 1.0);
                        let gleam_alpha = (motion_intensity * open_ease * 195.0)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        if gleam_alpha > 0 {
                            let edge_rect = egui::Rect::from_min_max(
                                panel_rect.min,
                                egui::pos2(panel_rect.right(), panel_rect.top() + 2.0),
                            );
                            ui.painter().rect_filled(
                                edge_rect,
                                CornerRadius::ZERO,
                                with_alpha(pal.accent_primary, gleam_alpha),
                            );
                        }
                    });
            } else {
                let resp = egui::TopBottomPanel::bottom("workspace_bottom_drawer")
                    .resizable(true)
                    .default_height(target_h)
                    .min_height(220.0)
                    .max_height(max_drawer_h)
                    .frame(
                        Frame::new()
                            .fill(pal.bg_secondary)
                            .stroke(Stroke::new(1.0, pal.border_subtle))
                            .inner_margin(Margin {
                                left: 12,
                                right: 12,
                                top: 6,
                                bottom: 10,
                            }),
                    )
                    .show(ctx, |ui| {
                        // Centered mobile-style drag handle indicator
                        let (handle_row, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 8.0),
                            egui::Sense::hover(),
                        );
                        let handle_rect = egui::Rect::from_center_size(
                            handle_row.center(),
                            Vec2::new(38.0, 3.5),
                        );
                        ui.painter().rect_filled(
                            handle_rect,
                            CornerRadius::same(2),
                            with_alpha(pal.text_muted, 130),
                        );

                        match drawer_to_render {
                            ActiveDrawer::Broadcast => {
                                render_broadcast_drawer(ui, state, registry, pal, action_tx)
                            }
                            ActiveDrawer::Chat => render_chat_drawer(ui, state, pal, action_tx),
                            ActiveDrawer::None => {}
                        }
                    });
                let actual_h = resp.response.rect.height();
                if actual_h >= 220.0 {
                    state
                        .anim
                        .record_height(drawer_to_render, actual_h, max_drawer_h);
                }
            }
        } else {
            let target_w = state.anim.target_width_for(drawer_to_render);
            let is_drawer_animating = (state.active_drawer != ActiveDrawer::None && open_t < 0.999)
                || (state.active_drawer == ActiveDrawer::None && open_t > 0.001)
                || (state.active_drawer != ActiveDrawer::None
                    && (state.anim.drawer_current_width - target_w).abs() > 0.5)
                || state.anim.drawer_tab_t < 0.999;

            if is_drawer_animating {
                let animated_w = (state.anim.drawer_current_width * open_ease).max(1.0);
                let border_alpha = (open_ease * 255.0).round().clamp(0.0, 255.0) as u8;
                egui::SidePanel::right("workspace_right_drawer")
                    .resizable(false)
                    .exact_width(animated_w)
                    .frame(
                        Frame::new()
                            .fill(pal.bg_secondary)
                            .stroke(Stroke::new(
                                1.0,
                                with_alpha(pal.border_subtle, border_alpha),
                            ))
                            .inner_margin(Margin::ZERO),
                    )
                    .show(ctx, |ui| {
                        let panel_rect = ui.max_rect();
                        ui.set_min_size(panel_rect.size());

                        let inner_w = (state.anim.drawer_current_width - 24.0).max(276.0);
                        let inner_h = (panel_rect.height() - 24.0).max(60.0);
                        let slide_x = (1.0 - open_ease) * 24.0
                            + (1.0 - tab_ease) * 20.0 * state.anim.drawer_tab_dir;
                        let inner_rect = egui::Rect::from_min_size(
                            egui::pos2(panel_rect.left() + 12.0 + slide_x, panel_rect.top() + 12.0),
                            Vec2::new(inner_w, inner_h),
                        );

                        let mut child_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
                        child_ui.set_clip_rect(panel_rect.intersect(ui.clip_rect()));
                        let content_alpha =
                            (open_ease * (0.20 + 0.80 * tab_ease)).clamp(0.0, 1.0);
                        child_ui.multiply_opacity(content_alpha);

                        match drawer_to_render {
                            ActiveDrawer::Broadcast => render_broadcast_drawer(
                                &mut child_ui,
                                state,
                                registry,
                                pal,
                                action_tx,
                            ),
                            ActiveDrawer::Chat => {
                                render_chat_drawer(&mut child_ui, state, pal, action_tx)
                            }
                            ActiveDrawer::None => {}
                        }

                        // Subtle accent edge gleam along the sliding border that dissolves as it settles
                        let motion_intensity =
                            ((1.0 - open_ease).max(1.0 - tab_ease)).clamp(0.0, 1.0);
                        let gleam_alpha = (motion_intensity * open_ease * 190.0)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                        if gleam_alpha > 0 {
                            let edge_rect = egui::Rect::from_min_max(
                                panel_rect.min,
                                egui::pos2(panel_rect.left() + 2.0, panel_rect.bottom()),
                            );
                            ui.painter().rect_filled(
                                edge_rect,
                                CornerRadius::ZERO,
                                with_alpha(pal.accent_primary, gleam_alpha),
                            );
                        }
                    });
            } else {
                let resp = egui::SidePanel::right("workspace_right_drawer")
                    .resizable(true)
                    .default_width(target_w)
                    .min_width(300.0)
                    .max_width(480.0)
                    .frame(
                        Frame::new()
                            .fill(pal.bg_secondary)
                            .stroke(Stroke::new(1.0, pal.border_subtle))
                            .inner_margin(Margin::same(12)),
                    )
                    .show(ctx, |ui| match drawer_to_render {
                        ActiveDrawer::Broadcast => {
                            render_broadcast_drawer(ui, state, registry, pal, action_tx)
                        }
                        ActiveDrawer::Chat => render_chat_drawer(ui, state, pal, action_tx),
                        ActiveDrawer::None => {}
                    });
                let actual_w = resp.response.rect.width();
                if actual_w >= 300.0 {
                    state.anim.record_width(drawer_to_render, actual_w);
                }
            }
        }
    }

    egui::CentralPanel::default()
        .frame(
            Frame::new()
                .fill(pal.bg_primary)
                .inner_margin(Margin::same(if is_portrait { 10 } else { 12 })),
        )
        .show(ctx, |ui| {
            if stage_ease < 0.999 {
                let stage_rect = ui.available_rect_before_wrap();
                ui.set_min_size(stage_rect.size());
                let shifted = stage_rect.translate(Vec2::new(0.0, (1.0 - stage_ease) * 18.0));
                let mut child_ui = ui.new_child(egui::UiBuilder::new().max_rect(shifted));
                child_ui.set_clip_rect(stage_rect.intersect(ui.clip_rect()));
                child_ui.multiply_opacity(stage_ease);
                render_stream_grid(
                    &mut child_ui,
                    state,
                    registry,
                    pal,
                    action_tx,
                    brand_logo,
                    is_portrait,
                );
            } else {
                render_stream_grid(
                    ui,
                    state,
                    registry,
                    pal,
                    action_tx,
                    brand_logo,
                    is_portrait,
                );
            }
        });
}

/// Ultra-clean simplified top bar: adapts automatically between single-row desktop bar
/// and 2-row mobile/vertical-monitor bar with dedicated Config/Chat bottom-sheet tabs.
fn render_simplified_top_bar(
    ui: &mut egui::Ui,
    state: &mut DisCrabUiState,
    registry: &Arc<GpuVideoRegistry>,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
    is_portrait: bool,
) {
    let avail_w = ui.available_width();
    let compact = is_portrait || avail_w < 860.0;
    let drawer_open = state.active_drawer == ActiveDrawer::Broadcast;
    let chat_active = state.active_drawer == ActiveDrawer::Chat;
    let any_broadcasting =
        state.screen_broadcast_active || !state.active_camera_streams.is_empty();

    let main_label = if any_broadcasting {
        "Transmitindo"
    } else if compact {
        "Transmitir"
    } else {
        "Transmitir Tela"
    };
    let main_fill = if any_broadcasting {
        pal.success
    } else if drawer_open {
        with_alpha(pal.accent_primary, 220)
    } else {
        pal.accent_primary
    };

    if compact {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;

            // Row 1: Primary Transmit button + Stop + Audio meter + Overlay / Convite / Sair
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                if centered_action_button(
                    ui,
                    Some(VectorIcon::Monitor),
                    main_label,
                    main_fill,
                    main_fill,
                    Color32::WHITE,
                    Vec2::new(if any_broadcasting { 122.0 } else { 114.0 }, 30.0),
                    true,
                )
                .on_hover_text("Abrir painel com Tela, Janela, Camera/HDMI, Qualidade, FPS e Audio")
                .clicked()
                {
                    if drawer_open {
                        state.set_active_drawer(ActiveDrawer::None);
                    } else {
                        state.set_active_drawer(ActiveDrawer::Broadcast);
                        let _ = action_tx.send(UiAction::RefreshDevices);
                    }
                }

                if state.screen_broadcast_active {
                    if centered_action_button(
                        ui,
                        Some(VectorIcon::Stop),
                        "Parar",
                        with_alpha(pal.danger, 36),
                        pal.danger,
                        pal.danger,
                        Vec2::new(68.0, 30.0),
                        true,
                    )
                    .on_hover_text("Encerrar transmissao de tela/janela")
                    .clicked()
                    {
                        state.screen_broadcast_active = false;
                        let _ = action_tx.send(UiAction::StopScreenBroadcast);
                    }
                }

                if avail_w >= 470.0 || !state.screen_broadcast_active {
                    let (viz_rect, _) =
                        ui.allocate_exact_size(Vec2::new(46.0, 20.0), egui::Sense::hover());
                    paint_audio_visualizer(
                        ui.painter(),
                        viz_rect,
                        &registry.get_local_audio_bars(),
                        pal.accent_primary,
                        pal.success,
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    if centered_action_button(
                        ui,
                        None,
                        "Sair",
                        with_alpha(pal.danger, 22),
                        with_alpha(pal.danger, 150),
                        pal.danger,
                        Vec2::new(54.0, 30.0),
                        true,
                    )
                    .clicked()
                    {
                        let _ = action_tx.send(UiAction::LeaveRoom);
                    }

                    if avail_w >= 540.0 {
                        if centered_action_button(
                            ui,
                            Some(VectorIcon::Link),
                            "Convite",
                            with_alpha(pal.accent_primary, 24),
                            pal.accent_primary,
                            pal.accent_primary,
                            Vec2::new(88.0, 30.0),
                            true,
                        )
                        .on_hover_text("Copiar convite da sala")
                        .clicked()
                        {
                            copy_room_invite(state);
                        }
                    } else if icon_button(
                        ui,
                        VectorIcon::Link,
                        "Copiar convite da sala",
                        pal.accent_primary,
                        false,
                        Vec2::new(30.0, 30.0),
                    )
                    .clicked()
                    {
                        copy_room_invite(state);
                    }

                    let overlay_tip = format!(
                        "Abrir/Fechar Modo Overlay por cima da tela ({})",
                        state.overlay_hotkey.label()
                    );
                    if avail_w >= 640.0 {
                        if centered_action_button(
                            ui,
                            Some(VectorIcon::Overlay),
                            "Overlay",
                            if state.overlay_open {
                                with_alpha(pal.accent_secondary, 36)
                            } else {
                                pal.bg_tertiary
                            },
                            if state.overlay_open {
                                pal.accent_secondary
                            } else {
                                pal.border_subtle
                            },
                            if state.overlay_open {
                                pal.accent_secondary
                            } else {
                                pal.text_primary
                            },
                            Vec2::new(86.0, 30.0),
                            true,
                        )
                        .on_hover_text(overlay_tip)
                        .clicked()
                        {
                            let _ = action_tx.send(UiAction::ToggleOverlayManual);
                        }
                    } else if icon_button(
                        ui,
                        VectorIcon::Overlay,
                        &overlay_tip,
                        if state.overlay_open {
                            pal.accent_secondary
                        } else {
                            pal.text_primary
                        },
                        state.overlay_open,
                        Vec2::new(30.0, 30.0),
                    )
                    .clicked()
                    {
                        let _ = action_tx.send(UiAction::ToggleOverlayManual);
                    }
                });
            });

            // Row 2: Mobile-style 50/50 bottom-sheet switcher (Config & Fontes | Chat)
            let drawer_open = state.active_drawer == ActiveDrawer::Broadcast;
            let chat_active = state.active_drawer == ActiveDrawer::Chat;
            let half_w = ((ui.available_width() - 6.0) * 0.5).max(120.0);
            let config_label = if avail_w >= 500.0 {
                format!(
                    "Config • {} {}",
                    state.selected_resolution.label(),
                    state.selected_fps.label()
                )
            } else {
                format!("Config ({})", state.selected_resolution.label())
            };
            let chat_label = if state.unread_chat_count > 0 {
                format!("Chat ({})", state.unread_chat_count)
            } else {
                "Chat".to_string()
            };

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                if centered_action_button(
                    ui,
                    Some(VectorIcon::Sliders),
                    &config_label,
                    if drawer_open {
                        with_alpha(pal.accent_primary, 36)
                    } else {
                        pal.bg_tertiary
                    },
                    if drawer_open {
                        pal.accent_primary
                    } else {
                        pal.border_subtle
                    },
                    if drawer_open {
                        pal.accent_primary
                    } else {
                        pal.text_primary
                    },
                    Vec2::new(half_w, 28.0),
                    true,
                )
                .on_hover_text("Mostrar ou ocultar painel inferior de Transmissao e Configuracoes")
                .clicked()
                {
                    if drawer_open {
                        state.set_active_drawer(ActiveDrawer::None);
                    } else {
                        state.set_active_drawer(ActiveDrawer::Broadcast);
                        let _ = action_tx.send(UiAction::RefreshDevices);
                    }
                }

                if centered_action_button(
                    ui,
                    Some(VectorIcon::Chat),
                    &chat_label,
                    if chat_active {
                        with_alpha(pal.accent_primary, 36)
                    } else {
                        pal.bg_tertiary
                    },
                    if chat_active {
                        pal.accent_primary
                    } else {
                        pal.border_subtle
                    },
                    if chat_active {
                        pal.accent_primary
                    } else {
                        pal.text_primary
                    },
                    Vec2::new(half_w, 28.0),
                    true,
                )
                .on_hover_text("Mostrar ou ocultar Chat P2P inferior")
                .clicked()
                {
                    if chat_active {
                        state.set_active_drawer(ActiveDrawer::None);
                    } else {
                        state.set_active_drawer(ActiveDrawer::Chat);
                    }
                }
            });
        });
        return;
    }

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;

        // (drawer_open, any_broadcasting, main_label, main_fill computed above)

        if centered_action_button(
            ui,
            Some(VectorIcon::Monitor),
            main_label,
            main_fill,
            main_fill,
            Color32::WHITE,
            Vec2::new(142.0, 32.0),
            true,
        )
        .on_hover_text("Abrir painel lateral com Tela, Janela, Camera/HDMI, Qualidade, FPS, Audio, Anti-Tela Preta e Anti-Ping")
        .clicked()
        {
            if drawer_open {
                state.set_active_drawer(ActiveDrawer::None);
            } else {
                state.set_active_drawer(ActiveDrawer::Broadcast);
                let _ = action_tx.send(UiAction::RefreshDevices);
            }
        }

        // Quick 1-click Stop when screen/window broadcast is running
        if state.screen_broadcast_active {
            if centered_action_button(
                ui,
                Some(VectorIcon::Stop),
                "Parar",
                with_alpha(pal.danger, 36),
                pal.danger,
                pal.danger,
                Vec2::new(82.0, 32.0),
                true,
            )
            .on_hover_text("Encerrar transmissao de tela/janela")
            .clicked()
            {
                state.screen_broadcast_active = false;
                let _ = action_tx.send(UiAction::StopScreenBroadcast);
            }
        }

        // Compact clickable quality/FPS summary pill + live local audio level
        let summary = format!(
            "{} • {} • {}",
            state.selected_resolution.label(),
            state.selected_fps.label(),
            if state.include_discord_audio {
                "c/ Discord"
            } else {
                "sem Discord"
            }
        );
        if centered_action_button(
            ui,
            Some(VectorIcon::Sliders),
            &summary,
            pal.bg_tertiary,
            if drawer_open {
                pal.accent_primary
            } else {
                pal.border_subtle
            },
            pal.text_muted,
            Vec2::new(205.0, 32.0),
            true,
        )
        .on_hover_text("Configurar Qualidade, FPS, Audio, Anti-Tela Preta e Anti-Ping")
        .clicked()
        {
            if state.active_drawer == ActiveDrawer::Broadcast {
                state.set_active_drawer(ActiveDrawer::None);
            } else {
                state.set_active_drawer(ActiveDrawer::Broadcast);
                let _ = action_tx.send(UiAction::RefreshDevices);
            }
        }

        // Compact live audio meter
        let (viz_rect, _) = ui.allocate_exact_size(Vec2::new(58.0, 22.0), egui::Sense::hover());
        paint_audio_visualizer(
            ui.painter(),
            viz_rect,
            &registry.get_local_audio_bars(),
            pal.accent_primary,
            pal.success,
        );

        // Right-aligned essential controls
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;

            if centered_action_button(
                ui,
                None,
                "Sair",
                with_alpha(pal.danger, 22),
                with_alpha(pal.danger, 150),
                pal.danger,
                Vec2::new(62.0, 30.0),
                true,
            )
            .clicked()
            {
                let _ = action_tx.send(UiAction::LeaveRoom);
            }

            if centered_action_button(
                ui,
                Some(VectorIcon::Link),
                "Copiar Convite",
                with_alpha(pal.accent_primary, 24),
                pal.accent_primary,
                pal.accent_primary,
                Vec2::new(134.0, 30.0),
                true,
            )
            .clicked()
            {
                copy_room_invite(state);
            }

            let chat_active = state.active_drawer == ActiveDrawer::Chat;
            let chat_label = if state.unread_chat_count > 0 {
                format!("Chat ({})", state.unread_chat_count)
            } else {
                "Chat".to_string()
            };
            if centered_action_button(
                ui,
                Some(VectorIcon::Chat),
                &chat_label,
                if chat_active {
                    with_alpha(pal.accent_primary, 36)
                } else {
                    pal.bg_tertiary
                },
                if chat_active {
                    pal.accent_primary
                } else {
                    pal.border_subtle
                },
                if chat_active {
                    pal.accent_primary
                } else {
                    pal.text_primary
                },
                Vec2::new(88.0, 30.0),
                true,
            )
            .clicked()
            {
                if chat_active {
                    state.set_active_drawer(ActiveDrawer::None);
                } else {
                    state.set_active_drawer(ActiveDrawer::Chat);
                }
            }

            if centered_action_button(
                ui,
                Some(VectorIcon::Overlay),
                "Overlay",
                if state.overlay_open {
                    with_alpha(pal.accent_secondary, 36)
                } else {
                    pal.bg_tertiary
                },
                if state.overlay_open {
                    pal.accent_secondary
                } else {
                    pal.border_subtle
                },
                if state.overlay_open {
                    pal.accent_secondary
                } else {
                    pal.text_primary
                },
                Vec2::new(92.0, 30.0),
                true,
            )
            .on_hover_text(format!(
                "Abrir/Fechar Modo Overlay por cima da tela ({})",
                state.overlay_hotkey.label()
            ))
            .clicked()
            {
                let _ = action_tx.send(UiAction::ToggleOverlayManual);
            }
        });
    });
}

/// Unified lateral Broadcast & Settings Popup opened by clicking `Transmitir Tela`.
fn render_broadcast_drawer(
    ui: &mut egui::Ui,
    state: &mut DisCrabUiState,
    registry: &Arc<GpuVideoRegistry>,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
) {
    // Drawer header
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Transmitir & Opcoes")
                .strong()
                .size(14.5)
                .color(pal.text_primary),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(
                ui,
                VectorIcon::Close,
                "Fechar painel",
                pal.text_muted,
                false,
                Vec2::new(26.0, 26.0),
            )
            .clicked()
            {
                state.set_active_drawer(ActiveDrawer::None);
            }
            if icon_button(
                ui,
                VectorIcon::Refresh,
                "Atualizar monitores, janelas e placas",
                pal.accent_primary,
                false,
                Vec2::new(26.0, 26.0),
            )
            .clicked()
            {
                let _ = action_tx.send(UiAction::RefreshDevices);
            }
        });
    });
    ui.add_space(4.0);
    ui.separator();

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let panel_w = ui.available_width();

            // ---------------------------------------------------------------
            // SECTION 1: Video Source (Tela / Janela / Camera & Placa HDMI)
            // ---------------------------------------------------------------
            section_card(ui, pal, "FONTE DE TRANSMISSAO", |ui| {
                // Segmented source switcher
                Frame::new()
                    .fill(pal.bg_primary)
                    .stroke(Stroke::new(1.0, pal.border_subtle))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(3))
                    .show(ui, |ui| {
                        let tab_w = (ui.available_width() - 8.0) / 3.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for (tab, icon, label) in [
                                (BroadcastSourceTab::Screen, VectorIcon::Monitor, "Tela"),
                                (BroadcastSourceTab::Window, VectorIcon::Window, "Janela"),
                                (
                                    BroadcastSourceTab::CameraHdmi,
                                    VectorIcon::Camera,
                                    "HDMI/Cam",
                                ),
                            ] {
                                let sel = state.broadcast_source_tab == tab;
                                if centered_action_button(
                                    ui,
                                    Some(icon),
                                    label,
                                    if sel {
                                        with_alpha(pal.accent_primary, 40)
                                    } else {
                                        Color32::TRANSPARENT
                                    },
                                    if sel {
                                        pal.accent_primary
                                    } else {
                                        Color32::TRANSPARENT
                                    },
                                    if sel {
                                        pal.text_primary
                                    } else {
                                        pal.text_muted
                                    },
                                    Vec2::new(tab_w, 28.0),
                                    true,
                                )
                                .clicked()
                                {
                                    if state.broadcast_source_tab != tab {
                                        state.broadcast_source_tab = tab;
                                        state.anim.trigger_source_tab();
                                    }
                                    let _ = action_tx.send(UiAction::RefreshDevices);
                                }
                            }
                        });
                    });

                ui.add_space(8.0);
                let inner_w = ui.available_width();
                let source_ease = ease_out_cubic(state.anim.source_tab_t);

                ui.scope(|ui| {
                    if source_ease < 0.999 {
                        ui.multiply_opacity(0.20 + 0.80 * source_ease);
                        ui.add_space((1.0 - source_ease) * 5.0);
                    }
                    match state.broadcast_source_tab {
                    BroadcastSourceTab::Screen => {
                        if state.displays.is_empty() {
                            ui.label(
                                RichText::new("Monitor Principal (padrao)")
                                    .size(12.0)
                                    .color(pal.text_muted),
                            );
                        } else {
                            for d in &state.displays {
                                let selected = state.selected_window_hwnd.is_none()
                                    && state.selected_monitor_index == d.index;
                                let label = format!(
                                    "{}  ({}x{}){}",
                                    d.name,
                                    d.width,
                                    d.height,
                                    if d.is_primary { " • Principal" } else { "" }
                                );
                                if ui
                                    .add_sized(
                                        Vec2::new(inner_w, 28.0),
                                        egui::SelectableLabel::new(selected, label),
                                    )
                                    .clicked()
                                {
                                    state.selected_monitor_index = d.index;
                                    state.selected_window_hwnd = None;
                                    state.selected_window_pid = None;
                                }
                            }
                        }

                        ui.add_space(4.0);
                        if ui
                            .checkbox(&mut state.capture_cursor, "Capturar cursor do mouse")
                            .changed()
                        {
                            state.config.show_cursor_in_capture = state.capture_cursor;
                            let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
                        }

                        ui.add_space(8.0);
                        let screen_title = state
                            .displays
                            .get(state.selected_monitor_index)
                            .map(|d| d.name.clone())
                            .unwrap_or_else(|| "Tela Principal".into());

                        if state.screen_broadcast_active {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let half = (inner_w - 6.0) * 0.5;
                                if centered_action_button(
                                    ui,
                                    Some(VectorIcon::Monitor),
                                    "Trocar Tela",
                                    with_alpha(pal.accent_primary, 32),
                                    pal.accent_primary,
                                    pal.accent_primary,
                                    Vec2::new(half, 34.0),
                                    true,
                                )
                                .clicked()
                                {
                                    start_screen_or_window(
                                        state,
                                        action_tx,
                                        Some(state.selected_monitor_index),
                                        None,
                                        None,
                                        screen_title,
                                    );
                                }
                                if centered_action_button(
                                    ui,
                                    Some(VectorIcon::Stop),
                                    "Parar",
                                    pal.danger,
                                    pal.danger,
                                    Color32::WHITE,
                                    Vec2::new(half, 34.0),
                                    true,
                                )
                                .clicked()
                                {
                                    state.screen_broadcast_active = false;
                                    let _ = action_tx.send(UiAction::StopScreenBroadcast);
                                }
                            });
                        } else if centered_action_button(
                            ui,
                            Some(VectorIcon::Play),
                            "Transmitir Tela Selecionada",
                            pal.accent_primary,
                            pal.accent_primary,
                            Color32::WHITE,
                            Vec2::new(inner_w, 36.0),
                            true,
                        )
                        .clicked()
                        {
                            start_screen_or_window(
                                state,
                                action_tx,
                                Some(state.selected_monitor_index),
                                None,
                                None,
                                screen_title,
                            );
                        }
                    }

                    BroadcastSourceTab::Window => {
                        ui.label(
                            RichText::new("Captura o video e isola automaticamente o audio da janela escolhida.")
                                .size(11.0)
                                .color(pal.text_muted),
                        );
                        ui.add_space(4.0);
                        ui.add_sized(
                            Vec2::new(inner_w, 28.0),
                            egui::TextEdit::singleline(&mut state.window_search)
                                .margin(Margin::symmetric(8, 5))
                                .hint_text("Filtrar jogo ou aplicativo..."),
                        );
                        ui.add_space(6.0);

                        let filter = state.window_search.to_lowercase();
                        let include_discord = state.include_discord_audio;
                        let mut picked_window: Option<(isize, u32, String)> = None;

                        egui::ScrollArea::vertical()
                            .id_salt("window_capture_picker")
                            .max_height(165.0)
                            .show(ui, |ui| {
                                let mut shown = 0usize;
                                for win in &state.windows {
                                    if !include_discord && win.is_discord() {
                                        continue;
                                    }
                                    if !filter.is_empty()
                                        && !win.title.to_lowercase().contains(&filter)
                                        && !win.process_name.to_lowercase().contains(&filter)
                                    {
                                        continue;
                                    }
                                    shown += 1;
                                    let is_sel = state.selected_window_hwnd == Some(win.hwnd);
                                    let tag = match win.category {
                                        WindowCategory::Game => "JOGO",
                                        WindowCategory::Browser => "WEB",
                                        WindowCategory::Media => "MIDIA",
                                        WindowCategory::Chat => "CHAT",
                                        WindowCategory::Other => "APP",
                                    };
                                    let label = format!("[{tag}] {} ({})", win.title, win.process_name);
                                    let resp = ui.add(
                                        egui::Button::new(
                                            RichText::new(label)
                                                .size(11.5)
                                                .color(if is_sel {
                                                    pal.accent_primary
                                                } else {
                                                    pal.text_primary
                                                }),
                                        )
                                        .truncate()
                                        .fill(if is_sel {
                                            with_alpha(pal.accent_primary, 30)
                                        } else {
                                            pal.bg_tertiary
                                        })
                                        .stroke(Stroke::new(
                                            1.0,
                                            if is_sel {
                                                pal.accent_primary
                                            } else {
                                                pal.border_subtle
                                            },
                                        ))
                                        .min_size(Vec2::new(ui.available_width(), 26.0)),
                                    );
                                    if resp.clicked() {
                                        picked_window = Some((
                                            win.hwnd,
                                            win.pid,
                                            win.title.clone(),
                                        ));
                                    }
                                }
                                if shown == 0 {
                                    ui.label(
                                        RichText::new("Nenhuma janela encontrada. Clique em atualizar.")
                                            .size(11.0)
                                            .color(pal.text_muted),
                                    );
                                }
                            });

                        if let Some((hwnd, pid, _)) = picked_window {
                            state.selected_window_hwnd = Some(hwnd);
                            state.selected_window_pid = Some(pid);
                            state.selected_audio_pids.clear();
                            state.selected_audio_pids.insert(pid);
                            state.audio_mode = AudioSourceMode::SelectedWindow;
                            state.use_mic_input = false;
                        }

                        ui.add_space(8.0);
                        let selected_win_info = state.selected_window_hwnd.and_then(|h| {
                            state
                                .windows
                                .iter()
                                .find(|w| w.hwnd == h)
                                .map(|w| (w.hwnd, w.pid, w.title.clone()))
                        });

                        let can_start_win = selected_win_info.is_some();
                        if state.screen_broadcast_active {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let half = (inner_w - 6.0) * 0.5;
                                if centered_action_button(
                                    ui,
                                    Some(VectorIcon::Window),
                                    "Transmitir Janela",
                                    with_alpha(pal.accent_primary, 36),
                                    pal.accent_primary,
                                    pal.accent_primary,
                                    Vec2::new(half, 34.0),
                                    can_start_win,
                                )
                                .clicked()
                                {
                                    if let Some((hwnd, pid, title)) = selected_win_info {
                                        start_screen_or_window(
                                            state,
                                            action_tx,
                                            None,
                                            Some(hwnd),
                                            Some(pid),
                                            title,
                                        );
                                    }
                                }
                                if centered_action_button(
                                    ui,
                                    Some(VectorIcon::Stop),
                                    "Parar",
                                    pal.danger,
                                    pal.danger,
                                    Color32::WHITE,
                                    Vec2::new(half, 34.0),
                                    true,
                                )
                                .clicked()
                                {
                                    state.screen_broadcast_active = false;
                                    let _ = action_tx.send(UiAction::StopScreenBroadcast);
                                }
                            });
                        } else if centered_action_button(
                            ui,
                            Some(VectorIcon::Play),
                            "Transmitir Janela (+ Audio)",
                            if can_start_win {
                                pal.accent_primary
                            } else {
                                pal.bg_tertiary
                            },
                            if can_start_win {
                                pal.accent_primary
                            } else {
                                pal.border_subtle
                            },
                            Color32::WHITE,
                            Vec2::new(inner_w, 36.0),
                            can_start_win,
                        )
                        .clicked()
                        {
                            if let Some((hwnd, pid, title)) = selected_win_info {
                                start_screen_or_window(
                                    state,
                                    action_tx,
                                    None,
                                    Some(hwnd),
                                    Some(pid),
                                    title,
                                );
                            }
                        }
                    }

                    BroadcastSourceTab::CameraHdmi => {
                        ui.label(
                            RichText::new("Ative ou pare webcams e placas de captura USB/HDMI.")
                                .size(11.0)
                                .color(pal.text_muted),
                        );
                        ui.add_space(6.0);

                        if state.cameras.is_empty() {
                            ui.label(
                                RichText::new("Nenhuma webcam ou placa HDMI detectada.")
                                    .size(11.5)
                                    .color(pal.text_muted),
                            );
                        } else {
                            for cam in state.cameras.clone() {
                                let active_sid = state.active_camera_streams.get(&cam.index).copied();
                                Frame::new()
                                    .fill(pal.bg_primary)
                                    .stroke(Stroke::new(
                                        1.0,
                                        if active_sid.is_some() {
                                            pal.success
                                        } else {
                                            pal.border_subtle
                                        },
                                    ))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::same(10))
                                    .show(ui, |ui| {
                                        let card_w = ui.available_width();
                                        ui.horizontal(|ui| {
                                            let badge = if cam.is_capture_card {
                                                "PLACA HDMI"
                                            } else {
                                                "WEBCAM"
                                            };
                                            ui.label(
                                                RichText::new(badge)
                                                    .size(9.5)
                                                    .strong()
                                                    .color(pal.accent_primary),
                                            );
                                            if active_sid.is_some() {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        ui.label(
                                                            RichText::new("AO VIVO")
                                                                .size(9.5)
                                                                .strong()
                                                                .color(pal.success),
                                                        );
                                                    },
                                                );
                                            }
                                        });
                                        ui.label(
                                            RichText::new(&cam.name)
                                                .strong()
                                                .size(12.5)
                                                .color(pal.text_primary),
                                        );
                                        ui.add_space(6.0);
                                        if let Some(sid) = active_sid {
                                            if centered_action_button(
                                                ui,
                                                Some(VectorIcon::Stop),
                                                "Parar Compartilhamento",
                                                pal.danger,
                                                pal.danger,
                                                Color32::WHITE,
                                                Vec2::new(card_w, 30.0),
                                                true,
                                            )
                                            .clicked()
                                            {
                                                state.active_camera_streams.remove(&cam.index);
                                                let _ = action_tx.send(
                                                    UiAction::StopCameraBroadcast {
                                                        wire_stream_id: sid,
                                                    },
                                                );
                                            }
                                        } else if centered_action_button(
                                            ui,
                                            Some(VectorIcon::Play),
                                            "Transmitir na Sala",
                                            with_alpha(pal.accent_primary, 32),
                                            pal.accent_primary,
                                            pal.accent_primary,
                                            Vec2::new(card_w, 30.0),
                                            true,
                                        )
                                        .clicked()
                                        {
                                            let _ = action_tx.send(UiAction::ToggleCameraBroadcast {
                                                device_index: cam.index,
                                                device_name: cam.name.clone(),
                                                is_capture_card: cam.is_capture_card,
                                                resolution: state.selected_resolution,
                                                fps: state.selected_fps,
                                            });
                                        }
                                    });
                                ui.add_space(6.0);
                            }
                        }
                    }
                }
                });
            });

            ui.add_space(10.0);

            // ---------------------------------------------------------------
            // SECTION 2: Quality & FPS
            // ---------------------------------------------------------------
            section_card(ui, pal, "QUALIDADE & FPS", |ui| {
                let w = ui.available_width();
                ui.label(RichText::new("Resolucao").size(11.0).color(pal.text_muted));
                ui.add_space(3.0);
                let res_w = (w - 12.0) / 3.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for res in [
                        StreamResolution::P720,
                        StreamResolution::P1080,
                        StreamResolution::P1440,
                    ] {
                        let sel = state.selected_resolution == res;
                        if centered_action_button(
                            ui,
                            None,
                            res.label(),
                            if sel {
                                with_alpha(pal.accent_primary, 38)
                            } else {
                                pal.bg_primary
                            },
                            if sel {
                                pal.accent_primary
                            } else {
                                pal.border_subtle
                            },
                            if sel {
                                pal.text_primary
                            } else {
                                pal.text_muted
                            },
                            Vec2::new(res_w, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            state.selected_resolution = res;
                            state.config.resolution = res;
                            let _ = action_tx.send(UiAction::SetBandwidthProfile {
                                profile: state.config.network_profile,
                                resolution: state.selected_resolution,
                                fps: state.selected_fps,
                            });
                            let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
                        }
                    }
                });

                ui.add_space(8.0);
                ui.label(
                    RichText::new("Taxa de Quadros (FPS)")
                        .size(11.0)
                        .color(pal.text_muted),
                );
                ui.add_space(3.0);
                let fps_w = (w - 6.0) * 0.5;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for fps in [StreamFps::Fps30, StreamFps::Fps60] {
                        let sel = state.selected_fps == fps;
                        if centered_action_button(
                            ui,
                            None,
                            fps.label(),
                            if sel {
                                with_alpha(pal.accent_primary, 38)
                            } else {
                                pal.bg_primary
                            },
                            if sel {
                                pal.accent_primary
                            } else {
                                pal.border_subtle
                            },
                            if sel {
                                pal.text_primary
                            } else {
                                pal.text_muted
                            },
                            Vec2::new(fps_w, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            state.selected_fps = fps;
                            state.config.fps = fps;
                            let _ = action_tx.send(UiAction::SetBandwidthProfile {
                                profile: state.config.network_profile,
                                resolution: state.selected_resolution,
                                fps: state.selected_fps,
                            });
                            let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
                        }
                    }
                });
            });

            ui.add_space(10.0);

            // ---------------------------------------------------------------
            // SECTION 3: Audio (Discord Excluded by Default + 1 Checkbox)
            // ---------------------------------------------------------------
            section_card(ui, pal, "AUDIO DA TRANSMISSAO (WASAPI)", |ui| {
                let w = ui.available_width();

                let (viz_rect, _) =
                    ui.allocate_exact_size(Vec2::new(w, 24.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(viz_rect, CornerRadius::same(6), pal.bg_primary);
                paint_audio_visualizer(
                    ui.painter(),
                    viz_rect.shrink(4.0),
                    &registry.get_local_audio_bars(),
                    pal.accent_primary,
                    pal.success,
                );

                ui.add_space(8.0);
                let mut audio_changed = false;

                // Mode pills
                let pill_w = (w - 6.0) * 0.5;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let win_sel =
                        !state.use_mic_input && state.audio_mode == AudioSourceMode::SelectedWindow;
                    if centered_action_button(
                        ui,
                        None,
                        "Audio da Janela",
                        if win_sel {
                            with_alpha(pal.accent_primary, 36)
                        } else {
                            pal.bg_primary
                        },
                        if win_sel {
                            pal.accent_primary
                        } else {
                            pal.border_subtle
                        },
                        if win_sel {
                            pal.text_primary
                        } else {
                            pal.text_muted
                        },
                        Vec2::new(pill_w, 28.0),
                        true,
                    )
                    .clicked()
                    {
                        state.use_mic_input = false;
                        state.audio_mode = AudioSourceMode::SelectedWindow;
                        state.config.audio_source_mode = AudioSourceMode::SelectedWindow;
                        if let Some(pid) = state.selected_window_pid {
                            state.selected_audio_pids.clear();
                            state.selected_audio_pids.insert(pid);
                        }
                        audio_changed = true;
                    }

                    let sys_sel = !state.use_mic_input
                        && state.audio_mode == AudioSourceMode::AllExceptDiscord;
                    if centered_action_button(
                        ui,
                        None,
                        "Audio do PC",
                        if sys_sel {
                            with_alpha(pal.accent_primary, 36)
                        } else {
                            pal.bg_primary
                        },
                        if sys_sel {
                            pal.accent_primary
                        } else {
                            pal.border_subtle
                        },
                        if sys_sel {
                            pal.text_primary
                        } else {
                            pal.text_muted
                        },
                        Vec2::new(pill_w, 28.0),
                        true,
                    )
                    .clicked()
                    {
                        state.use_mic_input = false;
                        state.audio_mode = AudioSourceMode::AllExceptDiscord;
                        state.config.audio_source_mode = AudioSourceMode::AllExceptDiscord;
                        audio_changed = true;
                    }
                });

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let apps_sel =
                        !state.use_mic_input && state.audio_mode == AudioSourceMode::OtherWindow;
                    if centered_action_button(
                        ui,
                        None,
                        "Escolher Apps",
                        if apps_sel {
                            with_alpha(pal.accent_primary, 36)
                        } else {
                            pal.bg_primary
                        },
                        if apps_sel {
                            pal.accent_primary
                        } else {
                            pal.border_subtle
                        },
                        if apps_sel {
                            pal.text_primary
                        } else {
                            pal.text_muted
                        },
                        Vec2::new(pill_w, 28.0),
                        true,
                    )
                    .clicked()
                    {
                        state.use_mic_input = false;
                        state.audio_mode = AudioSourceMode::OtherWindow;
                        state.config.audio_source_mode = AudioSourceMode::OtherWindow;
                        audio_changed = true;
                    }

                    if centered_action_button(
                        ui,
                        None,
                        "Mic / Placa HDMI",
                        if state.use_mic_input {
                            with_alpha(pal.accent_primary, 36)
                        } else {
                            pal.bg_primary
                        },
                        if state.use_mic_input {
                            pal.accent_primary
                        } else {
                            pal.border_subtle
                        },
                        if state.use_mic_input {
                            pal.text_primary
                        } else {
                            pal.text_muted
                        },
                        Vec2::new(pill_w, 28.0),
                        true,
                    )
                    .clicked()
                    {
                        state.use_mic_input = true;
                        audio_changed = true;
                    }
                });

                if state.use_mic_input {
                    ui.add_space(6.0);
                    egui::ComboBox::from_id_salt("mic_input_combo")
                        .width(w)
                        .selected_text(
                            state
                                .selected_mic_name
                                .as_deref()
                                .unwrap_or("Entrada Padrao (Mic / HDMI)"),
                        )
                        .show_ui(ui, |ui| {
                            for dev in &state.audio_inputs {
                                if ui
                                    .selectable_value(
                                        &mut state.selected_mic_name,
                                        Some(dev.name.clone()),
                                        &dev.name,
                                    )
                                    .clicked()
                                {
                                    audio_changed = true;
                                }
                            }
                        });
                } else if state.audio_mode == AudioSourceMode::OtherWindow {
                    ui.add_space(6.0);
                    let inc_discord = state.include_discord_audio;
                    egui::ScrollArea::vertical()
                        .id_salt("audio_apps_checklist")
                        .max_height(115.0)
                        .show(ui, |ui| {
                            for win in &state.windows {
                                if !inc_discord && win.is_discord() {
                                    continue;
                                }
                                let mut checked = state.selected_audio_pids.contains(&win.pid);
                                let lbl = format!("{} ({})", win.title, win.process_name);
                                if ui.checkbox(&mut checked, lbl).changed() {
                                    if checked {
                                        state.selected_audio_pids.insert(win.pid);
                                    } else {
                                        state.selected_audio_pids.remove(&win.pid);
                                    }
                                    audio_changed = true;
                                }
                            }
                        });
                }

                ui.add_space(8.0);

                // Dedicated Discord Audio opt-in checkbox (OFF by default across all options!)
                Frame::new()
                    .fill(if state.include_discord_audio {
                        with_alpha(pal.warning, 24)
                    } else {
                        pal.bg_primary
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if state.include_discord_audio {
                            with_alpha(pal.warning, 140)
                        } else {
                            pal.border_subtle
                        },
                    ))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        let discord_enabled = state.include_discord_audio;
                        if ui
                            .checkbox(
                                &mut state.include_discord_audio,
                                RichText::new("Incluir audio do Discord")
                                    .strong()
                                    .size(12.0)
                                    .color(if discord_enabled {
                                        pal.warning
                                    } else {
                                        pal.text_primary
                                    }),
                            )
                            .changed()
                        {
                            state.config.include_discord_audio = state.include_discord_audio;
                            if !state.include_discord_audio {
                                let discord_pids: std::collections::HashSet<u32> = state
                                    .windows
                                    .iter()
                                    .filter(|w| w.is_discord())
                                    .map(|w| w.pid)
                                    .collect();
                                state
                                    .selected_audio_pids
                                    .retain(|pid| !discord_pids.contains(pid));
                            }
                            let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
                            audio_changed = true;
                        }
                        ui.label(
                            RichText::new(if state.include_discord_audio {
                                "Ativado: o som do Discord pode passar na transmissao."
                            } else {
                                "Desligado por padrao: Discord removido de todas as opcoes."
                            })
                            .size(10.5)
                            .color(pal.text_muted),
                        );
                    });

                if audio_changed {
                    let _ = action_tx.send(UiAction::SetAudioMode {
                        mode: state.audio_mode,
                        pids: state.selected_audio_pids.iter().copied().collect(),
                        use_mic_input: state.use_mic_input,
                        mic_device_name: state.selected_mic_name.clone(),
                        include_discord_audio: state.include_discord_audio,
                    });
                }
            });

            ui.add_space(10.0);

            // ---------------------------------------------------------------
            // SECTION 4: Anti-Tela Preta (DWM) + Anti-DRM Browser
            // ---------------------------------------------------------------
            section_card(ui, pal, "ANTI-TELA PRETA (DWM)", |ui| {
                let w = ui.available_width();
                ui.label(
                    RichText::new(
                        "Evita que janelas em segundo plano congelem usando pino DWM invisivel.",
                    )
                    .size(11.0)
                    .color(pal.text_muted),
                );
                ui.add_space(6.0);

                if state.anti_black_screen_active {
                    if centered_action_button(
                        ui,
                        Some(VectorIcon::Stop),
                        "Desativar Anti-Tela Preta",
                        with_alpha(pal.danger, 30),
                        pal.danger,
                        pal.danger,
                        Vec2::new(w, 30.0),
                        true,
                    )
                    .clicked()
                    {
                        let _ = action_tx.send(UiAction::ToggleAntiBlackScreen {
                            active: false,
                            hwnd: 0,
                        });
                    }
                } else {
                    let target_hwnd = state.selected_window_hwnd.unwrap_or(0);
                    if centered_action_button(
                        ui,
                        Some(VectorIcon::Play),
                        if target_hwnd != 0 {
                            "Ativar na Janela Selecionada"
                        } else {
                            "Ativar Anti-Tela Preta (Global)"
                        },
                        with_alpha(pal.accent_primary, 28),
                        pal.accent_primary,
                        pal.accent_primary,
                        Vec2::new(w, 30.0),
                        true,
                    )
                    .clicked()
                    {
                        let _ = action_tx.send(UiAction::ToggleAntiBlackScreen {
                            active: true,
                            hwnd: target_hwnd,
                        });
                    }
                }

                ui.add_space(8.0);
                ui.label(
                    RichText::new("Navegador Anti-DRM (sem tela preta):")
                        .size(10.5)
                        .color(pal.text_muted),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                    for (url, label) in [
                        ("https://www.crunchyroll.com", "Crunchyroll"),
                        ("https://www.netflix.com", "Netflix"),
                        ("https://www.primevideo.com", "Prime"),
                        ("https://www.disneyplus.com", "Disney+"),
                    ] {
                        if ui.small_button(label).clicked() {
                            let _ = action_tx.send(UiAction::LaunchStreamingBrowser {
                                url: Some(url.to_string()),
                            });
                        }
                    }
                });
            });

            ui.add_space(10.0);

            // ---------------------------------------------------------------
            // SECTION 5: Anti-Ping & Bandwidth Control
            // ---------------------------------------------------------------
            section_card(ui, pal, "ANTI-PING & BANDA", |ui| {
                for profile in [
                    NetworkBandwidthProfile::GamingAntiLag,
                    NetworkBandwidthProfile::Balanced,
                    NetworkBandwidthProfile::LanMax,
                ] {
                    let selected = state.config.network_profile == profile;
                    Frame::new()
                        .fill(if selected {
                            with_alpha(pal.accent_primary, 26)
                        } else {
                            pal.bg_primary
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if selected {
                                pal.accent_primary
                            } else {
                                pal.border_subtle
                            },
                        ))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_min_width((panel_w - 46.0).max(160.0));
                            if ui
                                .selectable_label(
                                    selected,
                                    RichText::new(profile.label()).strong().size(12.0),
                                )
                                .clicked()
                            {
                                state.config.network_profile = profile;
                                let _ = action_tx.send(UiAction::SetBandwidthProfile {
                                    profile,
                                    resolution: state.selected_resolution,
                                    fps: state.selected_fps,
                                });
                                let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
                            }
                            ui.label(
                                RichText::new(format!(
                                    "Teto: {:.1} Mbps • {}",
                                    profile.total_upload_cap_kbps() as f64 / 1000.0,
                                    profile.description()
                                ))
                                .size(10.5)
                                .color(pal.text_muted),
                            );
                        });
                    ui.add_space(5.0);
                }
            });

            ui.add_space(10.0);

            // ---------------------------------------------------------------
            // SECTION 6: Gaming Overlay Global Hotkey
            // ---------------------------------------------------------------
            section_card(ui, pal, "MODO OVERLAY (ATALHO GLOBAL)", |ui| {
                ui.label(
                    RichText::new(
                        "Abre o overlay por cima do jogo. Voce pode gravar qualquer tecla unica (ex: F8, Insert) ou combo (ex: Ctrl + Shift + X).",
                    )
                    .size(11.0)
                    .color(pal.text_muted),
                );
                ui.add_space(6.0);

                if state.recording_overlay_hotkey {
                    match poll_hotkey_capture(ui.ctx()) {
                        HotkeyCaptureOutcome::Captured(hk) => {
                            state.recording_overlay_hotkey = false;
                            state.overlay_hotkey = hk;
                            state.config.overlay_hotkey = hk;
                            let _ = action_tx.send(UiAction::SetOverlayHotkey(hk));
                            let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
                            state.flash(format!("Atalho do Overlay salvo: {}", hk.label()));
                        }
                        HotkeyCaptureOutcome::Cancelled => {
                            state.recording_overlay_hotkey = false;
                        }
                        HotkeyCaptureOutcome::Pending => {
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_millis(80));
                        }
                    }
                }

                let active_label = state.overlay_hotkey.label();
                let rec_label = if state.recording_overlay_hotkey {
                    "Aperte tecla ou combo... (ESC cancela)".to_string()
                } else {
                    format!("Atalho atual: {}  •  Clique para gravar", active_label)
                };

                if centered_action_button(
                    ui,
                    None,
                    &rec_label,
                    if state.recording_overlay_hotkey {
                        with_alpha(pal.accent_primary, 48)
                    } else {
                        with_alpha(pal.accent_secondary, 26)
                    },
                    if state.recording_overlay_hotkey {
                        pal.accent_primary
                    } else {
                        pal.accent_secondary
                    },
                    if state.recording_overlay_hotkey {
                        pal.accent_primary
                    } else {
                        pal.text_primary
                    },
                    Vec2::new(ui.available_width(), 30.0),
                    true,
                )
                .clicked()
                {
                    state.recording_overlay_hotkey = !state.recording_overlay_hotkey;
                }

                ui.add_space(6.0);
                let btn_w = (ui.available_width() - 6.0) * 0.5;
                egui::Grid::new("overlay_hotkey_drawer_grid")
                    .num_columns(2)
                    .spacing([6.0, 6.0])
                    .show(ui, |ui| {
                        for (idx, hk) in OverlayHotkey::ALL.iter().copied().enumerate() {
                            let sel = state.overlay_hotkey == hk && !state.recording_overlay_hotkey;
                            let hk_label = hk.label();
                            if centered_action_button(
                                ui,
                                None,
                                &hk_label,
                                if sel {
                                    with_alpha(pal.accent_secondary, 36)
                                } else {
                                    pal.bg_primary
                                },
                                if sel {
                                    pal.accent_secondary
                                } else {
                                    pal.border_subtle
                                },
                                if sel {
                                    pal.text_primary
                                } else {
                                    pal.text_muted
                                },
                                Vec2::new(btn_w, 26.0),
                                true,
                            )
                            .clicked()
                            {
                                state.recording_overlay_hotkey = false;
                                state.overlay_hotkey = hk;
                                state.config.overlay_hotkey = hk;
                                let _ = action_tx.send(UiAction::SetOverlayHotkey(hk));
                                let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
                                state.flash(format!("Atalho do Overlay salvo: {}", hk.label()));
                            }
                            if idx % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });
            });

            ui.add_space(6.0);
        });
}

fn section_card(
    ui: &mut egui::Ui,
    pal: &ResolvedPalette,
    title: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    Frame::new()
        .fill(pal.bg_tertiary)
        .stroke(Stroke::new(1.0, pal.border_subtle))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .size(10.0)
                    .strong()
                    .color(pal.text_muted),
            );
            ui.add_space(6.0);
            add_contents(ui);
        });
}

fn start_screen_or_window(
    state: &mut DisCrabUiState,
    action_tx: &Sender<UiAction>,
    monitor_index: Option<usize>,
    window_hwnd: Option<isize>,
    window_pid: Option<u32>,
    title: String,
) {
    state.screen_broadcast_active = true;
    let _ = action_tx.send(UiAction::StartScreenBroadcast {
        monitor_index,
        window_hwnd,
        window_pid,
        window_title: title,
        resolution: state.selected_resolution,
        fps: state.selected_fps,
        capture_cursor: state.capture_cursor,
        include_discord_audio: state.include_discord_audio,
    });
}

fn render_stream_grid(
    ui: &mut egui::Ui,
    state: &mut DisCrabUiState,
    registry: &Arc<GpuVideoRegistry>,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
    brand_logo: Option<&egui::TextureHandle>,
    is_portrait: bool,
) {
    if state.streams.is_empty() {
        let avail = ui.available_size();
        let stack_buttons = is_portrait && avail.x < 460.0;
        let card_max_w = (avail.x - 16.0).clamp(280.0, 440.0);
        ui.allocate_ui_with_layout(
            avail,
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                Frame::new()
                    .fill(pal.bg_secondary)
                    .stroke(Stroke::new(1.0, pal.border_subtle))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(if is_portrait {
                        Margin::symmetric(22, 22)
                    } else {
                        Margin::symmetric(34, 28)
                    })
                    .show(ui, |ui| {
                        ui.set_max_width(card_max_w);
                        ui.vertical_centered(|ui| {
                            if let Some(tex) = brand_logo {
                                ui.add(egui::Image::new((
                                    tex.id(),
                                    Vec2::splat(if is_portrait { 54.0 } else { 64.0 }),
                                )));
                                ui.add_space(10.0);
                            }
                            ui.label(
                                RichText::new("Sala Pronta para Transmitir")
                                    .strong()
                                    .size(if is_portrait { 18.0 } else { 20.0 })
                                    .color(pal.text_primary),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(if is_portrait {
                                    "Escolha uma tela, janela de jogo ou placa de captura HDMI\nno painel inferior ou envie o convite para seus amigos."
                                } else {
                                    "Escolha uma tela, janela de jogo ou placa de captura HDMI\nno painel lateral ou envie o convite para seus amigos."
                                })
                                .size(12.5)
                                .color(pal.text_muted),
                            );
                            ui.add_space(16.0);

                            if stack_buttons {
                                let btn_w = (card_max_w - 48.0).max(200.0);
                                if centered_action_button(
                                    ui,
                                    Some(VectorIcon::Monitor),
                                    "Abrir Painel de Transmissao",
                                    pal.accent_primary,
                                    pal.accent_primary,
                                    Color32::WHITE,
                                    Vec2::new(btn_w, 36.0),
                                    true,
                                )
                                .clicked()
                                {
                                    state.set_active_drawer(ActiveDrawer::Broadcast);
                                    let _ = action_tx.send(UiAction::RefreshDevices);
                                }
                                ui.add_space(8.0);
                                if centered_action_button(
                                    ui,
                                    Some(VectorIcon::Link),
                                    "Copiar Convite",
                                    pal.bg_tertiary,
                                    pal.border_subtle,
                                    pal.text_primary,
                                    Vec2::new(btn_w, 34.0),
                                    true,
                                )
                                .clicked()
                                {
                                    copy_room_invite(state);
                                }
                            } else {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 10.0;
                                    if centered_action_button(
                                        ui,
                                        Some(VectorIcon::Monitor),
                                        "Abrir Painel de Transmissao",
                                        pal.accent_primary,
                                        pal.accent_primary,
                                        Color32::WHITE,
                                        Vec2::new(220.0, 36.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        state.set_active_drawer(ActiveDrawer::Broadcast);
                                        let _ = action_tx.send(UiAction::RefreshDevices);
                                    }

                                    if centered_action_button(
                                        ui,
                                        Some(VectorIcon::Link),
                                        "Copiar Convite",
                                        pal.bg_tertiary,
                                        pal.border_subtle,
                                        pal.text_primary,
                                        Vec2::new(136.0, 36.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        copy_room_invite(state);
                                    }
                                });
                            }
                        });
                    });
            },
        );
        return;
    }

    let indices: Vec<usize> = if let Some(focused) = &state.focused_stream_id {
        if let Some(i) = state.streams.iter().position(|s| &s.stream_id == focused) {
            vec![i]
        } else {
            (0..state.streams.len()).collect()
        }
    } else {
        (0..state.streams.len()).collect()
    };

    let count = indices.len();
    // On vertical/portrait monitors, stack streams 1-per-row (mobile feed style) instead of cramped side-by-side
    let cols = if is_portrait || count <= 1 { 1 } else { 2 };
    let rows = (count + cols - 1) / cols;
    let avail = ui.available_size();
    let spacing = if is_portrait { 10.0 } else { 12.0 };
    let tile_w = ((avail.x - spacing * (cols as f32 - 1.0)) / cols as f32).max(260.0);
    let max_tile_h = ((avail.y - spacing * (rows as f32 - 1.0)) / rows as f32).max(220.0);
    // Keep cards close to 16:9 proportions so multi-stream tiles never look like tall skinny strips
    let ideal_16_9_h = tile_w * (9.0 / 16.0) + 86.0;
    let tile_h = if is_portrait {
        if count == 1 {
            // In portrait mode, hug the 16:9 video cleanly without giant vertical black bars
            ideal_16_9_h.clamp(220.0, max_tile_h.max(220.0))
        } else {
            // Stacked vertical feed: crisp 16:9 cards one below another, scrollable when 3+ streams
            ideal_16_9_h.clamp(220.0, (avail.y * 0.72).max(260.0))
        }
    } else if count == 1 {
        max_tile_h
    } else {
        max_tile_h.min(ideal_16_9_h.max(260.0))
    };

    let mut toggle_focus: Option<String> = None;
    let mut toggle_popout: Option<String> = None;
    let mut enter_fullscreen: Option<String> = None;
    let mut toggle_manual_local_pause = false;
    let mut stop_local_stream: Option<(u16, StreamSourceKind)> = None;
    let mut save_color: Option<(String, discrab_core::color::VideoColorSettings)> = None;
    let local_preview_suppressed = state.is_local_preview_suppressed();
    let manual_local_paused = state.manual_pause_self_preview;
    let total_streams = state.streams.len();

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("discrab_stream_grid")
                .num_columns(cols)
                .spacing([spacing, spacing])
                .show(ui, |ui| {
                    for (pos, &idx) in indices.iter().enumerate() {
                        let is_popped =
                            state.popout_streams.contains(&state.streams[idx].stream_id);
                        let is_focused = state.focused_stream_id.as_ref()
                            == Some(&state.streams[idx].stream_id);
                        let stream = &mut state.streams[idx];
                        let card_h = if is_portrait && stream.show_color_panel {
                            tile_h + 96.0
                        } else {
                            tile_h
                        };

                        let outcome = render_stream_card(
                            ui,
                            stream,
                            Vec2::new(tile_w, card_h),
                            is_focused,
                            is_popped,
                            total_streams > 1 || is_focused,
                            local_preview_suppressed,
                            manual_local_paused,
                            registry,
                            pal,
                            action_tx,
                        );
                        if outcome.want_focus {
                            toggle_focus = Some(stream.stream_id.clone());
                        }
                        if outcome.want_popout {
                            toggle_popout = Some(stream.stream_id.clone());
                        }
                        if outcome.want_fullscreen {
                            enter_fullscreen = Some(stream.stream_id.clone());
                        }
                        if outcome.want_toggle_local_pause {
                            toggle_manual_local_pause = true;
                        }
                        if outcome.want_stop_local {
                            stop_local_stream =
                                Some((stream.descriptor.wire_stream_id, stream.descriptor.kind));
                        }
                        if outcome.color_changed {
                            save_color = Some((stream.stream_id.clone(), stream.color));
                        }

                        if (pos + 1) % cols == 0 {
                            ui.end_row();
                        }
                    }
                });
        });

    if let Some((wire_id, kind)) = stop_local_stream {
        match kind {
            StreamSourceKind::Screen | StreamSourceKind::Window => {
                state.screen_broadcast_active = false;
                let _ = action_tx.send(UiAction::StopScreenBroadcast);
            }
            StreamSourceKind::Webcam | StreamSourceKind::CaptureCard => {
                state.active_camera_streams.retain(|_, v| *v != wire_id);
                let _ = action_tx.send(UiAction::StopCameraBroadcast {
                    wire_stream_id: wire_id,
                });
            }
        }
    }

    if toggle_manual_local_pause {
        state.manual_pause_self_preview = !state.manual_pause_self_preview;
    }

    if let Some((key, col)) = save_color {
        state.config.set_color_settings(&key, col);
        let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
    }

    if let Some(id) = toggle_focus {
        if state.focused_stream_id.as_ref() == Some(&id) {
            state.focused_stream_id = None;
        } else {
            state.focused_stream_id = Some(id);
        }
    }

    if let Some(id) = toggle_popout {
        if !state.popout_streams.remove(&id) {
            state.popout_streams.insert(id);
        }
    }

    if let Some(id) = enter_fullscreen {
        state.enter_stream_fullscreen(id);
    }
}

/// Edge-to-edge native borderless Video Fullscreen player with auto-hiding translucent HUD.
pub fn render_fullscreen_stream_view(
    ctx: &egui::Context,
    state: &mut DisCrabUiState,
    registry: &Arc<GpuVideoRegistry>,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
) {
    let Some(target_id) = state.fullscreen_stream_id.clone() else {
        return;
    };
    let Some(stream_idx) = state.streams.iter().position(|s| s.stream_id == target_id) else {
        state.exit_fullscreen();
        return;
    };

    let screen = ctx.screen_rect();
    let pointer_pos = ctx.input(|i| i.pointer.hover_pos());
    if let Some(pos) = pointer_pos {
        let moved = state
            .fullscreen_last_pointer_pos
            .map(|prev| prev.distance(pos) > 1.5)
            .unwrap_or(true);
        if moved {
            state.fullscreen_last_pointer_pos = Some(pos);
            state.fullscreen_hud_last_active = Instant::now();
        }
    }

    let near_edges = pointer_pos.is_some_and(|p| {
        p.y <= screen.top() + 68.0 || p.y >= screen.bottom() - 96.0
    });
    let show_hud = state.streams[stream_idx].show_color_panel
        || near_edges
        || state.fullscreen_hud_last_active.elapsed().as_secs_f32() < 2.6;

    let local_preview_suppressed = state.is_local_preview_suppressed();
    let manual_local_paused = state.manual_pause_self_preview;
    let mut exit_requested = false;
    let mut toggle_manual_local_pause = false;
    let mut save_color: Option<(String, discrab_core::color::VideoColorSettings)> = None;

    egui::CentralPanel::default()
        .frame(Frame::new().fill(Color32::BLACK).inner_margin(Margin::ZERO))
        .show(ctx, |ui| {
            let video_rect = ui.available_rect_before_wrap();
            let video_resp = ui.allocate_rect(video_rect, egui::Sense::click());
            if video_resp.double_clicked() {
                exit_requested = true;
            }

            let stream = &state.streams[stream_idx];
            let suppress_this_local = stream.is_local && local_preview_suppressed;
            if suppress_this_local {
                ui.painter().text(
                    video_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "Previa local pausada (0% GPU)\nTransmissao segue normal para seus amigos",
                    egui::FontId::proportional(15.0),
                    pal.text_muted,
                );
            } else {
                let drawn = paint_gpu_video_rect(
                    ui,
                    video_rect,
                    registry,
                    &stream.stream_id,
                    format!("main::{}", stream.stream_id),
                    stream.color,
                    stream.view.mirrored,
                    stream.view.paused,
                );
                if !drawn {
                    ui.painter().text(
                        video_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        if stream.is_local {
                            "Aguardando quadros de video local..."
                        } else {
                            "Recebendo stream P2P QUIC..."
                        },
                        egui::FontId::proportional(15.0),
                        pal.text_muted,
                    );
                }
            }
        });

    if show_hud {
        let stream = &mut state.streams[stream_idx];

        // Top floating header bar
        egui::Area::new(egui::Id::new("discrab_fullscreen_top_hud"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(screen.left() + 16.0, screen.top() + 14.0))
            .show(ctx, |ui| {
                let bar_w = (screen.width() - 32.0).max(280.0);
                Frame::new()
                    .fill(with_alpha(pal.bg_secondary, 224))
                    .stroke(Stroke::new(1.0, with_alpha(pal.border_subtle, 210)))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(12, 7))
                    .show(ui, |ui| {
                        ui.set_min_width(bar_w - 26.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let badge = match stream.descriptor.kind {
                                StreamSourceKind::Screen => "TELA",
                                StreamSourceKind::Window => "JANELA",
                                StreamSourceKind::Webcam => "CAM",
                                StreamSourceKind::CaptureCard => "HDMI",
                            };
                            Frame::new()
                                .fill(with_alpha(pal.accent_primary, 36))
                                .stroke(Stroke::new(1.0, with_alpha(pal.accent_primary, 130)))
                                .corner_radius(CornerRadius::same(4))
                                .inner_margin(Margin::symmetric(6, 2))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(badge)
                                            .size(10.0)
                                            .strong()
                                            .color(pal.accent_primary),
                                    );
                                });
                            ui.label(
                                RichText::new(format!(
                                    "{} • {} • {}p{}",
                                    stream.descriptor.title,
                                    stream.descriptor.owner_nickname,
                                    stream.descriptor.height,
                                    stream.descriptor.fps
                                ))
                                .size(12.5)
                                .strong()
                                .color(pal.text_primary),
                            );

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if centered_action_button(
                                    ui,
                                    Some(VectorIcon::ExitFullscreen),
                                    "Sair da Tela Cheia (Esc)",
                                    with_alpha(pal.accent_primary, 32),
                                    pal.accent_primary,
                                    pal.text_primary,
                                    Vec2::new(178.0, 28.0),
                                    true,
                                )
                                .clicked()
                                {
                                    exit_requested = true;
                                }
                            });
                        });
                    });
            });

        // Bottom floating controls pill (+ inline GPU color controls when expanded)
        egui::Area::new(egui::Id::new("discrab_fullscreen_bottom_hud"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, -18.0))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(with_alpha(pal.bg_secondary, 232))
                    .stroke(Stroke::new(1.0, with_alpha(pal.border_subtle, 220)))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        if stream.show_color_panel {
                            ui.set_max_width((screen.width() - 48.0).clamp(320.0, 560.0));
                            if render_inline_color_controls(ui, &mut stream.color, pal) {
                                save_color = Some((stream.stream_id.clone(), stream.color));
                            }
                            ui.separator();
                        }

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;

                            let bars = if stream.is_local {
                                registry.get_local_audio_bars()
                            } else {
                                registry.get_stream_spectrum(&stream.stream_id)
                            };
                            let (viz_rect, _) =
                                ui.allocate_exact_size(Vec2::new(64.0, 20.0), egui::Sense::hover());
                            paint_audio_visualizer(
                                ui.painter(),
                                viz_rect,
                                &bars,
                                pal.accent_primary,
                                pal.accent_secondary,
                            );

                            if !stream.is_local {
                                if icon_button(
                                    ui,
                                    if stream.view.muted {
                                        VectorIcon::VolumeMuted
                                    } else {
                                        VectorIcon::VolumeOn
                                    },
                                    if stream.view.muted { "Ativar som" } else { "Mutar" },
                                    if stream.view.muted {
                                        pal.danger
                                    } else {
                                        pal.text_primary
                                    },
                                    stream.view.muted,
                                    Vec2::new(28.0, 26.0),
                                )
                                .clicked()
                                {
                                    stream.view.muted = !stream.view.muted;
                                    let _ = action_tx.send(UiAction::SetStreamVolume {
                                        stream_id: stream.stream_id.clone(),
                                        volume: stream.view.volume,
                                        muted: stream.view.muted,
                                    });
                                }
                                if ui
                                    .add(
                                        egui::Slider::new(&mut stream.view.volume, 0.0..=2.0)
                                            .show_value(false),
                                    )
                                    .changed()
                                {
                                    let _ = action_tx.send(UiAction::SetStreamVolume {
                                        stream_id: stream.stream_id.clone(),
                                        volume: stream.view.volume,
                                        muted: stream.view.muted,
                                    });
                                }
                            } else if centered_action_button(
                                ui,
                                Some(if manual_local_paused {
                                    VectorIcon::Eye
                                } else {
                                    VectorIcon::EyeOff
                                }),
                                if manual_local_paused {
                                    "Ver Previa"
                                } else {
                                    "0% GPU"
                                },
                                if manual_local_paused {
                                    with_alpha(pal.accent_primary, 36)
                                } else {
                                    pal.bg_tertiary
                                },
                                if manual_local_paused {
                                    pal.accent_primary
                                } else {
                                    pal.border_subtle
                                },
                                if manual_local_paused {
                                    pal.accent_primary
                                } else {
                                    pal.text_muted
                                },
                                Vec2::new(92.0, 26.0),
                                true,
                            )
                            .clicked()
                            {
                                toggle_manual_local_pause = true;
                            }

                            if icon_button(
                                ui,
                                if stream.view.paused {
                                    VectorIcon::Play
                                } else {
                                    VectorIcon::Pause
                                },
                                if stream.view.paused {
                                    "Retomar"
                                } else {
                                    "Pausar visualizacao"
                                },
                                pal.accent_primary,
                                stream.view.paused,
                                Vec2::new(28.0, 26.0),
                            )
                            .clicked()
                            {
                                stream.view.paused = !stream.view.paused;
                            }

                            if icon_button(
                                ui,
                                VectorIcon::Mirror,
                                "Espelhar horizontalmente",
                                pal.accent_primary,
                                stream.view.mirrored,
                                Vec2::new(28.0, 26.0),
                            )
                            .clicked()
                            {
                                stream.view.mirrored = !stream.view.mirrored;
                            }

                            if centered_action_button(
                                ui,
                                Some(VectorIcon::Sliders),
                                "Cor GPU",
                                if stream.show_color_panel {
                                    with_alpha(pal.accent_primary, 36)
                                } else {
                                    pal.bg_tertiary
                                },
                                if stream.show_color_panel {
                                    pal.accent_primary
                                } else {
                                    pal.border_subtle
                                },
                                if stream.show_color_panel {
                                    pal.accent_primary
                                } else {
                                    pal.text_primary
                                },
                                Vec2::new(84.0, 26.0),
                                true,
                            )
                            .clicked()
                            {
                                stream.show_color_panel = !stream.show_color_panel;
                            }

                            if !stream.is_local
                                && ui
                                    .small_button("PLI")
                                    .on_hover_text("Solicitar Keyframe IDR imediato")
                                    .clicked()
                            {
                                let _ = action_tx.send(UiAction::RequestKeyframe {
                                    peer_id: stream.descriptor.owner_peer_id.clone(),
                                    wire_stream_id: stream.descriptor.wire_stream_id,
                                });
                            }

                            if icon_button(
                                ui,
                                VectorIcon::ExitFullscreen,
                                "Sair da Tela Cheia (Esc / F11)",
                                pal.accent_primary,
                                true,
                                Vec2::new(28.0, 26.0),
                            )
                            .clicked()
                            {
                                exit_requested = true;
                            }
                        });
                    });
            });
    }

    if toggle_manual_local_pause {
        state.manual_pause_self_preview = !state.manual_pause_self_preview;
    }
    if let Some((key, col)) = save_color {
        state.config.set_color_settings(&key, col);
        let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
    }
    if exit_requested {
        state.exit_fullscreen();
    }
}

struct StreamCardOutcome {
    want_focus: bool,
    want_popout: bool,
    want_fullscreen: bool,
    want_toggle_local_pause: bool,
    want_stop_local: bool,
    color_changed: bool,
}

#[allow(clippy::too_many_arguments)]
fn render_stream_card(
    ui: &mut egui::Ui,
    stream: &mut StreamDisplayItem,
    size: Vec2,
    is_focused: bool,
    is_popped: bool,
    show_focus_btn: bool,
    local_preview_suppressed: bool,
    manual_local_paused: bool,
    registry: &Arc<GpuVideoRegistry>,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
) -> StreamCardOutcome {
    let mut out = StreamCardOutcome {
        want_focus: false,
        want_popout: false,
        want_fullscreen: false,
        want_toggle_local_pause: false,
        want_stop_local: false,
        color_changed: false,
    };

    Frame::new()
        .fill(pal.bg_secondary)
        .stroke(Stroke::new(
            1.2,
            if stream.is_local {
                with_alpha(pal.accent_primary, 180)
            } else {
                pal.border_subtle
            },
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            let inner_sz = Vec2::new((size.x - 18.0).max(220.0), (size.y - 18.0).max(180.0));
            ui.set_min_size(inner_sz);
            ui.set_max_size(inner_sz);

            ui.vertical(|ui| {
                // Header: allocate bounded left title + right action buttons so they NEVER overlap!
                let header_h = 26.0;
                let (header_rect, _) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), header_h),
                    egui::Sense::hover(),
                );
                let right_controls_w = (if stream.is_local { 68.0 } else { 0.0 })
                    + 64.0
                    + if show_focus_btn { 30.0 } else { 0.0 };
                let left_rect = egui::Rect::from_min_max(
                    header_rect.min,
                    egui::pos2(
                        (header_rect.max.x - right_controls_w - 6.0).max(header_rect.min.x + 60.0),
                        header_rect.max.y,
                    ),
                );
                let right_rect = egui::Rect::from_min_max(
                    egui::pos2(left_rect.max.x + 4.0, header_rect.min.y),
                    header_rect.max,
                );

                // Left: compact source badge + truncated title
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(left_rect), |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let badge = match stream.descriptor.kind {
                            StreamSourceKind::Screen => "TELA",
                            StreamSourceKind::Window => "JANELA",
                            StreamSourceKind::Webcam => "CAM",
                            StreamSourceKind::CaptureCard => "HDMI",
                        };
                        Frame::new()
                            .fill(with_alpha(pal.accent_primary, 28))
                            .stroke(Stroke::new(1.0, with_alpha(pal.accent_primary, 100)))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(5, 1))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(badge)
                                        .size(9.5)
                                        .strong()
                                        .color(pal.accent_primary),
                                );
                            });
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "{} • {} • {}p{}",
                                    stream.descriptor.title,
                                    stream.descriptor.owner_nickname,
                                    stream.descriptor.height,
                                    stream.descriptor.fps
                                ))
                                .size(11.5)
                                .strong()
                                .color(pal.text_primary),
                            )
                            .truncate(),
                        );
                    });
                });

                // Right: crisp vector buttons (Stop for local, Fullscreen, Pop-Out, optional Grid Focus)
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(right_rect), |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if stream.is_local {
                            if centered_action_button(
                                ui,
                                Some(VectorIcon::Stop),
                                "Parar",
                                with_alpha(pal.danger, 34),
                                pal.danger,
                                pal.danger,
                                Vec2::new(62.0, 24.0),
                                true,
                            )
                            .on_hover_text("Parar esta transmissao")
                            .clicked()
                            {
                                out.want_stop_local = true;
                            }
                        }
                        if icon_button(
                            ui,
                            VectorIcon::Fullscreen,
                            "Tela Cheia (duplo clique no video ou F11)",
                            pal.accent_primary,
                            false,
                            Vec2::new(26.0, 24.0),
                        )
                        .clicked()
                        {
                            out.want_fullscreen = true;
                        }
                        if icon_button(
                            ui,
                            VectorIcon::PopOut,
                            "Abrir em janela Pop-Out separada",
                            pal.accent_primary,
                            is_popped,
                            Vec2::new(26.0, 24.0),
                        )
                        .clicked()
                        {
                            out.want_popout = true;
                        }
                        if show_focus_btn {
                            if icon_button(
                                ui,
                                if is_focused {
                                    VectorIcon::Grid
                                } else {
                                    VectorIcon::Focus
                                },
                                if is_focused {
                                    "Voltar para grade"
                                } else {
                                    "Focar na grade"
                                },
                                pal.accent_primary,
                                is_focused,
                                Vec2::new(26.0, 24.0),
                            )
                            .clicked()
                            {
                                out.want_focus = true;
                            }
                        }
                    });
                });

                ui.add_space(4.0);

                // Video viewport (double-click enters true borderless fullscreen!)
                let reserved_bottom = if stream.show_color_panel { 134.0 } else { 36.0 };
                let video_h = (ui.available_height() - reserved_bottom).max(110.0);
                let (video_rect, video_resp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), video_h),
                    egui::Sense::click(),
                );
                if video_resp.double_clicked() {
                    out.want_fullscreen = true;
                }
                ui.painter()
                    .rect_filled(video_rect, CornerRadius::same(8), Color32::BLACK);

                let suppress_this_local = stream.is_local && local_preview_suppressed;
                if suppress_this_local {
                    ui.painter().text(
                        video_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Previa local pausada (0% GPU)\nTransmissao segue normal para seus amigos",
                        egui::FontId::proportional(13.0),
                        pal.text_muted,
                    );
                } else {
                    let drawn = paint_gpu_video_rect(
                        ui,
                        video_rect,
                        registry,
                        &stream.stream_id,
                        format!("main::{}", stream.stream_id),
                        stream.color,
                        stream.view.mirrored,
                        stream.view.paused,
                    );

                    if !drawn {
                        ui.painter().text(
                            video_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            if stream.is_local {
                                "Aguardando quadros de video local..."
                            } else {
                                "Recebendo stream P2P QUIC..."
                            },
                            egui::FontId::proportional(13.0),
                            pal.text_muted,
                        );
                    }
                }

                // Translucent audio visualizer badge bottom-left
                let bars = if stream.is_local {
                    registry.get_local_audio_bars()
                } else {
                    registry.get_stream_spectrum(&stream.stream_id)
                };
                let pill_rect = egui::Rect::from_min_size(
                    egui::pos2(video_rect.left() + 8.0, video_rect.bottom() - 26.0),
                    Vec2::new(72.0, 20.0),
                );
                ui.painter().rect_filled(
                    pill_rect,
                    CornerRadius::same(5),
                    Color32::from_rgba_unmultiplied(10, 10, 14, 175),
                );
                paint_audio_visualizer(
                    ui.painter(),
                    pill_rect.shrink(3.0),
                    &bars,
                    pal.accent_primary,
                    pal.accent_secondary,
                );

                ui.add_space(5.0);

                // Footer controls
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.spacing_mut().slider_width = if inner_sz.x < 450.0 { 74.0 } else { 110.0 };
                    if !stream.is_local {
                        if icon_button(
                            ui,
                            if stream.view.muted {
                                VectorIcon::VolumeMuted
                            } else {
                                VectorIcon::VolumeOn
                            },
                            if stream.view.muted { "Ativar som" } else { "Mutar" },
                            if stream.view.muted {
                                pal.danger
                            } else {
                                pal.text_primary
                            },
                            stream.view.muted,
                            Vec2::new(26.0, 24.0),
                        )
                        .clicked()
                        {
                            stream.view.muted = !stream.view.muted;
                            let _ = action_tx.send(UiAction::SetStreamVolume {
                                stream_id: stream.stream_id.clone(),
                                volume: stream.view.volume,
                                muted: stream.view.muted,
                            });
                        }
                        if ui
                            .add(
                                egui::Slider::new(&mut stream.view.volume, 0.0..=2.0)
                                    .show_value(false),
                            )
                            .changed()
                        {
                            let _ = action_tx.send(UiAction::SetStreamVolume {
                                stream_id: stream.stream_id.clone(),
                                volume: stream.view.volume,
                                muted: stream.view.muted,
                            });
                        }
                    } else if centered_action_button(
                        ui,
                        Some(if manual_local_paused {
                            VectorIcon::Eye
                        } else {
                            VectorIcon::EyeOff
                        }),
                        if manual_local_paused {
                            "Ver Previa"
                        } else {
                            "0% GPU"
                        },
                        if manual_local_paused {
                            with_alpha(pal.accent_primary, 36)
                        } else {
                            pal.bg_tertiary
                        },
                        if manual_local_paused {
                            pal.accent_primary
                        } else {
                            pal.border_subtle
                        },
                        if manual_local_paused {
                            pal.accent_primary
                        } else {
                            pal.text_muted
                        },
                        Vec2::new(88.0, 24.0),
                        true,
                    )
                    .on_hover_text("Pausar previa local para economizar GPU (a live continua normal para amigos)")
                    .clicked()
                    {
                        out.want_toggle_local_pause = true;
                    }

                    if icon_button(
                        ui,
                        if stream.view.paused {
                            VectorIcon::Play
                        } else {
                            VectorIcon::Pause
                        },
                        if stream.view.paused {
                            "Retomar"
                        } else {
                            "Pausar visualizacao"
                        },
                        pal.accent_primary,
                        stream.view.paused,
                        Vec2::new(26.0, 24.0),
                    )
                    .clicked()
                    {
                        stream.view.paused = !stream.view.paused;
                    }

                    if icon_button(
                        ui,
                        VectorIcon::Mirror,
                        "Espelhar horizontalmente",
                        pal.accent_primary,
                        stream.view.mirrored,
                        Vec2::new(26.0, 24.0),
                    )
                    .clicked()
                    {
                        stream.view.mirrored = !stream.view.mirrored;
                    }

                    if centered_action_button(
                        ui,
                        Some(VectorIcon::Sliders),
                        "Cor GPU",
                        if stream.show_color_panel {
                            with_alpha(pal.accent_primary, 36)
                        } else {
                            pal.bg_tertiary
                        },
                        if stream.show_color_panel {
                            pal.accent_primary
                        } else {
                            pal.border_subtle
                        },
                        if stream.show_color_panel {
                            pal.accent_primary
                        } else {
                            pal.text_primary
                        },
                        Vec2::new(82.0, 24.0),
                        true,
                    )
                    .on_hover_text("Brilho, Gama, Contraste e HDMI 16-235 em WGSL")
                    .clicked()
                    {
                        stream.show_color_panel = !stream.show_color_panel;
                    }

                    if !stream.is_local {
                        if ui
                            .small_button("PLI")
                            .on_hover_text("Solicitar Keyframe IDR imediato")
                            .clicked()
                        {
                            let _ = action_tx.send(UiAction::RequestKeyframe {
                                peer_id: stream.descriptor.owner_peer_id.clone(),
                                wire_stream_id: stream.descriptor.wire_stream_id,
                            });
                        }
                    }
                });

                if stream.show_color_panel {
                    ui.separator();
                    out.color_changed = render_inline_color_controls(ui, &mut stream.color, pal);
                }
            });
        });

    out
}

/// Bottom-anchored P2P Chat Drawer with properly sized non-clipping composer bar.
fn render_chat_drawer(
    ui: &mut egui::Ui,
    state: &mut DisCrabUiState,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Chat P2P & Arquivos")
                .strong()
                .size(14.5)
                .color(pal.text_primary),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(
                ui,
                VectorIcon::Close,
                "Fechar chat",
                pal.text_muted,
                false,
                Vec2::new(26.0, 26.0),
            )
            .clicked()
            {
                state.set_active_drawer(ActiveDrawer::None);
            }
        });
    });
    ui.label(
        RichText::new("Arraste arquivos para a janela ou cole prints com Ctrl+V.")
            .size(10.5)
            .color(pal.text_muted),
    );
    ui.separator();

    let composer_reserved_h = if state.show_kaomoji_picker {
        196.0
    } else {
        48.0
    };
    let list_h = (ui.available_height() - composer_reserved_h).max(64.0);

    // Messages area with exact height so composer always stays docked at the bottom
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), list_h),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for msg in &state.chat_messages {
                        if msg.sender_id == "system" {
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(&msg.text)
                                        .italics()
                                        .size(11.0)
                                        .color(pal.text_muted),
                                );
                            });
                            ui.add_space(6.0);
                            continue;
                        }

                        let bubble_bg = if msg.is_self {
                            with_alpha(pal.accent_primary, 26)
                        } else {
                            pal.bg_tertiary
                        };
                        Frame::new()
                            .fill(bubble_bg)
                            .stroke(Stroke::new(1.0, pal.border_subtle))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width() - 4.0);
                                ui.label(
                                    RichText::new(&msg.sender_name)
                                        .strong()
                                        .size(11.0)
                                        .color(if msg.is_self {
                                            pal.accent_primary
                                        } else {
                                            pal.accent_secondary
                                        }),
                                );
                                if !msg.text.is_empty() {
                                    ui.label(
                                        RichText::new(&msg.text)
                                            .size(12.5)
                                            .color(pal.text_primary),
                                    );
                                }
                                if let Some(att) = &msg.attachment {
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "Arquivo: {} ({:.1} KB)",
                                                att.name,
                                                att.size_bytes as f64 / 1024.0
                                            ))
                                            .size(11.5)
                                            .strong(),
                                        );
                                        if let Some(path) = &att.local_path {
                                            if ui.small_button("Abrir").clicked() {
                                                let _ = action_tx.send(
                                                    UiAction::OpenExternalPath(path.clone()),
                                                );
                                            }
                                            if ui.small_button("Salvar como").clicked() {
                                                if let Some(dest) = rfd::FileDialog::new()
                                                    .set_file_name(&att.name)
                                                    .save_file()
                                                {
                                                    let _ = std::fs::copy(path, dest);
                                                }
                                            }
                                        }
                                    });
                                }
                            });
                        ui.add_space(5.0);
                    }
                });
        },
    );

    if state.show_kaomoji_picker {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            for (idx, cat) in KAOMOJI_CATEGORIES.iter().enumerate() {
                if ui
                    .selectable_label(state.selected_kaomoji_cat == idx, cat.label)
                    .clicked()
                {
                    state.selected_kaomoji_cat = idx;
                }
            }
        });
        egui::ScrollArea::vertical().max_height(88.0).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let items = KAOMOJI_CATEGORIES[state.selected_kaomoji_cat].items;
                for &k in items {
                    if ui.small_button(k).clicked() {
                        state.chat_input.push_str(k);
                        state.chat_input.push(' ');
                    }
                }
            });
        });
    }

    ui.separator();
    ui.add_space(2.0);
    let bar_w = ui.available_width();
    let attach_w = 28.0;
    let kaomoji_w = 46.0;
    let send_w = 62.0;
    let input_w = (bar_w - attach_w - kaomoji_w - send_w - 18.0).max(70.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if icon_button(
            ui,
            VectorIcon::Attach,
            "Enviar arquivo via QUIC",
            pal.accent_primary,
            false,
            Vec2::new(attach_w, 30.0),
        )
        .clicked()
        {
            if let Some(path) = rfd::FileDialog::new().pick_file() {
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "arquivo.bin".into());
                let mime_type = guess_mime(&file_name).to_string();
                let _ = action_tx.send(UiAction::SendChatFile {
                    path,
                    file_name,
                    mime_type,
                });
            }
        }

        if centered_action_button(
            ui,
            None,
            "(^_^)",
            if state.show_kaomoji_picker {
                with_alpha(pal.accent_primary, 36)
            } else {
                pal.bg_tertiary
            },
            if state.show_kaomoji_picker {
                pal.accent_primary
            } else {
                pal.border_subtle
            },
            if state.show_kaomoji_picker {
                pal.accent_primary
            } else {
                pal.text_muted
            },
            Vec2::new(kaomoji_w, 30.0),
            true,
        )
        .on_hover_text("Kaomojis & Emotes")
        .clicked()
        {
            state.show_kaomoji_picker = !state.show_kaomoji_picker;
        }

        let input_resp = ui.add_sized(
            Vec2::new(input_w, 30.0),
            egui::TextEdit::singleline(&mut state.chat_input)
                .margin(Margin::symmetric(8, 6))
                .hint_text("Mensagem..."),
        );
        let send_enter =
            input_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

        if centered_action_button(
            ui,
            None,
            "Enviar",
            pal.accent_primary,
            pal.accent_primary,
            Color32::WHITE,
            Vec2::new(send_w, 30.0),
            true,
        )
        .clicked()
            || send_enter
        {
            let txt = state.chat_input.trim().to_string();
            if !txt.is_empty() {
                state.chat_input.clear();
                let _ = action_tx.send(UiAction::SendChatText(txt));
            }
        }
    });
}

fn copy_room_invite(state: &mut DisCrabUiState) {
    let invite_text = if state.shareable_ticket.starts_with("DC2_") {
        format_shareable_invite_from_ticket(
            &state.active_room_name,
            &state.active_room_password,
            &state.shareable_ticket,
        )
    } else {
        let peers = if state.local_node_id.is_empty() {
            Vec::new()
        } else {
            vec![state.local_node_id.clone()]
        };
        format_shareable_invite(&state.active_room_name, &state.active_room_password, &peers)
    };
    if let Ok(mut cb) = arboard::Clipboard::new() {
        let _ = cb.set_text(invite_text);
        state.flash("Convite copiado! Envie no Discord ou WhatsApp.");
    }
}

fn guess_mime(file_name: &str) -> &'static str {
    let lower = file_name.to_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".mp4") {
        "video/mp4"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else if lower.ends_with(".zip") {
        "application/zip"
    } else {
        "application/octet-stream"
    }
}

#[cfg(test)]
mod tests {
    use super::is_portrait_layout;
    use egui::{pos2, Rect};

    #[test]
    fn vertical_monitors_and_narrow_windows_use_portrait_layout() {
        // 1080x1920 vertical monitor
        assert!(is_portrait_layout(Rect::from_min_max(
            pos2(0.0, 0.0),
            pos2(1080.0, 1920.0)
        )));
        // 1440x2560 vertical monitor
        assert!(is_portrait_layout(Rect::from_min_max(
            pos2(0.0, 0.0),
            pos2(1440.0, 2560.0)
        )));
        // Narrow snapped window
        assert!(is_portrait_layout(Rect::from_min_max(
            pos2(0.0, 0.0),
            pos2(540.0, 860.0)
        )));
        // Compact narrow square-ish window (< 820px wide)
        assert!(is_portrait_layout(Rect::from_min_max(
            pos2(0.0, 0.0),
            pos2(760.0, 740.0)
        )));
    }

    #[test]
    fn landscape_monitors_keep_desktop_side_by_side_layout() {
        // Default desktop workspace size
        assert!(!is_portrait_layout(Rect::from_min_max(
            pos2(0.0, 0.0),
            pos2(1260.0, 780.0)
        )));
        // 1920x1080 horizontal monitor
        assert!(!is_portrait_layout(Rect::from_min_max(
            pos2(0.0, 0.0),
            pos2(1920.0, 1080.0)
        )));
        // 2560x1440 horizontal monitor
        assert!(!is_portrait_layout(Rect::from_min_max(
            pos2(0.0, 0.0),
            pos2(2560.0, 1440.0)
        )));
    }
}
