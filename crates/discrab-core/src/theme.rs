use serde::{Deserialize, Serialize};

/// Configuração completa do tema visual nativo do DisCrab V2 (aplicado ao egui::Visuals).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThemeConfig {
    pub preset_id: String,
    pub bg_primary: [u8; 3],
    pub bg_surface: [u8; 3],
    pub bg_elevated: [u8; 3],
    pub accent_primary: [u8; 3],
    pub accent_secondary: [u8; 3],
    pub text_primary: [u8; 3],
    pub text_muted: [u8; 3],
    pub border_color: [u8; 3],
    pub card_radius: f32,
    pub button_radius: f32,
    pub ui_scale: f32,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        THEME_PRESETS[0].config()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePreset {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub bg_primary: [u8; 3],
    pub bg_surface: [u8; 3],
    pub bg_elevated: [u8; 3],
    pub accent_primary: [u8; 3],
    pub accent_secondary: [u8; 3],
    pub text_primary: [u8; 3],
    pub text_muted: [u8; 3],
    pub border_color: [u8; 3],
    pub card_radius: f32,
    pub button_radius: f32,
}

impl ThemePreset {
    pub fn config(&self) -> ThemeConfig {
        ThemeConfig {
            preset_id: self.id.to_string(),
            bg_primary: self.bg_primary,
            bg_surface: self.bg_surface,
            bg_elevated: self.bg_elevated,
            accent_primary: self.accent_primary,
            accent_secondary: self.accent_secondary,
            text_primary: self.text_primary,
            text_muted: self.text_muted,
            border_color: self.border_color,
            card_radius: self.card_radius,
            button_radius: self.button_radius,
            ui_scale: 1.0,
        }
    }
}

pub const THEME_PRESETS: &[ThemePreset] = &[
    ThemePreset {
        id: "cyber-cyan",
        name: "Cyberpunk Cyan (Padrão)",
        description: "Visual escuro com alto contraste em ciano elétrico e índigo.",
        bg_primary: [10, 10, 12],
        bg_surface: [18, 19, 24],
        bg_elevated: [9, 9, 11],
        accent_primary: [6, 182, 212],
        accent_secondary: [99, 102, 241],
        text_primary: [244, 244, 245],
        text_muted: [161, 161, 170],
        border_color: [39, 39, 42],
        card_radius: 10.0,
        button_radius: 7.0,
    },
    ThemePreset {
        id: "oled-pitch",
        name: "OLED Pitch Black",
        description: "Preto absoluto #000000 para monitores OLED com bordas minimalistas.",
        bg_primary: [0, 0, 0],
        bg_surface: [7, 7, 9],
        bg_elevated: [3, 3, 4],
        accent_primary: [34, 211, 238],
        accent_secondary: [16, 185, 129],
        text_primary: [255, 255, 255],
        text_muted: [113, 113, 122],
        border_color: [24, 24, 27],
        card_radius: 8.0,
        button_radius: 6.0,
    },
    ThemePreset {
        id: "crimson-gamer",
        name: "Crimson Esports",
        description: "Vermelho rubi agressivo com cantos angulares de alto impacto.",
        bg_primary: [12, 6, 8],
        bg_surface: [23, 11, 15],
        bg_elevated: [9, 4, 6],
        accent_primary: [244, 63, 94],
        accent_secondary: [249, 115, 22],
        text_primary: [255, 241, 242],
        text_muted: [253, 164, 175],
        border_color: [63, 21, 33],
        card_radius: 4.0,
        button_radius: 4.0,
    },
    ThemePreset {
        id: "emerald-matrix",
        name: "Emerald Terminal",
        description: "Estética técnica de baixa latência em verde esmeralda.",
        bg_primary: [4, 11, 8],
        bg_surface: [8, 22, 16],
        bg_elevated: [3, 8, 6],
        accent_primary: [16, 185, 129],
        accent_secondary: [6, 182, 212],
        text_primary: [236, 253, 245],
        text_muted: [110, 231, 183],
        border_color: [19, 56, 41],
        card_radius: 6.0,
        button_radius: 4.0,
    },
    ThemePreset {
        id: "amethyst-glass",
        name: "Amethyst Synthwave",
        description: "Roxo profundo com cantos suaves e destaque magenta.",
        bg_primary: [11, 7, 22],
        bg_surface: [21, 13, 42],
        bg_elevated: [8, 5, 16],
        accent_primary: [168, 85, 247],
        accent_secondary: [236, 72, 153],
        text_primary: [250, 245, 255],
        text_muted: [192, 132, 252],
        border_color: [46, 26, 87],
        card_radius: 14.0,
        button_radius: 10.0,
    },
    ThemePreset {
        id: "nordic-slate",
        name: "Nordic Slate Studio",
        description: "Tons azul-ardósia inspirados em estúdios de broadcast.",
        bg_primary: [15, 23, 42],
        bg_surface: [30, 41, 59],
        bg_elevated: [9, 14, 26],
        accent_primary: [56, 189, 248],
        accent_secondary: [129, 140, 248],
        text_primary: [248, 250, 252],
        text_muted: [148, 163, 184],
        border_color: [51, 65, 85],
        card_radius: 9.0,
        button_radius: 7.0,
    },
];

pub fn find_preset(id: &str) -> &'static ThemePreset {
    THEME_PRESETS
        .iter()
        .find(|p| p.id == id)
        .unwrap_or(&THEME_PRESETS[0])
}

pub fn next_preset_id(current_id: &str) -> &'static str {
    let idx = THEME_PRESETS
        .iter()
        .position(|p| p.id == current_id)
        .unwrap_or(0);
    THEME_PRESETS[(idx + 1) % THEME_PRESETS.len()].id
}
