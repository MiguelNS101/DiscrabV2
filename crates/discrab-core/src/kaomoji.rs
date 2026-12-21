/// Catálogo embutido de Kaomojis populares (incluindo o mascote Kani / Caranguejo do DisCrab)
/// para o seletor rápido do Chat P2P sem depender de arquivos externos.
#[derive(Debug, Clone, Copy)]
pub struct KaomojiCategory {
    pub id: &'static str,
    pub label: &'static str,
    pub items: &'static [&'static str],
}

pub const KAOMOJI_CATEGORIES: &[KaomojiCategory] = &[
    KaomojiCategory {
        id: "kani",
        label: "DisCrab",
        items: &[
            "(V) (;,,;) (V)",
            "V(°,,,,°)V",
            "(\\/)(°,,,°)(\\/)",
            "🦀",
            "c(ˊᗜˋ*c)",
            "\\(°∀°)/",
        ],
    },
    KaomojiCategory {
        id: "smile",
        label: "Feliz",
        items: &[
            "(*^ω^*)",
            "(๑•ᴗ•๑)",
            "(●´ω｀●)",
            "(*ˊᗜˋ*)♡",
            "(｡˃ ᵕ ˂。)",
            "( ˶ˆ꒳ˆ˵ )",
            "(❁´ω`❁)",
            "\\(*ˊᗜˋ*)/",
            "(ﾉ◕ヮ◕)ﾉ*:･ﾟ✧",
            "(◠‿◠)",
        ],
    },
    KaomojiCategory {
        id: "hype",
        label: "Hype",
        items: &[
            "٩(ˊᗜˋ*)و",
            "┗(°0°)┛",
            "(ﾉ´ヮ`)ﾉ*: ･ﾟ",
            "☆*:.｡.o(≧▽≦)o.｡.:*☆",
            "ヽ(>∀<☆)ノ",
            "(ง •̀_•́)ง",
            "🔥",
            "⚡",
        ],
    },
    KaomojiCategory {
        id: "shock",
        label: "Choque",
        items: &[
            "(⊙_⊙;)",
            "(°ロ°) !",
            "Σ(°△°|||)",
            "(╯°□°)╯︵ ┻━┻",
            "┬─┬ノ( º _ ºノ)",
            "(；一_一)",
            "¯\\_(ツ)_/¯",
            "(¬_¬)",
        ],
    },
    KaomojiCategory {
        id: "sad",
        label: "Triste",
        items: &[
            "(╥﹏╥)",
            "(っ- ‸ – ς)",
            "(´；ω；`)",
            "(ಥ﹏ಥ)",
            "(｡•́︿•̀｡)",
            "(T_T)",
        ],
    },
    KaomojiCategory {
        id: "love",
        label: "GG / Love",
        items: &[
            "(♥ω♥*)",
            "(づ￣ ³￣)づ",
            "(つ≧▽≦)つ",
            "⊂(・▽・⊂)",
            "(๑˃̵ᴗ˂̵)و",
            "GG!",
        ],
    },
];
