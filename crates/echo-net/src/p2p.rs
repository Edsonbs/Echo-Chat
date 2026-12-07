//! Direct Peer-to-Peer (P2P) UDP Media Transport with multi-server RFC 5389 STUN + Symmetric
//! NAT detection, rapid UDP Hole Punching + sequential port prediction, automatic zero-knowledge
//! E2EE binary audio relay fallback (24 kHz IMA-ADPCM over `/ws` ONLY for Symmetric NAT / CGNAT
//! peer pairs whose direct UDP path cannot punch), 8 MB/4 MB OS socket buffers, leaky-bucket
//! packet pacing, sliding-window frame reassembly, active NACK fast retransmission + PLI
//! keyframe recovery, zero-hop real-time audio/video RX callbacks, live network telemetry,
//! and End-to-End Encryption (**X25519 ECDH + ChaCha20-Poly1305 AEAD**).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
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
/// Compact 24 kHz IMA-ADPCM voice packet (used for automatic zero-knowledge E2EE relay fallback).
pub const PKT_AUDIO_ADPCM: u8 = 0x0B;

/// Magic byte identifying Echo zero-knowledge E2EE binary call-relay frames on `/ws`.
pub const E2EE_RELAY_MAGIC: u8 = 0xEC;
/// Kind byte identifying an E2EE peer media datagram forwarded between verified room peers.
pub const E2EE_RELAY_KIND_MEDIA: u8 = 0x01;

/// Maximum unencrypted video chunk payload per UDP datagram (MTU-safe even over PPPoE/VPN).
const MAX_VIDEO_CHUNK_BYTES: usize = 1_200;
/// Maximum unencrypted audio bytes per UDP datagram (strictly MTU-safe).
const MAX_AUDIO_DATAGRAM_BYTES: usize = 1_200;
/// Maximum wire length of an E2EE binary relay frame sent over `/ws`.
const MAX_RELAY_WIRE_BYTES: usize = 2_048;
/// Target sample rate for compact IMA-ADPCM E2EE relayed voice (24 kHz = crisp 12 kHz voice bandwidth).
const RELAY_VOICE_SAMPLE_RATE_HZ: u32 = 24_000;
/// 20 ms block size at 24 kHz (`480` samples -> 50 pkt/s, ~15 KB/s including AEAD & framing).
const RELAY_VOICE_BLOCK_SAMPLES: usize = 480;
/// Direct UDP route is considered healthy while verified RX packets arrive within this window.
const UDP_HEALTHY_TIMEOUT: Duration = Duration::from_secs(6);
/// Relayed route is considered healthy while E2EE relayed RX packets arrive within this window.
const RELAY_HEALTHY_TIMEOUT: Duration = Duration::from_secs(8);
/// Grace period attempting pure direct UDP hole punching before activating E2EE relay (Cone NAT).
const RELAY_FALLBACK_GRACE_CONE: Duration = Duration::from_millis(1_800);
/// Short grace period when local NAT was detected as Symmetric NAT (fast seamless failover!).
const RELAY_FALLBACK_GRACE_SYMMETRIC: Duration = Duration::from_millis(600);
/// Target OS UDP receive socket buffer (16 MB — absorbs 2–5 simultaneous 120 FPS / 100 Mbps streams).
const UDP_RECV_BUFFER_BYTES: usize = 16 * 1024 * 1024;
/// Target OS UDP send socket buffer (8 MB — absorbs 50–100 Mbps IDR bursts cleanly).
const UDP_SEND_BUFFER_BYTES: usize = 8 * 1024 * 1024;
/// PLI cooldown so the broadcaster's hardware encoder is never flooded by repeated IDR requests.
const PLI_COOLDOWN: Duration = Duration::from_millis(500);
/// Maximum missing chunk indices packed into a single NACK datagram.
const MAX_NACK_CHUNKS_PER_REQ: usize = 16;

/// Direct zero-hop callback invoked on `echo-p2p-rx` as soon as a complete, gap-checked
/// screen-share video frame arrives (bypasses UI-thread polling latency completely!).
pub type ScreenFrameRxSink = Arc<dyn Fn(String, Vec<u8>) + Send + Sync>;

/// Direct zero-hop callback invoked on `echo-p2p-rx` when a remote viewer requests an immediate
/// IDR keyframe (`PKT_SCREEN_PLI`) or codec step-down.
pub type ScreenPliRxSink = Arc<dyn Fn() + Send + Sync>;

/// Direct zero-hop callback invoked on `echo-p2p-rx` or `echo-ws-client` as soon as decrypted
/// mono PCM voice arrives (`user_id`, `sample_rate_hz`, `samples`), eliminating UI-thread jitter!
pub type AudioFrameRxSink = Arc<dyn Fn(&str, u32, &[f32]) + Send + Sync>;

/// Direct zero-hop callback invoked on `echo-p2p-rx` when spatial screen-share audio arrives.
pub type ScreenAudioRxSink = Arc<dyn Fn(&str, &[u8]) + Send + Sync>;

/// Outbound callback emitting an opaque zero-knowledge E2EE binary relay frame to `/ws`
/// (ONLY invoked for peer pairs whose direct UDP path is blocked by Symmetric NAT / CGNAT).
pub type RelayTxSink = Arc<dyn Fn(Vec<u8>) + Send + Sync>;

/// Live transport path status for one remote peer in a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerTransportStatus {
    /// Direct encrypted UDP P2P path verified and healthy (0 bytes on server).
    DirectUdp,
    /// Automatic zero-knowledge E2EE binary voice relay active over `/ws` (NAT/CGNAT fallback).
    RelayedE2ee,
    /// Initial handshake / hole punching in progress.
    Connecting,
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
    candidate_addrs: Vec<SocketAddr>,
    /// Adjacent ports (`±1`, `±2`) around STUN public port for sequential Symmetric NAT traversal.
    probe_addrs: Vec<SocketAddr>,
    verified_addr: Option<SocketAddr>,
    registered_at: Instant,
    last_udp_rx_at: Option<Instant>,
    last_relay_rx_at: Option<Instant>,
}

impl PeerTxState {
    fn is_udp_healthy(&self) -> bool {
        self.verified_addr.is_some()
            && self
                .last_udp_rx_at
                .is_some_and(|t| t.elapsed() < UDP_HEALTHY_TIMEOUT)
    }

    fn is_relay_healthy(&self) -> bool {
        self.last_relay_rx_at
            .is_some_and(|t| t.elapsed() < RELAY_HEALTHY_TIMEOUT)
    }

    fn should_use_relay(&self, local_symmetric_nat: bool) -> bool {
        if self.is_udp_healthy() {
            return false;
        }
        if self.is_relay_healthy() {
            return true;
        }
        let grace = if local_symmetric_nat {
            RELAY_FALLBACK_GRACE_SYMMETRIC
        } else {
            RELAY_FALLBACK_GRACE_CONE
        };
        self.registered_at.elapsed() >= grace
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
    needs_pli: bool,
    nack_request: Option<(u32, Vec<u16>)>,
    lost_chunks_delta: u64,
}

/// Multi-slot sliding-window UDP frame reassembler tolerant to packet reordering across
/// consecutive frames, with active NACK fast-retransmission detection & PLI IDR keyframe gating.
struct SlidingFrameReassembler {
    inter_frame_gated: bool,
    frames: BTreeMap<u32, InFlightFrame>,
    last_emitted_id: Option<u32>,
    awaiting_keyframe: bool,
}

impl SlidingFrameReassembler {
    fn new(inter_frame_gated: bool) -> Self {
        Self {
            inter_frame_gated,
            frames: BTreeMap::new(),
            last_emitted_id: None,
            awaiting_keyframe: inter_frame_gated,
        }
    }

    fn reset_wait_for_keyframe(&mut self) {
        self.frames.clear();
        self.last_emitted_id = None;
        self.awaiting_keyframe = self.inter_frame_gated;
    }

