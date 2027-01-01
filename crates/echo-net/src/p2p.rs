//! 100% Strict Direct Peer-to-Peer (P2P) UDP Media Transport (**0 bytes/s on server, 0 open router ports, 0 peer relaying!**):
//! - **Dual-Stack IPv6 + IPv4** direct UDP (bypasses IPv4 CGNAT with zero open ports when IPv6 is available)
//! - Multi-server RFC 5389 STUN + Symmetric NAT detection + sequential port prediction (`±1..±32`)
//! - Tailscale-style outbound **Birthday-Paradox multi-port spray** hole punching
//! - 16 MB/8 MB OS socket buffers, leaky-bucket pacing, sliding-window reassembly, NACK + PLI,
//!   and End-to-End Encryption (**X25519 ECDH + ChaCha20-Poly1305 AEAD**).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use rand::rngs::OsRng;
use rand::RngCore;
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use tracing::{debug, info};
use x25519_dalek::{PublicKey, StaticSecret};

/// P2P media packet kind byte inside the decrypted AEAD payload (legacy 16 kHz i16 PCM).
pub const PKT_AUDIO_PCM: u8 = 0x01;
/// P2P webcam video chunk packet kind byte.
pub const PKT_WEBCAM_CHUNK: u8 = 0x02;
/// P2P screen-share video chunk packet kind byte.
pub const PKT_SCREEN_CHUNK: u8 = 0x03;
/// P2P keepalive / hole-punch packet kind byte.
pub const PKT_KEEPALIVE: u8 = 0x04;
/// P2P studio Hi-Fi audio packet carrying exact sample rate (`44.1/48/96/192 kHz`) & bit depth (`8/16/24/32-bit`).
pub const PKT_AUDIO_HIFI: u8 = 0x05;
/// P2P universal 640 kbps positional spatial audio packet for an active screen share (sent ONLY to watching peers).
pub const PKT_SCREEN_AUDIO: u8 = 0x06;
/// P2P lightweight screen-share preview thumbnail chunk (broadcast on start & every 5 min to all peers).
pub const PKT_SCREEN_PREVIEW: u8 = 0x07;
/// P2P opt-in screen-share watch toggle (`[watching, decoder_caps_mask]`).
pub const PKT_SCREEN_WATCH: u8 = 0x08;
/// P2P Picture Loss Indication / decoder codec fallback request (`[failed_codec_wire_id]`).
pub const PKT_SCREEN_PLI: u8 = 0x09;
/// P2P Negative Acknowledgement requesting fast retransmission of specific missing UDP chunks
/// (`[frame_id: u32 le][count: u8][chunk_idx_0: u16 le]...`).
pub const PKT_SCREEN_NACK: u8 = 0x0A;
/// Compact 24 kHz IMA-ADPCM voice packet (backwards-compatible decode support).
pub const PKT_AUDIO_ADPCM: u8 = 0x0B;

/// Maximum unencrypted video chunk payload per UDP datagram (strictly MTU-safe).
const MAX_VIDEO_CHUNK_BYTES: usize = 1_200;
/// Maximum unencrypted audio bytes per UDP datagram (strictly MTU-safe).
const MAX_AUDIO_DATAGRAM_BYTES: usize = 1_200;
/// Direct UDP route is considered healthy while verified RX packets arrive within this window (ms).
const UDP_HEALTHY_TIMEOUT_MS: u64 = 6_000;
/// Delay before launching Tailscale-style Birthday-Paradox multi-port spray for unverified NAT peers.
const BIRTHDAY_SPRAY_DELAY: Duration = Duration::from_millis(900);
/// Maximum duration of a Symmetric-NAT multi-socket Birthday-Paradox burst before auto-cleanup.
const BIRTHDAY_BURST_MAX_DURATION: Duration = Duration::from_secs(14);
/// Minimum cooldown between successive multi-socket Birthday-Paradox bursts for the same peer.
const BIRTHDAY_BURST_COOLDOWN: Duration = Duration::from_secs(20);
/// Ephemeral probe sockets opened during a Birthday-Paradox burst (160 sockets × 192 ports/0.7s -> >99.8% hit in <10s).
const BIRTHDAY_BURST_SOCKETS: usize = 160;
/// Number of pseudo-random remote ports sprayed per Birthday-Paradox round (~10 KB/s total).
const BIRTHDAY_SPRAY_PORTS_PER_ROUND: usize = 192;
/// Target OS UDP receive socket buffer (16 MB — absorbs 2–5 simultaneous 120 FPS / 100 Mbps streams).
const UDP_RECV_BUFFER_BYTES: usize = 16 * 1024 * 1024;
/// Target OS UDP send socket buffer (8 MB — absorbs 50–100 Mbps IDR bursts cleanly).
const UDP_SEND_BUFFER_BYTES: usize = 8 * 1024 * 1024;
/// Viewer-side PLI cooldown so the broadcaster's hardware encoder is never flooded by repeated IDR requests.
const PLI_COOLDOWN: Duration = Duration::from_millis(850);
/// Broadcaster-side minimum interval between forced IDR keyframes (prevents NACK/PLI 200 Mbps IDR storms!).
const BROADCASTER_PLI_COOLDOWN_MS: u64 = 1_200;
/// Number of recent transmitted screen frames retained for fast NACK retransmission (~300 ms @ 120 FPS).
const TX_SCREEN_CACHE_FRAMES: usize = 36;
/// Per-chunk NACK retransmission cooldown (ms) preventing duplicate resends before RTT elapses.
const NACK_CHUNK_RESEND_COOLDOWN_MS: u64 = 40;
/// Rolling peak telemetry window in seconds (so peak stays current and reflects bitrate changes cleanly).
const TELEMETRY_PEAK_WINDOW_SECS: usize = 15;
/// Maximum token-bucket burst credit on `echo-p2p-vtx` (~900 µs -> ~11 KB @ 100 Mbps; keeps router FIFO clear for voice!).
const PACER_MAX_BURST_LEAD: Duration = Duration::from_micros(900);
/// Maximum missing chunk indices packed into a single NACK datagram.
const MAX_NACK_CHUNKS_PER_REQ: usize = 16;

/// Direct zero-hop callback invoked on `echo-p2p-rx` as soon as a complete, gap-checked
/// screen-share video frame arrives (bypasses UI-thread polling latency completely!).
pub type ScreenFrameRxSink = Arc<dyn Fn(String, Vec<u8>) + Send + Sync>;

/// Direct zero-hop callback invoked on `echo-p2p-rx` when a remote viewer requests an immediate
/// IDR keyframe (`PKT_SCREEN_PLI`) or codec step-down.
pub type ScreenPliRxSink = Arc<dyn Fn() + Send + Sync>;

/// Direct zero-hop callback invoked on `echo-p2p-rx` as soon as decrypted mono PCM voice arrives
/// (`user_id`, `sample_rate_hz`, `samples`), eliminating UI-thread jitter!
pub type AudioFrameRxSink = Arc<dyn Fn(&str, u32, &[f32]) + Send + Sync>;

/// Direct zero-hop callback invoked on `echo-p2p-rx` when spatial screen-share audio arrives.
pub type ScreenAudioRxSink = Arc<dyn Fn(&str, &[u8]) + Send + Sync>;

/// Classification of the user's local NAT behavior obtained purely via outbound multi-server STUN
/// (0 router ports opened, 0 bytes sent to the Echo server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NatBehaviorKind {
    /// Endpoint-independent Cone NAT (or direct public IP) — direct P2P works cleanly.
    Normal,
    /// Router or ISP CGNAT assigns different external ports/IPs per destination (Symmetric NAT).
    SymmetricNat {
        /// External port observed by the first STUN server.
        port_a: u16,
        /// External port observed by the second STUN server.
        port_b: u16,
    },
    /// Offline or insufficient STUN replies to classify reliably (never raises false alarms).
    Unknown,
}

/// Startup and in-call diagnostic summary of the local network's direct-P2P compatibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalNatDiagnosis {
    /// Detected IPv4 NAT behavior across two independent STUN servers.
    pub behavior: NatBehaviorKind,
    /// `true` when this machine has a global routable IPv6 address (bypasses IPv4 CGNAT).
    pub has_ipv6: bool,
    /// Primary STUN-discovered public IPv4 endpoint, if reachable.
    pub public_ipv4: Option<SocketAddr>,
}

impl LocalNatDiagnosis {
    /// Returns `true` when the user's network has a conflicting NAT (Symmetric NAT / CGNAT
    /// assigning random ports) without global IPv6, so the UI should warn them on startup.
    #[must_use]
    pub const fn is_conflicting(&self) -> bool {
        matches!(self.behavior, NatBehaviorKind::SymmetricNat { .. }) && !self.has_ipv6
    }

    /// Short Spanish badge for the "Estadísticas técnicas" overlay.
    #[must_use]
    pub fn summary_label(&self) -> String {
        match (&self.behavior, self.has_ipv6) {
            (NatBehaviorKind::Normal, true) => "IPv6 + IPv4 Directo".to_owned(),
            (NatBehaviorKind::Normal, false) => "IPv4 Cone NAT (Directo)".to_owned(),
            (NatBehaviorKind::SymmetricNat { .. }, true) => {
                "IPv6 Directo (IPv4 NAT Simétrico)".to_owned()
            }
            (NatBehaviorKind::SymmetricNat { .. }, false) => {
                "NAT Simétrico / CGNAT (Conflictivo)".to_owned()
            }
            (NatBehaviorKind::Unknown, true) => "IPv6 Directo".to_owned(),
            (NatBehaviorKind::Unknown, false) => "IPv4 P2P Directo".to_owned(),
        }
    }
}

/// Live 100% Direct Peer-to-Peer transport path status for one remote peer in a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerTransportStatus {
    /// Direct encrypted IPv6 UDP path (zero NAT / zero CGNAT, 0 bytes on server).
    DirectIpv6,
    /// Direct encrypted IPv4 UDP path verified via STUN/hole-punching (0 bytes on server).
    DirectIpv4,
    /// Active outbound NAT hole punching in progress.
    Connecting,
}

impl PeerTransportStatus {
    /// Spanish label for the "Estadísticas técnicas" overlay.
    #[must_use]
    pub const fn display_label(self) -> &'static str {
        match self {
            Self::DirectIpv6 => "P2P IPv6 Directo",
            Self::DirectIpv4 => "P2P IPv4 Directo",
            Self::Connecting => "Conectando P2P...",
        }
    }
}

/// Live real-time P2P screen-share transport telemetry (powers the optional "Stats for Nerds" overlay).
#[derive(Debug, Clone, Copy, Default)]
pub struct P2pScreenTelemetry {
    /// Instantaneous outgoing screen-share bitrate (Mbps, 1-second rolling window).
    pub tx_bitrate_mbps: f32,
    /// Peak outgoing screen-share bitrate observed during this session (Mbps).
    pub tx_peak_bitrate_mbps: f32,
    /// Instantaneous incoming screen-share bitrate (Mbps, 1-second rolling window).
    pub rx_bitrate_mbps: f32,
    /// Peak incoming screen-share bitrate observed during this session (Mbps).
    pub rx_peak_bitrate_mbps: f32,
    /// Rolling packet loss percentage on incoming screen-share UDP chunks (`0.0..=100.0`).
    pub packet_loss_pct: f32,
    /// Total missing chunks rapidly retransmitted via NACK as broadcaster.
    pub tx_nack_retransmits: u64,
    /// Total NACK fast-retransmission requests sent as viewer.
    pub rx_nacks_sent: u64,
    /// Total PLI keyframe requests received as broadcaster.
    pub tx_plis_received: u64,
    /// Total PLI keyframe requests sent as viewer.
    pub rx_plis_sent: u64,
}

/// Decoded media packet received directly from a remote P2P peer.
#[derive(Debug, Clone)]
pub enum P2pIncomingMedia {
    /// Decrypted mono PCM audio samples (`-1.0..=1.0`) at `sample_rate_hz` from `user_id`.
    AudioPcm {
        /// Remote sender user ID.
        user_id: String,
        /// Exact sample rate in Hz (`16000`, `44100`, `48000`, `96000`, `192000`).
        sample_rate_hz: u32,
        /// Mono PCM samples (`-1.0..=1.0`).
        samples: Vec<f32>,
    },
    /// Reassembled JPEG frame from a remote peer's webcam.
    WebcamFrame {
        /// Remote sender user ID.
        user_id: String,
        /// Encoded JPEG bytes.
        jpeg_bytes: Vec<u8>,
    },
    /// Reassembled hardware-coded (or JPEG) frame from a remote peer's active screen share.
    ScreenFrame {
        /// Remote sender user ID.
        user_id: String,
        /// Encoded frame bytes.
        jpeg_bytes: Vec<u8>,
    },
    /// Universal 640 kbps positional spatial audio packet from a remote peer's screen share.
    ScreenAudio {
        /// Remote sender user ID.
        user_id: String,
        /// Encoded 640 kbps spatial audio packet.
        packet: Vec<u8>,
    },
    /// Lightweight periodic JPEG preview snapshot from a remote peer's screen share (shown blurred until watched).
    ScreenPreview {
        /// Remote sender user ID.
        user_id: String,
        /// Encoded preview JPEG bytes.
        jpeg_bytes: Vec<u8>,
    },
    /// Notification that a remote peer started or stopped watching our local screen share.
    ScreenWatchChanged {
        /// Remote viewer user ID.
        user_id: String,
        /// `true` if the peer is actively watching our stream; `false` if they stopped watching.
        watching: bool,
    },
    /// Notification that a remote viewer requested an immediate IDR keyframe (PLI recovery).
    ScreenPliRequested {
        /// Remote viewer user ID.
        user_id: String,
    },
}

/// Read-mostly TX peer routing & cipher state (`RwLock` avoids blocking TX behind RX reassembly!).
#[derive(Clone)]
struct PeerTxState {
    user_id: String,
    remote_pubkey_hex: String,
    cipher: ChaCha20Poly1305,
    /// Ordered direct candidates: global IPv6 first, LAN IPv4, then STUN public IPv4.
    candidate_addrs: Vec<SocketAddr>,
    /// Adjacent ports (`±1..±32`) around STUN public IPv4 port for sequential Symmetric NAT traversal.
    probe_addrs: Vec<SocketAddr>,
    /// Public IPv4 address (if known) used for outbound Birthday-Paradox multi-port spray.
    public_ipv4: Option<Ipv4Addr>,
    verified_addr: Option<SocketAddr>,
    /// Dedicated winning UDP socket promoted from a Birthday-Paradox Symmetric-NAT burst (if any).
    override_socket: Option<Arc<UdpSocket>>,
    registered_at: Instant,
    /// Updated whenever a fresh `P2pOffer` arrives for an unhealthy peer so fast-punching & audio
    /// candidate probing re-arm automatically if a peer joined late or their NAT port rotated.
    last_reoffer_at: Instant,
    /// Lock-free monotonic milliseconds since `session_epoch + 1` of the latest verified UDP RX
    /// packet (`0` = never received). Eliminates periodic `peers_tx.write()` stalls on active calls!
    last_udp_rx_ms: Arc<AtomicU64>,
    /// Deterministic PRNG seed for Birthday-Paradox spray rounds.
    spray_seed: u64,
    /// Number of Birthday-Paradox spray rounds executed for this peer.
    spray_round: u32,
    /// Timestamp of the last launched multi-socket Birthday-Paradox burst worker (if any).
    last_birthday_burst_at: Option<Instant>,
}

impl PeerTxState {
    #[inline]
    fn is_udp_healthy(&self, now_ms: u64) -> bool {
        if self.verified_addr.is_none() {
            return false;
        }
        let last = self.last_udp_rx_ms.load(Ordering::Relaxed);
        last > 0 && now_ms.saturating_sub(last) < UDP_HEALTHY_TIMEOUT_MS
    }
}

/// RX-side per-peer state (reassemblers + PLI throttle).
struct PeerRxState {
    user_id: String,
    cipher: ChaCha20Poly1305,
    verified_addr: Option<SocketAddr>,
    webcam_reassembly: SlidingFrameReassembler,
    screen_reassembly: SlidingFrameReassembler,
    preview_reassembly: SlidingFrameReassembler,
    last_pli_sent: Option<Instant>,
}

struct InFlightFrame {
    total_chunks: u16,
    received_count: u16,
    highest_chunk_seen: u16,
    chunks: Vec<Option<Vec<u8>>>,
    first_seen: Instant,
    last_nack_at: Option<Instant>,
}

/// Result of pushing one UDP chunk into `SlidingFrameReassembler`.
struct ReassemblyStep {
    complete_frame: Option<Vec<u8>>,
    /// Any subsequent P-frames that arrived cleanly while waiting for an older frame's NACK,
    /// flushed in strict sequential order the instant the NACK completes!
    extra_complete_frames: Vec<Vec<u8>>,
    needs_pli: bool,
    nack_request: Option<(u32, Vec<u16>)>,
    lost_chunks_delta: u64,
}

/// Multi-slot sliding-window UDP frame reassembler tolerant to packet reordering across
/// consecutive frames, with real in-flight NACK holding buffers & PLI IDR keyframe gating.
struct SlidingFrameReassembler {
    inter_frame_gated: bool,
    frames: BTreeMap<u32, InFlightFrame>,
    /// Completed future P-frames held briefly while an older incomplete frame awaits its NACK RTT.
    completed_frames: BTreeMap<u32, Vec<u8>>,
    last_emitted_id: Option<u32>,
    awaiting_keyframe: bool,
}

impl SlidingFrameReassembler {
    fn new(inter_frame_gated: bool) -> Self {
        Self {
            inter_frame_gated,
            frames: BTreeMap::new(),
            completed_frames: BTreeMap::new(),
            last_emitted_id: None,
            awaiting_keyframe: inter_frame_gated,
        }
    }

    fn reset_wait_for_keyframe(&mut self) {
        self.frames.clear();
        self.completed_frames.clear();
        self.last_emitted_id = None;
        self.awaiting_keyframe = self.inter_frame_gated;
    }

    fn drain_consecutive_completed(&mut self, just_emitted_id: u32) -> Vec<Vec<u8>> {
        let mut extra = Vec::new();
        let mut expected = just_emitted_id.wrapping_add(1);
        while let Some(next_bytes) = self.completed_frames.remove(&expected) {
            self.last_emitted_id = Some(expected);
            extra.push(next_bytes);
            expected = expected.wrapping_add(1);
        }
        extra
    }

