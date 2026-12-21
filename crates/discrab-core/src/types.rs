use serde::{Deserialize, Serialize};

/// Categoria automática de janelas abertas no PC para facilitar seleção rápida.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WindowCategory {
    Game,
    Browser,
    Chat,
    Media,
    Other,
}

impl WindowCategory {
    pub fn classify(process_name: &str, title: &str) -> Self {
        let p = process_name.to_lowercase();
        let t = title.to_lowercase();

        if p.contains("discord") || p.contains("teamspeak") || p.contains("telegram") || p.contains("whatsapp") {
            return Self::Chat;
        }
        if p.contains("chrome")
            || p.contains("msedge")
            || p.contains("firefox")
            || p.contains("brave")
            || p.contains("opera")
            || p.contains("vivaldi")
        {
            return Self::Browser;
        }
        if p.contains("spotify")
            || p.contains("vlc")
            || p.contains("mpv")
            || p.contains("mpc-")
            || p.contains("obs")
        {
            return Self::Media;
        }
        if p.contains("cs2")
            || p.contains("valorant")
            || p.contains("eldenring")
            || p.contains("cyberpunk")
            || p.contains("gta")
            || p.contains("minecraft")
            || p.contains("league")
            || p.contains("dota")
            || p.contains("fortnite")
            || p.contains("apex")
            || p.contains("overwatch")
            || p.contains("helldivers")
            || p.contains("rustclient")
            || p.contains("steam")
            || t.contains("direct3d")
            || t.contains("vulkan")
        {
            return Self::Game;
        }
        Self::Other
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Game => "Jogo",
            Self::Browser => "Navegador",
            Self::Chat => "Chat",
            Self::Media => "Mídia",
            Self::Other => "App",
        }
    }
}

/// Metadados de uma janela aberta no desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowItem {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub process_name: String,
    pub category: WindowCategory,
}

/// Retorna `true` se o nome do executável pertencer ao Discord (Desktop, PTB, Canary ou Development).
pub fn is_discord_process(process_name: &str) -> bool {
    let lower = process_name.trim().to_lowercase();
    lower == "discord.exe"
        || lower == "discordptb.exe"
        || lower == "discordcanary.exe"
        || lower == "discorddevelopment.exe"
        || lower.contains("discord")
}

impl WindowItem {
    pub fn is_discord(&self) -> bool {
        is_discord_process(&self.process_name)
    }
}

/// Modo de roteamento do áudio WASAPI / Loopback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AudioSourceMode {
    /// Captura apenas o processo da janela transmitida.
    #[default]
    SelectedWindow,
    /// Captura um ou mais processos específicos escolhidos manualmente.
    OtherWindow,
    /// Captura todo o áudio do PC excluindo automaticamente o Discord.
    AllExceptDiscord,
}

impl AudioSourceMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::SelectedWindow => "Somente a janela transmitida",
            Self::OtherWindow => "Outro app/processo específico",
            Self::AllExceptDiscord => "PC inteiro (excluindo Discord)",
        }
    }
}

/// Resolução alvo de transmissão.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StreamResolution {
    P720,
    #[default]
    P1080,
    P1440,
}

impl StreamResolution {
    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::P720 => (1280, 720),
            Self::P1080 => (1920, 1080),
            Self::P1440 => (2560, 1440),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::P720 => "720p",
            Self::P1080 => "1080p",
            Self::P1440 => "1440p",
        }
    }
}

/// Taxa de quadros alvo de transmissão.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StreamFps {
    Fps30,
    #[default]
    Fps60,
}

impl StreamFps {
    pub fn value(&self) -> u32 {
        match self {
            Self::Fps30 => 30,
            Self::Fps60 => 60,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Fps30 => "30fps",
            Self::Fps60 => "60fps",
        }
    }
}

/// Tipo de fonte de vídeo transmitida.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamSourceKind {
    Screen,
    Window,
    Webcam,
    CaptureCard,
}

impl StreamSourceKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Screen => "Tela",
            Self::Window => "Janela",
            Self::Webcam => "Webcam",
            Self::CaptureCard => "Placa HDMI",
        }
    }
}

