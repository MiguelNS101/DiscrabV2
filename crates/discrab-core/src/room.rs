use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};

/// Credenciais de uma sala fixa salva localmente nos favoritos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedRoom {
    pub room_name: String,
    pub password: String,
    pub last_used_unix: u64,
}

/// Especificação de como entrar ou hospedar uma sala P2P no DisCrab V2 (via iroh).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoomJoinSpec {
    /// Sala Fixa: Nome + Senha derivam deterministicamente o TopicId do iroh-gossip e a chave HMAC.
    Fixed {
        room_name: String,
        password: String,
        /// Bootstrap opcional de nós (NodeId hex/z32) embutido em convite para descoberta instantânea.
        bootstrap_nodes: Vec<String>,
    },
    /// Convite Direto via Ticket Base64 URL-Safe contendo sala + senha + lista de bootstrap peers.
    Ticket(RoomInviteTicket),
}

/// Endereço completo de um peer embutido no ticket para conexão imediata via relay ou direto sem esperar DNS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketPeerAddr {
    pub node_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_addrs: Vec<String>,
}

/// Ticket compacto serializado em Base64 URL-Safe compartilhável via Discord/WhatsApp ou `discrab://join?...`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomInviteTicket {
    pub v: u8,
    pub room: String,
    pub pass: String,
    pub peers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peer_addrs: Vec<TicketPeerAddr>,
}

/// Chaves criptográficas derivadas deterministicamente de (room_name, password).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DerivedRoomKeys {
    pub normalized_name: String,
    /// TopicId de 32 bytes usado diretamente pelo `iroh-gossip`.
    pub gossip_topic_id: [u8; 32],
    /// Chave simétrica de 32 bytes para autenticação HMAC (BLAKE3 keyed hash) no handshake QUIC.
    pub auth_key: [u8; 32],
}

impl DerivedRoomKeys {
    pub fn derive(room_name: &str, password: &str) -> Self {
        let normalized_name = normalize_room_name(room_name);
        let pass = password.trim();

        let topic_input = format!("discrab-v2:gossip-topic:{}:{}", normalized_name, pass);
        let gossip_topic_id = *blake3::hash(topic_input.as_bytes()).as_bytes();

        let auth_input = format!("discrab-v2:room-auth-key:{}:{}", normalized_name, pass);
        let auth_key = *blake3::hash(auth_input.as_bytes()).as_bytes();

        Self {
            normalized_name,
            gossip_topic_id,
            auth_key,
        }
    }

    /// Tópico opaco (sem expor nome/senha da sala) usado na descoberta automática WAN para Salas Fixas.
    pub fn rendezvous_topic(&self) -> String {
        let mut hasher = blake3::Hasher::new_keyed(&self.auth_key);
        hasher.update(b"discrab-v2:wan-rendezvous:v1:");
        hasher.update(&self.gossip_topic_id);
        let digest = hasher.finalize();
        let hex_str = hex::encode(digest.as_bytes());
        format!("dcv2_{}", &hex_str[..32])
    }

    /// Gera um token de prova criptográfica para autenticar um peer no handshake sem transmitir a senha em texto puro.
    pub fn compute_auth_mac(&self, peer_node_id: &str, nonce: &[u8; 16]) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new_keyed(&self.auth_key);
        hasher.update(b"discrab-v2-handshake:");
        hasher.update(peer_node_id.as_bytes());
        hasher.update(nonce);
        *hasher.finalize().as_bytes()
    }

    pub fn verify_auth_mac(&self, peer_node_id: &str, nonce: &[u8; 16], mac: &[u8; 32]) -> bool {
        let expected = self.compute_auth_mac(peer_node_id, nonce);
        // Comparação em tempo constante
        let mut diff = 0u8;
        for (a, b) in expected.iter().zip(mac.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }
}

