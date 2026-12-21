//! Authentic Full-Screen Steam / Discord-Style Gaming Overlay HUD (`ctx.show_viewport_immediate`).
//! Triggered globally via hotkey (e.g. `Alt + Shift + D`) over any game or app:
//! - Hidden from Windows Taskbar & Alt+Tab (`with_taskbar(false)` + `WS_EX_TOOLWINDOW`)
//! - Smooth cubic ease-out fade-in / fade-out of the real Gaussian-blurred & darkened screen
//! - Zero enclosed "desktop app window" box: slim floating Top HUD Bar, open centered floating
//!   GPU stream cards directly over the blurred game, and a floating Bottom Control Dock
//! - Click anywhere on the open darkened backdrop or press `ESC` to fade smoothly back to the game.

use crate::gpu_video::{paint_gpu_video_rect, GpuVideoRegistry};
use crate::icons::{centered_action_button, icon_button, VectorIcon};
use crate::state::{DisCrabUiState, UiAction};
use crate::theme::{with_alpha, ResolvedPalette};
use crate::views::hotkey::{poll_hotkey_capture, HotkeyCaptureOutcome};
use crate::views::titlebar::paint_audio_visualizer;
use crossbeam_channel::Sender;
use discrab_core::types::{AudioSourceMode, OverlayHotkey, StreamSourceKind, WindowItem};
use egui::{
    Color32, CornerRadius, Frame, Margin, Rect, RichText, Sense, Stroke, Vec2, ViewportBuilder,
    ViewportId,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const OVERLAY_VIEWPORT_TITLE: &str = "DisCrab V2 Overlay";

fn scale_alpha(c: Color32, factor: f32) -> Color32 {
    let a = ((c.a() as f32) * factor.clamp(0.0, 1.0)).round() as u8;
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

pub fn render_overlay_viewport(
    ctx: &egui::Context,
    state: &mut DisCrabUiState,
    registry: &Arc<GpuVideoRegistry>,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
    brand_logo: Option<&egui::TextureHandle>,
    backdrop_tex: Option<&egui::TextureHandle>,
) {
    if !state.overlay_open {
        return;
    }

    // Advance smooth fade-in (190ms) / fade-out (135ms) animation
    let now = Instant::now();
    let dt = now
        .saturating_duration_since(state.overlay_anim_last_tick)
        .as_secs_f32()
        .min(0.05);
    state.overlay_anim_last_tick = now;

    if state.overlay_closing {
        state.overlay_anim_t = (state.overlay_anim_t - dt / 0.135).max(0.0);
        if state.overlay_anim_t <= 0.001 {
            state.overlay_open = false;
            state.overlay_closing = false;
            state.overlay_anim_t = 0.0;
            return;
        }
    } else {
        state.overlay_anim_t = (state.overlay_anim_t + dt / 0.190).min(1.0);
    }

    let anim = ease_out_cubic(state.overlay_anim_t);
    let is_animating = state.overlay_closing || state.overlay_anim_t < 0.999;

    // Exact logical monitor rect on Frame 0 (zero window jump or resize flicker)
    let ppp = ctx.pixels_per_point().max(1.0);
    let (init_pos, init_size) = if let Some([l, t, w, h]) = state.overlay_monitor_rect {
        (
            [l as f32 / ppp, t as f32 / ppp],
            [(w as f32 / ppp).max(640.0), (h as f32 / ppp).max(360.0)],
        )
    } else {
        let mon = ctx
            .input(|i| i.viewport().monitor_size)
            .unwrap_or(Vec2::new(1920.0, 1080.0));
        ([0.0, 0.0], [mon.x, mon.y])
    };

    let vp_id = ViewportId::from_hash_of("discrab_v2_gaming_overlay");
    let builder = ViewportBuilder::default()
        .with_title(OVERLAY_VIEWPORT_TITLE)
        .with_position(init_pos)
        .with_inner_size(init_size)
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_taskbar(false)
        .with_window_level(egui::WindowLevel::AlwaysOnTop);

    let mut request_close = false;
    let mut quick_share_window: Option<WindowItem> = None;
    let mut quick_share_screen = false;
    let mut stop_screen = false;
    let mut stop_camera_wid: Option<u16> = None;
    let mut toggle_focus: Option<String> = None;
    let mut toggle_popout: Option<String> = None;
    let mut new_hotkey: Option<OverlayHotkey> = None;
    let mut toggle_recording = false;
    let mut stop_recording = false;

    // Resolve the detected foreground window (respecting default Discord exclusion)
    let detected_target: Option<WindowItem> = state
        .overlay_foreground_window
        .clone()
        .filter(|w| state.include_discord_audio || !w.is_discord());

    ctx.show_viewport_immediate(vp_id, builder, |vp_ctx, _class| {
        if state.recording_overlay_hotkey {
            match poll_hotkey_capture(vp_ctx) {
                HotkeyCaptureOutcome::Captured(hk) => {
                    new_hotkey = Some(hk);
                    stop_recording = true;
                }
                HotkeyCaptureOutcome::Cancelled => {
                    stop_recording = true;
                }
                HotkeyCaptureOutcome::Pending => {
                    vp_ctx.request_repaint_after(Duration::from_millis(80));
                }
            }
            if vp_ctx.input(|i| i.viewport().close_requested()) {
                request_close = true;
            }
        } else if vp_ctx.input(|i| {
            i.viewport().close_requested() || i.key_pressed(egui::Key::Escape)
        }) {
            request_close = true;
        }

        egui::CentralPanel::default()
            .frame(Frame::new().fill(Color32::TRANSPARENT).inner_margin(Margin::ZERO))
            .show(vp_ctx, |ui| {
                let screen_rect = ui.max_rect();
                let painter = ui.painter().clone();

                // 1. Full-Screen Smoothly Animated Gaussian Blur + Darkening Scrim (Steam / Discord feel)
                if let Some(bg_tex) = backdrop_tex {
                    let img_alpha = (anim * 255.0).round() as u8;
                    if img_alpha > 0 {
                        painter.image(
                            bg_tex.id(),
                            screen_rect,
                            Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::from_rgba_unmultiplied(255, 255, 255, img_alpha),
                        );
                    }
                    painter.rect_filled(
                        screen_rect,
                        CornerRadius::ZERO,
                        Color32::from_rgba_unmultiplied(5, 8, 15, (anim * 176.0).round() as u8),
                    );
                } else {
                    painter.rect_filled(
                        screen_rect,
                        CornerRadius::ZERO,
                        Color32::from_rgba_unmultiplied(5, 8, 15, (anim * 212.0).round() as u8),
                    );
                }

                // Soft atmospheric top/bottom vignette gradients
                let vig_h = (screen_rect.height() * 0.16).clamp(56.0, 180.0);
                painter.rect_filled(
                    Rect::from_min_max(
                        screen_rect.min,
                        egui::pos2(screen_rect.max.x, screen_rect.min.y + vig_h),
                    ),
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, (anim * 78.0).round() as u8),
                );
                painter.rect_filled(
                    Rect::from_min_max(
                        egui::pos2(screen_rect.min.x, screen_rect.max.y - vig_h),
                        screen_rect.max,
                    ),
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, (anim * 88.0).round() as u8),
                );

                // Floating glass surfaces (animated opacity + subtle 14px slide-in)
                let slide = (1.0 - anim) * 14.0;
                let dock_bg = scale_alpha(
                    Color32::from_rgba_unmultiplied(
                        pal.bg_secondary.r(),
                        pal.bg_secondary.g(),
                        pal.bg_secondary.b(),
                        216,
                    ),
                    anim,
                );
                let tile_bg = scale_alpha(
                    Color32::from_rgba_unmultiplied(
                        pal.bg_secondary.r(),
                        pal.bg_secondary.g(),
                        pal.bg_secondary.b(),
                        210,
                    ),
                    anim,
                );
                let glass_rim = scale_alpha(Color32::from_rgba_unmultiplied(255, 255, 255, 36), anim);
                let accent_rim = scale_alpha(with_alpha(pal.accent_primary, 135), anim);

                // Track interactive HUD zones so clicking anywhere ELSE on the open darkened screen closes the overlay
                let mut interactive_rects: Vec<Rect> = Vec::with_capacity(8);

                // 2. FLOATING TOP HUD BAR (sleek translucent bar — no outer desktop window!)
                let top_w = (screen_rect.width() - 48.0).clamp(620.0, 1080.0);
                let top_h = 46.0;
                let top_rect = Rect::from_center_size(
                    egui::pos2(screen_rect.center().x, screen_rect.min.y + 42.0 - slide),
                    Vec2::new(top_w, top_h),
                );
                interactive_rects.push(top_rect);

                // Ambient shadow behind top floating bar
                painter.rect_filled(
                    top_rect.expand(8.0),
                    CornerRadius::same(18),
                    Color32::from_rgba_unmultiplied(0, 0, 0, (anim * 58.0).round() as u8),
                );
                painter.rect(
                    top_rect,
                    CornerRadius::same(13),
                    dock_bg,
                    Stroke::new(1.0, accent_rim),
                    egui::StrokeKind::Outside,
                );

                ui.allocate_new_ui(
                    egui::UiBuilder::new().max_rect(top_rect.shrink2(Vec2::new(14.0, 6.0))),
                    |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;

                            if let Some(tex) = brand_logo {
                                ui.add(egui::Image::new((tex.id(), Vec2::splat(24.0))));
                            }
                            ui.label(
                                RichText::new("DisCrab")
                                    .strong()
                                    .size(14.0)
                                    .color(scale_alpha(pal.text_primary, anim)),
                            );
                            ui.label(
                                RichText::new("OVERLAY")
                                    .strong()
                                    .size(10.0)
                                    .color(scale_alpha(pal.accent_primary, anim)),
                            );
                            if state.in_room {
                                ui.label(
                                    RichText::new(format!(
                                        "• {} ({} online)",
                                        state.active_room_name, state.peer_count
                                    ))
                                    .size(11.5)
                                    .color(scale_alpha(pal.text_muted, anim)),
                                );
                            }

                            ui.separator();

                            if state.in_room {
                                if let Some(ref fg) = detected_target {
                                    let short_title = truncate_chars(&fg.title, 24);
                                    let cta_label = format!("Compartilhar: {short_title}");
                                    if centered_action_button(
                                        ui,
                                        Some(VectorIcon::Window),
                                        &cta_label,
                                        scale_alpha(pal.accent_primary, anim),
                                        scale_alpha(pal.accent_primary, anim),
                                        scale_alpha(Color32::WHITE, anim),
                                        Vec2::new(240.0, 30.0),
                                        true,
                                    )
                                    .on_hover_text(format!(
                                        "Transmitir imediatamente a janela '{}' ({}) com audio isolado",
                                        fg.title, fg.process_name
                                    ))
                                    .clicked()
                                    {
                                        quick_share_window = Some(fg.clone());
                                    }
                                } else if centered_action_button(
                                    ui,
                                    Some(VectorIcon::Monitor),
                                    "Compartilhar Tela Agora",
                                    scale_alpha(pal.accent_primary, anim),
                                    scale_alpha(pal.accent_primary, anim),
                                    scale_alpha(Color32::WHITE, anim),
                                    Vec2::new(192.0, 30.0),
                                    true,
                                )
                                .on_hover_text(
                                    "Transmitir monitor principal com audio do PC (sem Discord)",
                                )
                                .clicked()
                                {
                                    quick_share_screen = true;
                                }

                                if detected_target.is_some() {
                                    if centered_action_button(
                                        ui,
                                        Some(VectorIcon::Monitor),
                                        "Tela Inteira",
                                        scale_alpha(pal.bg_tertiary, anim),
                                        glass_rim,
                                        scale_alpha(pal.text_primary, anim),
                                        Vec2::new(108.0, 30.0),
                                        true,
                                    )
                                    .on_hover_text("Compartilhar o monitor inteiro em vez da janela")
                                    .clicked()
                                    {
                                        quick_share_screen = true;
                                    }
                                }

                                if state.screen_broadcast_active {
                                    if centered_action_button(
                                        ui,
                                        Some(VectorIcon::Stop),
                                        "Parar",
                                        scale_alpha(with_alpha(pal.danger, 48), anim),
                                        scale_alpha(pal.danger, anim),
                                        scale_alpha(pal.danger, anim),
                                        Vec2::new(78.0, 30.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        stop_screen = true;
                                    }
                                }
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if icon_button(
                                    ui,
                                    VectorIcon::Close,
                                    &format!(
                                        "Voltar ao jogo (ESC ou {})",
                                        state.overlay_hotkey.label()
                                    ),
                                    scale_alpha(pal.danger, anim),
                                    false,
                                    Vec2::new(28.0, 26.0),
                                )
                                .clicked()
                                {
                                    request_close = true;
                                }
                                ui.label(
                                    RichText::new(format!("ESC • {}", state.overlay_hotkey.label()))
                                        .size(10.5)
                                        .color(scale_alpha(pal.text_muted, anim)),
                                );
                            });
                        });
                    },
                );

                // 3. FLOATING BOTTOM CONTROL DOCK (slim floating pill near bottom edge)
                let bot_w = (screen_rect.width() - 48.0).clamp(660.0, 920.0);
                let bot_h = 40.0;
                let bot_rect = Rect::from_center_size(
                    egui::pos2(screen_rect.center().x, screen_rect.max.y - 44.0 + slide),
                    Vec2::new(bot_w, bot_h),
                );
                interactive_rects.push(bot_rect);

                painter.rect_filled(
                    bot_rect.expand(7.0),
                    CornerRadius::same(16),
                    Color32::from_rgba_unmultiplied(0, 0, 0, (anim * 52.0).round() as u8),
                );
                painter.rect(
                    bot_rect,
                    CornerRadius::same(12),
                    dock_bg,
                    Stroke::new(1.0, glass_rim),
                    egui::StrokeKind::Outside,
                );

                ui.allocate_new_ui(
                    egui::UiBuilder::new().max_rect(bot_rect.shrink2(Vec2::new(14.0, 6.0))),
                    |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                RichText::new("Atalho:")
                                    .size(11.0)
                                    .strong()
                                    .color(scale_alpha(pal.text_muted, anim)),
                            );
                            let rec_text = if state.recording_overlay_hotkey {
                                "Aperte tecla/combo...".to_string()
                            } else {
                                format!("Gravar ({})", state.overlay_hotkey.label())
                            };
                            if centered_action_button(
                                ui,
                                None,
                                &rec_text,
                                scale_alpha(
                                    if state.recording_overlay_hotkey {
                                        with_alpha(pal.accent_primary, 56)
                                    } else {
                                        with_alpha(pal.accent_secondary, 36)
                                    },
                                    anim,
                                ),
                                scale_alpha(
                                    if state.recording_overlay_hotkey {
                                        pal.accent_primary
                                    } else {
                                        pal.accent_secondary
                                    },
                                    anim,
                                ),
                                scale_alpha(
                                    if state.recording_overlay_hotkey {
                                        pal.accent_primary
                                    } else {
                                        pal.text_primary
                                    },
                                    anim,
                                ),
                                Vec2::new(152.0, 24.0),
                                true,
                            )
                            .on_hover_text("Clique e pressione qualquer tecla ou combinacao (ESC cancela)")
                            .clicked()
                            {
                                toggle_recording = true;
                            }
                            for hk in OverlayHotkey::ALL {
                                let sel = state.overlay_hotkey == hk && !state.recording_overlay_hotkey;
                                let hk_label = hk.label();
                                if centered_action_button(
                                    ui,
                                    None,
                                    &hk_label,
                                    scale_alpha(
                                        if sel {
                                            with_alpha(pal.accent_primary, 46)
                                        } else {
                                            pal.bg_tertiary
                                        },
                                        anim,
                                    ),
                                    scale_alpha(
                                        if sel {
                                            pal.accent_primary
                                        } else {
                                            pal.border_subtle
                                        },
                                        anim,
                                    ),
                                    scale_alpha(
                                        if sel {
                                            pal.accent_primary
                                        } else {
                                            pal.text_muted
                                        },
                                        anim,
                                    ),
                                    Vec2::new(98.0, 24.0),
                                    true,
                                )
                                .clicked()
                                {
                                    new_hotkey = Some(hk);
                                    stop_recording = true;
                                }
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let inc_discord = state.include_discord_audio;
                                if ui
                                    .checkbox(
                                        &mut state.include_discord_audio,
                                        RichText::new("Incluir audio do Discord")
                                            .size(11.0)
                                            .color(scale_alpha(
                                                if inc_discord {
                                                    pal.warning
                                                } else {
                                                    pal.text_muted
                                                },
                                                anim,
                                            )),
                                    )
                                    .changed()
                                {
                                    state.config.include_discord_audio =
                                        state.include_discord_audio;
                                    let _ = action_tx
                                        .send(UiAction::SaveConfig(state.config.clone()));
                                    let _ = action_tx.send(UiAction::SetAudioMode {
                                        mode: state.audio_mode,
                                        pids: state
                                            .selected_audio_pids
                                            .iter()
                                            .copied()
                                            .collect(),
                                        use_mic_input: state.use_mic_input,
                                        mic_device_name: state.selected_mic_name.clone(),
                                        include_discord_audio: state.include_discord_audio,
                                    });
                                }
                            });
                        });
                    },
                );

                // Subtle dismiss whisper under the bottom dock
                painter.text(
                    egui::pos2(screen_rect.center().x, screen_rect.max.y - 12.0),
                    egui::Align2::CENTER_CENTER,
                    format!(
                        "Clique no fundo desfocado ou aperte ESC / {} para voltar ao jogo",
                        state.overlay_hotkey.label()
                    ),
                    egui::FontId::proportional(10.5),
                    Color32::from_rgba_unmultiplied(200, 212, 232, (anim * 155.0).round() as u8),
                );

                // 4. OPEN CENTER STREAM STAGE (floating directly over the blurred darkened game — NO gray box!)
                let stage_rect = Rect::from_min_max(
                    egui::pos2(screen_rect.min.x + 36.0, top_rect.max.y + 22.0),
                    egui::pos2(screen_rect.max.x - 36.0, bot_rect.min.y - 22.0),
                );

                if !state.in_room {
                    let card_rect = Rect::from_center_size(
                        stage_rect.center() + Vec2::new(0.0, slide),
                        Vec2::new(460.0, 110.0),
                    );
                    interactive_rects.push(card_rect);
                    painter.rect_filled(
                        card_rect.expand(12.0),
                        CornerRadius::same(18),
                        Color32::from_rgba_unmultiplied(0, 0, 0, (anim * 64.0).round() as u8),
                    );
                    painter.rect(
                        card_rect,
                        CornerRadius::same(14),
                        dock_bg,
                        Stroke::new(1.0, glass_rim),
                        egui::StrokeKind::Outside,
                    );
                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(card_rect.shrink(16.0)), |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new(
                                    "Entre em uma sala no DisCrab V2 para ver e compartilhar telas no Overlay.",
                                )
                                .size(13.5)
                                .color(scale_alpha(pal.text_primary, anim)),
                            );
                        });
                    });
                } else if state.streams.is_empty() {
                    // Sleek compact floating Quick-Share card centered over the open blurred game
                    let card_h = if detected_target.is_some() { 196.0 } else { 154.0 };
                    let card_rect = Rect::from_center_size(
                        stage_rect.center() + Vec2::new(0.0, slide),
                        Vec2::new(460.0, card_h),
                    );
                    interactive_rects.push(card_rect);

                    painter.rect_filled(
                        card_rect.expand(16.0),
                        CornerRadius::same(20),
                        Color32::from_rgba_unmultiplied(0, 0, 0, (anim * 70.0).round() as u8),
                    );
                    painter.rect(
                        card_rect,
                        CornerRadius::same(14),
                        dock_bg,
                        Stroke::new(1.0, accent_rim),
                        egui::StrokeKind::Outside,
                    );

                    ui.allocate_new_ui(
                        egui::UiBuilder::new().max_rect(card_rect.shrink2(Vec2::new(24.0, 20.0))),
                        |ui| {
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new("Nenhuma tela sendo compartilhada ainda")
                                        .strong()
                                        .size(16.0)
                                        .color(scale_alpha(pal.text_primary, anim)),
                                );
                                ui.add_space(6.0);
                                if let Some(ref fg) = detected_target {
                                    ui.label(
                                        RichText::new(format!(
                                            "Janela ativa detectada: {} ({})",
                                            truncate_chars(&fg.title, 34),
                                            fg.process_name
                                        ))
                                        .size(11.5)
                                        .color(scale_alpha(pal.accent_primary, anim)),
                                    );
                                    ui.add_space(14.0);
                                    if centered_action_button(
                                        ui,
                                        Some(VectorIcon::Play),
                                        &format!(
                                            "Compartilhar '{}' (+ Audio)",
                                            truncate_chars(&fg.title, 26)
                                        ),
                                        scale_alpha(pal.accent_primary, anim),
                                        scale_alpha(pal.accent_primary, anim),
                                        scale_alpha(Color32::WHITE, anim),
                                        Vec2::new(360.0, 36.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        quick_share_window = Some(fg.clone());
                                    }
                                    ui.add_space(8.0);
                                } else {
                                    ui.label(
                                        RichText::new(
                                            "Compartilhe sua tela rapidamente sem sair do jogo.",
                                        )
                                        .size(12.0)
                                        .color(scale_alpha(pal.text_muted, anim)),
                                    );
                                    ui.add_space(14.0);
                                }

                                if centered_action_button(
                                    ui,
                                    Some(VectorIcon::Monitor),
                                    "Compartilhar Monitor Principal",
                                    scale_alpha(pal.bg_tertiary, anim),
                                    glass_rim,
                                    scale_alpha(pal.text_primary, anim),
                                    Vec2::new(250.0, 32.0),
                                    true,
                                )
                                .clicked()
                                {
                                    quick_share_screen = true;
                                }
                            });
                        },
                    );
                } else {
                    // Floating Centered GPU Video Cards directly over the blurred & darkened game!
                    let indices: Vec<usize> = if let Some(focused) = &state.focused_stream_id {
                        if let Some(i) =
                            state.streams.iter().position(|s| &s.stream_id == focused)
                        {
                            vec![i]
                        } else {
                            (0..state.streams.len()).collect()
                        }
                    } else {
                        (0..state.streams.len()).collect()
                    };

                    let count = indices.len();
                    let cols = if count <= 1 { 1 } else { 2 };
                    let rows = (count + cols - 1) / cols;
                    let spacing = 18.0;
                    let avail = stage_rect.size();

                    let (tile_w, tile_h) = if count == 1 {
                        let chrome_h = 62.0;
                        let max_h = (avail.y * 0.92).max(260.0);
                        let max_w = (avail.x * 0.86).clamp(480.0, 1180.0);
                        let w_from_h = (max_h - chrome_h) * (16.0 / 9.0);
                        let chosen_w = max_w.min(w_from_h).max(420.0);
                        let chosen_h = (chosen_w * (9.0 / 16.0) + chrome_h).min(max_h);
                        (chosen_w, chosen_h)
                    } else {
                        let max_grid_w = (avail.x * 0.94).min(1320.0);
                        let tw = ((max_grid_w - spacing * (cols as f32 - 1.0)) / cols as f32)
                            .max(280.0);
                        let max_h = ((avail.y - spacing * (rows as f32 - 1.0)) / rows as f32)
                            .max(200.0);
                        let ideal_h = tw * (9.0 / 16.0) + 62.0;
                        let chosen_h = max_h.min(ideal_h.max(220.0));
                        let chosen_w = tw.min(((chosen_h - 62.0) * (16.0 / 9.0)).max(280.0));
                        (chosen_w, chosen_h)
                    };

                    let total_w = tile_w * cols as f32 + spacing * (cols as f32 - 1.0);
                    let total_h = tile_h * rows as f32 + spacing * (rows as f32 - 1.0);
                    let origin_x = stage_rect.center().x - total_w * 0.5;
                    let origin_y = (stage_rect.center().y - total_h * 0.5 + slide)
                        .max(stage_rect.min.y);

                    for (pos, &idx) in indices.iter().enumerate() {
                        let col = pos % cols;
                        let row = pos / cols;
                        let tile_min = egui::pos2(
                            origin_x + col as f32 * (tile_w + spacing),
                            origin_y + row as f32 * (tile_h + spacing),
                        );
                        let tile_rect = Rect::from_min_size(tile_min, Vec2::new(tile_w, tile_h));
                        interactive_rects.push(tile_rect);

                        let is_focused = state.focused_stream_id.as_ref()
                            == Some(&state.streams[idx].stream_id);
                        let is_popped = state
                            .popout_streams
                            .contains(&state.streams[idx].stream_id);
                        let stream = &mut state.streams[idx];

                        // Ambient floating card shadow
                        painter.rect_filled(
                            tile_rect.expand(12.0),
                            CornerRadius::same(16),
                            Color32::from_rgba_unmultiplied(0, 0, 0, (anim * 76.0).round() as u8),
                        );
                        painter.rect(
                            tile_rect,
                            CornerRadius::same(12),
                            tile_bg,
                            Stroke::new(
                                1.2,
                                if stream.is_local {
                                    accent_rim
                                } else {
                                    glass_rim
                                },
                            ),
                            egui::StrokeKind::Outside,
                        );

                        ui.allocate_new_ui(
                            egui::UiBuilder::new().max_rect(tile_rect.shrink(8.0)),
                            |ui| {
                                ui.vertical(|ui| {
                                    // Compact non-overlapping floating card header
                                    let (h_rect, _) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 24.0),
                                        Sense::hover(),
                                    );
                                    let right_w = if stream.is_local { 126.0 } else { 62.0 };
                                    let left_r = Rect::from_min_max(
                                        h_rect.min,
                                        egui::pos2(
                                            (h_rect.max.x - right_w - 4.0)
                                                .max(h_rect.min.x + 50.0),
                                            h_rect.max.y,
                                        ),
                                    );
                                    let right_r = Rect::from_min_max(
                                        egui::pos2(left_r.max.x + 4.0, h_rect.min.y),
                                        h_rect.max,
                                    );

                                    ui.allocate_new_ui(
                                        egui::UiBuilder::new().max_rect(left_r),
                                        |ui| {
                                            ui.horizontal_centered(|ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!(
                                                            "{} • {}",
                                                            stream.descriptor.title,
                                                            stream.descriptor.owner_nickname
                                                        ))
                                                        .strong()
                                                        .size(11.5)
                                                        .color(scale_alpha(pal.text_primary, anim)),
                                                    )
                                                    .truncate(),
                                                );
                                            });
                                        },
                                    );

                                    ui.allocate_new_ui(
                                        egui::UiBuilder::new().max_rect(right_r),
                                        |ui| {
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.spacing_mut().item_spacing.x = 3.0;
                                                    if stream.is_local {
                                                        if centered_action_button(
                                                            ui,
                                                            Some(VectorIcon::Stop),
                                                            "Parar",
                                                            scale_alpha(
                                                                with_alpha(pal.danger, 44),
                                                                anim,
                                                            ),
                                                            scale_alpha(pal.danger, anim),
                                                            scale_alpha(pal.danger, anim),
                                                            Vec2::new(58.0, 22.0),
                                                            true,
                                                        )
                                                        .clicked()
                                                        {
                                                            match stream.descriptor.kind {
                                                                StreamSourceKind::Screen
                                                                | StreamSourceKind::Window => {
                                                                    stop_screen = true;
                                                                }
                                                                StreamSourceKind::Webcam
                                                                | StreamSourceKind::CaptureCard => {
                                                                    stop_camera_wid = Some(
                                                                        stream
                                                                            .descriptor
                                                                            .wire_stream_id,
                                                                    );
                                                                }
                                                            }
                                                        }
                                                    }
                                                    if icon_button(
                                                        ui,
                                                        VectorIcon::PopOut,
                                                        "Pop-Out separado",
                                                        scale_alpha(pal.accent_primary, anim),
                                                        is_popped,
                                                        Vec2::new(24.0, 22.0),
                                                    )
                                                    .clicked()
                                                    {
                                                        toggle_popout =
                                                            Some(stream.stream_id.clone());
                                                    }
                                                    if icon_button(
                                                        ui,
                                                        if is_focused {
                                                            VectorIcon::Grid
                                                        } else {
                                                            VectorIcon::Focus
                                                        },
                                                        if is_focused {
                                                            "Grade"
                                                        } else {
                                                            "Focar"
                                                        },
                                                        scale_alpha(pal.accent_primary, anim),
                                                        is_focused,
                                                        Vec2::new(24.0, 22.0),
                                                    )
                                                    .clicked()
                                                    {
                                                        toggle_focus =
                                                            Some(stream.stream_id.clone());
                                                    }
                                                },
                                            );
                                        },
                                    );

                                    ui.add_space(4.0);

                                    let v_h = (ui.available_height() - 26.0).max(100.0);
                                    let (v_rect, _) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), v_h),
                                        Sense::hover(),
                                    );
                                    ui.painter().rect_filled(
                                        v_rect,
                                        CornerRadius::same(7),
                                        Color32::from_rgba_unmultiplied(
                                            0,
                                            0,
                                            0,
                                            (anim * 255.0).round() as u8,
                                        ),
                                    );

                                    if anim > 0.25 {
                                        let drawn = paint_gpu_video_rect(
                                            ui,
                                            v_rect,
                                            registry,
                                            &stream.stream_id,
                                            format!("overlay::{}", stream.stream_id),
                                            stream.color,
                                            stream.view.mirrored,
                                            stream.view.paused,
                                        );
                                        if !drawn {
                                            ui.painter().text(
                                                v_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                "Aguardando video...",
                                                egui::FontId::proportional(12.0),
                                                scale_alpha(pal.text_muted, anim),
                                            );
                                        }
                                    }

                                    let bars = if stream.is_local {
                                        registry.get_local_audio_bars()
                                    } else {
                                        registry.get_stream_spectrum(&stream.stream_id)
                                    };
                                    let pill = Rect::from_min_size(
                                        egui::pos2(v_rect.left() + 6.0, v_rect.bottom() - 22.0),
                                        Vec2::new(64.0, 16.0),
                                    );
                                    ui.painter().rect_filled(
                                        pill,
                                        CornerRadius::same(4),
                                        Color32::from_rgba_unmultiplied(
                                            10,
                                            10,
                                            14,
                                            (anim * 180.0).round() as u8,
                                        ),
                                    );
                                    paint_audio_visualizer(
                                        ui.painter(),
                                        pill.shrink(2.0),
                                        &bars,
                                        scale_alpha(pal.accent_primary, anim),
                                        scale_alpha(pal.accent_secondary, anim),
                                    );

                                    ui.add_space(4.0);

                                    ui.horizontal(|ui| {
                                        if !stream.is_local {
                                            if icon_button(
                                                ui,
                                                if stream.view.muted {
                                                    VectorIcon::VolumeMuted
                                                } else {
                                                    VectorIcon::VolumeOn
                                                },
                                                if stream.view.muted {
                                                    "Ativar som"
                                                } else {
                                                    "Mutar"
                                                },
                                                scale_alpha(
                                                    if stream.view.muted {
                                                        pal.danger
                                                    } else {
                                                        pal.text_primary
                                                    },
                                                    anim,
                                                ),
                                                stream.view.muted,
                                                Vec2::new(24.0, 20.0),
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
                                                    egui::Slider::new(
                                                        &mut stream.view.volume,
                                                        0.0..=2.0,
                                                    )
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
                                        } else {
                                            ui.label(
                                                RichText::new(format!(
                                                    "Sua transmissao • {}p{}",
                                                    stream.descriptor.height, stream.descriptor.fps
                                                ))
                                                .size(10.5)
                                                .color(scale_alpha(pal.text_muted, anim)),
                                            );
                                        }
                                    });
                                });
                            },
                        );
                    }
                }

                // 5. Click anywhere on the open darkened blurred backdrop outside HUD bars/cards to fade out
                let clicked_empty_backdrop = vp_ctx.input(|i| {
                    if i.pointer.primary_clicked() {
                        i.pointer
                            .interact_pos()
                            .map(|pos| !interactive_rects.iter().any(|r| r.contains(pos)))
                            .unwrap_or(false)
                    } else {
                        false
                    }
                });
                if clicked_empty_backdrop {
                    request_close = true;
                }
            });

        if is_animating || !state.streams.is_empty() {
            vp_ctx.request_repaint_after(Duration::from_millis(16));
        }
    });

    // Apply overlay actions outside viewport closure
    if let Some(fg) = quick_share_window {
        state.selected_window_hwnd = Some(fg.hwnd);
        state.selected_window_pid = Some(fg.pid);
        state.selected_audio_pids.clear();
        state.selected_audio_pids.insert(fg.pid);
        state.audio_mode = AudioSourceMode::SelectedWindow;
        state.use_mic_input = false;
        state.screen_broadcast_active = true;
        let _ = action_tx.send(UiAction::StartScreenBroadcast {
            monitor_index: None,
            window_hwnd: Some(fg.hwnd),
            window_pid: Some(fg.pid),
            window_title: fg.title.clone(),
            resolution: state.selected_resolution,
            fps: state.selected_fps,
            capture_cursor: state.capture_cursor,
            include_discord_audio: state.include_discord_audio,
        });
        state.flash(format!("Transmitindo janela '{}' (+ audio)!", fg.title));
    }

    if quick_share_screen {
        state.selected_window_hwnd = None;
        state.selected_window_pid = None;
        state.screen_broadcast_active = true;
        let _ = action_tx.send(UiAction::StartScreenBroadcast {
            monitor_index: Some(state.selected_monitor_index),
            window_hwnd: None,
            window_pid: None,
            window_title: "Tela Principal".into(),
            resolution: state.selected_resolution,
            fps: state.selected_fps,
            capture_cursor: state.capture_cursor,
            include_discord_audio: state.include_discord_audio,
        });
    }

    if stop_screen {
        state.screen_broadcast_active = false;
        let _ = action_tx.send(UiAction::StopScreenBroadcast);
    }

    if let Some(wid) = stop_camera_wid {
        state.active_camera_streams.retain(|_, v| *v != wid);
        let _ = action_tx.send(UiAction::StopCameraBroadcast {
            wire_stream_id: wid,
        });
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

    if stop_recording {
        state.recording_overlay_hotkey = false;
    } else if toggle_recording {
        state.recording_overlay_hotkey = !state.recording_overlay_hotkey;
    }

    if let Some(hk) = new_hotkey {
        state.overlay_hotkey = hk;
        state.config.overlay_hotkey = hk;
        let _ = action_tx.send(UiAction::SetOverlayHotkey(hk));
        let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
        state.flash(format!("Atalho do Overlay alterado para {}", hk.label()));
    }

    if request_close && !state.overlay_closing {
        state.recording_overlay_hotkey = false;
        state.overlay_closing = true;
        state.overlay_anim_last_tick = Instant::now();
    }

    if is_animating {
        ctx.request_repaint_after(Duration::from_millis(16));
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}
