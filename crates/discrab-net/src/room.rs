//! `iroh` + `iroh-gossip` P2P room networking engine for DisCrab V2.

use crate::discovery::{
    build_signed_beacon, filter_wan_direct_addrs, parse_node_addr, spawn_room_discovery_tasks,
    verify_beacon_to_node_addr,
};
use crate::protocol::{
    ControlMessage, DatagramFragmenter, FrameReassembler, GossipBeacon, KnownPeerWire, MediaKind,
    UniMediaHeader, FLAG_KEYFRAME, MAX_CONTROL_FRAME_BYTES, UNI_MEDIA_HEADER_LEN,
};
use anyhow::{anyhow, Context, Result};
use bytes::Bytes;
use discrab_core::bandwidth::{AntiPingController, NetworkBandwidthProfile};
use discrab_core::room::{
    encode_invite_ticket, DerivedRoomKeys, RoomInviteTicket, RoomJoinSpec, TicketPeerAddr,
};
use discrab_core::types::{
    ChatAttachment, ChatMessage, PeerHealth, PeerPathKind, StreamDescriptor, StreamFps,
    StreamResolution,
};
use discrab_core::{DISCRAB_ALPN, PROTOCOL_VERSION};
use futures_lite::StreamExt;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::ProtocolHandler;
use iroh::{Endpoint, NodeAddr, NodeId};
use iroh_gossip::net::{Event as GossipNetEvent, Gossip, GossipEvent};
use iroh_gossip::proto::TopicId;
use parking_lot::RwLock;
use rand::RngCore;
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);
const CONTROL_LIVENESS_TIMEOUT: Duration = Duration::from_secs(14);
const HALF_OPEN_REPLACE_IDLE: Duration = Duration::from_secs(8);

#[derive(Debug, Clone)]
pub struct IncomingMediaPacket {
    pub peer_id: String,
    pub kind: MediaKind,
    pub wire_stream_id: u16,
    pub frame_seq: u32,
    pub timestamp_90khz: u32,
    pub flags: u8,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct RoomSessionInfo {
    pub room_name: String,
    pub password: String,
    pub local_node_id: String,
    pub shareable_ticket: String,
    pub relay_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum NetCommand {
    JoinRoom {
        spec: RoomJoinSpec,
        nickname: String,
    },
    LeaveRoom,
    AnnounceLocalStream(StreamDescriptor),
    StopLocalStream {
        wire_stream_id: u16,
    },
    SendVideoFrame {
        wire_stream_id: u16,
        timestamp_90khz: u32,
        is_keyframe: bool,
        payload: Vec<u8>,
    },
    SendAudioFrame {
        wire_stream_id: u16,
        timestamp_90khz: u32,
        flags: u8,
        payload: Vec<u8>,
    },
    RequestKeyframe {
        peer_id: String,
        wire_stream_id: u16,
    },
    SendChatText {
        text: String,
    },
    SendFile {
        file_path: PathBuf,
        file_name: String,
        mime_type: String,
    },
    SendInlineBytes {
        file_name: String,
        mime_type: String,
        data: Vec<u8>,
    },
    SetBandwidthProfile {
        profile: NetworkBandwidthProfile,
        resolution: StreamResolution,
        fps: StreamFps,
    },
}

#[derive(Debug, Clone)]
pub enum NetEvent {
    RoomJoined(RoomSessionInfo),
    RoomLeft,
    RoomError(String),
    PeerConnected {
        peer_id: String,
        nickname: String,
    },
    PeerDisconnected {
        peer_id: String,
        nickname: String,
    },
    RemoteStreamAnnounced {
        peer_id: String,
        descriptor: StreamDescriptor,
    },
    RemoteStreamStopped {
        peer_id: String,
        wire_stream_id: u16,
    },
    KeyframeRequested {
        wire_stream_id: u16,
    },
    MediaReceived(IncomingMediaPacket),
    ChatReceived(ChatMessage),
    PeerHealthUpdated(Vec<PeerHealth>),
    TargetVideoBitrateChanged {
        bitrate_bps: u32,
    },
}

#[derive(Clone)]
struct QueuedVideoFrame {
    wire_stream_id: u16,
    timestamp_90khz: u32,
    flags: u8,
    payload: Bytes,
}

struct ConnectedPeer {
    conn_id: u64,
    is_canonical: bool,
    connected_at: Instant,
    last_activity_at: Instant,
    peer_id: String,
    nickname: String,
    conn: Connection,
    known_addr: NodeAddr,
    control_tx: mpsc::UnboundedSender<ControlMessage>,
    video_tx: mpsc::Sender<QueuedVideoFrame>,
    video_skip_until_keyframe: HashSet<u16>,
    rtt_ms: u32,
    loss_pct: f32,
    tx_bytes_window: u64,
    rx_bytes_window: u64,
    tx_kbps: u32,
    rx_kbps: u32,
    path: PeerPathKind,
    active_streams: Vec<StreamDescriptor>,
}

struct KnownPeerEntry {
    addr: NodeAddr,
    last_seen: Instant,
    last_attempt: Option<Instant>,
    fail_count: u32,
}

struct ActiveRoomState {
    local_node_id: String,
    nickname: String,
    keys: DerivedRoomKeys,
    next_conn_id: u64,
    local_streams: HashMap<u16, StreamDescriptor>,
    peers: HashMap<String, ConnectedPeer>,
    connected_peer_count: Arc<AtomicUsize>,
    ignored_local_ids: Arc<HashSet<String>>,
    known_peers: HashMap<String, KnownPeerEntry>,
    connecting_peers: HashSet<String>,
    fragmenter: DatagramFragmenter,
    anti_ping: AntiPingController,
    current_res: StreamResolution,
    current_fps: StreamFps,
}

impl ActiveRoomState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        local_node_id: String,
        nickname: String,
        keys: DerivedRoomKeys,
        profile: NetworkBandwidthProfile,
        resolution: StreamResolution,
        fps: StreamFps,
        connected_peer_count: Arc<AtomicUsize>,
        ignored_local_ids: Arc<HashSet<String>>,
    ) -> Self {
        Self {
            local_node_id,
            nickname,
            keys,
            next_conn_id: 1,
            local_streams: HashMap::new(),
            peers: HashMap::new(),
            connected_peer_count,
            ignored_local_ids,
            known_peers: HashMap::new(),
            connecting_peers: HashSet::new(),
            fragmenter: DatagramFragmenter::default(),
            anti_ping: AntiPingController {
                profile,
                ..Default::default()
            },
            current_res: resolution,
            current_fps: fps,
        }
    }

    fn alloc_conn_id(&mut self) -> u64 {
        let id = self.next_conn_id;
        self.next_conn_id = self.next_conn_id.wrapping_add(1).max(1);
        id
    }

    fn snapshot_peer_health(&self) -> Vec<PeerHealth> {
        self.peers
            .values()
            .map(|peer| PeerHealth {
                peer_id: peer.peer_id.clone(),
                nickname: peer.nickname.clone(),
                path: peer.path,
                rtt_ms: peer.rtt_ms,
                tx_kbps: peer.tx_kbps,
                rx_kbps: peer.rx_kbps,
                packet_loss_pct: peer.loss_pct,
                active_streams: peer.active_streams.len(),
                authenticated: true,
            })
            .collect()
    }
}

pub struct IrohRoomEngine {
    cmd_tx: mpsc::UnboundedSender<NetCommand>,
}

impl IrohRoomEngine {
    pub fn spawn(
        event_tx: mpsc::UnboundedSender<NetEvent>,
        downloads_dir: PathBuf,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            run_engine_loop(cmd_rx, event_tx, downloads_dir).await;
        });
        Self { cmd_tx }
    }

    pub fn send(&self, cmd: NetCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn command_sender(&self) -> mpsc::UnboundedSender<NetCommand> {
        self.cmd_tx.clone()
    }
}

