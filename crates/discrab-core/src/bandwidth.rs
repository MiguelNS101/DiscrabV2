use crate::types::{StreamFps, StreamResolution};
use serde::{Deserialize, Serialize};

/// Perfil de proteção de ping em jogos (Anti-Bufferbloat & Divisão Inteligente de Upload).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NetworkBandwidthProfile {
    /// Teto total 10 Mbps — prioriza ping do jogo acima do bitrate do vídeo.
    GamingAntiLag,
    /// Teto total 18 Mbps — 1080p60 fluido sem saturar fila do roteador com vários amigos.
    #[default]
    Balanced,
    /// Teto total 45 Mbps — qualidade máxima para fibra simétrica ou LAN.
    LanMax,
}

impl NetworkBandwidthProfile {
    pub fn label(&self) -> &'static str {
        match self {
            Self::GamingAntiLag => "Anti-Ping",
            Self::Balanced => "Fluido 18M",
            Self::LanMax => "Máxima",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::GamingAntiLag => "Teto total 10 Mbps · Prioriza ping dos jogos no Wi-Fi/upload menor.",
            Self::Balanced => "Teto total 18 Mbps · 1080p60 nítido sem engasgar GPU nem roteador.",
            Self::LanMax => "Teto total 45 Mbps · Qualidade máxima para fibra simétrica ou LAN.",
        }
    }

    pub fn total_upload_cap_kbps(&self) -> u32 {
        match self {
            Self::GamingAntiLag => 10_000,
            Self::Balanced => 18_000,
            Self::LanMax => 45_000,
        }
    }
}

/// Controlador dinâmico Anti-Ping: calcula o bitrate alvo de vídeo sem derrubar FPS nem mudar resolução.
#[derive(Debug, Clone)]
pub struct AntiPingController {
    pub profile: NetworkBandwidthProfile,
    pub throttling_active: bool,
    pub last_target_kbps: u32,
}

impl Default for AntiPingController {
    fn default() -> Self {
        Self {
            profile: NetworkBandwidthProfile::Balanced,
            throttling_active: false,
            last_target_kbps: 6_000,
        }
    }
}

impl AntiPingController {
    pub fn compute_video_bitrate_kbps(
        &mut self,
        resolution: StreamResolution,
        fps: StreamFps,
        active_watchers: usize,
        worst_rtt_ms: u32,
        max_loss_pct: f32,
    ) -> u32 {
        let base_cap = match (resolution, fps) {
            (StreamResolution::P720, StreamFps::Fps30) => 2_800,
            (StreamResolution::P720, StreamFps::Fps60) => 4_800,
            (StreamResolution::P1080, StreamFps::Fps30) => 5_000,
            (StreamResolution::P1080, StreamFps::Fps60) => 9_000,
            (StreamResolution::P1440, StreamFps::Fps30) => 9_500,
            (StreamResolution::P1440, StreamFps::Fps60) => 16_000,
        };

        let watchers = active_watchers.max(1) as u32;
        // Reserva 250 kbps por espectador para áudio Opus + controle/ACKs QUIC
        let total_cap = self.profile.total_upload_cap_kbps();
        let audio_reserve = watchers * 250;
        let available_video_total = total_cap.saturating_sub(audio_reserve).max(1_200);
        let per_watcher_budget = available_video_total / watchers;

        let mut target = base_cap.min(per_watcher_budget);

        // Redução suave caso RTT suba ou haja perda de pacotes (sinal de bufferbloat)
        let congestion_factor = if max_loss_pct > 5.0 || worst_rtt_ms > 180 {
            self.throttling_active = true;
            0.65
        } else if max_loss_pct > 2.0 || worst_rtt_ms > 120 {
            self.throttling_active = true;
            0.82
        } else {
            self.throttling_active = false;
            1.0
        };

        target = ((target as f32) * congestion_factor) as u32;
        let clamped = target.clamp(900, 25_000);
        self.last_target_kbps = clamped;
        clamped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_anti_ping_divides_upload_among_watchers() {
        let mut ctrl = AntiPingController {
            profile: NetworkBandwidthProfile::GamingAntiLag,
            ..Default::default()
        };
        let single = ctrl.compute_video_bitrate_kbps(StreamResolution::P1080, StreamFps::Fps60, 1, 25, 0.0);
        let four = ctrl.compute_video_bitrate_kbps(StreamResolution::P1080, StreamFps::Fps60, 4, 25, 0.0);
        assert!(four < single);
        assert!(four * 4 <= 10_000);

        let congested = ctrl.compute_video_bitrate_kbps(StreamResolution::P1080, StreamFps::Fps60, 1, 210, 6.0);
        assert!(ctrl.throttling_active);
        assert!(congested < single);
    }
}