/// Combinação global de teclas (ou tecla única) para abrir/fechar o Modo Overlay por cima de jogos e apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OverlayHotkey {
    #[default]
    AltShiftD,
    CtrlShiftD,
    ShiftF1,
    AltO,
    Custom {
        alt: bool,
        ctrl: bool,
        shift: bool,
        vk_code: u32,
    },
}

impl OverlayHotkey {
    pub const ALL: [OverlayHotkey; 4] = [
        OverlayHotkey::AltShiftD,
        OverlayHotkey::CtrlShiftD,
        OverlayHotkey::ShiftF1,
        OverlayHotkey::AltO,
    ];

    /// Normaliza um combo `(alt, ctrl, shift, vk_code)` para um preset conhecido ou `Custom`.
    pub fn from_vk(alt: bool, ctrl: bool, shift: bool, vk_code: u32) -> Self {
        match (alt, ctrl, shift, vk_code) {
            (true, false, true, 0x44) => Self::AltShiftD,
            (false, true, true, 0x44) => Self::CtrlShiftD,
            (false, false, true, 0x70) => Self::ShiftF1,
            (true, false, false, 0x4F) => Self::AltO,
            _ => Self::Custom {
                alt,
                ctrl,
                shift,
                vk_code,
            },
        }
    }

    pub fn vk_name(vk: u32) -> String {
        match vk {
            0x41..=0x5A => ((vk as u8) as char).to_string(),
            0x30..=0x39 => ((vk as u8) as char).to_string(),
            0x70..=0x87 => format!("F{}", vk - 0x6F),
            0x60..=0x69 => format!("Num {}", vk - 0x60),
            0x08 => "Backspace".into(),
            0x09 => "Tab".into(),
            0x0D => "Enter".into(),
            0x13 => "Pause".into(),
            0x14 => "CapsLock".into(),
            0x20 => "Space".into(),
            0x21 => "PageUp".into(),
            0x22 => "PageDown".into(),
            0x23 => "End".into(),
            0x24 => "Home".into(),
            0x25 => "Left".into(),
            0x26 => "Up".into(),
            0x27 => "Right".into(),
            0x28 => "Down".into(),
            0x2C => "PrintScreen".into(),
            0x2D => "Insert".into(),
            0x2E => "Delete".into(),
            0xBA => ";".into(),
            0xBB => "=".into(),
            0xBC => ",".into(),
            0xBD => "-".into(),
            0xBE => ".".into(),
            0xBF => "/".into(),
            0xC0 => "`".into(),
            0xDB => "[".into(),
            0xDC => "\\".into(),
            0xDD => "]".into(),
            0xDE => "'".into(),
            _ => format!("Key(0x{vk:02X})"),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::AltShiftD => "Alt + Shift + D".into(),
            Self::CtrlShiftD => "Ctrl + Shift + D".into(),
            Self::ShiftF1 => "Shift + F1".into(),
            Self::AltO => "Alt + O".into(),
            Self::Custom {
                alt,
                ctrl,
                shift,
                vk_code,
            } => {
                let mut parts: Vec<String> = Vec::with_capacity(4);
                if *ctrl {
                    parts.push("Ctrl".into());
                }
                if *alt {
                    parts.push("Alt".into());
                }
                if *shift {
                    parts.push("Shift".into());
                }
                parts.push(Self::vk_name(*vk_code));
                parts.join(" + ")
            }
        }
    }

    /// Retorna `(mod_alt, mod_ctrl, mod_shift, vk_code)` para registro global no Windows (`RegisterHotKey`).
    pub fn win32_key_spec(&self) -> (bool, bool, bool, u32) {
        match self {
            Self::AltShiftD => (true, false, true, 0x44),  // VK_D
            Self::CtrlShiftD => (false, true, true, 0x44), // VK_D
            Self::ShiftF1 => (false, false, true, 0x70),   // VK_F1
            Self::AltO => (true, false, false, 0x4F),      // VK_O
            Self::Custom {
                alt,
                ctrl,
                shift,
                vk_code,
            } => (*alt, *ctrl, *shift, *vk_code),
        }
    }
}

