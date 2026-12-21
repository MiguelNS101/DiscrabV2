//! Compact wire protocol for DisCrab V2 QUIC datagrams and control streams.

use bytes::{Buf, BufMut, Bytes, BytesMut};
use discrab_core::types::{ChatAttachment, StreamDescriptor};
use discrab_core::PROTOCOL_VERSION;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

/// Fixed 20-byte big-endian header prefixed to every media QUIC datagram.
pub const MEDIA_HEADER_LEN: usize = 20;

/// Safe default payload bytes per QUIC datagram (fits inside 1200B QUIC MTU).
pub const DEFAULT_MAX_DATAGRAM_PAYLOAD: usize = 1140;

pub const FLAG_KEYFRAME: u8 = 0b0000_0001;
pub const FLAG_AUDIO_OPUS: u8 = 0b0000_0010;
pub const FLAG_AUDIO_ADPCM: u8 = 0b0000_0100;

/// Maximum control frame size (64 MiB safety cap).
pub const MAX_CONTROL_FRAME_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MediaKind {
    Video = 1,
    Audio = 2,
}

impl MediaKind {
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Video),
            2 => Some(Self::Audio),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaDatagramHeader {
    pub version: u8,
    pub kind: MediaKind,
    pub stream_id: u16,
    pub frame_seq: u32,
    pub timestamp_90khz: u32,
    pub frag_idx: u16,
    pub frag_total: u16,
    pub flags: u8,
}

impl MediaDatagramHeader {
    pub fn encode_into(&self, dst: &mut BytesMut) {
        dst.put_u8(self.version);
        dst.put_u8(self.kind as u8);
        dst.put_u16(self.stream_id);
        dst.put_u32(self.frame_seq);
        dst.put_u32(self.timestamp_90khz);
        dst.put_u16(self.frag_idx);
        dst.put_u16(self.frag_total);
        dst.put_u8(self.flags);
        dst.put_slice(&[0u8; 3]);
    }

    pub fn decode(mut src: &[u8]) -> Option<(Self, &[u8])> {
        if src.len() < MEDIA_HEADER_LEN {
            return None;
        }
        let version = src.get_u8();
        if version != PROTOCOL_VERSION {
            return None;
        }
        let kind = MediaKind::from_u8(src.get_u8())?;
        let stream_id = src.get_u16();
        let frame_seq = src.get_u32();
        let timestamp_90khz = src.get_u32();
        let frag_idx = src.get_u16();
        let frag_total = src.get_u16();
        let flags = src.get_u8();
        src.advance(3);

        if frag_total == 0 || frag_idx >= frag_total {
            return None;
        }

        Some((
            Self {
                version,
                kind,
                stream_id,
                frame_seq,
                timestamp_90khz,
                frag_idx,
                frag_total,
                flags,
            },
            src,
        ))
    }

    pub fn is_keyframe(&self) -> bool {
        (self.flags & FLAG_KEYFRAME) != 0
    }
}

/// Splits an encoded video/audio frame into MTU-safe QUIC datagrams.
#[derive(Debug, Clone)]
pub struct DatagramFragmenter {
    max_payload: usize,
    next_seq: HashMap<(u8, u16), u32>,
}

impl Default for DatagramFragmenter {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_DATAGRAM_PAYLOAD)
    }
}

impl DatagramFragmenter {
    pub fn new(max_payload: usize) -> Self {
        Self {
            max_payload: max_payload.clamp(256, 60_000),
            next_seq: HashMap::new(),
        }
    }

    pub fn set_max_payload(&mut self, max_datagram_size: usize) {
        if max_datagram_size > MEDIA_HEADER_LEN + 128 {
            self.max_payload = (max_datagram_size - MEDIA_HEADER_LEN).clamp(256, 1380);
        }
    }

    pub fn fragment(
        &mut self,
        kind: MediaKind,
        stream_id: u16,
        timestamp_90khz: u32,
        flags: u8,
        payload: &[u8],
    ) -> Vec<Bytes> {
        let seq_entry = self.next_seq.entry((kind as u8, stream_id)).or_insert(0);
        let frame_seq = *seq_entry;
        *seq_entry = seq_entry.wrapping_add(1);

        if payload.is_empty() {
            return Vec::new();
        }

        let chunks: Vec<&[u8]> = payload.chunks(self.max_payload).collect();
        let frag_total = chunks.len().min(u16::MAX as usize) as u16;
        let mut out = Vec::with_capacity(frag_total as usize);

        for (idx, chunk) in chunks.into_iter().take(frag_total as usize).enumerate() {
            let header = MediaDatagramHeader {
                version: PROTOCOL_VERSION,
                kind,
                stream_id,
                frame_seq,
                timestamp_90khz,
                frag_idx: idx as u16,
                frag_total,
                flags,
            };
            let mut buf = BytesMut::with_capacity(MEDIA_HEADER_LEN + chunk.len());
            header.encode_into(&mut buf);
            buf.put_slice(chunk);
            out.push(buf.freeze());
        }

        out
    }
}

