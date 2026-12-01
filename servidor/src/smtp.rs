//! Pure-Rust async SMTP client (SMTPS port 465 + STARTTLS port 587) using `tokio-rustls`
//! and Mozilla `webpki-roots` for delivering 6-digit Echo verification codes.
//!
//! Configured via environment variables:
//! - `ECHO_SMTP_HOST` (e.g. `smtp.gmail.com`, `smtp-relay.brevo.com`, `smtp.office365.com`)
//! - `ECHO_SMTP_PORT` (default `587`; `465` uses implicit TLS, others upgrade via `STARTTLS`)
//! - `ECHO_SMTP_USER`
//! - `ECHO_SMTP_PASS`
//! - `ECHO_SMTP_FROM` (defaults to `ECHO_SMTP_USER`)
//! - `ECHO_SMTP_DEV_CONSOLE=1` (optional local testing mode: prints code to server log when SMTP is unconfigured)

use std::sync::Arc;
use std::time::Duration;

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tracing::{info, warn};

/// Runtime SMTP configuration loaded from environment variables.
#[derive(Debug, Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub from_addr: String,
}

/// Async email dispatcher for registration and login 2FA verification codes.
#[derive(Debug, Clone)]
pub struct EmailSender {
    config: Option<SmtpConfig>,
    dev_console_fallback: bool,
}

impl EmailSender {
    /// Reads SMTP settings from environment variables.
    #[must_use]
    pub fn from_env() -> Self {
        let host = std::env::var("ECHO_SMTP_HOST")
            .unwrap_or_default()
            .trim()
            .to_owned();
        let port = std::env::var("ECHO_SMTP_PORT")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok())
            .unwrap_or(587);
        let username = std::env::var("ECHO_SMTP_USER")
            .unwrap_or_default()
            .trim()
            .to_owned();
        let password = std::env::var("ECHO_SMTP_PASS").unwrap_or_default();
        let from_addr = std::env::var("ECHO_SMTP_FROM")
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| username.clone());
        let dev_console_fallback = std::env::var("ECHO_SMTP_DEV_CONSOLE")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);

        let config = if !host.is_empty() && !username.is_empty() && !password.is_empty() {
            info!(
                smtp_host = %host,
                smtp_port = port,
                from = %from_addr,
                "SMTP configurado correctamente para códigos de verificación por correo"
            );
            Some(SmtpConfig {
                host,
                port,
                username,
                password,
                from_addr,
            })
        } else {
            warn!(
                "ECHO_SMTP_HOST / ECHO_SMTP_USER / ECHO_SMTP_PASS no configurados; \
                 los códigos de verificación por correo no podrán enviarse hasta configurarlos."
            );
            None
        };

        Self {
            config,
            dev_console_fallback,
        }
    }

    /// Sends a 6-digit verification code to `to_email` valid for 10 minutes.
    pub async fn send_verification_code(
        &self,
        to_email: &str,
        display_name: &str,
        code: &str,
        purpose: &str,
    ) -> Result<(), String> {
        let Some(cfg) = self.config.as_ref() else {
            if self.dev_console_fallback {
                warn!(
                    to = %to_email,
                    purpose = %purpose,
                    code = %code,
                    "[ECHO_SMTP_DEV_CONSOLE] Código de verificación generado (expira en 10 min)"
                );
                return Ok(());
            }
            return Err(
                "El servidor todavía no tiene configurado el envío de correos (ECHO_SMTP_HOST / USER / PASS)."
                    .to_owned(),
            );
        };

        let subject = if purpose == "register" {
            "Echo — Verifica tu nueva cuenta"
        } else {
            "Echo — Código de inicio de sesión"
        };
        let action_line = if purpose == "register" {
            "Introduce este código en Echo para confirmar tu correo electrónico y activar tu cuenta:"
        } else {
            "Hemos recibido un intento de inicio de sesión en tu cuenta de Echo. Introduce este código para continuar:"
        };
        let safe_name = sanitize_header_value(display_name);
        let safe_to = sanitize_header_value(to_email);
        let spaced_code = if code.len() == 6 {
            format!("{} {}", &code[..3], &code[3..])
        } else {
            code.to_owned()
        };

        let mime_body = format!(
            "From: Echo <{from}>\r\n\
             To: {safe_to}\r\n\
             Subject: =?UTF-8?B?{subj_b64}?=\r\n\
             MIME-Version: 1.0\r\n\
             Content-Type: text/html; charset=UTF-8\r\n\
             Content-Transfer-Encoding: 8bit\r\n\
             \r\n\
             <!DOCTYPE html>\r\n\
             <html lang=\"es\"><body style=\"margin:0;padding:24px;background:#0e0f14;color:#eef1f8;font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;\">\r\n\
             <div style=\"max-width:460px;margin:0 auto;background:#161822;border:1px solid #2b2f42;border-radius:18px;padding:28px;\">\r\n\
             <div style=\"font-size:20px;font-weight:700;letter-spacing:0.3px;color:#ffffff;margin-bottom:12px;\">Echo</div>\r\n\
             <p style=\"font-size:14px;line-height:1.5;color:#cbd2e6;margin:0 0 12px;\">Hola {safe_name},</p>\r\n\
             <p style=\"font-size:14px;line-height:1.5;color:#cbd2e6;margin:0 0 20px;\">{action_line}</p>\r\n\
             <div style=\"background:#0d0f17;border:1px solid #4f6bff;border-radius:14px;padding:18px;text-align:center;font-size:32px;font-weight:700;letter-spacing:6px;color:#ffffff;\">{spaced_code}</div>\r\n\
             <p style=\"font-size:12px;line-height:1.5;color:#8e96b0;margin:20px 0 0;\">Este código caduca en <strong>10 minutos</strong>. Si no solicitaste este acceso, puedes ignorar este correo con seguridad.</p>\r\n\
             </div></body></html>\r\n",
            from = sanitize_header_value(&cfg.from_addr),
            subj_b64 = base64_encode(subject.as_bytes()),
        );

        let send_fut = send_smtp_message(cfg, &safe_to, &mime_body);
        match tokio::time::timeout(Duration::from_secs(15), send_fut).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => {
                warn!(error = %err, host = %cfg.host, "Fallo enviando correo SMTP");
                Err("No se pudo enviar el correo de verificación. Revisa la configuración SMTP del servidor.".to_owned())
            }
            Err(_) => {
                warn!(host = %cfg.host, "Timeout enviando correo SMTP");
                Err("Tiempo de espera agotado al conectar con el servidor de correo.".to_owned())
            }
        }
    }
}