/// Snapshot borrado (Gaussian blur) do monitor ativo capturado no instante em que o Overlay é aberto.
#[derive(Debug, Clone)]
pub struct OverlayBackdropSnapshot {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// `[left, top, width, height]` em pixels físicos do monitor ativo (`rcMonitor`).
    pub monitor_rect: [i32; 4],
}

/// Identificador estável de uma stream dentro da sessão (combinado com peer_id).
pub type StreamId = String;

/// Descritor de uma stream ativa (local ou remota) exibida na grade ou em Pop-Out.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamDescriptor {
    pub id: StreamId,
    pub owner_peer_id: String,
    pub owner_nickname: String,
    pub title: String,
    pub kind: StreamSourceKind,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub has_audio: bool,
    pub is_local: bool,
    pub isolated_audio: bool,
    pub process_name: Option<String>,
    /// Identificador numérico compacto de 16 bits usado no cabeçalho dos datagrams QUIC.
    pub wire_stream_id: u16,
}

/// Estado individual de visualização de um player.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamViewState {
    pub volume: f32,
    pub muted: bool,
    pub paused: bool,
    pub mirrored: bool,
    pub detached_popout: bool,
    pub always_on_top: bool,
}

impl Default for StreamViewState {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
            paused: false,
            mirrored: false,
            detached_popout: false,
            always_on_top: false,
        }
    }
}

/// Modo de conexão ativo com um peer via iroh.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PeerPathKind {
    #[default]
    Connecting,
    DirectUdp,
    Relay,
}

impl PeerPathKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Connecting => "Conectando",
            Self::DirectUdp => "P2P Direto (UDP)",
            Self::Relay => "Iroh Relay",
        }
    }
}

/// Métricas de saúde em tempo real por peer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerHealth {
    pub peer_id: String,
    pub nickname: String,
    pub path: PeerPathKind,
    pub rtt_ms: u32,
    pub tx_kbps: u32,
    pub rx_kbps: u32,
    pub packet_loss_pct: f32,
    pub active_streams: usize,
    pub authenticated: bool,
}

/// Anexo de arquivo ou imagem no Chat P2P.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatAttachment {
    pub file_id: String,
    pub name: String,
    pub mime: String,
    pub size_bytes: u64,
    pub is_image: bool,
    /// Bytes em memória para imagens pequenas (preview) ou caminho em disco após recepção.
    pub local_path: Option<String>,
    pub inline_bytes: Option<Vec<u8>>,
    pub transfer_progress: f32,
}

/// Mensagem do Chat P2P.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub text: String,
    pub timestamp_unix_ms: u64,
    pub is_self: bool,
    pub attachment: Option<ChatAttachment>,
}

/// Evento discreto de entrada/saída de amigos (Toast).
#[derive(Debug, Clone)]
pub struct PresenceToast {
    pub id: u64,
    pub nickname: String,
    pub joined: bool,
    pub created_at_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_overlay_hotkey_formats_and_roundtrips_json() {
        let single = OverlayHotkey::from_vk(false, false, false, 0x77); // F8
        assert_eq!(single.label(), "F8");
        assert_eq!(single.win32_key_spec(), (false, false, false, 0x77));

        let combo = OverlayHotkey::from_vk(false, true, true, 0x58); // Ctrl+Shift+X
        assert_eq!(combo.label(), "Ctrl + Shift + X");
        let json = serde_json::to_string(&combo).unwrap();
        let decoded: OverlayHotkey = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, combo);

        // Legacy preset JSON remains 100% compatible
        let legacy: OverlayHotkey = serde_json::from_str("\"AltShiftD\"").unwrap();
        assert_eq!(legacy, OverlayHotkey::AltShiftD);
        assert_eq!(
            OverlayHotkey::from_vk(true, false, true, 0x44),
            OverlayHotkey::AltShiftD
        );
    }
}
