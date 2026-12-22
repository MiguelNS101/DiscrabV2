//! Modals (Theme Customizer, Peer Health Inspector, Auto-Updater), Presence Toasts,
//! and Native Multi-Window Pop-Out OS Viewports (`ctx.show_viewport_immediate`).
//! Uses crisp vector icons + clean labels (zero missing-glyph tofu boxes).

use crate::gpu_video::{paint_gpu_video_rect, GpuVideoRegistry};
use crate::icons::{centered_action_button, icon_button, load_brand_window_icon, VectorIcon};
use crate::state::{DisCrabUiState, UiAction};
use crate::theme::{with_alpha, ResolvedPalette};
use crate::views::titlebar::paint_audio_visualizer;
use crossbeam_channel::Sender;
use discrab_core::color::{VideoColorSettings, VIDEO_COLOR_PRESETS};
use discrab_core::theme::THEME_PRESETS;
use discrab_core::types::{PeerPathKind, StreamId};
use discrab_core::{APP_VERSION, FIXED_GITHUB_REPO};
use egui::{
    Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2, ViewportBuilder, ViewportCommand,
    ViewportId,
};
use std::sync::Arc;

pub fn render_popout_viewports(
    ctx: &egui::Context,
    state: &mut DisCrabUiState,
    registry: &Arc<GpuVideoRegistry>,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
) {
    let active_popouts: Vec<StreamId> = state.popout_streams.iter().cloned().collect();
    let mut to_close: Vec<StreamId> = Vec::new();

    for stream_id in active_popouts {
        let Some(stream_idx) = state.streams.iter().position(|s| s.stream_id == stream_id) else {
            to_close.push(stream_id);
            continue;
        };

        let title = format!(
            "DisCrab Pop-Out • {} ({})",
            state.streams[stream_idx].descriptor.title,
            state.streams[stream_idx].descriptor.owner_nickname
        );
        let pinned = *state.popout_always_on_top.get(&stream_id).unwrap_or(&true);
        let vp_id = ViewportId::from_hash_of(("discrab_popout", &stream_id));

        let mut builder = ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([640.0, 390.0])
            .with_min_inner_size([320.0, 210.0])
            .with_window_level(if pinned {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            });
        if let Some(icon) = load_brand_window_icon() {
            builder = builder.with_icon(icon);
        }

        ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, _class| {
            if vp_ctx.input(|i| i.viewport().close_requested()) {
                to_close.push(stream_id.clone());
                return;
            }

            let is_popout_fs = state.popout_fullscreen.contains(&stream_id);
            let mut fs_target: Option<bool> = None;
            let (f11_pressed, esc_pressed) = vp_ctx.input(|i| {
                (
                    i.key_pressed(egui::Key::F11),
                    i.key_pressed(egui::Key::Escape),
                )
            });
            if f11_pressed {
                fs_target = Some(!is_popout_fs);
            } else if esc_pressed && is_popout_fs {
                fs_target = Some(false);
            }

            let stream = &mut state.streams[stream_idx];
            let mut close_clicked = false;
            let mut pin_toggled = false;

            let vp_screen = vp_ctx.screen_rect();
            let near_bottom = vp_ctx
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|p| p.y >= vp_screen.bottom() - 80.0);
            let show_bottom_bar = !is_popout_fs || stream.show_color_panel || near_bottom;

            if show_bottom_bar {
                egui::TopBottomPanel::bottom("popout_controls")
                    .frame(
                        Frame::new()
                            .fill(pal.bg_secondary)
                            .inner_margin(Margin::symmetric(10, 6)),
                    )
                    .show(vp_ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&stream.descriptor.title)
                                        .strong()
                                        .size(12.0)
                                        .color(pal.text_primary),
                                )
                                .truncate(),
                            );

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
                            let vol_resp = ui.add(
                                egui::Slider::new(&mut stream.view.volume, 0.0..=2.0)
                                    .show_value(false)
                                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                            );
                            if vol_resp.changed() {
                                let _ = action_tx.send(UiAction::SetStreamVolume {
                                    stream_id: stream.stream_id.clone(),
                                    volume: stream.view.volume,
                                    muted: stream.view.muted,
                                });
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
                                Vec2::new(80.0, 24.0),
                                true,
                            )
                            .clicked()
                            {
                                stream.show_color_panel = !stream.show_color_panel;
                            }

                            if icon_button(
                                ui,
                                VectorIcon::Mirror,
                                "Espelhar",
                                pal.accent_primary,
                                stream.view.mirrored,
                                Vec2::new(26.0, 24.0),
                            )
                            .clicked()
                            {
                                stream.view.mirrored = !stream.view.mirrored;
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if centered_action_button(
                                    ui,
                                    Some(VectorIcon::Close),
                                    "Fechar",
                                    with_alpha(pal.danger, 28),
                                    pal.danger,
                                    pal.danger,
                                    Vec2::new(72.0, 24.0),
                                    true,
                                )
                                .clicked()
                                {
                                    close_clicked = true;
                                }
                                if icon_button(
                                    ui,
                                    if is_popout_fs {
                                        VectorIcon::ExitFullscreen
                                    } else {
                                        VectorIcon::Fullscreen
                                    },
                                    if is_popout_fs {
                                        "Sair da Tela Cheia (F11 / Esc / duplo clique)"
                                    } else {
                                        "Tela Cheia (F11 / duplo clique)"
                                    },
                                    pal.accent_primary,
                                    is_popout_fs,
                                    Vec2::new(26.0, 24.0),
                                )
                                .clicked()
                                {
                                    fs_target = Some(!is_popout_fs);
                                }
                                if centered_action_button(
                                    ui,
                                    Some(VectorIcon::Pin),
                                    "Topo",
                                    if pinned {
                                        with_alpha(pal.accent_primary, 36)
                                    } else {
                                        pal.bg_tertiary
                                    },
                                    if pinned {
                                        pal.accent_primary
                                    } else {
                                        pal.border_subtle
                                    },
                                    if pinned {
                                        pal.accent_primary
                                    } else {
                                        pal.text_muted
                                    },
                                    Vec2::new(66.0, 24.0),
                                    true,
                                )
                                .on_hover_text("Fixar sempre por cima do jogo")
                                .clicked()
                                {
                                    pin_toggled = true;
                                }
                            });
                        });

                        if stream.show_color_panel {
                            ui.separator();
                            render_inline_color_controls(ui, &mut stream.color, pal);
                        }
                    });
            }

            egui::CentralPanel::default()
                .frame(Frame::new().fill(Color32::BLACK).inner_margin(Margin::ZERO))
                .show(vp_ctx, |ui| {
                    let rect = ui.available_rect_before_wrap();
                    let video_resp = ui.allocate_rect(rect, egui::Sense::click());
                    if video_resp.double_clicked() {
                        fs_target = Some(!is_popout_fs);
                    }
                    let drawn = paint_gpu_video_rect(
                        ui,
                        rect,
                        registry,
                        &stream.stream_id,
                        format!("popout::{}", stream.stream_id),
                        stream.color,
                        stream.view.mirrored,
                        stream.view.paused,
                    );
                    if !drawn {
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "Aguardando quadro de video...",
                            egui::FontId::proportional(13.0),
                            pal.text_muted,
                        );
                    }

                    if !is_popout_fs || near_bottom {
                        let bars = if stream.is_local {
                            registry.get_local_audio_bars()
                        } else {
                            registry.get_stream_spectrum(&stream.stream_id)
                        };
                        let viz_rect = egui::Rect::from_min_size(
                            egui::pos2(rect.left() + 10.0, rect.bottom() - 28.0),
                            Vec2::new(72.0, 20.0),
                        );
                        paint_audio_visualizer(
                            ui.painter(),
                            viz_rect,
                            &bars,
                            pal.accent_primary,
                            pal.accent_secondary,
                        );
                    }
                });

            if !stream.view.paused {
                vp_ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }

            if let Some(next_fs) = fs_target {
                if next_fs {
                    state.popout_fullscreen.insert(stream_id.clone());
                } else {
                    state.popout_fullscreen.remove(&stream_id);
                }
                vp_ctx.send_viewport_cmd(ViewportCommand::Fullscreen(next_fs));
            }
            if pin_toggled {
                let next = !pinned;
                state.popout_always_on_top.insert(stream_id.clone(), next);
                vp_ctx.send_viewport_cmd(ViewportCommand::WindowLevel(if next {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                }));
            }
            if close_clicked {
                to_close.push(stream_id.clone());
            }
        });
    }

    for id in to_close {
        state.popout_streams.remove(&id);
        state.popout_fullscreen.remove(&id);
    }
}

