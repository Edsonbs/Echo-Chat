//! Resilient auto-reconnecting real-time WebSocket client (`wss://` / `ws://`)
//! delivering instant chat messages, friend notifications, call ringing, and P2P signaling.
//!
//! Hardened for Cloudflare Tunnel & residential NAT reliability:
//! - 10 s connect timeout with rapid backoff (`1s -> 2s -> 3s`)
//! - Strictly waits for server `WsPacket::Authenticated` before emitting `Connected` or draining writes
//! - 12 s JSON `Ping` heartbeat + native `Ping -> Pong` reply + strict 26 s RX activity watchdog
//!   that kills silent half-open zombie TCP sockets automatically
//! - 15 s zero-drop retry slot so a `CallInvite`/`CallAccept`/`P2pOffer` popped right as a socket
//!   drops is flushed immediately after reconnect instead of vanishing into the void.

use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, warn};

use crate::protocol::WsPacket;

/// Bounded queue capacity for outgoing binary E2EE voice relay frames (drops oldest/excess on congestion
/// so JSON signaling/chat frames are NEVER delayed or blocked by audio!).
const WS_BINARY_OUT_CAP: usize = 64;

/// Zero-hop callback invoked directly on `echo-ws-client` when a binary E2EE relay frame arrives.
pub type BinaryRxSink = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// Connect timeout so a half-dead route never stalls reconnects for 60+ seconds.
const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum wait for server `WsPacket::Authenticated` confirmation after sending `Auth`.
const WS_AUTH_ACK_TIMEOUT: Duration = Duration::from_secs(6);
/// Heartbeat cadence (well below Cloudflare Tunnel's 100 s idle timeout & server's 35 s watchdog).
const WS_PING_INTERVAL: Duration = Duration::from_secs(12);
/// If ZERO server frames/Pongs arrive for 26 s (>2 missed heartbeats), force-close zombie socket!
const WS_ZOMBIE_RX_TIMEOUT: Duration = Duration::from_secs(26);
/// Maximum age for retrying an outgoing signaling packet interrupted mid-write by a disconnect.
const WS_PENDING_RETRY_MAX_AGE: Duration = Duration::from_secs(15);

/// Events emitted by the background WebSocket client to the UI layer.
#[derive(Debug, Clone)]
pub enum WsClientEvent {
    /// Connected and authenticated to the server.
    Connected,
    /// Disconnected (automatically retrying in background).
    Disconnected(String),
    /// Real-time packet received from `echo-server`.
    Packet(WsPacket),
}

/// Handle to send outgoing WebSocket signaling & E2EE binary relay frames and poll incoming events.
#[derive(Clone)]
pub struct WsConnectionHandle {
    out_tx: mpsc::UnboundedSender<(WsPacket, Instant)>,
    bin_out_tx: mpsc::Sender<Vec<u8>>,
    binary_rx_sink: Arc<RwLock<Option<BinaryRxSink>>>,
    in_queue: Arc<Mutex<Vec<WsClientEvent>>>,
    stop_tx: Arc<Mutex<Option<mpsc::Sender<()>>>>,
}

impl std::fmt::Debug for WsConnectionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WsConnectionHandle").finish_non_exhaustive()
    }
}

