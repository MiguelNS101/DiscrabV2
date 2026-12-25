//! Zero-server WAN + LAN automatic peer discovery for DisCrab V2 fixed rooms.
//!
//! Layers:
//! 1. **LAN / Localhost UDP Broadcast** (`44777..=44780`): discovers peers on the same Wi-Fi/LAN
//!    or multiple instances on the same PC in <100ms, even completely offline.
//! 2. **Dual WAN HTTPS Rendezvous** (`https://ntfy.envs.net` + `https://ntfy.sh` on port 443 TLS
//!    via opaque BLAKE3-derived topic): discovers peers across the internet / CGNAT / different ISPs
//!    using only Room Name + Password — zero manual ticket sharing required.
//!    - Dual endpoints provide automatic failover if one provider rate-limits or is blocked.
//!    - Uses server-side relative windows (`?since=20m`) so client PC clock skew never drops beacons.
//!    - Adaptive publish & poll cadence: faster recovery when alone (`0` peers), ultra-quiet when
//!      connected, with shared per-provider 429 backoff and 75s SSE keepalive watchdog.
//!    - Every beacon is authenticated with BLAKE3 keyed MAC (`auth_key`), so raw room names and
//!      passwords never leave the client and forged beacons are rejected.

use crate::protocol::GossipBeacon;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use discrab_core::room::DerivedRoomKeys;
use discrab_core::PROTOCOL_VERSION;
use futures_lite::StreamExt;
use iroh::{Endpoint, NodeAddr, NodeId, RelayUrl};
use parking_lot::Mutex;
use rand::RngCore;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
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
const RENDEZVOUS_SINCE_WINDOW: &str = "20m";
const ALONE_PUBLISH_INTERVAL: Duration = Duration::from_secs(60);
const CONNECTED_PUBLISH_INTERVAL: Duration = Duration::from_secs(120);
const ALONE_POLL_INTERVAL_LIVE_UP: Duration = Duration::from_secs(20);
const ALONE_POLL_INTERVAL_LIVE_DOWN: Duration = Duration::from_secs(12);
const CONNECTED_POLL_INTERVAL_LIVE_UP: Duration = Duration::from_secs(60);
const CONNECTED_POLL_INTERVAL_LIVE_DOWN: Duration = Duration::from_secs(25);
const ALONE_REEMIT_INTERVAL: Duration = Duration::from_secs(25);
/// `ntfy` emits a `keepalive` event every ~45s; 75s without bytes indicates a zombie NAT/ISP stream.
const LIVE_STREAM_READ_TIMEOUT: Duration = Duration::from_secs(75);
const BASE_RATE_LIMIT_BACKOFF_SECS: u64 = 90;
const MAX_RATE_LIMIT_BACKOFF_SECS: u64 = 300;
const BASE_ERROR_BACKOFF_SECS: u64 = 8;
const MAX_ERROR_BACKOFF_SECS: u64 = 45;
const MAX_LINE_BUFFER_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
struct NtfyEnvelope {
    #[serde(default)]
    id: String,
    #[serde(default)]
    time: u64,
    #[serde(default)]
    event: String,
    #[serde(default)]
    message: Option<String>,
}

struct ProviderSyncState {
    live_stream_healthy: AtomicBool,
    rate_limited_until: Mutex<Option<tokio::time::Instant>>,
    consecutive_429s: AtomicUsize,
}

impl ProviderSyncState {
    fn new() -> Self {
        Self {
            live_stream_healthy: AtomicBool::new(false),
            rate_limited_until: Mutex::new(None),
            consecutive_429s: AtomicUsize::new(0),
        }
    }

    fn record_success(&self) {
        self.consecutive_429s.store(0, Ordering::Relaxed);
    }

