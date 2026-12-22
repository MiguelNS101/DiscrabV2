//! DisCrab V2 `eframe` + `egui` + `wgpu` graphical frontend crate.

pub mod gpu_video;
pub mod icons;
pub mod state;
pub mod theme;
pub mod views;

use crate::gpu_video::{install_video_renderer, GpuVideoRegistry};
use crate::icons::load_brand_logo_texture;
use crate::state::{ease_out_cubic, DisCrabUiState, UiAction, UiEvent};
use crate::theme::{apply_theme, with_alpha};
use crate::views::lobby::{render_lobby, try_paste_invite_from_clipboard};
use crate::views::modals::{
    render_peer_health_modal, render_popout_viewports, render_presence_toasts, render_theme_modal,
    render_updater_modal,
};
use crate::views::overlay::render_overlay_viewport;
use crate::views::titlebar::render_titlebar;
use crate::views::workspace::{render_fullscreen_stream_view, render_workspace};
use crossbeam_channel::{Receiver, Sender};
use discrab_core::config::UserConfig;
use discrab_core::theme::ThemeConfig;
use egui::{CornerRadius, Frame, Margin, Vec2, ViewportCommand};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

pub const LOBBY_WINDOW_SIZE: [f32; 2] = [440.0, 620.0];
pub const WORKSPACE_WINDOW_SIZE: [f32; 2] = [1260.0, 780.0];

/// Root `eframe::App` driving DisCrab V2's native GPU UI.
pub struct DisCrabApp {
    state: DisCrabUiState,
    registry: Arc<GpuVideoRegistry>,
    action_tx: Sender<UiAction>,
    event_rx: Receiver<UiEvent>,
    brand_logo: Option<egui::TextureHandle>,
    was_in_room: bool,
    last_theme: ThemeConfig,
    cached_palette: theme::ResolvedPalette,
    last_local_preview_suppressed: bool,
    was_overlay_open: bool,
    last_window_fullscreen: bool,
    overlay_backdrop_tex: Option<egui::TextureHandle>,
}

