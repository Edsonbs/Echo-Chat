//! Direct Peer-to-Peer (P2P) UDP Media Transport with RFC 5389 STUN NAT traversal,
//! UDP Hole Punching, and End-to-End Encryption (**X25519 ECDH + ChaCha20-Poly1305 AEAD**).
//!
//! Zero audio, webcam, or screen-share bytes EVER pass through the signaling server!

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use rand::rngs::OsRng;
use rand::RngCore;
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
/// P2P opt-in screen-share watch toggle (`[1]` = start watching, `[0]` = stop watching to save bandwidth).
pub const PKT_SCREEN_WATCH: u8 = 0x08;

/// Maximum unencrypted chunk payload per UDP datagram (safe below standard 1472-byte MTU).
const MAX_VIDEO_CHUNK_BYTES: usize = 1_340;
/// Maximum unencrypted audio bytes per UDP datagram (strictly MTU-safe).
const MAX_AUDIO_DATAGRAM_BYTES: usize = 1_260;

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
}

struct PeerCryptoState {
    user_id: String,
    cipher: ChaCha20Poly1305,
    candidate_addrs: Vec<SocketAddr>,
    verified_addr: Option<SocketAddr>,
    webcam_reassembly: FrameReassembler,
    screen_reassembly: FrameReassembler,
    preview_reassembly: FrameReassembler,
}

#[derive(Default)]
struct FrameReassembler {
    active_frame_id: u32,
    total_chunks: u16,
    chunks: HashMap<u16, Vec<u8>>,
}

impl FrameReassembler {
    fn push_chunk(&mut self, frame_id: u32, chunk_idx: u16, total: u16, data: &[u8]) -> Option<Vec<u8>> {
        if total == 0 || total > 3_072 || chunk_idx >= total {
            return None;
        }
        if frame_id != self.active_frame_id {
            self.active_frame_id = frame_id;
            self.total_chunks = total;
            self.chunks.clear();
        }
        self.chunks.insert(chunk_idx, data.to_vec());
        if self.chunks.len() == usize::from(self.total_chunks) {
            let mut full = Vec::new();
            for i in 0..self.total_chunks {
                if let Some(part) = self.chunks.get(&i) {
                    full.extend_from_slice(part);
                } else {
                    return None;
                }
            }
            self.chunks.clear();
            Some(full)
        } else {
            None
        }
    }
}

/// Active direct P2P UDP media transport session for a voice/video/screen-share call.
pub struct P2pMediaSession {
    socket: Arc<UdpSocket>,
    local_secret: StaticSecret,
    /// Ephemeral X25519 public key (64 hex chars) to send via server signaling.
    pub public_key_hex: String,
    /// STUN-discovered public NAT `ip:port`, if reachable.
    pub public_addr: Option<String>,
    /// Local LAN `ip:port` for ultra-low-latency direct LAN peering.
    pub local_addr: Option<String>,
    peers: Arc<Mutex<HashMap<String, PeerCryptoState>>>,
    /// Remote peer user IDs currently watching OUR local screen share (only these receive video + 640 kbps audio!).
    screen_watchers: Arc<Mutex<HashSet<String>>>,
    /// Remote broadcaster user IDs whose screen share WE are currently watching (re-synced via keepalive).
    watching_broadcasters: Arc<Mutex<HashSet<String>>>,
    incoming: Arc<Mutex<Vec<P2pIncomingMedia>>>,
    running: Arc<AtomicBool>,
    nonce_counter: AtomicU64,
    frame_counter: AtomicU64,
}