    fn record_rate_limit(&self, retry_after_secs: Option<u64>) -> Duration {
        let count = self.consecutive_429s.fetch_add(1, Ordering::Relaxed) + 1;
        let computed = match retry_after_secs {
            Some(secs) => secs.clamp(30, MAX_RATE_LIMIT_BACKOFF_SECS),
            None => {
                let shift = count.saturating_sub(1).min(2) as u32;
                (BASE_RATE_LIMIT_BACKOFF_SECS << shift).min(MAX_RATE_LIMIT_BACKOFF_SECS)
            }
        };
        let dur = Duration::from_secs(computed);
        let target = tokio::time::Instant::now() + dur;
        let mut guard = self.rate_limited_until.lock();
        let should_update = guard.map(|existing| target > existing).unwrap_or(true);
        if should_update {
            *guard = Some(target);
        }
        dur
    }

    fn remaining_rate_limit(&self) -> Option<Duration> {
        let now = tokio::time::Instant::now();
        let mut guard = self.rate_limited_until.lock();
        if let Some(until) = *guard {
            if until > now {
                return Some(until.duration_since(now));
            }
            *guard = None;
        }
        None
    }
}

struct BeaconFreshnessTracker {
    latest_time_by_node: Mutex<HashMap<String, u64>>,
}

impl BeaconFreshnessTracker {
    fn new() -> Self {
        Self {
            latest_time_by_node: Mutex::new(HashMap::new()),
        }
    }

    /// Prevents older cached beacons (e.g. from a secondary provider or `?since=20m` replay)
    /// from overwriting a fresher `NodeAddr` for the same peer.
    fn accept_if_fresh(&self, node_id: &str, msg_time: u64, allow_equal: bool) -> bool {
        if msg_time == 0 {
            return true;
        }
        let mut map = self.latest_time_by_node.lock();
        if map.len() >= 256 && !map.contains_key(node_id) {
            map.clear();
        }
        match map.get(node_id).copied() {
            None => {
                map.insert(node_id.to_string(), msg_time);
                true
            }
            Some(prev) if msg_time > prev => {
                map.insert(node_id.to_string(), msg_time);
                true
            }
            Some(prev) if msg_time == prev && allow_equal => true,
            Some(_) => false,
        }
    }
}

struct ParsedNtfyBeacon {
    id: String,
    time: u64,
    node_id: String,
    addr: NodeAddr,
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
    connected_peer_count: Arc<AtomicUsize>,
    ignored_node_ids: Arc<HashSet<String>>,
) -> Vec<tokio::task::JoinHandle<()>> {
    let base_urls = resolve_rendezvous_urls();
    let topic = keys.rendezvous_topic();
    let freshness = Arc::new(BeaconFreshnessTracker::new());
    let mut handles = Vec::with_capacity(1 + base_urls.len() * 2);

    // 1. Instant LAN & localhost UDP broadcast discovery
    handles.push(tokio::spawn(run_lan_discovery(
        endpoint.clone(),
        nickname.clone(),
        keys.clone(),
        discovered_tx.clone(),
        ignored_node_ids.clone(),
    )));

    // 2. Dual redundant WAN HTTPS rendezvous (primary + backup)
    for base_url in base_urls {
        let provider = Arc::new(ProviderSyncState::new());

        handles.push(tokio::spawn(run_wan_publisher_and_poller(
            endpoint.clone(),
            nickname.clone(),
            keys.clone(),
            base_url.clone(),
            topic.clone(),
            discovered_tx.clone(),
            connected_peer_count.clone(),
            ignored_node_ids.clone(),
            provider.clone(),
            freshness.clone(),
        )));

        handles.push(tokio::spawn(run_wan_live_stream(
            endpoint.node_id().to_string(),
            keys.clone(),
            base_url,
            topic.clone(),
            discovered_tx.clone(),
            ignored_node_ids.clone(),
            provider,
            freshness.clone(),
        )));
    }

    handles
}