    #[allow(clippy::too_many_lines)]
    fn push_chunk(
        &mut self,
        frame_id: u32,
        chunk_idx: u16,
        total: u16,
        data: &[u8],
    ) -> ReassemblyStep {
        let empty = ReassemblyStep {
            complete_frame: None,
            extra_complete_frames: Vec::new(),
            needs_pli: false,
            nack_request: None,
            lost_chunks_delta: 0,
        };
        if total == 0 || total > 4_000 || chunk_idx >= total {
            return empty;
        }

        // Ignore stale frames already emitted or already completed & held in order
        if let Some(last) = self.last_emitted_id {
            if frame_id <= last && last.wrapping_sub(frame_id) < 10_000 {
                return empty;
            }
        }
        if self.completed_frames.contains_key(&frame_id) {
            return empty;
        }

        let now = Instant::now();
        let mut dropped_incomplete = false;
        let mut lost_chunks_delta = 0_u64;

        // Evict stale incomplete frames (> 140 ms old or > 18 frames behind incoming frame_id;
        // gives NACK 2-3 real Internet RTTs even at 120 FPS before falling back to a single PLI!)
        let stale_cutoff = frame_id.saturating_sub(18);
        let stale_ids: Vec<u32> = self
            .frames
            .iter()
            .filter(|(&fid, f)| {
                fid < stale_cutoff || now.duration_since(f.first_seen) > Duration::from_millis(140)
            })
            .map(|(&fid, _)| fid)
            .collect();
        for sid in stale_ids {
            if let Some(evicted) = self.frames.remove(&sid) {
                lost_chunks_delta +=
                    u64::from(evicted.total_chunks.saturating_sub(evicted.received_count));
                dropped_incomplete = true;
            }
        }

        // Keep in-flight map bounded to at most 18 frames (~150 ms @ 120 FPS)
        while self.frames.len() >= 18 && !self.frames.contains_key(&frame_id) {
            if let Some(oldest_key) = self.frames.keys().next().copied() {
                if let Some(evicted) = self.frames.remove(&oldest_key) {
                    lost_chunks_delta +=
                        u64::from(evicted.total_chunks.saturating_sub(evicted.received_count));
                    dropped_incomplete = true;
                }
            } else {
                break;
            }
        }

        let entry = self.frames.entry(frame_id).or_insert_with(|| InFlightFrame {
            total_chunks: total,
            received_count: 0,
            highest_chunk_seen: 0,
            chunks: vec![None; usize::from(total)],
            first_seen: now,
            last_nack_at: None,
        });

        if entry.total_chunks != total {
            return ReassemblyStep {
                complete_frame: None,
                extra_complete_frames: Vec::new(),
                needs_pli: dropped_incomplete && self.inter_frame_gated,
                nack_request: None,
                lost_chunks_delta,
            };
        }

        let idx = usize::from(chunk_idx);
        if entry.chunks[idx].is_none() {
            entry.chunks[idx] = Some(data.to_vec());
            entry.received_count = entry.received_count.saturating_add(1);
            if chunk_idx > entry.highest_chunk_seen {
                entry.highest_chunk_seen = chunk_idx;
            }
        }

        if dropped_incomplete && self.inter_frame_gated {
            self.awaiting_keyframe = true;
            self.completed_frames.clear();
        }

        if entry.received_count == entry.total_chunks {
            if let Some(done) = self.frames.remove(&frame_id) {
                let total_bytes: usize = done
                    .chunks
                    .iter()
                    .filter_map(|c| c.as_ref().map(Vec::len))
                    .sum();
                let mut full = Vec::with_capacity(total_bytes);
                for part in done.chunks.into_iter().flatten() {
                    full.extend_from_slice(&part);
                }

                let is_kf = is_wire_video_keyframe(&full);

                if is_kf {
                    // Clean IDR keyframe overrides any older incomplete or held frames immediately!
                    let older_ids: Vec<u32> = self
                        .frames
                        .keys()
                        .copied()
                        .filter(|&fid| fid < frame_id)
                        .collect();
                    for oid in older_ids {
                        if let Some(ev) = self.frames.remove(&oid) {
                            lost_chunks_delta +=
                                u64::from(ev.total_chunks.saturating_sub(ev.received_count));
                        }
                    }
                    self.completed_frames.retain(|&fid, _| fid > frame_id);
                    self.awaiting_keyframe = false;
                    self.last_emitted_id = Some(frame_id);
                    let extra_complete_frames = self.drain_consecutive_completed(frame_id);
                    return ReassemblyStep {
                        complete_frame: Some(full),
                        extra_complete_frames,
                        needs_pli: false,
                        nack_request: None,
                        lost_chunks_delta,
                    };
                }

                if !self.inter_frame_gated {
                    let older_ids: Vec<u32> = self
                        .frames
                        .keys()
                        .copied()
                        .filter(|&fid| fid < frame_id)
                        .collect();
                    for oid in older_ids {
                        if let Some(ev) = self.frames.remove(&oid) {
                            lost_chunks_delta +=
                                u64::from(ev.total_chunks.saturating_sub(ev.received_count));
                        }
                    }
                    self.last_emitted_id = Some(frame_id);
                    return ReassemblyStep {
                        complete_frame: Some(full),
                        extra_complete_frames: Vec::new(),
                        needs_pli: false,
                        nack_request: None,
                        lost_chunks_delta,
                    };
                }

                // Inter-frame gated stream (screen share P-frame):
                // If an older incomplete frame is actively recovering via NACK, HOLD this completed
                // P-frame cleanly instead of destroying the older frame before its NACK RTT finishes!
                let has_older_incomplete = self.frames.keys().any(|&fid| fid < frame_id);
                if has_older_incomplete && !self.awaiting_keyframe && !dropped_incomplete {
                    if self.completed_frames.len() < 24 {
                        self.completed_frames.insert(frame_id, full);
                    } else {
                        // Recovery window overflowed -> fall back to clean IDR
                        let older_ids: Vec<u32> = self
                            .frames
                            .keys()
                            .copied()
                            .filter(|&fid| fid < frame_id)
                            .collect();
                        for oid in older_ids {
                            if let Some(ev) = self.frames.remove(&oid) {
                                lost_chunks_delta +=
                                    u64::from(ev.total_chunks.saturating_sub(ev.received_count));
                            }
                        }
                        self.completed_frames.clear();
                        self.awaiting_keyframe = true;
                        self.last_emitted_id = Some(frame_id);
                        return ReassemblyStep {
                            complete_frame: None,
                            extra_complete_frames: Vec::new(),
                            needs_pli: true,
                            nack_request: None,
                            lost_chunks_delta,
                        };
                    }
                } else {
                    let has_gap = self
                        .last_emitted_id
                        .is_some_and(|last| frame_id != last.wrapping_add(1));

                    if self.awaiting_keyframe || has_gap || dropped_incomplete {
                        let older_ids: Vec<u32> = self
                            .frames
                            .keys()
                            .copied()
                            .filter(|&fid| fid < frame_id)
                            .collect();
                        for oid in older_ids {
                            if let Some(ev) = self.frames.remove(&oid) {
                                lost_chunks_delta +=
                                    u64::from(ev.total_chunks.saturating_sub(ev.received_count));
                            }
                        }
                        self.completed_frames.clear();
                        self.awaiting_keyframe = true;
                        self.last_emitted_id = Some(frame_id);
                        return ReassemblyStep {
                            complete_frame: None,
                            extra_complete_frames: Vec::new(),
                            needs_pli: true,
                            nack_request: None,
                            lost_chunks_delta,
                        };
                    }

                    // Exact sequential frame completed (possibly right after a NACK chunk arrived!):
                    // emit it plus every consecutive held P-frame in exact decode order!
                    self.last_emitted_id = Some(frame_id);
                    let extra_complete_frames = self.drain_consecutive_completed(frame_id);
                    return ReassemblyStep {
                        complete_frame: Some(full),
                        extra_complete_frames,
                        needs_pli: false,
                        nack_request: None,
                        lost_chunks_delta,
                    };
                }
            }
        }

        // Active NACK fast-retransmission probe for screen-share streams:
        // 1) If an older frame (< frame_id) is still missing chunks, NACK its missing chunks!
        // 2) Or if the current frame has a hole at least 2 chunks behind `highest_chunk_seen`, NACK it!
        // 3) While `awaiting_keyframe == true`, NEVER waste bandwidth NACKing definite throwaway P-frames!
        let mut nack_request: Option<(u32, Vec<u16>)> = None;
        if self.inter_frame_gated {
            // Prioritize oldest incomplete frame first
            for (&fid, f) in &mut self.frames {
                if self.awaiting_keyframe {
                    let definitely_p_frame = f
                        .chunks
                        .first()
                        .and_then(|c| c.as_deref())
                        .is_some_and(is_definitely_wire_p_frame);
                    if definitely_p_frame {
                        continue;
                    }
                }
                let can_nack = f
                    .last_nack_at
                    .map_or(true, |t| now.duration_since(t) >= Duration::from_millis(22));
                if !can_nack {
                    continue;
                }
                let scan_limit = if fid < frame_id {
                    f.total_chunks
                } else {
                    // Tolerate 1-packet natural UDP reordering before NACKing holes in the current frame
                    f.highest_chunk_seen.saturating_sub(1)
                };
                if scan_limit == 0 {
                    continue;
                }
                let mut missing = Vec::new();
                for ci in 0..scan_limit {
                    if f.chunks[usize::from(ci)].is_none() {
                        missing.push(ci);
                        if missing.len() >= MAX_NACK_CHUNKS_PER_REQ {
                            break;
                        }
                    }
                }
                if !missing.is_empty() {
                    f.last_nack_at = Some(now);
                    nack_request = Some((fid, missing));
                    break;
                }
            }
        }

        let needs_pli = self.inter_frame_gated && (dropped_incomplete || self.awaiting_keyframe);
        ReassemblyStep {
            complete_frame: None,
            extra_complete_frames: Vec::new(),
            needs_pli,
            nack_request,
            lost_chunks_delta,
        }
    }
}

/// Checks our compact 7-byte Echo video header (`0xEC`, `codec`, `flags`, ...) or JPEG SOI (`0xFF 0xD8`).
const fn is_wire_video_keyframe(bytes: &[u8]) -> bool {
    if bytes.len() >= 8 && bytes[0] == 0xEC {
        return (bytes[2] & 1) != 0;
    }
    bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8
}

/// Returns `true` only when chunk #0 definitely carries our Echo video wire header (`0xEC`)
/// with the keyframe bit cleared (`(flags & 1) == 0`), avoiding false positives on short chunks.
const fn is_definitely_wire_p_frame(bytes: &[u8]) -> bool {
    bytes.len() >= 3 && bytes[0] == 0xEC && (bytes[2] & 1) == 0
}

fn create_high_throughput_udp_socket() -> Result<UdpSocket, String> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .map_err(|e| format!("No se pudo crear socket UDP P2P: {e}"))?;
    let _ = sock.set_recv_buffer_size(UDP_RECV_BUFFER_BYTES);
    let _ = sock.set_send_buffer_size(UDP_SEND_BUFFER_BYTES);
    let bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    sock.bind(&SockAddr::from(bind_addr))
        .map_err(|e| format!("No se pudo enlazar socket UDP P2P: {e}"))?;
    let udp: UdpSocket = sock.into();
    let _ = udp.set_read_timeout(Some(Duration::from_millis(25)));
    Ok(udp)
}

fn create_high_throughput_udp_socket_v6() -> Option<UdpSocket> {
    let sock = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP)).ok()?;
    let _ = sock.set_only_v6(true);
    let _ = sock.set_recv_buffer_size(UDP_RECV_BUFFER_BYTES);
    let _ = sock.set_send_buffer_size(UDP_SEND_BUFFER_BYTES);
    let bind_addr = SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0);
    sock.bind(&SockAddr::from(bind_addr)).ok()?;
    let udp: UdpSocket = sock.into();
    let _ = udp.set_read_timeout(Some(Duration::from_millis(40)));
    Some(udp)
}

const fn is_cgnat_ip(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && o[1] >= 64 && o[1] <= 127
}

const fn is_global_unicast_ipv6(ip: Ipv6Addr) -> bool {
    let seg0 = ip.segments()[0];
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && (seg0 & 0xFFC0) != 0xFE80 // not link-local fe80::/10
        && (seg0 & 0xFE00) != 0xFC00 // not ULA fc00::/7
}

/// Rolling 1-second bitrate, 15-second sliding peak, packet-loss, and voice-first AIMD congestion state.
struct TelemetryState {
    window_start: Instant,
    tx_bytes_window: u64,
    rx_bytes_window: u64,
    rx_chunks_ok_window: u64,
    rx_chunks_lost_window: u64,
    tx_nack_chunks_window: u64,
    tx_plis_window: u64,
    pli_secs_streak: u32,
    clean_secs_streak: u32,
    tx_recent_mbps: VecDeque<f32>,
    rx_recent_mbps: VecDeque<f32>,
    snapshot: P2pScreenTelemetry,
}

impl Default for TelemetryState {
    fn default() -> Self {
        Self {
            window_start: Instant::now(),
            tx_bytes_window: 0,
            rx_bytes_window: 0,
            rx_chunks_ok_window: 0,
            rx_chunks_lost_window: 0,
            tx_nack_chunks_window: 0,
            tx_plis_window: 0,
            pli_secs_streak: 0,
            clean_secs_streak: 0,
            tx_recent_mbps: VecDeque::with_capacity(TELEMETRY_PEAK_WINDOW_SECS + 1),
            rx_recent_mbps: VecDeque::with_capacity(TELEMETRY_PEAK_WINDOW_SECS + 1),
            snapshot: P2pScreenTelemetry::default(),
        }
    }
}

impl TelemetryState {
    fn reset_peaks(&mut self) {
        self.tx_recent_mbps.clear();
        self.rx_recent_mbps.clear();
        self.pli_secs_streak = 0;
        self.clean_secs_streak = 0;
        self.snapshot.tx_peak_bitrate_mbps = self.snapshot.tx_bitrate_mbps;
        self.snapshot.rx_peak_bitrate_mbps = self.snapshot.rx_bitrate_mbps;
    }

    fn maybe_roll_window(&mut self, congestion_scale_permille: Option<&AtomicU32>) {
        let elapsed = self.window_start.elapsed().as_secs_f32();
        if elapsed >= 1.0 {
            #[allow(clippy::cast_precision_loss)]
            let tx_mbps = (self.tx_bytes_window as f32 * 8.0) / (elapsed * 1_000_000.0);
            #[allow(clippy::cast_precision_loss)]
            let rx_mbps = (self.rx_bytes_window as f32 * 8.0) / (elapsed * 1_000_000.0);
            self.snapshot.tx_bitrate_mbps = tx_mbps;
            if self.tx_recent_mbps.len() >= TELEMETRY_PEAK_WINDOW_SECS {
                let _ = self.tx_recent_mbps.pop_front();
            }
            self.tx_recent_mbps.push_back(tx_mbps);
            self.snapshot.tx_peak_bitrate_mbps = self
                .tx_recent_mbps
                .iter()
                .copied()
                .fold(0.0_f32, f32::max);

            self.snapshot.rx_bitrate_mbps = rx_mbps;
            if self.rx_recent_mbps.len() >= TELEMETRY_PEAK_WINDOW_SECS {
                let _ = self.rx_recent_mbps.pop_front();
            }
            self.rx_recent_mbps.push_back(rx_mbps);
            self.snapshot.rx_peak_bitrate_mbps = self
                .rx_recent_mbps
                .iter()
                .copied()
                .fold(0.0_f32, f32::max);

            let total_chunks = self.rx_chunks_ok_window + self.rx_chunks_lost_window;
            self.snapshot.packet_loss_pct = if total_chunks > 0 {
                #[allow(clippy::cast_precision_loss)]
                let pct = (self.rx_chunks_lost_window as f32 / total_chunks as f32) * 100.0;
                pct.clamp(0.0, 100.0)
            } else {
                0.0
            };

            // Voice-first AIMD congestion control on the broadcaster:
            // If sustained packet loss (repeated PLIs, consecutive PLI seconds, or heavy NACK
            // retransmits) hits the link, ease pacing & encoder ceiling immediately so home
            // routers NEVER tail-drop voice!
            if let Some(scale_atom) = congestion_scale_permille {
                if self.tx_bytes_window > 0 {
                    if self.tx_plis_window >= 1 {
                        self.pli_secs_streak = self.pli_secs_streak.saturating_add(1);
                    } else {
                        self.pli_secs_streak = 0;
                    }
                    if self.tx_plis_window >= 2
                        || self.pli_secs_streak >= 2
                        || self.tx_nack_chunks_window >= 24
                    {
                        let cur = scale_atom.load(Ordering::Relaxed).clamp(150, 1_000);
                        let next = (cur.saturating_mul(80) / 100).max(150);
                        scale_atom.store(next, Ordering::Relaxed);
                        self.clean_secs_streak = 0;
                        self.pli_secs_streak = 0;
                    } else if self.tx_plis_window == 0 && self.tx_nack_chunks_window <= 2 {
                        self.clean_secs_streak = self.clean_secs_streak.saturating_add(1);
                        if self.clean_secs_streak >= 4 && self.clean_secs_streak % 2 == 0 {
                            let cur = scale_atom.load(Ordering::Relaxed).clamp(150, 1_000);
                            if cur < 1_000 {
                                scale_atom.store((cur + 50).min(1_000), Ordering::Relaxed);
                            }
                        }
                    } else {
                        self.clean_secs_streak = 0;
                    }
                }
            }

            self.tx_bytes_window = 0;
            self.rx_bytes_window = 0;
            self.rx_chunks_ok_window = 0;
            self.rx_chunks_lost_window = 0;
            self.tx_nack_chunks_window = 0;
            self.tx_plis_window = 0;
            self.window_start = Instant::now();
        }
    }
}

/// Cross-frame Token-Bucket UDP pacer owned by `echo-p2p-vtx`.
///
/// Guarantees video frames (including massive ARK IDR keyframes) NEVER blast multi-gigabit
/// micro-bursts into home router FIFO queues — keeping voice latency flat and loss at 0%!
struct TokenBucketPacer {
    next_send_at: Instant,
}

impl TokenBucketPacer {
    fn new() -> Self {
        Self {
            next_send_at: Instant::now(),
        }
    }

    fn compute_chunk_interval_ns(datagram_bytes: usize, wire_cap_mbps: f64) -> u64 {
        let clamped_mbps = wire_cap_mbps.clamp(6.0, 690.0);
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss
        )]
        let ns = ((datagram_bytes.max(64) as f64) * 8_000.0 / clamped_mbps).round() as u64;
        ns.max(1_000)
    }

    fn effective_wire_cap_mbps(
        target_mbps: u32,
        congestion_permille: u32,
        peer_count: usize,
    ) -> f64 {
        let peers = u32::try_from(peer_count).unwrap_or(1).clamp(1, 8);
        let eff_mbps = (f64::from(target_mbps.clamp(2, 100))
            * (f64::from(congestion_permille.clamp(150, 1_000)) / 1_000.0))
            .max(4.0);
        (eff_mbps * 1.15 * f64::from(peers)).clamp(6.0, 690.0)
    }

    fn pace_datagram(
        &mut self,
        datagram_bytes: usize,
        target_mbps: u32,
        congestion_permille: u32,
        peer_count: usize,
    ) {
        let wire_cap_mbps =
            Self::effective_wire_cap_mbps(target_mbps, congestion_permille, peer_count);

        let now = Instant::now();
        if let Some(floor) = now.checked_sub(PACER_MAX_BURST_LEAD) {
            if self.next_send_at < floor {
                self.next_send_at = floor;
            }
        }
        if self.next_send_at > now {
            let rem = self.next_send_at.saturating_duration_since(now);
            if rem >= Duration::from_millis(2) {
                std::thread::sleep(rem.saturating_sub(Duration::from_millis(1)));
            }
            while Instant::now() < self.next_send_at {
                std::thread::yield_now();
            }
        }
        let step_ns = Self::compute_chunk_interval_ns(datagram_bytes, wire_cap_mbps);
        self.next_send_at += Duration::from_nanos(step_ns);
    }
}

/// Work items serialized through `echo-p2p-vtx` so BOTH video frames and NACK retransmissions
/// obey the exact same voice-protecting Token-Bucket pacer without ever blocking `echo-p2p-rx`!
enum VideoTxJob {
    Frame {
        is_screen: bool,
        frame_bytes: Vec<u8>,
    },
    NackResend {
        requester_uid: String,
        frame_id: u32,
        chunk_indices: Vec<u16>,
    },
}

/// Cached transmitted screen-share frame chunks for instant NACK fast retransmission.
struct CachedTxFrame {
    total_chunks: u16,
    chunks: Vec<Vec<u8>>,
    last_resent_ms: Vec<u64>,
}