#[derive(Debug, Clone)]
pub struct ReassembledFrame {
    pub kind: MediaKind,
    pub stream_id: u16,
    pub frame_seq: u32,
    pub timestamp_90khz: u32,
    pub flags: u8,
    pub payload: Vec<u8>,
}

#[derive(Debug)]
struct PartialFrame {
    timestamp_90khz: u32,
    flags: u8,
    frag_total: u16,
    fragments: Vec<Option<Vec<u8>>>,
    received_count: u16,
    created_at: Instant,
}

/// Reassembles out-of-order QUIC datagrams into complete media frames per `(kind, stream_id)`.
#[derive(Debug)]
pub struct FrameReassembler {
    in_flight: HashMap<(u8, u16), BTreeMap<u32, PartialFrame>>,
    last_completed_seq: HashMap<(u8, u16), u32>,
    max_age: Duration,
    pub total_frames_completed: u64,
    pub total_frames_dropped: u64,
}

impl Default for FrameReassembler {
    fn default() -> Self {
        Self::new(Duration::from_millis(250))
    }
}

impl FrameReassembler {
    pub fn new(max_age: Duration) -> Self {
        Self {
            in_flight: HashMap::new(),
            last_completed_seq: HashMap::new(),
            max_age,
            total_frames_completed: 0,
            total_frames_dropped: 0,
        }
    }

    pub fn push_datagram(&mut self, datagram: &[u8]) -> Option<ReassembledFrame> {
        let (header, body) = MediaDatagramHeader::decode(datagram)?;
        let key = (header.kind as u8, header.stream_id);

        if let Some(&last_seq) = self.last_completed_seq.get(&key) {
            let behind = last_seq.wrapping_sub(header.frame_seq);
            let is_late_single_audio = header.kind == MediaKind::Audio
                && header.frag_total == 1
                && behind > 0
                && behind <= 32;
            if !is_late_single_audio && header.frame_seq <= last_seq && behind < 10_000 {
                return None;
            }
        }

        if header.frag_total == 1 {
            let should_advance = match self.last_completed_seq.get(&key) {
                Some(&last_seq) => {
                    header.frame_seq != last_seq
                        && header.frame_seq.wrapping_sub(last_seq) < 10_000
                }
                None => true,
            };
            if should_advance {
                self.last_completed_seq.insert(key, header.frame_seq);
                self.prune_older(key, header.frame_seq);
            }
            self.total_frames_completed += 1;
            return Some(ReassembledFrame {
                kind: header.kind,
                stream_id: header.stream_id,
                frame_seq: header.frame_seq,
                timestamp_90khz: header.timestamp_90khz,
                flags: header.flags,
                payload: body.to_vec(),
            });
        }

        let stream_map = self.in_flight.entry(key).or_default();
        let now = Instant::now();

        let partial = stream_map
            .entry(header.frame_seq)
            .or_insert_with(|| PartialFrame {
                timestamp_90khz: header.timestamp_90khz,
                flags: header.flags,
                frag_total: header.frag_total,
                fragments: vec![None; header.frag_total as usize],
                received_count: 0,
                created_at: now,
            });

        if partial.frag_total != header.frag_total {
            return None;
        }

        let slot = &mut partial.fragments[header.frag_idx as usize];
        if slot.is_none() {
            *slot = Some(body.to_vec());
            partial.received_count += 1;
        }

        if partial.received_count == partial.frag_total {
            let completed = stream_map.remove(&header.frame_seq)?;
            let total_bytes: usize = completed
                .fragments
                .iter()
                .filter_map(|f| f.as_ref().map(|v| v.len()))
                .sum();
            let mut payload = Vec::with_capacity(total_bytes);
            for frag in completed.fragments.into_iter().flatten() {
                payload.extend_from_slice(&frag);
            }
            self.last_completed_seq.insert(key, header.frame_seq);
            self.total_frames_completed += 1;
            self.prune_older(key, header.frame_seq);
            return Some(ReassembledFrame {
                kind: header.kind,
                stream_id: header.stream_id,
                frame_seq: header.frame_seq,
                timestamp_90khz: completed.timestamp_90khz,
                flags: completed.flags,
                payload,
            });
        }

        let max_age = self.max_age;
        let before = stream_map.len();
        stream_map.retain(|_, pf| now.duration_since(pf.created_at) <= max_age);
        let evicted = before.saturating_sub(stream_map.len());
        self.total_frames_dropped += evicted as u64;

        None
    }

