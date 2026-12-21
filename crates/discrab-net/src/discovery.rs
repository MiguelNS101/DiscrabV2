//! Zero-server WAN + LAN automatic peer discovery for DisCrab V2 fixed rooms.
//!
//! Layers:
//! 1. **LAN / Localhost UDP Broadcast** (`44777..=44780`): discovers peers on the same Wi-Fi/LAN
//!    or multiple instances on the same PC in <100ms, even completely offline.
//! 2. **WAN HTTPS Rendezvous** (port 443 TLS via opaque BLAKE3-derived topic): discovers peers
//!    across the internet / CGNAT / different ISPs using only Room Name + Password — zero manual
//!    ticket sharing required. Every beacon is authenticated with BLAKE3 keyed MAC (`auth_key`),
//!    so raw room names and passwords never leave the client and forged beacons are rejected.

use crate::protocol::GossipBeacon;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use discrab_core::room::DerivedRoomKeys;
use discrab_core::PROTOCOL_VERSION;
use futures_lite::StreamExt;
use iroh::{Endpoint, NodeAddr, NodeId, RelayUrl};
use rand::RngCore;
use serde::Deserialize;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

const LAN_MAGIC: [u8; 4] = *b"DC2L";
const LAN_PORTS: [u16; 4] = [44777, 44778, 44779, 44780];
const TEXT_BEACON_PREFIX: &str = "DCB2_";
const DEFAULT_RENDEZVOUS_BASE_URL: &str = "https://ntfy.sh";
const MAX_BEACON_AGE_SECS: u64 = 240;
const MAX_LINE_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
struct NtfyEnvelope {
    #[serde(default)]
    event: String,
    #[serde(default)]
    time: u64,
    #[serde(default)]
    message: Option<String>,
}