async fn run_engine_loop(
    mut cmd_rx: mpsc::UnboundedReceiver<NetCommand>,
    event_tx: mpsc::UnboundedSender<NetEvent>,
    downloads_dir: PathBuf,
) {
    let mut current_profile = NetworkBandwidthProfile::Balanced;
    let mut current_res = StreamResolution::P1080;
    let mut current_fps = StreamFps::Fps60;
    let mut active_endpoint: Option<Endpoint> = None;
    let mut active_room: Option<Arc<RwLock<ActiveRoomState>>> = None;
    let mut active_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut recent_local_node_ids: HashSet<String> = HashSet::new();

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            NetCommand::SetBandwidthProfile {
                profile,
                resolution,
                fps,
            } => {
                current_profile = profile;
                current_res = resolution;
                current_fps = fps;
                if let Some(state_lock) = &active_room {
                    let mut st = state_lock.write();
                    st.anti_ping.profile = profile;
                    st.current_res = resolution;
                    st.current_fps = fps;
                    let watchers = st.peers.len();
                    let kbps = st
                        .anti_ping
                        .compute_video_bitrate_kbps(resolution, fps, watchers, 30, 0.0);
                    let _ = event_tx.send(NetEvent::TargetVideoBitrateChanged {
                        bitrate_bps: kbps * 1000,
                    });
                }
            }
            NetCommand::LeaveRoom => {
                teardown_room(
                    &mut active_endpoint,
                    &mut active_room,
                    &mut active_tasks,
                    &mut recent_local_node_ids,
                )
                .await;
                let _ = event_tx.send(NetEvent::RoomLeft);
            }
            NetCommand::JoinRoom { spec, nickname } => {
                teardown_room(
                    &mut active_endpoint,
                    &mut active_room,
                    &mut active_tasks,
                    &mut recent_local_node_ids,
                )
                .await;

                let ignored_local_ids = Arc::new(recent_local_node_ids.clone());
                match start_room_session(
                    spec,
                    nickname,
                    current_profile,
                    current_res,
                    current_fps,
                    ignored_local_ids,
                    event_tx.clone(),
                    downloads_dir.clone(),
                )
                .await
                {
                    Ok((endpoint, state_lock, tasks, info)) => {
                        active_endpoint = Some(endpoint);
                        active_room = Some(state_lock);
                        active_tasks = tasks;
                        let _ = event_tx.send(NetEvent::RoomJoined(info));
                    }
                    Err(err) => {
                        warn!("Failed to start iroh room session: {err:#}");
                        let _ = event_tx.send(NetEvent::RoomError(format!(
                            "Falha ao iniciar sala P2P (iroh): {err}"
                        )));
                    }
                }
            }
            NetCommand::AnnounceLocalStream(desc) => {
                if let Some(state_lock) = &active_room {
                    let peers: Vec<mpsc::UnboundedSender<ControlMessage>> = {
                        let mut st = state_lock.write();
                        st.local_streams.insert(desc.wire_stream_id, desc.clone());
                        st.peers.values().map(|p| p.control_tx.clone()).collect()
                    };
                    for tx in peers {
                        let _ = tx.send(ControlMessage::StreamAnnounce(desc.clone()));
                    }
                }
            }
            NetCommand::StopLocalStream { wire_stream_id } => {
                if let Some(state_lock) = &active_room {
                    let peers: Vec<mpsc::UnboundedSender<ControlMessage>> = {
                        let mut st = state_lock.write();
                        st.local_streams.remove(&wire_stream_id);
                        st.peers.values().map(|p| p.control_tx.clone()).collect()
                    };
                    for tx in peers {
                        let _ = tx.send(ControlMessage::StreamStopped { wire_stream_id });
                    }
                }
            }
            NetCommand::SendVideoFrame {
                wire_stream_id,
                timestamp_90khz,
                is_keyframe,
                payload,
            } => {
                if let Some(state_lock) = &active_room {
                    let flags = if is_keyframe { FLAG_KEYFRAME } else { 0 };
                    let payload_bytes = Bytes::from(payload);
                    let frame_wire_bytes =
                        payload_bytes.len() as u64 + UNI_MEDIA_HEADER_LEN as u64;
                    let frame = QueuedVideoFrame {
                        wire_stream_id,
                        timestamp_90khz,
                        flags,
                        payload: payload_bytes,
                    };

                    // Send all video frames for a peer over its single persistent ordered QUIC uni-stream.
                    // This prevents out-of-order P-frames and partial-frame datagram drops while keeping
                    // audio completely isolated on low-latency QUIC datagrams.
                    let mut st = state_lock.write();
                    for peer in st.peers.values_mut() {
                        if is_keyframe {
                            peer.video_skip_until_keyframe.remove(&wire_stream_id);
                        } else if peer.video_skip_until_keyframe.contains(&wire_stream_id) {
                            continue;
                        }
                        match peer.video_tx.try_send(frame.clone()) {
                            Ok(()) => {
                                peer.tx_bytes_window += frame_wire_bytes;
                            }
                            Err(mpsc::error::TrySendError::Full(_)) => {
                                // Peer link is momentarily saturated: skip dependent P-frames
                                // until the next IDR keyframe so latency never builds up.
                                peer.video_skip_until_keyframe.insert(wire_stream_id);
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => {}
                        }
                    }
                }
            }
            NetCommand::SendAudioFrame {
                wire_stream_id,
                timestamp_90khz,
                flags,
                payload,
            } => {
                if let Some(state_lock) = &active_room {
                    let payload_bytes = Bytes::from(payload);
                    let (datagrams, conns): (Vec<Bytes>, Vec<(String, Connection)>) = {
                        let mut st = state_lock.write();
                        if st.peers.is_empty() {
                            continue;
                        }
                        let pkts = st.fragmenter.fragment(
                            MediaKind::Audio,
                            wire_stream_id,
                            timestamp_90khz,
                            flags,
                            &payload_bytes,
                        );
                        let peers = st
                            .peers
                            .iter()
                            .map(|(id, p)| (id.clone(), p.conn.clone()))
                            .collect();
                        (pkts, peers)
                    };

                    for (_, conn) in conns {
                        if conn.max_datagram_size().is_none() {
                            spawn_uni_media_send(
                                conn,
                                MediaKind::Audio,
                                wire_stream_id,
                                timestamp_90khz,
                                flags,
                                payload_bytes.clone(),
                            );
                        } else {
                            let mut failed = false;
                            for dgram in &datagrams {
                                if conn.send_datagram(dgram.clone()).is_err() {
                                    failed = true;
                                    break;
                                }
                            }
                            if failed {
                                spawn_uni_media_send(
                                    conn,
                                    MediaKind::Audio,
                                    wire_stream_id,
                                    timestamp_90khz,
                                    flags,
                                    payload_bytes.clone(),
                                );
                            }
                        }
                    }
                }
            }
            NetCommand::RequestKeyframe {
                peer_id,
                wire_stream_id,
            } => {
                if let Some(state_lock) = &active_room {
                    let tx = state_lock
                        .read()
                        .peers
                        .get(&peer_id)
                        .map(|p| p.control_tx.clone());
                    if let Some(tx) = tx {
                        let _ = tx.send(ControlMessage::KeyframeRequest { wire_stream_id });
                    }
                }
            }
            NetCommand::SendChatText { text } => {
                if let Some(state_lock) = &active_room {
                    let trimmed = text.trim().to_string();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let msg_id = format!("msg-{}-{}", now_ms(), rand::random::<u32>());
                    let timestamp_unix_ms = now_ms();
                    let (sender_name, txs): (String, Vec<mpsc::UnboundedSender<ControlMessage>>) = {
                        let st = state_lock.read();
                        (
                            st.nickname.clone(),
                            st.peers.values().map(|p| p.control_tx.clone()).collect(),
                        )
                    };
                    let wire = ControlMessage::ChatText {
                        id: msg_id.clone(),
                        sender_name: sender_name.clone(),
                        text: trimmed.clone(),
                        timestamp_unix_ms,
                        attachment: None,
                    };
                    for tx in txs {
                        let _ = tx.send(wire.clone());
                    }
                    let _ = event_tx.send(NetEvent::ChatReceived(ChatMessage {
                        id: msg_id,
                        sender_id: "local".into(),
                        sender_name,
                        text: trimmed,
                        timestamp_unix_ms,
                        is_self: true,
                        attachment: None,
                    }));
                }
            }
            NetCommand::SendFile {
                file_path,
                file_name,
                mime_type,
            } => {
                if let Some(state_lock) = &active_room {
                    let (sender_name, conns): (String, Vec<Connection>) = {
                        let st = state_lock.read();
                        (
                            st.nickname.clone(),
                            st.peers.values().map(|p| p.conn.clone()).collect(),
                        )
                    };
                    let event_tx_clone = event_tx.clone();
                    tokio::spawn(async move {
                        if let Ok(meta) = tokio::fs::metadata(&file_path).await {
                            let total_bytes = meta.len();
                            let transfer_id = format!("file-{}-{}", now_ms(), rand::random::<u32>());
                            let timestamp_unix_ms = now_ms();

                            for conn in conns {
                                let path_c = file_path.clone();
                                let name_c = file_name.clone();
                                let mime_c = mime_type.clone();
                                let sender_c = sender_name.clone();
                                let tid_c = transfer_id.clone();
                                tokio::spawn(async move {
                                    if let Err(err) = stream_file_to_peer(
                                        conn,
                                        tid_c,
                                        sender_c,
                                        path_c,
                                        name_c,
                                        mime_c,
                                        total_bytes,
                                        timestamp_unix_ms,
                                    )
                                    .await
                                    {
                                        warn!("File transfer failed: {err:#}");
                                    }
                                });
                            }

                            let is_image = mime_type.starts_with("image/");
                            let _ = event_tx_clone.send(NetEvent::ChatReceived(ChatMessage {
                                id: transfer_id.clone(),
                                sender_id: "local".into(),
                                sender_name,
                                text: String::new(),
                                timestamp_unix_ms,
                                is_self: true,
                                attachment: Some(ChatAttachment {
                                    file_id: transfer_id,
                                    name: file_name,
                                    mime: mime_type,
                                    size_bytes: total_bytes,
                                    is_image,
                                    local_path: Some(file_path.to_string_lossy().to_string()),
                                    inline_bytes: None,
                                    transfer_progress: 1.0,
                                }),
                            }));
                        }
                    });
                }
            }
            NetCommand::SendInlineBytes {
                file_name,
                mime_type,
                data,
            } => {
                if let Some(state_lock) = &active_room {
                    let (sender_name, conns): (String, Vec<Connection>) = {
                        let st = state_lock.read();
                        (
                            st.nickname.clone(),
                            st.peers.values().map(|p| p.conn.clone()).collect(),
                        )
                    };
                    let event_tx_clone = event_tx.clone();
                    let downloads_dir_clone = downloads_dir.clone();
                    tokio::spawn(async move {
                        let _ = tokio::fs::create_dir_all(&downloads_dir_clone).await;
                        let transfer_id = format!("clip-{}-{}", now_ms(), rand::random::<u32>());
                        let saved_path = downloads_dir_clone.join(format!(
                            "{}_{}",
                            transfer_id,
                            sanitize_filename(&file_name)
                        ));
                        let total_bytes = data.len() as u64;
                        let timestamp_unix_ms = now_ms();
                        let _ = tokio::fs::write(&saved_path, &data).await;

                        for conn in conns {
                            let path_c = saved_path.clone();
                            let name_c = file_name.clone();
                            let mime_c = mime_type.clone();
                            let sender_c = sender_name.clone();
                            let tid_c = transfer_id.clone();
                            tokio::spawn(async move {
                                let _ = stream_file_to_peer(
                                    conn,
                                    tid_c,
                                    sender_c,
                                    path_c,
                                    name_c,
                                    mime_c,
                                    total_bytes,
                                    timestamp_unix_ms,
                                )
                                .await;
                            });
                        }

                        let is_image = mime_type.starts_with("image/");
                        let _ = event_tx_clone.send(NetEvent::ChatReceived(ChatMessage {
                            id: transfer_id.clone(),
                            sender_id: "local".into(),
                            sender_name,
                            text: String::new(),
                            timestamp_unix_ms,
                            is_self: true,
                            attachment: Some(ChatAttachment {
                                file_id: transfer_id,
                                name: file_name,
                                mime: mime_type,
                                size_bytes: total_bytes,
                                is_image,
                                local_path: Some(saved_path.to_string_lossy().to_string()),
                                inline_bytes: Some(data),
                                transfer_progress: 1.0,
                            }),
                        }));
                    });
                }
            }
        }
    }

    teardown_room(
        &mut active_endpoint,
        &mut active_room,
        &mut active_tasks,
        &mut recent_local_node_ids,
    )
    .await;
}

