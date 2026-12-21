//! Central asynchronous runtime controller bridging `discrab-ui`, `discrab-net` (`iroh`),
//! `discrab-media` (WGC, nokhwa, H.264, cpal), and `discrab-platform` (WASAPI, DWM, Updater).

use crossbeam_channel::{Receiver, Sender};
use discrab_core::config::UserConfig;
use discrab_core::types::{
    AudioSourceMode, StreamDescriptor, StreamId, StreamSourceKind,
};
use discrab_media::audio_engine::{
    create_default_audio_codec, AudioEngine, PresenceSoundKind, AUDIO_FRAME_INTERLEAVED,
    AUDIO_SAMPLE_RATE,
};
use discrab_media::codec::{create_best_decoder, create_best_encoder, VideoEncoderConfig};
use discrab_media::screen_capture::{
    create_screen_capture_backend, CaptureTarget, ScreenCaptureBackend, ScreenCaptureConfig,
    ScreenCaptureSession,
};
use discrab_media::{CameraCaptureManager, RawVideoFrame};
use discrab_net::{IrohRoomEngine, MediaKind, NetCommand, NetEvent};
use discrab_platform::updater::{check_github_release, download_and_apply_update};
use discrab_platform::{
    create_platform_services, AntiBlackScreenBackend, NativeAntiBlackScreen,
    NativeOverlayHotkeyListener, NativeProcessAudio, OverlayHotkeyBackend, OverlayHotkeyTrigger,
    PlatformServices, ProcessAudioBackend, SYSTEM_AUDIO_EXCLUDE_DISCORD_PID,
    SYSTEM_AUDIO_INCLUDE_ALL_PID,
};
use discrab_ui::gpu_video::GpuVideoRegistry;
use discrab_ui::state::{AudioInputOption, CameraOption, DisplayOption, UiAction, UiEvent};
use parking_lot::{Condvar, Mutex};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tracing::{info, warn};

const SCREEN_WIRE_STREAM_ID: u16 = 1;

fn local_stream_key(wire_id: u16) -> StreamId {
    format!("local:{wire_id}")
}

fn remote_stream_key(peer_id: &str, wire_id: u16) -> StreamId {
    format!("{peer_id}:{wire_id}")
}

struct ActiveEncoderHandle {
    stop_flag: Arc<AtomicBool>,
    force_keyframe: Arc<AtomicBool>,
    target_bitrate_bps: Arc<AtomicU32>,
    _capture_session: Option<ScreenCaptureSession>,
}

/// Dedicated OS worker thread handle for decoding a single remote H.264 video stream.
/// Dropping this handle closes `tx` and terminates the worker thread cleanly.
struct RemoteDecoderWorker {
    tx: Sender<(Vec<u8>, u64)>,
}

fn spawn_remote_decoder_worker(
    sid: StreamId,
    registry: Arc<GpuVideoRegistry>,
    ctx_slot: Arc<Mutex<Option<egui::Context>>>,
) -> RemoteDecoderWorker {
    let (tx, rx) = crossbeam_channel::bounded::<(Vec<u8>, u64)>(12);
    let short_tag: String = sid.chars().take(12).collect();
    std::thread::Builder::new()
        .name(format!("discrab-dec-{short_tag}"))
        .spawn(move || {
            let mut decoder = match create_best_decoder() {
                Ok(d) => d,
                Err(err) => {
                    warn!("Failed to initialize H.264 decoder for {sid}: {err:#}");
                    return;
                }
            };
            while let Ok((payload, ts)) = rx.recv() {
                if let Ok(Some(frame)) = decoder.decode(&payload, ts) {
                    registry.push_frame(sid.clone(), frame.width, frame.height, frame.rgba);
                    if let Some(ctx) = ctx_slot.lock().as_ref() {
                        ctx.request_repaint();
                    }
                }
            }
        })
        .ok();
    RemoteDecoderWorker { tx }
}

pub fn spawn_app_controller(
    initial_config: UserConfig,
    registry: Arc<GpuVideoRegistry>,
    action_rx: Receiver<UiAction>,
    event_tx: Sender<UiEvent>,
    external_invite_rx: Receiver<String>,
    egui_ctx_slot: Arc<Mutex<Option<egui::Context>>>,
) {
    std::thread::Builder::new()
        .name("discrab-runtime".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("Failed to create DisCrab V2 Tokio runtime");

            rt.block_on(async move {
                run_controller(
                    initial_config,
                    registry,
                    action_rx,
                    event_tx,
                    external_invite_rx,
                    egui_ctx_slot,
                )
                .await;
            });
        })
        .expect("Failed to spawn DisCrab runtime thread");
}

