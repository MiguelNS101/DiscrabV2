//! Complete UI state model and bidirectional action/event channels between `discrab-ui` and the runtime.

use discrab_core::bandwidth::NetworkBandwidthProfile;
use discrab_core::color::VideoColorSettings;
use discrab_core::config::UserConfig;
use discrab_core::room::RoomJoinSpec;
use discrab_core::types::{
    AudioSourceMode, ChatMessage, OverlayBackdropSnapshot, OverlayHotkey, PeerHealth,
    PresenceToast, StreamDescriptor, StreamFps, StreamId, StreamResolution, StreamViewState,
    WindowItem,
};
use discrab_platform::updater::{UpdateCheckResult, UpdateProgress};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct DisplayOption {
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

#[derive(Debug, Clone)]
pub struct CameraOption {
    pub index: u32,
    pub name: String,
    pub is_capture_card: bool,
}

#[derive(Debug, Clone)]
pub struct AudioInputOption {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub enum UiAction {
    JoinRoom {
        spec: RoomJoinSpec,
        nickname: String,
    },
    LeaveRoom,
    SaveConfig(UserConfig),
    RefreshDevices,
    StartScreenBroadcast {
        monitor_index: Option<usize>,
        window_hwnd: Option<isize>,
        window_pid: Option<u32>,
        window_title: String,
        resolution: StreamResolution,
        fps: StreamFps,
        capture_cursor: bool,
        include_discord_audio: bool,
    },
    StopScreenBroadcast,
    ToggleCameraBroadcast {
        device_index: u32,
        device_name: String,
        is_capture_card: bool,
        resolution: StreamResolution,
        fps: StreamFps,
    },
    StopCameraBroadcast {
        wire_stream_id: u16,
    },
    SetAudioMode {
        mode: AudioSourceMode,
        pids: Vec<u32>,
        use_mic_input: bool,
        mic_device_name: Option<String>,
        include_discord_audio: bool,
    },
    SetBandwidthProfile {
        profile: NetworkBandwidthProfile,
        resolution: StreamResolution,
        fps: StreamFps,
    },
    SetStreamVolume {
        stream_id: StreamId,
        volume: f32,
        muted: bool,
    },
    RequestKeyframe {
        peer_id: String,
        wire_stream_id: u16,
    },
    SendChatText(String),
    SendChatFile {
        path: PathBuf,
        file_name: String,
        mime_type: String,
    },
    SendChatClipboardImage {
        file_name: String,
        mime_type: String,
        bytes: Vec<u8>,
    },
    ToggleAntiBlackScreen {
        active: bool,
        hwnd: isize,
    },
    LaunchStreamingBrowser {
        url: Option<String>,
    },
    CheckForUpdates,
    InstallUpdate {
        download_url: String,
    },
    OpenExternalPath(String),
    SetLocalPreviewPaused(bool),
    SetOverlayHotkey(OverlayHotkey),
    ToggleOverlayManual,
    StyleOverlayWindow {
        reference_hwnd: Option<isize>,
        monitor_rect: Option<[i32; 4]>,
    },
}

#[derive(Debug, Clone)]
pub enum UiEvent {
    RoomJoined {
        room_name: String,
        password: String,
        local_node_id: String,
        shareable_ticket: String,
        relay_url: Option<String>,
    },
    RoomLeft,
    RoomError(String),
    PeerConnected {
        peer_id: String,
        nickname: String,
    },
    PeerDisconnected {
        peer_id: String,
        nickname: String,
    },
    StreamAdded {
        stream_id: StreamId,
        descriptor: StreamDescriptor,
        is_local: bool,
    },
    StreamRemoved {
        stream_id: StreamId,
    },
    CameraBroadcastState {
        device_index: u32,
        wire_stream_id: Option<u16>,
    },
    ChatReceived(ChatMessage),
    PeerHealthUpdated(Vec<PeerHealth>),
    DevicesRefreshed {
        windows: Vec<WindowItem>,
        displays: Vec<DisplayOption>,
        cameras: Vec<CameraOption>,
        audio_inputs: Vec<AudioInputOption>,
    },
    EncoderInfoUpdated {
        encoder_label: String,
        target_bitrate_kbps: u32,
    },
    MemoryUsageUpdated(f64),
    AntiBlackScreenStatus {
        active: bool,
        target_title: Option<String>,
    },
    UpdateCheckResult(Result<UpdateCheckResult, String>),
    UpdateProgress(UpdateProgress),
    ExternalInviteReceived(String),
    ShowToast {
        nickname: String,
        joined: bool,
    },
    FlashMessage(String),
    OverlayHotkeyPressed {
        foreground_window: Option<WindowItem>,
        backdrop: Option<OverlayBackdropSnapshot>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LobbyTab {
    FixedRoom,
    DirectTicket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveDrawer {
    None,
    Broadcast,
    Chat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BroadcastSourceTab {
    Screen,
    Window,
    CameraHdmi,
}

/// Smooth cubic ease-out curve (snappy start, velvety settle).
pub fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

/// Smooth quartic ease-out curve for larger view transitions (Login <-> Workspace).
pub fn ease_out_quart(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    let sq = inv * inv;
    1.0 - sq * sq
}

/// Deterministic, zero-idle-cost GPU UI animation state for view & drawer transitions.
pub struct UiAnimations {
    // Login <-> Workspace transition
    pub view_t: f32,
    pub view_duration: f32,
    pub view_entering_room: bool,

    // Lobby segmented tab transition (Sala Fixa <-> Ticket)
    pub lobby_tab_t: f32,

    // Workspace Drawer (Side Panel in landscape / Bottom Sheet in portrait): slide, morph & crossfade
    pub displayed_drawer: ActiveDrawer,
    pub drawer_open_t: f32,
    pub drawer_delay: f32,
    pub drawer_tab_t: f32,
    pub drawer_tab_dir: f32,
    pub broadcast_width: f32,
    pub chat_width: f32,
    pub drawer_current_width: f32,
    pub broadcast_height: f32,
    pub chat_height: f32,
    pub drawer_current_height: f32,

    // Broadcast source sub-tab transition (Tela / Janela / HDMI)
    pub source_tab_t: f32,

    pub last_tick: Instant,
}

impl UiAnimations {
    pub fn new() -> Self {
        Self {
            view_t: 0.0,
            view_duration: 0.28,
            view_entering_room: false,
            lobby_tab_t: 1.0,
            displayed_drawer: ActiveDrawer::Chat,
            drawer_open_t: 0.0,
            drawer_delay: 0.0,
            drawer_tab_t: 1.0,
            drawer_tab_dir: 1.0,
            broadcast_width: 372.0,
            chat_width: 336.0,
            drawer_current_width: 336.0,
            broadcast_height: 360.0,
            chat_height: 300.0,
            drawer_current_height: 300.0,
            source_tab_t: 1.0,
            last_tick: Instant::now(),
        }
    }

    pub fn target_width_for(&self, drawer: ActiveDrawer) -> f32 {
        match drawer {
            ActiveDrawer::Broadcast => self.broadcast_width,
            ActiveDrawer::Chat => self.chat_width,
            ActiveDrawer::None => self.drawer_current_width,
        }
    }

    pub fn record_width(&mut self, drawer: ActiveDrawer, width: f32) {
        let clamped = width.clamp(300.0, 480.0);
        match drawer {
            ActiveDrawer::Broadcast => self.broadcast_width = clamped,
            ActiveDrawer::Chat => self.chat_width = clamped,
            ActiveDrawer::None => {}
        }
        self.drawer_current_width = clamped;
    }

    pub fn target_height_for(&self, drawer: ActiveDrawer) -> f32 {
        match drawer {
            ActiveDrawer::Broadcast => self.broadcast_height,
            ActiveDrawer::Chat => self.chat_height,
            ActiveDrawer::None => self.drawer_current_height,
        }
    }

    pub fn record_height(&mut self, drawer: ActiveDrawer, height: f32, max_allowed: f32) {
        let max_h = max_allowed.max(220.0);
        let clamped = height.clamp(220.0, max_h);
        match drawer {
            ActiveDrawer::Broadcast => self.broadcast_height = clamped,
            ActiveDrawer::Chat => self.chat_height = clamped,
            ActiveDrawer::None => {}
        }
        self.drawer_current_height = clamped;
    }

    pub fn trigger_enter_room(&mut self, active_drawer: ActiveDrawer) {
        self.view_t = 0.0;
        self.view_duration = 0.34;
        self.view_entering_room = true;
        self.displayed_drawer = active_drawer;
        self.drawer_open_t = 0.0;
        // Slight stagger so the main workspace reveals first, then the side drawer glides in
        self.drawer_delay = if active_drawer != ActiveDrawer::None {
            0.075
        } else {
            0.0
        };
        self.drawer_tab_t = 1.0;
        self.drawer_current_width = self.target_width_for(active_drawer);
        self.drawer_current_height = self.target_height_for(active_drawer);
        self.last_tick = Instant::now();
    }

    pub fn trigger_enter_lobby(&mut self) {
        self.view_t = 0.0;
        self.view_duration = 0.26;
        self.view_entering_room = false;
        self.drawer_open_t = 0.0;
        self.drawer_delay = 0.0;
        self.drawer_tab_t = 1.0;
        self.last_tick = Instant::now();
    }

    pub fn trigger_lobby_tab(&mut self) {
        self.lobby_tab_t = 0.0;
        self.last_tick = Instant::now();
    }

    pub fn trigger_source_tab(&mut self) {
        self.source_tab_t = 0.0;
        self.last_tick = Instant::now();
    }

    /// Advances all UI animations by real elapsed time and returns `true` while any motion is active.
    pub fn tick(&mut self, active_drawer: ActiveDrawer) -> bool {
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.last_tick)
            .as_secs_f32()
            .min(0.05);
        self.last_tick = now;

        if self.view_t < 1.0 {
            self.view_t = (self.view_t + dt / self.view_duration.max(0.05)).min(1.0);
        }
        if self.lobby_tab_t < 1.0 {
            self.lobby_tab_t = (self.lobby_tab_t + dt / 0.18).min(1.0);
        }
        if self.source_tab_t < 1.0 {
            self.source_tab_t = (self.source_tab_t + dt / 0.16).min(1.0);
        }
        if self.drawer_tab_t < 1.0 {
            self.drawer_tab_t = (self.drawer_tab_t + dt / 0.19).min(1.0);
        }

        if active_drawer != ActiveDrawer::None {
            self.displayed_drawer = active_drawer;
            if self.drawer_delay > 0.0 {
                self.drawer_delay = (self.drawer_delay - dt).max(0.0);
            } else if self.drawer_open_t < 1.0 {
                self.drawer_open_t = (self.drawer_open_t + dt / 0.22).min(1.0);
            }

            let target_w = self.target_width_for(active_drawer);
            let diff = target_w - self.drawer_current_width;
            if diff.abs() <= 0.5 {
                self.drawer_current_width = target_w;
            } else {
                let factor = 1.0 - (-20.0 * dt).exp();
                self.drawer_current_width += diff * factor;
            }

            let target_h = self.target_height_for(active_drawer);
            let diff_h = target_h - self.drawer_current_height;
            if diff_h.abs() <= 0.5 {
                self.drawer_current_height = target_h;
            } else {
                let factor = 1.0 - (-20.0 * dt).exp();
                self.drawer_current_height += diff_h * factor;
            }
        } else {
            self.drawer_delay = 0.0;
            if self.drawer_open_t > 0.0 {
                self.drawer_open_t = (self.drawer_open_t - dt / 0.18).max(0.0);
                if self.drawer_open_t <= 0.001 {
                    self.drawer_open_t = 0.0;
                    self.displayed_drawer = ActiveDrawer::None;
                }
            }
        }

        self.is_animating(active_drawer)
    }

    /// Returns `true` if any UI transition is currently in flight (including one started during this frame).
    pub fn is_animating(&self, active_drawer: ActiveDrawer) -> bool {
        let target_w = self.target_width_for(active_drawer);
        let target_h = self.target_height_for(active_drawer);
        let drawer_opening = active_drawer != ActiveDrawer::None
            && (self.drawer_open_t < 0.999 || self.drawer_delay > 0.0);
        let drawer_closing = active_drawer == ActiveDrawer::None && self.drawer_open_t > 0.001;
        let drawer_morphing = active_drawer != ActiveDrawer::None
            && ((self.drawer_current_width - target_w).abs() > 0.5
                || (self.drawer_current_height - target_h).abs() > 0.5);

        self.view_t < 0.999
            || self.lobby_tab_t < 0.999
            || self.source_tab_t < 0.999
            || self.drawer_tab_t < 0.999
            || drawer_opening
            || drawer_closing
            || drawer_morphing
    }
}

impl Default for UiAnimations {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct StreamDisplayItem {
    pub stream_id: StreamId,
    pub descriptor: StreamDescriptor,
    pub is_local: bool,
    pub view: StreamViewState,
    pub color: VideoColorSettings,
    pub show_color_panel: bool,
}

pub struct DisCrabUiState {
    pub config: UserConfig,
    pub always_on_top: bool,

    // Lobby
    pub lobby_tab: LobbyTab,
    pub room_name_input: String,
    pub room_password_input: String,
    pub show_password: bool,
    pub ticket_input: String,
    pub is_joining: bool,
    pub lobby_error: Option<String>,

    // Active room
    pub in_room: bool,
    pub active_room_name: String,
    pub active_room_password: String,
    pub local_node_id: String,
    pub shareable_ticket: String,
    pub relay_url: Option<String>,
    pub peer_count: usize,
    pub peer_health: Vec<PeerHealth>,

    // Broadcast settings
    pub broadcast_source_tab: BroadcastSourceTab,
    pub selected_resolution: StreamResolution,
    pub selected_fps: StreamFps,
    pub capture_cursor: bool,
    pub screen_broadcast_active: bool,
    pub selected_monitor_index: usize,
    pub selected_window_hwnd: Option<isize>,
    pub selected_window_pid: Option<u32>,
    pub active_camera_streams: HashMap<u32, u16>,

    // Audio / WASAPI
    pub audio_mode: AudioSourceMode,
    pub include_discord_audio: bool,
    pub use_mic_input: bool,
    pub selected_audio_pids: HashSet<u32>,
    pub selected_mic_name: Option<String>,
    pub audio_inputs: Vec<AudioInputOption>,

    // Devices & Windows
    pub windows: Vec<WindowItem>,
    pub window_search: String,
    pub displays: Vec<DisplayOption>,
    pub cameras: Vec<CameraOption>,

    // Anti-Tela Preta
    pub anti_black_screen_active: bool,
    pub anti_black_screen_target: Option<String>,

    // Streams & Pop-Outs
    pub streams: Vec<StreamDisplayItem>,
    pub focused_stream_id: Option<StreamId>,
    pub fullscreen_stream_id: Option<StreamId>,
    pub window_fullscreen: bool,
    pub fullscreen_hud_last_active: Instant,
    pub fullscreen_last_pointer_pos: Option<egui::Pos2>,
    pub popout_streams: HashSet<StreamId>,
    pub popout_always_on_top: HashMap<StreamId, bool>,
    pub popout_fullscreen: HashSet<StreamId>,

    // Performance / zero-GPU background self-preview pause
    pub main_window_focused: bool,
    pub main_window_minimized: bool,
    pub auto_pause_self_preview_bg: bool,
    pub manual_pause_self_preview: bool,

    // Gaming Overlay HUD
    pub overlay_open: bool,
    pub overlay_closing: bool,
    pub overlay_anim_t: f32,
    pub overlay_anim_last_tick: Instant,
    pub overlay_hotkey: OverlayHotkey,
    pub recording_overlay_hotkey: bool,
    pub overlay_foreground_window: Option<WindowItem>,
    pub overlay_backdrop_pending: Option<OverlayBackdropSnapshot>,
    pub overlay_monitor_rect: Option<[i32; 4]>,

    // Chat
    pub chat_messages: Vec<ChatMessage>,
    pub chat_input: String,
    pub show_kaomoji_picker: bool,
    pub selected_kaomoji_cat: usize,
    pub unread_chat_count: usize,

    // Drawers & Modals
    pub active_drawer: ActiveDrawer,
    pub anim: UiAnimations,
    pub show_theme_modal: bool,
    pub show_peer_health_modal: bool,
    pub show_updater_modal: bool,

    // Telemetry
    pub memory_mb: f64,
    pub encoder_label: String,
    pub target_bitrate_kbps: u32,
    pub status_flash: Option<(String, Instant)>,

    // Updater
    pub update_info: Option<UpdateCheckResult>,
    pub update_checking: bool,
    pub update_error: Option<String>,
    pub update_progress: Option<UpdateProgress>,

    // Presence Toasts
    pub toasts: Vec<(PresenceToast, Instant)>,
    pub next_toast_id: u64,
}

impl DisCrabUiState {
    pub fn new(config: UserConfig) -> Self {
        let initial_res = config.resolution;
        let initial_fps = config.fps;
        let initial_audio = config.audio_source_mode;
        let include_discord_audio = config.include_discord_audio;
        let overlay_hotkey = config.overlay_hotkey;
        let initial_room = config.last_room_name.clone();
        let initial_pass = config.last_room_password.clone();
        let capture_cursor = config.show_cursor_in_capture;

        Self {
            config,
            always_on_top: false,
            lobby_tab: LobbyTab::FixedRoom,
            room_name_input: initial_room,
            room_password_input: initial_pass,
            show_password: false,
            ticket_input: String::new(),
            is_joining: false,
            lobby_error: None,
            in_room: false,
            active_room_name: String::new(),
            active_room_password: String::new(),
            local_node_id: String::new(),
            shareable_ticket: String::new(),
            relay_url: None,
            peer_count: 0,
            peer_health: Vec::new(),
            broadcast_source_tab: BroadcastSourceTab::Screen,
            selected_resolution: initial_res,
            selected_fps: initial_fps,
            capture_cursor,
            screen_broadcast_active: false,
            selected_monitor_index: 0,
            selected_window_hwnd: None,
            selected_window_pid: None,
            active_camera_streams: HashMap::new(),
            audio_mode: initial_audio,
            include_discord_audio,
            use_mic_input: false,
            selected_audio_pids: HashSet::new(),
            selected_mic_name: None,
            audio_inputs: Vec::new(),
            windows: Vec::new(),
            window_search: String::new(),
            displays: Vec::new(),
            cameras: Vec::new(),
            anti_black_screen_active: false,
            anti_black_screen_target: None,
            streams: Vec::new(),
            focused_stream_id: None,
            fullscreen_stream_id: None,
            window_fullscreen: false,
            fullscreen_hud_last_active: Instant::now(),
            fullscreen_last_pointer_pos: None,
            popout_streams: HashSet::new(),
            popout_always_on_top: HashMap::new(),
            popout_fullscreen: HashSet::new(),
            main_window_focused: true,
            main_window_minimized: false,
            auto_pause_self_preview_bg: true,
            manual_pause_self_preview: false,
            overlay_open: false,
            overlay_closing: false,
            overlay_anim_t: 0.0,
            overlay_anim_last_tick: Instant::now(),
            overlay_hotkey,
            recording_overlay_hotkey: false,
            overlay_foreground_window: None,
            overlay_backdrop_pending: None,
            overlay_monitor_rect: None,
            chat_messages: Vec::new(),
            chat_input: String::new(),
            show_kaomoji_picker: false,
            selected_kaomoji_cat: 0,
            unread_chat_count: 0,
            active_drawer: ActiveDrawer::Chat,
            anim: UiAnimations::new(),
            show_theme_modal: false,
            show_peer_health_modal: false,
            show_updater_modal: false,
            memory_mb: 0.0,
            encoder_label: "Media Foundation / OpenH264".into(),
            target_bitrate_kbps: 6000,
            status_flash: None,
            update_info: None,
            update_checking: false,
            update_error: None,
            update_progress: None,
            toasts: Vec::new(),
            next_toast_id: 1,
        }
    }

    pub fn flash(&mut self, msg: impl Into<String>) {
        self.status_flash = Some((msg.into(), Instant::now()));
    }

    pub fn enter_stream_fullscreen(&mut self, stream_id: StreamId) {
        self.fullscreen_stream_id = Some(stream_id);
        self.window_fullscreen = true;
        self.fullscreen_hud_last_active = Instant::now();
    }

    pub fn exit_fullscreen(&mut self) {
        self.fullscreen_stream_id = None;
        self.window_fullscreen = false;
    }

    pub fn is_any_main_fullscreen(&self) -> bool {
        self.fullscreen_stream_id.is_some() || self.window_fullscreen
    }

    /// Switches the right workspace drawer (`Broadcast` / `Chat` / `None`) with smooth slide & crossfade animation.
    pub fn set_active_drawer(&mut self, next: ActiveDrawer) {
        if next == self.active_drawer {
            return;
        }
        let prev = self.active_drawer;
        self.active_drawer = next;
        self.anim.drawer_delay = 0.0;
        self.anim.last_tick = Instant::now();

        match (prev, next) {
            (ActiveDrawer::None, target) => {
                // Opening from closed: slide in cleanly without tab crossfade
                self.anim.displayed_drawer = target;
                self.anim.drawer_tab_t = 1.0;
                if self.anim.drawer_open_t <= 0.001 {
                    self.anim.drawer_current_width = self.anim.target_width_for(target);
                    self.anim.drawer_current_height = self.anim.target_height_for(target);
                }
            }
            (_, ActiveDrawer::None) => {
                // Closing: keep `displayed_drawer` alive until `drawer_open_t` reaches 0.0
            }
            (old_tab, new_tab) => {
                // Direct switch between Broadcast <-> Chat: crossfade + directional slide + width morph
                let dir = match (old_tab, new_tab) {
                    (ActiveDrawer::Broadcast, ActiveDrawer::Chat) => 1.0,
                    _ => -1.0,
                };
                self.anim.displayed_drawer = new_tab;
                self.anim.drawer_tab_t = 0.0;
                self.anim.drawer_tab_dir = dir;
            }
        }

        if next == ActiveDrawer::Chat {
            self.unread_chat_count = 0;
        }
    }

    /// Returns true when local self-preview GPU uploads should be paused (manual toggle or Alt+Tab into a game),
    /// while keeping WGC capture + H.264 encode + P2P broadcast to friends 100% active.
    pub fn is_local_preview_suppressed(&self) -> bool {
        if self.manual_pause_self_preview {
            return true;
        }
        if self.overlay_open {
            return false;
        }
        let any_local_popout = self
            .streams
            .iter()
            .any(|s| s.is_local && self.popout_streams.contains(&s.stream_id));
        if any_local_popout {
            return false;
        }
        self.auto_pause_self_preview_bg && (!self.main_window_focused || self.main_window_minimized)
    }

    pub fn push_toast(&mut self, nickname: impl Into<String>, joined: bool) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.toasts.push((
            PresenceToast {
                id,
                nickname: nickname.into(),
                joined,
                created_at_ms: now_ms,
            },
            Instant::now(),
        ));
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    pub fn prune_expired(&mut self) {
        self.toasts.retain(|(_, created)| created.elapsed().as_secs() < 4);
        if let Some((_, created)) = &self.status_flash {
            if created.elapsed().as_secs() >= 4 {
                self.status_flash = None;
            }
        }
    }

    pub fn apply_event(&mut self, evt: UiEvent) {
        match evt {
            UiEvent::RoomJoined {
                room_name,
                password,
                local_node_id,
                shareable_ticket,
                relay_url,
            } => {
                self.is_joining = false;
                self.in_room = true;
                self.lobby_error = None;
                self.active_room_name = room_name.clone();
                self.active_room_password = password;
                self.local_node_id = local_node_id;
                self.shareable_ticket = shareable_ticket;
                self.relay_url = relay_url;
                self.chat_messages.push(ChatMessage {
                    id: format!("sys-join-{}", self.next_toast_id),
                    sender_id: "system".into(),
                    sender_name: "DisCrab".into(),
                    text: format!("Conectado a sala \"{room_name}\" via iroh QUIC P2P."),
                    timestamp_unix_ms: 0,
                    is_self: false,
                    attachment: None,
                });
                self.flash(format!("Conectado a sala \"{room_name}\""));
                self.anim.trigger_enter_room(self.active_drawer);
            }
            UiEvent::RoomLeft => {
                self.in_room = false;
                self.is_joining = false;
                self.overlay_open = false;
                self.overlay_closing = false;
                self.recording_overlay_hotkey = false;
                self.overlay_anim_t = 0.0;
                self.screen_broadcast_active = false;
                self.active_camera_streams.clear();
                self.streams.clear();
                self.popout_streams.clear();
                self.popout_fullscreen.clear();
                self.focused_stream_id = None;
                self.fullscreen_stream_id = None;
                self.window_fullscreen = false;
                self.peer_health.clear();
                self.peer_count = 0;
                self.chat_messages.clear();
                self.unread_chat_count = 0;
                self.anim.trigger_enter_lobby();
            }
            UiEvent::RoomError(err) => {
                self.is_joining = false;
                self.lobby_error = Some(err.clone());
                self.flash(err);
            }
            UiEvent::PeerConnected { nickname, .. } => {
                self.peer_count += 1;
                self.push_toast(nickname, true);
            }
            UiEvent::PeerDisconnected { nickname, .. } => {
                self.peer_count = self.peer_count.saturating_sub(1);
                self.push_toast(nickname, false);
            }
            UiEvent::StreamAdded {
                stream_id,
                descriptor,
                is_local,
            } => {
                if is_local && descriptor.wire_stream_id == 1 {
                    self.screen_broadcast_active = true;
                }
                let saved_color = self.config.get_color_settings(&stream_id);
                if let Some(existing) = self.streams.iter_mut().find(|s| s.stream_id == stream_id) {
                    existing.descriptor = descriptor;
                    existing.is_local = is_local;
                } else {
                    self.streams.push(StreamDisplayItem {
                        stream_id,
                        descriptor,
                        is_local,
                        view: StreamViewState::default(),
                        color: saved_color,
                        show_color_panel: false,
                    });
                }
            }
            UiEvent::StreamRemoved { stream_id } => {
                if stream_id == "local:1" {
                    self.screen_broadcast_active = false;
                }
                if let Some(wid) = stream_id
                    .strip_prefix("local:")
                    .and_then(|s| s.parse::<u16>().ok())
                {
                    self.active_camera_streams.retain(|_, v| *v != wid);
                }
                self.streams.retain(|s| s.stream_id != stream_id);
                self.popout_streams.remove(&stream_id);
                self.popout_fullscreen.remove(&stream_id);
                if self.focused_stream_id.as_ref() == Some(&stream_id) {
                    self.focused_stream_id = None;
                }
                if self.fullscreen_stream_id.as_ref() == Some(&stream_id) {
                    self.fullscreen_stream_id = None;
                    self.window_fullscreen = false;
                }
            }
            UiEvent::CameraBroadcastState {
                device_index,
                wire_stream_id,
            } => {
                if let Some(wid) = wire_stream_id {
                    self.active_camera_streams.insert(device_index, wid);
                } else {
                    self.active_camera_streams.remove(&device_index);
                }
            }
            UiEvent::ChatReceived(msg) => {
                if !msg.is_self && msg.sender_id != "system" && self.active_drawer != ActiveDrawer::Chat
                {
                    self.unread_chat_count += 1;
                }
                self.chat_messages.push(msg);
                if self.chat_messages.len() > 250 {
                    self.chat_messages.remove(0);
                }
            }
            UiEvent::PeerHealthUpdated(list) => {
                self.peer_count = list.len();
                self.peer_health = list;
            }
            UiEvent::DevicesRefreshed {
                windows,
                displays,
                cameras,
                audio_inputs,
            } => {
                self.windows = windows;
                self.displays = displays;
                self.cameras = cameras;
                self.audio_inputs = audio_inputs;
            }
            UiEvent::EncoderInfoUpdated {
                encoder_label,
                target_bitrate_kbps,
            } => {
                self.encoder_label = encoder_label;
                self.target_bitrate_kbps = target_bitrate_kbps;
            }
            UiEvent::MemoryUsageUpdated(mb) => {
                self.memory_mb = mb;
            }
            UiEvent::AntiBlackScreenStatus {
                active,
                target_title,
            } => {
                self.anti_black_screen_active = active;
                self.anti_black_screen_target = target_title;
            }
            UiEvent::UpdateCheckResult(res) => {
                self.update_checking = false;
                match res {
                    Ok(info) => {
                        self.update_error = None;
                        self.update_info = Some(info);
                    }
                    Err(e) => {
                        self.update_error = Some(e);
                    }
                }
            }
            UiEvent::UpdateProgress(progress) => {
                self.update_progress = Some(progress);
            }
            UiEvent::ExternalInviteReceived(raw) => {
                self.ticket_input = raw;
                if self.lobby_tab != LobbyTab::DirectTicket {
                    self.lobby_tab = LobbyTab::DirectTicket;
                    self.anim.trigger_lobby_tab();
                }
                self.flash("Convite recebido via link discrab://");
            }
            UiEvent::ShowToast { nickname, joined } => {
                self.push_toast(nickname, joined);
            }
            UiEvent::FlashMessage(msg) => {
                self.flash(msg);
            }
            UiEvent::OverlayHotkeyPressed {
                foreground_window,
                backdrop,
            } => {
                if !self.overlay_open {
                    self.overlay_open = true;
                    self.overlay_closing = false;
                    self.overlay_anim_t = 0.0;
                    self.overlay_anim_last_tick = Instant::now();
                    if foreground_window.is_some() {
                        self.overlay_foreground_window = foreground_window;
                    }
                    self.overlay_monitor_rect = backdrop.as_ref().map(|b| b.monitor_rect);
                    self.overlay_backdrop_pending = backdrop;
                } else if self.overlay_closing {
                    // Interrupted fade-out: smoothly animate back in
                    self.overlay_closing = false;
                    self.overlay_anim_last_tick = Instant::now();
                } else {
                    // Smooth fade-out back to the game
                    self.overlay_closing = true;
                    self.overlay_anim_last_tick = Instant::now();
                }
            }
        }
    }
}
