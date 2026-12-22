//! Zero-server WAN + LAN automatic peer discovery for DisCrab V2 fixed rooms.
//!
//! Layers:
//! 1. **LAN / Localhost UDP Broadcast** (`44777..=44780`): discovers peers on the same Wi-Fi/LAN
//!    or multiple instances on the same PC in <100ms, even completely offline.
//! 2. **Dual WAN HTTPS Rendezvous** (`https://ntfy.envs.net` + `https://ntfy.sh` on port 443 TLS
//!    via opaque BLAKE3-derived topic): discovers peers across the internet / CGNAT / different ISPs
//!    using only Room Name + Password — zero manual ticket sharing required.
//!    - Dual endpoints provide automatic failover if one provider rate-limits or is blocked.
//!    - Uses server-side relative windows (`?since=15m`) so client PC clock skew never drops beacons.
//!    - Respectful 3-minute publish cadence + strict 429 backoff (never hammers on error).
//!    - Every beacon is authenticated with BLAKE3 keyed MAC (`auth_key`), so raw room names and
//!      passwords never leave the client and forged beacons are rejected.

use crate::protocol::GossipBeacon;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use discrab_core::room::DerivedRoomKeys;
use discrab_core::PROTOCOL_VERSION;
use futures_lite::StreamExt;
use iroh::{Endpoint, NodeAddr, NodeId, RelayUrl};
use rand::RngCore;
use serde::Deserialize;
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

const LAN_MAGIC: [u8; 4] = *b"DC2L";
const LAN_PORTS: [u16; 4] = [44777, 44778, 44779, 44780];
const TEXT_BEACON_PREFIX: &str = "DCB2_";
/// Primary + backup zero-auth HTTPS rendezvous endpoints.
/// `ntfy.envs.net` allows 17,280 msgs/day; `ntfy.sh` serves as secondary redundancy (250 msgs/day).
const DEFAULT_RENDEZVOUS_URLS: [&str; 2] = ["https://ntfy.envs.net", "https://ntfy.sh"];
const RENDEZVOUS_SINCE_WINDOW: &str = "15m";
const NORMAL_PUBLISH_INTERVAL: Duration = Duration::from_secs(180);
const RATE_LIMIT_BACKOFF: Duration = Duration::from_secs(300);
const ERROR_BACKOFF: Duration = Duration::from_secs(45);
const MAX_LINE_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
struct NtfyEnvelope {
    #[serde(default)]
    id: String,
    #[serde(default)]
    event: String,
    #[serde(default)]
    message: Option<String>,
}