fn build_tls_connector() -> Result<TlsConnector, String> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("tls versions error: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

async fn send_smtp_message(cfg: &SmtpConfig, to_email: &str, mime_body: &str) -> Result<(), String> {
    let addr = format!("{}:{}", cfg.host, cfg.port);
    let tcp = TcpStream::connect(&addr)
        .await
        .map_err(|e| format!("TCP connect {addr}: {e}"))?;

    let connector = build_tls_connector()?;
    let server_name = ServerName::try_from(cfg.host.clone())
        .map_err(|_| format!("Invalid SMTP host TLS name: {}", cfg.host))?;

    if cfg.port == 465 {
        // Implicit SMTPS
        let tls_stream = connector
            .connect(server_name, tcp)
            .await
            .map_err(|e| format!("SMTPS TLS handshake failed: {e}"))?;
        let mut reader = BufReader::new(tls_stream);
        expect_reply(&mut reader, 220).await?;
        send_cmd(&mut reader, "EHLO echo.local", 250).await?;
        authenticate_and_deliver(&mut reader, cfg, to_email, mime_body).await
    } else {
        // Plain greet + STARTTLS upgrade (standard port 587)
        let mut plain_reader = BufReader::new(tcp);
        expect_reply(&mut plain_reader, 220).await?;
        send_cmd(&mut plain_reader, "EHLO echo.local", 250).await?;
        send_cmd(&mut plain_reader, "STARTTLS", 220).await?;
        let raw_tcp = plain_reader.into_inner();
        let tls_stream = connector
            .connect(server_name, raw_tcp)
            .await
            .map_err(|e| format!("STARTTLS handshake failed: {e}"))?;
        let mut tls_reader = BufReader::new(tls_stream);
        send_cmd(&mut tls_reader, "EHLO echo.local", 250).await?;
        authenticate_and_deliver(&mut tls_reader, cfg, to_email, mime_body).await
    }
}

async fn authenticate_and_deliver<S>(
    stream: &mut BufReader<S>,
    cfg: &SmtpConfig,
    to_email: &str,
    mime_body: &str,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    // AUTH LOGIN (broadly supported by Gmail, Outlook, Brevo, Zoho, Resend, Fastmail)
    send_cmd(stream, "AUTH LOGIN", 334).await?;
    send_cmd(stream, &base64_encode(cfg.username.as_bytes()), 334).await?;
    send_cmd(stream, &base64_encode(cfg.password.as_bytes()), 235).await?;

    let from_clean = sanitize_header_value(&cfg.from_addr);
    send_cmd(stream, &format!("MAIL FROM:<{from_clean}>"), 250).await?;
    send_cmd(stream, &format!("RCPT TO:<{to_email}>"), 250).await?;
    send_cmd(stream, "DATA", 354).await?;

    // Dot-stuff lines starting with '.' per RFC 5321
    let mut stuffed = String::with_capacity(mime_body.len() + 32);
    for line in mime_body.split("\r\n") {
        if line.starts_with('.') {
            stuffed.push('.');
        }
        stuffed.push_str(line);
        stuffed.push_str("\r\n");
    }
    stuffed.push_str(".\r\n");

    stream
        .get_mut()
        .write_all(stuffed.as_bytes())
        .await
        .map_err(|e| format!("SMTP write DATA body failed: {e}"))?;
    stream
        .get_mut()
        .flush()
        .await
        .map_err(|e| format!("SMTP flush DATA failed: {e}"))?;
    expect_reply(stream, 250).await?;

    let _ = send_cmd(stream, "QUIT", 221).await;
    Ok(())
}

async fn send_cmd<S>(stream: &mut BufReader<S>, cmd: &str, expected_code: u16) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let wire = format!("{cmd}\r\n");
    stream
        .get_mut()
        .write_all(wire.as_bytes())
        .await
        .map_err(|e| format!("SMTP write error: {e}"))?;
    stream
        .get_mut()
        .flush()
        .await
        .map_err(|e| format!("SMTP flush error: {e}"))?;
    expect_reply(stream, expected_code).await
}