pub fn normalize_room_name(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// Codifica um `RoomInviteTicket` em string compacta Base64 URL-Safe.
pub fn encode_invite_ticket(ticket: &RoomInviteTicket) -> Result<String, String> {
    let json = serde_json::to_vec(ticket).map_err(|e| format!("Falha ao serializar ticket: {e}"))?;
    Ok(format!("DC2_{}", URL_SAFE_NO_PAD.encode(json)))
}

/// Decodifica um ticket `DC2_...` gerado pelo DisCrab V2.
pub fn decode_invite_ticket(raw: &str) -> Result<RoomInviteTicket, String> {
    let trimmed = raw.trim();
    let payload = trimmed
        .strip_prefix("DC2_")
        .ok_or_else(|| "Prefixo de ticket DisCrab V2 inválido (esperado DC2_).".to_string())?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|e| format!("Base64 de ticket inválido: {e}"))?;
    let ticket: RoomInviteTicket =
        serde_json::from_slice(&bytes).map_err(|e| format!("JSON de ticket corrompido: {e}"))?;
    if ticket.room.trim().is_empty() {
        return Err("Ticket sem nome de sala.".to_string());
    }
    Ok(ticket)
}

/// Formata um convite legível + deep-link `discrab://join?ticket=...` a partir de um ticket já codificado.
pub fn format_shareable_invite_from_ticket(
    room_name: &str,
    password: &str,
    encoded_ticket: &str,
) -> String {
    let room = normalize_room_name(room_name);
    let pass = password.trim();
    let ticket = encoded_ticket.trim();
    if ticket.starts_with("DC2_") {
        format!(
            "Sala: {} | Senha: {}\nAbrir no DisCrab V2: discrab://join?ticket={}",
            room, pass, ticket
        )
    } else {
        format!("Sala: {} | Senha: {}", room, pass)
    }
}

/// Formata um convite legível + deep-link `discrab://join?ticket=...` para colar no Discord/WhatsApp.
pub fn format_shareable_invite(room_name: &str, password: &str, bootstrap_peers: &[String]) -> String {
    let ticket = RoomInviteTicket {
        v: 2,
        room: normalize_room_name(room_name),
        pass: password.trim().to_string(),
        peers: bootstrap_peers.iter().take(4).cloned().collect(),
        peer_addrs: Vec::new(),
    };
    if let Ok(encoded) = encode_invite_ticket(&ticket) {
        format_shareable_invite_from_ticket(&ticket.room, &ticket.pass, &encoded)
    } else {
        format!("Sala: {} | Senha: {}", ticket.room, ticket.pass)
    }
}