impl WsConnectionHandle {
    /// Connects asynchronously to `ws_url` using `token` and auto-reconnects if dropped.
    #[must_use]
    pub fn spawn(ws_url: String, token: String) -> Self {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<(WsPacket, Instant)>();
        let (bin_out_tx, mut bin_out_rx) = mpsc::channel::<Vec<u8>>(WS_BINARY_OUT_CAP);
        let binary_rx_sink: Arc<RwLock<Option<BinaryRxSink>>> = Arc::new(RwLock::new(None));
        let bin_sink_clone = Arc::clone(&binary_rx_sink);
        let in_queue = Arc::new(Mutex::new(Vec::new()));
        let queue_clone = Arc::clone(&in_queue);
        let (stop_tx, mut stop_rx) = mpsc::channel::<()>(1);

        let _ = std::thread::Builder::new()
            .name("echo-ws-client".to_owned())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async move {
                    let mut retry_delay_secs = 1_u64;
                    let mut pending_out: Option<(String, Instant)> = None;

                    loop {
                        if stop_rx.try_recv().is_ok() {
                            break;
                        }

                        // Discard stale pending write if offline too long
                        if let Some((_, queued_at)) = &pending_out {
                            if queued_at.elapsed() > WS_PENDING_RETRY_MAX_AGE {
                                pending_out = None;
                            }
                        }

                        let connect_res = tokio::time::timeout(
                            WS_CONNECT_TIMEOUT,
                            tokio_tungstenite::connect_async(&ws_url),
                        )
                        .await;

                        match connect_res {
                            Ok(Ok((ws_stream, _))) => {
                                let (mut write, mut read) = ws_stream.split();

                                // 1. Send Auth frame immediately
                                let auth_pkt = WsPacket::Auth {
                                    token: token.clone(),
                                };
                                let Ok(auth_json) = serde_json::to_string(&auth_pkt) else {
                                    break;
                                };
                                if write.send(Message::Text(auth_json)).await.is_err() {
                                    push_event(
                                        &queue_clone,
                                        WsClientEvent::Disconnected(
                                            "Error enviando autenticación WS...".to_owned(),
                                        ),
                                    );
                                    tokio::select! {
                                        _ = stop_rx.recv() => break,
                                        () = tokio::time::sleep(Duration::from_secs(retry_delay_secs)) => {}
                                    }
                                    retry_delay_secs = (retry_delay_secs + 1).min(3);
                                    continue;
                                }

                                // 2. Wait strictly for server `WsPacket::Authenticated` confirmation
                                //    (prevents sending CallInvite into an unauthenticated/dying socket!)
                                let mut buffered_early = Vec::new();
                                let authed = tokio::time::timeout(WS_AUTH_ACK_TIMEOUT, async {
                                    while let Some(msg_res) = read.next().await {
                                        match msg_res {
                                            Ok(Message::Text(txt)) => {
                                                if let Ok(pkt) = serde_json::from_str::<WsPacket>(&txt)
                                                {
                                                    let is_ack = matches!(
                                                        pkt,
                                                        WsPacket::Authenticated { .. }
                                                    );
                                                    buffered_early.push(pkt);
                                                    if is_ack {
                                                        return true;
                                                    }
                                                }
                                            }
                                            Ok(Message::Ping(p)) => {
                                                let _ = write.send(Message::Pong(p)).await;
                                            }
                                            Ok(Message::Close(_)) | Err(_) => return false,
                                            _ => {}
                                        }
                                    }
                                    false
                                })
                                .await
                                .unwrap_or(false);

                                if !authed {
                                    warn!("WebSocket did not receive Authenticated ACK within timeout; reconnecting");
                                    push_event(
                                        &queue_clone,
                                        WsClientEvent::Disconnected("Reconectando...".to_owned()),
                                    );
                                    tokio::select! {
                                        _ = stop_rx.recv() => break,
                                        () = tokio::time::sleep(Duration::from_secs(retry_delay_secs)) => {}
                                    }
                                    retry_delay_secs = (retry_delay_secs + 1).min(3);
                                    continue;
                                }

                                retry_delay_secs = 1;
                                push_event(&queue_clone, WsClientEvent::Connected);
                                for early_pkt in buffered_early {
                                    push_event(&queue_clone, WsClientEvent::Packet(early_pkt));
                                }

                                // 3. Flush any in-flight packet whose previous write failed on drop
                                let mut flush_ok = true;
                                if let Some((payload, queued_at)) = pending_out.take() {
                                    if queued_at.elapsed() <= WS_PENDING_RETRY_MAX_AGE
                                        && write.send(Message::Text(payload.clone())).await.is_err()
                                    {
                                        pending_out = Some((payload, queued_at));
                                        flush_ok = false;
                                    }
                                }

                                if flush_ok {
                                    let mut last_rx_at = Instant::now();
                                    let mut ping_interval = tokio::time::interval(WS_PING_INTERVAL);
                                    ping_interval
                                        .set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                                    // Consume immediate first tick
                                    let _ = ping_interval.tick().await;

                                    loop {
                                        tokio::select! {
                                            _ = stop_rx.recv() => {
                                                let _ = write.close().await;
                                                return;
                                            }
                                            _ = ping_interval.tick() => {
                                                if last_rx_at.elapsed() >= WS_ZOMBIE_RX_TIMEOUT {
                                                    warn!("WebSocket Pong watchdog expired ({}s silent); resetting zombie socket", last_rx_at.elapsed().as_secs());
                                                    break;
                                                }
                                                if let Ok(j) = serde_json::to_string(&WsPacket::Ping) {
                                                    if write.send(Message::Text(j)).await.is_err() {
                                                        break;
                                                    }
                                                }
                                            }
                                            maybe_out = out_rx.recv() => {
                                                let Some((pkt, queued_at)) = maybe_out else { return; };
                                                if queued_at.elapsed() > WS_PENDING_RETRY_MAX_AGE {
                                                    continue;
                                                }
                                                if let Ok(j) = serde_json::to_string(&pkt) {
                                                    if write.send(Message::Text(j.clone())).await.is_err() {
                                                        pending_out = Some((j, queued_at));
                                                        break;
                                                    }
                                                }
                                            }
                                            maybe_bin = bin_out_rx.recv() => {
                                                let Some(bytes) = maybe_bin else { return; };
                                                if write.send(Message::Binary(bytes)).await.is_err() {
                                                    break;
                                                }
                                            }
                                            maybe_in = read.next() => {
                                                match maybe_in {
                                                    Some(Ok(Message::Text(txt))) => {
                                                        last_rx_at = Instant::now();
                                                        if let Ok(pkt) = serde_json::from_str::<WsPacket>(&txt) {
                                                            push_event(&queue_clone, WsClientEvent::Packet(pkt));
                                                        }
                                                    }
                                                    Some(Ok(Message::Binary(bytes))) => {
                                                        last_rx_at = Instant::now();
                                                        if let Ok(g) = bin_sink_clone.read() {
                                                            if let Some(ref sink) = *g {
                                                                sink(&bytes);
                                                            }
                                                        }
                                                    }
                                                    Some(Ok(Message::Ping(payload))) => {
                                                        last_rx_at = Instant::now();
                                                        if write.send(Message::Pong(payload)).await.is_err() {
                                                            break;
                                                        }
                                                    }
                                                    Some(Ok(Message::Pong(_))) => {
                                                        last_rx_at = Instant::now();
                                                    }
                                                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                                                        break;
                                                    }
                                                    _ => {
                                                        last_rx_at = Instant::now();
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }

                                push_event(
                                    &queue_clone,
                                    WsClientEvent::Disconnected("Reconectando...".to_owned()),
                                );
                            }
                            Ok(Err(err)) => {
                                debug!(error = %err, "WebSocket connect attempt failed; retrying");
                                push_event(
                                    &queue_clone,
                                    WsClientEvent::Disconnected(format!("Sin conexión WS: {err}")),
                                );
                            }
                            Err(_) => {
                                debug!("WebSocket connect timed out after 10s; retrying");
                                push_event(
                                    &queue_clone,
                                    WsClientEvent::Disconnected(
                                        "Tiempo de conexión agotado; reconectando...".to_owned(),
                                    ),
                                );
                            }
                        }

                        tokio::select! {
                            _ = stop_rx.recv() => break,
                            () = tokio::time::sleep(Duration::from_secs(retry_delay_secs)) => {}
                        }
                        retry_delay_secs = (retry_delay_secs + 1).min(3);
                    }
                });
            });

        Self {
            out_tx,
            bin_out_tx,
            binary_rx_sink,
            in_queue,
            stop_tx: Arc::new(Mutex::new(Some(stop_tx))),
        }
    }

    /// Sends a [`WsPacket`] over the live WebSocket connection.
    pub fn send(&self, packet: WsPacket) {
        if self.out_tx.send((packet, Instant::now())).is_err() {
            warn!("Attempted to send WS packet after channel closed");
        }
    }

    /// Enqueues an opaque zero-knowledge E2EE binary relay frame without blocking the audio thread.
    pub fn send_binary(&self, payload: Vec<u8>) {
        let _ = self.bin_out_tx.try_send(payload);
    }

    /// Registers or clears the zero-hop callback for incoming binary E2EE relay frames.
    pub fn set_binary_rx_sink(&self, sink: Option<BinaryRxSink>) {
        if let Ok(mut g) = self.binary_rx_sink.write() {
            *g = sink;
        }
    }

    /// Drains all buffered incoming [`WsClientEvent`]s without blocking the UI thread.
    #[must_use]
    pub fn drain_events(&self) -> Vec<WsClientEvent> {
        let Ok(mut guard) = self.in_queue.lock() else {
            return Vec::new();
        };
        std::mem::take(&mut *guard)
    }

    /// Shuts down the background WebSocket task (e.g. on Logout).
    pub fn disconnect(&self) {
        if let Ok(mut guard) = self.stop_tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.try_send(());
            }
        }
    }
}

fn push_event(queue: &Arc<Mutex<Vec<WsClientEvent>>>, event: WsClientEvent) {
    if let Ok(mut guard) = queue.lock() {
        guard.push(event);
    }
}