impl DisCrabApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_config: UserConfig,
        registry: Arc<GpuVideoRegistry>,
        action_tx: Sender<UiAction>,
        event_rx: Receiver<UiEvent>,
        egui_ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    ) -> Self {
        *egui_ctx_slot.lock() = Some(cc.egui_ctx.clone());
        install_video_renderer(cc, registry.clone());
        let cached_palette = apply_theme(&cc.egui_ctx, &initial_config.theme);
        let last_theme = initial_config.theme.clone();
        let brand_logo = load_brand_logo_texture(&cc.egui_ctx);

        // Trigger initial device scan & silent update check in background
        let _ = action_tx.send(UiAction::RefreshDevices);
        let _ = action_tx.send(UiAction::CheckForUpdates);

        Self {
            state: DisCrabUiState::new(initial_config),
            registry,
            action_tx,
            event_rx,
            brand_logo,
            was_in_room: false,
            last_theme,
            cached_palette,
            last_local_preview_suppressed: false,
            was_overlay_open: false,
            last_window_fullscreen: false,
            overlay_backdrop_tex: None,
        }
    }

    fn sync_window_layout(&mut self, ctx: &egui::Context) {
        if self.state.in_room != self.was_in_room {
            self.was_in_room = self.state.in_room;
            let (outer_rect, monitor_size) = ctx.input(|i| {
                let vp = i.viewport();
                (vp.outer_rect, vp.monitor_size)
            });
            let target_size = if self.state.in_room {
                if let Some(mon) = monitor_size {
                    if mon.y > mon.x * 1.05 {
                        // Vertical/portrait monitor: open directly in a comfortable portrait layout
                        Vec2::new(
                            (mon.x * 0.88).clamp(520.0, 920.0),
                            (mon.y * 0.86).clamp(840.0, 1480.0),
                        )
                    } else {
                        Vec2::from(WORKSPACE_WINDOW_SIZE)
                    }
                } else {
                    Vec2::from(WORKSPACE_WINDOW_SIZE)
                }
            } else {
                Vec2::from(LOBBY_WINDOW_SIZE)
            };

            if self.state.in_room {
                ctx.send_viewport_cmd(ViewportCommand::Resizable(true));
                ctx.send_viewport_cmd(ViewportCommand::EnableButtons {
                    close: true,
                    minimized: true,
                    maximize: true,
                });
                ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::new(440.0, 560.0)));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(target_size));
            } else {
                self.state.exit_fullscreen();
                self.last_window_fullscreen = false;
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
                ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
                ctx.send_viewport_cmd(ViewportCommand::EnableButtons {
                    close: true,
                    minimized: true,
                    maximize: false,
                });
                ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(target_size));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(target_size));
                ctx.send_viewport_cmd(ViewportCommand::Resizable(false));
            }

            // Re-center smoothly around the previous window center so Lobby <-> Workspace expands symmetrically
            if let Some(prev) = outer_rect {
                let center = prev.center();
                let mut next_x = center.x - target_size.x * 0.5;
                let mut next_y = center.y - target_size.y * 0.5;
                if let Some(mon) = monitor_size {
                    let on_primary = center.x >= 0.0
                        && center.x <= mon.x
                        && center.y >= 0.0
                        && center.y <= mon.y;
                    if on_primary {
                        let max_x = (mon.x - target_size.x).max(0.0);
                        let max_y = (mon.y - target_size.y).max(0.0);
                        next_x = next_x.clamp(0.0, max_x);
                        next_y = next_y.clamp(0.0, max_y);
                    } else {
                        next_y = next_y.max(0.0);
                    }
                }
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(next_x, next_y)));
            }
        }
    }

    fn sync_fullscreen_viewport(&mut self, ctx: &egui::Context) {
        let want_fs = self.state.in_room && self.state.is_any_main_fullscreen();
        if want_fs != self.last_window_fullscreen {
            self.last_window_fullscreen = want_fs;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(want_fs));
        }
    }

    fn handle_global_shortcuts_and_drops(&mut self, ctx: &egui::Context) {
        let any_text_focused = ctx.memory(|m| m.focused().is_some());

        // Global F11 / Esc fullscreen controls in workspace mode
        if self.state.in_room && !self.state.recording_overlay_hotkey {
            let (f11_pressed, esc_pressed) = ctx.input(|i| {
                (
                    i.key_pressed(egui::Key::F11),
                    i.key_pressed(egui::Key::Escape),
                )
            });

            if f11_pressed {
                if self.state.is_any_main_fullscreen() {
                    self.state.exit_fullscreen();
                } else if let Some(target_id) = self
                    .state
                    .focused_stream_id
                    .clone()
                    .or_else(|| {
                        (self.state.streams.len() == 1)
                            .then(|| self.state.streams[0].stream_id.clone())
                    })
                {
                    self.state.enter_stream_fullscreen(target_id);
                } else {
                    self.state.window_fullscreen = true;
                }
            } else if esc_pressed && self.state.is_any_main_fullscreen() && !any_text_focused {
                self.state.exit_fullscreen();
            }
        }

        // Global Ctrl+V handling: in Lobby paste invite; in Workspace paste clipboard image into chat
        let paste_pressed = ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Paste(_)))
        });

        if paste_pressed && !self.state.in_room && !any_text_focused {
            try_paste_invite_from_clipboard(&mut self.state, &self.action_tx);
        } else if paste_pressed && self.state.in_room {
            // Check if clipboard holds an image screenshot
            if let Ok(mut cb) = arboard::Clipboard::new() {
                if let Ok(img) = cb.get_image() {
                    if let Some(rgba_img) = image::RgbaImage::from_raw(
                        img.width as u32,
                        img.height as u32,
                        img.bytes.into_owned(),
                    ) {
                        let mut png_bytes = Vec::new();
                        let mut cursor = std::io::Cursor::new(&mut png_bytes);
                        if image::DynamicImage::ImageRgba8(rgba_img)
                            .write_to(&mut cursor, image::ImageFormat::Png)
                            .is_ok()
                        {
                            let _ = self.action_tx.send(UiAction::SendChatClipboardImage {
                                file_name: "print_clipboard.png".into(),
                                mime_type: "image/png".into(),
                                bytes: png_bytes,
                            });
                            self.state.flash("Print colado e enviado no chat!");
                        }
                    }
                }
            }
        }

        // Native OS drag-and-drop file transfer directly onto the workspace window
        if self.state.in_room {
            let dropped: Vec<std::path::PathBuf> = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect()
            });
            for path in dropped {
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "arquivo.bin".into());
                let _ = self.action_tx.send(UiAction::SendChatFile {
                    path,
                    file_name,
                    mime_type: "application/octet-stream".into(),
                });
            }
        }
    }
}

