use crate::bandwidth::NetworkBandwidthProfile;
use crate::color::VideoColorSettings;
use crate::room::SavedRoom;
use crate::theme::ThemeConfig;
use crate::types::{AudioSourceMode, OverlayHotkey, StreamFps, StreamResolution};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// Preferências persistentes do usuário salvas atomicamente em JSON local (`%APPDATA%\DisCrabV2\config.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UserConfig {
    pub nickname: String,
    pub last_room_name: String,
    pub last_room_password: String,
    pub saved_rooms: Vec<SavedRoom>,
    pub theme: ThemeConfig,
    pub resolution: StreamResolution,
    pub fps: StreamFps,
    pub audio_source_mode: AudioSourceMode,
    pub include_discord_audio: bool,
    pub overlay_hotkey: OverlayHotkey,
    pub network_profile: NetworkBandwidthProfile,
    pub anti_black_screen_enabled: bool,
    pub show_cursor_in_capture: bool,
    pub stream_volumes: HashMap<String, f32>,
    pub color_settings_by_key: HashMap<String, VideoColorSettings>,
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            nickname: "Jogador_1".to_string(),
            last_room_name: String::new(),
            last_room_password: String::new(),
            saved_rooms: Vec::new(),
            theme: ThemeConfig::default(),
            resolution: StreamResolution::P1080,
            fps: StreamFps::Fps60,
            audio_source_mode: AudioSourceMode::SelectedWindow,
            include_discord_audio: false,
            overlay_hotkey: OverlayHotkey::AltShiftD,
            network_profile: NetworkBandwidthProfile::Balanced,
            anti_black_screen_enabled: false,
            show_cursor_in_capture: true,
            stream_volumes: HashMap::new(),
            color_settings_by_key: HashMap::new(),
        }
    }
}

impl UserConfig {
    pub fn config_path() -> PathBuf {
        if let Some(dirs) = ProjectDirs::from("com", "DisCrab", "DisCrabV2") {
            let dir = dirs.config_dir();
            let _ = std::fs::create_dir_all(dir);
            return dir.join("config.json");
        }
        std::env::temp_dir().join("discrab-v2-config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = serde_json::from_str::<UserConfig>(&raw) {
                return parsed;
            }
        }
        Self::default()
    }

    /// Escrita atômica via arquivo temporário + rename para nunca corromper preferências em caso de queda de energia.
    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Falha ao criar diretório de configuração: {e}"))?;
        }
        let tmp = path.with_extension("json.tmp");
        let serialized = serde_json::to_string_pretty(self)
            .map_err(|e| format!("Falha ao serializar configuração: {e}"))?;
        std::fs::write(&tmp, serialized)
            .map_err(|e| format!("Falha ao gravar arquivo temporário de configuração: {e}"))?;
        let _ = std::fs::remove_file(&path);
        std::fs::rename(&tmp, &path)
            .or_else(|_| std::fs::copy(&tmp, &path).map(|_| ()))
            .map_err(|e| format!("Falha ao salvar config.json: {e}"))?;
        let _ = std::fs::remove_file(&tmp);
        Ok(())
    }

    pub fn upsert_saved_room(&mut self, room_name: &str, password: &str, now_unix: u64) {
        let norm = room_name.trim().to_lowercase();
        if norm.is_empty() {
            return;
        }
        self.saved_rooms
            .retain(|r| r.room_name.to_lowercase() != norm);
        self.saved_rooms.insert(
            0,
            SavedRoom {
                room_name: norm,
                password: password.trim().to_string(),
                last_used_unix: now_unix,
            },
        );
        self.saved_rooms.truncate(8);
    }

    pub fn get_color_settings(&self, key: &str) -> VideoColorSettings {
        self.color_settings_by_key
            .get(key)
            .copied()
            .unwrap_or_default()
            .clamped()
    }

    pub fn set_color_settings(&mut self, key: &str, settings: VideoColorSettings) {
        let clean = settings.clamped();
        if clean.is_default() {
            self.color_settings_by_key.remove(key);
        } else {
            self.color_settings_by_key.insert(key.to_string(), clean);
        }
    }
}