/// Keeps up to 6 most useful direct addresses (skipping unspecified/link-local/multicast clutter
/// from WSL/Docker/Hyper-V adapters). Includes loopback for same-PC LAN discovery.
pub fn filter_useful_direct_addrs(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<String> {
    filter_direct_addrs_inner(addrs, true)
}

/// Same as `filter_useful_direct_addrs`, but strips loopback (`127.0.0.1` / `::1`) so WAN beacons
/// and shareable invite tickets never advertise useless localhost addresses to remote friends.
pub fn filter_wan_direct_addrs(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<String> {
    filter_direct_addrs_inner(addrs, false)
}

fn filter_direct_addrs_inner(
    addrs: impl IntoIterator<Item = SocketAddr>,
    include_loopback: bool,
) -> Vec<String> {
    let mut ipv4_lan: Vec<SocketAddr> = Vec::new();
    let mut ipv6_global: Vec<SocketAddr> = Vec::new();
    let mut loopback: Vec<SocketAddr> = Vec::new();

    for addr in addrs {
        if addr.port() == 0 {
            continue;
        }
        match addr.ip() {
            IpAddr::V4(ip) => {
                if ip.is_unspecified()
                    || ip.is_multicast()
                    || ip.is_link_local()
                    || ip.is_broadcast()
                {
                    continue;
                }
                if ip.is_loopback() {
                    if include_loopback {
                        loopback.push(addr);
                    }
                } else {
                    ipv4_lan.push(addr);
                }
            }
            IpAddr::V6(ip) => {
                if ip.is_unspecified() || ip.is_multicast() {
                    continue;
                }
                // Skip IPv6 link-local (fe80::/10)
                if (ip.segments()[0] & 0xffc0) == 0xfe80 {
                    continue;
                }
                if ip.is_loopback() {
                    if include_loopback {
                        loopback.push(addr);
                    }
                } else {
                    ipv6_global.push(addr);
                }
            }
        }
    }

    let mut out = Vec::with_capacity(6);
    for addr in ipv4_lan
        .into_iter()
        .chain(ipv6_global.into_iter())
        .chain(loopback.into_iter())
    {
        let s = addr.to_string();
        if !out.contains(&s) {
            out.push(s);
            if out.len() >= 6 {
                break;
            }
        }
    }
    out
}

pub fn build_signed_beacon(
    node_id: &str,
    nickname: &str,
    relay_url: Option<String>,
    direct_addrs: Vec<String>,
    keys: &DerivedRoomKeys,
) -> GossipBeacon {
    let mut nonce = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut nonce);
    let auth_mac = keys.compute_auth_mac(node_id, &nonce);
    GossipBeacon {
        protocol_version: PROTOCOL_VERSION,
        node_id: node_id.to_string(),
        nickname: nickname.to_string(),
        relay_url,
        direct_addrs,
        nonce,
        auth_mac,
    }
}

pub fn encode_text_beacon(beacon: &GossipBeacon) -> Option<String> {
    let bytes = postcard::to_allocvec(beacon).ok()?;
    Some(format!(
        "{}{}",
        TEXT_BEACON_PREFIX,
        URL_SAFE_NO_PAD.encode(bytes)
    ))
}

pub fn decode_and_verify_text_beacon(
    raw: &str,
    local_node_id: &str,
    keys: &DerivedRoomKeys,
) -> Option<NodeAddr> {
    let payload = raw.trim().strip_prefix(TEXT_BEACON_PREFIX)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).ok()?;
    let beacon = postcard::from_bytes::<GossipBeacon>(&bytes).ok()?;
    verify_beacon_to_node_addr(&beacon, local_node_id, keys)
}

pub fn encode_lan_packet(beacon: &GossipBeacon, keys: &DerivedRoomKeys) -> Option<Vec<u8>> {
    let body = postcard::to_allocvec(beacon).ok()?;
    let mut pkt = Vec::with_capacity(12 + body.len());
    pkt.extend_from_slice(&LAN_MAGIC);
    pkt.extend_from_slice(&keys.gossip_topic_id[..8]);
    pkt.extend_from_slice(&body);
    Some(pkt)
}

pub fn decode_and_verify_lan_packet(
    packet: &[u8],
    local_node_id: &str,
    keys: &DerivedRoomKeys,
) -> Option<NodeAddr> {
    if packet.len() <= 12 {
        return None;
    }
    if packet[0..4] != LAN_MAGIC {
        return None;
    }
    if packet[4..12] != keys.gossip_topic_id[..8] {
        return None;
    }
    let beacon = postcard::from_bytes::<GossipBeacon>(&packet[12..]).ok()?;
    verify_beacon_to_node_addr(&beacon, local_node_id, keys)
}

pub fn verify_beacon_to_node_addr(
    beacon: &GossipBeacon,
    local_node_id: &str,
    keys: &DerivedRoomKeys,
) -> Option<NodeAddr> {
    if beacon.protocol_version != PROTOCOL_VERSION {
        return None;
    }
    if beacon.node_id.is_empty() || beacon.node_id == local_node_id {
        return None;
    }
    if !keys.verify_auth_mac(&beacon.node_id, &beacon.nonce, &beacon.auth_mac) {
        return None;
    }
    parse_node_addr(
        &beacon.node_id,
        beacon.relay_url.as_deref(),
        &beacon.direct_addrs,
    )
}

pub fn parse_node_addr(
    node_id_str: &str,
    relay_url: Option<&str>,
    direct_addrs: &[String],
) -> Option<NodeAddr> {
    let node_id = NodeId::from_str(node_id_str.trim()).ok()?;
    let mut addr = NodeAddr::new(node_id);
    if let Some(relay_str) = relay_url {
        if let Ok(url) = RelayUrl::from_str(relay_str.trim()) {
            addr = addr.with_relay_url(url);
        }
    }
    let parsed_addrs: Vec<SocketAddr> = direct_addrs
        .iter()
        .filter_map(|s| SocketAddr::from_str(s.trim()).ok())
        .collect();
    if !parsed_addrs.is_empty() {
        addr = addr.with_direct_addresses(parsed_addrs);
    }
    Some(addr)
}