async fn run_lan_discovery(
    endpoint: Endpoint,
    nickname: String,
    keys: DerivedRoomKeys,
    discovered_tx: mpsc::UnboundedSender<NodeAddr>,
    ignored_node_ids: Arc<HashSet<String>>,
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
                        if !ignored_node_ids.contains(&peer_addr.node_id.to_string()) {
                            let _ = discovered_tx.send(peer_addr);
                        }
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_wan_publisher_and_poller(
    endpoint: Endpoint,
    nickname: String,
    keys: DerivedRoomKeys,
    base_url: String,
    topic: String,
    discovered_tx: mpsc::UnboundedSender<NodeAddr>,
    connected_peer_count: Arc<AtomicUsize>,
    ignored_node_ids: Arc<HashSet<String>>,
    provider: Arc<ProviderSyncState>,
    freshness: Arc<BeaconFreshnessTracker>,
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
    let mut consecutive_pub_errors: u32 = 0;
    let mut next_publish_at = tokio::time::Instant::now();
    let mut relay_upgrade_allowed_at = tokio::time::Instant::now();

    // Initial immediate publish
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
            provider.record_success();
            consecutive_pub_errors = 0;
            last_published_relay = relay_opt;
            let cadence = if connected_peer_count.load(Ordering::Relaxed) == 0 {
                ALONE_PUBLISH_INTERVAL
            } else {
                CONNECTED_PUBLISH_INTERVAL
            };
            next_publish_at = tokio::time::Instant::now() + cadence;
            relay_upgrade_allowed_at = tokio::time::Instant::now() + Duration::from_secs(2);
        }
        PublishOutcome::RateLimited(retry_after) => {
            let wait = provider.record_rate_limit(retry_after);
            warn!(
                "WAN rendezvous rate-limited (429) on {base_url}; backing off {}s",
                wait.as_secs()
            );
            next_publish_at = tokio::time::Instant::now() + wait;
            relay_upgrade_allowed_at = next_publish_at;
        }
        PublishOutcome::Failed => {
            consecutive_pub_errors = 1;
            let wait = Duration::from_secs(BASE_ERROR_BACKOFF_SECS);
            next_publish_at = tokio::time::Instant::now() + wait;
            // Allow immediate re-publish once our relay URL comes online if not rate-limited.
            relay_upgrade_allowed_at = tokio::time::Instant::now() + Duration::from_secs(2);
        }
    }

    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut last_poll_at = tokio::time::Instant::now();
    let mut last_reemit_at = tokio::time::Instant::now();

    poll_wan_beacons(
        &client,
        &base_url,
        &topic,
        &local_node_id,
        &keys,
        &ignored_node_ids,
        &provider,
        &freshness,
        &mut seen_ids,
        false,
        &discovered_tx,
    )
    .await;

    // Fast +3s follow-up poll while alone to catch async server cache flushes (e.g. ntfy.sh ~1-2s)
    // and peers that just re-announced upon seeing our initial beacon.
    tokio::time::sleep(Duration::from_secs(3)).await;
    if connected_peer_count.load(Ordering::Relaxed) == 0 && provider.remaining_rate_limit().is_none()
    {
        poll_wan_beacons(
            &client,
            &base_url,
            &topic,
            &local_node_id,
            &keys,
            &ignored_node_ids,
            &provider,
            &freshness,
            &mut seen_ids,
            false,
            &discovered_tx,
        )
        .await;
        last_poll_at = tokio::time::Instant::now();
    }

    let mut ticker = tokio::time::interval(Duration::from_secs(4));

    loop {
        ticker.tick().await;
        let now = tokio::time::Instant::now();
        let is_alone = connected_peer_count.load(Ordering::Relaxed) == 0;

        if let Some(wait) = provider.remaining_rate_limit() {
            let until = now + wait;
            if next_publish_at < until {
                next_publish_at = until;
            }
            continue;
        }

        let current_relay = endpoint
            .node_addr()
            .await
            .ok()
            .and_then(|a| a.relay_url().map(|u| u.to_string()));

        // Re-publish promptly whenever our home relay URL resolves or changes (as long as not 429'd).
        let relay_upgraded = current_relay.is_some()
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
                    provider.record_success();
                    consecutive_pub_errors = 0;
                    last_published_relay = relay_opt;
                    let cadence = if is_alone {
                        ALONE_PUBLISH_INTERVAL
                    } else {
                        CONNECTED_PUBLISH_INTERVAL
                    };
                    next_publish_at = tokio::time::Instant::now() + cadence;
                    relay_upgrade_allowed_at =
                        tokio::time::Instant::now() + Duration::from_secs(15);
                }
                PublishOutcome::RateLimited(retry_after) => {
                    let wait = provider.record_rate_limit(retry_after);
                    warn!(
                        "WAN rendezvous rate-limited (429) on {base_url}; backing off {}s",
                        wait.as_secs()
                    );
                    next_publish_at = tokio::time::Instant::now() + wait;
                    relay_upgrade_allowed_at = next_publish_at;
                    continue;
                }
                PublishOutcome::Failed => {
                    consecutive_pub_errors = consecutive_pub_errors.saturating_add(1);
                    let shift = consecutive_pub_errors.saturating_sub(1).min(3);
                    let wait_secs = (BASE_ERROR_BACKOFF_SECS << shift).min(MAX_ERROR_BACKOFF_SECS);
                    next_publish_at = tokio::time::Instant::now() + Duration::from_secs(wait_secs);
                    relay_upgrade_allowed_at =
                        tokio::time::Instant::now() + Duration::from_secs(5);
                }
            }
        }

        let live_healthy = provider.live_stream_healthy.load(Ordering::Relaxed);
        let poll_interval = match (is_alone, live_healthy) {
            (true, false) => ALONE_POLL_INTERVAL_LIVE_DOWN,
            (true, true) => ALONE_POLL_INTERVAL_LIVE_UP,
            (false, false) => CONNECTED_POLL_INTERVAL_LIVE_DOWN,
            (false, true) => CONNECTED_POLL_INTERVAL_LIVE_UP,
        };

        if now.duration_since(last_poll_at) >= poll_interval
            && provider.remaining_rate_limit().is_none()
        {
            let allow_reemit =
                is_alone && now.duration_since(last_reemit_at) >= ALONE_REEMIT_INTERVAL;
            poll_wan_beacons(
                &client,
                &base_url,
                &topic,
                &local_node_id,
                &keys,
                &ignored_node_ids,
                &provider,
                &freshness,
                &mut seen_ids,
                allow_reemit,
                &discovered_tx,
            )
            .await;
            let done_now = tokio::time::Instant::now();
            last_poll_at = done_now;
            if allow_reemit {
                last_reemit_at = done_now;
            }
        }
    }
}