pub fn render_inline_color_controls(
    ui: &mut egui::Ui,
    color: &mut VideoColorSettings,
    pal: &ResolvedPalette,
) -> bool {
    let mut changed = false;

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Presets GPU:").size(11.0).color(pal.text_muted));
        for preset in VIDEO_COLOR_PRESETS {
            if ui
                .small_button(preset.short_label)
                .on_hover_text(preset.description)
                .clicked()
            {
                *color = preset.settings;
                changed = true;
            }
        }
        if ui
            .checkbox(&mut color.hdmi_range_fix, "HDMI 16-235 Fix")
            .on_hover_text("Expande alcance limitado de placas HDMI/captura (corrige imagem lavada/escura)")
            .changed()
        {
            changed = true;
        }
    });

    ui.columns(2, |cols| {
        if cols[0]
            .add(
                egui::Slider::new(&mut color.brightness, 50.0..=200.0)
                    .text("Brilho %")
                    .fixed_decimals(0),
            )
            .changed()
        {
            changed = true;
        }
        if cols[0]
            .add(
                egui::Slider::new(&mut color.contrast, 50.0..=200.0)
                    .text("Contraste %")
                    .fixed_decimals(0),
            )
            .changed()
        {
            changed = true;
        }
        if cols[0]
            .add(
                egui::Slider::new(&mut color.gamma, 0.5..=2.4)
                    .text("Gama")
                    .fixed_decimals(2),
            )
            .changed()
        {
            changed = true;
        }
        if cols[1]
            .add(
                egui::Slider::new(&mut color.saturation, 0.0..=200.0)
                    .text("Saturacao %")
                    .fixed_decimals(0),
            )
            .changed()
        {
            changed = true;
        }
        if cols[1]
            .add(
                egui::Slider::new(&mut color.warmth, -50.0..=50.0)
                    .text("Temp.")
                    .fixed_decimals(0),
            )
            .changed()
        {
            changed = true;
        }
        if cols[1].button("Restaurar Padrao").clicked() {
            *color = VideoColorSettings::default();
            changed = true;
        }
    });

    changed
}