/// Active 100% Direct Peer-to-Peer UDP media transport session
/// (**0 bytes/s on server, 0 open router ports, 0 peer relaying!**).
pub struct P2pMediaSession {
    socket: Arc<UdpSocket>,
    /// Optional dual-stack IPv6 UDP socket (bypasses IPv4 CGNAT with zero open ports).
    socket_v6: Option<Arc<UdpSocket>>,
    local_secret: StaticSecret,
    /// Ephemeral X25519 public key (64 hex chars) to send via server signaling.
    pub public_key_hex: String,
    /// STUN-discovered public IPv4 `ip:port`, if reachable.
    pub public_addr: Option<String>,
    /// Local LAN IPv4 `ip:port` for ultra-low-latency direct LAN peering.
    pub local_addr: Option<String>,
    /// Global routable IPv6 `[ipv6]:port`, if available on this machine/ISP.
    pub ipv6_addr: Option<String>,
    /// `true` when multi-server STUN detected port-varying Symmetric NAT / CGNAT locally.
    pub symmetric_nat: bool,
    /// Read-mostly TX peer table (shared read lock during high-rate UDP sending!).
    peers_tx: Arc<RwLock<HashMap<String, PeerTxState>>>,
    /// RX peer decryption & reassembly state (owned primarily by `echo-p2p-rx`).
    peers_rx: Arc<Mutex<HashMap<String, PeerRxState>>>,
    /// Ring cache of the last 36 sent screen-share frames for instant NACK chunk retransmission.
    tx_screen_cache: Arc<Mutex<BTreeMap<u32, CachedTxFrame>>>,
    /// Dedicated bounded async video & NACK TX queue (`echo-p2p-vtx`) obeying Token-Bucket pacing
    /// so video bursts NEVER block 120 FPS capture OR starve call voice packets!
    video_tx_queue: Mutex<Option<SyncSender<VideoTxJob>>>,
    /// User-configured screen-share target bitrate in Mbps (`2..=100`) for Token-Bucket pacing.
    target_screen_bitrate_mbps: AtomicU32,
    /// Adaptive AIMD congestion scale in permille (`150..=1000`, where `1000` = 100% target bitrate).
    congestion_scale_permille: AtomicU32,
    /// Monotonic epoch anchoring lock-free millisecond timestamps (`last_udp_rx_ms`, `last_broadcaster_pli_ms`).
    session_epoch: Instant,
    /// Lock-free monotonic ms of the last forced local IDR keyframe (broadcaster PLI cooldown).
    last_broadcaster_pli_ms: AtomicU64,
    /// Set when `video_tx_queue` drops a P-frame under congestion so dependent P-frames are skipped until next IDR.
    vtx_drop_needs_idr: AtomicBool,
    /// Remote peer user IDs currently watching OUR local screen share -> their hardware decoder capability mask.
    screen_watchers: Arc<Mutex<HashMap<String, u8>>>,
    /// Remote broadcaster user IDs whose screen share WE are currently watching (re-synced via keepalive).
    watching_broadcasters: Arc<Mutex<HashSet<String>>>,
    /// Local hardware decoder capability bitmask sent inside `PKT_SCREEN_WATCH`.
    local_decoder_caps: AtomicU8,
    /// Optional direct zero-hop callback for completed remote screen-share video frames.
    screen_rx_sink: Arc<RwLock<Option<ScreenFrameRxSink>>>,
    /// Optional direct zero-hop callback when a remote viewer sends PLI (immediate IDR keyframe!).
    screen_pli_sink: Arc<RwLock<Option<ScreenPliRxSink>>>,
    /// Optional direct zero-hop callback for incoming decrypted mono voice PCM.
    audio_rx_sink: Arc<RwLock<Option<AudioFrameRxSink>>>,
    /// Optional direct zero-hop callback for incoming spatial screen-share audio packets.
    screen_audio_rx_sink: Arc<RwLock<Option<ScreenAudioRxSink>>>,
    /// Real-time screen-share bitrate, loss %, NACK, and PLI telemetry.
    telemetry: Arc<Mutex<TelemetryState>>,
    incoming: Arc<Mutex<Vec<P2pIncomingMedia>>>,
    running: Arc<AtomicBool>,
    nonce_counter: AtomicU64,
    frame_counter: AtomicU64,
}

impl P2pMediaSession {
    /// Binds high-throughput IPv4 (+ optional IPv6) UDP sockets (16 MB RX / 8 MB TX), runs parallel
    /// multi-server STUN + IPv6 discovery (~300 ms total, 0 open router ports), generates
    /// an ephemeral X25519 keypair, and starts the 100% Direct P2P RX/TX threads.
    ///
    /// # Errors
    ///
    /// Returns an error if binding the primary local IPv4 UDP socket fails.
    pub fn start() -> Result<Arc<Self>, String> {
        let socket = create_high_throughput_udp_socket()?;
        let bound_port = socket.local_addr().map(|a| a.port()).unwrap_or(0);
        let socket_v6_raw = create_high_throughput_udp_socket_v6();
        let bound_port_v6 = socket_v6_raw
            .as_ref()
            .and_then(|s| s.local_addr().ok())
            .map(|a| a.port())
            .unwrap_or(0);

        let local_ip = discover_local_lan_ip().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let local_addr = Some(SocketAddr::new(local_ip, bound_port).to_string());

        // Run IPv4 multi-server STUN and IPv6 discovery IN PARALLEL (0 open router ports!)
        let (stun_diag, ipv6_addr_sa) = std::thread::scope(|scope| {
            let v6_handle = scope.spawn(|| {
                socket_v6_raw
                    .as_ref()
                    .and_then(|s6| discover_global_ipv6_addr(s6, bound_port_v6))
            });
            let stun = discover_stun_public_addr_and_nat(&socket);
            let v6 = v6_handle.join().ok().flatten();
            (stun, v6)
        });

        let public_addr = stun_diag.0.map(|a| a.to_string());
        let ipv6_addr = ipv6_addr_sa.map(|a| a.to_string());
        let symmetric_nat = matches!(stun_diag.1, NatBehaviorKind::SymmetricNat { .. });

        let local_secret = StaticSecret::random_from_rng(OsRng);
        let public_key = PublicKey::from(&local_secret);
        let public_key_hex = hex::encode(public_key.as_bytes());

        info!(
            local = ?local_addr,
            public = ?public_addr,
            ipv6 = ?ipv6_addr,
            symmetric_nat,
            rx_buf_mb = UDP_RECV_BUFFER_BYTES / (1024 * 1024),
            tx_buf_mb = UDP_SEND_BUFFER_BYTES / (1024 * 1024),
            "Initialized 100% Strict Direct P2P UDP media transport (IPv4 + IPv6, 0 open router ports, 0 bytes on server)"
        );

        let (vtx_tx, vtx_rx) = mpsc::sync_channel::<VideoTxJob>(24);

        let session = Arc::new(Self {
            socket: Arc::new(socket),
            socket_v6: socket_v6_raw.map(Arc::new),
            local_secret,
            public_key_hex,
            public_addr,
            local_addr,
            ipv6_addr,
            symmetric_nat,
            peers_tx: Arc::new(RwLock::new(HashMap::new())),
            peers_rx: Arc::new(Mutex::new(HashMap::new())),
            tx_screen_cache: Arc::new(Mutex::new(BTreeMap::new())),
            video_tx_queue: Mutex::new(Some(vtx_tx)),
            target_screen_bitrate_mbps: AtomicU32::new(25),
            congestion_scale_permille: AtomicU32::new(1_000),
            session_epoch: Instant::now(),
            last_broadcaster_pli_ms: AtomicU64::new(0),
            vtx_drop_needs_idr: AtomicBool::new(false),
            screen_watchers: Arc::new(Mutex::new(HashMap::new())),
            watching_broadcasters: Arc::new(Mutex::new(HashSet::new())),
            local_decoder_caps: AtomicU8::new(0x01),
            screen_rx_sink: Arc::new(RwLock::new(None)),
            screen_pli_sink: Arc::new(RwLock::new(None)),
            audio_rx_sink: Arc::new(RwLock::new(None)),
            screen_audio_rx_sink: Arc::new(RwLock::new(None)),
            telemetry: Arc::new(Mutex::new(TelemetryState::default())),
            incoming: Arc::new(Mutex::new(Vec::new())),
            running: Arc::new(AtomicBool::new(true)),
            nonce_counter: AtomicU64::new(1),
            frame_counter: AtomicU64::new(1),
        });

        let recv_session = Arc::clone(&session);
        std::thread::Builder::new()
            .name("echo-p2p-rx".to_owned())
            .spawn(move || recv_session.receive_loop())
            .map_err(|e| format!("No se pudo iniciar hilo receptor P2P: {e}"))?;

        if let Some(ref sock6) = session.socket_v6 {
            let recv6_session = Arc::clone(&session);
            let s6 = Arc::clone(sock6);
            let _ = std::thread::Builder::new()
                .name("echo-p2p-rx6".to_owned())
                .spawn(move || recv6_session.receive_extra_socket_loop(s6, None));
        }

        let tx_session = Arc::clone(&session);
        std::thread::Builder::new()
            .name("echo-p2p-vtx".to_owned())
            .spawn(move || {
                let mut pacer = TokenBucketPacer::new();
                while let Ok(job) = vtx_rx.recv() {
                    if !tx_session.running.load(Ordering::Relaxed) {
                        break;
                    }
                    match job {
                        VideoTxJob::Frame {
                            is_screen,
                            frame_bytes,
                        } => {
                            tx_session.send_video_frame_paced(is_screen, &frame_bytes, &mut pacer);
                        }
                        VideoTxJob::NackResend {
                            requester_uid,
                            frame_id,
                            chunk_indices,
                        } => {
                            if tx_session.handle_incoming_nack_paced(
                                &requester_uid,
                                frame_id,
                                &chunk_indices,
                                &mut pacer,
                            ) {
                                let _ = tx_session.trigger_broadcaster_pli(false);
                            }
                        }
                    }
                }
            })
            .map_err(|e| format!("No se pudo iniciar hilo transmisor de vídeo P2P: {e}"))?;

        Ok(session)
    }

    #[inline]
    fn now_ms(&self) -> u64 {
        #[allow(clippy::cast_possible_truncation)]
        let elapsed = self.session_epoch.elapsed().as_millis() as u64;
        elapsed.saturating_add(1)
    }

    /// Updates the configured screen-share bitrate ceiling (Mbps) for cross-frame Token-Bucket
    /// pacing, resets AIMD congestion backoff to 100%, and clears stale peak telemetry.
    pub fn set_screen_bitrate_mbps(&self, bitrate_mbps: u32) {
        let clamped = bitrate_mbps.clamp(2, 100);
        self.target_screen_bitrate_mbps
            .store(clamped, Ordering::Relaxed);
        self.congestion_scale_permille
            .store(1_000, Ordering::Relaxed);
        self.reset_screen_telemetry_peaks();
    }

    /// Returns the live congestion-adapted screen-share bitrate (Mbps) for the hardware encoder,
    /// smoothly backing off during sustained router/ISP loss so voice calls never cut out.
    #[must_use]
    pub fn effective_screen_bitrate_mbps(&self, configured_mbps: u32) -> u32 {
        let cfg = configured_mbps.clamp(2, 100);
        let scale = self
            .congestion_scale_permille
            .load(Ordering::Relaxed)
            .clamp(150, 1_000);
        let scaled = (u64::from(cfg) * u64::from(scale)) / 1_000;
        let floor = 4_u32.min(cfg);
        #[allow(clippy::cast_possible_truncation)]
        let scaled_u32 = scaled as u32;
        scaled_u32.clamp(floor, cfg)
    }

    /// Resets rolling peak TX/RX bitrate telemetry (e.g. when switching bitrate or reopening a stream).
    pub fn reset_screen_telemetry_peaks(&self) {
        if let Ok(mut t) = self.telemetry.lock() {
            t.reset_peaks();
        }
    }

    /// Fires the local broadcaster's IDR keyframe callback (`screen_pli_sink`), strictly honoring
    /// [`BROADCASTER_PLI_COOLDOWN_MS`] unless `force_immediate` is `true` (new watcher join).
    ///
    /// Returns `(fired, handled_by_sink)` so callers avoid double-firing or bypassing cooldown.
    fn trigger_broadcaster_pli(&self, force_immediate: bool) -> (bool, bool) {
        let now = self.now_ms();
        if force_immediate {
            self.last_broadcaster_pli_ms.store(now, Ordering::Relaxed);
        } else {
            let prev = self.last_broadcaster_pli_ms.load(Ordering::Relaxed);
            if prev > 0 && now.saturating_sub(prev) < BROADCASTER_PLI_COOLDOWN_MS {
                return (false, false);
            }
            if self
                .last_broadcaster_pli_ms
                .compare_exchange(prev, now, Ordering::AcqRel, Ordering::Relaxed)
                .is_err()
            {
                return (false, false);
            }
        }
        let handled = self.screen_pli_sink.read().is_ok_and(|guard| {
            guard.as_ref().is_some_and(|sink| {
                sink();
                true
            })
        });
        (true, handled)
    }

    /// Human-readable local NAT / P2P capability badge for "Estadísticas técnicas".
    #[must_use]
    pub fn local_nat_summary(&self) -> String {
        match (self.ipv6_addr.is_some(), self.symmetric_nat) {
            (true, false) => "IPv6 + IPv4 Directo".to_owned(),
            (true, true) => "IPv6 Directo (IPv4 NAT Simétrico)".to_owned(),
            (false, true) => "NAT Simétrico / CGNAT (Conflictivo)".to_owned(),
            (false, false) => "IPv4 Cone NAT (Directo)".to_owned(),
        }
    }

    /// Returns a live snapshot of screen-share network telemetry (bitrates, packet loss %, NACKs, PLIs).
    #[must_use]
    pub fn screen_telemetry(&self) -> P2pScreenTelemetry {
        let Ok(mut g) = self.telemetry.lock() else {
            return P2pScreenTelemetry::default();
        };
        g.maybe_roll_window(Some(&self.congestion_scale_permille));
        g.snapshot
    }

    /// Configures this client's probed hardware decoder capability bitmask (`CODEC_CAP_*`)
    /// so broadcasters automatically negotiate a hardware-decodable codec for us (e.g. HEVC on RTX 2060).
    pub fn set_local_decoder_caps(&self, caps_mask: u8) {
        self.local_decoder_caps
            .store(caps_mask | 0x01, Ordering::Relaxed);
    }

    /// Registers a direct zero-hop callback for incoming completed screen-share video frames.
    pub fn set_screen_frame_rx_sink(&self, sink: Option<ScreenFrameRxSink>) {
        if let Ok(mut g) = self.screen_rx_sink.write() {
            *g = sink;
        }
    }

    /// Registers a direct zero-hop callback invoked immediately when a viewer requests an IDR keyframe.
    pub fn set_screen_pli_sink(&self, sink: Option<ScreenPliRxSink>) {
        if let Ok(mut g) = self.screen_pli_sink.write() {
            *g = sink;
        }
    }

    /// Registers a direct zero-hop callback for incoming decrypted mono voice PCM (both UDP & E2EE relay).
    pub fn set_audio_rx_sink(&self, sink: Option<AudioFrameRxSink>) {
        if let Ok(mut g) = self.audio_rx_sink.write() {
            *g = sink;
        }
    }

    /// Registers a direct zero-hop callback for incoming spatial screen-share audio packets.
    pub fn set_screen_audio_rx_sink(&self, sink: Option<ScreenAudioRxSink>) {
        if let Ok(mut g) = self.screen_audio_rx_sink.write() {
            *g = sink;
        }
    }

    /// Registers or updates a remote peer's endpoints and X25519 public key (convenience wrapper).
    pub fn register_peer(
        &self,
        user_id: &str,
        public_addr: Option<&str>,
        local_addr: Option<&str>,
        remote_pubkey_hex: &str,
    ) -> bool {
        self.register_peer_full(user_id, public_addr, local_addr, None, remote_pubkey_hex)
    }

    /// Registers or updates a remote peer's verified IPv6, LAN, STUN endpoints and X25519 key.
    ///
    /// Returns `true` if this peer was newly added or rotated their ephemeral X25519 keypair
    /// (signaling the caller to immediately reply with our own `P2pOffer`), or `false` if this was
    /// an idempotent update for the exact same keypair.
    pub fn register_peer_full(
        &self,
        user_id: &str,
        public_addr: Option<&str>,
        local_addr: Option<&str>,
        ipv6_addr: Option<&str>,
        remote_pubkey_hex: &str,
    ) -> bool {
        let trimmed_hex = remote_pubkey_hex.trim();
        let Ok(raw_pub) = hex::decode(trimmed_hex) else {
            return false;
        };
        let Ok(pub_bytes): Result<[u8; 32], _> = raw_pub.try_into() else {
            return false;
        };

        let mut candidates = Vec::new();
        // 1. Global IPv6 FIRST when both endpoints support IPv6 (completely bypasses IPv4 CGNAT!)
        if self.socket_v6.is_some() {
            if let Some(v6_str) = ipv6_addr {
                if let Ok(sa @ SocketAddr::V6(v6_sa)) = v6_str.parse::<SocketAddr>() {
                    if is_global_unicast_ipv6(*v6_sa.ip()) {
                        candidates.push(sa);
                    }
                }
            }
        }
        // 2. Direct LAN IPv4 (sub-millisecond on same Wi-Fi/Ethernet)
        if let Some(addr_str) = local_addr {
            if let Ok(sa) = addr_str.parse::<SocketAddr>() {
                if !candidates.contains(&sa) {
                    candidates.push(sa);
                }
            }
        }
        // 3. Public STUN/UPnP IPv4 + ±1..±32 sequential port prediction probes
        let mut probe_addrs = Vec::new();
        let mut public_ipv4 = None;
        if let Some(addr_str) = public_addr {
            if let Ok(sa) = addr_str.parse::<SocketAddr>() {
                if let IpAddr::V4(v4) = sa.ip() {
                    if !v4.is_private() && !v4.is_loopback() && !v4.is_unspecified() && !is_cgnat_ip(v4) {
                        public_ipv4 = Some(v4);
                    }
                }
                if !candidates.contains(&sa) {
                    candidates.push(sa);
                }
                for delta in 1_i32..=32 {
                    for sign in [1_i32, -1_i32] {
                        let next_port = i32::from(sa.port()) + delta * sign;
                        if let Ok(p) = u16::try_from(next_port) {
                            if p > 1024 {
                                let predicted = SocketAddr::new(sa.ip(), p);
                                if !candidates.contains(&predicted)
                                    && !probe_addrs.contains(&predicted)
                                {
                                    probe_addrs.push(predicted);
                                }
                            }
                        }
                    }
                }
            }
        }

        // Fast idempotent path: same X25519 key -> preserve verified UDP/Peer-Hop route & live streams
        let now_ms = self.now_ms();
        if let Ok(mut guard) = self.peers_tx.write() {
            if let Some(existing) = guard.get_mut(user_id) {
                if existing.remote_pubkey_hex.eq_ignore_ascii_case(trimmed_hex) {
                    for sa in candidates {
                        if !existing.candidate_addrs.contains(&sa) {
                            existing.candidate_addrs.push(sa);
                        }
                    }
                    for sa in probe_addrs {
                        if !existing.probe_addrs.contains(&sa) {
                            existing.probe_addrs.push(sa);
                        }
                    }
                    if let Some(v4) = public_ipv4 {
                        existing.public_ipv4 = Some(v4);
                    }
                    if !existing.is_udp_healthy(now_ms) {
                        existing.last_reoffer_at = Instant::now();
                    }
                    let peer_snap = existing.clone();
                    drop(guard);
                    self.punch_single_peer(&peer_snap, !peer_snap.is_udp_healthy(now_ms));
                    return false;
                }
            }
        }

        let remote_pub = PublicKey::from(pub_bytes);
        let shared = self.local_secret.diffie_hellman(&remote_pub);
        let Ok(cipher_tx) = ChaCha20Poly1305::new_from_slice(shared.as_bytes()) else {
            return false;
        };
        let Ok(cipher_rx) = ChaCha20Poly1305::new_from_slice(shared.as_bytes()) else {
            return false;
        };
        let shared_b = shared.as_bytes();
        let spray_seed = u64::from_le_bytes([
            shared_b[0],
            shared_b[1],
            shared_b[2],
            shared_b[3],
            shared_b[4],
            shared_b[5],
            shared_b[6],
            shared_b[7],
        ]) ^ 0x9E37_79B9_7F4A_7C15;

        let now = Instant::now();
        let new_tx = PeerTxState {
            user_id: user_id.to_owned(),
            remote_pubkey_hex: trimmed_hex.to_owned(),
            cipher: cipher_tx,
            candidate_addrs: candidates,
            probe_addrs,
            public_ipv4,
            verified_addr: None,
            override_socket: None,
            registered_at: now,
            last_reoffer_at: now,
            last_udp_rx_ms: Arc::new(AtomicU64::new(0)),
            spray_seed,
            spray_round: 0,
            last_birthday_burst_at: None,
        };
        let peer_snap = new_tx.clone();

        if let Ok(mut guard) = self.peers_tx.write() {
            guard.insert(user_id.to_owned(), new_tx);
        }
        if let Ok(mut guard) = self.peers_rx.lock() {
            guard.insert(
                user_id.to_owned(),
                PeerRxState {
                    user_id: user_id.to_owned(),
                    cipher: cipher_rx,
                    verified_addr: None,
                    webcam_reassembly: SlidingFrameReassembler::new(false),
                    screen_reassembly: SlidingFrameReassembler::new(true),
                    preview_reassembly: SlidingFrameReassembler::new(false),
                    last_pli_sent: None,
                },
            );
        }

        // Immediate dual-shot IPv6 + IPv4 UDP hole punch on registration
        self.punch_single_peer(&peer_snap, true);
        true
    }

