//! DisCrab V2 — 100% Pure Rust P2P Gaming & Desktop Streamer
//!
//! Zero Tauri, zero Node.js, zero WebView2, zero external `cloudflared.exe`.
//! Single native desktop executable powered by `eframe` + `wgpu` + `iroh` + WASAPI + Media Foundation.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod controller;

use crossbeam_channel::unbounded;
use discrab_core::config::UserConfig;
use discrab_platform::single_instance::{
    spawn_single_instance_listener, try_forward_to_running_instance, SingleInstanceEvent,
};
use discrab_platform::updater::{
    cleanup_old_executable_with_extra, extract_cleanup_files_from_args,
    run_native_apply_update_if_requested,
};
use discrab_platform::{create_platform_services, PlatformServices};
use discrab_ui::gpu_video::GpuVideoRegistry;
use discrab_ui::{DisCrabApp, LOBBY_WINDOW_SIZE};
use egui::ViewportBuilder;
use tokio::sync::mpsc;
use tracing::info;

fn main() -> eframe::Result<()> {
    // 0. Native self-updater helper mode (`--apply-update` / `--apply-update-elevated`)
    //    Must execute BEFORE single-instance, cleanup, or eframe window initialization.
    if run_native_apply_update_if_requested() {
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,iroh=warn,wgpu=warn")),
        )
        .init();

    // 1. Parse CLI args & clean up `.old.exe` / `.update.exe` left behind after a self-update
    let args: Vec<String> = std::env::args().skip(1).collect();
    let relaunched_after_update = args.iter().any(|arg| arg == "--updated");
    let cleanup_files = extract_cleanup_files_from_args(&args);
    cleanup_old_executable_with_extra(cleanup_files);

    // 2. Single-instance forwarding & `discrab://` deep-link capture
    let initial_invite = args
        .iter()
        .find(|arg| arg.contains("discrab://") || arg.contains("DC2_"))
        .cloned();

    if !relaunched_after_update && try_forward_to_running_instance(initial_invite.as_deref()) {
        // Another DisCrab V2 instance is already running and received our wake/invite
        return Ok(());
    }

    let (ext_invite_tx, ext_invite_rx) = unbounded::<String>();
    if let Some(inv) = initial_invite {
        let _ = ext_invite_tx.send(inv);
    }

    let (si_tx, mut si_rx) = mpsc::unbounded_channel::<SingleInstanceEvent>();
    spawn_single_instance_listener(si_tx);
    {
        let fwd = ext_invite_tx.clone();
        std::thread::Builder::new()
            .name("discrab-si-bridge".into())
            .spawn(move || {
                while let Some(evt) = si_rx.blocking_recv() {
                    if let SingleInstanceEvent::Invite(inv) = evt {
                        let _ = fwd.send(inv);
                    }
                }
            })
            .ok();
    }

    // 3. Platform boot optimizations (Windows Job Object, `discrab://` protocol, fullscreen EcoQoS)
    let platform = create_platform_services();
    platform.setup_job_object();
    platform.register_url_protocol();
    platform.optimize_for_fullscreen_streaming();

    // 4. Load persisted user config (nickname, theme preset, saved favorite rooms, Anti-Ping profile)
    let config = UserConfig::load();

    // 5. Create shared GPU video frame registry, egui wakeup context slot & UI<->Runtime channels
    let registry = GpuVideoRegistry::new();
    let (action_tx, action_rx) = unbounded();
    let (event_tx, event_rx) = unbounded();
    let egui_ctx_slot = std::sync::Arc::new(parking_lot::Mutex::new(None));

    controller::spawn_app_controller(
        config.clone(),
        registry.clone(),
        action_rx,
        event_tx,
        ext_invite_rx,
        egui_ctx_slot.clone(),
    );

    info!("Launching DisCrab V2 native eframe/wgpu window");

    let mut viewport = ViewportBuilder::default()
        .with_title("DisCrab V2")
        .with_inner_size(LOBBY_WINDOW_SIZE)
        .with_min_inner_size(LOBBY_WINDOW_SIZE)
        .with_decorations(false)
        .with_resizable(false)
        .with_maximize_button(true)
        .with_transparent(false);

    if let Some(icon) = load_embedded_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Wgpu,
        vsync: false,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            present_mode: eframe::wgpu::PresentMode::AutoNoVsync,
            desired_maximum_frame_latency: Some(1),
            ..Default::default()
        },
        centered: true,
        ..Default::default()
    };

    eframe::run_native(
        "DisCrab V2",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(DisCrabApp::new(
                cc,
                config,
                registry,
                action_tx,
                event_rx,
                egui_ctx_slot,
            )))
        }),
    )
}

fn load_embedded_icon() -> Option<egui::IconData> {
    let png_bytes = include_bytes!("../../../public/app-icon.png");
    let img = image::load_from_memory(png_bytes).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}