enum PublishOutcome {
    Ok(Option<String>),
    RateLimited(Option<u64>),
    Failed,
}

fn parse_retry_after_secs(resp: &reqwest::Response) -> Option<u64> {
    resp.headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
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
                PublishOutcome::RateLimited(parse_retry_after_secs(&resp))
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

/// Parses an NDJSON `?poll=1` batch and keeps only the single freshest beacon per remote `NodeId`
/// (ordered newest-first), filtering out our current and previous local `NodeId`s.
fn select_freshest_ntfy_beacons(
    body: &str,
    local_node_id: &str,
    ignored_node_ids: &HashSet<String>,
    keys: &DerivedRoomKeys,
) -> Vec<ParsedNtfyBeacon> {
    let mut latest_by_node: HashMap<String, ParsedNtfyBeacon> = HashMap::new();

    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(env) = serde_json::from_str::<NtfyEnvelope>(trimmed) else {
            continue;
        };
        if env.event != "message" {
            continue;
        }
        let Some(msg) = env.message.as_deref() else {
            continue;
        };
        let Some(peer_addr) = decode_and_verify_text_beacon(msg, local_node_id, keys) else {
            continue;
        };
        let peer_id = peer_addr.node_id.to_string();
        if ignored_node_ids.contains(&peer_id) {
            continue;
        }

        let should_replace = latest_by_node
            .get(&peer_id)
            .map(|prev| env.time >= prev.time)
            .unwrap_or(true);
        if should_replace {
            latest_by_node.insert(
                peer_id.clone(),
                ParsedNtfyBeacon {
                    id: env.id,
                    time: env.time,
                    node_id: peer_id,
                    addr: peer_addr,
                },
            );
        }
    }

    let mut out: Vec<ParsedNtfyBeacon> = latest_by_node.into_values().collect();
    out.sort_by(|a, b| b.time.cmp(&a.time));
    out
}