impl P2pMediaSession {
    /// Binds an ephemeral local UDP socket, runs a fast STUN discovery probe (non-fatal if offline),
    /// generates an ephemeral X25519 keypair, and starts the background P2P receiver thread.
    ///
    /// # Errors
    ///
    /// Returns an error if binding a local UDP socket fails.
    pub fn start() -> Result<Arc<Self>, String> {
        let socket = UdpSocket::bind("0.0.0.0:0")
            .map_err(|e| format!("No se pudo abrir socket UDP P2P: {e}"))?;
        let _ = socket.set_read_timeout(Some(Duration::from_millis(40)));
        let bound_port = socket.local_addr().map(|a| a.port()).unwrap_or(0);

        let local_ip = discover_local_lan_ip().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let local_addr = Some(SocketAddr::new(local_ip, bound_port).to_string());
        let public_addr = discover_stun_public_addr(&socket).map(|a| a.to_string());

        let local_secret = StaticSecret::random_from_rng(OsRng);
        let public_key = PublicKey::from(&local_secret);
        let public_key_hex = hex::encode(public_key.as_bytes());

        info!(
            local = ?local_addr,
            public = ?public_addr,
            "Initialized direct E2EE P2P UDP media transport"
        );

        let session = Arc::new(Self {
            socket: Arc::new(socket),
            local_secret,
            public_key_hex,
            public_addr,
            local_addr,
            peers: Arc::new(Mutex::new(HashMap::new())),
            screen_watchers: Arc::new(Mutex::new(HashSet::new())),
            watching_broadcasters: Arc::new(Mutex::new(HashSet::new())),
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

        Ok(session)
    }

    /// Registers or updates a remote peer's verified STUN/LAN endpoints and X25519 public key,
    /// immediately deriving their ChaCha20-Poly1305 AEAD key and sending UDP hole-punch packets.
    pub fn register_peer(
        &self,
        user_id: &str,
        public_addr: Option<&str>,
        local_addr: Option<&str>,
        remote_pubkey_hex: &str,
    ) {
        let Ok(raw_pub) = hex::decode(remote_pubkey_hex.trim()) else {
            return;
        };
        let Ok(pub_bytes): Result<[u8; 32], _> = raw_pub.try_into() else {
            return;
        };
        let remote_pub = PublicKey::from(pub_bytes);
        let shared = self.local_secret.diffie_hellman(&remote_pub);
        let Ok(cipher) = ChaCha20Poly1305::new_from_slice(shared.as_bytes()) else {
            return;
        };

        let mut candidates = Vec::new();
        if let Some(addr_str) = local_addr {
            if let Ok(sa) = addr_str.parse::<SocketAddr>() {
                candidates.push(sa);
            }
        }
        if let Some(addr_str) = public_addr {
            if let Ok(sa) = addr_str.parse::<SocketAddr>() {
                if !candidates.contains(&sa) {
                    candidates.push(sa);
                }
            }
        }

        if let Ok(mut guard) = self.peers.lock() {
            guard.insert(
                user_id.to_owned(),
                PeerCryptoState {
                    user_id: user_id.to_owned(),
                    cipher,
                    candidate_addrs: candidates,
                    verified_addr: None,
                    webcam_reassembly: FrameReassembler::default(),
                    screen_reassembly: FrameReassembler::default(),
                    preview_reassembly: FrameReassembler::default(),
                },
            );
        }

        // Send immediate UDP hole-punch keepalives to open NAT pinholes
        self.broadcast_encrypted(PKT_KEEPALIVE, b"echo-punch");
    }

    /// Removes a peer who hung up from the P2P mesh.
    pub fn remove_peer(&self, user_id: &str) {
        if let Ok(mut guard) = self.peers.lock() {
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

    /// Clears all local screen-share watchers (e.g. when stopping local screen sharing).
    pub fn clear_screen_watchers(&self) {
        if let Ok(mut w) = self.screen_watchers.lock() {
            w.clear();
        }
    }

    /// Tells `broadcaster_id` whether we want to receive their live screen-share video & 640 kbps audio.
    pub fn set_watching_remote_screen(&self, broadcaster_id: &str, watching: bool) {
        if let Ok(mut wb) = self.watching_broadcasters.lock() {
            if watching {
                wb.insert(broadcaster_id.to_owned());
            } else {
                wb.remove(broadcaster_id);
            }
        }
        let flag = [u8::from(watching)];
        // Send twice for immediate UDP reliability (the 2s keepalive also re-syncs watched streams).
        self.send_encrypted_to_one(broadcaster_id, PKT_SCREEN_WATCH, &flag);
        self.send_encrypted_to_one(broadcaster_id, PKT_SCREEN_WATCH, &flag);
    }

    /// Encrypts and sends a universal ~640 kbps spatial screen-share audio packet ONLY to peers
    /// who are actively watching our screen share.
    pub fn send_screen_audio(&self, packet: &[u8]) {
        if packet.is_empty() || packet.len() > MAX_VIDEO_CHUNK_BYTES {
            return;
        }
        let watchers = match self.screen_watchers.lock() {
            Ok(g) if !g.is_empty() => g.clone(),
            _ => return,
        };
        self.send_encrypted_filtered(PKT_SCREEN_AUDIO, packet, Some(&watchers));
    }

    /// Broadcasts a lightweight screen-share preview JPEG thumbnail to ALL connected peers
    /// so they can see a blurred preview before deciding whether to click the Eye button.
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
            if idx % 16 == 15 {
                std::thread::yield_now();
            }
        }
    }

    /// Encrypts and sends mono studio Hi-Fi PCM audio at the exact chosen `sample_rate_hz`
    /// (`44100`, `48000`, `96000`, `192000`) and `bit_depth` (`8`, `16`, `24`, `32`) directly P2P.
    /// Automatically chunks into MTU-safe UDP datagrams so zero fragmentation or drops occur.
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

        for chunk in samples.chunks(max_samples_per_pkt) {
            let mut payload = Vec::with_capacity(5 + chunk.len() * bytes_per_sample);
            payload.extend_from_slice(&sample_rate_hz.to_le_bytes());
            payload.push(bits);

            match bits {
                8 => {
                    for &s in chunk {
                        #[allow(clippy::cast_possible_truncation)]
                        let q = (s.clamp(-1.0, 1.0) * 127.0).round() as i8;
                        payload.push(q.to_le_bytes()[0]);
                    }
                }
                16 => {
                    for &s in chunk {
                        #[allow(clippy::cast_possible_truncation)]
                        let q = (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
                        payload.extend_from_slice(&q.to_le_bytes());
                    }
                }
                24 => {
                    for &s in chunk {
                        #[allow(clippy::cast_possible_truncation)]
                        let q = (f64::from(s.clamp(-1.0, 1.0)) * 8_388_607.0).round() as i32;
                        let b = q.to_le_bytes();
                        payload.push(b[0]);
                        payload.push(b[1]);
                        payload.push(b[2]);
                    }
                }
                _ => {
                    for &s in chunk {
                        payload.extend_from_slice(&s.clamp(-1.0, 1.0).to_le_bytes());
                    }
                }
            }

            self.broadcast_encrypted(PKT_AUDIO_HIFI, &payload);
        }
    }

    /// Backwards-compatible wrapper sending 48 kHz / 16-bit PCM audio.
    pub fn send_audio_pcm(&self, samples: &[f32]) {
        self.send_audio_hifi(48_000, 16, samples);
    }

    /// Returns `true` if at least one remote peer is currently registered in this P2P call.
    #[must_use]
    pub fn has_peers(&self) -> bool {
        self.peers.lock().is_ok_and(|g| !g.is_empty())
    }

    /// Splits a hardware-coded (AV1/HEVC/H.264) or webcam JPEG video frame into encrypted MTU-safe UDP chunks.
    ///
    /// For screen shares (`is_screen == true`), packets are transmitted **strictly to peers who opted in**
    /// via `PKT_SCREEN_WATCH`, consuming zero upload bandwidth when nobody is actively watching.
    pub fn send_video_jpeg(&self, is_screen: bool, frame_bytes: &[u8]) {
        if frame_bytes.is_empty() || frame_bytes.len() > 3_500_000 || !self.has_peers() {
            return;
        }
        let target_filter = if is_screen {
            let watchers = match self.screen_watchers.lock() {
                Ok(g) if !g.is_empty() => g.clone(),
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
            self.send_encrypted_filtered(kind, &payload, target_filter.as_ref());
            // Gentle pacing on large multi-hundred-chunk frames so OS UDP buffers never overflow
            if idx % 32 == 31 {
                std::thread::yield_now();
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

    /// Stops the background receiver thread and closes P2P media transport.
    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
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

        let Ok(guard) = self.peers.lock() else {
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

    fn receive_loop(&self) {
        let mut buf = vec![0_u8; 2_048];
        let mut last_punch = Instant::now();

        while self.running.load(Ordering::Relaxed) {
            if last_punch.elapsed() >= Duration::from_secs(2) {
                self.broadcast_encrypted(PKT_KEEPALIVE, b"echo-ka");
                // Re-confirm active watch subscriptions every 2s so UDP loss can never desync watch state
                if let Ok(wb) = self.watching_broadcasters.lock() {
                    let list: Vec<String> = wb.iter().cloned().collect();
                    drop(wb);
                    for broadcaster_id in list {
                        self.send_encrypted_to_one(&broadcaster_id, PKT_SCREEN_WATCH, &[1]);
                    }
                }
                last_punch = Instant::now();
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

            if let Ok(mut peers) = self.peers.lock() {
                for peer in peers.values_mut() {
                    if let Ok(plain) = peer.cipher.decrypt(nonce, ciphertext) {
                        peer.verified_addr = Some(src_addr);
                        if plain.is_empty() {
                            break;
                        }
                        match plain[0] {
                            PKT_AUDIO_PCM => {
                                let pcm_bytes = &plain[1..];
                                let mut samples = Vec::with_capacity(pcm_bytes.len() / 2);
                                for chunk in pcm_bytes.chunks_exact(2) {
                                    let val = i16::from_le_bytes([chunk[0], chunk[1]]);
                                    samples.push(f32::from(val) / 32_767.0);
                                }
                                decoded_event = Some(P2pIncomingMedia::AudioPcm {
                                    user_id: peer.user_id.clone(),
                                    sample_rate_hz: 16_000,
                                    samples,
                                });
                            }
                            PKT_AUDIO_HIFI if plain.len() > 6 => {
                                let sample_rate_hz = u32::from_le_bytes([
                                    plain[1], plain[2], plain[3], plain[4],
                                ])
                                .clamp(8_000, 192_000);
                                let bits = plain[5];
                                let pcm_bytes = &plain[6..];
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
                                    _ => {}
                                }
                                if !samples.is_empty() {
                                    decoded_event = Some(P2pIncomingMedia::AudioPcm {
                                        user_id: peer.user_id.clone(),
                                        sample_rate_hz,
                                        samples,
                                    });
                                }
                            }
                            PKT_SCREEN_AUDIO if plain.len() > 8 => {
                                decoded_event = Some(P2pIncomingMedia::ScreenAudio {
                                    user_id: peer.user_id.clone(),
                                    packet: plain[1..].to_vec(),
                                });
                            }
                            PKT_SCREEN_WATCH if plain.len() >= 2 => {
                                let watching = plain[1] != 0;
                                let changed = if let Ok(mut w) = self.screen_watchers.lock() {
                                    if watching {
                                        w.insert(peer.user_id.clone())
                                    } else {
                                        w.remove(&peer.user_id)
                                    }
                                } else {
                                    false
                                };
                                if changed {
                                    info!(
                                        peer = %peer.user_id,
                                        watching,
                                        "Remote peer screen-share watch subscription updated"
                                    );
                                    decoded_event = Some(P2pIncomingMedia::ScreenWatchChanged {
                                        user_id: peer.user_id.clone(),
                                        watching,
                                    });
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
                                let reassembler = match pkt_kind {
                                    PKT_SCREEN_CHUNK => &mut peer.screen_reassembly,
                                    PKT_SCREEN_PREVIEW => &mut peer.preview_reassembly,
                                    _ => &mut peer.webcam_reassembly,
                                };
                                if let Some(jpeg) =
                                    reassembler.push_chunk(frame_id, chunk_idx, total, chunk_data)
                                {
                                    decoded_event = Some(match pkt_kind {
                                        PKT_SCREEN_CHUNK => P2pIncomingMedia::ScreenFrame {
                                            user_id: peer.user_id.clone(),
                                            jpeg_bytes: jpeg,
                                        },
                                        PKT_SCREEN_PREVIEW => P2pIncomingMedia::ScreenPreview {
                                            user_id: peer.user_id.clone(),
                                            jpeg_bytes: jpeg,
                                        },
                                        _ => P2pIncomingMedia::WebcamFrame {
                                            user_id: peer.user_id.clone(),
                                            jpeg_bytes: jpeg,
                                        },
                                    });
                                }
                            }
                            PKT_KEEPALIVE => {
                                debug!(peer = %peer.user_id, from = %src_addr, "P2P NAT pinhole verified");
                            }
                            _ => {}
                        }
                        break;
                    }
                }
            }

            if let Some(ev) = decoded_event {
                if let Ok(mut q) = self.incoming.lock() {
                    if q.len() < 320 {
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

/// Pure-Rust RFC 5389 STUN Binding Request to discover the client's public NAT `ip:port`
/// on the exact UDP socket used for direct P2P hole punching.
fn discover_stun_public_addr(socket: &UdpSocket) -> Option<SocketAddr> {
    let stun_servers = ["stun.cloudflare.com:3478", "stun.l.google.com:19302"];
    let mut tx_id = [0_u8; 12];
    OsRng.fill_bytes(&mut tx_id);

    // RFC 5389 header: Type=0x0001 (Binding Request), Length=0, Magic Cookie=0x2112A442, TxID(12)
    let mut req = [0_u8; 20];
    req[0] = 0x00;
    req[1] = 0x01;
    req[4] = 0x21;
    req[5] = 0x12;
    req[6] = 0xA4;
    req[7] = 0x42;
    req[8..20].copy_from_slice(&tx_id);

    let prev_timeout = socket.read_timeout().ok().flatten();
    let _ = socket.set_read_timeout(Some(Duration::from_millis(650)));

    let mut resp = [0_u8; 256];
    let mut found = None;

    for server in stun_servers {
        if socket.send_to(&req, server).is_err() {
            continue;
        }
        if let Ok((n, _)) = socket.recv_from(&mut resp) {
            if n >= 20 && resp[0] == 0x01 && resp[1] == 0x01 && resp[8..20] == tx_id {
                if let Some(sa) = parse_stun_xor_mapped_address(&resp[20..n]) {
                    found = Some(sa);
                    break;
                }
            }
        }
    }

    let _ = socket.set_read_timeout(prev_timeout);
    found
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
        // 0x0020 = XOR-MAPPED-ADDRESS (IPv4 family = 0x01)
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