    /// Returns `true` if `user_id` is currently registered with an X25519 key in this session.
    #[must_use]
    pub fn has_registered_peer(&self, user_id: &str) -> bool {
        self.peers_tx
            .read()
            .ok()
            .is_some_and(|g| g.contains_key(user_id))
    }

    /// Returns `true` if `user_id` has an active, recently verified direct UDP endpoint.
    #[must_use]
    pub fn has_verified_peer(&self, user_id: &str) -> bool {
        let now_ms = self.now_ms();
        self.peers_tx
            .read()
            .ok()
            .and_then(|g| g.get(user_id).map(|p| p.is_udp_healthy(now_ms)))
            .unwrap_or(false)
    }

    /// Returns `true` if `user_id` currently has a healthy direct UDP route.
    #[must_use]
    pub fn has_connected_peer(&self, user_id: &str) -> bool {
        self.has_verified_peer(user_id)
    }

    /// Reports the live 100% Direct P2P transport path status for `user_id`.
    #[must_use]
    pub fn peer_transport_status(&self, user_id: &str) -> PeerTransportStatus {
        let Ok(g) = self.peers_tx.read() else {
            return PeerTransportStatus::Connecting;
        };
        let Some(p) = g.get(user_id) else {
            return PeerTransportStatus::Connecting;
        };
        if p.is_udp_healthy(self.now_ms()) {
            if p.verified_addr.is_some_and(|a| a.is_ipv6()) {
                PeerTransportStatus::DirectIpv6
            } else {
                PeerTransportStatus::DirectIpv4
            }
        } else {
            PeerTransportStatus::Connecting
        }
    }

    /// Sends an immediate encrypted UDP hole-punching keepalive to all registered peers
    /// (probing IPv6, LAN, public IPv4 & predicted ports for any unverified peers).
    pub fn punch_keepalive(&self) {
        let now_ms = self.now_ms();
        let peers: Vec<PeerTxState> = self
            .peers_tx
            .read()
            .ok()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        for peer in &peers {
            self.punch_single_peer(peer, !peer.is_udp_healthy(now_ms));
        }
    }

    #[inline]
    fn send_udp_datagram(&self, peer: &PeerTxState, datagram: &[u8], addr: SocketAddr) {
        if addr.is_ipv6() {
            if let Some(ref s6) = self.socket_v6 {
                let _ = s6.send_to(datagram, addr);
            }
            return;
        }
        if let Some(ref ov) = peer.override_socket {
            let _ = ov.send_to(datagram, addr);
        } else {
            let _ = self.socket.send_to(datagram, addr);
        }
    }

    fn punch_single_peer(&self, peer: &PeerTxState, include_probes: bool) {
        let mut plaintext = [0_u8; 11];
        plaintext[0] = PKT_KEEPALIVE;
        plaintext[1..11].copy_from_slice(b"echo-punch");

        let seq = self.nonce_counter.fetch_add(1, Ordering::Relaxed);
        let mut nonce_bytes = [0_u8; 12];
        nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
        let nonce = Nonce::from_slice(&nonce_bytes);

        let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) else {
            return;
        };
        let mut datagram = Vec::with_capacity(12 + ciphertext.len());
        datagram.extend_from_slice(&nonce_bytes);
        datagram.extend_from_slice(&ciphertext);