#[allow(clippy::too_many_arguments)]
async fn poll_wan_beacons(
    client: &reqwest::Client,
    base_url: &str,
    topic: &str,
    local_node_id: &str,
    keys: &DerivedRoomKeys,
    ignored_node_ids: &HashSet<String>,
    provider: &ProviderSyncState,
    freshness: &BeaconFreshnessTracker,
    seen_ids: &mut HashSet<String>,
    allow_reemit: bool,
    discovered_tx: &mpsc::UnboundedSender<NodeAddr>,
) {
    // Use server-side relative duration (`since=20m`) so client clock skew never hides beacons.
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
            let wait = provider.record_rate_limit(parse_retry_after_secs(&resp));
            warn!(
                "WAN rendezvous poll rate-limited (429) on {base_url}; backing off {}s",
                wait.as_secs()
            );
        }
        return;
    }
    provider.record_success();
    let Ok(body) = resp.text().await else {
        return;
    };

    let freshest = select_freshest_ntfy_beacons(&body, local_node_id, ignored_node_ids, keys);
    for item in freshest {
        let already_seen = if item.id.is_empty() {
            false
        } else {
            if seen_ids.len() >= 512 {
                seen_ids.clear();
            }
            !seen_ids.insert(item.id)
        };

        if !already_seen {
            if freshness.accept_if_fresh(&item.node_id, item.time, false) {
                let _ = discovered_tx.send(item.addr);
            }
        } else if allow_reemit && freshness.accept_if_fresh(&item.node_id, item.time, true) {
            let _ = discovered_tx.send(item.addr);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_wan_live_stream(
    local_node_id: String,
    keys: DerivedRoomKeys,
    base_url: String,
    topic: String,
    discovered_tx: mpsc::UnboundedSender<NodeAddr>,
    ignored_node_ids: Arc<HashSet<String>>,
    provider: Arc<ProviderSyncState>,
    freshness: Arc<BeaconFreshnessTracker>,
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
        if let Some(wait) = provider.remaining_rate_limit() {
            provider.live_stream_healthy.store(false, Ordering::Relaxed);
            tokio::time::sleep(wait).await;
        }

        let url = format!("{base_url}/{topic}/json?since={RENDEZVOUS_SINCE_WINDOW}");

        match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => {
                info!("WAN rendezvous live stream connected to {base_url}");
                provider.record_success();
                provider.live_stream_healthy.store(true, Ordering::Relaxed);
                backoff_secs = 3;
                let mut stream = std::pin::pin!(resp.bytes_stream());
                let mut line_buf: Vec<u8> = Vec::with_capacity(1024);

                loop {
                    match tokio::time::timeout(LIVE_STREAM_READ_TIMEOUT, stream.next()).await {
                        Ok(Some(Ok(chunk))) => {
                            for &b in chunk.iter() {
                                if b == b'\n' {
                                    if !line_buf.is_empty() {
                                        if let Ok(line) = std::str::from_utf8(&line_buf) {
                                            process_ntfy_json_line(
                                                line,
                                                &local_node_id,
                                                &keys,
                                                &ignored_node_ids,
                                                &freshness,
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
                        Ok(Some(Err(err))) => {
                            debug!("WAN rendezvous stream chunk error ({base_url}): {err}");
                            break;
                        }
                        Ok(None) => {
                            debug!("WAN rendezvous stream closed by {base_url}; reconnecting");
                            break;
                        }
                        Err(_) => {
                            warn!(
                                "WAN rendezvous live stream stalled >{}s on {base_url}; reconnecting",
                                LIVE_STREAM_READ_TIMEOUT.as_secs()
                            );
                            break;
                        }
                    }
                }
                provider.live_stream_healthy.store(false, Ordering::Relaxed);
            }
            Ok(resp) => {
                provider.live_stream_healthy.store(false, Ordering::Relaxed);
                warn!(
                    "WAN rendezvous live stream status {} on {base_url}",
                    resp.status()
                );
                if resp.status().as_u16() == 429 {
                    let wait = provider.record_rate_limit(parse_retry_after_secs(&resp));
                    backoff_secs = wait.as_secs().max(30);
                }
            }
            Err(err) => {
                provider.live_stream_healthy.store(false, Ordering::Relaxed);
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
    ignored_node_ids: &HashSet<String>,
    freshness: &BeaconFreshnessTracker,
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
        let peer_id = peer_addr.node_id.to_string();
        if ignored_node_ids.contains(&peer_id) {
            return;
        }
        if freshness.accept_if_fresh(&peer_id, env.time, false) {
            let _ = discovered_tx.send(peer_addr);
        }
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

    #[test]
    fn freshest_ntfy_beacons_dedup_keeps_newest_and_skips_ignored_local_sessions() {
        let keys = DerivedRoomKeys::derive("sala-squad", "pass99");
        let local_cur = SecretKey::from_bytes(&[1u8; 32]).public().to_string();
        let local_old = SecretKey::from_bytes(&[2u8; 32]).public().to_string();
        let friend_b = SecretKey::from_bytes(&[3u8; 32]).public().to_string();

        let b_old_beacon = encode_text_beacon(&build_signed_beacon(
            &friend_b,
            "AmigoB",
            None,
            vec!["192.168.0.10:1111".to_string()],
            &keys,
        ))
        .unwrap();
        let b_new_beacon = encode_text_beacon(&build_signed_beacon(
            &friend_b,
            "AmigoB",
            Some("https://use1-1.relay.iroh.network.".to_string()),
            vec!["192.168.0.10:2222".to_string()],
            &keys,
        ))
        .unwrap();
        let old_self_beacon = encode_text_beacon(&build_signed_beacon(
            &local_old,
            "EuAntigo",
            Some("https://use1-1.relay.iroh.network.".to_string()),
            vec![],
            &keys,
        ))
        .unwrap();

        let body = format!(
            "{{\"id\":\"m1\",\"time\":100,\"event\":\"message\",\"message\":\"{b_old_beacon}\"}}\n\
             {{\"id\":\"m2\",\"time\":200,\"event\":\"message\",\"message\":\"{old_self_beacon}\"}}\n\
             {{\"id\":\"m3\",\"time\":300,\"event\":\"message\",\"message\":\"{b_new_beacon}\"}}\n"
        );

        let mut ignored = HashSet::new();
        ignored.insert(local_old);

        let picked = select_freshest_ntfy_beacons(&body, &local_cur, &ignored, &keys);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].node_id, friend_b);
        assert_eq!(picked[0].time, 300);
        assert!(picked[0].addr.relay_url().is_some());

        let tracker = BeaconFreshnessTracker::new();
        assert!(tracker.accept_if_fresh(&friend_b, 300, false));
        // Older cached replay must be rejected so it never clobbers a newer relay address
        assert!(!tracker.accept_if_fresh(&friend_b, 100, false));
        // Equal timestamp is rejected normally, but allowed during alone-recovery re-emit
        assert!(!tracker.accept_if_fresh(&friend_b, 300, false));
        assert!(tracker.accept_if_fresh(&friend_b, 300, true));
    }
}