/// Keeps up to 6 most useful direct addresses (skipping unspecified/link-local/multicast clutter
/// from WSL/Docker/Hyper-V adapters) so beacons and tickets remain tiny and reliable.
pub fn filter_useful_direct_addrs(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<String> {
    let mut ipv4_lan: Vec<SocketAddr> = Vec::new();
    let mut ipv6_global: Vec<SocketAddr> = Vec::new();
    let mut loopback: Vec<SocketAddr> = Vec::new();

    for addr in addrs {
        if addr.port() == 0 {
            continue;
        }
        match addr.ip() {
            IpAddr::V4(ip) => {
                if ip.is_unspecified() || ip.is_multicast() || ip.is_link_local() || ip.is_broadcast()
                {
                    continue;
                }
                if ip.is_loopback() {
                    loopback.push(addr);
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
                    loopback.push(addr);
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

/// Spawns automatic LAN UDP + WAN HTTPS rendezvous discovery tasks for the active room.
pub fn spawn_room_discovery_tasks(
    endpoint: Endpoint,
    nickname: String,
    keys: DerivedRoomKeys,
    discovered_tx: mpsc::UnboundedSender<NodeAddr>,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut handles = Vec::with_capacity(3);

    // 1. Instant LAN & localhost UDP broadcast discovery
    handles.push(tokio::spawn(run_lan_discovery(
        endpoint.clone(),
        nickname.clone(),
        keys.clone(),
        discovered_tx.clone(),
    )));

    let base_url = std::env::var("DISCRAB_RENDEZVOUS_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_RENDEZVOUS_BASE_URL.to_string());
    let topic = keys.rendezvous_topic();

    // 2. WAN HTTPS rendezvous publisher + periodic catch-up poller
    handles.push(tokio::spawn(run_wan_publisher_and_poller(
        endpoint.clone(),
        nickname,
        keys.clone(),
        base_url.clone(),
        topic.clone(),
        discovered_tx.clone(),
    )));

    // 3. WAN HTTPS real-time streaming listener (sub-second peer join notifications)
    handles.push(tokio::spawn(run_wan_live_stream(
        endpoint.node_id().to_string(),
        keys,
        base_url,
        topic,
        discovered_tx,
    )));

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
        warn!("Failed to build HTTP client for WAN room discovery");
        return;
    };

    let local_node_id = endpoint.node_id().to_string();
    let publish_url = format!("{base_url}/{topic}");
    let mut last_published_relay: Option<String> = None;
    let mut last_publish_at: Option<tokio::time::Instant> = None;
    let mut publish_interval = Duration::from_secs(25);

    // Initial immediate publish + catch-up poll
    if let Some(relay_now) =
        publish_current_beacon(&client, &publish_url, &endpoint, &local_node_id, &nickname, &keys)
            .await
    {
        last_published_relay = relay_now;
        last_publish_at = Some(tokio::time::Instant::now());
    }
    poll_wan_beacons(
        &client,
        &base_url,
        &topic,
        &local_node_id,
        &keys,
        &discovered_tx,
    )
    .await;

    let mut ticker = tokio::time::interval(Duration::from_secs(5));
    let mut poll_ticks: u32 = 0;

    loop {
        ticker.tick().await;
        poll_ticks = poll_ticks.wrapping_add(1);

        let current_relay = endpoint
            .node_addr()
            .await
            .ok()
            .and_then(|a| a.relay_url().map(|u| u.to_string()));

        let relay_became_ready = current_relay.is_some() && current_relay != last_published_relay;
        let publish_due = last_publish_at
            .map(|t| t.elapsed() >= publish_interval)
            .unwrap_or(true);

        if relay_became_ready || publish_due {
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
                    last_published_relay = relay_opt;
                    last_publish_at = Some(tokio::time::Instant::now());
                    publish_interval = Duration::from_secs(25);
                }
                PublishOutcome::RateLimited => {
                    last_publish_at = Some(tokio::time::Instant::now());
                    publish_interval = Duration::from_secs(45);
                }
                PublishOutcome::Failed => {
                    last_publish_at = Some(tokio::time::Instant::now());
                }
            }
        }

        // Catch-up poll every 15s (every 3rd 5s tick) to complement the live stream
        if poll_ticks % 3 == 0 {
            poll_wan_beacons(
                &client,
                &base_url,
                &topic,
                &local_node_id,
                &keys,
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

async fn publish_current_beacon(
    client: &reqwest::Client,
    publish_url: &str,
    endpoint: &Endpoint,
    local_node_id: &str,
    nickname: &str,
    keys: &DerivedRoomKeys,
) -> Option<Option<String>> {
    match publish_current_beacon_status(
        client,
        publish_url,
        endpoint,
        local_node_id,
        nickname,
        keys,
    )
    .await
    {
        PublishOutcome::Ok(relay_opt) => Some(relay_opt),
        _ => None,
    }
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
    let direct_addrs = filter_useful_direct_addrs(addr.direct_addresses().copied());
    let beacon = build_signed_beacon(local_node_id, nickname, relay_str.clone(), direct_addrs, keys);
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
                warn!("WAN rendezvous rate-limited (429), backing off");
                PublishOutcome::RateLimited
            } else {
                debug!("WAN rendezvous publish status: {}", resp.status());
                PublishOutcome::Failed
            }
        }
        Err(err) => {
            debug!("WAN rendezvous publish error: {err}");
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
    discovered_tx: &mpsc::UnboundedSender<NodeAddr>,
) {
    let now_secs = now_unix_secs();
    let since_ts = now_secs.saturating_sub(MAX_BEACON_AGE_SECS);
    let url = format!("{base_url}/{topic}/json?poll=1&since={since_ts}");

    let Ok(resp) = client.get(&url).send().await else {
        return;
    };
    if !resp.status().is_success() {
        return;
    }
    let Ok(body) = resp.text().await else {
        return;
    };

    for line in body.lines() {
        process_ntfy_json_line(line, local_node_id, keys, discovered_tx);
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

    let mut backoff_secs = 2u64;

    loop {
        let since_ts = now_unix_secs().saturating_sub(120);
        let url = format!("{base_url}/{topic}/json?since={since_ts}");

        match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => {
                backoff_secs = 2;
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
                            debug!("WAN rendezvous stream chunk error: {err}");
                            break;
                        }
                    }
                }
            }
            Ok(resp) => {
                debug!("WAN rendezvous live stream status: {}", resp.status());
            }
            Err(err) => {
                debug!("WAN rendezvous live stream connect error: {err}");
            }
        }

        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
        backoff_secs = (backoff_secs * 2).min(15);
    }
}

fn process_ntfy_json_line(
    line: &str,
    local_node_id: &str,
    keys: &DerivedRoomKeys,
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
    let now_secs = now_unix_secs();
    if env.time > 0 && now_secs.saturating_sub(env.time) > MAX_BEACON_AGE_SECS {
        return;
    }
    let Some(msg) = env.message.as_deref() else {
        return;
    };
    if let Some(peer_addr) = decode_and_verify_text_beacon(msg, local_node_id, keys) {
        let _ = discovered_tx.send(peer_addr);
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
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
        let filtered = filter_useful_direct_addrs(addrs);
        assert_eq!(filtered[0], "192.168.1.50:1234");
        assert!(filtered.contains(&"127.0.0.1:1234".to_string()));
        assert!(!filtered.iter().any(|a| a.starts_with("169.254.")));
        assert!(!filtered.iter().any(|a| a.contains("fe80::")));
    }
}
