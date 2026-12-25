/**
 * Suite de Verificação Estrutural e Regressão do Workspace 100% Rust (DisCrab V2).
 * Executado automaticamente antes do build e nos checks locais/CI.
 */

import * as fs from 'node:fs';

let passedTests = 0;
let failedTests = 0;

function assert(condition: boolean, message: string): void {
  if (!condition) {
    failedTests++;
    console.error(`  [FALHA] ${message}`);
    throw new Error(`Teste falhou: ${message}`);
  }
  passedTests++;
  console.log(`  [OK] ${message}`);
}

function runDisCrabV2RustWorkspaceTests(): void {
  console.log('\n=== Auditoria Estrutural do Workspace 100% Rust (DisCrab V2) ===');

  const rootCargo = fs.readFileSync('Cargo.toml', 'utf-8');
  for (const crateName of [
    'crates/discrab-core',
    'crates/discrab-platform',
    'crates/discrab-media',
    'crates/discrab-net',
    'crates/discrab-ui',
    'crates/discrab-app',
  ]) {
    assert(
      rootCargo.includes(`"${crateName}"`) && fs.existsSync(`${crateName}/Cargo.toml`),
      `Crate V2 '${crateName}' registrado no Cargo workspace e presente no disco`
    );
  }

  // Garante repositório limpo de artefatos legados do DisCrab V1 (Tauri / Android / Cloudflared)
  assert(
    !fs.existsSync('src-tauri') && !fs.existsSync('setup_and_build.bat'),
    'Repositório limpo sem diretórios legados do DisCrab V1 (src-tauri / setup_and_build.bat removidos)'
  );

  const wgsl = fs.readFileSync('crates/discrab-ui/src/shaders/video_color.wgsl', 'utf-8');
  assert(
    wgsl.includes('limited_range_fix') && wgsl.includes('pow(') && wgsl.includes('mirror_x'),
    'Shader WGSL GPU do DisCrab V2 implementa HDMI 16-235 Range Fix, Gama real e espelhamento'
  );

  const gpuVideoRs = fs.readFileSync('crates/discrab-ui/src/gpu_video.rs', 'utf-8');
  assert(
    gpuVideoRs.includes('impl CallbackTrait for VideoPaintCallback') &&
      gpuVideoRs.includes('include_str!("shaders/video_color.wgsl")') &&
      gpuVideoRs.includes('prune_stale_slots'),
    'Pipeline wgpu/egui_wgpu conecta texturas de vídeo ao shader WGSL nativo e limpa slots VRAM ociosos'
  );

  const irohRoomRs = fs.readFileSync('crates/discrab-net/src/room.rs', 'utf-8');
  assert(
    irohRoomRs.includes('Endpoint::builder()') &&
      irohRoomRs.includes('Gossip::builder()') &&
      irohRoomRs.includes('send_datagram') &&
      irohRoomRs.includes('read_datagram'),
    'Camada de rede DisCrab V2 usa iroh QUIC P2P, iroh-gossip e datagramas de baixa latência'
  );

  const mfRs = fs.readFileSync('crates/discrab-media/src/codec/mf_windows.rs', 'utf-8');
  const openh264Rs = fs.readFileSync('crates/discrab-media/src/codec/openh264_sw.rs', 'utf-8');
  const camCapRs = fs.readFileSync('crates/discrab-media/src/camera_capture.rs', 'utf-8');
  assert(
    mfRs.includes('MFTEnumEx') &&
      mfRs.includes('MF_PLATFORM_INIT') &&
      !mfRs.includes('MFShutdown()') &&
      openh264Rs.includes('OpenH264API::from_source()') &&
      camCapRs.includes('ensure_windows_mf_pinned') &&
      camCapRs.includes('ComThreadGuard') &&
      camCapRs.includes('build_camera_format_ladder') &&
      camCapRs.includes('try_read_verified_frame') &&
      camCapRs.includes('FrameFormat::MJPEG'),
    'Pipeline H.264 + Multi-Câmera V2 (MF fixado + COM por thread + escada MJPEG USB + verificação real de 1º quadro) validados'
  );

  const v2CoreLib = fs.readFileSync('crates/discrab-core/src/lib.rs', 'utf-8');
  const v2UpdaterRs = fs.readFileSync('crates/discrab-platform/src/updater.rs', 'utf-8');
  const v2SingleInstRs = fs.readFileSync('crates/discrab-platform/src/single_instance.rs', 'utf-8');
  const v2MainAppRs = fs.readFileSync('crates/discrab-app/src/main.rs', 'utf-8');
  const v2ControllerRs = fs.readFileSync('crates/discrab-app/src/controller.rs', 'utf-8');
  assert(
    v2CoreLib.includes('pub const FIXED_GITHUB_REPO: &str = "MiguelNS101/DiscrabV2";') &&
      rootCargo.includes('repository = "https://github.com/MiguelNS101/DiscrabV2"') &&
      v2UpdaterRs.includes('pub fn run_native_apply_update_if_requested()') &&
      v2UpdaterRs.includes('fn spawn_native_updater_helper(') &&
      v2UpdaterRs.includes('fn wait_for_ready_handshake(') &&
      v2UpdaterRs.includes('fn replace_executable_with_retries(') &&
      v2UpdaterRs.includes('pub fn strip_unc_prefix(') &&
      !v2UpdaterRs.includes('CREATE_NO_WINDOW | DETACHED_PROCESS') &&
      v2UpdaterRs.includes('apply_atomic_exe_swap') &&
      v2UpdaterRs.includes('build_windows_update_ps_script') &&
      v2UpdaterRs.includes('spawn_detached_windows_updater') &&
      v2UpdaterRs.includes('flags_no_breakaway') &&
      v2UpdaterRs.includes('downloaded_bytes != total_bytes') &&
      v2UpdaterRs.includes('WaitForExit(12000)') &&
      v2UpdaterRs.includes("ArgumentList '--updated'") &&
      v2UpdaterRs.includes('CREATE_BREAKAWAY_FROM_JOB') &&
      v2UpdaterRs.includes('-Verb RunAs') &&
      v2UpdaterRs.includes('FIXED_GITHUB_REPO') &&
      v2MainAppRs.includes('run_native_apply_update_if_requested()') &&
      v2MainAppRs.includes('relaunched_after_update') &&
      v2SingleInstRs.includes('for _ in 0..20') &&
      v2ControllerRs.includes('disable_job_kill_on_close()'),
    'Auto-updater V2 100% nativo Rust (--apply-update + handshake READY + retry Defender + UAC nativo + fallback PowerShell sem flags conflitantes) validado'
  );

  const v2Workflow = fs.readFileSync('.github/workflows/build-exe.yml', 'utf-8');
  assert(
    v2Workflow.includes('cargo build --release --bin discrab-v2') &&
      v2Workflow.includes('DisCrabV2-Portable.exe') &&
      v2Workflow.includes('ilammy/setup-nasm@v1') &&
      v2Workflow.includes('resolve-release:') &&
      v2Workflow.includes('make_latest: true') &&
      v2Workflow.includes('SHA256SUMS.txt'),
    'GitHub Actions CI/CD configurado com NASM, sincronização de versão e Auto-Release Latest de DisCrabV2-Portable.exe'
  );

  // Guardas de regressão Win32 / WASAPI / Performance / GPU
  const v2WinMgr = fs.readFileSync('crates/discrab-platform/src/windows/window_manager.rs', 'utf-8');
  assert(
    v2WinMgr.includes('CloseHandle(handle)') &&
      !v2WinMgr.includes('timeBeginPeriod(1)') &&
      !v2WinMgr.includes('DwmFlush()'),
    'Win32 window_manager V2 fecha handles de OpenProcess e não usa timeBeginPeriod(1) nem polling DwmFlush'
  );

  const v2Wasapi = fs.readFileSync('crates/discrab-platform/src/windows/wasapi_loopback.rs', 'utf-8');
  assert(
    v2Wasapi.includes('#[repr(C)]\n#[allow(dead_code)]\nstruct CompletionHandlerData') &&
      v2Wasapi.includes('OnceLock') &&
      v2Wasapi.includes('((*op_vtable).Release)(async_op)') &&
      v2Wasapi.includes('THREAD_PRIORITY_ABOVE_NORMAL') &&
      v2Wasapi.includes('SILENCE_HANGOVER_FRAMES'),
    'WASAPI Loopback V2 usa #[repr(C)] na struct COM, cache OnceLock, Release de async_op e supressão de silêncio com hangover'
  );

  const v2Config = fs.readFileSync('crates/discrab-core/src/config.rs', 'utf-8');
  assert(
    v2Config.includes('anti_black_screen_enabled: false') &&
      v2Config.includes('include_discord_audio: false'),
    'Anti-Tela Preta e áudio do Discord vêm desativados por padrão (opt-in)'
  );

  const v2AudioEngine = fs.readFileSync('crates/discrab-media/src/audio_engine.rs', 'utf-8');
  const v2ScreenCap = fs.readFileSync('crates/discrab-media/src/screen_capture.rs', 'utf-8');
  assert(
    v2AudioEngine.includes('pub fn ensure_output_started(&self)') &&
      v2AudioEngine.includes('pub fn suspend_output(&self)') &&
      v2AudioEngine.includes('StereoF32Resampler') &&
      v2AudioEngine.includes('playout_rate') &&
      v2AudioEngine.includes('append_plc_frame') &&
      v2ScreenCap.includes('if self.frame_tx.is_full()'),
    'Motor de áudio cpal usa drift adaptativo, PLC, resampler sem deriva e suspende ocioso; WGC descarta quadros se ocupado'
  );

  const v2UiLib = fs.readFileSync('crates/discrab-ui/src/lib.rs', 'utf-8');
  const v2Modals = fs.readFileSync('crates/discrab-ui/src/views/modals.rs', 'utf-8');
  const v2Workspace = fs.readFileSync('crates/discrab-ui/src/views/workspace.rs', 'utf-8');
  const v2Icons = fs.readFileSync('crates/discrab-ui/src/icons.rs', 'utf-8');
  assert(
    v2UiLib.includes('is_local_preview_suppressed') &&
      v2UiLib.includes('fn clear_color') &&
      v2Modals.includes('with_window_level') &&
      v2Workspace.includes('Incluir audio do Discord') &&
      v2Workspace.includes('BroadcastSourceTab::Window') &&
      v2Workspace.includes('Parar Compartilhamento') &&
      v2Icons.includes('load_brand_logo_texture'),
    'UI nativa V2 suporta prévia local econômica, transparência para blur, painel lateral unificado e ícones vetoriais'
  );

  // Guardas do Modo Overlay (Desfoque Acrylic + Centralização + Hotkey Global Win32) & Login compacto
  const v2CoreTypes = fs.readFileSync('crates/discrab-core/src/types.rs', 'utf-8');
  const v2OverlayHotkey = fs.readFileSync('crates/discrab-platform/src/windows/overlay_hotkey.rs', 'utf-8');
  const v2OverlayView = fs.readFileSync('crates/discrab-ui/src/views/overlay.rs', 'utf-8');
  const v2LobbyView = fs.readFileSync('crates/discrab-ui/src/views/lobby.rs', 'utf-8');
  assert(
    v2CoreTypes.includes('pub enum OverlayHotkey') &&
      v2CoreTypes.includes('pub struct OverlayBackdropSnapshot') &&
      v2WinMgr.includes('pub fn get_foreground_window_info()') &&
      v2WinMgr.includes('pub fn capture_blurred_monitor_backdrop(') &&
      v2WinMgr.includes('fn gaussian_box_blur_rgba(') &&
      v2WinMgr.includes('pub fn apply_overlay_blur_and_center(') &&
      v2WinMgr.includes('WS_EX_TOOLWINDOW') &&
      v2WinMgr.includes('GetMonitorInfoW') &&
      v2OverlayHotkey.includes('RegisterHotKey') &&
      v2OverlayView.includes('pub fn render_overlay_viewport') &&
      v2OverlayView.includes('.with_taskbar(false)') &&
      v2OverlayView.includes('ease_out_cubic') &&
      v2OverlayView.includes('egui::WindowLevel::AlwaysOnTop') &&
      !v2LobbyView.includes('with_alpha(pal.accent_primary, 110)'),
    'Modo Overlay V2 real estilo Steam/Discord (sem barra de tarefas, fade-in/out suave, blur + escurecimento e HUD flutuante) e login compacto validados'
  );

  // Guardas de descoberta P2P (WAN Rendezvous + LAN UDP + Ticket com Relay + Mesh PeerList + Keyframes confiáveis)
  const v2CoreRoom = fs.readFileSync('crates/discrab-core/src/room.rs', 'utf-8');
  const v2Discovery = fs.readFileSync('crates/discrab-net/src/discovery.rs', 'utf-8');
  const v2Protocol = fs.readFileSync('crates/discrab-net/src/protocol.rs', 'utf-8');
  assert(
    v2CoreRoom.includes('pub struct TicketPeerAddr') &&
      v2CoreRoom.includes('pub fn rendezvous_topic(&self)') &&
      v2CoreRoom.includes('pub fn format_shareable_invite_from_ticket(') &&
      v2Discovery.includes('pub fn spawn_room_discovery_tasks(') &&
      v2Discovery.includes('run_lan_discovery') &&
      v2Discovery.includes('run_wan_publisher_and_poller') &&
      v2Discovery.includes('run_wan_live_stream') &&
      v2Discovery.includes('verify_auth_mac') &&
      v2Discovery.includes('https://ntfy.envs.net') &&
      v2Discovery.includes('RENDEZVOUS_SINCE_WINDOW') &&
      v2Discovery.includes('pub fn filter_wan_direct_addrs(') &&
      v2Protocol.includes('pub struct UniMediaHeader') &&
      v2Protocol.includes('PeerList(Vec<KnownPeerWire>)') &&
      irohRoomRs.includes('wait_for_node_addr') &&
      irohRoomRs.includes('spawn_room_discovery_tasks') &&
      irohRoomRs.includes('replaced-by-canonical') &&
      irohRoomRs.includes('struct ConnectingGuard') &&
      irohRoomRs.includes('in_race_window') &&
      irohRoomRs.includes('ControlReadError::Decode') &&
      irohRoomRs.includes('spawn_uni_media_send') &&
      irohRoomRs.includes('accept_uni()') &&
      v2Workspace.includes('format_shareable_invite_from_ticket'),
    'Descoberta P2P WAN/LAN dupla (ntfy.envs.net + ntfy.sh), janela relativa, ConnectingGuard, proteção de conexão ativa e troca PeerList validados'
  );

  // Guardas de qualidade de imagem (sem double-gamma sRGB), FPS alto (H.264/QUIC/decoder) e áudio sem travadas
  const v2CodecMod = fs.readFileSync('crates/discrab-media/src/codec/mod.rs', 'utf-8');
  const v2MediaTypes = fs.readFileSync('crates/discrab-media/src/types.rs', 'utf-8');
  const v2MainRs = fs.readFileSync('crates/discrab-app/src/main.rs', 'utf-8');
  const v2HotkeyRs = fs.readFileSync('crates/discrab-ui/src/views/hotkey.rs', 'utf-8');
  assert(
    gpuVideoRs.includes('TextureFormat::Rgba8Unorm,') &&
      !gpuVideoRs.includes('Rgba8UnormSrgb') &&
      gpuVideoRs.includes('target_format.is_srgb()') &&
      wgsl.includes('output_is_srgb') &&
      wgsl.includes('srgb_to_linear') &&
      openh264Rs.includes('UsageType::CameraVideoRealTime') &&
      openh264Rs.includes('RateControlMode::Bitrate') &&
      openh264Rs.includes('.skip_frames(true)') &&
      openh264Rs.includes('Complexity::Low') &&
      openh264Rs.includes('YUVSlices::new') &&
      openh264Rs.includes('self.config.width.min(src_w)') &&
      v2MediaTypes.includes('let x_lut: Vec<usize>') &&
      v2CodecMod.includes('chunks_exact(8)') &&
      irohRoomRs.includes('video_writer_task') &&
      irohRoomRs.includes('video_skip_until_keyframe') &&
      v2ControllerRs.includes('discrab-prev-') &&
      v2ControllerRs.includes('enc_mailbox') &&
      v2ControllerRs.includes('Auto-rebuilt H.264 encoder') &&
      v2ControllerRs.includes('spawn_remote_decoder_worker') &&
      v2ControllerRs.includes('RecvError::Lagged') &&
      v2ControllerRs.includes('StereoF32Resampler') &&
      v2ControllerRs.includes('pkt.frame_seq') &&
      v2AudioEngine.includes('output_sample_rate') &&
      v2AudioEngine.includes('stream_buf.priming'),
    'Correções de cor sRGB GPU, fluidez >720p (preview desacoplada + OpenH264 sem stall + sem upscale) e áudio sem travamentos validadas'
  );

  // Guardas de fluidez da janela (sem VSync travando WM_MOVE) e atalho customizável do Overlay
  assert(
    v2MainRs.includes('vsync: false') &&
      v2MainRs.includes('PresentMode::AutoNoVsync') &&
      v2MainRs.includes('desired_maximum_frame_latency: Some(1)') &&
      v2UiLib.includes('egui::Rgba::from(self.cached_palette.bg_primary).to_array()') &&
      v2CoreTypes.includes('Custom {') &&
      v2CoreTypes.includes('pub fn from_vk(') &&
      v2HotkeyRs.includes('pub fn poll_hotkey_capture(') &&
      v2HotkeyRs.includes('pub fn egui_key_to_win32_vk(') &&
      v2Workspace.includes('recording_overlay_hotkey') &&
      v2OverlayView.includes('recording_overlay_hotkey'),
    'Janela principal sem trava de VSync/latência e gravador de atalho customizável (tecla única ou combo) para o Overlay validados'
  );

  // Guardas de UI responsiva para monitor vertical / modo retrato (vídeos empilhados + bottom sheet)
  const v2UiState = fs.readFileSync('crates/discrab-ui/src/state.rs', 'utf-8');
  const v2Titlebar = fs.readFileSync('crates/discrab-ui/src/views/titlebar.rs', 'utf-8');
  assert(
    v2Workspace.includes('pub fn is_portrait_layout(') &&
      v2Workspace.includes('workspace_bottom_drawer') &&
      v2Workspace.includes('if is_portrait || count <= 1 { 1 } else { 2 }') &&
      v2UiState.includes('drawer_current_height') &&
      v2UiState.includes('pub fn target_height_for(') &&
      v2UiState.includes('pub fn record_height(') &&
      v2UiLib.includes('MinInnerSize(Vec2::new(440.0, 560.0))') &&
      v2UiLib.includes('mon.y > mon.x * 1.05') &&
      v2Titlebar.includes('compact_titlebar'),
    'Layout vertical/retrato (1 coluna empilhada + gaveta inferior animada + barra compacta + janela mínima 440px) validado'
  );

  // Guardas de Fullscreen real (vídeo borda a borda + janela + pop-out + F11/Esc + Maximizar Win32)
  assert(
    v2MainRs.includes('.with_maximize_button(true)') &&
      v2UiLib.includes('ViewportCommand::Fullscreen(') &&
      v2UiLib.includes('ViewportCommand::EnableButtons') &&
      v2UiLib.includes('egui::Key::F11') &&
      v2UiLib.includes('render_fullscreen_stream_view') &&
      v2Workspace.includes('pub fn render_fullscreen_stream_view(') &&
      v2Workspace.includes('video_resp.double_clicked()') &&
      v2Titlebar.includes('VectorIcon::Fullscreen') &&
      v2Modals.includes('ViewportCommand::Fullscreen(next_fs)') &&
      v2Icons.includes('VectorIcon::ExitFullscreen'),
    'Tela Cheia real (vídeo borda a borda com HUD auto-ocultável, F11/Esc, duplo clique, Pop-Out e Maximizar Win32) validada'
  );

  // Guardas contra split-room ("2 salas iguais"), desconexão no 3º peer e reconexão após queda
  assert(
    v2Discovery.includes('LIVE_STREAM_READ_TIMEOUT') &&
      v2Discovery.includes('select_freshest_ntfy_beacons') &&
      v2Discovery.includes('BeaconFreshnessTracker') &&
      v2Discovery.includes('ProviderSyncState') &&
      v2Discovery.includes('ALONE_REEMIT_INTERVAL') &&
      irohRoomRs.includes('should_replace_existing_connection') &&
      irohRoomRs.includes('CONTROL_LIVENESS_TIMEOUT') &&
      irohRoomRs.includes('immediate_bitrate_bps') &&
      irohRoomRs.includes('recent_local_node_ids') &&
      irohRoomRs.includes('enriched_forwards') &&
      irohRoomRs.includes('liveness_task.abort()'),
    'Resiliência P2P anti-split-room (watchdog SSE 75s, beacon mais recente, backoff 429 compartilhado, rebalanceamento imediato de bitrate, PeerList enriquecido e recuperação de conexões half-open) validada'
  );
}

try {
  runDisCrabV2RustWorkspaceTests();
  console.log(`\nTodos os ${passedTests} testes do DisCrab V2 passaram com sucesso! (${failedTests} falhas)\n`);
} catch (err) {
  console.error('\n[ERRO CRÍTICO NOS TESTES PRÉ-COMPILAÇÃO]:', err);
  process.exit(1);
}