async fn expect_reply<S>(stream: &mut BufReader<S>, expected_code: u16) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut last_line = String::new();
    for _ in 0..64 {
        last_line.clear();
        let n = stream
            .read_line(&mut last_line)
            .await
            .map_err(|e| format!("SMTP read error: {e}"))?;
        if n == 0 {
            return Err("SMTP connection closed unexpectedly".to_owned());
        }
        let bytes = last_line.as_bytes();
        if bytes.len() >= 4 && bytes[3] == b'-' {
            continue;
        }
        let code_str = last_line.get(0..3).unwrap_or("");
        let code = code_str.parse::<u16>().unwrap_or(0);
        if code == expected_code || (expected_code == 250 && code == 251) {
            return Ok(());
        }
        return Err(format!(
            "SMTP unexpected reply (expected {expected_code}): {}",
            last_line.trim()
        ));
    }
    Err("SMTP reply exceeded max continuation lines".to_owned())
}

fn sanitize_header_value(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\r' && c != '\n' && !c.is_control())
        .collect()
}

/// Pure-Rust RFC 4648 base64 encoder (zero extra dependencies).
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 { u32::from(chunk[1]) } else { 0 };
        let b2 = if chunk.len() > 2 { u32::from(chunk[2]) } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(char::from(TABLE[((triple >> 18) & 0x3F) as usize]));
        out.push(char::from(TABLE[((triple >> 12) & 0x3F) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((triple >> 6) & 0x3F) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(triple & 0x3F) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}