async fn teardown_room(
    active_endpoint: &mut Option<Endpoint>,
    active_room: &mut Option<Arc<RwLock<ActiveRoomState>>>,
    active_tasks: &mut Vec<tokio::task::JoinHandle<()>>,
    recent_local_node_ids: &mut HashSet<String>,
) {
    if let Some(state_lock) = active_room.take() {
        let (old_local_id, peers): (String, Vec<(mpsc::UnboundedSender<ControlMessage>, Connection)>) = {
            let st = state_lock.read();
            st.connected_peer_count.store(0, Ordering::Relaxed);
            (
                st.local_node_id.clone(),
                st.peers
                    .values()
                    .map(|p| (p.control_tx.clone(), p.conn.clone()))
                    .collect(),
            )
        };
        if !old_local_id.is_empty() {
            if recent_local_node_ids.len() >= 16 {
                recent_local_node_ids.clear();
            }
            recent_local_node_ids.insert(old_local_id);
        }
        if !peers.is_empty() {
            for (tx, _) in &peers {
                let _ = tx.send(ControlMessage::Goodbye);
            }
            // Brief flush window so remote peers receive `Goodbye` cleanly and drop our old NodeId
            // instead of retrying it after we rejoin with a fresh NodeId.
            tokio::time::sleep(Duration::from_millis(60)).await;
            for (_, conn) in peers {
                conn.close(0u32.into(), b"room-left");
            }
        }
    }
    for task in active_tasks.drain(..) {
        task.abort();
    }
    if let Some(ep) = active_endpoint.take() {
        ep.close().await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_room_session(
    spec: RoomJoinSpec,
    nickname: String,
    profile: NetworkBandwidthProfile,
    resolution: StreamResolution,
    fps: StreamFps,
    ignored_local_ids: Arc<HashSet<String>>,
    event_tx: mpsc::UnboundedSender<NetEvent>,
    downloads_dir: PathBuf,
) -> Result<(
    Endpoint,
    Arc<RwLock<ActiveRoomState>>,
    Vec<tokio::task::JoinHandle<()>>,
    RoomSessionInfo,
)> {
    let (room_name, password, initial_peer_addrs) = match spec {
        RoomJoinSpec::Fixed {
            room_name,
            password,
            bootstrap_nodes,
        } => {
            let addrs = bootstrap_nodes
                .iter()
                .filter_map(|raw| parse_node_addr(raw, None, &[]))
                .collect();
            (room_name, password, addrs)
        }
        RoomJoinSpec::Ticket(t) => {
            let mut addrs: Vec<NodeAddr> = Vec::new();
            let mut seen_ids: HashSet<String> = HashSet::new();
            for pa in &t.peer_addrs {
                let clean_direct = strip_loopback_strs(&pa.direct_addrs);
                if let Some(addr) =
                    parse_node_addr(&pa.node_id, pa.relay_url.as_deref(), &clean_direct)
                {
                    seen_ids.insert(addr.node_id.to_string());
                    addrs.push(addr);
                }
            }
            for raw in &t.peers {
                if let Some(addr) = parse_node_addr(raw, None, &[]) {
                    if seen_ids.insert(addr.node_id.to_string()) {
                        addrs.push(addr);
                    }
                }
            }
            (t.room, t.pass, addrs)
        }
    };

    let keys = DerivedRoomKeys::derive(&room_name, &password);

    let endpoint = Endpoint::builder()
        .discovery_n0()
        .alpns(vec![DISCRAB_ALPN.to_vec(), iroh_gossip::ALPN.to_vec()])
        .bind()
        .await
        .context("failed to bind iroh QUIC endpoint")?;

    let gossip = Gossip::builder()
        .spawn(endpoint.clone())
        .await
        .context("failed to spawn iroh-gossip")?;

    // Wait briefly (up to 5s, typically ~200ms) for home relay URL to resolve so our
    // shareable invite ticket and discovery beacons include direct relay routing immediately.
    let local_addr = wait_for_node_addr(&endpoint, Duration::from_secs(5)).await;
    let local_node_id = endpoint.node_id().to_string();
    let relay_url = local_addr.relay_url().map(|u| u.to_string());
    let local_direct_addrs = filter_wan_direct_addrs(local_addr.direct_addresses().copied());

    let ticket = RoomInviteTicket {
        v: PROTOCOL_VERSION,
        room: keys.normalized_name.clone(),
        pass: password.clone(),
        peers: vec![local_node_id.clone()],
        peer_addrs: vec![TicketPeerAddr {
            node_id: local_node_id.clone(),
            relay_url: relay_url.clone(),
            direct_addrs: local_direct_addrs,
        }],
    };
    let shareable_ticket = encode_invite_ticket(&ticket).map_err(|e| anyhow!(e))?;

    let connected_peer_count = Arc::new(AtomicUsize::new(0));
    let state_lock = Arc::new(RwLock::new(ActiveRoomState::new(
        local_node_id.clone(),
        nickname.clone(),
        keys.clone(),
        profile,
        resolution,
        fps,
        connected_peer_count.clone(),
        ignored_local_ids.clone(),
    )));

    let mut tasks = Vec::new();
    let (discovered_tx, mut discovered_rx) = mpsc::unbounded_channel::<NodeAddr>();
    let (gossip_join_tx, mut gossip_join_rx) = mpsc::unbounded_channel::<NodeId>();

    // 1. Accept loop multiplexing `iroh_gossip::ALPN` and `DISCRAB_ALPN`
    {
        let ep_accept = endpoint.clone();
        let gossip_accept = gossip.clone();
        let state_accept = state_lock.clone();
        let tx_accept = event_tx.clone();
        let dl_accept = downloads_dir.clone();
        let disc_accept = discovered_tx.clone();

        tasks.push(tokio::spawn(async move {
            while let Some(incoming) = ep_accept.accept().await {
                let ep_c = ep_accept.clone();
                let gossip_c = gossip_accept.clone();
                let state_c = state_accept.clone();
                let tx_c = tx_accept.clone();
                let dl_c = dl_accept.clone();
                let disc_c = disc_accept.clone();
                tokio::spawn(async move {
                    let Ok(mut connecting) = incoming.accept() else {
                        return;
                    };
                    let Ok(alpn) = connecting.alpn().await else {
                        return;
                    };
                    let Ok(conn) = connecting.await else {
                        return;
                    };
                    if alpn == iroh_gossip::ALPN {
                        let _ = ProtocolHandler::accept(&gossip_c, conn).await;
                    } else if alpn == DISCRAB_ALPN {
                        handle_discrab_connection(
                            ep_c,
                            conn,
                            false,
                            state_c,
                            tx_c,
                            dl_c,
                            disc_c,
                            None,
                        )
                        .await;
                    }
                });
            }
        }));
    }

    // 2. Seed bootstrap peers from invite ticket (if any) into discovery & gossip
    let mut bootstrap_ids: Vec<NodeId> = Vec::new();
    for addr in initial_peer_addrs {
        if addr.node_id != endpoint.node_id() {
            let _ = endpoint.add_node_addr(addr.clone());
            bootstrap_ids.push(addr.node_id);
            let _ = discovered_tx.send(addr);
        }
    }

    // 3. Automatic zero-server WAN HTTPS rendezvous + LAN/localhost UDP discovery
    let discovery_handles = spawn_room_discovery_tasks(
        endpoint.clone(),
        nickname.clone(),
        keys.clone(),
        discovered_tx.clone(),
        connected_peer_count.clone(),
        ignored_local_ids.clone(),
    );
    tasks.extend(discovery_handles);

    // 4. Unified Discovery Consumer + Outbound Reconnect Watchdog
    {
        let ep_conn = endpoint.clone();
        let state_conn = state_lock.clone();
        let tx_conn = event_tx.clone();
        let dl_conn = downloads_dir.clone();
        let disc_self = discovered_tx.clone();
        let gossip_tx = gossip_join_tx.clone();

        tasks.push(tokio::spawn(async move {
            let mut joined_gossip_ids: HashSet<NodeId> = HashSet::new();
            let mut retry_tick = tokio::time::interval(Duration::from_secs(3));

            loop {
                tokio::select! {
                    maybe_addr = discovered_rx.recv() => {
                        let Some(addr) = maybe_addr else { break };
                        if addr.node_id == ep_conn.node_id() {
                            continue;
                        }
                        let peer_id = addr.node_id.to_string();
                        let (merged_addr, already_connected, should_dial, stagger_ms) = {
                            let mut st = state_conn.write();
                            if st.ignored_local_ids.contains(&peer_id) {
                                continue;
                            }
                            let already_connected = st.peers.contains_key(&peer_id);
                            let can_dial =
                                !already_connected && !st.connecting_peers.contains(&peer_id);
                            let stagger = if st.local_node_id > peer_id { 350 } else { 0 };
                            let is_new = !st.known_peers.contains_key(&peer_id);
                            let now = Instant::now();
                            let entry = st.known_peers.entry(peer_id.clone()).or_insert_with(|| {
                                KnownPeerEntry {
                                    addr: addr.clone(),
                                    last_seen: now,
                                    last_attempt: None,
                                    fail_count: 0,
                                }
                            });
                            let addr_improved =
                                (entry.addr.relay_url().is_none() && addr.relay_url().is_some())
                                    || (addr.relay_url().is_some()
                                        && entry.addr.relay_url() != addr.relay_url())
                                    || (entry.addr.direct_addresses().next().is_none()
                                        && addr.direct_addresses().next().is_some());
                            entry.addr = merge_node_addr(&entry.addr, &addr);
                            entry.last_seen = now;
                            let dial_cooldown_passed = entry
                                .last_attempt
                                .map(|t| now.duration_since(t) >= Duration::from_secs(4))
                                .unwrap_or(true);
                            let do_dial = can_dial && (is_new || addr_improved || dial_cooldown_passed);
                            if is_new || addr_improved {
                                entry.fail_count = 0;
                            }
                            if do_dial {
                                entry.last_attempt = Some(now);
                            }
                            let merged = entry.addr.clone();
                            (merged, already_connected, do_dial, stagger)
                        };

                        if !already_connected {
                            let _ = ep_conn.add_node_addr(merged_addr.clone());
                        }
                        if joined_gossip_ids.insert(merged_addr.node_id) {
                            let _ = gossip_tx.send(merged_addr.node_id);
                        }

                        if should_dial {
                            spawn_outbound_peer_connect(
                                ep_conn.clone(),
                                merged_addr,
                                state_conn.clone(),
                                tx_conn.clone(),
                                dl_conn.clone(),
                                disc_self.clone(),
                                stagger_ms,
                            );
                        }
                    }
                    _ = retry_tick.tick() => {
                        let now = Instant::now();
                        let to_retry: Vec<(NodeAddr, u64)> = {
                            let mut st = state_conn.write();
                            // Keep `last_seen` fresh for all currently connected peers so an
                            // unexpected drop after >5 minutes never prunes them before reconnect.
                            let active_ids: HashSet<String> = st.peers.keys().cloned().collect();
                            for pid in &active_ids {
                                if let Some(entry) = st.known_peers.get_mut(pid) {
                                    entry.last_seen = now;
                                }
                            }
                            // Prune stale unreachable peers after 5 minutes
                            st.known_peers.retain(|pid, entry| {
                                active_ids.contains(pid)
                                    || now.duration_since(entry.last_seen) < Duration::from_secs(300)
                            });

                            let local_id = st.local_node_id.clone();
                            let connected: HashSet<String> = st.peers.keys().cloned().collect();
                            let dialing: HashSet<String> = st.connecting_peers.clone();
                            let mut list = Vec::new();
                            for (pid, entry) in st.known_peers.iter_mut() {
                                if connected.contains(pid) || dialing.contains(pid) {
                                    continue;
                                }
                                let backoff_secs = match entry.fail_count {
                                    0 => 3,
                                    1 => 5,
                                    2 => 8,
                                    3 => 12,
                                    _ => 15,
                                };
                                let due = entry
                                    .last_attempt
                                    .map(|t| now.duration_since(t) >= Duration::from_secs(backoff_secs))
                                    .unwrap_or(true);
                                if due {
                                    entry.last_attempt = Some(now);
                                    let stagger = if local_id > *pid { 250 } else { 0 };
                                    list.push((entry.addr.clone(), stagger));
                                }
                            }
                            list
                        };

                        for (addr, stagger) in to_retry {
                            let _ = ep_conn.add_node_addr(addr.clone());
                            spawn_outbound_peer_connect(
                                ep_conn.clone(),
                                addr,
                                state_conn.clone(),
                                tx_conn.clone(),
                                dl_conn.clone(),
                                disc_self.clone(),
                                stagger,
                            );
                        }
                    }
                }
            }
        }));
    }

    // 5. Join `iroh-gossip` swarm topic derived from room name + password
    let topic_id = TopicId::from_bytes(keys.gossip_topic_id);
    match gossip.subscribe(topic_id, bootstrap_ids) {
        Ok(topic) => {
            let (gossip_sender, mut gossip_receiver) = topic.split();

            let ep_beacon = endpoint.clone();
            let keys_beacon = keys.clone();
            let nick_beacon = nickname.clone();
            tasks.push(tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(6));
                loop {
                    tokio::select! {
                        _ = ticker.tick() => {
                            let addr = ep_beacon
                                .node_addr()
                                .await
                                .unwrap_or_else(|_| NodeAddr::new(ep_beacon.node_id()));
                            let node_id_str = ep_beacon.node_id().to_string();
                            let direct_addrs = filter_wan_direct_addrs(addr.direct_addresses().copied());
                            let beacon = build_signed_beacon(
                                &node_id_str,
                                &nick_beacon,
                                addr.relay_url().map(|u| u.to_string()),
                                direct_addrs,
                                &keys_beacon,
                            );
                            if let Ok(bytes) = postcard::to_allocvec(&beacon) {
                                let _ = gossip_sender.broadcast(Bytes::from(bytes)).await;
                            }
                        }
                        maybe_peer = gossip_join_rx.recv() => {
                            match maybe_peer {
                                Some(peer_node_id) => {
                                    let _ = gossip_sender.join_peers(vec![peer_node_id]).await;
                                }
                                None => break,
                            }
                        }
                    }
                }
            }));

            let ep_gossip = endpoint.clone();
            let keys_gossip = keys.clone();
            let disc_gossip = discovered_tx.clone();
            let ignored_gossip = ignored_local_ids.clone();
            tasks.push(tokio::spawn(async move {
                let local_id = ep_gossip.node_id().to_string();
                while let Some(evt_res) = gossip_receiver.next().await {
                    let Ok(evt) = evt_res else { continue };
                    if let GossipNetEvent::Gossip(GossipEvent::Received(msg)) = evt {
                        let Ok(beacon) = postcard::from_bytes::<GossipBeacon>(&msg.content) else {
                            continue;
                        };
                        if let Some(addr) =
                            verify_beacon_to_node_addr(&beacon, &local_id, &keys_gossip)
                        {
                            if !ignored_gossip.contains(&addr.node_id.to_string()) {
                                let _ = disc_gossip.send(addr);
                            }
                        }
                    }
                }
            }));
        }
        Err(err) => {
            warn!("iroh-gossip subscribe failed (WAN/LAN/ticket discovery still active): {err:#}");
        }
    }

    // 6. Periodic telemetry, address-change broadcast & Anti-Ping controller loop (every 2s)
    {
        let ep_stats = endpoint.clone();
        let state_stats = state_lock.clone();
        let tx_stats = event_tx.clone();
        let mut last_broadcast_relay = relay_url.clone();
        tasks.push(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(2));
            let mut probe_nonce = 1u64;
            loop {
                ticker.tick().await;
                probe_nonce = probe_nonce.wrapping_add(1);
                let sent_ms = now_ms();

                // If our home relay resolved/switched while in the room, broadcast our updated
                // address to connected peers so PeerList forwards always carry a valid relay URL.
                let updated_self_wire = if probe_nonce % 3 == 0 {
                    if let Ok(cur_addr) = ep_stats.node_addr().await {
                        let cur_relay = cur_addr.relay_url().map(|u| u.to_string());
                        if cur_relay.is_some() && cur_relay != last_broadcast_relay {
                            last_broadcast_relay = cur_relay;
                            Some(node_addr_to_wire(&cur_addr))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };

                let (health_snapshot, new_bitrate) = {
                    let mut st = state_stats.write();
                    let mut max_rtt = 0u32;
                    let mut max_loss = 0.0f32;
                    let mut health_list = Vec::with_capacity(st.peers.len());

                    for peer in st.peers.values_mut() {
                        let _ = peer.control_tx.send(ControlMessage::PingProbe {
                            nonce: probe_nonce,
                            sent_ms,
                        });
                        if let Some(ref self_wire) = updated_self_wire {
                            let _ = peer
                                .control_tx
                                .send(ControlMessage::PeerList(vec![self_wire.clone()]));
                        }
                        peer.tx_kbps = ((peer.tx_bytes_window as f64 * 8.0) / 2000.0) as u32;
                        peer.rx_kbps = ((peer.rx_bytes_window as f64 * 8.0) / 2000.0) as u32;
                        peer.tx_bytes_window = 0;
                        peer.rx_bytes_window = 0;

                        let quic_rtt = (peer.conn.rtt().as_secs_f64() * 1000.0) as u32;
                        if quic_rtt > 0 {
                            peer.rtt_ms = if peer.rtt_ms == 0 {
                                quic_rtt
                            } else {
                                (peer.rtt_ms * 6 + quic_rtt * 4) / 10
                            };
                        }

                        max_rtt = max_rtt.max(peer.rtt_ms);
                        max_loss = max_loss.max(peer.loss_pct);

                        health_list.push(PeerHealth {
                            peer_id: peer.peer_id.clone(),
                            nickname: peer.nickname.clone(),
                            path: peer.path,
                            rtt_ms: peer.rtt_ms,
                            tx_kbps: peer.tx_kbps,
                            rx_kbps: peer.rx_kbps,
                            packet_loss_pct: peer.loss_pct,
                            active_streams: peer.active_streams.len(),
                            authenticated: true,
                        });
                    }

                    let peer_count = st.peers.len();
                    let res = st.current_res;
                    let fps = st.current_fps;
                    let bitrate = if peer_count > 0 {
                        Some(
                            st.anti_ping
                                .compute_video_bitrate_kbps(res, fps, peer_count, max_rtt, max_loss)
                                * 1000,
                        )
                    } else {
                        None
                    };

                    (health_list, bitrate)
                };

                let _ = tx_stats.send(NetEvent::PeerHealthUpdated(health_snapshot));
                if let Some(bitrate_bps) = new_bitrate {
                    let _ = tx_stats.send(NetEvent::TargetVideoBitrateChanged { bitrate_bps });
                }
            }
        }));
    }

    let info = RoomSessionInfo {
        room_name: keys.normalized_name,
        password,
        local_node_id,
        shareable_ticket,
        relay_url,
    };

    info!("DisCrab V2 room joined via iroh: {}", info.local_node_id);
    Ok((endpoint, state_lock, tasks, info))
}