    fn prune_older(&mut self, key: (u8, u16), completed_seq: u32) {
        if let Some(stream_map) = self.in_flight.get_mut(&key) {
            let before = stream_map.len();
            stream_map.retain(|&seq, _| seq > completed_seq);
            self.total_frames_dropped += before.saturating_sub(stream_map.len()) as u64;
        }
    }

    pub fn estimated_loss_pct(&self) -> f32 {
        let total = self.total_frames_completed + self.total_frames_dropped;
        if total == 0 {
            return 0.0;
        }
        ((self.total_frames_dropped as f64 / total as f64) * 100.0) as f32
    }
}

/// Fixed 16-byte big-endian header for reliable unidirectional QUIC media frames
/// (used for IDR keyframes, oversized frames, and automatic fallback when datagrams are unavailable).
pub const UNI_MEDIA_MAGIC: [u8; 2] = *b"DM";
pub const UNI_MEDIA_HEADER_LEN: usize = 16;
pub const MAX_UNI_MEDIA_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UniMediaHeader {
    pub kind: MediaKind,
    pub stream_id: u16,
    pub flags: u8,
    pub timestamp_90khz: u32,
    pub payload_len: u32,
}

impl UniMediaHeader {
    pub fn encode(&self) -> [u8; UNI_MEDIA_HEADER_LEN] {
        let mut out = [0u8; UNI_MEDIA_HEADER_LEN];
        out[0..2].copy_from_slice(&UNI_MEDIA_MAGIC);
        out[2] = PROTOCOL_VERSION;
        out[3] = self.kind as u8;
        out[4..6].copy_from_slice(&self.stream_id.to_be_bytes());
        out[6] = self.flags;
        out[7] = 0;
        out[8..12].copy_from_slice(&self.timestamp_90khz.to_be_bytes());
        out[12..16].copy_from_slice(&self.payload_len.to_be_bytes());
        out
    }

    pub fn decode(raw: &[u8; UNI_MEDIA_HEADER_LEN]) -> Option<Self> {
        if raw[0..2] != UNI_MEDIA_MAGIC || raw[2] != PROTOCOL_VERSION {
            return None;
        }
        let kind = MediaKind::from_u8(raw[3])?;
        let stream_id = u16::from_be_bytes([raw[4], raw[5]]);
        let flags = raw[6];
        let timestamp_90khz = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]);
        let payload_len = u32::from_be_bytes([raw[12], raw[13], raw[14], raw[15]]);
        if payload_len == 0 || (payload_len as usize) > MAX_UNI_MEDIA_BYTES {
            return None;
        }
        Some(Self {
            kind,
            stream_id,
            flags,
            timestamp_90khz,
            payload_len,
        })
    }
}

/// Compact peer address exchanged over the control channel so every peer automatically
/// forms a full P2P mesh even when joining via a single bootstrap peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownPeerWire {
    pub node_id: String,
    pub relay_url: Option<String>,
    pub direct_addrs: Vec<String>,
}

/// Discovery message broadcasted via WAN rendezvous, LAN UDP, and `iroh-gossip` so peers in a fixed room can mesh together.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GossipBeacon {
    pub protocol_version: u8,
    pub node_id: String,
    pub nickname: String,
    pub relay_url: Option<String>,
    pub direct_addrs: Vec<String>,
    pub nonce: [u8; 16],
    /// BLAKE3 keyed MAC computed with `DerivedRoomKeys::compute_auth_mac(node_id, &nonce)`.
    pub auth_mac: [u8; 32],
}

