//! DisCrab V2 P2P networking built on `iroh` (QUIC + NAT traversal + relay) and `iroh-gossip`.
//!
//! Transport split:
//! - Unreliable QUIC datagrams (`send_datagram` / `read_datagram`) carry MTU-fragmented H.264
//!   video frames and compressed audio frames with zero head-of-line blocking.
//! - Reliable QUIC bidirectional streams carry room authentication handshakes, stream metadata,
//!   chat messages, PLI keyframe requests, RTT probes, and unlimited-size file transfers.
//! - `iroh-gossip` connects peers in password-protected fixed rooms using deterministic topic IDs.

pub mod discovery;
pub mod protocol;
pub mod room;

pub use protocol::{
    ControlMessage, DatagramFragmenter, FrameReassembler, GossipBeacon, KnownPeerWire,
    MediaDatagramHeader, MediaKind, ReassembledFrame, UniMediaHeader, DEFAULT_MAX_DATAGRAM_PAYLOAD,
    MEDIA_HEADER_LEN,
};
pub use room::{IncomingMediaPacket, IrohRoomEngine, NetCommand, NetEvent, RoomSessionInfo};
