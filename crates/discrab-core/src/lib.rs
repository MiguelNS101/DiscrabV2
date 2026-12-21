//! DisCrab V2 Core — Modelos de domínio, criptografia de sala, temas, ajustes de cor GPU,
//! controle Anti-Ping e persistência local sem dependências de UI ou SO.

pub mod bandwidth;
pub mod color;
pub mod config;
pub mod kaomoji;
pub mod room;
pub mod theme;
pub mod types;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const FIXED_GITHUB_REPO: &str = "MiguelNS101/DiscrabV2";
pub const PROTOCOL_VERSION: u8 = 2;
pub const DISCRAB_ALPN: &[u8] = b"discrab/v2";