pub fn render_theme_modal(
    ctx: &egui::Context,
    state: &mut DisCrabUiState,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
) {
    if !state.show_theme_modal {
        return;
    }

    let mut open = state.show_theme_modal;
    let mut changed = false;

    egui::Window::new("Personalizar Tema — DisCrab V2")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(430.0)
        .show(ctx, |ui| {
            ui.label(
                RichText::new("PRESETS OFICIAIS DISCRAB")
                    .size(10.5)
                    .strong()
                    .color(pal.text_muted),
            );
            ui.add_space(6.0);

            egui::Grid::new("theme_presets_grid")
                .num_columns(2)
                .spacing([8.0, 8.0])
                .show(ui, |ui| {
                    for (idx, preset) in THEME_PRESETS.iter().enumerate() {
                        let is_selected = state.config.theme.preset_id == preset.id;
                        if centered_action_button(
                            ui,
                            None,
                            preset.name,
                            if is_selected {
                                with_alpha(pal.accent_primary, 32)
                            } else {
                                pal.bg_tertiary
                            },
                            if is_selected {
                                pal.accent_primary
                            } else {
                                pal.border_subtle
                            },
                            if is_selected {
                                pal.accent_primary
                            } else {
                                pal.text_primary
                            },
                            Vec2::new(192.0, 32.0),
                            true,
                        )
                        .on_hover_text(preset.description)
                        .clicked()
                        {
                            state.config.theme = preset.config();
                            changed = true;
                        }
                        if idx % 2 == 1 {
                            ui.end_row();
                        }
                    }
                });

            ui.separator();
            ui.label(
                RichText::new("AJUSTE FINO")
                    .size(10.5)
                    .strong()
                    .color(pal.text_muted),
            );
            if ui
                .add(
                    egui::Slider::new(&mut state.config.theme.card_radius, 0.0..=18.0)
                        .text("Arredondamento Cards (px)"),
                )
                .changed()
            {
                changed = true;
            }
            if ui
                .add(
                    egui::Slider::new(&mut state.config.theme.ui_scale, 0.85..=1.25)
                        .text("Escala da Interface")
                        .fixed_decimals(2),
                )
                .changed()
            {
                changed = true;
            }

            ui.horizontal(|ui| {
                ui.label("Cor de Destaque:");
                if ui
                    .color_edit_button_srgb(&mut state.config.theme.accent_primary)
                    .changed()
                {
                    changed = true;
                }
                ui.label("Secundaria:");
                if ui
                    .color_edit_button_srgb(&mut state.config.theme.accent_secondary)
                    .changed()
                {
                    changed = true;
                }
            });
        });

    state.show_theme_modal = open;
    if changed {
        let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
    }
}

