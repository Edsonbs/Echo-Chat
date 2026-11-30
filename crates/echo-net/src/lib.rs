//! # `echo-net`
//!
//! Hardened HTTPS/WSS signaling client and direct End-to-End Encrypted P2P UDP media engine
//! (**X25519 + ChaCha20-Poly1305** + RFC 5389 STUN) for **Echo Chat**.

#![forbid(unsafe_code)]

pub mod client;
pub mod p2p;
pub mod protocol;
pub mod ws;

/// Default `ALPN` protocol identifier for Echo transport connections.
pub const ECHO_QUIC_ALPN: &[u8] = b"echo-quic/v1";