    fn push_chunk(
        &mut self,
        frame_id: u32,
        chunk_idx: u16,
        total: u16,
        data: &[u8],
    ) -> ReassemblyStep {
        let empty = ReassemblyStep {
            complete_frame: None,
            needs_pli: false,
            nack_request: None,
            lost_chunks_delta: 0,
        };
        if total == 0 || total > 4_000 || chunk_idx >= total {
            return empty;
        }

        // Ignore stale frames already emitted
        if let Some(last) = self.last_emitted_id {
            if frame_id <= last && last.wrapping_sub(frame_id) < 10_000 {
                return empty;
            }
        }

        let now = Instant::now();
        let mut dropped_incomplete = false;
        let mut lost_chunks_delta = 0_u64;

        // Evict stale incomplete frames (> 140 ms old or > 8 frames behind incoming frame_id;
        // gives NACK ~2-3 RTTs at 120 FPS to recover lost chunks cleanly before falling back to PLI!)
        let stale_cutoff = frame_id.saturating_sub(8);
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

        // Keep map bounded to at most 10 in-flight frames (essential for 120 FPS multi-stream NACK!)
        while self.frames.len() >= 10 && !self.frames.contains_key(&frame_id) {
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

                // Check whether any older incomplete frame is still waiting for NACK recovery
                let has_older_incomplete = self.frames.keys().any(|&fid| fid < frame_id);
                let is_kf = is_wire_video_keyframe(&full);

                if is_kf {
                    // Clean IDR keyframe overrides any older incomplete frames immediately!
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
                    self.awaiting_keyframe = false;
                    self.last_emitted_id = Some(frame_id);
                    return ReassemblyStep {
                        complete_frame: Some(full),
                        needs_pli: false,
                        nack_request: None,
                        lost_chunks_delta,
                    };
                }

                // Drop any older incomplete frames strictly preceding this P-frame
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
                        dropped_incomplete = true;
                    }
                }

                let has_gap = self
                    .last_emitted_id
                    .is_some_and(|last| frame_id != last.wrapping_add(1));

                if self.inter_frame_gated
                    && (self.awaiting_keyframe || has_gap || dropped_incomplete || has_older_incomplete)
                {
                    self.awaiting_keyframe = true;
                    self.last_emitted_id = Some(frame_id);
                    return ReassemblyStep {
                        complete_frame: None,
                        needs_pli: true,
                        nack_request: None,
                        lost_chunks_delta,
                    };
                }

                self.last_emitted_id = Some(frame_id);
                return ReassemblyStep {
                    complete_frame: Some(full),
                    needs_pli: false,
                    nack_request: None,
                    lost_chunks_delta,
                };
            }
        }

        // Active NACK fast-retransmission probe for screen-share streams:
        // 1) If an older frame (< frame_id) is still missing <= 16 chunks, NACK its missing chunks!
        // 2) Or if the current frame has a hole at least 2 chunks behind `highest_chunk_seen`, NACK it!
        let mut nack_request: Option<(u32, Vec<u16>)> = None;
        if self.inter_frame_gated {
            // Prioritize oldest incomplete frame first
            for (&fid, f) in &mut self.frames {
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
            needs_pli,
            nack_request,
            lost_chunks_delta,
        }
    }
}

/// Checks our compact 7-byte Echo video header (`0xEC`, `codec`, `flags`, ...) or JPEG SOI (`0xFF 0xD8`).
fn is_wire_video_keyframe(bytes: &[u8]) -> bool {
    if bytes.len() >= 8 && bytes[0] == 0xEC {
        return (bytes[2] & 1) != 0;
    }
    bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8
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

/// Rolling 1-second bitrate & packet-loss telemetry accumulator.
struct TelemetryState {
    window_start: Instant,
    tx_bytes_window: u64,
    rx_bytes_window: u64,
    rx_chunks_ok_window: u64,
    rx_chunks_lost_window: u64,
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
            snapshot: P2pScreenTelemetry::default(),
        }
    }
}