async fn wait_for_node_addr(endpoint: &Endpoint, max_wait: Duration) -> NodeAddr {
    let deadline = Instant::now() + max_wait;
    let mut best = endpoint
        .node_addr()
        .await
        .unwrap_or_else(|_| NodeAddr::new(endpoint.node_id()));
    while best.relay_url().is_none() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(150)).await;
        if let Ok(addr) = endpoint.node_addr().await {
            best = addr;
            if best.relay_url().is_some() {
                break;
            }
        }
    }
    best
}

fn merge_node_addr(existing: &NodeAddr, incoming: &NodeAddr) -> NodeAddr {
    let mut merged = NodeAddr::new(existing.node_id);
    if let Some(relay) = incoming.relay_url().or_else(|| existing.relay_url()) {
        merged = merged.with_relay_url(relay.clone());
    }
    let mut direct: Vec<SocketAddr> = Vec::new();
    for addr in incoming
        .direct_addresses()
        .chain(existing.direct_addresses())
        .copied()
    {
        if !direct.contains(&addr) {
            direct.push(addr);
            if direct.len() >= 8 {
                break;
            }
        }
    }
    if !direct.is_empty() {
        merged = merged.with_direct_addresses(direct);
    }
    merged
}

fn strip_loopback_strs(addrs: &[String]) -> Vec<String> {
    addrs
        .iter()
        .filter(|s| {
            s.trim()
                .parse::<SocketAddr>()
                .map(|sa| !sa.ip().is_loopback())
                .unwrap_or(false)
        })
        .cloned()
        .collect()
}