fn resolve_rendezvous_urls() -> Vec<String> {
    if let Ok(raw) = std::env::var("DISCRAB_RENDEZVOUS_URL") {
        let custom: Vec<String> = raw
            .split(',')
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if !custom.is_empty() {
            return custom;
        }
    }
    DEFAULT_RENDEZVOUS_URLS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// Spawns automatic LAN UDP + dual WAN HTTPS rendezvous discovery tasks for the active room.
pub fn spawn_room_discovery_tasks(
    endpoint: Endpoint,
    nickname: String,
    keys: DerivedRoomKeys,
    discovered_tx: mpsc::UnboundedSender<NodeAddr>,
) -> Vec<tokio::task::JoinHandle<()>> {
    let base_urls = resolve_rendezvous_urls();
    let topic = keys.rendezvous_topic();
    let mut handles = Vec::with_capacity(1 + base_urls.len() * 2);

    // 1. Instant LAN & localhost UDP broadcast discovery
    handles.push(tokio::spawn(run_lan_discovery(
        endpoint.clone(),
        nickname.clone(),
        keys.clone(),
        discovered_tx.clone(),
    )));

    // 2. Dual redundant WAN HTTPS rendezvous (primary + backup)
    for base_url in base_urls {
        handles.push(tokio::spawn(run_wan_publisher_and_poller(
            endpoint.clone(),
            nickname.clone(),
            keys.clone(),
            base_url.clone(),
            topic.clone(),
            discovered_tx.clone(),
        )));

        handles.push(tokio::spawn(run_wan_live_stream(
            endpoint.node_id().to_string(),
            keys.clone(),
            base_url,
            topic.clone(),
            discovered_tx.clone(),
        )));
    }

    handles
}

async fn run_lan_discovery(
    endpoint: Endpoint,
    nickname: String,
    keys: DerivedRoomKeys,
    discovered_tx: mpsc::UnboundedSender<NodeAddr>,
) {
    let mut bound_socket: Option<(UdpSocket, u16)> = None;
    for port in LAN_PORTS {
        if let Ok(sock) = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))).await {
            let _ = sock.set_broadcast(true);
            bound_socket = Some((sock, port));
            break;
        }
    }

    let Some((socket, bound_port)) = bound_socket else {
        debug!("LAN discovery could not bind any port in {:?}", LAN_PORTS);
        return;
    };

    info!("DisCrab LAN discovery active on UDP port {bound_port}");

    let local_node_id = endpoint.node_id().to_string();
    let mut recv_buf = [0u8; 2048];
    let mut ticker = tokio::time::interval(Duration::from_millis(2500));

    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let addr = endpoint
                    .node_addr()
                    .await
                    .unwrap_or_else(|_| NodeAddr::new(endpoint.node_id()));
                let direct_addrs = filter_useful_direct_addrs(addr.direct_addresses().copied());
                let beacon = build_signed_beacon(
                    &local_node_id,
                    &nickname,
                    addr.relay_url().map(|u| u.to_string()),
                    direct_addrs,
                    &keys,
                );
                if let Some(pkt) = encode_lan_packet(&beacon, &keys) {
                    for port in LAN_PORTS {
                        let bcast = SocketAddr::from((Ipv4Addr::BROADCAST, port));
                        let _ = socket.send_to(&pkt, bcast).await;
                        if port != bound_port {
                            let local = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                            let _ = socket.send_to(&pkt, local).await;
                        }
                    }
                }
            }
            recv_res = socket.recv_from(&mut recv_buf) => {
                if let Ok((len, _from)) = recv_res {
                    if let Some(peer_addr) = decode_and_verify_lan_packet(&recv_buf[..len], &local_node_id, &keys) {
                        let _ = discovered_tx.send(peer_addr);
                    }
                }
            }
        }
    }
}