        if peer.is_udp_healthy(self.now_ms()) {
            if let Some(verified) = peer.verified_addr {
                self.send_udp_datagram(peer, &datagram, verified);
                return;
            }
        }
        // Unverified or stale route: punch verified_addr (if any), all IPv6/LAN/STUN candidates, and ±32 probes!
        if let Some(verified) = peer.verified_addr {
            self.send_udp_datagram(peer, &datagram, verified);
        }
        for &addr in &peer.candidate_addrs {
            self.send_udp_datagram(peer, &datagram, addr);
        }
        if include_probes {
            for &addr in &peer.probe_addrs {
                self.send_udp_datagram(peer, &datagram, addr);
            }
        }
    }

    /// Tailscale-style Birthday-Paradox multi-port spray on the primary socket:
    /// sprays 64 deterministic pseudo-random ports across `1025..=65534` on the remote public IPv4
    /// so Symmetric NAT ↔ Port-Restricted Cone NAT collide and open a direct P2P tunnel!
    fn spray_birthday_paradox_ports(&self, peer: &PeerTxState, round: u32) {
        let Some(pub_v4) = peer.public_ipv4 else {
            return;
        };
        let mut plaintext = [0_u8; 11];
        plaintext[0] = PKT_KEEPALIVE;
        plaintext[1..11].copy_from_slice(b"echo-bday!");

        let seq = self.nonce_counter.fetch_add(1, Ordering::Relaxed);
        let mut nonce_bytes = [0_u8; 12];
        nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
        let nonce = Nonce::from_slice(&nonce_bytes);
        let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) else {
            return;
        };
        let mut datagram = Vec::with_capacity(12 + ciphertext.len());
        datagram.extend_from_slice(&nonce_bytes);
        datagram.extend_from_slice(&ciphertext);

        let mut x = peer.spray_seed ^ u64::from(round).wrapping_mul(0x517C_C1B7_2722_0A95);
        for _ in 0..BIRTHDAY_SPRAY_PORTS_PER_ROUND {
            // SplitMix64 fast deterministic step
            x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = x;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            let port = 1025_u16 + ((z % 64_509) as u16);
            let target = SocketAddr::new(IpAddr::V4(pub_v4), port);
            let _ = self.socket.send_to(&datagram, target);
        }
    }

    /// Spawns a bounded, self-terminating Birthday-Paradox multi-socket burst (48 ephemeral UDP
    /// sockets, max 12 s) for a Symmetric-NAT local host trying to punch through to a remote peer.
    /// The first socket to receive a valid decrypted packet is promoted to `peer.override_socket`
    /// and all other 47 sockets close immediately!
    fn spawn_birthday_paradox_burst(self: &Arc<Self>, target_uid: String) {
        let session = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("echo-p2p-bday".to_owned())
            .spawn(move || {
                let mut pool: Vec<UdpSocket> = Vec::with_capacity(BIRTHDAY_BURST_SOCKETS);
                for _ in 0..BIRTHDAY_BURST_SOCKETS {
                    if let Ok(s) = UdpSocket::bind("0.0.0.0:0") {
                        let _ = s.set_nonblocking(true);
                        pool.push(s);
                    }
                }
                if pool.is_empty() {
                    return;
                }

                let started = Instant::now();
                let mut last_punch = Instant::now() - Duration::from_secs(1);
                let mut buf = [0_u8; 2_048];
                let mut winning: Option<(Arc<UdpSocket>, SocketAddr)> = None;

                while session.running.load(Ordering::Relaxed)
                    && started.elapsed() < BIRTHDAY_BURST_MAX_DURATION
                {
                    let peer_opt = session
                        .peers_tx
                        .read()
                        .ok()
                        .and_then(|g| g.get(&target_uid).cloned());
                    let Some(peer) = peer_opt else {
                        return;
                    };
                    if peer.is_udp_healthy(session.now_ms()) {
                        // Primary socket or IPv6 already succeeded -> close all probe sockets cleanly!
                        return;
                    }

                    if last_punch.elapsed() >= Duration::from_millis(300) {
                        let mut plaintext = [0_u8; 11];
                        plaintext[0] = PKT_KEEPALIVE;
                        plaintext[1..11].copy_from_slice(b"echo-bday!");
                        let seq = session.nonce_counter.fetch_add(1, Ordering::Relaxed);
                        let mut nonce_bytes = [0_u8; 12];
                        nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
                        let nonce = Nonce::from_slice(&nonce_bytes);
                        if let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) {
                            let mut dg = Vec::with_capacity(12 + ciphertext.len());
                            dg.extend_from_slice(&nonce_bytes);
                            dg.extend_from_slice(&ciphertext);
                            let v4_targets: Vec<SocketAddr> = peer
                                .candidate_addrs
                                .iter()
                                .copied()
                                .filter(SocketAddr::is_ipv4)
                                .chain(peer.probe_addrs.iter().take(4).copied())
                                .collect();
                            for s in &pool {
                                for &sa in &v4_targets {
                                    let _ = s.send_to(&dg, sa);
                                }
                            }
                        }
                        last_punch = Instant::now();
                    }

                    // Poll all ephemeral probe sockets for a valid decrypted response from `target_uid`
                    for idx in 0..pool.len() {
                        if let Ok((len, src_addr)) = pool[idx].recv_from(&mut buf) {
                            if len >= 29 {
                                let nonce = Nonce::from_slice(&buf[0..12]);
                                let ct = &buf[12..len];
                                if let Ok(plain) = peer.cipher.decrypt(nonce, ct) {
                                    let win_sock = pool.swap_remove(idx);
                                    let _ = win_sock.set_nonblocking(false);
                                    let _ = win_sock.set_read_timeout(Some(Duration::from_millis(40)));
                                    let arc_win = Arc::new(win_sock);
                                    // Immediately reply 3 encrypted ACKs out of the winning socket so the
                                    // remote peer locks onto this exact NAT port pair within < 50 ms!
                                    let mut ack_plain = [0_u8; 11];
                                    ack_plain[0] = PKT_KEEPALIVE;
                                    ack_plain[1..11].copy_from_slice(b"echo-ack!!");
                                    for _ in 0..3 {
                                        let ack_seq =
                                            session.nonce_counter.fetch_add(1, Ordering::Relaxed);
                                        let mut ack_nb = [0_u8; 12];
                                        ack_nb[4..12].copy_from_slice(&ack_seq.to_le_bytes());
                                        if let Ok(ack_ct) = peer
                                            .cipher
                                            .encrypt(Nonce::from_slice(&ack_nb), ack_plain.as_ref())
                                        {
                                            let mut ack_dg = Vec::with_capacity(12 + ack_ct.len());
                                            ack_dg.extend_from_slice(&ack_nb);
                                            ack_dg.extend_from_slice(&ack_ct);
                                            let _ = arc_win.send_to(&ack_dg, src_addr);
                                        }
                                    }

                                    // Promote winning socket & immediately dispatch first decrypted packet
                                    if let Ok(mut g) = session.peers_tx.write() {
                                        if let Some(p) = g.get_mut(&target_uid) {
                                            p.override_socket = Some(Arc::clone(&arc_win));
                                            p.verified_addr = Some(src_addr);
                                            p.last_udp_rx_ms
                                                .store(session.now_ms(), Ordering::Relaxed);
                                        }
                                    }
                                    info!(
                                        peer = %target_uid,
                                        addr = %src_addr,
                                        "Birthday-Paradox P2P burst punched through Symmetric NAT!"
                                    );
                                    session.dispatch_decrypted_peer_packet(
                                        target_uid.clone(),
                                        &plain,
                                        len,
                                        Some(src_addr),
                                        Some(&arc_win),
                                    );
                                    winning = Some((arc_win, src_addr));
                                    break;
                                }
                            }
                        }
                    }

                    if winning.is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(12));
                }

                // Drop all 47 losing probe sockets immediately; keep ONLY the single winning socket alive!
                drop(pool);
                if let Some((win_sock, _)) = winning {
                    session.receive_extra_socket_loop(win_sock, Some(target_uid));
                }
            });
    }

    fn dispatch_decrypted_peer_packet(
        &self,
        uid: String,
        plain: &[u8],
        wire_len: usize,
        from_udp_addr: Option<SocketAddr>,
        from_override_socket: Option<&Arc<UdpSocket>>,
    ) {
        if plain.is_empty() {
            return;
        }

        let mut decoded_event: Option<P2pIncomingMedia> = None;
        let mut direct_audio: Option<(String, u32, Vec<f32>)> = None;
        let mut direct_screen_audio: Option<(String, Vec<u8>)> = None;
        let mut direct_screen_frames: Vec<(String, Vec<u8>)> = Vec::new();
        let mut send_pli_to: Option<String> = None;
        let mut send_nack: Option<(String, u32, Vec<u16>)> = None;
        let mut incoming_nack: Option<(String, u32, Vec<u16>)> = None;
        let mut trigger_local_pli_immediate = false;
        let mut trigger_local_pli_throttled = false;
        let mut rx_screen_bytes_delta = 0_u64;
        let mut rx_chunks_ok_delta = 0_u64;
        let mut rx_chunks_lost_delta = 0_u64;
        let mut rx_pli_received_delta = 0_u64;

        match plain[0] {
            PKT_AUDIO_PCM if plain.len() > 2 => {
                let pcm_bytes = &plain[1..];
                let mut samples = Vec::with_capacity(pcm_bytes.len() / 2);
                for chunk in pcm_bytes.chunks_exact(2) {
                    let val = i16::from_le_bytes([chunk[0], chunk[1]]);
                    samples.push(f32::from(val) / 32_767.0);
                }
                if !samples.is_empty() {
                    direct_audio = Some((uid.clone(), 16_000, samples));
                }
            }
            PKT_AUDIO_HIFI if plain.len() > 6 => {
                if let Some((sr, samples)) = decode_hifi_audio_packet(&plain[1..]) {
                    direct_audio = Some((uid.clone(), sr, samples));
                }
            }
            PKT_AUDIO_ADPCM => {
                if let Some((sr, samples)) = decode_adpcm_voice_packet(&plain[1..]) {
                    direct_audio = Some((uid.clone(), sr, samples));
                }
            }
            PKT_SCREEN_AUDIO if plain.len() > 8 => {
                direct_screen_audio = Some((uid.clone(), plain[1..].to_vec()));
            }
            PKT_SCREEN_WATCH if plain.len() >= 2 => {
                let watching = plain[1] != 0;
                let caps = if plain.len() >= 3 {
                    plain[2] | 0x01
                } else {
                    0x01
                };
                let changed = if let Ok(mut w) = self.screen_watchers.lock() {
                    if watching {
                        let prev = w.insert(uid.clone(), caps);
                        prev.is_none() || prev != Some(caps)
                    } else {
                        w.remove(&uid).is_some()
                    }
                } else {
                    false
                };
                if changed {
                    info!(
                        peer = %uid,
                        watching,
                        via_relay = from_udp_addr.is_none(),
                        decoder_caps = format!("0x{caps:02x}"),
                        "Remote peer screen-share watch & decoder caps updated"
                    );
                    if watching {
                        trigger_local_pli_immediate = true;
                    }
                    decoded_event = Some(P2pIncomingMedia::ScreenWatchChanged {
                        user_id: uid.clone(),
                        watching,
                    });
                }
            }
            PKT_SCREEN_PLI => {
                rx_pli_received_delta = 1;
                let failed_codec = if plain.len() >= 2 { plain[1] } else { 0 };
                if failed_codec == 3 {
                    if let Ok(mut w) = self.screen_watchers.lock() {
                        if let Some(mask) = w.get_mut(&uid) {
                            *mask = (*mask & !0x04) | 0x01;
                        }
                    }
                } else if failed_codec == 2 {
                    if let Ok(mut w) = self.screen_watchers.lock() {
                        if let Some(mask) = w.get_mut(&uid) {
                            *mask = 0x01;
                        }
                    }
                }
                trigger_local_pli_throttled = true;
            }
            PKT_SCREEN_NACK if plain.len() >= 8 => {
                let frame_id = u32::from_le_bytes([plain[1], plain[2], plain[3], plain[4]]);
                let count = usize::from(plain[5]).min(MAX_NACK_CHUNKS_PER_REQ);
                let mut indices = Vec::with_capacity(count);
                for i in 0..count {
                    let off = 6 + i * 2;
                    if off + 2 <= plain.len() {
                        indices.push(u16::from_le_bytes([plain[off], plain[off + 1]]));
                    }
                }
                if !indices.is_empty() {
                    incoming_nack = Some((uid.clone(), frame_id, indices));
                }
            }
            PKT_WEBCAM_CHUNK | PKT_SCREEN_CHUNK | PKT_SCREEN_PREVIEW if plain.len() > 9 => {
                let frame_id = u32::from_le_bytes([plain[1], plain[2], plain[3], plain[4]]);
                let chunk_idx = u16::from_le_bytes([plain[5], plain[6]]);
                let total = u16::from_le_bytes([plain[7], plain[8]]);
                let chunk_data = &plain[9..];
                let pkt_kind = plain[0];
                if pkt_kind == PKT_SCREEN_CHUNK {
                    rx_screen_bytes_delta = wire_len as u64;
                    rx_chunks_ok_delta = 1;
                }
                if let Ok(mut peers) = self.peers_rx.lock() {
                    if let Some(peer) = peers.get_mut(&uid) {
                        if let Some(src_addr) = from_udp_addr {
                            if peer.verified_addr != Some(src_addr) {
                                peer.verified_addr = Some(src_addr);
                            }
                        }
                        let reassembler = match pkt_kind {
                            PKT_SCREEN_CHUNK => &mut peer.screen_reassembly,
                            PKT_SCREEN_PREVIEW => &mut peer.preview_reassembly,
                            _ => &mut peer.webcam_reassembly,
                        };
                        let step = reassembler.push_chunk(frame_id, chunk_idx, total, chunk_data);
                        if pkt_kind == PKT_SCREEN_CHUNK {
                            rx_chunks_lost_delta = step.lost_chunks_delta;
                            if let Some((nfid, missing)) = step.nack_request {
                                send_nack = Some((uid.clone(), nfid, missing));
                            }
                            if step.needs_pli {
                                let can_send = peer
                                    .last_pli_sent
                                    .map_or(true, |t| t.elapsed() >= PLI_COOLDOWN);
                                if can_send {
                                    peer.last_pli_sent = Some(Instant::now());
                                    send_pli_to = Some(uid.clone());
                                }
                            }
                        }
                        if let Some(frame_bytes) = step.complete_frame {
                            match pkt_kind {
                                PKT_SCREEN_CHUNK => {
                                    direct_screen_frames.push((uid.clone(), frame_bytes));
                                    for extra in step.extra_complete_frames {
                                        direct_screen_frames.push((uid.clone(), extra));
                                    }
                                }
                                PKT_SCREEN_PREVIEW => {
                                    decoded_event = Some(P2pIncomingMedia::ScreenPreview {
                                        user_id: uid.clone(),
                                        jpeg_bytes: frame_bytes,
                                    });
                                }
                                _ => {
                                    decoded_event = Some(P2pIncomingMedia::WebcamFrame {
                                        user_id: uid.clone(),
                                        jpeg_bytes: frame_bytes,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            PKT_KEEPALIVE => {
                if let Some(src_addr) = from_udp_addr {
                    debug!(peer = %uid, from = %src_addr, "P2P NAT pinhole verified");
                }
            }
            _ => {}
        }

        if rx_screen_bytes_delta > 0
            || rx_chunks_ok_delta > 0
            || rx_chunks_lost_delta > 0
            || rx_pli_received_delta > 0
        {
            if let Ok(mut t) = self.telemetry.lock() {
                t.rx_bytes_window = t.rx_bytes_window.saturating_add(rx_screen_bytes_delta);
                t.rx_chunks_ok_window = t.rx_chunks_ok_window.saturating_add(rx_chunks_ok_delta);
                t.rx_chunks_lost_window =
                    t.rx_chunks_lost_window.saturating_add(rx_chunks_lost_delta);
                t.tx_plis_window = t.tx_plis_window.saturating_add(rx_pli_received_delta);
                t.snapshot.tx_plis_received =
                    t.snapshot.tx_plis_received.saturating_add(rx_pli_received_delta);
                t.maybe_roll_window(Some(&self.congestion_scale_permille));
            }
        }

        if let Some(src_addr) = from_udp_addr {
            self.record_peer_udp_rx(&uid, src_addr, from_override_socket);
        }
        if let Some((u, sr, samples)) = direct_audio {
            self.dispatch_incoming_audio(&u, sr, samples);
        }
        if let Some((u, packet)) = direct_screen_audio {
            let is_still_watching = self
                .watching_broadcasters
                .lock()
                .is_ok_and(|wb| wb.contains(&u));
            if is_still_watching {
                let handled_directly = self.screen_audio_rx_sink.read().ok().is_some_and(|g| {
                    if let Some(ref sink) = *g {
                        sink(&u, &packet);
                        true
                    } else {
                        false
                    }
                });
                if !handled_directly {
                    decoded_event = Some(P2pIncomingMedia::ScreenAudio {
                        user_id: u,
                        packet,
                    });
                }
            }
        }
        if let Some((req_uid, nfid, indices)) = incoming_nack {
            // Offload NACK retransmissions to `echo-p2p-vtx` so they obey Token-Bucket pacing
            // and NEVER stall `echo-p2p-rx` voice packet reception!
            let sender_opt = self.video_tx_queue.lock().ok().and_then(|g| g.clone());
            if let Some(tx) = sender_opt {
                let _ = tx.try_send(VideoTxJob::NackResend {
                    requester_uid: req_uid,
                    frame_id: nfid,
                    chunk_indices: indices,
                });
            }
        }
        if let Some((broadcaster_id, nfid, missing)) = send_nack {
            self.send_screen_nack(&broadcaster_id, nfid, &missing);
        }
        if let Some(broadcaster_id) = send_pli_to {
            self.send_screen_pli(&broadcaster_id, 0);
        }
        if trigger_local_pli_immediate {
            let _ = self.trigger_broadcaster_pli(true);
        } else if trigger_local_pli_throttled {
            let (fired, handled_by_sink) = self.trigger_broadcaster_pli(false);
            if fired && !handled_by_sink && decoded_event.is_none() {
                decoded_event = Some(P2pIncomingMedia::ScreenPliRequested {
                    user_id: uid.clone(),
                });
            }
        }
        for (u, frame_bytes) in direct_screen_frames {
            let is_still_watching = self
                .watching_broadcasters
                .lock()
                .is_ok_and(|wb| wb.contains(&u));
            if is_still_watching {
                let handled_directly = self.screen_rx_sink.read().ok().is_some_and(|g| {
                    if let Some(ref sink) = *g {
                        sink(u.clone(), frame_bytes.clone());
                        true
                    } else {
                        false
                    }
                });
                if !handled_directly {
                    if let Ok(mut q) = self.incoming.lock() {
                        if q.len() < 480 {
                            q.push(P2pIncomingMedia::ScreenFrame {
                                user_id: u,
                                jpeg_bytes: frame_bytes,
                            });
                        }
                    }
                }
            }
        }
        if let Some(ev) = decoded_event {
            if let Ok(mut q) = self.incoming.lock() {
                if q.len() < 480 {
                    q.push(ev);
                }
            }
        }
    }

    fn dispatch_incoming_audio(&self, user_id: &str, sample_rate_hz: u32, samples: Vec<f32>) {
        if samples.is_empty() {
            return;
        }
        let handled = self.audio_rx_sink.read().ok().is_some_and(|g| {
            if let Some(ref sink) = *g {
                sink(user_id, sample_rate_hz, &samples);
                true
            } else {
                false
            }
        });
        if !handled {
            if let Ok(mut q) = self.incoming.lock() {
                if q.len() < 480 {
                    q.push(P2pIncomingMedia::AudioPcm {
                        user_id: user_id.to_owned(),
                        sample_rate_hz,
                        samples,
                    });
                }
            }
        }
    }

    /// Removes a peer who hung up from the P2P mesh.
    pub fn remove_peer(&self, user_id: &str) {
        if let Ok(mut guard) = self.peers_tx.write() {
            guard.remove(user_id);
        }
        if let Ok(mut guard) = self.peers_rx.lock() {
            guard.remove(user_id);
        }
        if let Ok(mut w) = self.screen_watchers.lock() {
            w.remove(user_id);
        }
        if let Ok(mut wb) = self.watching_broadcasters.lock() {
            wb.remove(user_id);
        }
    }

    /// Returns `true` if at least one remote peer is actively watching our local screen share.
    #[must_use]
    pub fn has_screen_watchers(&self) -> bool {
        self.screen_watchers.lock().is_ok_and(|g| !g.is_empty())
    }

    /// Returns the intersection (bitwise AND) of hardware decoder capability flags across ALL
    /// remote peers currently watching our screen share (`0xFF` when nobody is watching yet).
    #[must_use]
    pub fn common_watcher_codec_caps(&self) -> u8 {
        let Ok(guard) = self.screen_watchers.lock() else {
            return 0xFF;
        };
        if guard.is_empty() {
            return 0xFF;
        }
        let mut common = 0xFF_u8;
        for &caps in guard.values() {
            common &= caps | 0x01;
        }
        common | 0x01
    }

    /// Clears all local screen-share watchers and cached TX frames when stopping local screen sharing.
    pub fn clear_screen_watchers(&self) {
        if let Ok(mut w) = self.screen_watchers.lock() {
            w.clear();
        }
        self.clear_tx_screen_cache();
    }

    /// Clears only the 36-frame TX NACK retransmission cache (e.g. after live encoder reconfiguration)
    /// so stale chunks from a previous encoder instance are never retransmitted into the new stream.
    pub fn clear_tx_screen_cache(&self) {
        self.vtx_drop_needs_idr.store(false, Ordering::Release);
        if let Ok(mut c) = self.tx_screen_cache.lock() {
            c.clear();
        }
    }

    /// Tells `broadcaster_id` whether we want to receive their live screen-share video & audio,
    /// advertising our local hardware decoder capabilities so AV1-incompatible GPUs receive HEVC/H.264.
    pub fn set_watching_remote_screen(&self, broadcaster_id: &str, watching: bool) {
        let newly_watching = self.watching_broadcasters.lock().is_ok_and(|mut wb| {
            if watching {
                wb.insert(broadcaster_id.to_owned())
            } else {
                wb.remove(broadcaster_id);
                false
            }
        });
        if newly_watching {
            self.reset_screen_telemetry_peaks();
        }
        if watching {
            if let Ok(mut rx) = self.peers_rx.lock() {
                if let Some(peer) = rx.get_mut(broadcaster_id) {
                    peer.screen_reassembly.reset_wait_for_keyframe();
                }
            }
        }
        let caps = self.local_decoder_caps.load(Ordering::Relaxed);
        let payload = [u8::from(watching), caps];
        self.send_encrypted_to_one(broadcaster_id, PKT_SCREEN_WATCH, &payload);
        self.send_encrypted_to_one(broadcaster_id, PKT_SCREEN_WATCH, &payload);
    }

    /// Sends an immediate Picture Loss Indication (`PKT_SCREEN_PLI`) to `broadcaster_id`.
    ///
    /// When `failed_codec_wire_id` identifies an unsupported/failing codec (`3 = AV1`, `2 = HEVC`),
    /// also clears that capability bit from `self.local_decoder_caps` and immediately broadcasts
    /// the updated `PKT_SCREEN_WATCH` mask so the 2 s keepalive NEVER reverts the broadcaster back
    /// to the failing codec (eliminating AV1/HEVC ping-pong loops!).
    pub fn send_screen_pli(&self, broadcaster_id: &str, failed_codec_wire_id: u8) {
        if let Ok(mut t) = self.telemetry.lock() {
            t.snapshot.rx_plis_sent = t.snapshot.rx_plis_sent.saturating_add(1);
        }
        let downgraded_mask = match failed_codec_wire_id {
            3 => {
                // Permanently clear CODEC_CAP_AV1 (0x04), always retaining H.264 (0x01)
                let prev = self.local_decoder_caps.fetch_and(!0x04, Ordering::Relaxed);
                let next = (prev & !0x04) | 0x01;
                self.local_decoder_caps.store(next, Ordering::Relaxed);
                Some(next)
            }
            2 => {
                // Permanently clear CODEC_CAP_HEVC (0x02) & AV1 (0x04), falling back to universal H.264 (0x01)
                self.local_decoder_caps.store(0x01, Ordering::Relaxed);
                Some(0x01)
            }
            _ => None,
        };
        let body = [failed_codec_wire_id];
        self.send_encrypted_to_one(broadcaster_id, PKT_SCREEN_PLI, &body);
        if let Some(new_caps) = downgraded_mask {
            let still_watching = self
                .watching_broadcasters
                .lock()
                .is_ok_and(|wb| wb.contains(broadcaster_id));
            if still_watching {
                let watch_payload = [1_u8, new_caps];
                self.send_encrypted_to_one(broadcaster_id, PKT_SCREEN_WATCH, &watch_payload);
            }
        }
    }

    /// Sends a fast NACK (`PKT_SCREEN_NACK`) requesting retransmission of ONLY specific missing chunks.
    fn send_screen_nack(&self, broadcaster_id: &str, frame_id: u32, missing_chunks: &[u16]) {
        let count = missing_chunks.len().min(MAX_NACK_CHUNKS_PER_REQ);
        if count == 0 {
            return;
        }
        if let Ok(mut t) = self.telemetry.lock() {
            t.snapshot.rx_nacks_sent = t.snapshot.rx_nacks_sent.saturating_add(1);
        }
        let mut body = Vec::with_capacity(5 + count * 2);
        body.extend_from_slice(&frame_id.to_le_bytes());
        body.push(u8::try_from(count).unwrap_or(1));
        for &ci in &missing_chunks[..count] {
            body.extend_from_slice(&ci.to_le_bytes());
        }
        self.send_encrypted_to_one(broadcaster_id, PKT_SCREEN_NACK, &body);
    }

    /// Handles an incoming `PKT_SCREEN_NACK` on `echo-p2p-vtx` by retransmitting ONLY the requested
    /// chunks from the 36-frame TX cache under Token-Bucket pacing + per-chunk 40 ms cooldown;
    /// returns `true` if the frame already aged out so caller can trigger a cooldown-guarded IDR.
    fn handle_incoming_nack_paced(
        &self,
        requester_uid: &str,
        frame_id: u32,
        chunk_indices: &[u16],
        pacer: &mut TokenBucketPacer,
    ) -> bool {
        let now_ms = self.now_ms();
        let chunks_to_resend: Option<(u16, Vec<(u16, Vec<u8>)>)> = {
            let Ok(mut cache) = self.tx_screen_cache.lock() else {
                return true;
            };
            cache.get_mut(&frame_id).map(|entry| {
                let mut parts = Vec::with_capacity(chunk_indices.len());
                for &ci in chunk_indices {
                    let idx = usize::from(ci);
                    let cooled_down = entry
                        .last_resent_ms
                        .get(idx)
                        .is_some_and(|&prev| prev == 0 || now_ms.saturating_sub(prev) >= NACK_CHUNK_RESEND_COOLDOWN_MS);
                    if !cooled_down {
                        continue;
                    }
                    if let Some(bytes) = entry.chunks.get(idx) {
                        if let Some(slot) = entry.last_resent_ms.get_mut(idx) {
                            *slot = now_ms;
                        }
                        parts.push((ci, bytes.clone()));
                    }
                }
                (entry.total_chunks, parts)
            })
        };

        let Some((total_u16, parts)) = chunks_to_resend else {
            // Frame aged out of 36-frame ring -> ask caller for a cooldown-guarded IDR keyframe
            return true;
        };
        if parts.is_empty() {
            return false;
        }

        let peer_opt = self
            .peers_tx
            .read()
            .ok()
            .and_then(|g| g.get(requester_uid).cloned());
        let Some(peer) = peer_opt else {
            return false;
        };
        let Some(target_addr) = peer
            .verified_addr
            .or_else(|| peer.candidate_addrs.first().copied())
        else {
            return false;
        };

        let target_mbps = self.target_screen_bitrate_mbps.load(Ordering::Relaxed);
        let scale_permille = self.congestion_scale_permille.load(Ordering::Relaxed);
        let watcher_count = self
            .screen_watchers
            .lock()
            .map_or(1, |g| g.len().max(1));

        let mut plaintext = Vec::with_capacity(9 + MAX_VIDEO_CHUNK_BYTES);
        let mut datagram = Vec::with_capacity(12 + 9 + MAX_VIDEO_CHUNK_BYTES + 16);
        let mut resent_count = 0_u64;
        let mut resent_bytes = 0_u64;

        for (ci, chunk_bytes) in parts {
            plaintext.clear();
            plaintext.push(PKT_SCREEN_CHUNK);
            plaintext.extend_from_slice(&frame_id.to_le_bytes());
            plaintext.extend_from_slice(&ci.to_le_bytes());
            plaintext.extend_from_slice(&total_u16.to_le_bytes());
            plaintext.extend_from_slice(&chunk_bytes);

            let seq = self.nonce_counter.fetch_add(1, Ordering::Relaxed);
            let mut nonce_bytes = [0_u8; 12];
            nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
            let nonce = Nonce::from_slice(&nonce_bytes);

            if let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) {
                datagram.clear();
                datagram.extend_from_slice(&nonce_bytes);
                datagram.extend_from_slice(&ciphertext);
                pacer.pace_datagram(datagram.len(), target_mbps, scale_permille, watcher_count);
                self.send_udp_datagram(&peer, &datagram, target_addr);
                resent_count += 1;
                resent_bytes += datagram.len() as u64;
            }
        }

        if resent_count > 0 {
            if let Ok(mut t) = self.telemetry.lock() {
                t.snapshot.tx_nack_retransmits =
                    t.snapshot.tx_nack_retransmits.saturating_add(resent_count);
                t.tx_nack_chunks_window = t.tx_nack_chunks_window.saturating_add(resent_count);
                t.tx_bytes_window = t.tx_bytes_window.saturating_add(resent_bytes);
                t.maybe_roll_window(Some(&self.congestion_scale_permille));
            }
        }
        false
    }

    /// Encrypts and sends a universal ~640 kbps spatial screen-share audio packet ONLY to peers
    /// who are actively watching our screen share.
    pub fn send_screen_audio(&self, packet: &[u8]) {
        if packet.is_empty() || packet.len() > MAX_VIDEO_CHUNK_BYTES {
            return;
        }
        let watchers: HashSet<String> = match self.screen_watchers.lock() {
            Ok(g) if !g.is_empty() => g.keys().cloned().collect(),
            _ => return,
        };
        self.send_encrypted_filtered(PKT_SCREEN_AUDIO, packet, Some(&watchers));
    }

    /// Broadcasts a lightweight screen-share preview JPEG thumbnail to ALL connected peers over direct UDP.
    pub fn send_screen_preview(&self, jpeg_bytes: &[u8]) {
        if jpeg_bytes.is_empty() || jpeg_bytes.len() > 600_000 || !self.has_peers() {
            return;
        }
        let targets: Vec<PeerTxState> = self
            .peers_tx
            .read()
            .ok()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        if targets.is_empty() {
            return;
        }

        #[allow(clippy::cast_possible_truncation)]
        let frame_id = self.frame_counter.fetch_add(1, Ordering::Relaxed) as u32;
        let chunks: Vec<&[u8]> = jpeg_bytes.chunks(MAX_VIDEO_CHUNK_BYTES).collect();
        let Ok(total_u16) = u16::try_from(chunks.len()) else {
            return;
        };

        let mut plaintext = Vec::with_capacity(9 + MAX_VIDEO_CHUNK_BYTES);
        let mut datagram = Vec::with_capacity(12 + 9 + MAX_VIDEO_CHUNK_BYTES + 16);
        for (idx, chunk) in chunks.into_iter().enumerate() {
            let Ok(idx_u16) = u16::try_from(idx) else {
                break;
            };
            plaintext.clear();
            plaintext.push(PKT_SCREEN_PREVIEW);
            plaintext.extend_from_slice(&frame_id.to_le_bytes());
            plaintext.extend_from_slice(&idx_u16.to_le_bytes());
            plaintext.extend_from_slice(&total_u16.to_le_bytes());
            plaintext.extend_from_slice(chunk);

            let seq = self.nonce_counter.fetch_add(1, Ordering::Relaxed);
            let mut nonce_bytes = [0_u8; 12];
            nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
            let nonce = Nonce::from_slice(&nonce_bytes);
            for peer in &targets {
                if let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) {
                    datagram.clear();
                    datagram.extend_from_slice(&nonce_bytes);
                    datagram.extend_from_slice(&ciphertext);
                    if let Some(verified) = peer.verified_addr {
                        self.send_udp_datagram(peer, &datagram, verified);
                    } else {
                        for &addr in &peer.candidate_addrs {
                            self.send_udp_datagram(peer, &datagram, addr);
                        }
                    }
                }
            }
            if idx % 12 == 11 {
                std::thread::yield_now();
            }
        }
    }

    /// Encrypts and sends mono studio Hi-Fi PCM audio at the exact chosen `sample_rate_hz`
    /// and `bit_depth` **100% Direct Peer-to-Peer** (0 bytes on server, 0 peer relaying).
    pub fn send_audio_hifi(&self, sample_rate_hz: u32, bit_depth: u32, samples: &[f32]) {
        if samples.is_empty() || !self.has_peers() {
            return;
        }
        let bits: u8 = match bit_depth {
            8 => 8,
            16 => 16,
            24 => 24,
            32 => 32,
            _ => 24,
        };
        let bytes_per_sample = usize::from(bits / 8).max(1);
        let max_samples_per_pkt = (MAX_AUDIO_DATAGRAM_BYTES / bytes_per_sample).max(64);

        let targets: Vec<PeerTxState> = self
            .peers_tx
            .read()
            .ok()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        if targets.is_empty() {
            return;
        }

        for chunk in samples.chunks(max_samples_per_pkt) {
            let mut plaintext = Vec::with_capacity(6 + chunk.len() * bytes_per_sample);
            plaintext.push(PKT_AUDIO_HIFI);
            plaintext.extend_from_slice(&sample_rate_hz.to_le_bytes());
            plaintext.push(bits);

            match bits {
                8 => {
                    for &s in chunk {
                        #[allow(clippy::cast_possible_truncation)]
                        let q = (s.clamp(-1.0, 1.0) * 127.0).round() as i8;
                        plaintext.push(q.to_le_bytes()[0]);
                    }
                }
                16 => {
                    for &s in chunk {
                        #[allow(clippy::cast_possible_truncation)]
                        let q = (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                        plaintext.extend_from_slice(&q.to_le_bytes());
                    }
                }
                24 => {
                    for &s in chunk {
                        #[allow(clippy::cast_possible_truncation)]
                        let q = (f64::from(s.clamp(-1.0, 1.0)) * 8_388_607.0).round() as i32;
                        let b = q.to_le_bytes();
                        plaintext.push(b[0]);
                        plaintext.push(b[1]);
                        plaintext.push(b[2]);
                    }
                }
                _ => {
                    for &s in chunk {
                        plaintext.extend_from_slice(&s.clamp(-1.0, 1.0).to_le_bytes());
                    }
                }
            }

            let seq = self.nonce_counter.fetch_add(1, Ordering::Relaxed);
            let mut nonce_bytes = [0_u8; 12];
            nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
            let nonce = Nonce::from_slice(&nonce_bytes);
            let now_ms = self.now_ms();

            for peer in &targets {
                if peer.is_udp_healthy(now_ms) {
                    if let Some(verified) = peer.verified_addr {
                        if let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) {
                            let mut datagram = Vec::with_capacity(12 + ciphertext.len());
                            datagram.extend_from_slice(&nonce_bytes);
                            datagram.extend_from_slice(&ciphertext);
                            self.send_udp_datagram(peer, &datagram, verified);
                        }
                        continue;
                    }
                }
                if peer.last_reoffer_at.elapsed() < Duration::from_secs(6) {
                    if let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) {
                        let mut datagram = Vec::with_capacity(12 + ciphertext.len());
                        datagram.extend_from_slice(&nonce_bytes);
                        datagram.extend_from_slice(&ciphertext);
                        for &addr in &peer.candidate_addrs {
                            self.send_udp_datagram(peer, &datagram, addr);
                        }
                    }
                }
            }
        }
    }

    /// Backwards-compatible wrapper sending 48 kHz / 16-bit PCM audio.
    pub fn send_audio_pcm(&self, samples: &[f32]) {
        self.send_audio_hifi(48_000, 16, samples);
    }

    /// Returns `true` if at least one remote peer is currently registered in this P2P call.
    #[must_use]
    pub fn has_peers(&self) -> bool {
        self.peers_tx.read().is_ok_and(|g| !g.is_empty())
    }

    /// Enqueues a hardware-coded (AV1/HEVC/H.264) or webcam JPEG video frame onto the dedicated
    /// `echo-p2p-vtx` Token-Bucket transmission thread in `< 0.02 ms` so UDP packet pacing NEVER
    /// stalls the 120 FPS hardware capture/encode thread.
    pub fn send_video_jpeg(&self, is_screen: bool, frame_bytes: &[u8]) {
        if frame_bytes.is_empty() || frame_bytes.len() > 4_500_000 || !self.has_peers() {
            return;
        }
        if is_screen && !self.has_screen_watchers() {
            return;
        }
        if is_screen {
            if is_wire_video_keyframe(frame_bytes) {
                self.vtx_drop_needs_idr.store(false, Ordering::Release);
            } else if self.vtx_drop_needs_idr.load(Ordering::Acquire) {
                // Skip un-decodable dependent P-frames after a congestion drop until the next IDR!
                return;
            }
        }
        let sender_opt = self.video_tx_queue.lock().ok().and_then(|g| g.clone());
        if let Some(tx) = sender_opt {
            let job = VideoTxJob::Frame {
                is_screen,
                frame_bytes: frame_bytes.to_vec(),
            };
            if tx.try_send(job).is_err() && is_screen {
                self.vtx_drop_needs_idr.store(true, Ordering::Release);
                let _ = self.trigger_broadcaster_pli(false);
            }
        }
    }

    /// Splits a video frame into encrypted MTU-safe UDP chunks under cross-frame **Token-Bucket
    /// pacing** on `echo-p2p-vtx`, transmitting strictly to ONE route per peer (never duplicating
    /// video across multiple candidate endpoints!) and caching 36 screen frames for NACK recovery.
    fn send_video_frame_paced(
        &self,
        is_screen: bool,
        frame_bytes: &[u8],
        pacer: &mut TokenBucketPacer,
    ) {
        if frame_bytes.is_empty() || frame_bytes.len() > 4_500_000 || !self.has_peers() {
            return;
        }
        let target_filter: Option<HashSet<String>> = if is_screen {
            let watchers: HashSet<String> = match self.screen_watchers.lock() {
                Ok(g) if !g.is_empty() => g.keys().cloned().collect(),
                _ => return,
            };
            Some(watchers)
        } else {
            None
        };
        let kind = if is_screen {
            PKT_SCREEN_CHUNK
        } else {
            PKT_WEBCAM_CHUNK
        };
        #[allow(clippy::cast_possible_truncation)]
        let frame_id = self.frame_counter.fetch_add(1, Ordering::Relaxed) as u32;
        let chunks: Vec<&[u8]> = frame_bytes.chunks(MAX_VIDEO_CHUNK_BYTES).collect();
        let total_chunks = chunks.len();
        let Ok(total_u16) = u16::try_from(total_chunks) else {
            return;
        };

        if is_screen {
            // Store chunks in the 36-frame TX cache (~300 ms @ 120 FPS) for fast NACK recovery!
            if let Ok(mut cache) = self.tx_screen_cache.lock() {
                cache.insert(
                    frame_id,
                    CachedTxFrame {
                        total_chunks: total_u16,
                        chunks: chunks.iter().map(|c| (*c).to_vec()).collect(),
                        last_resent_ms: vec![0_u64; total_chunks],
                    },
                );
                while cache.len() > TX_SCREEN_CACHE_FRAMES {
                    if let Some(oldest) = cache.keys().next().copied() {
                        cache.remove(&oldest);
                    } else {
                        break;
                    }
                }
            }
        }

        let targets: Vec<PeerTxState> = {
            let Ok(guard) = self.peers_tx.read() else {
                return;
            };
            guard
                .values()
                .filter(|p| {
                    target_filter
                        .as_ref()
                        .map_or(true, |f| f.contains(&p.user_id))
                })
                .cloned()
                .collect()
        };
        if targets.is_empty() {
            return;
        }

        let target_mbps = self.target_screen_bitrate_mbps.load(Ordering::Relaxed);
        let scale_permille = self.congestion_scale_permille.load(Ordering::Relaxed);

        let mut plaintext = Vec::with_capacity(9 + MAX_VIDEO_CHUNK_BYTES);
        let mut datagram = Vec::with_capacity(12 + 9 + MAX_VIDEO_CHUNK_BYTES + 16);
        let mut total_wire_bytes = 0_u64;

        for (idx, chunk) in chunks.into_iter().enumerate() {
            let Ok(idx_u16) = u16::try_from(idx) else {
                break;
            };

            plaintext.clear();
            plaintext.push(kind);
            plaintext.extend_from_slice(&frame_id.to_le_bytes());
            plaintext.extend_from_slice(&idx_u16.to_le_bytes());
            plaintext.extend_from_slice(&total_u16.to_le_bytes());
            plaintext.extend_from_slice(chunk);

            let seq = self.nonce_counter.fetch_add(1, Ordering::Relaxed);
            let mut nonce_bytes = [0_u8; 12];
            nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
            let nonce = Nonce::from_slice(&nonce_bytes);

            for peer in &targets {
                // Send bulk video strictly to ONE route per peer (verified address if present,
                // else best single candidate) so candidate spraying NEVER multiplies stream Mbps!
                let Some(target_addr) = peer
                    .verified_addr
                    .or_else(|| peer.candidate_addrs.first().copied())
                else {
                    continue;
                };
                let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) else {
                    continue;
                };
                datagram.clear();
                datagram.extend_from_slice(&nonce_bytes);
                datagram.extend_from_slice(&ciphertext);

                if is_screen {
                    pacer.pace_datagram(
                        datagram.len(),
                        target_mbps,
                        scale_permille,
                        targets.len(),
                    );
                }
                self.send_udp_datagram(peer, &datagram, target_addr);
                total_wire_bytes += datagram.len() as u64;
            }
        }

        if is_screen && total_wire_bytes > 0 {
            if let Ok(mut t) = self.telemetry.lock() {
                t.tx_bytes_window = t.tx_bytes_window.saturating_add(total_wire_bytes);
                t.maybe_roll_window(Some(&self.congestion_scale_permille));
            }
        }
    }

    /// Drains all received and decrypted P2P media packets since the last call.
    #[must_use]
    pub fn drain_incoming(&self) -> Vec<P2pIncomingMedia> {
        let Ok(mut guard) = self.incoming.lock() else {
            return Vec::new();
        };
        std::mem::take(&mut *guard)
    }

    /// Stops the background receiver and video transmitter threads and closes P2P media transport.
    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
        if let Ok(mut q) = self.video_tx_queue.lock() {
            *q = None;
        }
    }

    fn send_encrypted_to_one(&self, target_user_id: &str, kind: u8, body: &[u8]) {
        let mut set = HashSet::with_capacity(1);
        set.insert(target_user_id.to_owned());
        self.send_encrypted_filtered(kind, body, Some(&set));
    }

    fn send_encrypted_filtered(
        &self,
        kind: u8,
        body: &[u8],
        only_peers: Option<&HashSet<String>>,
    ) {
        let mut plaintext = Vec::with_capacity(1 + body.len());
        plaintext.push(kind);
        plaintext.extend_from_slice(body);

        let seq = self.nonce_counter.fetch_add(1, Ordering::Relaxed);
        let mut nonce_bytes = [0_u8; 12];
        nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
        let nonce = Nonce::from_slice(&nonce_bytes);

        let peers_snapshot: Vec<PeerTxState> = {
            let Ok(guard) = self.peers_tx.read() else {
                return;
            };
            guard
                .values()
                .filter(|p| {
                    only_peers
                        .as_ref()
                        .map_or(true, |f| f.contains(&p.user_id))
                })
                .cloned()
                .collect()
        };

        let now_ms = self.now_ms();
        for peer in &peers_snapshot {
            if let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) {
                let mut datagram = Vec::with_capacity(12 + ciphertext.len());
                datagram.extend_from_slice(&nonce_bytes);
                datagram.extend_from_slice(&ciphertext);
                if peer.is_udp_healthy(now_ms) {
                    if let Some(verified) = peer.verified_addr {
                        self.send_udp_datagram(peer, &datagram, verified);
                    }
                } else {
                    if let Some(verified) = peer.verified_addr {
                        self.send_udp_datagram(peer, &datagram, verified);
                    }
                    for &addr in &peer.candidate_addrs {
                        if peer.verified_addr != Some(addr) {
                            self.send_udp_datagram(peer, &datagram, addr);
                        }
                    }
                }
            }
        }
    }

    fn record_peer_udp_rx(
        &self,
        user_id: &str,
        src_addr: SocketAddr,
        from_override_socket: Option<&Arc<UdpSocket>>,
    ) {
        let now_ms = self.now_ms();
        let needs_tx_update = self.peers_tx.read().is_ok_and(|g| {
            g.get(user_id).is_some_and(|p| {
                let socket_mismatch = match (from_override_socket, p.override_socket.as_ref()) {
                    (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
                    (Some(_), None) => true,
                    (None, Some(_)) => src_addr.is_ipv4(),
                    (None, None) => false,
                };
                let need_write =
                    socket_mismatch || p.verified_addr != Some(src_addr) || !p.is_udp_healthy(now_ms);
                if !need_write {
                    // Steady-state fast path: lock-free atomic heartbeat update -> ZERO `peers_tx.write()`!
                    p.last_udp_rx_ms.store(now_ms, Ordering::Relaxed);
                }
                need_write
            })
        });
        if needs_tx_update {
            let mut ack_peer: Option<PeerTxState> = None;
            if let Ok(mut g) = self.peers_tx.write() {
                if let Some(p) = g.get_mut(user_id) {
                    let upgraded = !p.is_udp_healthy(now_ms);
                    let route_changed = p.verified_addr != Some(src_addr);
                    if let Some(ov) = from_override_socket {
                        p.override_socket = Some(Arc::clone(ov));
                    } else if src_addr.is_ipv4() {
                        // Packet arrived on the primary IPv4 socket -> reply on the SAME primary
                        // socket so TX and RX stay 100% symmetric through the remote NAT!
                        p.override_socket = None;
                    }
                    p.verified_addr = Some(src_addr);
                    p.last_udp_rx_ms.store(now_ms, Ordering::Relaxed);
                    if upgraded || route_changed {
                        ack_peer = Some(p.clone());
                        info!(
                            peer = %user_id,
                            addr = %src_addr,
                            via_override = from_override_socket.is_some(),
                            "Direct P2P UDP route verified (0 bytes on server)"
                        );
                    }
                }
            }
            if let Some(ref peer_snap) = ack_peer {
                // Immediately echo a keepalive back along the exact verified socket/endpoint so
                // the remote peer completes bidirectional verification in < 50 ms!
                self.punch_single_peer(peer_snap, false);
            }
        }
    }

    fn decrypt_and_dispatch_datagram(
        &self,
        buf: &[u8],
        src_addr: SocketAddr,
        from_override_socket: Option<&Arc<UdpSocket>>,
    ) {
        if buf.len() < 29 {
            return;
        }
        let nonce = Nonce::from_slice(&buf[0..12]);
        let ciphertext = &buf[12..];

        let decrypted: Option<(String, Vec<u8>)> = if let Ok(mut peers) = self.peers_rx.lock() {
            let matched_uid = peers
                .values()
                .find(|p| p.verified_addr == Some(src_addr))
                .map(|p| p.user_id.clone());

            let mut hit: Option<(String, Vec<u8>)> = matched_uid.as_ref().and_then(|uid| {
                peers.get(uid).and_then(|p| {
                    p.cipher
                        .decrypt(nonce, ciphertext)
                        .ok()
                        .map(|plain| (uid.clone(), plain))
                })
            });
            if hit.is_none() {
                for peer in peers.values() {
                    if matched_uid.as_deref() == Some(peer.user_id.as_str()) {
                        continue;
                    }
                    if let Ok(plain) = peer.cipher.decrypt(nonce, ciphertext) {
                        hit = Some((peer.user_id.clone(), plain));
                        break;
                    }
                }
            }
            if let Some((ref uid, _)) = hit {
                if let Some(peer) = peers.get_mut(uid) {
                    if peer.verified_addr != Some(src_addr) {
                        peer.verified_addr = Some(src_addr);
                    }
                }
            }
            hit
        } else {
            None
        };

        if let Some((uid, plain)) = decrypted {
            self.dispatch_decrypted_peer_packet(
                uid,
                &plain,
                buf.len(),
                Some(src_addr),
                from_override_socket,
            );
        }
    }

    fn receive_extra_socket_loop(
        self: Arc<Self>,
        sock: Arc<UdpSocket>,
        bound_peer_uid: Option<String>,
    ) {
        let mut buf = vec![0_u8; 2_048];
        let is_override_v4 = bound_peer_uid.is_some();
        while self.running.load(Ordering::Relaxed) {
            if let Some(ref uid) = bound_peer_uid {
                if !self.has_registered_peer(uid) {
                    break;
                }
            }
            let Ok((len, src_addr)) = sock.recv_from(&mut buf) else {
                continue;
            };
            let ov = if is_override_v4 { Some(&sock) } else { None };
            self.decrypt_and_dispatch_datagram(&buf[..len], src_addr, ov);
        }
    }

    fn receive_loop(self: Arc<Self>) {
        let mut buf = vec![0_u8; 2_048];
        let mut last_fast_punch = Instant::now();
        let mut last_bday_spray = Instant::now();
        let mut last_full_keepalive = Instant::now();
        let mut rx_since_timer_check: u32 = 64;

        while self.running.load(Ordering::Relaxed) {
            if rx_since_timer_check >= 64 {
                rx_since_timer_check = 0;
                let now_ms = self.now_ms();

                // 1. Rapid 200 ms hole-punching burst for freshly added or freshly re-offered unverified peers
                if last_fast_punch.elapsed() >= Duration::from_millis(200) {
                    let unverified_new: Vec<PeerTxState> = self
                        .peers_tx
                        .read()
                        .ok()
                        .map(|g| {
                            g.values()
                                .filter(|p| {
                                    !p.is_udp_healthy(now_ms)
                                        && p.last_reoffer_at.elapsed() < Duration::from_secs(5)
                                })
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default();
                    for peer in &unverified_new {
                        self.punch_single_peer(peer, true);
                    }
                    last_fast_punch = Instant::now();
                }

                // 2. Tailscale-style Birthday-Paradox multi-port spray (192 ports / 700 ms) +
                //    160-socket ephemeral burst for Symmetric / Port-Restricted NAT traversal.
                //    Checks under shared read lock FIRST so healthy calls NEVER acquire `peers_tx.write()`!
                if last_bday_spray.elapsed() >= Duration::from_millis(700) {
                    let has_unhealthy = self
                        .peers_tx
                        .read()
                        .is_ok_and(|g| g.values().any(|p| !p.is_udp_healthy(now_ms)));
                    if has_unhealthy {
                        let mut to_spray: Vec<(PeerTxState, u32)> = Vec::new();
                        let mut to_burst: Vec<String> = Vec::new();
                        if let Ok(mut g) = self.peers_tx.write() {
                            for peer in g.values_mut() {
                                if peer.is_udp_healthy(now_ms) {
                                    continue;
                                }
                                let age = peer.registered_at.elapsed();
                                let since_reoffer = peer.last_reoffer_at.elapsed();
                                let active_window = age >= BIRTHDAY_SPRAY_DELAY
                                    && (age <= Duration::from_secs(30)
                                        || since_reoffer <= Duration::from_secs(18));
                                let steady_probe =
                                    age > Duration::from_secs(30) && (peer.spray_round % 4 == 0);
                                if active_window || steady_probe {
                                    peer.spray_round = peer.spray_round.saturating_add(1);
                                    to_spray.push((peer.clone(), peer.spray_round));
                                    let burst_cooldown_ok = peer
                                        .last_birthday_burst_at
                                        .map_or(true, |t| t.elapsed() >= BIRTHDAY_BURST_COOLDOWN);
                                    // Launch 160-socket burst immediately on confirmed Symmetric NAT, or
                                    // after 3.0 s if still unconnected (catches Unknown/per-peer Symmetric NATs!).
                                    let should_burst = burst_cooldown_ok
                                        && (self.symmetric_nat || age >= Duration::from_secs(3));
                                    if should_burst {
                                        peer.last_birthday_burst_at = Some(Instant::now());
                                        to_burst.push(peer.user_id.clone());
                                    }
                                } else if age > Duration::from_secs(30) {
                                    peer.spray_round = peer.spray_round.saturating_add(1);
                                }
                            }
                        }
                        for (peer, round) in &to_spray {
                            self.spray_birthday_paradox_ports(peer, *round);
                        }
                        for uid in to_burst {
                            self.spawn_birthday_paradox_burst(uid);
                        }
                    }
                    last_bday_spray = Instant::now();
                }

                // 3. Periodic 2 s keepalive + screen-watch refresh
                if last_full_keepalive.elapsed() >= Duration::from_secs(2) {
                    let peers: Vec<PeerTxState> = self
                        .peers_tx
                        .read()
                        .ok()
                        .map(|g| g.values().cloned().collect())
                        .unwrap_or_default();
                    for peer in &peers {
                        let unhealthy = !peer.is_udp_healthy(now_ms);
                        self.punch_single_peer(peer, unhealthy);
                    }
                    if let Ok(wb) = self.watching_broadcasters.lock() {
                        let list: Vec<String> = wb.iter().cloned().collect();
                        drop(wb);
                        let caps = self.local_decoder_caps.load(Ordering::Relaxed);
                        for broadcaster_id in list {
                            self.send_encrypted_to_one(
                                &broadcaster_id,
                                PKT_SCREEN_WATCH,
                                &[1, caps],
                            );
                        }
                    }
                    last_full_keepalive = Instant::now();
                }
            }

            let Ok((len, src_addr)) = self.socket.recv_from(&mut buf) else {
                rx_since_timer_check = 64;
                continue;
            };
            rx_since_timer_check = rx_since_timer_check.saturating_add(1);
            self.decrypt_and_dispatch_datagram(&buf[..len], src_addr, None);
        }
    }
}

fn discover_local_lan_ip() -> Option<IpAddr> {
    let probe = UdpSocket::bind("0.0.0.0:0").ok()?;
    probe.connect("1.1.1.1:80").ok()?;
    Some(probe.local_addr().ok()?.ip())
}

/// Discovers our global routable IPv6 `[ipv6]:port` (via routing probe + RFC 5389 IPv6 STUN)
/// so peers on IPv6-capable ISPs bypass IPv4 CGNAT completely with direct 0-NAT P2P UDP!
fn discover_global_ipv6_addr(socket_v6: &UdpSocket, bound_port: u16) -> Option<SocketAddr> {
    // 1. Fast local route check against Cloudflare IPv6 DNS (zero network packets sent!)
    let mut local_global: Option<SocketAddr> = None;
    if let Ok(probe) = UdpSocket::bind("[::]:0") {
        if probe.connect("[2606:4700:4700::1111]:443").is_ok() {
            if let Ok(SocketAddr::V6(sa)) = probe.local_addr() {
                if is_global_unicast_ipv6(*sa.ip()) {
                    local_global = Some(SocketAddr::new(IpAddr::V6(*sa.ip()), bound_port));
                }
            }
        }
    }
    local_global?;

    // 2. Confirm exact public IPv6 endpoint via RFC 5389 STUN over IPv6 (handles IPv6 NPT/firewalls!)
    let stun_hosts = ["stun.cloudflare.com:3478", "stun.l.google.com:19302"];
    let mut targets: Vec<(SocketAddr, [u8; 12])> = Vec::new();
    for host in stun_hosts {
        if let Ok(mut addrs) = host.to_socket_addrs() {
            if let Some(sa) = addrs.find(SocketAddr::is_ipv6) {
                let mut tx_id = [0_u8; 12];
                OsRng.fill_bytes(&mut tx_id);
                targets.push((sa, tx_id));
            }
        }
    }
    if targets.is_empty() {
        return local_global;
    }

    for &(sa, ref tx_id) in &targets {
        let mut req = [0_u8; 20];
        req[0] = 0x00;
        req[1] = 0x01;
        req[4] = 0x21;
        req[5] = 0x12;
        req[6] = 0xA4;
        req[7] = 0x42;
        req[8..20].copy_from_slice(tx_id);
        let _ = socket_v6.send_to(&req, sa);
    }

    let prev_timeout = socket_v6.read_timeout().ok().flatten();
    let _ = socket_v6.set_read_timeout(Some(Duration::from_millis(120)));
    let mut resp = [0_u8; 256];
    let started = Instant::now();
    let mut stun_v6: Option<SocketAddr> = None;
    while started.elapsed() < Duration::from_millis(320) {
        if let Ok((n, _)) = socket_v6.recv_from(&mut resp) {
            if n >= 20 && resp[0] == 0x01 && resp[1] == 0x01 {
                if let Some((_, tx_id)) = targets.iter().find(|(_, tid)| resp[8..20] == *tid) {
                    if let Some(mapped @ SocketAddr::V6(v6)) =
                        parse_stun_xor_mapped_address(&resp[20..n], tx_id)
                    {
                        if is_global_unicast_ipv6(*v6.ip()) {
                            stun_v6 = Some(mapped);
                            break;
                        }
                    }
                }
            }
        }
    }
    let _ = socket_v6.set_read_timeout(prev_timeout);
    stun_v6.or(local_global)
}

/// Pure classification helper turning 2+ STUN server observations from the same local UDP socket
/// into `(primary_public_addr, NatBehaviorKind)`.
#[must_use]
pub fn classify_stun_answers(answers: &[SocketAddr]) -> (Option<SocketAddr>, NatBehaviorKind) {
    let primary = answers.first().copied();
    if answers.len() < 2 {
        return (primary, NatBehaviorKind::Unknown);
    }
    let a = answers[0];
    let b = answers[1];
    if a.port() != b.port() || a.ip() != b.ip() {
        (
            primary,
            NatBehaviorKind::SymmetricNat {
                port_a: a.port(),
                port_b: b.port(),
            },
        )
    } else {
        (primary, NatBehaviorKind::Normal)
    }
}

/// Fast non-intrusive startup NAT check (**0 router ports opened**, **0 bytes on Echo server**):
/// binds one temporary ephemeral UDP socket, queries 2+ independent STUN servers + checks global
/// IPv6 in parallel (~250–450 ms), and immediately drops the sockets.
#[must_use]
pub fn detect_local_nat_diagnosis() -> LocalNatDiagnosis {
    let Ok(socket) = UdpSocket::bind("0.0.0.0:0") else {
        return LocalNatDiagnosis {
            behavior: NatBehaviorKind::Unknown,
            has_ipv6: false,
            public_ipv4: None,
        };
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(120)));
    let socket_v6_raw = create_high_throughput_udp_socket_v6();
    let bound_port_v6 = socket_v6_raw
        .as_ref()
        .and_then(|s| s.local_addr().ok())
        .map(|a| a.port())
        .unwrap_or(0);

    let ((public_ipv4, behavior), ipv6_sa) = std::thread::scope(|scope| {
        let v6_handle = scope.spawn(|| {
            socket_v6_raw
                .as_ref()
                .and_then(|s6| discover_global_ipv6_addr(s6, bound_port_v6))
        });
        let stun = discover_stun_public_addr_and_nat(&socket);
        let v6 = v6_handle.join().ok().flatten();
        (stun, v6)
    });

    LocalNatDiagnosis {
        behavior,
        has_ipv6: ipv6_sa.is_some(),
        public_ipv4,
    }
}

/// Multi-server RFC 5389 STUN probe discovering `(public_addr, NatBehaviorKind)` on the exact
/// UDP socket used for direct P2P hole punching (100% outbound, 0 open router ports).
fn discover_stun_public_addr_and_nat(socket: &UdpSocket) -> (Option<SocketAddr>, NatBehaviorKind) {
    let stun_hosts = [
        "stun.cloudflare.com:3478",
        "stun.l.google.com:19302",
        "stun1.l.google.com:19302",
        "stun2.l.google.com:19302",
        "stun3.l.google.com:19302",
    ];

    let mut targets: Vec<(SocketAddr, [u8; 12])> = Vec::with_capacity(stun_hosts.len());
    for host in stun_hosts {
        if let Ok(mut addrs) = host.to_socket_addrs() {
            if let Some(sa) = addrs.find(SocketAddr::is_ipv4) {
                let mut tx_id = [0_u8; 12];
                OsRng.fill_bytes(&mut tx_id);
                targets.push((sa, tx_id));
            }
        }
    }
    if targets.is_empty() {
        return (None, NatBehaviorKind::Unknown);
    }

    let send_binding = |sa: SocketAddr, tx_id: &[u8; 12]| {
        let mut req = [0_u8; 20];
        req[0] = 0x00;
        req[1] = 0x01;
        req[4] = 0x21;
        req[5] = 0x12;
        req[6] = 0xA4;
        req[7] = 0x42;
        req[8..20].copy_from_slice(tx_id);
        let _ = socket.send_to(&req, sa);
    };

    for &(sa, ref tx_id) in &targets {
        send_binding(sa, tx_id);
    }

    let prev_timeout = socket.read_timeout().ok().flatten();
    let _ = socket.set_read_timeout(Some(Duration::from_millis(120)));

    let mut resp = [0_u8; 256];
    let mut answers: Vec<(usize, SocketAddr)> = Vec::new();
    let started = Instant::now();
    let mut retried = false;

    while started.elapsed() < Duration::from_millis(750) && answers.len() < 2 {
        if !retried && started.elapsed() >= Duration::from_millis(240) {
            retried = true;
            for (idx, &(sa, ref tx_id)) in targets.iter().enumerate() {
                if !answers.iter().any(|(i, _)| *i == idx) {
                    send_binding(sa, tx_id);
                }
            }
        }
        if let Ok((n, _)) = socket.recv_from(&mut resp) {
            if n >= 20 && resp[0] == 0x01 && resp[1] == 0x01 {
                if let Some((idx, (_, tx_id))) = targets
                    .iter()
                    .enumerate()
                    .find(|(_, (_, tid))| resp[8..20] == *tid)
                {
                    if !answers.iter().any(|(i, _)| *i == idx) {
                        if let Some(mapped) = parse_stun_xor_mapped_address(&resp[20..n], tx_id) {
                            answers.push((idx, mapped));
                        }
                    }
                }
            }
        }
    }

    let _ = socket.set_read_timeout(prev_timeout);
    let mapped_addrs: Vec<SocketAddr> = answers.into_iter().map(|(_, sa)| sa).collect();
    classify_stun_answers(&mapped_addrs)
}

/// Decodes a `PKT_AUDIO_HIFI` inner body (`[sr: u32 le][bits: u8][pcm...]`).
fn decode_hifi_audio_packet(body: &[u8]) -> Option<(u32, Vec<f32>)> {
    if body.len() <= 5 {
        return None;
    }
    let sample_rate_hz =
        u32::from_le_bytes([body[0], body[1], body[2], body[3]]).clamp(8_000, 192_000);
    let bits = body[4];
    let pcm_bytes = &body[5..];
    let mut samples = Vec::new();
    match bits {
        8 => {
            samples.reserve(pcm_bytes.len());
            for &b in pcm_bytes {
                let val = i8::from_le_bytes([b]);
                samples.push(f32::from(val) / 127.0);
            }
        }
        16 => {
            samples.reserve(pcm_bytes.len() / 2);
            for c in pcm_bytes.chunks_exact(2) {
                let val = i16::from_le_bytes([c[0], c[1]]);
                samples.push(f32::from(val) / 32_768.0);
            }
        }
        24 => {
            samples.reserve(pcm_bytes.len() / 3);
            for c in pcm_bytes.chunks_exact(3) {
                let sign = if (c[2] & 0x80) != 0 { 0xFF } else { 0x00 };
                let val = i32::from_le_bytes([c[0], c[1], c[2], sign]);
                #[allow(clippy::cast_precision_loss)]
                samples.push(val as f32 / 8_388_608.0);
            }
        }
        32 => {
            samples.reserve(pcm_bytes.len() / 4);
            for c in pcm_bytes.chunks_exact(4) {
                let val = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                if val.is_finite() {
                    samples.push(val.clamp(-1.0, 1.0));
                }
            }
        }
        _ => return None,
    }
    (!samples.is_empty()).then_some((sample_rate_hz, samples))
}

/// Standard Intel / DVI IMA-ADPCM step-size lookup table (89 entries).
const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// Standard IMA-ADPCM step-index delta table.
const IMA_INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// Encodes mono `-1.0..=1.0` voice PCM into a self-contained packet-loss-resilient IMA-ADPCM block
/// (4 bits/sample, ~96 kbps @ 24 kHz, zero inter-packet state drift).
pub fn encode_adpcm_voice_packet(sample_rate_hz: u32, samples: &[f32]) -> Vec<u8> {
    let Ok(count_u16) = u16::try_from(samples.len()) else {
        return Vec::new();
    };
    if count_u16 == 0 {
        return Vec::new();
    }
    #[allow(clippy::cast_possible_truncation)]
    let first_i16 = (samples[0].clamp(-1.0, 1.0) * 32_767.0).round() as i16;
    let mut predictor = i32::from(first_i16);

    // Estimate a sensible starting step index from the initial slope so attack transients stay crisp
    let init_delta = if samples.len() >= 2 {
        #[allow(clippy::cast_possible_truncation)]
        let s1 = (samples[1].clamp(-1.0, 1.0) * 32_767.0).round() as i32;
        (s1 - predictor).abs()
    } else {
        0
    };
    let mut index: usize = IMA_STEP_TABLE
        .iter()
        .position(|&st| st >= init_delta)
        .unwrap_or(0)
        .min(88);

    let nibble_count = samples.len().saturating_sub(1);
    let packed_len = nibble_count.div_ceil(2);
    let mut out = Vec::with_capacity(9 + packed_len);
    out.extend_from_slice(&sample_rate_hz.to_le_bytes());
    out.extend_from_slice(&count_u16.to_le_bytes());
    out.extend_from_slice(&first_i16.to_le_bytes());
    #[allow(clippy::cast_possible_truncation)]
    out.push(index as u8);

    let mut pending_low: Option<u8> = None;
    for &sample in &samples[1..] {
        #[allow(clippy::cast_possible_truncation)]
        let target = (sample.clamp(-1.0, 1.0) * 32_767.0).round() as i32;
        let step = IMA_STEP_TABLE[index];
        let mut diff = target - predictor;
        let mut nibble = 0_u8;
        if diff < 0 {
            nibble = 8;
            diff = -diff;
        }
        let mut vpdiff = step >> 3;
        if diff >= step {
            nibble |= 4;
            diff -= step;
            vpdiff += step;
        }
        let step2 = step >> 1;
        if diff >= step2 {
            nibble |= 2;
            diff -= step2;
            vpdiff += step2;
        }
        let step4 = step >> 2;
        if diff >= step4 {
            nibble |= 1;
            vpdiff += step4;
        }
        if (nibble & 8) != 0 {
            predictor -= vpdiff;
        } else {
            predictor += vpdiff;
        }
        predictor = predictor.clamp(-32_768, 32_767);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            index = (index as i32 + IMA_INDEX_TABLE[usize::from(nibble)]).clamp(0, 88) as usize;
        }
        if let Some(lo) = pending_low.take() {
            out.push((lo & 0x0F) | ((nibble & 0x0F) << 4));
        } else {
            pending_low = Some(nibble);
        }
    }
    if let Some(lo) = pending_low {
        out.push(lo & 0x0F);
    }
    out
}

/// Decodes a self-contained `PKT_AUDIO_ADPCM` packet back to mono `-1.0..=1.0` PCM samples.
#[must_use]
pub fn decode_adpcm_voice_packet(body: &[u8]) -> Option<(u32, Vec<f32>)> {
    if body.len() < 9 {
        return None;
    }
    let sample_rate_hz =
        u32::from_le_bytes([body[0], body[1], body[2], body[3]]).clamp(8_000, 192_000);
    let count = usize::from(u16::from_le_bytes([body[4], body[5]]));
    if count == 0 || count > 4_096 {
        return None;
    }
    let first_i16 = i16::from_le_bytes([body[6], body[7]]);
    let mut index = usize::from(body[8]).min(88);
    let mut predictor = i32::from(first_i16);

    let packed = &body[9..];
    let needed_bytes = count.saturating_sub(1).div_ceil(2);
    if packed.len() < needed_bytes {
        return None;
    }

    let mut out = Vec::with_capacity(count);
    #[allow(clippy::cast_precision_loss)]
    out.push((predictor as f32 / 32_768.0).clamp(-1.0, 1.0));

    let mut emitted = 1usize;
    for &byte in &packed[..needed_bytes] {
        for shift in [0_u8, 4_u8] {
            if emitted >= count {
                break;
            }
            let nibble = (byte >> shift) & 0x0F;
            let step = IMA_STEP_TABLE[index];
            let mut vpdiff = step >> 3;
            if (nibble & 4) != 0 {
                vpdiff += step;
            }
            if (nibble & 2) != 0 {
                vpdiff += step >> 1;
            }
            if (nibble & 1) != 0 {
                vpdiff += step >> 2;
            }
            if (nibble & 8) != 0 {
                predictor -= vpdiff;
            } else {
                predictor += vpdiff;
            }
            predictor = predictor.clamp(-32_768, 32_767);
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            {
                index = (index as i32 + IMA_INDEX_TABLE[usize::from(nibble)]).clamp(0, 88) as usize;
            }
            #[allow(clippy::cast_precision_loss)]
            out.push((predictor as f32 / 32_768.0).clamp(-1.0, 1.0));
            emitted += 1;
        }
    }

    Some((sample_rate_hz, out))
}

/// Parses RFC 5389 `XOR-MAPPED-ADDRESS` (0x0020) for BOTH IPv4 (`0x01`) and IPv6 (`0x02`).
fn parse_stun_xor_mapped_address(attrs: &[u8], tx_id: &[u8; 12]) -> Option<SocketAddr> {
    let mut offset = 0;
    let magic = [0x21_u8, 0x12, 0xA4, 0x42];
    while offset + 4 <= attrs.len() {
        let attr_type = u16::from_be_bytes([attrs[offset], attrs[offset + 1]]);
        let attr_len = usize::from(u16::from_be_bytes([attrs[offset + 2], attrs[offset + 3]]));
        offset += 4;
        if offset + attr_len > attrs.len() {
            break;
        }
        if attr_type == 0x0020 && attr_len >= 8 && attrs[offset + 1] == 0x01 {
            let xport = u16::from_be_bytes([attrs[offset + 2], attrs[offset + 3]]);
            let port = xport ^ 0x2112;
            let ip = Ipv4Addr::new(
                attrs[offset + 4] ^ magic[0],
                attrs[offset + 5] ^ magic[1],
                attrs[offset + 6] ^ magic[2],
                attrs[offset + 7] ^ magic[3],
            );
            return Some(SocketAddr::new(IpAddr::V4(ip), port));
        }
        if attr_type == 0x0020 && attr_len >= 20 && attrs[offset + 1] == 0x02 {
            let xport = u16::from_be_bytes([attrs[offset + 2], attrs[offset + 3]]);
            let port = xport ^ 0x2112;
            let mut octets = [0_u8; 16];
            for i in 0..4 {
                octets[i] = attrs[offset + 4 + i] ^ magic[i];
            }
            for i in 0..12 {
                octets[4 + i] = attrs[offset + 8 + i] ^ tx_id[i];
            }
            return Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port));
        }
        offset += (attr_len + 3) & !3;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_wire(is_keyframe: bool, tag: u8) -> Vec<u8> {
        vec![0xEC, 2, u8::from(is_keyframe), 0x80, 0x07, 0x38, 0x04, tag, 9, 10, 11, 12]
    }

    #[test]
    fn sliding_reassembler_emits_nack_for_missing_chunk_and_recovers_losslessly() {
        let mut r = SlidingFrameReassembler::new(true);

        // Frame 1 (IDR) split across 4 chunks; chunk #1 is lost in transit!
        let f1 = make_wire(true, 1);
        assert!(r.push_chunk(1, 0, 4, &f1[0..3]).complete_frame.is_none());
        assert!(r.push_chunk(1, 2, 4, &f1[6..9]).complete_frame.is_none());
        let step3 = r.push_chunk(1, 3, 4, &f1[9..12]);
        assert!(step3.complete_frame.is_none());
        // Receiver IMMEDIATELY detects chunk #1 hole and emits NACK for [1]!
        assert_eq!(step3.nack_request, Some((1, vec![1])));

        // Broadcaster retransmits ONLY chunk #1 -> frame completes 100% losslessly!
        let recovered = r.push_chunk(1, 1, 4, &f1[3..6]);
        assert_eq!(recovered.complete_frame, Some(f1));
        assert!(!recovered.needs_pli);
    }

    #[test]
    fn sliding_reassembler_handles_reordering_and_gates_corrupt_pframes_until_idr() {
        let mut r = SlidingFrameReassembler::new(true);

        let f1 = make_wire(true, 1);
        let f2 = make_wire(false, 2);
        assert_eq!(r.push_chunk(1, 0, 2, &f1[..6]).complete_frame, None);
        assert_eq!(r.push_chunk(2, 0, 2, &f2[..6]).complete_frame, None);
        let s1 = r.push_chunk(1, 1, 2, &f1[6..]);
        assert_eq!(s1.complete_frame, Some(f1));
        assert!(!s1.needs_pli);

        let s2 = r.push_chunk(2, 1, 2, &f2[6..]);
        assert_eq!(s2.complete_frame, Some(f2));
        assert!(!s2.needs_pli);

        // Frame 3 lost completely -> Frame 4 (P-frame) MUST be gated & trigger PLI
        let f4 = make_wire(false, 4);
        let s4 = r.push_chunk(4, 0, 1, &f4);
        assert_eq!(s4.complete_frame, None);
        assert!(s4.needs_pli);

        // Frame 5 (P-frame) remains gated until IDR arrives
        let f5 = make_wire(false, 5);
        let s5 = r.push_chunk(5, 0, 1, &f5);
        assert_eq!(s5.complete_frame, None);
        assert!(s5.needs_pli);

        // Broadcaster sends IDR Frame 6 -> resumes cleanly
        let f6 = make_wire(true, 6);
        let s6 = r.push_chunk(6, 0, 1, &f6);
        assert_eq!(s6.complete_frame, Some(f6));
        assert!(!s6.needs_pli);
    }

    #[test]
    fn register_peer_is_idempotent_for_same_key_and_resets_for_new_key() {
        let a = P2pMediaSession::start().expect("p2p A");
        let b = P2pMediaSession::start().expect("p2p B");
        let b2 = P2pMediaSession::start().expect("p2p B after crash/rejoin");

        let b_port = b.socket.local_addr().expect("b local addr").port();
        let b_loopback = format!("127.0.0.1:{b_port}");
        let a_port = a.socket.local_addr().expect("a local addr").port();
        let a_loopback = format!("127.0.0.1:{a_port}");

        a.register_peer("u_b", None, Some(&b_loopback), &b.public_key_hex);
        b.register_peer("u_a", None, Some(&a_loopback), &a.public_key_hex);

        // Wait briefly for loopback UDP keepalive punch to verify route
        let deadline = Instant::now() + Duration::from_secs(2);
        while !a.has_verified_peer("u_b") && Instant::now() < deadline {
            b.punch_keepalive();
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(a.has_verified_peer("u_b"), "peer B should verify over loopback");

        // Re-registering with the SAME public key (e.g. WS reconnect retry) MUST preserve verified_addr!
        a.register_peer("u_b", None, Some(&b_loopback), &b.public_key_hex);
        assert!(
            a.has_verified_peer("u_b"),
            "identical key re-register must NOT wipe verified UDP route"
        );

        // Re-registering with a NEW public key (peer crashed & rejoined) MUST reset cipher/route cleanly!
        let b2_port = b2.socket.local_addr().expect("b2 local addr").port();
        let b2_loopback = format!("127.0.0.1:{b2_port}");
        a.register_peer("u_b", None, Some(&b2_loopback), &b2.public_key_hex);
        assert!(
            !a.has_verified_peer("u_b"),
            "new keypair must reset verified route until new peer punches"
        );
        b2.register_peer("u_a", None, Some(&a_loopback), &a.public_key_hex);
        let deadline2 = Instant::now() + Duration::from_secs(2);
        while !a.has_verified_peer("u_b") && Instant::now() < deadline2 {
            b2.punch_keepalive();
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            a.has_verified_peer("u_b"),
            "peer B2 should verify seamlessly after crash/rejoin key rotation"
        );

        a.stop();
        b.stop();
        b2.stop();
    }

    #[test]
    fn screen_pli_codec_step_down_persists_in_local_decoder_caps() {
        let viewer = P2pMediaSession::start().expect("viewer p2p");
        // Simulate a GPU initially advertising H.264 | HEVC | AV1 (0x07)
        viewer.set_local_decoder_caps(0x07);
        assert_eq!(viewer.local_decoder_caps.load(Ordering::Relaxed), 0x07);

        // Regular IDR PLI (0) must NOT strip any decoder capability bits
        viewer.send_screen_pli("broadcaster_1", 0);
        assert_eq!(viewer.local_decoder_caps.load(Ordering::Relaxed), 0x07);

        // Runtime AV1 failure (wire id 3) strips AV1 bit (0x04) permanently -> HEVC | H.264 (0x03)
        viewer.send_screen_pli("broadcaster_1", 3);
        assert_eq!(viewer.local_decoder_caps.load(Ordering::Relaxed), 0x03);

        // Runtime HEVC failure (wire id 2) strips HEVC bit permanently -> universal H.264 (0x01)
        viewer.send_screen_pli("broadcaster_1", 2);
        assert_eq!(viewer.local_decoder_caps.load(Ordering::Relaxed), 0x01);

        viewer.stop();
    }

    #[test]
    fn adpcm_24khz_voice_codec_preserves_speech_sine_and_compact_size() {
        let sr = 24_000_u32;
        let samples: Vec<f32> = (0..480)
            .map(|i| {
                let t = i as f32 / sr as f32;
                0.45 * (2.0 * std::f32::consts::PI * 440.0 * t).sin()
                    + 0.25 * (2.0 * std::f32::consts::PI * 880.0 * t).sin()
            })
            .collect();

        let encoded = encode_adpcm_voice_packet(sr, &samples);
        assert!(
            encoded.len() <= 260,
            "20 ms @ 24 kHz IMA-ADPCM should stay compact (<= 260 B), got {}",
            encoded.len()
        );

        let (dec_sr, decoded) = decode_adpcm_voice_packet(&encoded).expect("decode adpcm");
        assert_eq!(dec_sr, sr);
        assert_eq!(decoded.len(), samples.len());

        let sig_pow: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        let err_pow: f64 = samples
            .iter()
            .zip(decoded.iter())
            .map(|(&a, &b)| {
                let d = f64::from(a - b);
                d * d
            })
            .sum();
        let snr_db = 10.0 * (sig_pow / err_pow.max(1e-12)).log10();
        assert!(
            snr_db >= 24.0,
            "IMA-ADPCM voice SNR must be >= 24 dB, got {snr_db:.2} dB"
        );
    }

    #[test]
    fn stun_xor_mapped_parses_ipv4_and_ipv6_addresses() {
        let tx_id = [1_u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let magic = [0x21_u8, 0x12, 0xA4, 0x42];

        // IPv6 XOR-MAPPED-ADDRESS for [2001:db8::42]:54321
        let target_v6: Ipv6Addr = "2001:db8::42".parse().expect("v6");
        let port = 54_321_u16;
        let xport = port ^ 0x2112;
        let raw_octets = target_v6.octets();
        let mut attrs = vec![0x00, 0x20, 0x00, 20, 0x00, 0x02];
        attrs.extend_from_slice(&xport.to_be_bytes());
        for i in 0..4 {
            attrs.push(raw_octets[i] ^ magic[i]);
        }
        for i in 0..12 {
            attrs.push(raw_octets[4 + i] ^ tx_id[i]);
        }
        let parsed = parse_stun_xor_mapped_address(&attrs, &tx_id).expect("parse v6");
        assert_eq!(parsed, SocketAddr::new(IpAddr::V6(target_v6), port));
    }

    #[test]
    fn stun_nat_behavior_classifies_cone_symmetric_and_ipv6_conflict_accurately() {
        let a: SocketAddr = "88.12.34.56:51000".parse().expect("sa");
        let b_same: SocketAddr = "88.12.34.56:51000".parse().expect("sa");
        let b_diff_port: SocketAddr = "88.12.34.56:54321".parse().expect("sa");
        let b_diff_ip: SocketAddr = "88.12.34.99:51000".parse().expect("sa");

        // 1. Cone NAT (same external IP & port across 2 STUN servers) -> non-conflicting
        let (_, cone) = classify_stun_answers(&[a, b_same]);
        assert_eq!(cone, NatBehaviorKind::Normal);
        assert!(
            !(LocalNatDiagnosis {
                behavior: cone,
                has_ipv6: false,
                public_ipv4: Some(a),
            })
            .is_conflicting()
        );

        // 2. Symmetric NAT (different external ports) without IPv6 -> conflicting!
        let (_, sym) = classify_stun_answers(&[a, b_diff_port]);
        assert_eq!(
            sym,
            NatBehaviorKind::SymmetricNat {
                port_a: 51_000,
                port_b: 54_321
            }
        );
        assert!(
            (LocalNatDiagnosis {
                behavior: sym.clone(),
                has_ipv6: false,
                public_ipv4: Some(a),
            })
            .is_conflicting()
        );
        // Same Symmetric IPv4 but with global IPv6 -> non-conflicting (IPv6 bypasses IPv4 CGNAT)
        assert!(
            !(LocalNatDiagnosis {
                behavior: sym,
                has_ipv6: true,
                public_ipv4: Some(a),
            })
            .is_conflicting()
        );

        // 3. Carrier-Grade load-balanced pool rotating public IP -> also SymmetricNat!
        let (_, sym_ip) = classify_stun_answers(&[a, b_diff_ip]);
        assert!(matches!(sym_ip, NatBehaviorKind::SymmetricNat { .. }));

        // 4. Offline / single reply -> Unknown (never raises false warning!)
        let (_, unk) = classify_stun_answers(&[a]);
        assert_eq!(unk, NatBehaviorKind::Unknown);
        assert!(
            !(LocalNatDiagnosis {
                behavior: unk,
                has_ipv6: false,
                public_ipv4: Some(a),
            })
            .is_conflicting()
        );
    }

    #[test]
    fn three_peer_mesh_exchanges_bidirectional_audio_and_screen_frames() {
        let a = P2pMediaSession::start().expect("p2p A");
        let b = P2pMediaSession::start().expect("p2p B");
        let c = P2pMediaSession::start().expect("p2p C");

        let addr_a = format!("127.0.0.1:{}", a.socket.local_addr().expect("a addr").port());
        let addr_b = format!("127.0.0.1:{}", b.socket.local_addr().expect("b addr").port());
        let addr_c = format!("127.0.0.1:{}", c.socket.local_addr().expect("c addr").port());

        // Full 3-way mesh registration (A<->B, A<->C, B<->C)
        a.register_peer("u_b", None, Some(&addr_b), &b.public_key_hex);
        a.register_peer("u_c", None, Some(&addr_c), &c.public_key_hex);
        b.register_peer("u_a", None, Some(&addr_a), &a.public_key_hex);
        b.register_peer("u_c", None, Some(&addr_c), &c.public_key_hex);
        c.register_peer("u_a", None, Some(&addr_a), &a.public_key_hex);
        c.register_peer("u_b", None, Some(&addr_b), &b.public_key_hex);

        // Wait until all 6 directed links verify bidirectionally
        let deadline = Instant::now() + Duration::from_secs(3);
        while !(a.has_verified_peer("u_b")
            && a.has_verified_peer("u_c")
            && b.has_verified_peer("u_a")
            && b.has_verified_peer("u_c")
            && c.has_verified_peer("u_a")
            && c.has_verified_peer("u_b"))
            && Instant::now() < deadline
        {
            a.punch_keepalive();
            b.punch_keepalive();
            c.punch_keepalive();
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(b.has_verified_peer("u_c"), "B must verify C");
        assert!(c.has_verified_peer("u_b"), "C must verify B");
        assert!(a.has_verified_peer("u_b") && a.has_verified_peer("u_c"));

        // B and C subscribe to each other's screen streams + exchange encrypted audio & screen keyframes
        b.set_watching_remote_screen("u_c", true);
        c.set_watching_remote_screen("u_b", true);

        let keyframe_b = make_wire(true, 0xB1);
        let keyframe_c = make_wire(true, 0xC2);
        let pcm_tone: Vec<f32> = (0..480).map(|i| (i as f32 * 0.1).sin() * 0.4).collect();

        let mut c_got_b_audio = false;
        let mut b_got_c_audio = false;
        let mut c_got_b_screen = false;
        let mut b_got_c_screen = false;

        let media_deadline = Instant::now() + Duration::from_secs(3);
        while !(c_got_b_audio && b_got_c_audio && c_got_b_screen && b_got_c_screen)
            && Instant::now() < media_deadline
        {
            b.send_audio_pcm(&pcm_tone);
            c.send_audio_pcm(&pcm_tone);
            b.send_video_jpeg(true, &keyframe_b);
            c.send_video_jpeg(true, &keyframe_c);

            for evt in c.drain_incoming() {
                match evt {
                    P2pIncomingMedia::AudioPcm { user_id, .. } if user_id == "u_b" => {
                        c_got_b_audio = true;
                    }
                    P2pIncomingMedia::ScreenFrame {
                        user_id,
                        jpeg_bytes,
                    } if user_id == "u_b" && jpeg_bytes == keyframe_b => {
                        c_got_b_screen = true;
                    }
                    _ => {}
                }
            }
            for evt in b.drain_incoming() {
                match evt {
                    P2pIncomingMedia::AudioPcm { user_id, .. } if user_id == "u_c" => {
                        b_got_c_audio = true;
                    }
                    P2pIncomingMedia::ScreenFrame {
                        user_id,
                        jpeg_bytes,
                    } if user_id == "u_c" && jpeg_bytes == keyframe_c => {
                        b_got_c_screen = true;
                    }
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        assert!(c_got_b_audio, "C must receive encrypted audio from B");
        assert!(b_got_c_audio, "B must receive encrypted audio from C");
        assert!(c_got_b_screen, "C must receive encrypted screen keyframe from B");
        assert!(b_got_c_screen, "B must receive encrypted screen keyframe from C");

        a.stop();
        b.stop();
        c.stop();
    }

    #[test]
    fn sliding_reassembler_holds_future_pframes_for_nack_recovery_and_flushes_in_order() {
        let mut r = SlidingFrameReassembler::new(true);

        // Frame 1 (IDR) arrives cleanly
        let f1 = make_wire(true, 1);
        let s1 = r.push_chunk(1, 0, 1, &f1);
        assert_eq!(s1.complete_frame, Some(f1));

        // Frame 2 (P-frame, 2 chunks): chunk 0 arrives, chunk 1 is delayed/lost in transit!
        let f2 = make_wire(false, 2);
        let s2a = r.push_chunk(2, 0, 2, &f2[..6]);
        assert!(s2a.complete_frame.is_none());
        assert!(!s2a.needs_pli);

        // Frame 3 (P-frame, 1 chunk) completes BEFORE Frame 2's NACK finishes!
        // Must NOT nuke Frame 2 or trigger PLI — holds Frame 3 & NACKs Frame 2 chunk #1!
        let f3 = make_wire(false, 3);
        let s3 = r.push_chunk(3, 0, 1, &f3);
        assert!(s3.complete_frame.is_none());
        assert!(!s3.needs_pli);
        assert_eq!(s3.nack_request, Some((2, vec![1])));

        // NACK retransmit of Frame 2 chunk #1 arrives -> flushes Frame 2 AND held Frame 3 in order!
        let s2b = r.push_chunk(2, 1, 2, &f2[6..]);
        assert_eq!(s2b.complete_frame, Some(f2));
        assert_eq!(s2b.extra_complete_frames, vec![f3]);
        assert!(!s2b.needs_pli);
    }

    #[test]
    fn token_bucket_pacer_and_congestion_aimd_bound_bitrate_and_recover() {
        // 1240-byte datagram @ 115 Mbps wire cap -> ~86.3 µs interval (never blasts at 2.4 Gbps!)
        let cap_1_peer = TokenBucketPacer::effective_wire_cap_mbps(100, 1_000, 1);
        assert!((cap_1_peer - 115.0).abs() < 0.01);
        let ns_100 = TokenBucketPacer::compute_chunk_interval_ns(1_240, cap_1_peer);
        assert!(
            (80_000..=95_000).contains(&ns_100),
            "expected ~86 us interval @ 115 Mbps, got {ns_100} ns"
        );
        // 1240-byte datagram @ 57.5 Mbps wire cap -> ~172.5 µs interval
        let cap_50_1_peer = TokenBucketPacer::effective_wire_cap_mbps(50, 1_000, 1);
        let ns_50 = TokenBucketPacer::compute_chunk_interval_ns(1_240, cap_50_1_peer);
        assert!(
            (165_000..=180_000).contains(&ns_50),
            "expected ~172 us interval @ 57.5 Mbps, got {ns_50} ns"
        );
        // 2 watchers @ 50 Mbps scales aggregate wire cap to 115 Mbps so group calls never starve!
        let cap_50_2_peers = TokenBucketPacer::effective_wire_cap_mbps(50, 1_000, 2);
        assert!((cap_50_2_peers - 115.0).abs() < 0.01);

        // AIMD congestion control backs off smoothly under heavy NACK/PLI loss and recovers cleanly
        let scale = AtomicU32::new(1_000);
        let mut tel = TelemetryState {
            window_start: Instant::now() - Duration::from_secs(2),
            tx_bytes_window: 5_000_000,
            tx_plis_window: 2,
            ..TelemetryState::default()
        };
        tel.maybe_roll_window(Some(&scale));
        assert_eq!(scale.load(Ordering::Relaxed), 800);

        // Clean seconds streak gradually steps scale back up by +50 permille
        for _ in 0..4 {
            tel.window_start = Instant::now() - Duration::from_secs(2);
            tel.tx_bytes_window = 5_000_000;
            tel.maybe_roll_window(Some(&scale));
        }
        assert_eq!(scale.load(Ordering::Relaxed), 850);

        // Single one-off PLI (e.g. initial watcher join) does NOT back off,
        // while 2 consecutive seconds with PLIs DO trigger AIMD backoff!
        tel.window_start = Instant::now() - Duration::from_secs(2);
        tel.tx_bytes_window = 5_000_000;
        tel.tx_plis_window = 1;
        tel.maybe_roll_window(Some(&scale));
        assert_eq!(scale.load(Ordering::Relaxed), 850);

        tel.window_start = Instant::now() - Duration::from_secs(2);
        tel.tx_bytes_window = 5_000_000;
        tel.tx_plis_window = 1;
        tel.maybe_roll_window(Some(&scale));
        assert_eq!(scale.load(Ordering::Relaxed), 680);

        // Resetting peaks clears old spikes immediately
        tel.snapshot.tx_peak_bitrate_mbps = 199.0;
        tel.reset_peaks();
        assert!(tel.snapshot.tx_peak_bitrate_mbps < 50.0);
    }

    #[test]
    fn sliding_reassembler_skips_pframe_nacks_while_awaiting_keyframe() {
        let mut r = SlidingFrameReassembler::new(true);

        // While awaiting_keyframe == true, a P-frame with a missing chunk must NOT waste NACKs
        let p1 = make_wire(false, 1);
        assert!(r.push_chunk(1, 0, 4, &p1[0..3]).nack_request.is_none());
        assert!(r.push_chunk(1, 2, 4, &p1[6..9]).nack_request.is_none());
        let s_p = r.push_chunk(1, 3, 4, &p1[9..12]);
        assert!(s_p.nack_request.is_none());
        assert!(s_p.needs_pli);

        // Meanwhile an incoming IDR keyframe with a missing chunk MUST still be NACKed!
        let idr = make_wire(true, 2);
        assert!(r.push_chunk(2, 0, 4, &idr[0..3]).complete_frame.is_none());
        assert!(r.push_chunk(2, 2, 4, &idr[6..9]).complete_frame.is_none());
        let s_idr = r.push_chunk(2, 3, 4, &idr[9..12]);
        assert_eq!(s_idr.nack_request, Some((2, vec![1])));
    }

    #[test]
    fn broadcaster_pli_cooldown_prevents_idr_storm() {
        let session = P2pMediaSession::start().expect("p2p session");
        let fired_count = Arc::new(AtomicU32::new(0));
        let counter_c = Arc::clone(&fired_count);
        session.set_screen_pli_sink(Some(Arc::new(move || {
            counter_c.fetch_add(1, Ordering::Relaxed);
        })));

        // Rapid burst of 20 throttled PLIs within < 5 ms must collapse into strictly 1 IDR!
        for _ in 0..20 {
            let _ = session.trigger_broadcaster_pli(false);
        }
        assert_eq!(fired_count.load(Ordering::Relaxed), 1);

        // Explicit new-watcher join (`force_immediate = true`) still fires immediately!
        let _ = session.trigger_broadcaster_pli(true);
        assert_eq!(fired_count.load(Ordering::Relaxed), 2);

        session.stop();
    }
}