fn node_addr_to_wire(addr: &NodeAddr) -> KnownPeerWire {
    KnownPeerWire {
        node_id: addr.node_id.to_string(),
        relay_url: addr.relay_url().map(|u| u.to_string()),
        direct_addrs: filter_wan_direct_addrs(addr.direct_addresses().copied()),
    }
}

/// RAII guard that keeps `peer_id` in `connecting_peers` across the entire QUIC dial AND
/// application-level `RoomAuth` handshake, preventing duplicate concurrent dials.
struct ConnectingGuard {
    peer_id: String,
    state_lock: Arc<RwLock<ActiveRoomState>>,
    active: bool,
}

impl ConnectingGuard {
    fn disarm_locked(&mut self, st: &mut ActiveRoomState) {
        if self.active {
            st.connecting_peers.remove(&self.peer_id);
            self.active = false;
        }
    }
}

impl Drop for ConnectingGuard {
    fn drop(&mut self) {
        if self.active {
            self.state_lock
                .write()
                .connecting_peers
                .remove(&self.peer_id);
            self.active = false;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_outbound_peer_connect(
    endpoint: Endpoint,
    addr: NodeAddr,
    state_lock: Arc<RwLock<ActiveRoomState>>,
    event_tx: mpsc::UnboundedSender<NetEvent>,
    downloads_dir: PathBuf,
    discovered_tx: mpsc::UnboundedSender<NodeAddr>,
    stagger_ms: u64,
) {
    let peer_id = addr.node_id.to_string();
    {
        let mut st = state_lock.write();
        if st.peers.contains_key(&peer_id) || st.connecting_peers.contains(&peer_id) {
            return;
        }
        st.connecting_peers.insert(peer_id.clone());
    }

    let guard = ConnectingGuard {
        peer_id: peer_id.clone(),
        state_lock: state_lock.clone(),
        active: true,
    };

    tokio::spawn(async move {
        let mut guard = guard;
        if stagger_ms > 0 {
            tokio::time::sleep(Duration::from_millis(stagger_ms)).await;
            if state_lock.read().peers.contains_key(&peer_id) {
                drop(guard);
                return;
            }
        }

        let _ = endpoint.add_node_addr(addr.clone());
        let connect_res = tokio::time::timeout(
            Duration::from_secs(12),
            endpoint.connect(addr, DISCRAB_ALPN),
        )
        .await;

        match connect_res {
            Ok(Ok(conn)) => {
                handle_discrab_connection(
                    endpoint,
                    conn,
                    true,
                    state_lock,
                    event_tx,
                    downloads_dir,
                    discovered_tx,
                    Some(guard),
                )
                .await;
            }
            Ok(Err(err)) => {
                {
                    let mut st = state_lock.write();
                    guard.disarm_locked(&mut st);
                    if let Some(entry) = st.known_peers.get_mut(&peer_id) {
                        entry.fail_count = entry.fail_count.saturating_add(1);
                    }
                }
                debug!("Failed outbound QUIC connect to {peer_id}: {err:#}");
            }
            Err(_) => {
                {
                    let mut st = state_lock.write();
                    guard.disarm_locked(&mut st);
                    if let Some(entry) = st.known_peers.get_mut(&peer_id) {
                        entry.fail_count = entry.fail_count.saturating_add(1);
                    }
                }
                debug!("Timed out outbound QUIC connect to {peer_id}");
            }
        }
    });
}

fn spawn_uni_media_send(
    conn: Connection,
    kind: MediaKind,
    stream_id: u16,
    timestamp_90khz: u32,
    flags: u8,
    payload: Bytes,
) {
    tokio::spawn(async move {
        let Ok(mut send) = conn.open_uni().await else {
            return;
        };
        let header = UniMediaHeader {
            kind,
            stream_id,
            flags,
            timestamp_90khz,
            payload_len: payload.len() as u32,
        };
        if send.write_all(&header.encode()).await.is_err() {
            return;
        }
        if send.write_all(&payload).await.is_err() {
            return;
        }
        let _ = send.finish();
    });
}

#[allow(clippy::too_many_arguments)]
async fn handle_discrab_connection(
    endpoint: Endpoint,
    conn: Connection,
    is_initiator: bool,
    state_lock: Arc<RwLock<ActiveRoomState>>,
    event_tx: mpsc::UnboundedSender<NetEvent>,
    downloads_dir: PathBuf,
    discovered_tx: mpsc::UnboundedSender<NodeAddr>,
    mut connecting_guard: Option<ConnectingGuard>,
) {
    let Ok(remote_node_id) = conn.remote_node_id() else {
        conn.close(1u32.into(), b"missing-node-id");
        return;
    };
    let peer_id = remote_node_id.to_string();

    let auth_result = if is_initiator {
        perform_initiator_handshake(&conn, &state_lock).await
    } else {
        perform_responder_handshake(&conn, &peer_id, &state_lock).await
    };

    let (mut send_stream, mut recv_stream, remote_nickname, remote_streams) = match auth_result {
        Ok(v) => v,
        Err(err) => {
            warn!("DisCrab room auth failed for {peer_id}: {err:#}");
            conn.close(2u32.into(), b"auth-failed");
            return;
        }
    };

    let (control_tx, mut control_rx) = mpsc::unbounded_channel::<ControlMessage>();
    let (video_tx, mut video_rx) = mpsc::channel::<QueuedVideoFrame>(24);
    let path = if conn.rtt() < Duration::from_millis(50) {
        PeerPathKind::DirectUdp
    } else {
        PeerPathKind::Relay
    };

    let local_addr_now = endpoint
        .node_addr()
        .await
        .unwrap_or_else(|_| NodeAddr::new(endpoint.node_id()));

    let (
        my_conn_id,
        replaced_existing,
        peer_list_for_new,
        notify_existing,
        local_stream_ids,
        immediate_bitrate_bps,
        health_snapshot,
    ) = {
        let mut st = state_lock.write();
        // Deterministic simultaneous-open tie-breaker: both sides agree that the connection
        // initiated by the lexicographically smaller NodeId is canonical, preventing double-drops.
        let is_canonical = if is_initiator {
            st.local_node_id < peer_id
        } else {
            peer_id < st.local_node_id
        };

        let mut old_conn_to_close: Option<Connection> = None;
        let mut replaced = false;

        if let Some(existing) = st.peers.get(&peer_id) {
            if should_replace_existing_connection(
                is_canonical,
                existing.is_canonical,
                existing.connected_at.elapsed(),
                existing.last_activity_at.elapsed(),
                existing.conn.close_reason().is_some(),
            ) {
                old_conn_to_close = Some(existing.conn.clone());
                replaced = true;
            } else {
                if let Some(g) = connecting_guard.as_mut() {
                    g.disarm_locked(&mut st);
                }
                conn.close(0u32.into(), b"duplicate-connection");
                return;
            }
        }

        let my_conn_id = st.alloc_conn_id();
        let peer_known_addr = st
            .known_peers
            .get(&peer_id)
            .map(|e| e.addr.clone())
            .unwrap_or_else(|| NodeAddr::new(remote_node_id));

        if let Some(entry) = st.known_peers.get_mut(&peer_id) {
            entry.fail_count = 0;
            entry.last_seen = Instant::now();
        } else {
            st.known_peers.insert(
                peer_id.clone(),
                KnownPeerEntry {
                    addr: peer_known_addr.clone(),
                    last_seen: Instant::now(),
                    last_attempt: None,
                    fail_count: 0,
                },
            );
        }

        let now = Instant::now();
        st.peers.insert(
            peer_id.clone(),
            ConnectedPeer {
                conn_id: my_conn_id,
                is_canonical,
                connected_at: now,
                last_activity_at: now,
                peer_id: peer_id.clone(),
                nickname: remote_nickname.clone(),
                conn: conn.clone(),
                known_addr: peer_known_addr.clone(),
                control_tx: control_tx.clone(),
                video_tx: video_tx.clone(),
                video_skip_until_keyframe: HashSet::new(),
                rtt_ms: (conn.rtt().as_secs_f64() * 1000.0) as u32,
                loss_pct: 0.0,
                tx_bytes_window: 0,
                rx_bytes_window: 0,
                tx_kbps: 0,
                rx_kbps: 0,
                path,
                active_streams: remote_streams.clone(),
            },
        );
        st.connected_peer_count
            .store(st.peers.len(), Ordering::Relaxed);
        if let Some(g) = connecting_guard.as_mut() {
            g.disarm_locked(&mut st);
        }

        if let Some(old_conn) = old_conn_to_close {
            old_conn.close(0u32.into(), b"replaced-by-canonical");
        }

        // Build full mesh PeerList for the newly connected peer (all other peers + ourselves)
        let mut peer_list_for_new: Vec<KnownPeerWire> = st
            .peers
            .values()
            .filter(|p| p.peer_id != peer_id)
            .map(|p| node_addr_to_wire(&p.known_addr))
            .collect();
        peer_list_for_new.push(node_addr_to_wire(&local_addr_now));

        // Announce this newly connected peer to all other already-connected peers
        let new_peer_wire = node_addr_to_wire(&peer_known_addr);
        let notify_existing: Vec<(mpsc::UnboundedSender<ControlMessage>, KnownPeerWire)> = st
            .peers
            .values()
            .filter(|p| p.peer_id != peer_id)
            .map(|p| (p.control_tx.clone(), new_peer_wire.clone()))
            .collect();

        let local_stream_ids: Vec<u16> = st.local_streams.keys().copied().collect();
        // Immediately rebalance target video bitrate for the new watcher count BEFORE requesting
        // an IDR keyframe so adding a 3rd peer never spikes upload bandwidth and drops existing peers.
        let immediate_bitrate_bps = if !local_stream_ids.is_empty() && !st.peers.is_empty() {
            let max_rtt = st.peers.values().map(|p| p.rtt_ms).max().unwrap_or(30);
            let max_loss = st
                .peers
                .values()
                .map(|p| p.loss_pct)
                .fold(0.0f32, f32::max);
            let peer_count = st.peers.len();
            let res = st.current_res;
            let fps = st.current_fps;
            Some(
                st.anti_ping
                    .compute_video_bitrate_kbps(res, fps, peer_count, max_rtt, max_loss)
                    * 1000,
            )
        } else {
            None
        };
        let health_snapshot = st.snapshot_peer_health();

        (
            my_conn_id,
            replaced,
            peer_list_for_new,
            notify_existing,
            local_stream_ids,
            immediate_bitrate_bps,
            health_snapshot,
        )
    };
    drop(connecting_guard);

    // Exchange mesh PeerLists so every peer automatically connects to the full room
    if !peer_list_for_new.is_empty() {
        let _ = control_tx.send(ControlMessage::PeerList(peer_list_for_new));
    }
    for (other_tx, wire) in notify_existing {
        let _ = other_tx.send(ControlMessage::PeerList(vec![wire]));
    }

    if !replaced_existing {
        let _ = event_tx.send(NetEvent::PeerConnected {
            peer_id: peer_id.clone(),
            nickname: remote_nickname.clone(),
        });
    }
    let _ = event_tx.send(NetEvent::PeerHealthUpdated(health_snapshot));
    if let Some(bitrate_bps) = immediate_bitrate_bps {
        let _ = event_tx.send(NetEvent::TargetVideoBitrateChanged { bitrate_bps });
    }

    // Request immediate IDR keyframes from any active remote streams so video renders instantly
    for desc in remote_streams {
        let wire_id = desc.wire_stream_id;
        let _ = event_tx.send(NetEvent::RemoteStreamAnnounced {
            peer_id: peer_id.clone(),
            descriptor: desc,
        });
        let _ = control_tx.send(ControlMessage::KeyframeRequest {
            wire_stream_id: wire_id,
        });
    }

    // Trigger immediate IDR keyframes for our own active local streams so the new peer sees video instantly
    for wire_stream_id in local_stream_ids {
        let _ = event_tx.send(NetEvent::KeyframeRequested { wire_stream_id });
    }

    let (writer_err_tx, mut writer_err_rx) = oneshot::channel::<()>();
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = control_rx.recv().await {
            if write_control_frame(&mut send_stream, &msg).await.is_err() {
                let _ = writer_err_tx.send(());
                break;
            }
            if matches!(msg, ControlMessage::Goodbye) {
                let _ = send_stream.finish();
                break;
            }
        }
    });

    // Persistent ordered QUIC unidirectional video stream writer for this peer.
    let video_conn = conn.clone();
    let video_writer_task = tokio::spawn(async move {
        let mut send_opt: Option<SendStream> = None;
        while let Some(frame) = video_rx.recv().await {
            if send_opt.is_none() {
                match video_conn.open_uni().await {
                    Ok(s) => send_opt = Some(s),
                    Err(_) => break,
                }
            }
            if let Some(send) = send_opt.as_mut() {
                let header = UniMediaHeader {
                    kind: MediaKind::Video,
                    stream_id: frame.wire_stream_id,
                    flags: frame.flags,
                    timestamp_90khz: frame.timestamp_90khz,
                    payload_len: frame.payload.len() as u32,
                };
                let header_bytes = header.encode();
                if send.write_all(&header_bytes).await.is_err()
                    || send.write_all(&frame.payload).await.is_err()
                {
                    send_opt = None;
                }
            }
        }
        if let Some(mut send) = send_opt {
            let _ = send.finish();
        }
    });

    let dgram_conn = conn.clone();
    let dgram_peer_id = peer_id.clone();
    let dgram_state = state_lock.clone();
    let dgram_tx = event_tx.clone();
    let dgram_task = tokio::spawn(async move {
        let mut reassembler = FrameReassembler::default();
        let mut last_loss_sync = Instant::now();
        while let Ok(dgram) = dgram_conn.read_datagram().await {
            let dgram_len = dgram.len() as u64;
            if let Some(peer) = dgram_state.write().peers.get_mut(&dgram_peer_id) {
                peer.rx_bytes_window += dgram_len;
                peer.last_activity_at = Instant::now();
            }
            if let Some(frame) = reassembler.push_datagram(&dgram) {
                let _ = dgram_tx.send(NetEvent::MediaReceived(IncomingMediaPacket {
                    peer_id: dgram_peer_id.clone(),
                    kind: frame.kind,
                    wire_stream_id: frame.stream_id,
                    frame_seq: frame.frame_seq,
                    timestamp_90khz: frame.timestamp_90khz,
                    flags: frame.flags,
                    payload: frame.payload,
                }));
            }
            if last_loss_sync.elapsed() >= Duration::from_secs(1) {
                last_loss_sync = Instant::now();
                let loss_pct = reassembler.estimated_loss_pct();
                if let Some(peer) = dgram_state.write().peers.get_mut(&dgram_peer_id) {
                    peer.loss_pct = loss_pct;
                }
            }
        }
    });

    // Reliable unidirectional media receiver: handles both persistent ordered video streams
    // (multiple back-to-back UniMediaHeader + payload frames) and single-frame audio fallbacks.
    let uni_conn = conn.clone();
    let uni_peer_id = peer_id.clone();
    let uni_state = state_lock.clone();
    let uni_tx = event_tx.clone();
    let uni_media_task = tokio::spawn(async move {
        let mut uni_seq = 0u32;
        while let Ok(mut recv) = uni_conn.accept_uni().await {
            uni_seq = uni_seq.wrapping_add(1);
            let mut local_seq = uni_seq;
            let pid = uni_peer_id.clone();
            let st = uni_state.clone();
            let tx = uni_tx.clone();
            tokio::spawn(async move {
                loop {
                    let mut hdr_buf = [0u8; UNI_MEDIA_HEADER_LEN];
                    if recv.read_exact(&mut hdr_buf).await.is_err() {
                        break;
                    }
                    let Some(hdr) = UniMediaHeader::decode(&hdr_buf) else {
                        break;
                    };
                    let mut payload = vec![0u8; hdr.payload_len as usize];
                    if recv.read_exact(&mut payload).await.is_err() {
                        break;
                    }
                    let rx_bytes = (UNI_MEDIA_HEADER_LEN + payload.len()) as u64;
                    if let Some(peer) = st.write().peers.get_mut(&pid) {
                        peer.rx_bytes_window += rx_bytes;
                        peer.last_activity_at = Instant::now();
                    }
                    let _ = tx.send(NetEvent::MediaReceived(IncomingMediaPacket {
                        peer_id: pid.clone(),
                        kind: hdr.kind,
                        wire_stream_id: hdr.stream_id,
                        frame_seq: local_seq,
                        timestamp_90khz: hdr.timestamp_90khz,
                        flags: hdr.flags,
                        payload,
                    }));
                    local_seq = local_seq.wrapping_add(1);
                }
            });
        }
    });

    let file_conn = conn.clone();
    let file_peer_id = peer_id.clone();
    let file_tx = event_tx.clone();
    let file_dl = downloads_dir.clone();
    let file_task = tokio::spawn(async move {
        while let Ok((_send, recv)) = file_conn.accept_bi().await {
            let pid = file_peer_id.clone();
            let tx = file_tx.clone();
            let dl = file_dl.clone();
            tokio::spawn(async move {
                if let Err(err) = receive_file_stream(recv, pid, tx, dl).await {
                    debug!("Incoming file stream ended: {err:#}");
                }
            });
        }
    });

    let (liveness_tx, mut liveness_rx) = oneshot::channel::<()>();
    let live_state = state_lock.clone();
    let live_peer_id = peer_id.clone();
    let liveness_task = tokio::spawn(async move {
        let mut check = tokio::time::interval(Duration::from_secs(3));
        loop {
            check.tick().await;
            let timed_out = live_state
                .read()
                .peers
                .get(&live_peer_id)
                .map(|p| {
                    p.conn_id == my_conn_id
                        && p.last_activity_at.elapsed() >= CONTROL_LIVENESS_TIMEOUT
                })
                .unwrap_or(true);
            if timed_out {
                let _ = liveness_tx.send(());
                break;
            }
        }
    });

    let mut received_goodbye = false;
    loop {
        let read_res = tokio::select! {
            res = read_control_frame_typed(&mut recv_stream) => res,
            _ = &mut writer_err_rx => {
                info!("Control writer failed for {peer_id}; closing connection for clean reconnect");
                conn.close(3u32.into(), b"control-write-failed");
                break;
            }
            _ = &mut liveness_rx => {
                warn!(
                    "Control liveness timeout (>{}s) for {peer_id}; closing zombie connection",
                    CONTROL_LIVENESS_TIMEOUT.as_secs()
                );
                conn.close(4u32.into(), b"liveness-timeout");
                break;
            }
        };

        let msg = match read_res {
            Ok(m) => m,
            Err(ControlReadError::Decode(err)) => {
                warn!("Skipping undecodable control frame from {peer_id}: {err:#}");
                continue;
            }
            Err(ControlReadError::Transport(err)) => {
                info!(
                    "Control stream ended for {peer_id} (reason: {:?}): {err:#}",
                    conn.close_reason()
                );
                break;
            }
        };

        if let Some(peer) = state_lock.write().peers.get_mut(&peer_id) {
            if peer.conn_id == my_conn_id {
                peer.last_activity_at = Instant::now();
            }
        }

        match msg {
            ControlMessage::StreamAnnounce(desc) => {
                let wire_id = desc.wire_stream_id;
                if let Some(peer) = state_lock.write().peers.get_mut(&peer_id) {
                    peer.active_streams
                        .retain(|s| s.wire_stream_id != desc.wire_stream_id);
                    peer.active_streams.push(desc.clone());
                }
                let _ = event_tx.send(NetEvent::RemoteStreamAnnounced {
                    peer_id: peer_id.clone(),
                    descriptor: desc,
                });
                let _ = control_tx.send(ControlMessage::KeyframeRequest {
                    wire_stream_id: wire_id,
                });
            }
            ControlMessage::StreamStopped { wire_stream_id } => {
                if let Some(peer) = state_lock.write().peers.get_mut(&peer_id) {
                    peer.active_streams
                        .retain(|s| s.wire_stream_id != wire_stream_id);
                }
                let _ = event_tx.send(NetEvent::RemoteStreamStopped {
                    peer_id: peer_id.clone(),
                    wire_stream_id,
                });
            }
            ControlMessage::KeyframeRequest { wire_stream_id } => {
                let _ = event_tx.send(NetEvent::KeyframeRequested { wire_stream_id });
            }
            ControlMessage::ChatText {
                id,
                sender_name,
                text,
                timestamp_unix_ms,
                attachment,
            } => {
                let _ = event_tx.send(NetEvent::ChatReceived(ChatMessage {
                    id,
                    sender_id: peer_id.clone(),
                    sender_name,
                    text,
                    timestamp_unix_ms,
                    is_self: false,
                    attachment,
                }));
            }
            ControlMessage::PingProbe { nonce, sent_ms } => {
                let _ = control_tx.send(ControlMessage::PongProbe { nonce, sent_ms });
            }
            ControlMessage::PongProbe { sent_ms, .. } => {
                let rtt = now_ms().saturating_sub(sent_ms) as u32;
                let mut st = state_lock.write();
                if let Some(peer) = st.peers.get_mut(&peer_id) {
                    peer.rtt_ms = rtt;
                }
                if let Some(entry) = st.known_peers.get_mut(&peer_id) {
                    entry.last_seen = Instant::now();
                }
            }
            ControlMessage::PeerList(peers) => {
                let mut enriched_forwards: Vec<(mpsc::UnboundedSender<ControlMessage>, KnownPeerWire)> =
                    Vec::new();
                for wire in peers {
                    let clean_direct = strip_loopback_strs(&wire.direct_addrs);
                    if let Some(addr) = parse_node_addr(
                        &wire.node_id,
                        wire.relay_url.as_deref(),
                        &clean_direct,
                    ) {
                        if addr.node_id == remote_node_id {
                            // Update our stored address for this connected peer with their freshest relay/direct info.
                            // If this enriches an initially empty/stale address (e.g. inbound 3rd peer),
                            // forward it immediately to all other connected peers so the full mesh forms.
                            let mut st = state_lock.write();
                            let mut forward_wire: Option<KnownPeerWire> = None;
                            if let Some(p) = st.peers.get_mut(&peer_id) {
                                let improved = (p.known_addr.relay_url().is_none()
                                    && addr.relay_url().is_some())
                                    || (addr.relay_url().is_some()
                                        && p.known_addr.relay_url() != addr.relay_url())
                                    || (p.known_addr.direct_addresses().next().is_none()
                                        && addr.direct_addresses().next().is_some());
                                p.known_addr = merge_node_addr(&p.known_addr, &addr);
                                if improved {
                                    forward_wire = Some(node_addr_to_wire(&p.known_addr));
                                }
                            }
                            if let Some(entry) = st.known_peers.get_mut(&peer_id) {
                                entry.addr = merge_node_addr(&entry.addr, &addr);
                                entry.last_seen = Instant::now();
                            }
                            if let Some(fw) = forward_wire {
                                for other in st.peers.values() {
                                    if other.peer_id != peer_id {
                                        enriched_forwards
                                            .push((other.control_tx.clone(), fw.clone()));
                                    }
                                }
                            }
                        } else if addr.node_id != endpoint.node_id() {
                            let _ = discovered_tx.send(addr);
                        }
                    }
                }
                for (other_tx, fw) in enriched_forwards {
                    let _ = other_tx.send(ControlMessage::PeerList(vec![fw]));
                }
            }
            ControlMessage::Goodbye => {
                received_goodbye = true;
                break;
            }
            _ => {}
        }
    }

    liveness_task.abort();
    writer_task.abort();
    video_writer_task.abort();
    dgram_task.abort();
    uni_media_task.abort();
    file_task.abort();

    let (removed, health_after) = {
        let mut st = state_lock.write();
        let is_active_conn = st
            .peers
            .get(&peer_id)
            .map(|p| p.conn_id == my_conn_id)
            .unwrap_or(false);
        if is_active_conn {
            let rem = st.peers.remove(&peer_id);
            st.connected_peer_count
                .store(st.peers.len(), Ordering::Relaxed);
            if received_goodbye {
                st.known_peers.remove(&peer_id);
            } else if let Some(entry) = st.known_peers.get_mut(&peer_id) {
                // Unexpected drop: refresh `last_seen` and clear backoff so the watchdog
                // reconnects within <=3s instead of pruning a peer that was connected >5m.
                entry.last_seen = Instant::now();
                entry.fail_count = 0;
                entry.last_attempt = None;
            }
            let health = st.snapshot_peer_health();
            (rem, Some(health))
        } else {
            (None, None)
        }
    };

    if let Some(peer) = removed {
        for s in peer.active_streams {
            let _ = event_tx.send(NetEvent::RemoteStreamStopped {
                peer_id: peer_id.clone(),
                wire_stream_id: s.wire_stream_id,
            });
        }
        let _ = event_tx.send(NetEvent::PeerDisconnected {
            peer_id,
            nickname: peer.nickname,
        });
    }
    if let Some(health) = health_after {
        let _ = event_tx.send(NetEvent::PeerHealthUpdated(health));
    }
}

fn should_replace_existing_connection(
    is_canonical: bool,
    existing_is_canonical: bool,
    connected_elapsed: Duration,
    last_activity_elapsed: Duration,
    existing_closing: bool,
) -> bool {
    if existing_closing || last_activity_elapsed >= HALF_OPEN_REPLACE_IDLE {
        return true;
    }
    // Only replace an existing non-canonical connection during a true simultaneous-open
    // race (<4s after connect). Never tear down an already-established healthy session.
    let in_race_window = connected_elapsed < Duration::from_secs(4);
    is_canonical && !existing_is_canonical && in_race_window
}

async fn perform_initiator_handshake(
    conn: &Connection,
    state_lock: &Arc<RwLock<ActiveRoomState>>,
) -> Result<(SendStream, RecvStream, String, Vec<StreamDescriptor>)> {
    let (mut send, mut recv) = tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.open_bi())
        .await
        .context("open_bi handshake timeout")??;
    let auth_msg = {
        let st = state_lock.read();
        let mut nonce = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut nonce);
        let auth_mac = st.keys.compute_auth_mac(&st.local_node_id, &nonce);
        ControlMessage::RoomAuth {
            protocol_version: PROTOCOL_VERSION,
            nickname: st.nickname.clone(),
            nonce,
            auth_mac,
            active_streams: st.local_streams.values().cloned().collect(),
        }
    };
    write_control_frame(&mut send, &auth_msg).await?;

    let reply = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_control_frame(&mut recv))
        .await
        .context("handshake timeout")??;

    match reply {
        ControlMessage::RoomAuthAck {
            accepted: true,
            nickname,
            active_streams,
            ..
        } => Ok((send, recv, nickname, active_streams)),
        ControlMessage::RoomAuthAck { reason, .. } => {
            Err(anyhow!(reason.unwrap_or_else(|| "Senha incorreta".into())))
        }
        _ => Err(anyhow!("Unexpected handshake response")),
    }
}