async fn run_wan_publisher_and_poller(
    endpoint: Endpoint,
    nickname: String,
    keys: DerivedRoomKeys,
    base_url: String,
    topic: String,
    discovered_tx: mpsc::UnboundedSender<NodeAddr>,
) {
    let Ok(client) = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(12))
        .user_agent("DisCrab-V2/2.0")
        .build()
    else {
        warn!("Failed to build HTTP client for WAN room discovery ({base_url})");
        return;
    };

    let local_node_id = endpoint.node_id().to_string();
    let publish_url = format!("{base_url}/{topic}");
    let mut last_published_relay: Option<String> = None;
    let mut has_published_successfully = false;
    let mut next_publish_at = tokio::time::Instant::now();
    let mut relay_upgrade_allowed_at = tokio::time::Instant::now();

    // Initial immediate publish + catch-up poll
    match publish_current_beacon_status(
        &client,
        &publish_url,
        &endpoint,
        &local_node_id,
        &nickname,
        &keys,
    )
    .await
    {
        PublishOutcome::Ok(relay_opt) => {
            info!("WAN rendezvous beacon published to {base_url}");
            has_published_successfully = true;
            last_published_relay = relay_opt;
            next_publish_at = tokio::time::Instant::now() + NORMAL_PUBLISH_INTERVAL;
            relay_upgrade_allowed_at = tokio::time::Instant::now() + Duration::from_secs(10);
        }
        PublishOutcome::RateLimited => {
            warn!("WAN rendezvous rate-limited (429) on {base_url}; backing off 5m");
            next_publish_at = tokio::time::Instant::now() + RATE_LIMIT_BACKOFF;
            relay_upgrade_allowed_at = next_publish_at;
        }
        PublishOutcome::Failed => {
            next_publish_at = tokio::time::Instant::now() + ERROR_BACKOFF;
            relay_upgrade_allowed_at = next_publish_at;
        }
    }

    let mut seen_ids: HashSet<String> = HashSet::new();

    poll_wan_beacons(
        &client,
        &base_url,
        &topic,
        &local_node_id,
        &keys,
        &mut seen_ids,
        &discovered_tx,
    )
    .await;

    let mut ticker = tokio::time::interval(Duration::from_secs(5));
    let mut poll_ticks: u32 = 0;

    loop {
        ticker.tick().await;
        poll_ticks = poll_ticks.wrapping_add(1);
        let now = tokio::time::Instant::now();

        let current_relay = endpoint
            .node_addr()
            .await
            .ok()
            .and_then(|a| a.relay_url().map(|u| u.to_string()));

        // Only allow early re-publish for a newly resolved relay URL if we are NOT in error/429 backoff.
        let relay_upgraded = has_published_successfully
            && current_relay.is_some()
            && current_relay != last_published_relay
            && now >= relay_upgrade_allowed_at;
        let publish_due = now >= next_publish_at;

        if relay_upgraded || publish_due {
            match publish_current_beacon_status(
                &client,
                &publish_url,
                &endpoint,
                &local_node_id,
                &nickname,
                &keys,
            )
            .await
            {
                PublishOutcome::Ok(relay_opt) => {
                    has_published_successfully = true;
                    last_published_relay = relay_opt;
                    next_publish_at = tokio::time::Instant::now() + NORMAL_PUBLISH_INTERVAL;
                    relay_upgrade_allowed_at =
                        tokio::time::Instant::now() + Duration::from_secs(30);
                }
                PublishOutcome::RateLimited => {
                    warn!("WAN rendezvous rate-limited (429) on {base_url}; backing off 5m");
                    next_publish_at = tokio::time::Instant::now() + RATE_LIMIT_BACKOFF;
                    relay_upgrade_allowed_at = next_publish_at;
                }
                PublishOutcome::Failed => {
                    next_publish_at = tokio::time::Instant::now() + ERROR_BACKOFF;
                    relay_upgrade_allowed_at = next_publish_at;
                }
            }
        }

        // Catch-up poll every 25s (every 5th 5s tick) — well below 60 req/5min limit even with SSE
        if poll_ticks % 5 == 0 {
            poll_wan_beacons(
                &client,
                &base_url,
                &topic,
                &local_node_id,
                &keys,
                &mut seen_ids,
                &discovered_tx,
            )
            .await;
        }
    }
}