pub fn render_peer_health_modal(
    ctx: &egui::Context,
    state: &mut DisCrabUiState,
    pal: &ResolvedPalette,
) {
    if !state.show_peer_health_modal {
        return;
    }

    let mut open = state.show_peer_health_modal;
    egui::Window::new("Inspetor de Saude P2P (iroh QUIC)")
        .open(&mut open)
        .collapsible(false)
        .default_width(500.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Encoder:").color(pal.text_muted));
                ui.label(RichText::new(&state.encoder_label).strong());
                ui.separator();
                ui.label(RichText::new("Bitrate Alvo:").color(pal.text_muted));
                ui.label(
                    RichText::new(format!("{} kbps", state.target_bitrate_kbps))
                        .strong()
                        .color(pal.accent_primary),
                );
            });
            ui.label(
                RichText::new(format!("Seu Node ID: {}", state.local_node_id))
                    .size(10.5)
                    .color(pal.text_muted),
            );
            ui.separator();

            if state.peer_health.is_empty() {
                ui.label(
                    RichText::new("Nenhum outro peer conectado na sala ainda.")
                        .color(pal.text_muted),
                );
            } else {
                egui::Grid::new("peer_health_grid")
                    .striped(true)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.strong("Peer");
                        ui.strong("Rota");
                        ui.strong("RTT");
                        ui.strong("Perda");
                        ui.strong("TX / RX");
                        ui.end_row();

                        for p in &state.peer_health {
                            ui.label(&p.nickname);
                            let (route_label, route_col) = match p.path {
                                PeerPathKind::DirectUdp => ("P2P Direto", pal.success),
                                PeerPathKind::Relay => ("Iroh Relay", pal.warning),
                                PeerPathKind::Connecting => ("Conectando...", pal.text_muted),
                            };
                            ui.label(RichText::new(route_label).color(route_col));
                            let rtt_col = if p.rtt_ms < 60 {
                                pal.success
                            } else if p.rtt_ms < 120 {
                                pal.warning
                            } else {
                                pal.danger
                            };
                            ui.label(RichText::new(format!("{} ms", p.rtt_ms)).color(rtt_col));
                            ui.label(format!("{:.1}%", p.packet_loss_pct));
                            ui.label(format!("{} / {} kbps", p.tx_kbps, p.rx_kbps));
                            ui.end_row();
                        }
                    });
            }
        });

    state.show_peer_health_modal = open;
}