async fn perform_responder_handshake(
    conn: &Connection,
    remote_peer_id: &str,
    state_lock: &Arc<RwLock<ActiveRoomState>>,
) -> Result<(SendStream, RecvStream, String, Vec<StreamDescriptor>)> {
    let (mut send, mut recv) = tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.accept_bi())
        .await
        .context("accept_bi handshake timeout")??;
    let incoming = tokio::time::timeout(HANDSHAKE_TIMEOUT, read_control_frame(&mut recv))
        .await
        .context("handshake timeout")??;

    match incoming {
        ControlMessage::RoomAuth {
            protocol_version,
            nickname,
            nonce,
            auth_mac,
            active_streams,
        } => {
            let (accepted, reason, local_nick, local_streams) = {
                let st = state_lock.read();
                if protocol_version != PROTOCOL_VERSION {
                    (
                        false,
                        Some("Versao de protocolo incompativel".into()),
                        st.nickname.clone(),
                        Vec::new(),
                    )
                } else if !st.keys.verify_auth_mac(remote_peer_id, &nonce, &auth_mac) {
                    (
                        false,
                        Some("Senha da sala incorreta".into()),
                        st.nickname.clone(),
                        Vec::new(),
                    )
                } else {
                    (
                        true,
                        None,
                        st.nickname.clone(),
                        st.local_streams.values().cloned().collect(),
                    )
                }
            };

            let ack = ControlMessage::RoomAuthAck {
                accepted,
                reason: reason.clone(),
                nickname: local_nick,
                active_streams: local_streams,
            };
            write_control_frame(&mut send, &ack).await?;
            if !accepted {
                return Err(anyhow!(reason.unwrap_or_else(|| "Auth rejected".into())));
            }
            Ok((send, recv, nickname, active_streams))
        }
        _ => Err(anyhow!("Expected RoomAuth message")),
    }
}