enum PublishOutcome {
    Ok(Option<String>),
    RateLimited,
    Failed,
}

async fn publish_current_beacon_status(
    client: &reqwest::Client,
    publish_url: &str,
    endpoint: &Endpoint,
    local_node_id: &str,
    nickname: &str,
    keys: &DerivedRoomKeys,
) -> PublishOutcome {
    let addr = endpoint
        .node_addr()
        .await
        .unwrap_or_else(|_| NodeAddr::new(endpoint.node_id()));
    let relay_str = addr.relay_url().map(|u| u.to_string());
    let direct_addrs = filter_wan_direct_addrs(addr.direct_addresses().copied());
    let beacon = build_signed_beacon(
        local_node_id,
        nickname,
        relay_str.clone(),
        direct_addrs,
        keys,
    );
    let Some(encoded) = encode_text_beacon(&beacon) else {
        return PublishOutcome::Failed;
    };

    match client
        .post(publish_url)
        .header("Title", "dcv2")
        .body(encoded)
        .send()
        .await
    {
        Ok(resp) => {
            if resp.status().is_success() {
                PublishOutcome::Ok(relay_str)
            } else if resp.status().as_u16() == 429 {
                PublishOutcome::RateLimited
            } else {
                warn!(
                    "WAN rendezvous publish rejected ({}) on {publish_url}",
                    resp.status()
                );
                PublishOutcome::Failed
            }
        }
        Err(err) => {
            warn!("WAN rendezvous publish error on {publish_url}: {err}");
            PublishOutcome::Failed
        }
    }
}

async fn poll_wan_beacons(
    client: &reqwest::Client,
    base_url: &str,
    topic: &str,
    local_node_id: &str,
    keys: &DerivedRoomKeys,
    seen_ids: &mut HashSet<String>,
    discovered_tx: &mpsc::UnboundedSender<NodeAddr>,
) {
    // Use server-side relative duration (`since=15m`) so client clock skew never hides beacons.
    let url = format!("{base_url}/{topic}/json?poll=1&since={RENDEZVOUS_SINCE_WINDOW}");

    let resp = match client.get(&url).send().await {
        Ok(r) => r,
        Err(err) => {
            debug!("WAN rendezvous poll error on {base_url}: {err}");
            return;
        }
    };
    if !resp.status().is_success() {
        if resp.status().as_u16() == 429 {
            warn!("WAN rendezvous poll rate-limited (429) on {base_url}");
        }
        return;
    }
    let Ok(body) = resp.text().await else {
        return;
    };

    for line in body.lines() {
        process_ntfy_json_line(line, local_node_id, keys, seen_ids, discovered_tx);
    }
}

async fn run_wan_live_stream(
    local_node_id: String,
    keys: DerivedRoomKeys,
    base_url: String,
    topic: String,
    discovered_tx: mpsc::UnboundedSender<NodeAddr>,
) {
    let Ok(client) = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .user_agent("DisCrab-V2/2.0")
        .build()
    else {
        return;
    };

    let mut backoff_secs = 3u64;
    let mut seen_ids: HashSet<String> = HashSet::new();

    loop {
        let url = format!("{base_url}/{topic}/json?since={RENDEZVOUS_SINCE_WINDOW}");

        match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => {
                info!("WAN rendezvous live stream connected to {base_url}");
                backoff_secs = 3;
                let mut stream = std::pin::pin!(resp.bytes_stream());
                let mut line_buf: Vec<u8> = Vec::with_capacity(1024);

                while let Some(chunk_res) = stream.next().await {
                    match chunk_res {
                        Ok(chunk) => {
                            for &b in chunk.iter() {
                                if b == b'\n' {
                                    if !line_buf.is_empty() {
                                        if let Ok(line) = std::str::from_utf8(&line_buf) {
                                            process_ntfy_json_line(
                                                line,
                                                &local_node_id,
                                                &keys,
                                                &mut seen_ids,
                                                &discovered_tx,
                                            );
                                        }
                                        line_buf.clear();
                                    }
                                } else if line_buf.len() < MAX_LINE_BUFFER_BYTES {
                                    line_buf.push(b);
                                }
                            }
                        }
                        Err(err) => {
                            debug!("WAN rendezvous stream chunk error ({base_url}): {err}");
                            break;
                        }
                    }
                }
            }
            Ok(resp) => {
                warn!(
                    "WAN rendezvous live stream status {} on {base_url}",
                    resp.status()
                );
                if resp.status().as_u16() == 429 {
                    backoff_secs = 60;
                }
            }
            Err(err) => {
                warn!("WAN rendezvous live stream connect error ({base_url}): {err}");
            }
        }

        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
        backoff_secs = (backoff_secs * 2).min(60);
    }
}