impl eframe::App for DisCrabApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.state.overlay_open || self.state.overlay_closing {
            // Transparent clear allows Windows DWM Acrylic / backdrop blur to shine through the Overlay viewport.
            egui::Rgba::TRANSPARENT.to_array()
        } else {
            // Solid opaque clear when Overlay is closed avoids unnecessary alpha compositing on the main window.
            egui::Rgba::from(self.cached_palette.bg_primary).to_array()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // 1. Drain all background events from networking/media/platform
        while let Ok(evt) = self.event_rx.try_recv() {
            self.state.apply_event(evt);
        }
        self.state.prune_expired();
        let _ = self.state.anim.tick(self.state.active_drawer);

        // 1.5 Track OS focus/minimize so we pause local self-preview GPU uploads on Alt+Tab into games
        let (focused, minimized) = ctx.input(|i| {
            let vp = i.viewport();
            (vp.focused.unwrap_or(true), vp.minimized.unwrap_or(false))
        });
        self.state.main_window_focused = focused;
        self.state.main_window_minimized = minimized;

        let local_suppressed = self.state.is_local_preview_suppressed();
        if local_suppressed != self.last_local_preview_suppressed {
            self.last_local_preview_suppressed = local_suppressed;
            let _ = self
                .action_tx
                .send(UiAction::SetLocalPreviewPaused(local_suppressed));
        }

        // 2. Re-apply egui visuals only when theme actually changed (zero per-frame heap allocation)
        if self.state.config.theme != self.last_theme {
            self.last_theme = self.state.config.theme.clone();
            self.cached_palette = apply_theme(ctx, &self.state.config.theme);
        }

        // 3. Adapt window size & fullscreen shortcuts
        self.sync_window_layout(ctx);
        self.handle_global_shortcuts_and_drops(ctx);
        self.sync_fullscreen_viewport(ctx);

        let pal = self.cached_palette;
        let in_video_fullscreen = self.state.in_room && self.state.fullscreen_stream_id.is_some();

        // 4. Custom Frameless Window Titlebar (hidden during immersive video fullscreen)
        if !in_video_fullscreen {
            egui::TopBottomPanel::top("discrab_titlebar")
                .frame(Frame::new().inner_margin(Margin::ZERO))
                .show(ctx, |ui| {
                    render_titlebar(
                        ctx,
                        ui,
                        &mut self.state,
                        &pal,
                        &self.action_tx,
                        self.brand_logo.as_ref(),
                    );
                });
        }

        // 5. Lobby, Full Workspace, or Immersive Video Fullscreen
        if in_video_fullscreen {
            render_fullscreen_stream_view(
                ctx,
                &mut self.state,
                &self.registry,
                &pal,
                &self.action_tx,
            );
            render_popout_viewports(ctx, &mut self.state, &self.registry, &pal, &self.action_tx);
        } else if self.state.in_room {
            render_workspace(
                ctx,
                &mut self.state,
                &self.registry,
                &pal,
                &self.action_tx,
                self.brand_logo.as_ref(),
            );
            render_popout_viewports(ctx, &mut self.state, &self.registry, &pal, &self.action_tx);
        } else {
            egui::CentralPanel::default()
                .frame(
                    Frame::new()
                        .fill(pal.bg_primary)
                        .corner_radius(CornerRadius::ZERO)
                        .inner_margin(Margin::symmetric(16, 10)),
                )
                .show(ctx, |ui| {
                    render_lobby(
                        ui,
                        &mut self.state,
                        &pal,
                        &self.action_tx,
                        self.brand_logo.as_ref(),
                    );
                });
        }

        // Apply any fullscreen toggle triggered by buttons/double-click during this frame immediately
        self.sync_fullscreen_viewport(ctx);

        // 5.5 Native Always-On-Top Gaming Overlay HUD (toggled via global hotkey or button)
        if let Some(snap) = self.state.overlay_backdrop_pending.take() {
            let color_img = egui::ColorImage::from_rgba_unmultiplied(
                [snap.width as usize, snap.height as usize],
                &snap.rgba,
            );
            self.overlay_backdrop_tex = Some(ctx.load_texture(
                "discrab_overlay_backdrop",
                color_img,
                egui::TextureOptions::LINEAR,
            ));
        }

        if self.state.overlay_open && !self.was_overlay_open {
            let ref_hwnd = self
                .state
                .overlay_foreground_window
                .as_ref()
                .map(|w| w.hwnd);
            let _ = self.action_tx.send(UiAction::StyleOverlayWindow {
                reference_hwnd: ref_hwnd,
                monitor_rect: self.state.overlay_monitor_rect,
            });
        } else if !self.state.overlay_open && self.was_overlay_open {
            // Release VRAM immediately when overlay closes
            self.overlay_backdrop_tex = None;
        }
        self.was_overlay_open = self.state.overlay_open;

        render_overlay_viewport(
            ctx,
            &mut self.state,
            &self.registry,
            &pal,
            &self.action_tx,
            self.brand_logo.as_ref(),
            self.overlay_backdrop_tex.as_ref(),
        );

        // 6. Floating Modals & Presence Toasts
        render_theme_modal(ctx, &mut self.state, &pal, &self.action_tx);
        render_peer_health_modal(ctx, &mut self.state, &pal);
        render_updater_modal(
            ctx,
            &mut self.state,
            &pal,
            &self.action_tx,
            self.brand_logo.as_ref(),
        );
        render_presence_toasts(ctx, &self.state, &pal);

        // 6.5 Subtle View-Transition Crossfade Veil & Accent Sweep (masks OS resize cleanly)
        if self.state.anim.view_t < 0.72 {
            let progress = (self.state.anim.view_t / 0.72).clamp(0.0, 1.0);
            let ease = ease_out_cubic(progress);
            let screen = ctx.screen_rect();
            let below_titlebar = egui::Rect::from_min_max(
                egui::pos2(screen.left(), (screen.top() + 34.0).min(screen.bottom())),
                screen.max,
            );
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("discrab_view_transition_veil"),
            ));

            // Soft dissolving background veil (stronger on first frames, smoothly dissolves to 0)
            let veil_alpha = ((1.0 - ease) * if self.state.anim.view_entering_room { 140.0 } else { 95.0 })
                .round()
                .clamp(0.0, 255.0) as u8;
            if veil_alpha > 0 {
                painter.rect_filled(
                    below_titlebar,
                    CornerRadius::ZERO,
                    with_alpha(pal.bg_primary, veil_alpha),
                );
            }

            // Crisp expanding accent sweep hairline right below the titlebar
            let line_alpha = ((1.0 - ease) * 210.0).round().clamp(0.0, 255.0) as u8;
            if line_alpha > 0 {
                let half_w = below_titlebar.width() * 0.5 * (0.18 + 0.82 * ease);
                let cx = below_titlebar.center().x;
                let line_rect = egui::Rect::from_min_max(
                    egui::pos2(cx - half_w, below_titlebar.top()),
                    egui::pos2(cx + half_w, below_titlebar.top() + 2.0),
                );
                painter.rect_filled(
                    line_rect,
                    CornerRadius::same(1),
                    with_alpha(pal.accent_primary, line_alpha),
                );
            }
        }

        // 7. Smart adaptive repaint cadence — 120 Hz during UI transitions, zero wasted GPU when idle
        let ui_animating = self.state.anim.is_animating(self.state.active_drawer);
        let has_popouts = !self.state.popout_streams.is_empty() || self.state.overlay_open;
        let has_remote_streams = self.state.streams.iter().any(|s| !s.is_local);
        let has_active_local_preview =
            !local_suppressed && self.state.streams.iter().any(|s| s.is_local && !s.view.paused);

        let repaint_ms = if ui_animating {
            // Smooth 120 FPS only while Login <-> Workspace or Drawer/Tab animation is in motion
            8
        } else if !self.state.in_room {
            // Lobby idle: 2 Hz background poll (instant wakeup on mouse/keyboard)
            500
        } else if self.state.streams.is_empty() {
            // In room with no active streams
            350
        } else if minimized && !has_popouts {
            // Minimized behind a fullscreen game with no pop-outs: near 0% GPU
            500
        } else if !focused && !has_remote_streams && !has_popouts {
            // Unfocused (Alt+Tab into game) broadcasting only own screen: self-preview paused
            250
        } else if has_remote_streams || has_active_local_preview || has_popouts {
            // Active video playback visible on screen or in a pop-out window
            16
        } else {
            250
        };
        ctx.request_repaint_after(Duration::from_millis(repaint_ms));
    }
}