impl TelemetryState {
    fn maybe_roll_window(&mut self) {
        let elapsed = self.window_start.elapsed().as_secs_f32();
        if elapsed >= 1.0 {
            let tx_mbps = (self.tx_bytes_window as f32 * 8.0) / (elapsed * 1_000_000.0);
            let rx_mbps = (self.rx_bytes_window as f32 * 8.0) / (elapsed * 1_000_000.0);
            self.snapshot.tx_bitrate_mbps = tx_mbps;
            if tx_mbps > self.snapshot.tx_peak_bitrate_mbps {
                self.snapshot.tx_peak_bitrate_mbps = tx_mbps;
            }
            self.snapshot.rx_bitrate_mbps = rx_mbps;
            if rx_mbps > self.snapshot.rx_peak_bitrate_mbps {
                self.snapshot.rx_peak_bitrate_mbps = rx_mbps;
            }
            let total_chunks = self.rx_chunks_ok_window + self.rx_chunks_lost_window;
            self.snapshot.packet_loss_pct = if total_chunks > 0 {
                ((self.rx_chunks_lost_window as f32 / total_chunks as f32) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            self.tx_bytes_window = 0;
            self.rx_bytes_window = 0;
            self.rx_chunks_ok_window = 0;
            self.rx_chunks_lost_window = 0;
            self.window_start = Instant::now();
        }
    }
}

/// Cached transmitted screen-share frame chunks for instant NACK fast retransmission.
struct CachedTxFrame {
    total_chunks: u16,
    chunks: Vec<Vec<u8>>,
}

/// Active direct P2P UDP media transport session with automatic zero-knowledge E2EE relay fallback.
pub struct P2pMediaSession {
    socket: Arc<UdpSocket>,
    local_secret: StaticSecret,
    /// Ephemeral X25519 public key (64 hex chars) to send via server signaling.
    pub public_key_hex: String,
    /// STUN-discovered public NAT `ip:port`, if reachable.
    pub public_addr: Option<String>,
    /// Local LAN `ip:port` for ultra-low-latency direct LAN peering.
    pub local_addr: Option<String>,
    /// `true` when multi-server STUN detected port-varying Symmetric NAT / CGNAT locally.
    pub symmetric_nat: bool,
    /// Read-mostly TX peer table (shared read lock during high-rate UDP sending!).
    peers_tx: Arc<RwLock<HashMap<String, PeerTxState>>>,
    /// RX peer decryption & reassembly state (owned primarily by `echo-p2p-rx`).
    peers_rx: Arc<Mutex<HashMap<String, PeerRxState>>>,
    /// Ring cache of the last 10 sent screen-share frames for instant NACK chunk retransmission.
    tx_screen_cache: Arc<Mutex<BTreeMap<u32, CachedTxFrame>>>,
    /// Dedicated bounded async video TX queue (`echo-p2p-vtx`) so leaky-bucket UDP chunk pacing
    /// NEVER blocks the 120 FPS hardware capture/encode thread.
    video_tx_queue: Mutex<Option<SyncSender<(bool, Vec<u8>)>>>,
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
    /// Optional direct zero-hop callback for incoming decrypted mono voice PCM (UDP & E2EE relay!).
    audio_rx_sink: Arc<RwLock<Option<AudioFrameRxSink>>>,
    /// Optional direct zero-hop callback for incoming spatial screen-share audio packets.
    screen_audio_rx_sink: Arc<RwLock<Option<ScreenAudioRxSink>>>,
    /// Optional zero-knowledge E2EE binary relay sink (`(call_id, send_fn)`) used ONLY for peers
    /// whose direct UDP route cannot punch through Symmetric NAT / CGNAT.
    relay_tx: Arc<RwLock<Option<(String, RelayTxSink)>>>,
    /// 24 kHz mono PCM accumulator batching 20 ms IMA-ADPCM voice blocks for relayed peers.
    relay_pcm_accum: Arc<Mutex<Vec<f32>>>,
    /// Real-time screen-share bitrate, loss %, NACK, and PLI telemetry.
    telemetry: Arc<Mutex<TelemetryState>>,
    incoming: Arc<Mutex<Vec<P2pIncomingMedia>>>,
    running: Arc<AtomicBool>,
    nonce_counter: AtomicU64,
    frame_counter: AtomicU64,
}

impl P2pMediaSession {
    /// Binds an ephemeral local UDP socket with 8 MB RX / 4 MB TX buffers, runs a fast multi-server
    /// STUN + Symmetric NAT probe, generates an ephemeral X25519 keypair, and starts `echo-p2p-rx`.
    ///
    /// # Errors
    ///
    /// Returns an error if binding a local UDP socket fails.
    pub fn start() -> Result<Arc<Self>, String> {
        let socket = create_high_throughput_udp_socket()?;
        let bound_port = socket.local_addr().map(|a| a.port()).unwrap_or(0);

        let local_ip = discover_local_lan_ip().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let local_addr = Some(SocketAddr::new(local_ip, bound_port).to_string());
        let (stun_addr, symmetric_nat) = discover_stun_public_addr_and_nat(&socket);
        let public_addr = stun_addr.map(|a| a.to_string());

        let local_secret = StaticSecret::random_from_rng(OsRng);
        let public_key = PublicKey::from(&local_secret);
        let public_key_hex = hex::encode(public_key.as_bytes());

        info!(
            local = ?local_addr,
            public = ?public_addr,
            symmetric_nat,
            rx_buf_mb = UDP_RECV_BUFFER_BYTES / (1024 * 1024),
            tx_buf_mb = UDP_SEND_BUFFER_BYTES / (1024 * 1024),
            "Initialized E2EE P2P UDP media transport (multi-STUN + NACK/PLI + E2EE relay fallback)"
        );

        let (vtx_tx, vtx_rx) = mpsc::sync_channel::<(bool, Vec<u8>)>(6);

        let session = Arc::new(Self {
            socket: Arc::new(socket),
            local_secret,
            public_key_hex,
            public_addr,
            local_addr,
            symmetric_nat,
            peers_tx: Arc::new(RwLock::new(HashMap::new())),
            peers_rx: Arc::new(Mutex::new(HashMap::new())),
            tx_screen_cache: Arc::new(Mutex::new(BTreeMap::new())),
            video_tx_queue: Mutex::new(Some(vtx_tx)),
            screen_watchers: Arc::new(Mutex::new(HashMap::new())),
            watching_broadcasters: Arc::new(Mutex::new(HashSet::new())),
            local_decoder_caps: AtomicU8::new(0x01),
            screen_rx_sink: Arc::new(RwLock::new(None)),
            screen_pli_sink: Arc::new(RwLock::new(None)),
            audio_rx_sink: Arc::new(RwLock::new(None)),
            screen_audio_rx_sink: Arc::new(RwLock::new(None)),
            relay_tx: Arc::new(RwLock::new(None)),
            relay_pcm_accum: Arc::new(Mutex::new(Vec::with_capacity(RELAY_VOICE_BLOCK_SAMPLES * 2))),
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

        let tx_session = Arc::clone(&session);
        std::thread::Builder::new()
            .name("echo-p2p-vtx".to_owned())
            .spawn(move || {
                while let Ok((is_screen, frame_bytes)) = vtx_rx.recv() {
                    if !tx_session.running.load(Ordering::Relaxed) {
                        break;
                    }
                    tx_session.send_video_frame_paced(is_screen, &frame_bytes);
                }
            })
            .map_err(|e| format!("No se pudo iniciar hilo transmisor de vídeo P2P: {e}"))?;

        Ok(session)
    }

    /// Returns a live snapshot of screen-share network telemetry (bitrates, packet loss %, NACKs, PLIs).
    #[must_use]
    pub fn screen_telemetry(&self) -> P2pScreenTelemetry {
        let Ok(mut g) = self.telemetry.lock() else {
            return P2pScreenTelemetry::default();
        };
        g.maybe_roll_window();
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

    /// Configures the automatic zero-knowledge E2EE binary relay fallback for `call_id`
    /// (ONLY used for peer pairs whose direct UDP hole punching is blocked by Symmetric NAT / CGNAT).
    pub fn set_relay_context(&self, call_id: String, sink: Option<RelayTxSink>) {
        if let Ok(mut g) = self.relay_tx.write() {
            *g = sink.and_then(|s| (!call_id.is_empty()).then_some((call_id, s)));
        }
    }

    /// Registers or updates a remote peer's verified STUN/LAN endpoints and X25519 public key.
    ///
    /// Returns `true` if this peer was newly added or rotated their ephemeral X25519 keypair
    /// (signaling the caller to immediately reply with our own `P2pOffer`), or `false` if this was
    /// an idempotent update for the exact same keypair.
    pub fn register_peer(
        &self,
        user_id: &str,
        public_addr: Option<&str>,
        local_addr: Option<&str>,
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
        if let Some(addr_str) = local_addr {
            if let Ok(sa) = addr_str.parse::<SocketAddr>() {
                candidates.push(sa);
            }
        }
        let mut probe_addrs = Vec::new();
        if let Some(addr_str) = public_addr {
            if let Ok(sa) = addr_str.parse::<SocketAddr>() {
                if !candidates.contains(&sa) {
                    candidates.push(sa);
                }
                // Sequential Symmetric NAT port prediction (±1, ±2)
                for delta in [1_i32, -1, 2, -2] {
                    let next_port = i32::from(sa.port()) + delta;
                    if let Ok(p) = u16::try_from(next_port) {
                        if p > 1024 {
                            let predicted = SocketAddr::new(sa.ip(), p);
                            if !candidates.contains(&predicted) && !probe_addrs.contains(&predicted)
                            {
                                probe_addrs.push(predicted);
                            }
                        }
                    }
                }
            }
        }

        // Fast idempotent path: same X25519 key -> preserve verified UDP/relay route & live video streams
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
                    let peer_snap = existing.clone();
                    drop(guard);
                    self.punch_single_peer(&peer_snap, !peer_snap.is_udp_healthy());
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

        let new_tx = PeerTxState {
            user_id: user_id.to_owned(),
            remote_pubkey_hex: trimmed_hex.to_owned(),
            cipher: cipher_tx,
            candidate_addrs: candidates,
            probe_addrs,
            verified_addr: None,
            registered_at: Instant::now(),
            last_udp_rx_at: None,
            last_relay_rx_at: None,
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

        // Immediate dual-shot UDP hole punch on registration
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
        self.peers_tx
            .read()
            .ok()
            .and_then(|g| g.get(user_id).map(PeerTxState::is_udp_healthy))
            .unwrap_or(false)
    }

    /// Returns `true` if `user_id` has EITHER a healthy direct UDP route OR an active E2EE relay route.
    #[must_use]
    pub fn has_connected_peer(&self, user_id: &str) -> bool {
        self.peers_tx
            .read()
            .ok()
            .and_then(|g| {
                g.get(user_id)
                    .map(|p| p.is_udp_healthy() || p.is_relay_healthy())
            })
            .unwrap_or(false)
    }

    /// Reports the live transport path status (`DirectUdp`, `RelayedE2ee`, or `Connecting`) for `user_id`.
    #[must_use]
    pub fn peer_transport_status(&self, user_id: &str) -> PeerTransportStatus {
        let Ok(g) = self.peers_tx.read() else {
            return PeerTransportStatus::Connecting;
        };
        let Some(p) = g.get(user_id) else {
            return PeerTransportStatus::Connecting;
        };
        if p.is_udp_healthy() {
            PeerTransportStatus::DirectUdp
        } else if p.is_relay_healthy() || p.should_use_relay(self.symmetric_nat) {
            PeerTransportStatus::RelayedE2ee
        } else {
            PeerTransportStatus::Connecting
        }
    }

    /// Sends an immediate encrypted UDP hole-punching keepalive to all registered peers
    /// (probing candidate & predicted ports for any unverified peers).
    pub fn punch_keepalive(&self) {
        let peers: Vec<PeerTxState> = self
            .peers_tx
            .read()
            .ok()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        for peer in &peers {
            self.punch_single_peer(peer, !peer.is_udp_healthy());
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

        if peer.is_udp_healthy() {
            if let Some(verified) = peer.verified_addr {
                let _ = self.socket.send_to(&datagram, verified);
                return;
            }
        }
        // Unverified or stale route: punch verified_addr (if any), all candidate addrs, and predicted ports!
        if let Some(verified) = peer.verified_addr {
            let _ = self.socket.send_to(&datagram, verified);
        }
        for &addr in &peer.candidate_addrs {
            let _ = self.socket.send_to(&datagram, addr);
        }
        if include_probes {
            for &addr in &peer.probe_addrs {
                let _ = self.socket.send_to(&datagram, addr);
            }
        }
    }

    fn send_relayed_encrypted_to_peer(&self, peer: &PeerTxState, plaintext: &[u8]) {
        let relay_ctx = self.relay_tx.read().ok().and_then(|g| g.clone());
        let Some((call_id, sink)) = relay_ctx else {
            return;
        };
        let seq = self.nonce_counter.fetch_add(1, Ordering::Relaxed);
        let mut nonce_bytes = [0_u8; 12];
        nonce_bytes[4..12].copy_from_slice(&seq.to_le_bytes());
        let nonce = Nonce::from_slice(&nonce_bytes);

        let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext) else {
            return;
        };
        let mut e2ee_payload = Vec::with_capacity(12 + ciphertext.len());
        e2ee_payload.extend_from_slice(&nonce_bytes);
        e2ee_payload.extend_from_slice(&ciphertext);

        if let Some(wire) = build_e2ee_relay_frame(&peer.user_id, &call_id, &e2ee_payload) {
            sink(wire);
        }
    }

    /// Decrypts and dispatches an incoming zero-knowledge E2EE binary relay frame received from `/ws`.
    /// Called directly from the WebSocket I/O thread for minimal voice latency.
    pub fn ingest_relayed_frame(&self, frame: &[u8]) {
        let Some((from_uid, call_id, e2ee_payload)) = parse_e2ee_relay_frame(frame) else {
            return;
        };
        if e2ee_payload.len() < 29 {
            return;
        }
        // Verify this relayed packet matches our active call_id (if configured)
        if let Ok(g) = self.relay_tx.read() {
            if let Some((active_cid, _)) = g.as_ref() {
                if active_cid != call_id {
                    return;
                }
            }
        }

        let nonce = Nonce::from_slice(&e2ee_payload[0..12]);
        let ciphertext = &e2ee_payload[12..];

        let (plain, needs_ts_refresh) = {
            let Ok(guard) = self.peers_tx.read() else {
                return;
            };
            let Some(peer) = guard.get(from_uid) else {
                return;
            };
            let Ok(decrypted) = peer.cipher.decrypt(nonce, ciphertext) else {
                return;
            };
            let refresh = peer
                .last_relay_rx_at
                .map_or(true, |t| t.elapsed() >= Duration::from_millis(750));
            (decrypted, refresh)
        };

        if needs_ts_refresh {
            if let Ok(mut guard) = self.peers_tx.write() {
                if let Some(peer) = guard.get_mut(from_uid) {
                    let first_relay = peer.last_relay_rx_at.is_none();
                    peer.last_relay_rx_at = Some(Instant::now());
                    if first_relay && !peer.is_udp_healthy() {
                        info!(
                            peer = %from_uid,
                            "Activated automatic zero-knowledge E2EE audio relay fallback"
                        );
                    }
                }
            }
        }

        if plain.is_empty() {
            return;
        }
        match plain[0] {
            PKT_AUDIO_ADPCM => {
                if let Some((sr, samples)) = decode_adpcm_voice_packet(&plain[1..]) {
                    self.dispatch_incoming_audio(from_uid, sr, samples);
                }
            }
            PKT_AUDIO_HIFI if plain.len() > 6 => {
                if let Some((sr, samples)) = decode_hifi_audio_packet(&plain[1..]) {
                    self.dispatch_incoming_audio(from_uid, sr, samples);
                }
            }
            PKT_AUDIO_PCM if plain.len() > 2 => {
                let pcm_bytes = &plain[1..];
                let mut samples = Vec::with_capacity(pcm_bytes.len() / 2);
                for chunk in pcm_bytes.chunks_exact(2) {
                    let val = i16::from_le_bytes([chunk[0], chunk[1]]);
                    samples.push(f32::from(val) / 32_767.0);
                }
                self.dispatch_incoming_audio(from_uid, 16_000, samples);
            }
            PKT_KEEPALIVE => {
                debug!(peer = %from_uid, "E2EE relay keepalive verified");
            }
            _ => {}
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

    /// Clears only the 6-frame TX NACK retransmission cache (e.g. after live encoder reconfiguration)
    /// so stale chunks from a previous encoder instance are never retransmitted into the new stream.
    pub fn clear_tx_screen_cache(&self) {
        if let Ok(mut c) = self.tx_screen_cache.lock() {
            c.clear();
        }
    }

    /// Tells `broadcaster_id` whether we want to receive their live screen-share video & audio,
    /// advertising our local hardware decoder capabilities so AV1-incompatible GPUs receive HEVC/H.264.
    pub fn set_watching_remote_screen(&self, broadcaster_id: &str, watching: bool) {
        if let Ok(mut wb) = self.watching_broadcasters.lock() {
            if watching {
                wb.insert(broadcaster_id.to_owned());
            } else {
                wb.remove(broadcaster_id);
            }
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

    /// Handles an incoming `PKT_SCREEN_NACK` by immediately retransmitting ONLY the requested chunks
    /// from the 6-frame TX cache; falls back to requesting a fresh IDR if the frame already aged out.
    fn handle_incoming_nack(&self, requester_uid: &str, frame_id: u32, chunk_indices: &[u16]) -> bool {
        let chunks_to_resend: Option<(u16, Vec<(u16, Vec<u8>)>)> = {
            let Ok(cache) = self.tx_screen_cache.lock() else {
                return true;
            };
            cache.get(&frame_id).map(|entry| {
                let mut parts = Vec::with_capacity(chunk_indices.len());
                for &ci in chunk_indices {
                    if let Some(bytes) = entry.chunks.get(usize::from(ci)) {
                        parts.push((ci, bytes.clone()));
                    }
                }
                (entry.total_chunks, parts)
            })
        };

        let Some((total_u16, parts)) = chunks_to_resend else {
            // Frame aged out of 6-frame ring -> trigger clean IDR keyframe instead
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
                if let Some(verified) = peer.verified_addr {
                    let _ = self.socket.send_to(&datagram, verified);
                } else {
                    for &addr in &peer.candidate_addrs {
                        let _ = self.socket.send_to(&datagram, addr);
                    }
                }
                resent_count += 1;
                resent_bytes += datagram.len() as u64;
            }
        }

        if resent_count > 0 {
            if let Ok(mut t) = self.telemetry.lock() {
                t.snapshot.tx_nack_retransmits =
                    t.snapshot.tx_nack_retransmits.saturating_add(resent_count);
                t.tx_bytes_window = t.tx_bytes_window.saturating_add(resent_bytes);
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

    /// Broadcasts a lightweight screen-share preview JPEG thumbnail to ALL connected peers.
    pub fn send_screen_preview(&self, jpeg_bytes: &[u8]) {
        if jpeg_bytes.is_empty() || jpeg_bytes.len() > 600_000 || !self.has_peers() {
            return;
        }
        #[allow(clippy::cast_possible_truncation)]
        let frame_id = self.frame_counter.fetch_add(1, Ordering::Relaxed) as u32;
        let chunks: Vec<&[u8]> = jpeg_bytes.chunks(MAX_VIDEO_CHUNK_BYTES).collect();
        let Ok(total_u16) = u16::try_from(chunks.len()) else {
            return;
        };

        for (idx, chunk) in chunks.into_iter().enumerate() {
            let Ok(idx_u16) = u16::try_from(idx) else {
                break;
            };
            let mut payload = Vec::with_capacity(8 + chunk.len());
            payload.extend_from_slice(&frame_id.to_le_bytes());
            payload.extend_from_slice(&idx_u16.to_le_bytes());
            payload.extend_from_slice(&total_u16.to_le_bytes());
            payload.extend_from_slice(chunk);
            self.broadcast_encrypted(PKT_SCREEN_PREVIEW, &payload);
            if idx % 12 == 11 {
                std::thread::yield_now();
            }
        }
    }

    /// Encrypts and sends mono studio Hi-Fi PCM audio at the exact chosen `sample_rate_hz`
    /// and `bit_depth`:
    /// - Peers with a healthy direct P2P UDP path receive full native Hi-Fi PCM over UDP (0 bytes on server).
    /// - Peers whose direct UDP path is blocked by Symmetric NAT / CGNAT automatically receive
    ///   End-to-End Encrypted 24 kHz IMA-ADPCM voice via the zero-knowledge `/ws` binary relay!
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

        let mut udp_targets: Vec<PeerTxState> = Vec::new();
        let mut relay_targets: Vec<PeerTxState> = Vec::new();
        if let Ok(guard) = self.peers_tx.read() {
            for peer in guard.values() {
                if peer.is_udp_healthy() {
                    udp_targets.push(peer.clone());
                } else {
                    if peer.registered_at.elapsed() < Duration::from_secs(3) {
                        udp_targets.push(peer.clone());
                    }
                    if peer.should_use_relay(self.symmetric_nat) {
                        relay_targets.push(peer.clone());
                    }
                }
            }
        }

        // 1. Direct P2P UDP path (full studio Hi-Fi PCM, 0 bytes touch server!)
        if !udp_targets.is_empty() {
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

                for peer in &udp_targets {
                    let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) else {
                        continue;
                    };
                    let mut datagram = Vec::with_capacity(12 + ciphertext.len());
                    datagram.extend_from_slice(&nonce_bytes);
                    datagram.extend_from_slice(&ciphertext);

                    if peer.is_udp_healthy() {
                        if let Some(verified) = peer.verified_addr {
                            let _ = self.socket.send_to(&datagram, verified);
                            continue;
                        }
                    }
                    for &addr in &peer.candidate_addrs {
                        let _ = self.socket.send_to(&datagram, addr);
                    }
                }
            }
        }

        // 2. Automatic zero-knowledge E2EE 24 kHz IMA-ADPCM relay fallback for NAT-blocked peers
        if !relay_targets.is_empty() {
            let has_relay = self.relay_tx.read().ok().is_some_and(|g| g.is_some());
            if has_relay {
                let mut ready_blocks: Vec<Vec<f32>> = Vec::new();
                if let Ok(mut accum) = self.relay_pcm_accum.lock() {
                    resample_mono_into(samples, sample_rate_hz, RELAY_VOICE_SAMPLE_RATE_HZ, &mut accum);
                    while accum.len() >= RELAY_VOICE_BLOCK_SAMPLES {
                        let block: Vec<f32> = accum.drain(..RELAY_VOICE_BLOCK_SAMPLES).collect();
                        ready_blocks.push(block);
                    }
                }
                for block in ready_blocks {
                    let body = encode_adpcm_voice_packet(RELAY_VOICE_SAMPLE_RATE_HZ, &block);
                    if !body.is_empty() {
                        let mut plaintext = Vec::with_capacity(1 + body.len());
                        plaintext.push(PKT_AUDIO_ADPCM);
                        plaintext.extend_from_slice(&body);
                        for peer in &relay_targets {
                            self.send_relayed_encrypted_to_peer(peer, &plaintext);
                        }
                    }
                }
            }
        } else if let Ok(mut accum) = self.relay_pcm_accum.lock() {
            if !accum.is_empty() {
                accum.clear();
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
    /// `echo-p2p-vtx` leaky-bucket transmission thread in `< 0.02 ms` so UDP packet pacing NEVER
    /// stalls the 120 FPS hardware capture/encode thread.
    pub fn send_video_jpeg(&self, is_screen: bool, frame_bytes: &[u8]) {
        if frame_bytes.is_empty() || frame_bytes.len() > 4_500_000 || !self.has_peers() {
            return;
        }
        if is_screen && !self.has_screen_watchers() {
            return;
        }
        let sender_opt = self.video_tx_queue.lock().ok().and_then(|g| g.clone());
        if let Some(tx) = sender_opt {
            if is_screen && is_wire_video_keyframe(frame_bytes) {
                let _ = tx.send((is_screen, frame_bytes.to_vec()));
            } else {
                let _ = tx.try_send((is_screen, frame_bytes.to_vec()));
            }
        }
    }

    /// Splits a video frame into encrypted MTU-safe UDP chunks with **Leaky-Bucket pacing** on
    /// `echo-p2p-vtx` and caches screen chunks in the 10-frame TX ring for instant NACK recovery.
    fn send_video_frame_paced(&self, is_screen: bool, frame_bytes: &[u8]) {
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
            // Store chunks in the 10-frame TX cache so incoming NACKs retransmit in < 1 ms at 120 FPS!
            if let Ok(mut cache) = self.tx_screen_cache.lock() {
                cache.insert(
                    frame_id,
                    CachedTxFrame {
                        total_chunks: total_u16,
                        chunks: chunks.iter().map(|c| (*c).to_vec()).collect(),
                    },
                );
                while cache.len() > 10 {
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

        // True Leaky-Bucket schedule on `echo-p2p-vtx`: meters large frames across up to 2.5 ms
        // (~18 µs/chunk) so 50-100 Mbps @ 120 FPS fits comfortably inside 8.33 ms without micro-burst drops.
        let spread_us: u64 = if total_chunks > 12 {
            ((total_chunks as u64) * 18).min(2_500)
        } else {
            0
        };
        let tx_start = Instant::now();

        let mut plaintext = Vec::with_capacity(9 + MAX_VIDEO_CHUNK_BYTES);
        let mut datagram = Vec::with_capacity(12 + 9 + MAX_VIDEO_CHUNK_BYTES + 16);
        let mut total_wire_bytes = 0_u64;

        for (idx, chunk) in chunks.into_iter().enumerate() {
            let Ok(idx_u16) = u16::try_from(idx) else {
                break;
            };

            if spread_us > 0 && idx > 0 {
                let due_us = (idx as u64).saturating_mul(spread_us) / (total_chunks as u64).max(1);
                let due = Duration::from_micros(due_us);
                while tx_start.elapsed() < due {
                    std::thread::yield_now();
                }
            }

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
                let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) else {
                    continue;
                };
                datagram.clear();
                datagram.extend_from_slice(&nonce_bytes);
                datagram.extend_from_slice(&ciphertext);

                if let Some(verified) = peer.verified_addr {
                    let _ = self.socket.send_to(&datagram, verified);
                } else {
                    for &addr in &peer.candidate_addrs {
                        let _ = self.socket.send_to(&datagram, addr);
                    }
                }
                total_wire_bytes += datagram.len() as u64;
            }
        }

        if is_screen && total_wire_bytes > 0 {
            if let Ok(mut t) = self.telemetry.lock() {
                t.tx_bytes_window = t.tx_bytes_window.saturating_add(total_wire_bytes);
                t.maybe_roll_window();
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

    fn broadcast_encrypted(&self, kind: u8, body: &[u8]) {
        self.send_encrypted_filtered(kind, body, None);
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

        let Ok(guard) = self.peers_tx.read() else {
            return;
        };
        for peer in guard.values() {
            if let Some(filter) = only_peers {
                if !filter.contains(&peer.user_id) {
                    continue;
                }
            }
            let Ok(ciphertext) = peer.cipher.encrypt(nonce, plaintext.as_ref()) else {
                continue;
            };
            let mut datagram = Vec::with_capacity(12 + ciphertext.len());
            datagram.extend_from_slice(&nonce_bytes);
            datagram.extend_from_slice(&ciphertext);

            if let Some(verified) = peer.verified_addr {
                let _ = self.socket.send_to(&datagram, verified);
            } else {
                for &addr in &peer.candidate_addrs {
                    let _ = self.socket.send_to(&datagram, addr);
                }
            }
        }
    }

    fn record_peer_udp_rx(&self, user_id: &str, src_addr: SocketAddr) {
        let needs_tx_update = self.peers_tx.read().is_ok_and(|g| {
            g.get(user_id).is_some_and(|p| {
                p.verified_addr != Some(src_addr)
                    || p.last_udp_rx_at
                        .map_or(true, |t| t.elapsed() >= Duration::from_millis(750))
            })
        });
        if needs_tx_update {
            if let Ok(mut g) = self.peers_tx.write() {
                if let Some(p) = g.get_mut(user_id) {
                    let upgraded = !p.is_udp_healthy();
                    p.verified_addr = Some(src_addr);
                    p.last_udp_rx_at = Some(Instant::now());
                    if upgraded {
                        info!(
                            peer = %user_id,
                            addr = %src_addr,
                            "Direct P2P UDP route verified (0 bytes on server)"
                        );
                    }
                }
            }
        }
    }

    fn receive_loop(&self) {
        let mut buf = vec![0_u8; 2_048];
        let mut last_fast_punch = Instant::now();
        let mut last_full_keepalive = Instant::now();

        while self.running.load(Ordering::Relaxed) {
            // 1. Rapid 200 ms hole-punching burst for freshly added / unverified peers (first 4 s)
            if last_fast_punch.elapsed() >= Duration::from_millis(200) {
                let unverified_new: Vec<PeerTxState> = self
                    .peers_tx
                    .read()
                    .ok()
                    .map(|g| {
                        g.values()
                            .filter(|p| {
                                !p.is_udp_healthy()
                                    && p.registered_at.elapsed() < Duration::from_secs(4)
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

            // 2. Periodic 2 s keepalive (direct UDP + NAT re-probe for stale peers + relay keepalive)
            if last_full_keepalive.elapsed() >= Duration::from_secs(2) {
                let peers: Vec<PeerTxState> = self
                    .peers_tx
                    .read()
                    .ok()
                    .map(|g| g.values().cloned().collect())
                    .unwrap_or_default();
                let ka_plain = [
                    PKT_KEEPALIVE,
                    b'e',
                    b'c',
                    b'h',
                    b'o',
                    b'-',
                    b'k',
                    b'a',
                ];
                for peer in &peers {
                    let unhealthy = !peer.is_udp_healthy();
                    self.punch_single_peer(peer, unhealthy);
                    if peer.should_use_relay(self.symmetric_nat) {
                        self.send_relayed_encrypted_to_peer(peer, &ka_plain);
                    }
                }
                if let Ok(wb) = self.watching_broadcasters.lock() {
                    let list: Vec<String> = wb.iter().cloned().collect();
                    drop(wb);
                    let caps = self.local_decoder_caps.load(Ordering::Relaxed);
                    for broadcaster_id in list {
                        self.send_encrypted_to_one(&broadcaster_id, PKT_SCREEN_WATCH, &[1, caps]);
                    }
                }
                last_full_keepalive = Instant::now();
            }

            let Ok((len, src_addr)) = self.socket.recv_from(&mut buf) else {
                continue;
            };
            if len < 29 {
                continue;
            }
            let nonce = Nonce::from_slice(&buf[0..12]);
            let ciphertext = &buf[12..len];

            let mut decoded_event: Option<P2pIncomingMedia> = None;
            let mut direct_audio: Option<(String, u32, Vec<f32>)> = None;
            let mut direct_screen_audio: Option<(String, Vec<u8>)> = None;
            let mut direct_screen_frame: Option<(String, Vec<u8>)> = None;
            let mut send_pli_to: Option<String> = None;
            let mut send_nack: Option<(String, u32, Vec<u16>)> = None;
            let mut incoming_nack: Option<(String, u32, Vec<u16>)> = None;
            let mut trigger_local_pli = false;
            let mut rx_uid_for_health: Option<String> = None;
            let mut rx_screen_bytes_delta = 0_u64;
            let mut rx_chunks_ok_delta = 0_u64;
            let mut rx_chunks_lost_delta = 0_u64;
            let mut rx_pli_received_delta = 0_u64;

            if let Ok(mut peers) = self.peers_rx.lock() {
                let matched_uid = peers
                    .values()
                    .find(|p| p.verified_addr == Some(src_addr))
                    .map(|p| p.user_id.clone());

                // Fast path by verified_addr, with automatic full-table fallback on NAT port reuse / key rotation
                let mut decrypted: Option<(String, Vec<u8>)> = matched_uid.as_ref().and_then(|uid| {
                    peers.get(uid).and_then(|p| {
                        p.cipher
                            .decrypt(nonce, ciphertext)
                            .ok()
                            .map(|plain| (uid.clone(), plain))
                    })
                });
                if decrypted.is_none() {
                    for peer in peers.values() {
                        if matched_uid.as_deref() == Some(peer.user_id.as_str()) {
                            continue;
                        }
                        if let Ok(plain) = peer.cipher.decrypt(nonce, ciphertext) {
                            decrypted = Some((peer.user_id.clone(), plain));
                            break;
                        }
                    }
                }

                if let Some((uid, plain)) = decrypted {
                    rx_uid_for_health = Some(uid.clone());
                    if let Some(peer) = peers.get_mut(&uid) {
                        if peer.verified_addr != Some(src_addr) {
                            peer.verified_addr = Some(src_addr);
                        }
                        if !plain.is_empty() {
                            match plain[0] {
                                PKT_AUDIO_PCM => {
                                    let pcm_bytes = &plain[1..];
                                    let mut samples = Vec::with_capacity(pcm_bytes.len() / 2);
                                    for chunk in pcm_bytes.chunks_exact(2) {
                                        let val = i16::from_le_bytes([chunk[0], chunk[1]]);
                                        samples.push(f32::from(val) / 32_767.0);
                                    }
                                    if !samples.is_empty() {
                                        direct_audio = Some((uid, 16_000, samples));
                                    }
                                }
                                PKT_AUDIO_HIFI if plain.len() > 6 => {
                                    if let Some((sr, samples)) = decode_hifi_audio_packet(&plain[1..])
                                    {
                                        direct_audio = Some((uid, sr, samples));
                                    }
                                }
                                PKT_AUDIO_ADPCM => {
                                    if let Some((sr, samples)) =
                                        decode_adpcm_voice_packet(&plain[1..])
                                    {
                                        direct_audio = Some((uid, sr, samples));
                                    }
                                }
                                PKT_SCREEN_AUDIO if plain.len() > 8 => {
                                    direct_screen_audio = Some((uid, plain[1..].to_vec()));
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
                                            decoder_caps = format!("0x{caps:02x}"),
                                            "Remote peer screen-share watch & decoder caps updated"
                                        );
                                        if watching {
                                            trigger_local_pli = true;
                                        }
                                        decoded_event = Some(P2pIncomingMedia::ScreenWatchChanged {
                                            user_id: uid,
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
                                    trigger_local_pli = true;
                                    decoded_event =
                                        Some(P2pIncomingMedia::ScreenPliRequested { user_id: uid });
                                }
                                PKT_SCREEN_NACK if plain.len() >= 8 => {
                                    let frame_id = u32::from_le_bytes([
                                        plain[1], plain[2], plain[3], plain[4],
                                    ]);
                                    let count = usize::from(plain[5]).min(MAX_NACK_CHUNKS_PER_REQ);
                                    let mut indices = Vec::with_capacity(count);
                                    for i in 0..count {
                                        let off = 6 + i * 2;
                                        if off + 2 <= plain.len() {
                                            indices.push(u16::from_le_bytes([
                                                plain[off],
                                                plain[off + 1],
                                            ]));
                                        }
                                    }
                                    if !indices.is_empty() {
                                        incoming_nack = Some((uid, frame_id, indices));
                                    }
                                }
                                PKT_WEBCAM_CHUNK | PKT_SCREEN_CHUNK | PKT_SCREEN_PREVIEW
                                    if plain.len() > 9 =>
                                {
                                    let frame_id = u32::from_le_bytes([
                                        plain[1], plain[2], plain[3], plain[4],
                                    ]);
                                    let chunk_idx = u16::from_le_bytes([plain[5], plain[6]]);
                                    let total = u16::from_le_bytes([plain[7], plain[8]]);
                                    let chunk_data = &plain[9..];
                                    let pkt_kind = plain[0];
                                    if pkt_kind == PKT_SCREEN_CHUNK {
                                        rx_screen_bytes_delta = len as u64;
                                        rx_chunks_ok_delta = 1;
                                    }
                                    let reassembler = match pkt_kind {
                                        PKT_SCREEN_CHUNK => &mut peer.screen_reassembly,
                                        PKT_SCREEN_PREVIEW => &mut peer.preview_reassembly,
                                        _ => &mut peer.webcam_reassembly,
                                    };
                                    let step = reassembler.push_chunk(
                                        frame_id, chunk_idx, total, chunk_data,
                                    );
                                    if pkt_kind == PKT_SCREEN_CHUNK {
                                        rx_chunks_lost_delta = step.lost_chunks_delta;
                                        if let Some((nfid, missing)) = step.nack_request {
                                            send_nack = Some((uid.clone(), nfid, missing));
                                        }
                                        if step.needs_pli {
                                            let can_send = peer.last_pli_sent.map_or(true, |t| {
                                                t.elapsed() >= PLI_COOLDOWN
                                            });
                                            if can_send {
                                                peer.last_pli_sent = Some(Instant::now());
                                                send_pli_to = Some(uid.clone());
                                            }
                                        }
                                    }
                                    if let Some(frame_bytes) = step.complete_frame {
                                        match pkt_kind {
                                            PKT_SCREEN_CHUNK => {
                                                direct_screen_frame = Some((uid, frame_bytes));
                                            }
                                            PKT_SCREEN_PREVIEW => {
                                                decoded_event =
                                                    Some(P2pIncomingMedia::ScreenPreview {
                                                        user_id: uid,
                                                        jpeg_bytes: frame_bytes,
                                                    });
                                            }
                                            _ => {
                                                decoded_event =
                                                    Some(P2pIncomingMedia::WebcamFrame {
                                                        user_id: uid,
                                                        jpeg_bytes: frame_bytes,
                                                    });
                                            }
                                        }
                                    }
                                }
                                PKT_KEEPALIVE => {
                                    debug!(peer = %uid, from = %src_addr, "P2P NAT pinhole verified");
                                }
                                _ => {}
                            }
                        }
                    }
                }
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
                    t.snapshot.tx_plis_received =
                        t.snapshot.tx_plis_received.saturating_add(rx_pli_received_delta);
                    t.maybe_roll_window();
                }
            }

            if let Some(uid) = rx_uid_for_health {
                self.record_peer_udp_rx(&uid, src_addr);
            }
            if let Some((uid, sr, samples)) = direct_audio {
                self.dispatch_incoming_audio(&uid, sr, samples);
            }
            if let Some((uid, packet)) = direct_screen_audio {
                let is_still_watching = self
                    .watching_broadcasters
                    .lock()
                    .is_ok_and(|wb| wb.contains(&uid));
                if is_still_watching {
                    let handled_directly = self.screen_audio_rx_sink.read().ok().is_some_and(|g| {
                        if let Some(ref sink) = *g {
                            sink(&uid, &packet);
                            true
                        } else {
                            false
                        }
                    });
                    if !handled_directly {
                        decoded_event = Some(P2pIncomingMedia::ScreenAudio {
                            user_id: uid,
                            packet,
                        });
                    }
                }
            }
            if let Some((req_uid, nfid, indices)) = incoming_nack {
                if self.handle_incoming_nack(&req_uid, nfid, &indices) {
                    trigger_local_pli = true;
                }
            }
            if let Some((broadcaster_id, nfid, missing)) = send_nack {
                self.send_screen_nack(&broadcaster_id, nfid, &missing);
            }
            if let Some(broadcaster_id) = send_pli_to {
                self.send_screen_pli(&broadcaster_id, 0);
            }
            if trigger_local_pli {
                if let Ok(guard) = self.screen_pli_sink.read() {
                    if let Some(ref sink) = *guard {
                        sink();
                    }
                }
            }
            if let Some((uid, frame_bytes)) = direct_screen_frame {
                let is_still_watching = self
                    .watching_broadcasters
                    .lock()
                    .is_ok_and(|wb| wb.contains(&uid));
                if is_still_watching {
                    let handled_directly = self.screen_rx_sink.read().ok().is_some_and(|g| {
                        if let Some(ref sink) = *g {
                            sink(uid.clone(), frame_bytes.clone());
                            true
                        } else {
                            false
                        }
                    });
                    if !handled_directly {
                        decoded_event = Some(P2pIncomingMedia::ScreenFrame {
                            user_id: uid,
                            jpeg_bytes: frame_bytes,
                        });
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
    }
}

fn discover_local_lan_ip() -> Option<IpAddr> {
    let probe = UdpSocket::bind("0.0.0.0:0").ok()?;
    probe.connect("1.1.1.1:80").ok()?;
    Some(probe.local_addr().ok()?.ip())
}

/// Multi-server RFC 5389 STUN probe discovering `(public_addr, symmetric_nat)` on the exact
/// UDP socket used for direct P2P hole punching.
///
/// Queries Cloudflare & Google STUN servers in parallel (~25 ms when online, instant offline fail).
/// When two distinct STUN servers observe the same public IP on DIFFERENT ports, `symmetric_nat`
/// is flagged `true` so automatic E2EE relay failover engages in 600 ms instead of 1.8 s!
fn discover_stun_public_addr_and_nat(socket: &UdpSocket) -> (Option<SocketAddr>, bool) {
    let stun_hosts = [
        "stun.cloudflare.com:3478",
        "stun.l.google.com:19302",
        "stun1.l.google.com:19302",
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
        return (None, false);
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

    while started.elapsed() < Duration::from_millis(550) && answers.len() < 2 {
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
                if let Some((idx, _)) = targets
                    .iter()
                    .enumerate()
                    .find(|(_, (_, tid))| resp[8..20] == *tid)
                {
                    if !answers.iter().any(|(i, _)| *i == idx) {
                        if let Some(mapped) = parse_stun_xor_mapped_address(&resp[20..n]) {
                            answers.push((idx, mapped));
                        }
                    }
                }
            }
        }
    }

    let _ = socket.set_read_timeout(prev_timeout);
    let primary = answers.first().map(|(_, sa)| *sa);
    let symmetric_nat = answers.len() >= 2
        && answers[0].1.ip() == answers[1].1.ip()
        && answers[0].1.port() != answers[1].1.port();
    (primary, symmetric_nat)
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

/// Resamples mono `src` at `src_rate` cleanly into `dst` at `dst_rate` (anti-aliased 2:1 fast path for 48 -> 24 kHz).
fn resample_mono_into(src: &[f32], src_rate: u32, dst_rate: u32, dst: &mut Vec<f32>) {
    if src.is_empty() || src_rate == 0 || dst_rate == 0 {
        return;
    }
    if src_rate == dst_rate {
        dst.extend_from_slice(src);
        return;
    }
    if src_rate == dst_rate * 2 {
        for pair in src.chunks_exact(2) {
            dst.push(0.5 * (pair[0] + pair[1]));
        }
        return;
    }
    let ratio = f64::from(src_rate) / f64::from(dst_rate);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    let out_len = ((src.len() as f64) / ratio).round().max(1.0) as usize;
    dst.reserve(out_len);
    for i in 0..out_len {
        #[allow(clippy::cast_precision_loss)]
        let pos = (i as f64) * ratio;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let idx = (pos as usize).min(src.len() - 1);
        let next = (idx + 1).min(src.len() - 1);
        #[allow(clippy::cast_possible_truncation)]
        let frac = (pos - pos.floor()) as f32;
        dst.push(src[idx] + (src[next] - src[idx]) * frac);
    }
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

/// Builds a binary zero-knowledge E2EE relay frame for `/ws`:
/// `[0xEC, 0x01, peer_len: u8, peer_utf8..., call_len: u8, call_utf8..., e2ee_payload...]`
#[must_use]
pub fn build_e2ee_relay_frame(
    peer_user_id: &str,
    call_id: &str,
    e2ee_payload: &[u8],
) -> Option<Vec<u8>> {
    let peer_bytes = peer_user_id.as_bytes();
    let call_bytes = call_id.as_bytes();
    let peer_len = u8::try_from(peer_bytes.len()).ok()?;
    let call_len = u8::try_from(call_bytes.len()).ok()?;
    if peer_len == 0 || peer_len > 64 || call_len == 0 || call_len > 80 || e2ee_payload.len() < 29 {
        return None;
    }
    let total = 4 + peer_bytes.len() + call_bytes.len() + e2ee_payload.len();
    if total > MAX_RELAY_WIRE_BYTES {
        return None;
    }
    let mut out = Vec::with_capacity(total);
    out.push(E2EE_RELAY_MAGIC);
    out.push(E2EE_RELAY_KIND_MEDIA);
    out.push(peer_len);
    out.extend_from_slice(peer_bytes);
    out.push(call_len);
    out.extend_from_slice(call_bytes);
    out.extend_from_slice(e2ee_payload);
    Some(out)
}

/// Parses an incoming zero-knowledge E2EE binary relay frame from `/ws`.
#[must_use]
pub fn parse_e2ee_relay_frame(data: &[u8]) -> Option<(&str, &str, &[u8])> {
    if data.len() > MAX_RELAY_WIRE_BYTES || data.len() < 4 + 29 {
        return None;
    }
    if data[0] != E2EE_RELAY_MAGIC || data[1] != E2EE_RELAY_KIND_MEDIA {
        return None;
    }
    let peer_len = usize::from(data[2]);
    if peer_len == 0 || peer_len > 64 || 3 + peer_len + 1 >= data.len() {
        return None;
    }
    let peer_uid = std::str::from_utf8(&data[3..3 + peer_len]).ok()?;
    let call_len_idx = 3 + peer_len;
    let call_len = usize::from(data[call_len_idx]);
    let payload_off = call_len_idx + 1 + call_len;
    if call_len == 0 || call_len > 80 || payload_off + 29 > data.len() {
        return None;
    }
    let call_id = std::str::from_utf8(&data[call_len_idx + 1..payload_off]).ok()?;
    Some((peer_uid, call_id, &data[payload_off..]))
}

fn parse_stun_xor_mapped_address(attrs: &[u8]) -> Option<SocketAddr> {
    let mut offset = 0;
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
                attrs[offset + 4] ^ 0x21,
                attrs[offset + 5] ^ 0x12,
                attrs[offset + 6] ^ 0xA4,
                attrs[offset + 7] ^ 0x42,
            );
            return Some(SocketAddr::new(IpAddr::V4(ip), port));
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
        let sr = RELAY_VOICE_SAMPLE_RATE_HZ;
        let samples: Vec<f32> = (0..RELAY_VOICE_BLOCK_SAMPLES)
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
    fn e2ee_binary_relay_fallback_delivers_audio_when_udp_is_blocked_by_symmetric_nat() {
        let a = P2pMediaSession::start().expect("p2p A");
        let b = P2pMediaSession::start().expect("p2p B");

        // Register each other with unreachable dummy UDP addresses (simulating Symmetric NAT / CGNAT block)
        assert!(a.register_peer("u_b", Some("192.0.2.1:55555"), None, &b.public_key_hex));
        assert!(b.register_peer("u_a", Some("192.0.2.2:55556"), None, &a.public_key_hex));
        // Idempotent re-register with same key returns false
        assert!(!a.register_peer("u_b", Some("192.0.2.1:55555"), None, &b.public_key_hex));

        // Capture zero-hop decoded audio on peer B
        let rx_samples = Arc::new(Mutex::new(Vec::<(String, u32, usize)>::new()));
        let rx_sink_cap = Arc::clone(&rx_samples);
        b.set_audio_rx_sink(Some(Arc::new(move |uid: &str, sr: u32, pcm: &[f32]| {
            if let Ok(mut g) = rx_sink_cap.lock() {
                g.push((uid.to_owned(), sr, pcm.len()));
            }
        })));

        // Wire mock zero-knowledge server relay (rewrites to_uid -> verified from_uid, zero decryption!)
        let b_recv = Arc::clone(&b);
        a.set_relay_context(
            "call_cgnat_1".to_owned(),
            Some(Arc::new(move |wire: Vec<u8>| {
                let (to_uid, cid, e2ee_payload) =
                    parse_e2ee_relay_frame(&wire).expect("valid relay wire");
                assert_eq!(to_uid, "u_b");
                assert_eq!(cid, "call_cgnat_1");
                let forwarded =
                    build_e2ee_relay_frame("u_a", cid, e2ee_payload).expect("rewrite header");
                b_recv.ingest_relayed_frame(&forwarded);
            })),
        );
        b.set_relay_context("call_cgnat_1".to_owned(), None);

        // Simulate grace period elapsed with zero direct UDP replies (Symmetric NAT)
        if let Ok(mut g) = a.peers_tx.write() {
            if let Some(p) = g.get_mut("u_b") {
                p.registered_at = Instant::now() - Duration::from_secs(3);
            }
        }
        assert_eq!(a.peer_transport_status("u_b"), PeerTransportStatus::RelayedE2ee);

        // Feed 25 ms of 48 kHz mono audio (1200 samples -> 600 @ 24 kHz -> emits a 480-sample ADPCM block)
        let mic_48k: Vec<f32> = (0..1_200)
            .map(|i| 0.4 * (2.0 * std::f32::consts::PI * 300.0 * (i as f32 / 48_000.0)).sin())
            .collect();
        a.send_audio_hifi(48_000, 24, &mic_48k);

        let received = rx_samples.lock().expect("rx lock");
        assert!(
            !received.is_empty(),
            "peer B must receive decoded E2EE relayed audio when UDP is blocked"
        );
        assert_eq!(received[0].0, "u_a");
        assert_eq!(received[0].1, RELAY_VOICE_SAMPLE_RATE_HZ);
        assert_eq!(received[0].2, RELAY_VOICE_BLOCK_SAMPLES);
        assert!(
            b.has_connected_peer("u_a"),
            "peer B should mark peer A connected via E2EE relay"
        );
        assert_eq!(b.peer_transport_status("u_a"), PeerTransportStatus::RelayedE2ee);

        a.stop();
        b.stop();
    }
}