fn process_ntfy_json_line(
    line: &str,
    local_node_id: &str,
    keys: &DerivedRoomKeys,
    seen_ids: &mut HashSet<String>,
    discovered_tx: &mpsc::UnboundedSender<NodeAddr>,
) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let Ok(env) = serde_json::from_str::<NtfyEnvelope>(trimmed) else {
        return;
    };
    if env.event != "message" {
        return;
    }
    if !env.id.is_empty() {
        if seen_ids.len() >= 512 {
            seen_ids.clear();
        }
        if !seen_ids.insert(env.id) {
            return;
        }
    }
    let Some(msg) = env.message.as_deref() else {
        return;
    };
    if let Some(peer_addr) = decode_and_verify_text_beacon(msg, local_node_id, keys) {
        let _ = discovered_tx.send(peer_addr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[test]
    fn text_and_lan_beacon_roundtrip_and_auth_check() {
        let keys_ok = DerivedRoomKeys::derive("sala-teste", "senha123");
        let keys_bad = DerivedRoomKeys::derive("sala-teste", "outra");

        let peer_secret = SecretKey::from_bytes(&[11u8; 32]);
        let peer_id = peer_secret.public().to_string();
        let local_secret = SecretKey::from_bytes(&[22u8; 32]);
        let local_id = local_secret.public().to_string();

        let beacon = build_signed_beacon(
            &peer_id,
            "Amigo",
            Some("https://use1-1.relay.iroh.network.".to_string()),
            vec!["192.168.1.20:51820".to_string()],
            &keys_ok,
        );

        let text = encode_text_beacon(&beacon).expect("encode text beacon");
        let parsed = decode_and_verify_text_beacon(&text, &local_id, &keys_ok)
            .expect("valid text beacon should decode");
        assert_eq!(parsed.node_id.to_string(), peer_id);
        assert!(parsed.relay_url().is_some());

        // Self-beacon must be ignored
        assert!(decode_and_verify_text_beacon(&text, &peer_id, &keys_ok).is_none());
        // Wrong password must fail MAC verification
        assert!(decode_and_verify_text_beacon(&text, &local_id, &keys_bad).is_none());

        // LAN UDP packet roundtrip
        let lan_pkt = encode_lan_packet(&beacon, &keys_ok).expect("encode lan pkt");
        let lan_parsed = decode_and_verify_lan_packet(&lan_pkt, &local_id, &keys_ok)
            .expect("valid lan pkt should decode");
        assert_eq!(lan_parsed.node_id.to_string(), peer_id);
        assert!(decode_and_verify_lan_packet(&lan_pkt, &local_id, &keys_bad).is_none());
    }

    #[test]
    fn direct_addr_filter_prioritizes_lan_ipv4_and_skips_link_local() {
        let addrs: Vec<SocketAddr> = vec![
            "0.0.0.0:1234".parse().unwrap(),
            "169.254.10.2:1234".parse().unwrap(),
            "[fe80::1]:1234".parse().unwrap(),
            "127.0.0.1:1234".parse().unwrap(),
            "192.168.1.50:1234".parse().unwrap(),
        ];
        let filtered = filter_useful_direct_addrs(addrs.clone());
        assert_eq!(filtered[0], "192.168.1.50:1234");
        assert!(filtered.contains(&"127.0.0.1:1234".to_string()));
        assert!(!filtered.iter().any(|a| a.starts_with("169.254.")));
        assert!(!filtered.iter().any(|a| a.contains("fe80::")));

        let wan = filter_wan_direct_addrs(addrs);
        assert_eq!(wan, vec!["192.168.1.50:1234".to_string()]);
        assert!(!wan.iter().any(|a| a.starts_with("127.")));
    }
}