/// Interpreta qualquer texto colado pelo usuário:
/// 1. Deep-link `discrab://join?ticket=DC2_...`
/// 2. Ticket direto `DC2_...`
/// 3. Texto humano `Sala: <nome> | Senha: <senha>`
pub fn parse_invite_text(raw: &str) -> Option<RoomJoinSpec> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }

    // 1. Procura parâmetro ticket=DC2_... em qualquer linha ou URL
    if let Some(pos) = text.find("ticket=") {
        let rest = &text[pos + 7..];
        let token = rest
            .split(|c: char| c.is_whitespace() || c == '&' || c == '#')
            .next()
            .unwrap_or("");
        if let Ok(ticket) = decode_invite_ticket(token) {
            return Some(RoomJoinSpec::Ticket(ticket));
        }
    }

    // 2. Ticket DC2_ puro
    if let Some(pos) = text.find("DC2_") {
        let rest = &text[pos..];
        let token = rest
            .split(|c: char| c.is_whitespace() || c == '&' || c == '#')
            .next()
            .unwrap_or("");
        if let Ok(ticket) = decode_invite_ticket(token) {
            return Some(RoomJoinSpec::Ticket(ticket));
        }
    }

    // 3. Texto "Sala: <nome> | Senha: <senha>"
    for line in text.lines() {
        let lower = line.to_lowercase();
        if let (Some(sala_idx), Some(pipe_idx)) = (lower.find("sala:"), line.find('|')) {
            if pipe_idx > sala_idx {
                let room_part = line[sala_idx + 5..pipe_idx].trim();
                let after_pipe = &line[pipe_idx + 1..];
                let after_lower = after_pipe.to_lowercase();
                if let Some(senha_idx) = after_lower.find("senha:") {
                    let pass_raw = after_pipe[senha_idx + 6..].trim();
                    let pass_clean = pass_raw
                        .split("discrab://")
                        .next()
                        .unwrap_or(pass_raw)
                        .trim();
                    if !room_part.is_empty() {
                        return Some(RoomJoinSpec::Fixed {
                            room_name: normalize_room_name(room_part),
                            password: pass_clean.to_string(),
                            bootstrap_nodes: Vec::new(),
                        });
                    }
                }
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_room_key_derivation_and_hmac_verification() {
        let keys_a = DerivedRoomKeys::derive("Sala-Dos-Amigos", "segredo123");
        let keys_b = DerivedRoomKeys::derive("  sala-dos-amigos ", "segredo123");
        let keys_wrong = DerivedRoomKeys::derive("sala-dos-amigos", "errada");

        assert_eq!(keys_a.gossip_topic_id, keys_b.gossip_topic_id);
        assert_ne!(keys_a.gossip_topic_id, keys_wrong.gossip_topic_id);
        assert_eq!(keys_a.rendezvous_topic(), keys_b.rendezvous_topic());
        assert_ne!(keys_a.rendezvous_topic(), keys_wrong.rendezvous_topic());
        assert!(keys_a.rendezvous_topic().starts_with("dcv2_"));

        let nonce = [7u8; 16];
        let mac = keys_a.compute_auth_mac("node_abc123", &nonce);
        assert!(keys_b.verify_auth_mac("node_abc123", &nonce, &mac));
        assert!(!keys_wrong.verify_auth_mac("node_abc123", &nonce, &mac));
        assert!(!keys_b.verify_auth_mac("outro_node", &nonce, &mac));
    }

    #[test]
    fn test_invite_ticket_roundtrip_and_parser() {
        let share = format_shareable_invite(
            "WatchParty",
            "pipoca99",
            &["abcd1234nodeid".to_string()],
        );
        let parsed = parse_invite_text(&share).expect("Deve reconhecer convite gerado");
        match parsed {
            RoomJoinSpec::Ticket(t) => {
                assert_eq!(t.room, "watchparty");
                assert_eq!(t.pass, "pipoca99");
                assert_eq!(t.peers, vec!["abcd1234nodeid"]);
                assert!(t.peer_addrs.is_empty());
            }
            _ => panic!("Esperava RoomJoinSpec::Ticket"),
        }

        let rich_ticket = RoomInviteTicket {
            v: 2,
            room: "watchparty".to_string(),
            pass: "pipoca99".to_string(),
            peers: vec!["abcd1234nodeid".to_string()],
            peer_addrs: vec![TicketPeerAddr {
                node_id: "abcd1234nodeid".to_string(),
                relay_url: Some("https://use1-1.relay.iroh.network.".to_string()),
                direct_addrs: vec!["192.168.0.10:12345".to_string()],
            }],
        };
        let encoded_rich = encode_invite_ticket(&rich_ticket).unwrap();
        let formatted_rich =
            format_shareable_invite_from_ticket("WatchParty", "pipoca99", &encoded_rich);
        match parse_invite_text(&formatted_rich).unwrap() {
            RoomJoinSpec::Ticket(t) => {
                assert_eq!(t.peer_addrs.len(), 1);
                assert_eq!(
                    t.peer_addrs[0].relay_url.as_deref(),
                    Some("https://use1-1.relay.iroh.network.")
                );
            }
            _ => panic!("Esperava RoomJoinSpec::Ticket"),
        }

        let plain = parse_invite_text("Sala: NoiteDoCS | Senha: rushB").unwrap();
        match plain {
            RoomJoinSpec::Fixed {
                room_name,
                password,
                ..
            } => {
                assert_eq!(room_name, "noitedocs");
                assert_eq!(password, "rushB");
            }
            _ => panic!("Esperava RoomJoinSpec::Fixed"),
        }
    }
}
