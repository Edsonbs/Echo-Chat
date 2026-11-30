//! Resilient auto-reconnecting real-time WebSocket client (`wss://` / `ws://`)
//! delivering instant chat messages, friend notifications, call ringing, and P2P signaling.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, warn};

use crate::protocol::WsPacket;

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

/// Handle to send outgoing WebSocket signaling frames and poll incoming events.
#[derive(Debug, Clone)]
pub struct WsConnectionHandle {
    out_tx: mpsc::UnboundedSender<WsPacket>,
    in_queue: Arc<Mutex<Vec<WsClientEvent>>>,
    stop_tx: Arc<Mutex<Option<mpsc::Sender<()>>>>,
}

impl WsConnectionHandle {
    /// Connects asynchronously to `ws_url` using `token` and auto-reconnects if dropped.
    #[must_use]
    pub fn spawn(ws_url: String, token: String) -> Self {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsPacket>();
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
            loop {
                if stop_rx.try_recv().is_ok() {
                    break;
                }

                match tokio_tungstenite::connect_async(&ws_url).await {
                    Ok((ws_stream, _)) => {
                        let (mut write, mut read) = ws_stream.split();
                        // Send Auth frame immediately
                        let auth_pkt = WsPacket::Auth {
                            token: token.clone(),
                        };
                        if let Ok(json) = serde_json::to_string(&auth_pkt) {
                            if write.send(Message::Text(json)).await.is_err() {
                                tokio::time::sleep(Duration::from_secs(3)).await;
                                continue;
                            }
                        }

                        push_event(&queue_clone, WsClientEvent::Connected);
                        let mut ping_interval = tokio::time::interval(Duration::from_secs(25));

                        loop {
                            tokio::select! {
                                _ = stop_rx.recv() => {
                                    let _ = write.close().await;
                                    return;
                                }
                                _ = ping_interval.tick() => {
                                    if let Ok(j) = serde_json::to_string(&WsPacket::Ping) {
                                        if write.send(Message::Text(j)).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                                maybe_out = out_rx.recv() => {
                                    let Some(pkt) = maybe_out else { return; };
                                    if let Ok(j) = serde_json::to_string(&pkt) {
                                        if write.send(Message::Text(j)).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                                maybe_in = read.next() => {
                                    match maybe_in {
                                        Some(Ok(Message::Text(txt))) => {
                                            if let Ok(pkt) = serde_json::from_str::<WsPacket>(&txt) {
                                                push_event(&queue_clone, WsClientEvent::Packet(pkt));
                                            }
                                        }
                                        Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                                            break;
                                        }
                                        _ => {}
                                    }
                                }
                            }
                        }
                        push_event(
                            &queue_clone,
                            WsClientEvent::Disconnected("Reconectando...".to_owned()),
                        );
                    }
                    Err(err) => {
                        debug!(error = %err, "WebSocket connect attempt failed; retrying");
                        push_event(
                            &queue_clone,
                            WsClientEvent::Disconnected(format!("Sin conexión WS: {err}")),
                        );
                    }
                }

                tokio::select! {
                    _ = stop_rx.recv() => break,
                    () = tokio::time::sleep(Duration::from_secs(3)) => {}
                }
            }
                });
            });

        Self {
            out_tx,
            in_queue,
            stop_tx: Arc::new(Mutex::new(Some(stop_tx))),
        }
    }

    /// Sends a [`WsPacket`] over the live WebSocket connection.
    pub fn send(&self, packet: WsPacket) {
        if self.out_tx.send(packet).is_err() {
            warn!("Attempted to send WS packet after channel closed");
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