pub fn render_updater_modal(
    ctx: &egui::Context,
    state: &mut DisCrabUiState,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
    brand_logo: Option<&egui::TextureHandle>,
) {
    if !state.show_updater_modal {
        return;
    }

    let mut open = state.show_updater_modal;
    egui::Window::new("Atualizador Nativo — DisCrab V2")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(420.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(tex) = brand_logo {
                    ui.add(egui::Image::new((tex.id(), Vec2::splat(36.0))));
                    ui.add_space(6.0);
                }
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(format!("Versao instalada: v{APP_VERSION}"))
                            .strong()
                            .color(pal.text_primary),
                    );
                    ui.label(
                        RichText::new(format!("Repositorio oficial: {FIXED_GITHUB_REPO}"))
                            .size(11.0)
                            .color(pal.text_muted),
                    );
                });
            });
            ui.add_space(8.0);

            if state.update_checking {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Verificando lancamentos no GitHub...");
                });
            } else if let Some(err) = &state.update_error {
                ui.label(RichText::new(err).color(pal.danger));
            } else if let Some(info) = &state.update_info {
                if info.has_update {
                    let asset_label = info
                        .asset_name
                        .as_deref()
                        .unwrap_or("DisCrabV2-Portable.exe");
                    ui.label(
                        RichText::new(format!(
                            "Nova versao disponivel: {} ({}, {:.1} MB)",
                            info.latest_version, asset_label, info.asset_size_mb
                        ))
                        .strong()
                        .color(pal.success),
                    );
                    if !info.release_notes.is_empty() {
                        ui.add_space(4.0);
                        egui::ScrollArea::vertical().max_height(110.0).show(ui, |ui| {
                            ui.label(
                                RichText::new(&info.release_notes)
                                    .size(11.5)
                                    .color(pal.text_muted),
                            );
                        });
                    }
                    ui.add_space(8.0);
                    if let Some(url) = &info.download_url {
                        let is_installing = state.update_progress.as_ref().is_some_and(|p| {
                            matches!(
                                p.stage.as_str(),
                                "connecting" | "downloading" | "installing"
                            )
                        });
                        if centered_action_button(
                            ui,
                            Some(VectorIcon::Download),
                            if is_installing {
                                "Baixando e Instalando..."
                            } else {
                                "Baixar e Instalar Agora"
                            },
                            pal.accent_primary,
                            pal.accent_primary,
                            Color32::WHITE,
                            Vec2::new(ui.available_width(), 34.0),
                            !is_installing,
                        )
                        .clicked()
                        {
                            let _ = action_tx.send(UiAction::InstallUpdate {
                                download_url: url.clone(),
                            });
                        }
                    }
                } else {
                    ui.label(
                        RichText::new("Voce ja esta usando a versao mais recente do DisCrab!")
                            .color(pal.success),
                    );
                }
            }

            if let Some(prog) = &state.update_progress {
                ui.add_space(8.0);
                ui.add(
                    egui::ProgressBar::new((prog.percent as f32 / 100.0).clamp(0.0, 1.0))
                        .show_percentage(),
                );
                let msg_col = if prog.stage == "error" {
                    pal.danger
                } else {
                    pal.text_muted
                };
                ui.label(RichText::new(&prog.message).size(11.0).color(msg_col));
            }

            ui.add_space(8.0);
            if centered_action_button(
                ui,
                Some(VectorIcon::Refresh),
                "Verificar Novamente",
                pal.bg_tertiary,
                pal.border_subtle,
                pal.text_primary,
                Vec2::new(170.0, 30.0),
                true,
            )
            .clicked()
            {
                state.update_checking = true;
                state.update_error = None;
                let _ = action_tx.send(UiAction::CheckForUpdates);
            }
        });

    state.show_updater_modal = open;
}

pub fn render_presence_toasts(
    ctx: &egui::Context,
    state: &DisCrabUiState,
    pal: &ResolvedPalette,
) {
    if state.toasts.is_empty() && state.status_flash.is_none() {
        return;
    }

    egui::Area::new(egui::Id::new("discrab_presence_toasts"))
        .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-14.0, 52.0))
        .interactable(false)
        .show(ctx, |ui| {
            ui.set_max_width(290.0);

            if let Some((msg, _)) = &state.status_flash {
                Frame::new()
                    .fill(with_alpha(pal.bg_secondary, 244))
                    .stroke(Stroke::new(1.0, pal.accent_primary))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.label(RichText::new(msg).size(11.5).strong().color(pal.text_primary));
                    });
                ui.add_space(4.0);
            }

            for (toast, _) in &state.toasts {
                let border = if toast.joined {
                    pal.success
                } else {
                    pal.warning
                };
                let title = if toast.joined {
                    format!("{} entrou na sala", toast.nickname)
                } else {
                    format!("{} saiu da sala", toast.nickname)
                };
                let subtitle = if toast.joined {
                    "Conectado via QUIC P2P"
                } else {
                    "Desconectado"
                };
                Frame::new()
                    .fill(with_alpha(pal.bg_secondary, 244))
                    .stroke(Stroke::new(1.0, border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.label(RichText::new(title).strong().size(12.0).color(border));
                        ui.label(RichText::new(subtitle).size(10.5).color(pal.text_muted));
                    });
                ui.add_space(4.0);
            }
        });
}