/// Reliable control-plane messages exchanged over QUIC bidirectional streams (length-prefixed postcard).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlMessage {
    RoomAuth {
        protocol_version: u8,
        nickname: String,
        nonce: [u8; 16],
        auth_mac: [u8; 32],
        active_streams: Vec<StreamDescriptor>,
    },
    RoomAuthAck {
        accepted: bool,
        reason: Option<String>,
        nickname: String,
        active_streams: Vec<StreamDescriptor>,
    },
    StreamAnnounce(StreamDescriptor),
    StreamStopped { wire_stream_id: u16 },
    StreamSubscribe { wire_stream_id: u16, subscribed: bool },
    KeyframeRequest { wire_stream_id: u16 },
    ChatText {
        id: String,
        sender_name: String,
        text: String,
        timestamp_unix_ms: u64,
        attachment: Option<ChatAttachment>,
    },
    FileTransferHeader {
        transfer_id: String,
        sender_name: String,
        file_name: String,
        mime_type: String,
        total_bytes: u64,
        timestamp_unix_ms: u64,
    },
    PingProbe { nonce: u64, sent_ms: u64 },
    PongProbe { nonce: u64, sent_ms: u64 },
    PeerList(Vec<KnownPeerWire>),
    Goodbye,
}

impl ControlMessage {
    pub fn to_framed_bytes(&self) -> anyhow::Result<Vec<u8>> {
        let body = postcard::to_allocvec(self)?;
        let len = body.len();
        if len > MAX_CONTROL_FRAME_BYTES {
            anyhow::bail!("Control frame exceeds max size ({len} bytes)");
        }
        let mut out = Vec::with_capacity(4 + len);
        out.extend_from_slice(&(len as u32).to_be_bytes());
        out.extend_from_slice(&body);
        Ok(out)
    }

    pub fn from_payload(payload: &[u8]) -> anyhow::Result<Self> {
        Ok(postcard::from_bytes(payload)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datagram_header_roundtrip() {
        let header = MediaDatagramHeader {
            version: PROTOCOL_VERSION,
            kind: MediaKind::Video,
            stream_id: 7,
            frame_seq: 123456,
            timestamp_90khz: 90_000,
            frag_idx: 2,
            frag_total: 5,
            flags: FLAG_KEYFRAME,
        };
        let mut buf = BytesMut::with_capacity(MEDIA_HEADER_LEN + 4);
        header.encode_into(&mut buf);
        buf.put_slice(b"TEST");

        let (decoded, body) = MediaDatagramHeader::decode(&buf).expect("valid header");
        assert_eq!(decoded, header);
        assert!(decoded.is_keyframe());
        assert_eq!(body, b"TEST");
    }

    #[test]
    fn fragment_and_reassemble_out_of_order() {
        let mut frag = DatagramFragmenter::new(300);
        let original: Vec<u8> = (0..1024u32).map(|i| (i % 251) as u8).collect();
        let mut packets = frag.fragment(MediaKind::Video, 1, 9000, FLAG_KEYFRAME, &original);
        assert_eq!(packets.len(), 4);

        packets.swap(0, 3);
        packets.swap(1, 2);

        let mut reassembler = FrameReassembler::default();
        let mut out = None;
        for pkt in packets {
            if let Some(frame) = reassembler.push_datagram(&pkt) {
                out = Some(frame);
            }
        }
        let frame = out.expect("reassembled frame");
        assert_eq!(frame.payload, original);
        assert_eq!(frame.stream_id, 1);
        assert_eq!(frame.flags, FLAG_KEYFRAME);
        assert_eq!(reassembler.total_frames_completed, 1);
    }

    #[test]
    fn control_message_postcard_roundtrip() {
        let msg = ControlMessage::PingProbe {
            nonce: 42,
            sent_ms: 99999,
        };
        let framed = msg.to_framed_bytes().expect("encode");
        let len = u32::from_be_bytes([framed[0], framed[1], framed[2], framed[3]]) as usize;
        assert_eq!(len, framed.len() - 4);
        let decoded = ControlMessage::from_payload(&framed[4..]).expect("decode");
        match decoded {
            ControlMessage::PingProbe { nonce, sent_ms } => {
                assert_eq!(nonce, 42);
                assert_eq!(sent_ms, 99999);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn uni_media_header_roundtrip() {
        let hdr = UniMediaHeader {
            kind: MediaKind::Video,
            stream_id: 3,
            flags: FLAG_KEYFRAME,
            timestamp_90khz: 270_000,
            payload_len: 48_120,
        };
        let encoded = hdr.encode();
        let decoded = UniMediaHeader::decode(&encoded).expect("valid uni media header");
        assert_eq!(decoded, hdr);
    }
}