async fn run_controller(
    initial_config: UserConfig,
    registry: Arc<GpuVideoRegistry>,
    action_rx: Receiver<UiAction>,
    event_tx: Sender<UiEvent>,
    external_invite_rx: Receiver<String>,
    egui_ctx_slot: Arc<Mutex<Option<egui::Context>>>,
) {
    let platform = Arc::new(create_platform_services());
    let process_audio = Arc::new(NativeProcessAudio::new());
    let anti_black_screen = Arc::new(NativeAntiBlackScreen::new());
    let screen_backend: Arc<dyn ScreenCaptureBackend> =
        Arc::from(create_screen_capture_backend());
    let camera_manager = Arc::new(CameraCaptureManager::new());
    let audio_engine = Arc::new(AudioEngine::new());
    let (overlay_hk_tx, mut overlay_hk_rx) = mpsc::unbounded_channel::<OverlayHotkeyTrigger>();
    let overlay_hotkey_listener = Arc::new(NativeOverlayHotkeyListener::spawn(
        initial_config.overlay_hotkey,
        overlay_hk_tx,
    ));

    let downloads_dir = resolve_downloads_dir();
    let (net_event_tx, mut net_event_rx) = mpsc::unbounded_channel::<NetEvent>();
    let net_engine = Arc::new(IrohRoomEngine::spawn(net_event_tx, downloads_dir));
    net_engine.send(NetCommand::SetBandwidthProfile {
        profile: initial_config.network_profile,
        resolution: initial_config.resolution,
        fps: initial_config.fps,
    });

    let encoders: Arc<Mutex<HashMap<u16, ActiveEncoderHandle>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let decoders: Arc<Mutex<HashMap<StreamId, RemoteDecoderWorker>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let current_bitrate_bps = Arc::new(AtomicU32::new(6_000_000));
    let local_nickname = Arc::new(Mutex::new(initial_config.nickname.clone()));
    let next_camera_stream_id = Arc::new(AtomicU32::new(10));
    let local_preview_paused = Arc::new(AtomicBool::new(false));
    let mut active_cameras: HashMap<u32, u16> = HashMap::new();
    let mut using_mic_input = false;

    // Task 1: Forward single-instance external `discrab://` invites into UI
    {
        let ui_tx = event_tx.clone();
        let ctx_slot = egui_ctx_slot.clone();
        tokio::task::spawn_blocking(move || {
            while let Ok(invite) = external_invite_rx.recv() {
                let _ = ui_tx.send(UiEvent::ExternalInviteReceived(invite));
                if let Some(ctx) = ctx_slot.lock().as_ref() {
                    ctx.request_repaint();
                }
            }
        });
    }

    // Task 1.5: Forward global Overlay Hotkey triggers with instant UI wakeup (0ms lag behind games)
    {
        let ui_tx = event_tx.clone();
        let ctx_slot = egui_ctx_slot.clone();
        tokio::spawn(async move {
            while let Some(trigger) = overlay_hk_rx.recv().await {
                let _ = ui_tx.send(UiEvent::OverlayHotkeyPressed {
                    foreground_window: trigger.foreground_window,
                    backdrop: trigger.backdrop,
                });
                if let Some(ctx) = ctx_slot.lock().as_ref() {
                    ctx.request_repaint();
                }
            }
        });
    }

    // Task 2: Pump WASAPI Process Loopback PCM bytes -> 48kHz i16 stereo -> AudioCodec -> iroh QUIC datagrams
    {
        let mut wasapi_rx = process_audio.subscribe();
        let net_tx = net_engine.command_sender();
        let audio_ref = audio_engine.clone();
        let reg_ref = registry.clone();
        tokio::spawn(async move {
            let mut codec = create_default_audio_codec();
            let mut pcm_accum: Vec<i16> = Vec::with_capacity(AUDIO_FRAME_INTERLEAVED * 2);
            let started = Instant::now();

            loop {
                let pkt = match wasapi_rx.recv().await {
                    Ok(p) => p,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        warn!("WASAPI audio consumer lagged by {skipped} packets; continuing");
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                let raw_samples = convert_pcm_bytes_to_i16_stereo(
                    &pkt.pcm_data,
                    pkt.bits_per_sample,
                    pkt.channels,
                );
                if raw_samples.is_empty() {
                    continue;
                }
                let samples = if pkt.sample_rate != AUDIO_SAMPLE_RATE && pkt.sample_rate > 0 {
                    resample_i16_stereo(&raw_samples, pkt.sample_rate, AUDIO_SAMPLE_RATE)
                } else {
                    raw_samples
                };
                audio_ref.update_local_pcm_bars(&samples);
                reg_ref.set_local_audio_bars(audio_ref.local_spectrum_bars());

                pcm_accum.extend_from_slice(&samples);
                while pcm_accum.len() >= AUDIO_FRAME_INTERLEAVED {
                    let frame: Vec<i16> = pcm_accum.drain(..AUDIO_FRAME_INTERLEAVED).collect();
                    if let Ok(encoded) = codec.encode_frame(&frame) {
                        let ts = (started.elapsed().as_micros() * 90 / 1000) as u32;
                        let _ = net_tx.send(NetCommand::SendAudioFrame {
                            wire_stream_id: SCREEN_WIRE_STREAM_ID,
                            timestamp_90khz: ts,
                            flags: codec.codec_flag(),
                            payload: encoded,
                        });
                    }
                }
            }
        });
    }

    // Task 3: Low-overhead RAM telemetry (every 8s, only emits on >=0.5MB change)
    {
        let plat = platform.clone();
        let proc_audio = process_audio.clone();
        let audio_ref = audio_engine.clone();
        let reg_ref = registry.clone();
        let ui_tx = event_tx.clone();
        tokio::spawn(async move {
            let mut mem_tick = tokio::time::interval(Duration::from_secs(8));
            let mut last_mem_mb: f64 = -1.0;
            loop {
                mem_tick.tick().await;
                let mem_mb = plat.get_process_memory_mb();
                if (mem_mb - last_mem_mb).abs() >= 0.5 {
                    last_mem_mb = mem_mb;
                    let _ = ui_tx.send(UiEvent::MemoryUsageUpdated(mem_mb));
                }
                if proc_audio.is_running() {
                    reg_ref.set_local_audio_bars(audio_ref.local_spectrum_bars());
                }
            }
        });
    }

    // Task 4: Consume `NetEvent`s from `iroh`
    {
        let ui_tx = event_tx.clone();
        let reg_ref = registry.clone();
        let audio_ref = audio_engine.clone();
        let decs_ref = decoders.clone();
        let encs_ref = encoders.clone();
        let bitrate_ref = current_bitrate_bps.clone();
        let ctx_slot = egui_ctx_slot.clone();

        tokio::spawn(async move {
            let started = Instant::now();
            while let Some(evt) = net_event_rx.recv().await {
                let mut wake_ui = false;
                match evt {
                    NetEvent::RoomJoined(info) => {
                        audio_ref.ensure_output_started();
                        audio_ref.play_presence_chime(PresenceSoundKind::Join);
                        let _ = ui_tx.send(UiEvent::RoomJoined {
                            room_name: info.room_name,
                            password: info.password,
                            local_node_id: info.local_node_id,
                            shareable_ticket: info.shareable_ticket,
                            relay_url: info.relay_url,
                        });
                        wake_ui = true;
                    }
                    NetEvent::RoomLeft => {
                        decs_ref.lock().clear();
                        audio_ref.suspend_output();
                        let _ = ui_tx.send(UiEvent::RoomLeft);
                        wake_ui = true;
                    }
                    NetEvent::RoomError(e) => {
                        let _ = ui_tx.send(UiEvent::RoomError(e));
                        wake_ui = true;
                    }
                    NetEvent::PeerConnected { peer_id, nickname } => {
                        audio_ref.play_presence_chime(PresenceSoundKind::Join);
                        let _ = ui_tx.send(UiEvent::PeerConnected { peer_id, nickname });
                        wake_ui = true;
                    }
                    NetEvent::PeerDisconnected { peer_id, nickname } => {
                        let prefix = format!("{peer_id}:");
                        decs_ref.lock().retain(|k, _| !k.starts_with(&prefix));
                        audio_ref.play_presence_chime(PresenceSoundKind::Leave);
                        let _ = ui_tx.send(UiEvent::PeerDisconnected { peer_id, nickname });
                        wake_ui = true;
                    }
                    NetEvent::RemoteStreamAnnounced {
                        peer_id,
                        mut descriptor,
                    } => {
                        let sid = remote_stream_key(&peer_id, descriptor.wire_stream_id);
                        descriptor.id = sid.clone();
                        descriptor.owner_peer_id = peer_id;
                        descriptor.is_local = false;
                        let _ = ui_tx.send(UiEvent::StreamAdded {
                            stream_id: sid,
                            descriptor,
                            is_local: false,
                        });
                        wake_ui = true;
                    }
                    NetEvent::RemoteStreamStopped {
                        peer_id,
                        wire_stream_id,
                    } => {
                        let sid = remote_stream_key(&peer_id, wire_stream_id);
                        decs_ref.lock().remove(&sid);
                        reg_ref.remove_stream(&sid);
                        audio_ref.remove_stream(&sid);
                        let _ = ui_tx.send(UiEvent::StreamRemoved { stream_id: sid });
                        wake_ui = true;
                    }
                    NetEvent::KeyframeRequested { wire_stream_id } => {
                        if let Some(enc) = encs_ref.lock().get(&wire_stream_id) {
                            enc.force_keyframe.store(true, Ordering::SeqCst);
                        }
                    }
                    NetEvent::MediaReceived(pkt) => {
                        let sid = remote_stream_key(&pkt.peer_id, pkt.wire_stream_id);
                        match pkt.kind {
                            MediaKind::Video => {
                                // Hand off H.264 decoding immediately to a dedicated per-stream OS
                                // worker thread so incoming audio packets are never starved or stalled.
                                let ts = started.elapsed().as_micros() as u64;
                                let tx = {
                                    let mut decs = decs_ref.lock();
                                    decs.entry(sid.clone())
                                        .or_insert_with(|| {
                                            spawn_remote_decoder_worker(
                                                sid.clone(),
                                                reg_ref.clone(),
                                                ctx_slot.clone(),
                                            )
                                        })
                                        .tx
                                        .clone()
                                };
                                let _ = tx.try_send((pkt.payload, ts));
                            }
                            MediaKind::Audio => {
                                audio_ref.push_remote_encoded_audio(&sid, pkt.flags, &pkt.payload);
                                reg_ref.set_stream_spectrum(
                                    sid.clone(),
                                    audio_ref.stream_spectrum_bars(&sid),
                                );
                            }
                        }
                    }
                    NetEvent::ChatReceived(msg) => {
                        if !msg.is_self && msg.sender_id != "system" {
                            audio_ref.play_presence_chime(PresenceSoundKind::ChatPing);
                        }
                        let _ = ui_tx.send(UiEvent::ChatReceived(msg));
                        wake_ui = true;
                    }
                    NetEvent::PeerHealthUpdated(list) => {
                        let _ = ui_tx.send(UiEvent::PeerHealthUpdated(list));
                    }
                    NetEvent::TargetVideoBitrateChanged { bitrate_bps } => {
                        bitrate_ref.store(bitrate_bps, Ordering::Relaxed);
                        for enc in encs_ref.lock().values() {
                            enc.target_bitrate_bps.store(bitrate_bps, Ordering::Relaxed);
                        }
                        let _ = ui_tx.send(UiEvent::EncoderInfoUpdated {
                            encoder_label: "Media Foundation / OpenH264".into(),
                            target_bitrate_kbps: bitrate_bps / 1000,
                        });
                    }
                }
                if wake_ui {
                    if let Some(ctx) = ctx_slot.lock().as_ref() {
                        ctx.request_repaint();
                    }
                }
            }
        });
    }

    // Task 5: Process `UiAction`s from `eframe`
    while let Ok(action) = tokio::task::spawn_blocking({
        let rx = action_rx.clone();
        move || rx.recv()
    })
    .await
    .unwrap_or(Err(crossbeam_channel::RecvError))
    {
        match action {
            UiAction::SaveConfig(cfg) => {
                *local_nickname.lock() = cfg.nickname.clone();
                if let Err(err) = cfg.save() {
                    warn!("Failed to save user config: {err}");
                }
            }
            UiAction::JoinRoom { spec, nickname } => {
                *local_nickname.lock() = nickname.clone();
                net_engine.send(NetCommand::JoinRoom { spec, nickname });
            }
            UiAction::LeaveRoom => {
                active_cameras.clear();
                using_mic_input = false;
                stop_all_local_streams(
                    &encoders,
                    &camera_manager,
                    &registry,
                    &process_audio,
                    &anti_black_screen,
                    &audio_engine,
                    &net_engine,
                    &event_tx,
                );
                net_engine.send(NetCommand::LeaveRoom);
            }
            UiAction::RefreshDevices => {
                let windows = platform.enumerate_windows();
                let displays = screen_backend
                    .enumerate_displays()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|d| DisplayOption {
                        index: d.index,
                        name: d.name,
                        width: d.width,
                        height: d.height,
                        is_primary: d.is_primary,
                    })
                    .collect();
                let cameras = camera_manager
                    .enumerate_cameras()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|c| CameraOption {
                        index: c.index,
                        name: c.name,
                        is_capture_card: c.is_capture_card,
                    })
                    .collect();
                let audio_inputs = audio_engine
                    .enumerate_inputs()
                    .into_iter()
                    .map(|a| AudioInputOption {
                        id: a.id,
                        name: a.name,
                        is_default: a.is_default,
                    })
                    .collect();

                let _ = event_tx.send(UiEvent::DevicesRefreshed {
                    windows,
                    displays,
                    cameras,
                    audio_inputs,
                });
            }
            UiAction::StartScreenBroadcast {
                monitor_index,
                window_hwnd,
                window_pid,
                window_title,
                resolution,
                fps,
                capture_cursor,
                include_discord_audio,
            } => {
                stop_encoder_stream(
                    SCREEN_WIRE_STREAM_ID,
                    &encoders,
                    &registry,
                    &net_engine,
                    &event_tx,
                );

                let target = if let Some(hwnd) = window_hwnd {
                    CaptureTarget::WindowHwnd(hwnd)
                } else if let Some(idx) = monitor_index {
                    CaptureTarget::MonitorIndex(idx)
                } else {
                    CaptureTarget::PrimaryMonitor
                };

                let (frame_tx, frame_rx) = crossbeam_channel::bounded::<RawVideoFrame>(3);
                let cfg = ScreenCaptureConfig {
                    target,
                    target_fps: fps.value(),
                    capture_cursor,
                };

                match screen_backend.start_capture(cfg, frame_tx) {
                    Ok(session) => {
                        // Automatically capture the matching audio for the chosen Window or Monitor,
                        // always excluding Discord unless `include_discord_audio` was explicitly enabled.
                        if !using_mic_input {
                            if let Some(pid) = window_pid {
                                let discord_pids = collect_discord_pids(platform.as_ref());
                                if !include_discord_audio && discord_pids.contains(&pid) {
                                    process_audio.stop();
                                    let _ = event_tx.send(UiEvent::FlashMessage(
                                        "Audio do Discord bloqueado (ative a opcao se quiser incluir)."
                                            .into(),
                                    ));
                                } else if let Err(err) = process_audio.start(pid) {
                                    warn!("WASAPI auto window PID {pid} failed: {err}");
                                }
                            } else {
                                let sys_pid = if include_discord_audio {
                                    SYSTEM_AUDIO_INCLUDE_ALL_PID
                                } else {
                                    SYSTEM_AUDIO_EXCLUDE_DISCORD_PID
                                };
                                if let Err(err) = process_audio.start(sys_pid) {
                                    warn!("WASAPI auto system audio failed: {err}");
                                }
                            }
                        }

                        let (w, h) = resolution.dimensions();
                        let kind = if window_hwnd.is_some() {
                            StreamSourceKind::Window
                        } else {
                            StreamSourceKind::Screen
                        };
                        let desc = StreamDescriptor {
                            id: local_stream_key(SCREEN_WIRE_STREAM_ID),
                            owner_peer_id: "local".into(),
                            owner_nickname: local_nickname.lock().clone(),
                            title: window_title,
                            kind,
                            width: w,
                            height: h,
                            fps: fps.value(),
                            has_audio: true,
                            is_local: true,
                            isolated_audio: process_audio.is_running(),
                            process_name: None,
                            wire_stream_id: SCREEN_WIRE_STREAM_ID,
                        };
                        spawn_video_encoder_worker(
                            desc,
                            frame_rx,
                            Some(session),
                            current_bitrate_bps.load(Ordering::Relaxed),
                            local_preview_paused.clone(),
                            egui_ctx_slot.clone(),
                            &encoders,
                            &registry,
                            &net_engine,
                            &event_tx,
                        );
                    }
                    Err(err) => {
                        let _ = event_tx.send(UiEvent::StreamRemoved {
                            stream_id: local_stream_key(SCREEN_WIRE_STREAM_ID),
                        });
                        let _ = event_tx.send(UiEvent::FlashMessage(format!(
                            "Erro na captura de tela/janela: {err}"
                        )));
                    }
                }
            }
            UiAction::StopScreenBroadcast => {
                process_audio.stop();
                stop_encoder_stream(
                    SCREEN_WIRE_STREAM_ID,
                    &encoders,
                    &registry,
                    &net_engine,
                    &event_tx,
                );
            }
            UiAction::ToggleCameraBroadcast {
                device_index,
                device_name,
                is_capture_card,
                resolution,
                fps,
            } => {
                if let Some(existing_wire_id) = active_cameras.remove(&device_index) {
                    camera_manager.stop_camera(existing_wire_id);
                    stop_encoder_stream(
                        existing_wire_id,
                        &encoders,
                        &registry,
                        &net_engine,
                        &event_tx,
                    );
                    let _ = event_tx.send(UiEvent::CameraBroadcastState {
                        device_index,
                        wire_stream_id: None,
                    });
                    continue;
                }

                let wire_id = next_camera_stream_id.fetch_add(1, Ordering::Relaxed) as u16;
                let (frame_tx, frame_rx) = crossbeam_channel::bounded::<RawVideoFrame>(3);
                match camera_manager.start_camera(wire_id, device_index, fps.value(), frame_tx) {
                    Ok(()) => {
                        active_cameras.insert(device_index, wire_id);
                        let _ = event_tx.send(UiEvent::CameraBroadcastState {
                            device_index,
                            wire_stream_id: Some(wire_id),
                        });
                        let (w, h) = resolution.dimensions();
                        let desc = StreamDescriptor {
                            id: local_stream_key(wire_id),
                            owner_peer_id: "local".into(),
                            owner_nickname: local_nickname.lock().clone(),
                            title: device_name,
                            kind: if is_capture_card {
                                StreamSourceKind::CaptureCard
                            } else {
                                StreamSourceKind::Webcam
                            },
                            width: w,
                            height: h,
                            fps: fps.value(),
                            has_audio: false,
                            is_local: true,
                            isolated_audio: false,
                            process_name: None,
                            wire_stream_id: wire_id,
                        };
                        spawn_video_encoder_worker(
                            desc,
                            frame_rx,
                            None,
                            current_bitrate_bps.load(Ordering::Relaxed),
                            local_preview_paused.clone(),
                            egui_ctx_slot.clone(),
                            &encoders,
                            &registry,
                            &net_engine,
                            &event_tx,
                        );
                    }
                    Err(err) => {
                        let _ = event_tx.send(UiEvent::CameraBroadcastState {
                            device_index,
                            wire_stream_id: None,
                        });
                        let _ = event_tx.send(UiEvent::FlashMessage(format!(
                            "Erro ao abrir camera/HDMI: {err}"
                        )));
                    }
                }
            }
            UiAction::StopCameraBroadcast { wire_stream_id } => {
                let removed_dev = active_cameras
                    .iter()
                    .find(|(_, &wid)| wid == wire_stream_id)
                    .map(|(&dev, _)| dev);
                if let Some(dev) = removed_dev {
                    active_cameras.remove(&dev);
                    let _ = event_tx.send(UiEvent::CameraBroadcastState {
                        device_index: dev,
                        wire_stream_id: None,
                    });
                }
                camera_manager.stop_camera(wire_stream_id);
                stop_encoder_stream(
                    wire_stream_id,
                    &encoders,
                    &registry,
                    &net_engine,
                    &event_tx,
                );
            }
            UiAction::SetAudioMode {
                mode,
                pids,
                use_mic_input,
                mic_device_name,
                include_discord_audio,
            } => {
                using_mic_input = use_mic_input;
                process_audio.stop();
                audio_engine.stop_input_capture();

                if use_mic_input {
                    let net_tx = net_engine.command_sender();
                    let mut codec = create_default_audio_codec();
                    let started = Instant::now();
                    if let Err(err) = audio_engine.start_input_capture(
                        mic_device_name.as_deref(),
                        move |pcm_i16| {
                            if let Ok(encoded) = codec.encode_frame(&pcm_i16) {
                                let ts = (started.elapsed().as_micros() * 90 / 1000) as u32;
                                let _ = net_tx.send(NetCommand::SendAudioFrame {
                                    wire_stream_id: SCREEN_WIRE_STREAM_ID,
                                    timestamp_90khz: ts,
                                    flags: codec.codec_flag(),
                                    payload: encoded,
                                });
                            }
                        },
                    ) {
                        warn!("Input audio capture failed: {err}");
                        let _ = event_tx.send(UiEvent::FlashMessage(format!(
                            "Erro na entrada de audio: {err}"
                        )));
                    }
                } else {
                    match mode {
                        AudioSourceMode::AllExceptDiscord => {
                            let sys_pid = if include_discord_audio {
                                SYSTEM_AUDIO_INCLUDE_ALL_PID
                            } else {
                                SYSTEM_AUDIO_EXCLUDE_DISCORD_PID
                            };
                            if let Err(err) = process_audio.start(sys_pid) {
                                warn!("WASAPI system audio failed: {err}");
                            }
                        }
                        AudioSourceMode::SelectedWindow | AudioSourceMode::OtherWindow => {
                            let discord_pids = if include_discord_audio {
                                std::collections::HashSet::new()
                            } else {
                                collect_discord_pids(platform.as_ref())
                            };
                            let filtered: Vec<u32> = pids
                                .into_iter()
                                .filter(|p| *p != 0 && !discord_pids.contains(p))
                                .collect();
                            if !filtered.is_empty() {
                                if let Err(err) = process_audio.start_multiple(filtered) {
                                    warn!("WASAPI multi-PID capture failed: {err}");
                                }
                            }
                        }
                    }
                }
            }
            UiAction::SetBandwidthProfile {
                profile,
                resolution,
                fps,
            } => {
                net_engine.send(NetCommand::SetBandwidthProfile {
                    profile,
                    resolution,
                    fps,
                });
            }
            UiAction::SetStreamVolume {
                stream_id,
                volume,
                muted,
            } => {
                audio_engine.set_stream_volume(&stream_id, volume, muted);
            }
            UiAction::RequestKeyframe {
                peer_id,
                wire_stream_id,
            } => {
                net_engine.send(NetCommand::RequestKeyframe {
                    peer_id,
                    wire_stream_id,
                });
            }
            UiAction::SendChatText(text) => {
                net_engine.send(NetCommand::SendChatText { text });
            }
            UiAction::SendChatFile {
                path,
                file_name,
                mime_type,
            } => {
                net_engine.send(NetCommand::SendFile {
                    file_path: path,
                    file_name,
                    mime_type,
                });
            }
            UiAction::SendChatClipboardImage {
                file_name,
                mime_type,
                bytes,
            } => {
                net_engine.send(NetCommand::SendInlineBytes {
                    file_name,
                    mime_type,
                    data: bytes,
                });
            }
            UiAction::ToggleAntiBlackScreen { active, hwnd } => {
                anti_black_screen.set_mode(active, hwnd);
                let _ = event_tx.send(UiEvent::AntiBlackScreenStatus {
                    active: anti_black_screen.is_enabled(),
                    target_title: if active {
                        Some(format!("HWND {hwnd}"))
                    } else {
                        None
                    },
                });
            }
            UiAction::LaunchStreamingBrowser { url } => {
                match platform.launch_streaming_browser(url.as_deref()) {
                    Ok(browser_name) => {
                        let _ = event_tx.send(UiEvent::FlashMessage(format!(
                            "Aberto {browser_name} em modo Anti-DRM!"
                        )));
                    }
                    Err(err) => {
                        let _ = event_tx.send(UiEvent::FlashMessage(err));
                    }
                }
            }
            UiAction::CheckForUpdates => {
                let ui_tx = event_tx.clone();
                tokio::spawn(async move {
                    let res = check_github_release(None).await;
                    let _ = ui_tx.send(UiEvent::UpdateCheckResult(res));
                });
            }
            UiAction::InstallUpdate { download_url } => {
                let ui_tx = event_tx.clone();
                let plat = platform.clone();
                tokio::spawn(async move {
                    let (prog_tx, mut prog_rx) = mpsc::unbounded_channel();
                    let ui_fwd = ui_tx.clone();
                    tokio::spawn(async move {
                        while let Some(p) = prog_rx.recv().await {
                            let _ = ui_fwd.send(UiEvent::UpdateProgress(p));
                        }
                    });
                    let plat_cb = plat.clone();
                    if let Err(err) = download_and_apply_update(download_url, prog_tx, move || {
                        plat_cb.disable_job_kill_on_close();
                    })
                    .await
                    {
                        warn!("Update install failed: {err}");
                        let _ = ui_tx.send(UiEvent::UpdateProgress(
                            discrab_platform::updater::UpdateProgress {
                                stage: "error".into(),
                                downloaded_mb: 0.0,
                                total_mb: 0.0,
                                percent: 0,
                                message: err.clone(),
                            },
                        ));
                        let _ = ui_tx.send(UiEvent::FlashMessage(err));
                    }
                });
            }
            UiAction::OpenExternalPath(path) => {
                let _ = open_path_in_os(&path);
            }
            UiAction::SetLocalPreviewPaused(paused) => {
                local_preview_paused.store(paused, Ordering::Relaxed);
            }
            UiAction::SetOverlayHotkey(hk) => {
                overlay_hotkey_listener.set_hotkey(hk);
            }
            UiAction::ToggleOverlayManual => {
                let fg = platform.get_foreground_window().or_else(|| {
                    platform
                        .enumerate_windows()
                        .into_iter()
                        .find(|w| w.pid != std::process::id() && !w.is_discord())
                });
                let backdrop = platform.capture_overlay_backdrop(fg.as_ref().map(|w| w.hwnd));
                let _ = event_tx.send(UiEvent::OverlayHotkeyPressed {
                    foreground_window: fg,
                    backdrop,
                });
                if let Some(ctx) = egui_ctx_slot.lock().as_ref() {
                    ctx.request_repaint();
                }
            }
            UiAction::StyleOverlayWindow {
                reference_hwnd,
                monitor_rect,
            } => {
                platform.style_overlay_window(
                    discrab_ui::views::overlay::OVERLAY_VIEWPORT_TITLE,
                    reference_hwnd,
                    monitor_rect,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_video_encoder_worker(
    descriptor: StreamDescriptor,
    frame_rx: Receiver<RawVideoFrame>,
    capture_session: Option<ScreenCaptureSession>,
    initial_bitrate_bps: u32,
    local_preview_paused: Arc<AtomicBool>,
    egui_ctx_slot: Arc<Mutex<Option<egui::Context>>>,
    encoders: &Arc<Mutex<HashMap<u16, ActiveEncoderHandle>>>,
    registry: &Arc<GpuVideoRegistry>,
    net_engine: &Arc<IrohRoomEngine>,
    event_tx: &Sender<UiEvent>,
) {
    let wire_id = descriptor.wire_stream_id;
    let local_sid = descriptor.id.clone();
    let stop_flag = Arc::new(AtomicBool::new(false));
    let force_keyframe = Arc::new(AtomicBool::new(true));
    let target_bitrate_bps = Arc::new(AtomicU32::new(initial_bitrate_bps));

    let enc_cfg = VideoEncoderConfig {
        width: descriptor.width,
        height: descriptor.height,
        fps: descriptor.fps,
        bitrate_bps: initial_bitrate_bps,
    };

    net_engine.send(NetCommand::AnnounceLocalStream(descriptor.clone()));
    let _ = event_tx.send(UiEvent::StreamAdded {
        stream_id: local_sid.clone(),
        descriptor,
        is_local: true,
    });

    let stop_prev = stop_flag.clone();
    let stop_enc = stop_flag.clone();
    let kf_c = force_keyframe.clone();
    let br_c = target_bitrate_bps.clone();
    let reg_c = registry.clone();
    let net_tx = net_engine.command_sender();
    let ui_tx = event_tx.clone();

    // 1-slot latest-frame mailbox decoupling broadcaster's local preview from H.264 encoding:
    // even at 1080p/1440p, local preview stays locked to native capture FPS and WGC never backs up.
    let enc_mailbox: Arc<(Mutex<Option<RawVideoFrame>>, Condvar)> =
        Arc::new((Mutex::new(None), Condvar::new()));
    let enc_mailbox_prev = enc_mailbox.clone();
    let enc_mailbox_worker = enc_mailbox.clone();

    std::thread::Builder::new()
        .name(format!("discrab-prev-{wire_id}"))
        .spawn(move || {
            while !stop_prev.load(Ordering::Relaxed) {
                match frame_rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(mut frame) => {
                        // Drain any queued older frame so both preview and encoder always get the freshest capture.
                        while let Ok(newer) = frame_rx.try_recv() {
                            frame = newer;
                        }

                        if !local_preview_paused.load(Ordering::Relaxed) {
                            reg_c.push_frame(
                                local_sid.clone(),
                                frame.width,
                                frame.height,
                                frame.rgba.clone(),
                            );
                            if let Some(ctx) = egui_ctx_slot.lock().as_ref() {
                                ctx.request_repaint();
                            }
                        }

                        let (lock, cvar) = &*enc_mailbox_prev;
                        *lock.lock() = Some(frame);
                        cvar.notify_one();
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            }
            stop_prev.store(true, Ordering::SeqCst);
            enc_mailbox_prev.1.notify_all();
        })
        .ok();

    std::thread::Builder::new()
        .name(format!("discrab-enc-{wire_id}"))
        .spawn(move || {
            let mut encoder = match create_best_encoder(enc_cfg) {
                Ok(e) => e,
                Err(err) => {
                    warn!("Failed to start H.264 encoder for stream {wire_id}: {err:#}");
                    return;
                }
            };
            let _ = ui_tx.send(UiEvent::EncoderInfoUpdated {
                encoder_label: encoder.backend_kind().display_name().to_string(),
                target_bitrate_kbps: initial_bitrate_bps / 1000,
            });
            info!(
                "Started video encoder worker for stream {} ({})",
                wire_id,
                encoder.backend_kind().display_name()
            );

            let mut last_bitrate = initial_bitrate_bps;
            let mut consecutive_errors: u32 = 0;

            while !stop_enc.load(Ordering::Relaxed) {
                let frame = {
                    let (lock, cvar) = &*enc_mailbox_worker;
                    let mut slot = lock.lock();
                    if slot.is_none() {
                        cvar.wait_for(&mut slot, Duration::from_millis(50));
                    }
                    slot.take()
                };

                let Some(frame) = frame else {
                    continue;
                };

                let desired_br = br_c.load(Ordering::Relaxed);
                if desired_br != last_bitrate {
                    encoder.set_bitrate(desired_br);
                    last_bitrate = desired_br;
                }
                if kf_c.swap(false, Ordering::SeqCst) {
                    encoder.force_keyframe();
                }

                match encoder.encode(&frame) {
                    Ok(Some(encoded)) => {
                        consecutive_errors = 0;
                        let _ = net_tx.send(NetCommand::SendVideoFrame {
                            wire_stream_id: wire_id,
                            timestamp_90khz: encoded.timestamp_90khz,
                            is_keyframe: encoded.is_keyframe,
                            payload: encoded.data,
                        });
                    }
                    Ok(None) => {
                        consecutive_errors = 0;
                    }
                    Err(err) => {
                        consecutive_errors += 1;
                        if consecutive_errors == 1 || consecutive_errors % 30 == 0 {
                            warn!(
                                "H.264 encode error on stream {wire_id} (#{consecutive_errors}): {err:#}"
                            );
                        }
                        if consecutive_errors >= 3 {
                            let recover_cfg = VideoEncoderConfig {
                                width: enc_cfg.width,
                                height: enc_cfg.height,
                                fps: enc_cfg.fps,
                                bitrate_bps: last_bitrate,
                            };
                            if let Ok(rebuilt) = create_best_encoder(recover_cfg) {
                                warn!("Auto-rebuilt H.264 encoder for stream {wire_id}");
                                encoder = rebuilt;
                                consecutive_errors = 0;
                            }
                        }
                    }
                }
            }
        })
        .ok();

    encoders.lock().insert(
        wire_id,
        ActiveEncoderHandle {
            stop_flag,
            force_keyframe,
            target_bitrate_bps,
            _capture_session: capture_session,
        },
    );
}

fn stop_encoder_stream(
    wire_id: u16,
    encoders: &Arc<Mutex<HashMap<u16, ActiveEncoderHandle>>>,
    registry: &Arc<GpuVideoRegistry>,
    net_engine: &Arc<IrohRoomEngine>,
    event_tx: &Sender<UiEvent>,
) {
    if let Some(handle) = encoders.lock().remove(&wire_id) {
        handle.stop_flag.store(true, Ordering::SeqCst);
        drop(handle);
    }
    let sid = local_stream_key(wire_id);
    registry.remove_stream(&sid);
    net_engine.send(NetCommand::StopLocalStream {
        wire_stream_id: wire_id,
    });
    let _ = event_tx.send(UiEvent::StreamRemoved { stream_id: sid });
}

#[allow(clippy::too_many_arguments)]
fn stop_all_local_streams(
    encoders: &Arc<Mutex<HashMap<u16, ActiveEncoderHandle>>>,
    camera_manager: &Arc<CameraCaptureManager>,
    registry: &Arc<GpuVideoRegistry>,
    process_audio: &Arc<NativeProcessAudio>,
    anti_black_screen: &Arc<NativeAntiBlackScreen>,
    audio_engine: &Arc<AudioEngine>,
    net_engine: &Arc<IrohRoomEngine>,
    event_tx: &Sender<UiEvent>,
) {
    camera_manager.stop_all();
    process_audio.stop();
    anti_black_screen.set_mode(false, 0);
    audio_engine.stop_input_capture();

    let active_ids: Vec<u16> = encoders.lock().keys().copied().collect();
    for sid in active_ids {
        stop_encoder_stream(sid, encoders, registry, net_engine, event_tx);
    }
}

fn convert_pcm_bytes_to_i16_stereo(raw: &[u8], bits_per_sample: u16, channels: u16) -> Vec<i16> {
    let ch = channels.max(1) as usize;
    match bits_per_sample {
        32 => {
            let floats: Vec<f32> = raw
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            let mut out = Vec::with_capacity((floats.len() / ch) * 2);
            if ch == 1 {
                for f in floats {
                    let s = (f.clamp(-1.0, 1.0) * 32767.0) as i16;
                    out.push(s);
                    out.push(s);
                }
            } else {
                for frame in floats.chunks_exact(ch) {
                    out.push((frame[0].clamp(-1.0, 1.0) * 32767.0) as i16);
                    out.push((frame[1].clamp(-1.0, 1.0) * 32767.0) as i16);
                }
            }
            out
        }
        16 => {
            let ints: Vec<i16> = raw
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]))
                .collect();
            if ch == 2 {
                ints
            } else {
                let mut out = Vec::with_capacity((ints.len() / ch) * 2);
                for frame in ints.chunks_exact(ch) {
                    out.push(frame[0]);
                    out.push(*frame.get(1).unwrap_or(&frame[0]));
                }
                out
            }
        }
        _ => Vec::new(),
    }
}

fn resample_i16_stereo(samples: &[i16], src_rate: u32, dst_rate: u32) -> Vec<i16> {
    if src_rate == dst_rate || src_rate == 0 || dst_rate == 0 || samples.len() < 2 {
        return samples.to_vec();
    }
    let src_frames = samples.len() / 2;
    let dst_frames = ((src_frames as u64 * dst_rate as u64) / src_rate as u64).max(1) as usize;
    let mut out = Vec::with_capacity(dst_frames * 2);
    let ratio = src_rate as f64 / dst_rate as f64;
    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx = (pos as usize).min(src_frames.saturating_sub(1));
        let next = (idx + 1).min(src_frames.saturating_sub(1));
        let frac = (pos - idx as f64) as f32;
        let l = samples[idx * 2] as f32 * (1.0 - frac) + samples[next * 2] as f32 * frac;
        let r = samples[idx * 2 + 1] as f32 * (1.0 - frac) + samples[next * 2 + 1] as f32 * frac;
        out.push(l.clamp(-32768.0, 32767.0) as i16);
        out.push(r.clamp(-32768.0, 32767.0) as i16);
    }
    out
}

fn open_path_in_os(path: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", path])
            .spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

fn resolve_downloads_dir() -> PathBuf {
    if let Some(dirs) = directories::UserDirs::new() {
        if let Some(dl) = dirs.download_dir() {
            return dl.join("DisCrab");
        }
    }
    std::env::temp_dir().join("DisCrabDownloads")
}

fn collect_discord_pids(platform: &dyn PlatformServices) -> std::collections::HashSet<u32> {
    platform
        .enumerate_windows()
        .into_iter()
        .filter(|w| w.is_discord())
        .map(|w| w.pid)
        .collect()
}