#[allow(clippy::too_many_arguments)]
async fn stream_file_to_peer(
    conn: Connection,
    transfer_id: String,
    sender_name: String,
    file_path: PathBuf,
    file_name: String,
    mime_type: String,
    total_bytes: u64,
    timestamp_unix_ms: u64,
) -> Result<()> {
    let (mut send, _recv) = conn.open_bi().await?;
    let header = ControlMessage::FileTransferHeader {
        transfer_id,
        sender_name,
        file_name,
        mime_type,
        total_bytes,
        timestamp_unix_ms,
    };
    write_control_frame(&mut send, &header).await?;

    let mut file = tokio::fs::File::open(&file_path).await?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        send.write_all(&buf[..n]).await?;
    }
    send.finish()?;
    Ok(())
}

async fn receive_file_stream(
    mut recv: RecvStream,
    peer_id: String,
    event_tx: mpsc::UnboundedSender<NetEvent>,
    downloads_dir: PathBuf,
) -> Result<()> {
    let header = read_control_frame(&mut recv).await?;
    let ControlMessage::FileTransferHeader {
        transfer_id,
        sender_name,
        file_name,
        mime_type,
        total_bytes,
        timestamp_unix_ms,
    } = header
    else {
        return Ok(());
    };

    tokio::fs::create_dir_all(&downloads_dir).await?;
    let safe_name = sanitize_filename(&file_name);
    let dest_path = downloads_dir.join(format!("{}_{}", transfer_id, safe_name));
    let mut file = tokio::fs::File::create(&dest_path).await?;

    let mut buf = vec![0u8; 64 * 1024];
    let mut written = 0u64;
    let is_image = mime_type.starts_with("image/");
    let mut inline_preview = if is_image && total_bytes <= 8 * 1024 * 1024 {
        Some(Vec::with_capacity(total_bytes as usize))
    } else {
        None
    };

    while let Some(n) = recv.read(&mut buf).await? {
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).await?;
        written += n as u64;
        if let Some(ref mut preview) = inline_preview {
            preview.extend_from_slice(&buf[..n]);
        }
    }
    file.flush().await?;

    let _ = event_tx.send(NetEvent::ChatReceived(ChatMessage {
        id: transfer_id.clone(),
        sender_id: peer_id,
        sender_name,
        text: String::new(),
        timestamp_unix_ms,
        is_self: false,
        attachment: Some(ChatAttachment {
            file_id: transfer_id,
            name: file_name,
            mime: mime_type,
            size_bytes: written.max(total_bytes),
            is_image,
            local_path: Some(dest_path.to_string_lossy().to_string()),
            inline_bytes: inline_preview,
            transfer_progress: 1.0,
        }),
    }));

    Ok(())
}

