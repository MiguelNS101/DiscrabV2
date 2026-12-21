use serde::{Deserialize, Serialize};

/// Ajustes de cor e correção de faixa HDMI executados em tempo real no shader WGSL da GPU.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VideoColorSettings {
    /// 50.0 a 200.0 (100.0 = padrão)
    pub brightness: f32,
    /// 50.0 a 200.0 (100.0 = padrão)
    pub contrast: f32,
    /// 0.0 a 200.0 (100.0 = padrão)
    pub saturation: f32,
    /// 0.50 a 2.40 (1.00 = padrão; > 1 levanta sombras sem estourar brancos)
    pub gamma: f32,
    /// -50.0 a 50.0 (0.0 = neutro)
    pub warmth: f32,
    /// Corrige placas HDMI USB com faixa RGB Limited (16-235) esmagada
    pub hdmi_range_fix: bool,
}

impl Default for VideoColorSettings {
    fn default() -> Self {
        Self {
            brightness: 100.0,
            contrast: 100.0,
            saturation: 100.0,
            gamma: 1.0,
            warmth: 0.0,
            hdmi_range_fix: false,
        }
    }
}

impl VideoColorSettings {
    pub fn clamped(self) -> Self {
        Self {
            brightness: self.brightness.clamp(50.0, 200.0),
            contrast: self.contrast.clamp(50.0, 200.0),
            saturation: self.saturation.clamp(0.0, 200.0),
            gamma: self.gamma.clamp(0.5, 2.4),
            warmth: self.warmth.clamp(-50.0, 50.0),
            hdmi_range_fix: self.hdmi_range_fix,
        }
    }

    pub fn is_default(&self) -> bool {
        (self.brightness - 100.0).abs() < 0.5
            && (self.contrast - 100.0).abs() < 0.5
            && (self.saturation - 100.0).abs() < 0.5
            && (self.gamma - 1.0).abs() < 0.015
            && self.warmth.abs() < 0.5
            && !self.hdmi_range_fix
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VideoColorPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub short_label: &'static str,
    pub description: &'static str,
    pub settings: VideoColorSettings,
}

pub const VIDEO_COLOR_PRESETS: &[VideoColorPreset] = &[
    VideoColorPreset {
        id: "default",
        label: "Padrão (Original)",
        short_label: "Padrão",
        description: "Sem filtros — entrega o sinal bruto da fonte com zero alteração.",
        settings: VideoColorSettings {
            brightness: 100.0,
            contrast: 100.0,
            saturation: 100.0,
            gamma: 1.0,
            warmth: 0.0,
            hdmi_range_fix: false,
        },
    },
    VideoColorPreset {
        id: "hdmi_dark",
        label: "HDMI Escuro (Placa)",
        short_label: "HDMI Escuro",
        description: "Corrige placas de captura HDMI escuras (faixa RGB 16-235 + gama de sombras).",
        settings: VideoColorSettings {
            brightness: 108.0,
            contrast: 104.0,
            saturation: 112.0,
            gamma: 1.38,
            warmth: 0.0,
            hdmi_range_fix: true,
        },
    },
    VideoColorPreset {
        id: "lift_shadows",
        label: "Clarear Sombras",
        short_label: "Sombras+",
        description: "Levanta áreas escuras e meios-tons sem estourar os brancos da tela.",
        settings: VideoColorSettings {
            brightness: 104.0,
            contrast: 100.0,
            saturation: 106.0,
            gamma: 1.55,
            warmth: 0.0,
            hdmi_range_fix: false,
        },
    },
    VideoColorPreset {
        id: "vivid",
        label: "Cores Vivas",
        short_label: "Vivas",
        description: "Mais saturação e contraste para jogos ou webcams lavadas.",
        settings: VideoColorSettings {
            brightness: 103.0,
            contrast: 112.0,
            saturation: 132.0,
            gamma: 1.12,
            warmth: 4.0,
            hdmi_range_fix: false,
        },
    },
    VideoColorPreset {
        id: "night_cam",
        label: "Câmera Noturna",
        short_label: "Noturna",
        description: "Ilumina ambientes escuros para webcam sem lavar o preto.",
        settings: VideoColorSettings {
            brightness: 120.0,
            contrast: 106.0,
            saturation: 108.0,
            gamma: 1.48,
            warmth: 5.0,
            hdmi_range_fix: false,
        },
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_and_clamping() {
        let def = VideoColorSettings::default();
        assert!(def.is_default());

        let wild = VideoColorSettings {
            brightness: 999.0,
            contrast: -20.0,
            saturation: 300.0,
            gamma: 0.1,
            warmth: 90.0,
            hdmi_range_fix: true,
        }
        .clamped();

        assert_eq!(wild.brightness, 200.0);
        assert_eq!(wild.contrast, 50.0);
        assert_eq!(wild.saturation, 200.0);
        assert_eq!(wild.gamma, 0.5);
        assert_eq!(wild.warmth, 50.0);
        assert!(!wild.is_default());
    }
}