async fn write_control_frame(send: &mut SendStream, msg: &ControlMessage) -> Result<()> {
    let framed = msg.to_framed_bytes()?;
    send.write_all(&framed).await?;
    Ok(())
}

enum ControlReadError {
    Transport(anyhow::Error),
    Decode(anyhow::Error),
}

async fn read_control_frame_typed(
    recv: &mut RecvStream,
) -> std::result::Result<ControlMessage, ControlReadError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| ControlReadError::Transport(e.into()))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_CONTROL_FRAME_BYTES {
        return Err(ControlReadError::Transport(anyhow!(
            "Invalid control frame length: {len}"
        )));
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body)
        .await
        .map_err(|e| ControlReadError::Transport(e.into()))?;
    ControlMessage::from_payload(&body).map_err(ControlReadError::Decode)
}

async fn read_control_frame(recv: &mut RecvStream) -> Result<ControlMessage> {
    read_control_frame_typed(recv).await.map_err(|err| match err {
        ControlReadError::Transport(e) | ControlReadError::Decode(e) => e,
    })
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "arquivo.bin".to_string()
    } else {
        cleaned
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_replacement_protects_healthy_sessions_and_recovers_half_open_zombies() {
        // Healthy established session (>4s old, recent activity) must NOT be torn down
        assert!(!should_replace_existing_connection(
            true,
            false,
            Duration::from_secs(60),
            Duration::from_secs(1),
            false,
        ));
        // True simultaneous-open race (<4s, canonical replaces non-canonical)
        assert!(should_replace_existing_connection(
            true,
            false,
            Duration::from_secs(1),
            Duration::from_secs(1),
            false,
        ));
        // Half-open zombie connection (>=8s silent) MUST be replaced by a live reconnecting peer
        assert!(should_replace_existing_connection(
            false,
            true,
            Duration::from_secs(600),
            Duration::from_secs(9),
            false,
        ));
        // Already-closing connection MUST be replaced immediately
        assert!(should_replace_existing_connection(
            false,
            true,
            Duration::from_secs(600),
            Duration::from_secs(0),
            true,
        ));
    }
}
