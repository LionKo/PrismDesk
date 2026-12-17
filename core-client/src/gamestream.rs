//! Native Moonlight / GameStream HTTP + mTLS HTTPS protocol client.
//!
//! Compatible with BOTH PrismDesk's fused `PrismDeskService` (`core-host`) AND existing
//! Apollo / Sunshine hosts. Uses pure Rust `rustls` mTLS with server certificate pinning
//! (TOFU during pairing, strict pinned cert check thereafter).
//!
//! CRITICAL SAFETY INVARIANT:
//! - Normal local disconnect NEVER calls `/cancel` on the remote host.
//! - `/cancel` is exposed only as an explicit `cancel_remote_app()` action.

use crate::certs::{
    aes_128_ecb_decrypt, aes_128_ecb_encrypt, derive_pairing_aes_key,
    extract_cert_signature_from_der, parse_pem_certificate, random_bytes, sha256_concat, sha256_hex,
    verify_server_rsa_sha256_signature, CertError, ClientIdentity,
};
use crate::ffi;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, Error as TlsError, SignatureScheme, StreamOwned};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use thiserror::Error;

pub const DEFAULT_HTTP_PORT: u16 = 47989;
pub const DEFAULT_HTTPS_PORT: u16 = 47984;

#[derive(Debug, Error)]
pub enum GameStreamError {
    #[error("invalid host address '{0}'")]
    InvalidHost(String),
    #[error("network/socket error: {0}")]
    Network(String),
    #[error("TLS error: {0}")]
    Tls(String),
    #[error("HTTP protocol error (status {status}): {message}")]
    Http { status: u16, message: String },
    #[error("GameStream XML error: {0}")]
    Xml(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("pairing failed at {stage}: {reason}")]
    Pairing { stage: &'static str, reason: String },
    #[error("certificate/crypto error: {0}")]
    Cert(#[from] CertError),
}

impl GameStreamError {
    /// Returns true if the remote host responded with HTTP 404 (endpoint unsupported).
    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Http { status: 404, .. })
    }

    /// Returns true if this error represents a network/socket timeout (e.g., cold DERP/WireGuard
    /// handshake or connect/read/write timeout), distinct from TLS certificate validation failures.
    pub fn is_network_timeout(&self) -> bool {
        match self {
            Self::Network(msg) => {
                let lower = msg.to_ascii_lowercase();
                lower.contains("timed out")
                    || lower.contains("would block")
                    || lower.contains("os error 10060")
                    || msg.contains("超时")
                    || msg.contains("没有正确答复")
                    || msg.contains("连接尝试失败")
            }
            _ => false,
        }
    }
}

/// Returns true if an `std::io::Error` represents a socket timeout (`TimedOut`, `WouldBlock`,
/// or Windows `WSAETIMEDOUT` / `os error 10060`).
pub fn is_io_timeout(err: &std::io::Error) -> bool {
    const WSAETIMEDOUT: i32 = 10060;
    matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) || err.raw_os_error() == Some(WSAETIMEDOUT)
}

/// Classifies an I/O error raised on a `rustls::StreamOwned` write/flush operation.
///
/// Socket timeouts (`TimedOut` / `WouldBlock` / Windows `WSAETIMEDOUT` 10060) are
/// transport/network failures (for example during cold Tailscale/DERP warmup), NOT TLS
/// certificate mismatches, so they map to `GameStreamError::Network` rather than
/// `GameStreamError::Tls`.
pub fn classify_https_io_error(stage: &str, err: std::io::Error) -> GameStreamError {
    if is_io_timeout(&err) {
        GameStreamError::Network(format!("{stage} timed out: {err}"))
    } else {
        GameStreamError::Tls(format!("{stage}: {err}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    #[serde(default)]
    pub prismdesk_version: Option<String>,
    pub hostname: String,
    pub unique_id: String,
    pub app_version: String,
    pub gfe_version: String,
    pub https_port: u16,
    pub server_codec_mode_support: i32,
    pub pair_status: bool,
    pub state: String,
    pub current_game: u32,
}

impl ServerInfo {
    /// Returns the major version integer of `app_version` (e.g., `7` for `"7.1.431.0"`).
    pub fn app_version_major(&self) -> u32 {
        self.app_version
            .split('.')
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(7)
    }

    pub fn is_busy(&self) -> bool {
        self.current_game != 0 || self.state.ends_with("_SERVER_BUSY")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteApp {
    pub id: u32,
    pub title: String,
    pub hdr_supported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingResult {
    pub host_ip: String,
    pub host_name: String,
    pub host_uuid: String,
    pub server_cert_pem: String,
    pub server_cert_fingerprint_sha256: String,
    pub https_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoPairResult {
    pub host_name: String,
    pub server_cert_pem: String,
    pub server_cert_fingerprint: String,
}

pub const SUPPORTED_REMOTE_POWER_ACTIONS: &[&str] =
    &["shutdown", "reboot", "lock", "cancel_shutdown", "sas"];

pub const DEFAULT_REMOTE_POWER_DELAY_SECS: u32 = 5;
pub const MAX_REMOTE_POWER_DELAY_SECS: u32 = 3600;

#[derive(Debug, Clone)]
pub enum RemoteWallpaperResponse {
    NotModified {
        etag: String,
    },
    Image {
        etag: String,
        content_type: String,
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePowerResponse {
    pub action: String,
    pub accepted: bool,
    pub delay_secs: u32,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePrivacyUpdate {
    pub blackout: Option<bool>,
    pub mute: Option<bool>,
    pub block_input: Option<bool>,
    pub lock_on_disconnect: Option<bool>,
    pub all: Option<bool>,
}

impl RemotePrivacyUpdate {
    pub fn all(enabled: bool) -> Self {
        Self {
            all: Some(enabled),
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.blackout.is_none()
            && self.mute.is_none()
            && self.block_input.is_none()
            && self.lock_on_disconnect.is_none()
            && self.all.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePrivacyResponse {
    pub privacy_active: bool,
    pub blackout_active: bool,
    pub blackout_ready: bool,
    pub mute_active: bool,
    pub mute_mode: String,
    pub client_audio_preserved: bool,
    pub input_blocked: bool,
    pub lock_on_disconnect: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchParameters {
    pub initial_derp: bool,
    pub app_id: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub hdr: bool,
    pub local_audio: bool,
    pub audio_configuration: i32,
    pub rikey: [u8; 16],
    pub rikey_id: u32,
    /// Upstream PrismDesk host `unique_id` chain forwarded to prevent self/reverse/multi-hop loops.
    pub origin_hosts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchResponse {
    pub session_url: String,
    pub resumed: bool,
    pub route_updates: bool,
}

#[allow(deprecated)]
fn ring_crypto_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// Custom TLS server verifier that pins the host's self-signed X.509 certificate
/// (or captures it during initial pairing verification).
#[derive(Debug)]
struct PinnedServerCertVerifier {
    expected_der: Option<Vec<u8>>,
    observed_der: Arc<Mutex<Option<Vec<u8>>>>,
}

impl ServerCertVerifier for PinnedServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let actual = end_entity.as_ref();
        if let Ok(mut guard) = self.observed_der.lock() {
            *guard = Some(actual.to_vec());
        }
        if let Some(expected) = &self.expected_der {
            if expected.as_slice() != actual {
                return Err(TlsError::InvalidCertificate(
                    rustls::CertificateError::ApplicationVerificationFailure,
                ));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &ring_crypto_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &ring_crypto_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        ring_crypto_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Native GameStream HTTP/HTTPS client bound to a specific host and client identity.
pub struct GameStreamClient {
    pub host: String,
    pub http_port: u16,
    pub https_port: u16,
    pub identity: ClientIdentity,
    pub pinned_server_cert_der: Option<Vec<u8>>,
    pub connect_timeout: Duration,
    pub io_timeout: Duration,
}

/// Builds the GameStream `/launch` or `/resume` request path including `appid`, `mode`,
/// and `hdrMode` on both endpoints so `/resume` preserves requested resolution, FPS, and HDR.
pub fn build_launch_or_resume_path(
    resuming: bool,
    unique_id: &str,
    uuid: &str,
    params: &LaunchParameters,
    extra_query: &str,
) -> String {
    let rikey_hex = hex::encode(params.rikey);
    let surround_info = ffi::surround_audio_info_from_config(params.audio_configuration);
    let hdr_flag = if params.hdr { 1 } else { 0 };
    let mut origin_hosts_clean: Vec<&str> = Vec::new();
    for id in &params.origin_hosts {
        let trimmed = id.trim();
        if !trimmed.is_empty()
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            && !origin_hosts_clean
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            origin_hosts_clean.push(trimmed);
            if origin_hosts_clean.len() >= 16 {
                break;
            }
        }
    }
    let mut origin_suffix = if origin_hosts_clean.is_empty() {
        String::new()
    } else {
        format!("&prismdesk_origin_hosts={}", origin_hosts_clean.join(","))
    };
    if params.initial_derp {
        origin_suffix.push_str("&prismdesk_derp=1");
    }
    if resuming {
        format!(
            "/resume?uniqueid={}&uuid={}&appid={}&mode={}x{}x{}&rikey={}&rikeyid={}&surroundAudioInfo={}&hdrMode={}{}{}",
            unique_id,
            uuid,
            params.app_id,
            params.width,
            params.height,
            params.fps,
            rikey_hex,
            params.rikey_id,
            surround_info,
            hdr_flag,
            origin_suffix,
            extra_query
        )
    } else {
        let local_audio = if params.local_audio { 1 } else { 0 };
        format!(
            "/launch?uniqueid={}&uuid={}&appid={}&mode={}x{}x{}&additionalStates=1&sops=0&rikey={}&rikeyid={}&localAudioPlayMode={}&surroundAudioInfo={}&remoteControllersBitmap=0&gcmap=0&gcpersist=0&hdrMode={}{}{}",
            unique_id,
            uuid,
            params.app_id,
            params.width,
            params.height,
            params.fps,
            rikey_hex,
            params.rikey_id,
            local_audio,
            surround_info,
            hdr_flag,
            origin_suffix,
            extra_query
        )
    }
}

impl GameStreamClient {
    pub fn new(
        host: impl Into<String>,
        http_port: u16,
        https_port: u16,
        identity: ClientIdentity,
        pinned_server_cert_pem: Option<&str>,
    ) -> Result<Self, GameStreamError> {
        let host = validate_host(&host.into())?;
        let pinned_server_cert_der = match pinned_server_cert_pem {
            Some(pem) if !pem.trim().is_empty() => {
                let (_cert, der) = parse_pem_certificate(pem)?;
                Some(der)
            }
            _ => None,
        };

        Ok(Self {
            host,
            http_port,
            https_port,
            identity,
            pinned_server_cert_der,
            connect_timeout: Duration::from_secs(10),
            io_timeout: Duration::from_secs(12),
        })
    }

    /// Queries `/serverinfo` over HTTP (always available, unauthenticated).
    pub fn get_server_info_http(&self) -> Result<ServerInfo, GameStreamError> {
        let uuid = random_uuid_v4();
        let path = format!(
            "/serverinfo?uniqueid={}&uuid={}",
            self.identity.unique_id, uuid
        );
        let body = self.http_get(&path, self.io_timeout)?;
        parse_server_info_xml(&body, self.https_port)
    }

    /// Queries `/serverinfo` over mTLS HTTPS (returns accurate `PairStatus=1` when paired).
    pub fn get_server_info_https(&self) -> Result<ServerInfo, GameStreamError> {
        let uuid = random_uuid_v4();
        let path = format!(
            "/serverinfo?uniqueid={}&uuid={}",
            self.identity.unique_id, uuid
        );
        let body = self.https_get(&path, self.io_timeout)?;
        parse_server_info_xml(&body, self.https_port)
    }

    /// Executes the full Gen7 5-step GameStream pairing handshake using the 4-digit `pin`.
    ///
    /// Step 1 blocks (up to `pin_wait_timeout`) while the host user approves the PIN
    /// (in PrismDesk's in-app pairing modal for `PrismDeskService`, or on Apollo/Sunshine).
    pub fn pair_with_pin(
        &mut self,
        pin: &str,
        pin_wait_timeout: Duration,
    ) -> Result<PairingResult, GameStreamError> {
        if pin.len() != 4 || !pin.chars().all(|c| c.is_ascii_digit()) {
            return Err(GameStreamError::Pairing {
                stage: "validate_pin",
                reason: "PIN must be exactly 4 ASCII digits".to_string(),
            });
        }

        // Step 0: Fetch serverinfo to verify reachability, version & HTTPS port
        let info = self.get_server_info_http()?;
        self.https_port = info.https_port;

        // Step 1: getservercert (sends random 16B salt + hex-encoded client PEM)
        let salt: [u8; 16] = random_bytes();
        let salt_hex = hex::encode(salt);
        let client_cert_hex = hex::encode(self.identity.cert_pem.as_bytes());
        let aes_key = derive_pairing_aes_key(&salt, pin);

        let step1_path = format!(
            "/pair?uniqueid={}&devicename=roth&updateState=1&phrase=getservercert&salt={}&clientcert={}",
            self.identity.unique_id, salt_hex, client_cert_hex
        );
        let step1_xml = self.http_get(&step1_path, pin_wait_timeout)?;
        ensure_paired_flag(&step1_xml, "getservercert")?;

        let plaincert_hex = extract_xml_tag(&step1_xml, "plaincert").ok_or_else(|| {
            GameStreamError::Pairing {
                stage: "getservercert",
                reason: "missing <plaincert> in host response".to_string(),
            }
        })?;
        let server_cert_pem_bytes =
            hex::decode(plaincert_hex.trim()).map_err(|e| GameStreamError::Pairing {
                stage: "getservercert",
                reason: format!("invalid <plaincert> hex: {e}"),
            })?;
        let server_cert_pem =
            String::from_utf8(server_cert_pem_bytes).map_err(|e| GameStreamError::Pairing {
                stage: "getservercert",
                reason: format!("invalid UTF-8 in server cert PEM: {e}"),
            })?;
        let (_server_cert, server_cert_der) = parse_pem_certificate(&server_cert_pem)?;
        let server_cert_sig = extract_cert_signature_from_der(&server_cert_der)?;
        let server_cert_fp = sha256_hex(&server_cert_der);

        // Step 2: clientchallenge
        let client_challenge: [u8; 16] = random_bytes();
        let enc_challenge = aes_128_ecb_encrypt(&aes_key, &client_challenge)?;
        let step2_path = format!(
            "/pair?uniqueid={}&devicename=roth&updateState=1&clientchallenge={}",
            self.identity.unique_id,
            hex::encode(&enc_challenge)
        );
        let step2_xml = self.http_get(&step2_path, self.io_timeout)?;
        ensure_paired_flag(&step2_xml, "clientchallenge")?;

        let challenge_resp_hex =
            extract_xml_tag(&step2_xml, "challengeresponse").ok_or_else(|| {
                GameStreamError::Pairing {
                    stage: "clientchallenge",
                    reason: "missing <challengeresponse>".to_string(),
                }
            })?;
        let challenge_resp_enc =
            hex::decode(challenge_resp_hex.trim()).map_err(|e| GameStreamError::Pairing {
                stage: "clientchallenge",
                reason: format!("invalid <challengeresponse> hex: {e}"),
            })?;
        let challenge_resp_plain = aes_128_ecb_decrypt(&aes_key, &challenge_resp_enc)?;
        // Gen7 SHA-256: 32B server hash + 16B server challenge = 48B
        if challenge_resp_plain.len() < 48 {
            return Err(GameStreamError::Pairing {
                stage: "clientchallenge",
                reason: format!(
                    "decrypted challengeresponse too short ({} bytes, expected >= 48)",
                    challenge_resp_plain.len()
                ),
            });
        }
        let server_response_hash = &challenge_resp_plain[..32];
        let server_challenge = &challenge_resp_plain[32..48];

        // Step 3: serverchallengeresp
        let client_secret: [u8; 16] = random_bytes();
        let client_cert_sig = self.identity.cert_signature_bytes()?;
        let client_hash = sha256_concat(&[server_challenge, &client_cert_sig, &client_secret]);
        let enc_client_hash = aes_128_ecb_encrypt(&aes_key, &client_hash)?;

        let step3_path = format!(
            "/pair?uniqueid={}&devicename=roth&updateState=1&serverchallengeresp={}",
            self.identity.unique_id,
            hex::encode(&enc_client_hash)
        );
        let step3_xml = self.http_get(&step3_path, self.io_timeout)?;
        ensure_paired_flag(&step3_xml, "serverchallengeresp")?;

        let pairing_secret_hex =
            extract_xml_tag(&step3_xml, "pairingsecret").ok_or_else(|| {
                GameStreamError::Pairing {
                    stage: "serverchallengeresp",
                    reason: "missing <pairingsecret>".to_string(),
                }
            })?;
        let pairing_secret =
            hex::decode(pairing_secret_hex.trim()).map_err(|e| GameStreamError::Pairing {
                stage: "serverchallengeresp",
                reason: format!("invalid <pairingsecret> hex: {e}"),
            })?;
        if pairing_secret.len() <= 16 {
            return Err(GameStreamError::Pairing {
                stage: "serverchallengeresp",
                reason: "pairingsecret missing server signature".to_string(),
            });
        }
        let server_secret = &pairing_secret[..16];
        let server_sig = &pairing_secret[16..];

        // Verify server_response_hash == SHA256(client_challenge || server_cert_sig || server_secret)
        let expected_server_hash =
            sha256_concat(&[&client_challenge, &server_cert_sig, server_secret]);
        if expected_server_hash.as_slice() != server_response_hash {
            return Err(GameStreamError::Pairing {
                stage: "verify_server_hash",
                reason: "PIN mismatch or MITM detected: server challenge hash verification failed"
                    .to_string(),
            });
        }

        // Verify server RSA signature over server_secret
        verify_server_rsa_sha256_signature(&server_cert_der, server_secret, server_sig).map_err(
            |e| GameStreamError::Pairing {
                stage: "verify_server_signature",
                reason: e.to_string(),
            },
        )?;

        // Step 4: clientpairingsecret (client_secret || RSA-SHA256-Sign(client_secret))
        let client_sig = self.identity.sign_sha256(&client_secret);
        let mut client_pairing_secret = Vec::with_capacity(16 + client_sig.len());
        client_pairing_secret.extend_from_slice(&client_secret);
        client_pairing_secret.extend_from_slice(&client_sig);

        let step4_path = format!(
            "/pair?uniqueid={}&devicename=roth&updateState=1&clientpairingsecret={}",
            self.identity.unique_id,
            hex::encode(&client_pairing_secret)
        );
        let step4_xml = self.http_get(&step4_path, self.io_timeout)?;
        ensure_paired_flag(&step4_xml, "clientpairingsecret")?;

        // Pin server cert before Step 5 mTLS verification
        self.pinned_server_cert_der = Some(server_cert_der);

        // Step 5: HTTPS mTLS pairchallenge
        let step5_path = format!(
            "/pair?uniqueid={}&devicename=roth&updateState=1&phrase=pairchallenge",
            self.identity.unique_id
        );
        let step5_xml = self.https_get(&step5_path, self.io_timeout)?;
        ensure_paired_flag(&step5_xml, "pairchallenge_https")?;

        Ok(PairingResult {
            host_ip: self.host.clone(),
            host_name: info.hostname,
            host_uuid: info.unique_id,
            server_cert_pem,
            server_cert_fingerprint_sha256: server_cert_fp,
            https_port: self.https_port,
        })
    }

    /// Requests `/unpair` on the host over HTTP (best-effort cleanup on pairing cancellation).
    pub fn unpair_best_effort(&self) {
        let path = format!("/unpair?uniqueid={}", self.identity.unique_id);
        let _ = self.http_get(&path, Duration::from_secs(3));
    }

    /// Attempts Tailscale same-account zero-PIN auto-pairing against a PrismDesk host over mTLS HTTPS.
    ///
    /// Presents this client's RSA-2048 X.509 certificate during the TLS handshake; the remote
    /// `PrismDeskService` verifies Tailscale peer ownership before enrolling the certificate and
    /// returning its own server certificate PEM for pinning.
    pub fn try_prismdesk_autopair(
        &mut self,
        client_name: &str,
    ) -> Result<AutoPairResult, GameStreamError> {
        let trimmed_name = client_name.trim();
        let effective_name = if trimmed_name.is_empty() {
            "PrismDesk-Client"
        } else {
            trimmed_name
        };
        let path = format!(
            "/prismdesk/autopair?uniqueid={}&clientname={}",
            self.identity.unique_id,
            url_encode(effective_name)
        );

        let xml = match self.https_get(&path, self.io_timeout) {
            Ok(body) => body,
            Err(GameStreamError::Http { status, message }) => {
                let status_msg = extract_xml_attr(&message, "status_message")
                    .map(|s| decode_xml_entities(s.trim()))
                    .filter(|s| !s.is_empty());
                let detail = status_msg.unwrap_or_else(|| {
                    let trimmed = message.trim();
                    if trimmed.is_empty() {
                        format!("host rejected auto-pair with HTTP {status}")
                    } else {
                        trimmed.to_string()
                    }
                });
                return Err(GameStreamError::Protocol(format!(
                    "HTTP {status}: {detail}"
                )));
            }
            Err(err) => return Err(err),
        };

        let (result, server_cert_der) = parse_autopair_xml_with_der(&xml)?;
        self.pinned_server_cert_der = Some(server_cert_der);
        Ok(result)
    }

    /// Fetches `/applist` over mTLS HTTPS.
    pub fn get_app_list(&self) -> Result<Vec<RemoteApp>, GameStreamError> {
        let uuid = random_uuid_v4();
        let path = format!(
            "/applist?uniqueid={}&uuid={}",
            self.identity.unique_id, uuid
        );
        let body = self.https_get(&path, self.io_timeout)?;
        parse_app_list_xml(&body)
    }

    /// Calls `/launch` (or `/resume` when the target `app_id` is already running on the host).
    pub fn launch_or_resume(
        &self,
        server_info: &ServerInfo,
        params: &LaunchParameters,
    ) -> Result<LaunchResponse, GameStreamError> {
        let uuid = random_uuid_v4();
        let extra_query = ffi::launch_url_query_parameters();
        let resuming = server_info.current_game == params.app_id && params.app_id != 0;
        let path = build_launch_or_resume_path(
            resuming,
            &self.identity.unique_id,
            &uuid,
            params,
            extra_query,
        );

        let xml = match self.https_get(&path, Duration::from_secs(20)) {
            Ok(body) => body,
            Err(GameStreamError::Http { status, message }) => {
                let status_msg = extract_xml_attr(&message, "status_message")
                    .map(|s| decode_xml_entities(s.trim()))
                    .filter(|s| !s.is_empty());
                let detail = status_msg.unwrap_or_else(|| {
                    let trimmed = message.trim();
                    if trimmed.is_empty() {
                        format!("host rejected stream launch with HTTP {status}")
                    } else {
                        trimmed.to_string()
                    }
                });
                return Err(GameStreamError::Http {
                    status,
                    message: detail,
                });
            }
            Err(err) => return Err(err),
        };
        check_xml_status_ok(&xml)?;

        let session_url = extract_xml_tag(&xml, "sessionUrl0")
            .unwrap_or_else(|| format!("rtsp://{}:48010", self.host));

        Ok(LaunchResponse {
            session_url,
            resumed: resuming,
            route_updates: extract_xml_tag(&xml, "prismdesk_route_updates").as_deref() == Some("1"),
        })
    }

    /// Explicitly terminates the running remote application via `/cancel`.
    /// NEVER called by local Disconnect — only invoked when the user explicitly requests remote quit.
    pub fn cancel_remote_app(&self) -> Result<(), GameStreamError> {
        let uuid = random_uuid_v4();
        let path = format!(
            "/cancel?uniqueid={}&uuid={}",
            self.identity.unique_id, uuid
        );
        let xml = self.https_get(&path, self.io_timeout)?;
        check_xml_status_ok(&xml)
    }

    /// Sends an authenticated mTLS HTTPS `/power` request to the paired PrismDesk host.
    ///
    /// Supported actions: `"shutdown"`, `"reboot"`, `"lock"`, `"cancel_shutdown"`.
    pub fn remote_power_action(
        &self,
        action: &str,
        delay_secs: u32,
    ) -> Result<RemotePowerResponse, GameStreamError> {
        let canonical = validate_remote_power_action(action)?;
        let effective_delay = normalize_remote_power_delay(canonical, delay_secs);
        let uuid = random_uuid_v4();
        let path = format!(
            "/power?action={}&delay={}&uniqueid={}&uuid={}",
            canonical, effective_delay, self.identity.unique_id, uuid
        );
        let xml = match self.https_get(&path, self.io_timeout) {
            Ok(body) => body,
            Err(GameStreamError::Http { status, message }) => {
                let status_msg = extract_xml_attr(&message, "status_message")
                    .map(|s| decode_xml_entities(s.trim()))
                    .filter(|s| !s.is_empty());
                let detail = status_msg.unwrap_or_else(|| {
                    let trimmed = message.trim();
                    if trimmed.is_empty() {
                        format!("host rejected remote power request with HTTP {status}")
                    } else {
                        trimmed.to_string()
                    }
                });
                return Err(GameStreamError::Http {
                    status,
                    message: detail,
                });
            }
            Err(err) => return Err(err),
        };
        parse_remote_power_xml(&xml, canonical, effective_delay)
    }

    /// Fetches the host's current desktop/lock-screen wallpaper thumbnail over mTLS HTTPS.
    /// Returns `NotModified` when `known_etag` matches the host's cached wallpaper hash.
    pub fn get_remote_wallpaper(
        &self,
        known_etag: Option<&str>,
    ) -> Result<RemoteWallpaperResponse, GameStreamError> {
        let path = match known_etag.map(str::trim).filter(|s| !s.is_empty()) {
            Some(etag) => format!("/prismdesk/wallpaper?etag={}", url_encode(etag)),
            None => "/prismdesk/wallpaper".to_string(),
        };
        let raw = self.https_get_raw(&path, Duration::from_secs(5))?;
        if raw.status == 304 {
            return Ok(RemoteWallpaperResponse::NotModified {
                etag: raw
                    .etag
                    .or_else(|| known_etag.map(ToString::to_string))
                    .unwrap_or_default(),
            });
        }
        if !(200..300).contains(&raw.status) {
            let msg = String::from_utf8_lossy(&raw.body)
                .chars()
                .take(256)
                .collect();
            return Err(GameStreamError::Http {
                status: raw.status,
                message: msg,
            });
        }
        Ok(RemoteWallpaperResponse::Image {
            etag: raw.etag.unwrap_or_default(),
            content_type: raw
                .content_type
                .unwrap_or_else(|| "image/jpeg".to_string()),
            bytes: raw.body,
        })
    }

    /// Queries current host remote privacy status via mTLS HTTPS `GET /privacy`.
    pub fn query_remote_privacy(&self) -> Result<RemotePrivacyResponse, GameStreamError> {
        self.send_privacy_request(None)
    }

    /// Updates remote host privacy controls live via mTLS HTTPS `GET /privacy?...`.
    pub fn set_remote_privacy(
        &self,
        update: &RemotePrivacyUpdate,
    ) -> Result<RemotePrivacyResponse, GameStreamError> {
        self.send_privacy_request(Some(update))
    }

    fn send_privacy_request(
        &self,
        update: Option<&RemotePrivacyUpdate>,
    ) -> Result<RemotePrivacyResponse, GameStreamError> {
        let uuid = random_uuid_v4();
        let path = build_remote_privacy_path(&self.identity.unique_id, &uuid, update);
        let xml = match self.https_get(&path, self.io_timeout) {
            Ok(body) => body,
            Err(GameStreamError::Http { status: 404, .. }) => {
                return Err(GameStreamError::Http {
                    status: 404,
                    message: "remote host does not support /privacy (legacy Apollo/Sunshine host)"
                        .to_string(),
                });
            }
            Err(GameStreamError::Http { status, message }) => {
                let status_msg = extract_xml_attr(&message, "status_message")
                    .map(|s| decode_xml_entities(s.trim()))
                    .filter(|s| !s.is_empty());
                let detail = status_msg.unwrap_or_else(|| {
                    let trimmed = message.trim();
                    if trimmed.is_empty() {
                        format!("host rejected remote privacy request with HTTP {status}")
                    } else {
                        trimmed.to_string()
                    }
                });
                return Err(GameStreamError::Http {
                    status,
                    message: detail,
                });
            }
            Err(err) => return Err(err),
        };
        parse_remote_privacy_xml(&xml)
    }

    fn connect_tcp(&self, port: u16, io_timeout: Duration) -> Result<TcpStream, GameStreamError> {
        let addr_str = format_host_port(&self.host, port);
        let mut addrs: Vec<SocketAddr> = addr_str
            .to_socket_addrs()
            .map_err(|e| GameStreamError::Network(format!("resolve {addr_str}: {e}")))?
            .collect();
        if addrs.is_empty() {
            return Err(GameStreamError::Network(format!(
                "no addresses resolved for {addr_str}"
            )));
        }
        // Prefer IPv4 addresses first (matches host IPv4 listeners) while still falling back to IPv6.
        addrs.sort_by_key(|a| if a.is_ipv4() { 0u8 } else { 1u8 });

        let mut last_err = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, self.connect_timeout) {
                Ok(stream) => {
                    let _ = stream.set_read_timeout(Some(io_timeout));
                    let _ = stream.set_write_timeout(Some(io_timeout));
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                Err(e) => {
                    last_err = Some(format!("connect {addr}: {e}"));
                }
            }
        }
        Err(GameStreamError::Network(
            last_err.unwrap_or_else(|| format!("connect {addr_str}: failed")),
        ))
    }

    fn http_get(&self, path: &str, timeout: Duration) -> Result<String, GameStreamError> {
        let mut stream = self.connect_tcp(self.http_port, timeout)?;
        let host_hdr = format_host_port(&self.host, self.http_port);
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: PrismDesk/0.1\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| GameStreamError::Network(format!("HTTP write: {e}")))?;
        stream
            .flush()
            .map_err(|e| GameStreamError::Network(format!("HTTP flush: {e}")))?;

        read_http_response_body(&mut stream)
    }

    fn https_get(&self, path: &str, timeout: Duration) -> Result<String, GameStreamError> {
        let raw = self.https_get_raw(path, timeout)?;
        let body = String::from_utf8_lossy(&raw.body).into_owned();
        if !(200..300).contains(&raw.status) {
            return Err(GameStreamError::Http {
                status: raw.status,
                message: body.chars().take(512).collect(),
            });
        }
        Ok(body)
    }

    fn https_get_raw(&self, path: &str, timeout: Duration) -> Result<HttpBinaryResponse, GameStreamError> {
        let tcp = self.connect_tcp(self.https_port, timeout)?;

        let verifier = Arc::new(PinnedServerCertVerifier {
            expected_der: self.pinned_server_cert_der.clone(),
            observed_der: Arc::new(Mutex::new(None)),
        });

        let client_cert = CertificateDer::from(self.identity.cert_der.clone());
        let client_key =
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.identity.key_der.clone()));

        let provider = Arc::new(ring_crypto_provider());
        let tls_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| GameStreamError::Tls(format!("TLS protocol config: {e}")))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(vec![client_cert], client_key)
            .map_err(|e| GameStreamError::Tls(format!("client mTLS cert setup: {e}")))?;

        let server_name = ServerName::try_from(self.host.clone())
            .or_else(|_| ServerName::try_from("prismdesk.local"))
            .map_err(|e| GameStreamError::Tls(format!("server name: {e}")))?;

        let conn = ClientConnection::new(Arc::new(tls_config), server_name)
            .map_err(|e| GameStreamError::Tls(format!("TLS connection init: {e}")))?;
        let mut tls_stream = StreamOwned::new(conn, tcp);

        let host_hdr = format_host_port(&self.host, self.https_port);
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: PrismDesk/0.1\r\nConnection: close\r\n\r\n"
        );
        tls_stream
            .write_all(req.as_bytes())
            .map_err(|e| classify_https_io_error("HTTPS write", e))?;
        tls_stream
            .flush()
            .map_err(|e| classify_https_io_error("HTTPS flush", e))?;

        read_http_response_raw(&mut tls_stream)
    }
}

struct HttpBinaryResponse {
    status: u16,
    content_type: Option<String>,
    etag: Option<String>,
    body: Vec<u8>,
}

fn format_host_port(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Validates host IP (IPv4 or IPv6) or DNS hostname to prevent injection / malformed requests.
pub fn validate_host(raw: &str) -> Result<String, GameStreamError> {
    let trimmed = raw.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.is_empty() || trimmed.len() > 253 || trimmed.starts_with('-') {
        return Err(GameStreamError::InvalidHost(raw.to_string()));
    }
    if trimmed.parse::<std::net::IpAddr>().is_ok() {
        return Ok(trimmed.to_string());
    }
    if trimmed.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '/' | '\\' | '?' | '#' | '@' | ':' | ';' | '&' | '|')
    }) {
        return Err(GameStreamError::InvalidHost(raw.to_string()));
    }
    Ok(trimmed.to_string())
}

fn read_http_response_body<R: Read>(reader: &mut R) -> Result<String, GameStreamError> {
    let raw = read_http_response_raw(reader)?;
    let body = String::from_utf8_lossy(&raw.body).into_owned();
    if !(200..300).contains(&raw.status) {
        return Err(GameStreamError::Http {
            status: raw.status,
            message: body.chars().take(512).collect(),
        });
    }
    Ok(body)
}

fn read_http_response_raw<R: Read>(reader: &mut R) -> Result<HttpBinaryResponse, GameStreamError> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;

    loop {
        if let (Some(split), Some(cl)) = (header_end, content_length) {
            if raw.len() >= split + 4 + cl {
                break;
            }
        }
        if is_chunked {
            if let Some(split) = header_end {
                let body_so_far = &raw[split + 4..];
                if body_so_far.ends_with(b"0\r\n\r\n") {
                    break;
                }
            }
        }

        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > 4 * 1024 * 1024 {
                    return Err(GameStreamError::Http {
                        status: 500,
                        message: "HTTP response exceeded 4 MiB safety limit".to_string(),
                    });
                }
                if header_end.is_none() {
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos);
                        let hdrs = String::from_utf8_lossy(&raw[..pos]);
                        for line in hdrs.lines() {
                            let lower = line.to_ascii_lowercase();
                            if let Some(val) = lower.strip_prefix("content-length:") {
                                if let Ok(cl) = val.trim().parse::<usize>() {
                                    content_length = Some(cl);
                                }
                            } else if lower.starts_with("transfer-encoding:")
                                && lower.contains("chunked")
                            {
                                is_chunked = true;
                            }
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                if !raw.is_empty() {
                    break;
                }
                if is_io_timeout(&e) {
                    return Err(GameStreamError::Network(format!("HTTP read timed out: {e}")));
                }
                return Err(GameStreamError::Network(format!("HTTP read: {e}")));
            }
        }
    }

    let split = header_end.ok_or_else(|| GameStreamError::Http {
        status: 0,
        message: "malformed HTTP response (missing header separator)".to_string(),
    })?;

    let headers_str = String::from_utf8_lossy(&raw[..split]);
    let status = headers_str
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);

    let mut content_type = None;
    let mut etag = None;
    for line in headers_str.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().trim_matches('"').to_string();
            if key == "content-type" && !val.is_empty() {
                content_type = Some(val);
            } else if key == "etag" && !val.is_empty() {
                etag = Some(val);
            }
        }
    }

    let body_bytes = match content_length {
        Some(cl) if !is_chunked => {
            let start = split + 4;
            let end = (start + cl).min(raw.len());
            &raw[start..end]
        }
        _ => &raw[split + 4..],
    };
    let decoded_body = if is_chunked {
        decode_chunked_body(body_bytes)
    } else {
        body_bytes.to_vec()
    };

    Ok(HttpBinaryResponse {
        status,
        content_type,
        etag,
        body: decoded_body,
    })
}

fn decode_chunked_body(mut input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while !input.is_empty() {
        let Some(crlf) = input.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_str = String::from_utf8_lossy(&input[..crlf]);
        let size_hex = size_str.split(';').next().unwrap_or("").trim();
        let Ok(chunk_size) = usize::from_str_radix(size_hex, 16) else {
            break;
        };
        input = &input[crlf + 2..];
        if chunk_size == 0 {
            break;
        }
        let take = chunk_size.min(input.len());
        out.extend_from_slice(&input[..take]);
        input = &input[take..];
        if input.starts_with(b"\r\n") {
            input = &input[2..];
        }
    }
    out
}

fn random_uuid_v4() -> String {
    let mut b: [u8; 16] = random_bytes();
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Parses `<root status_code="200" ...>` status attribute.
pub fn check_xml_status_ok(xml: &str) -> Result<(), GameStreamError> {
    if let Some(code_str) = extract_xml_attr(xml, "status_code") {
        if let Ok(code) = code_str.parse::<i32>() {
            if code != 200 {
                let msg = extract_xml_attr(xml, "status_message")
                    .unwrap_or_else(|| "host rejected GameStream request".to_string());
                return Err(GameStreamError::Xml(format!(
                    "status_code={code}: {msg}"
                )));
            }
        }
    }
    Ok(())
}

fn ensure_paired_flag(xml: &str, stage: &'static str) -> Result<(), GameStreamError> {
    check_xml_status_ok(xml)?;
    let paired = extract_xml_tag(xml, "paired").unwrap_or_default();
    if paired.trim() != "1" {
        let msg = extract_xml_attr(xml, "status_message")
            .unwrap_or_else(|| format!("host returned <paired>{paired}</paired>"));
        return Err(GameStreamError::Pairing { stage, reason: msg });
    }
    Ok(())
}

/// Parses GameStream `/serverinfo` XML response.
pub fn parse_server_info_xml(
    xml: &str,
    fallback_https_port: u16,
) -> Result<ServerInfo, GameStreamError> {
    check_xml_status_ok(xml)?;

    let hostname = extract_xml_tag(xml, "hostname").unwrap_or_else(|| "PrismDesk Host".to_string());
    let unique_id = extract_xml_tag(xml, "uniqueid").unwrap_or_default();
    let app_version =
        extract_xml_tag(xml, "appversion").unwrap_or_else(|| "7.1.431.0".to_string());
    let gfe_version =
        extract_xml_tag(xml, "GfeVersion").unwrap_or_else(|| "3.23.0.74".to_string());
    let https_port = extract_xml_tag(xml, "HttpsPort")
        .and_then(|s| s.trim().parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(fallback_https_port);
    let server_codec_mode_support = extract_xml_tag(xml, "ServerCodecModeSupport")
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or(ffi::VIDEO_FORMAT_H264 | ffi::VIDEO_FORMAT_H265);
    let pair_status = extract_xml_tag(xml, "PairStatus")
        .map(|s| s.trim() == "1")
        .unwrap_or(false);
    let state = extract_xml_tag(xml, "state").unwrap_or_else(|| "PRISMDESK_SERVER_FREE".to_string());
    let current_game = extract_xml_tag(xml, "currentgame")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);

    Ok(ServerInfo {
        prismdesk_version: extract_xml_tag(xml, "prismdesk_version"),
        hostname,
        unique_id,
        app_version,
        gfe_version,
        https_port,
        server_codec_mode_support,
        pair_status,
        state,
        current_game,
    })
}

/// Parses GameStream `/applist` XML response.
pub fn parse_app_list_xml(xml: &str) -> Result<Vec<RemoteApp>, GameStreamError> {
    check_xml_status_ok(xml)?;
    let mut apps = Vec::new();
    let mut cursor = xml;
    while let Some(start) = cursor.find("<App>") {
        let rest = &cursor[start + 5..];
        let Some(end) = rest.find("</App>") else {
            break;
        };
        let block = &rest[..end];
        if let (Some(id_str), Some(title)) =
            (extract_xml_tag(block, "ID"), extract_xml_tag(block, "AppTitle"))
        {
            if let Ok(id) = id_str.trim().parse::<u32>() {
                let hdr_supported = extract_xml_tag(block, "IsHdrSupported")
                    .map(|v| v.trim() == "1")
                    .unwrap_or(false);
                apps.push(RemoteApp {
                    id,
                    title: decode_xml_entities(title.trim()),
                    hdr_supported,
                });
            }
        }
        cursor = &rest[end + 6..];
    }
    Ok(apps)
}

/// Parses PrismDesk `/prismdesk/autopair` XML response and validates the returned server PEM.
pub fn parse_autopair_xml(xml: &str) -> Result<AutoPairResult, GameStreamError> {
    parse_autopair_xml_with_der(xml).map(|(res, _)| res)
}

fn parse_autopair_xml_with_der(xml: &str) -> Result<(AutoPairResult, Vec<u8>), GameStreamError> {
    let status_message = extract_xml_attr(xml, "status_message")
        .map(|s| decode_xml_entities(s.trim()))
        .filter(|s| !s.is_empty());

    if let Some(code_str) = extract_xml_attr(xml, "status_code") {
        if let Ok(code) = code_str.trim().parse::<i32>() {
            if code != 200 {
                let msg = status_message
                    .unwrap_or_else(|| "host rejected PrismDesk auto-pair request".to_string());
                return Err(GameStreamError::Protocol(format!(
                    "status_code={code}: {msg}"
                )));
            }
        }
    }

    let paired = extract_xml_tag(xml, "paired").unwrap_or_default();
    if paired.trim() != "1" {
        let msg = status_message.unwrap_or_else(|| {
            format!("host rejected PrismDesk auto-pair (<paired>{}</paired>)", paired.trim())
        });
        return Err(GameStreamError::Protocol(msg));
    }

    let plaincert_hex = extract_xml_tag(xml, "plaincert").ok_or_else(|| {
        GameStreamError::Protocol("missing <plaincert> in autopair response".to_string())
    })?;
    let pem_bytes = hex::decode(plaincert_hex.trim()).map_err(|e| {
        GameStreamError::Protocol(format!("invalid <plaincert> hex in autopair response: {e}"))
    })?;
    let server_cert_pem = String::from_utf8(pem_bytes).map_err(|e| {
        GameStreamError::Protocol(format!(
            "invalid UTF-8 in autopair server certificate PEM: {e}"
        ))
    })?;

    let (_parsed_cert, server_cert_der) = parse_pem_certificate(&server_cert_pem)?;

    let host_name = extract_xml_tag(xml, "hostname")
        .map(|s| decode_xml_entities(s.trim()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "PrismDesk Host".to_string());

    let server_cert_fingerprint = extract_xml_tag(xml, "fingerprint")
        .map(|s| decode_xml_entities(s.trim()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| sha256_hex(&server_cert_der));

    Ok((
        AutoPairResult {
            host_name,
            server_cert_pem,
            server_cert_fingerprint,
        },
        server_cert_der,
    ))
}

/// Percent-encodes a query parameter value according to RFC 3986 unreserved characters.
pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Extracts the inner text of the first `<tag>...</tag>` occurrence.
pub fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let rest = &xml[start..];
    let end = rest.find(&close)?;
    Some(rest[..end].to_string())
}

/// Extracts an XML attribute value `attr="..."` from the root element.
pub fn extract_xml_attr(xml: &str, attr: &str) -> Option<String> {
    let pattern = format!("{attr}=\"");
    let start = xml.find(&pattern)? + pattern.len();
    let rest = &xml[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn decode_xml_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Validates and canonicalizes a remote power action string.
pub fn validate_remote_power_action(action: &str) -> Result<&'static str, GameStreamError> {
    match action.trim().to_ascii_lowercase().as_str() {
        "shutdown" => Ok("shutdown"),
        "reboot" => Ok("reboot"),
        "lock" => Ok("lock"),
        "cancel_shutdown" => Ok("cancel_shutdown"),
        "sas" | "cad" | "ctrl_alt_del" => Ok("sas"),
        other => Err(GameStreamError::Protocol(format!(
            "unsupported remote power action '{other}' (expected shutdown, reboot, lock, cancel_shutdown, or sas)"
        ))),
    }
}

/// Normalizes delay seconds for a canonical remote power action.
pub fn normalize_remote_power_delay(canonical_action: &str, delay_secs: u32) -> u32 {
    match canonical_action {
        "shutdown" | "reboot" => {
            if delay_secs == 0 {
                DEFAULT_REMOTE_POWER_DELAY_SECS
            } else {
                delay_secs.clamp(1, MAX_REMOTE_POWER_DELAY_SECS)
            }
        }
        _ => 0,
    }
}

/// Parses PrismDesk `/power` XML response into a structured `RemotePowerResponse`.
pub fn parse_remote_power_xml(
    xml: &str,
    fallback_action: &str,
    fallback_delay_secs: u32,
) -> Result<RemotePowerResponse, GameStreamError> {
    if let Some(code_str) = extract_xml_attr(xml, "status_code") {
        if let Ok(code) = code_str.trim().parse::<i32>() {
            if code != 200 {
                let msg = extract_xml_attr(xml, "status_message")
                    .map(|s| decode_xml_entities(s.trim()))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "host rejected remote power request".to_string());
                return Err(GameStreamError::Xml(format!(
                    "status_code={code}: {msg}"
                )));
            }
        }
    }

    let action = extract_xml_tag(xml, "action")
        .map(|s| decode_xml_entities(s.trim()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_action.to_string());

    let accepted = match extract_xml_tag(xml, "accepted") {
        Some(raw) => matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        ),
        None => {
            return Err(GameStreamError::Xml(
                "missing <accepted> in /power response".to_string(),
            ));
        }
    };

    let delay_secs = extract_xml_tag(xml, "delay")
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(fallback_delay_secs);

    let message = extract_xml_tag(xml, "message")
        .map(|s| decode_xml_entities(s.trim()))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            extract_xml_attr(xml, "status_message")
                .map(|s| decode_xml_entities(s.trim()))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| {
            if accepted {
                format!("Remote power action '{action}' accepted")
            } else {
                format!("Remote power action '{action}' was not accepted")
            }
        });

    Ok(RemotePowerResponse {
        action,
        accepted,
        delay_secs,
        message,
    })
}

/// Sends an authenticated mTLS HTTPS `/power` command to a paired PrismDesk host.
///
/// - `https_port`: target host HTTPS mTLS port (`0` falls back to `DEFAULT_HTTPS_PORT = 47984`).
/// - `identity`: local PrismDesk client certificate/key identity (`ClientIdentity`).
/// - `pinned_server_cert_pem`: optional pinned host certificate PEM for strict MITM protection.
/// - `action`: `"shutdown"`, `"reboot"`, `"lock"`, or `"cancel_shutdown"`.
/// - `delay_secs`: delay before shutdown/reboot (defaults to `5` when `0`; ignored for `lock`/`cancel_shutdown`).
pub fn send_remote_power(
    host_ip: &str,
    https_port: u16,
    identity: &ClientIdentity,
    pinned_server_cert_pem: Option<&str>,
    action: &str,
    delay_secs: u32,
) -> Result<RemotePowerResponse, String> {
    let effective_https_port = if https_port == 0 {
        DEFAULT_HTTPS_PORT
    } else {
        https_port
    };
    let effective_http_port = effective_https_port
        .checked_add(5)
        .unwrap_or(DEFAULT_HTTP_PORT);
    let client = GameStreamClient::new(
        host_ip,
        effective_http_port,
        effective_https_port,
        identity.clone(),
        pinned_server_cert_pem,
    )
    .map_err(|e| e.to_string())?;
    client
        .remote_power_action(action, delay_secs)
        .map_err(|e| e.to_string())
}

fn parse_xml_bool(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

/// Builds the `/privacy` request path & query string for status queries or live updates.
pub fn build_remote_privacy_path(
    unique_id: &str,
    uuid: &str,
    update: Option<&RemotePrivacyUpdate>,
) -> String {
    let mut params: Vec<String> = Vec::new();
    if let Some(u) = update {
        if let Some(v) = u.blackout {
            params.push(format!("blackout={}", if v { 1 } else { 0 }));
        }
        if let Some(v) = u.mute {
            params.push(format!("mute={}", if v { 1 } else { 0 }));
        }
        if let Some(v) = u.block_input {
            params.push(format!("block_input={}", if v { 1 } else { 0 }));
        }
        if let Some(v) = u.lock_on_disconnect {
            params.push(format!("lock_on_disconnect={}", if v { 1 } else { 0 }));
        }
        if let Some(v) = u.all {
            params.push(format!("all={}", if v { 1 } else { 0 }));
        }
    }
    params.push(format!("uniqueid={}", url_encode(unique_id)));
    params.push(format!("uuid={}", url_encode(uuid)));
    format!("/privacy?{}", params.join("&"))
}

/// Parses PrismDesk `/privacy` XML response into a structured `RemotePrivacyResponse`.
pub fn parse_remote_privacy_xml(xml: &str) -> Result<RemotePrivacyResponse, GameStreamError> {
    if let Some(code_str) = extract_xml_attr(xml, "status_code") {
        if let Ok(code) = code_str.trim().parse::<i32>() {
            if code == 404 {
                let msg = extract_xml_attr(xml, "status_message")
                    .map(|s| decode_xml_entities(s.trim()))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        "remote host does not support /privacy (legacy Apollo/Sunshine host)"
                            .to_string()
                    });
                return Err(GameStreamError::Http {
                    status: 404,
                    message: msg,
                });
            }
            if code != 200 {
                let msg = extract_xml_attr(xml, "status_message")
                    .map(|s| decode_xml_entities(s.trim()))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "host rejected remote privacy request".to_string());
                return Err(GameStreamError::Xml(format!(
                    "status_code={code}: {msg}"
                )));
            }
        }
    }

    let privacy_active = match extract_xml_tag(xml, "privacy_active") {
        Some(raw) => parse_xml_bool(&raw),
        None => {
            return Err(GameStreamError::Xml(
                "missing <privacy_active> in /privacy response".to_string(),
            ));
        }
    };

    let blackout_active = extract_xml_tag(xml, "blackout_active")
        .map(|s| parse_xml_bool(&s))
        .unwrap_or(false);
    let blackout_ready = extract_xml_tag(xml, "blackout_ready")
        .map(|s| parse_xml_bool(&s))
        .unwrap_or(false);
    let mute_active = extract_xml_tag(xml, "mute_active")
        .map(|s| parse_xml_bool(&s))
        .unwrap_or(false);
    let mute_mode = extract_xml_tag(xml, "mute_mode")
        .map(|s| decode_xml_entities(s.trim()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "off".to_string());
    let client_audio_preserved = extract_xml_tag(xml, "client_audio_preserved")
        .map(|s| parse_xml_bool(&s))
        .unwrap_or(false);
    let input_blocked = extract_xml_tag(xml, "input_blocked")
        .map(|s| parse_xml_bool(&s))
        .unwrap_or(false);
    let lock_on_disconnect = extract_xml_tag(xml, "lock_on_disconnect")
        .map(|s| parse_xml_bool(&s))
        .unwrap_or(false);
    let message = extract_xml_tag(xml, "message")
        .map(|s| decode_xml_entities(s.trim()))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            extract_xml_attr(xml, "status_message")
                .map(|s| decode_xml_entities(s.trim()))
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();

    Ok(RemotePrivacyResponse {
        privacy_active,
        blackout_active,
        blackout_ready,
        mute_active,
        mute_mode,
        client_audio_preserved,
        input_blocked,
        lock_on_disconnect,
        message,
    })
}

/// Queries remote privacy status (`GET /privacy`) on a paired PrismDesk host over pinned mTLS HTTPS.
pub fn query_remote_privacy(
    host_ip: &str,
    https_port: u16,
    identity: &ClientIdentity,
    pinned_server_cert_pem: Option<&str>,
) -> Result<RemotePrivacyResponse, GameStreamError> {
    let effective_https_port = if https_port == 0 {
        DEFAULT_HTTPS_PORT
    } else {
        https_port
    };
    let effective_http_port = effective_https_port
        .checked_add(5)
        .unwrap_or(DEFAULT_HTTP_PORT);
    let client = GameStreamClient::new(
        host_ip,
        effective_http_port,
        effective_https_port,
        identity.clone(),
        pinned_server_cert_pem,
    )?;
    client.query_remote_privacy()
}

/// Updates remote privacy settings (`GET /privacy?...`) on a paired PrismDesk host over pinned mTLS HTTPS.
pub fn set_remote_privacy(
    host_ip: &str,
    https_port: u16,
    identity: &ClientIdentity,
    pinned_server_cert_pem: Option<&str>,
    update: &RemotePrivacyUpdate,
) -> Result<RemotePrivacyResponse, GameStreamError> {
    let effective_https_port = if https_port == 0 {
        DEFAULT_HTTPS_PORT
    } else {
        https_port
    };
    let effective_http_port = effective_https_port
        .checked_add(5)
        .unwrap_or(DEFAULT_HTTP_PORT);
    let client = GameStreamClient::new(
        host_ip,
        effective_http_port,
        effective_https_port,
        identity.clone(),
        pinned_server_cert_pem,
    )?;
    client.set_remote_privacy(update)
}

/// Remote display output descriptor returned by `/prismdesk/displays`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDisplayInfo {
    pub index: usize,
    pub output_name: String,
    pub adapter_name: String,
    #[serde(default)]
    pub monitor_name: String,
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub is_virtual_display: bool,
    pub is_primary: bool,
    #[serde(default)]
    pub is_removable_virtual: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDisplaysResponse {
    pub active_output: Option<String>,
    #[serde(default)]
    pub can_add_virtual: bool,
    #[serde(default)]
    pub added_output: Option<String>,
    #[serde(default)]
    pub removed_output: Option<String>,
    pub displays: Vec<RemoteDisplayInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteFileUploadResult {
    pub saved_name: String,
    pub saved_path: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteCopiedFileEntry {
    pub id: String,
    pub name: String,
    pub size: u64,
}

#[derive(Debug, Clone)]
pub struct RawHttpResponse {
    pub status: u16,
    pub headers: std::collections::HashMap<String, String>,
    pub body: Vec<u8>,
}

/// Persistent HTTP/1.1 Keep-Alive mTLS connection to a paired PrismDesk host,
/// used by low-latency cursor & clipboard long-poll workers so each update takes 1 RTT
/// with zero repeated TLS handshakes.
pub struct PersistentMtlsSession {
    client: GameStreamClient,
    stream: Option<StreamOwned<ClientConnection, TcpStream>>,
    carry: Vec<u8>,
}

impl PersistentMtlsSession {
    /// Report a confirmed route change only to the paired host of this launch.
    pub fn report_stream_route(&mut self, launch_id: u32, derp: bool) -> Result<(), GameStreamError> {
        self.client.connect_timeout = Duration::from_secs(3);
        let path = format!("/prismdesk/route?launch={launch_id}&derp={}", u8::from(derp));
        let resp = self.request_binary("POST", &path, &[], &[], Duration::from_secs(3))?;
        if resp.status != 200 {
            return Err(GameStreamError::Http {
                status: resp.status,
                message: "route update rejected".into(),
            });
        }
        Ok(())
    }

    pub fn new(
        host_ip: &str,
        https_port: u16,
        identity: ClientIdentity,
        pinned_server_cert_pem: Option<&str>,
    ) -> Result<Self, GameStreamError> {
        let effective_https_port = if https_port == 0 {
            DEFAULT_HTTPS_PORT
        } else {
            https_port
        };
        let effective_http_port = effective_https_port
            .checked_add(5)
            .unwrap_or(DEFAULT_HTTP_PORT);
        let client = GameStreamClient::new(
            host_ip,
            effective_http_port,
            effective_https_port,
            identity,
            pinned_server_cert_pem,
        )?;
        Ok(Self {
            client,
            stream: None,
            carry: Vec::new(),
        })
    }

    fn ensure_connected(
        &mut self,
        io_timeout: Duration,
    ) -> Result<&mut StreamOwned<ClientConnection, TcpStream>, GameStreamError> {
        if let Some(ref mut s) = self.stream {
            let _ = s.get_ref().set_read_timeout(Some(io_timeout));
            let _ = s.get_ref().set_write_timeout(Some(io_timeout));
            return Ok(s);
        }
        let s = self.client.open_mtls_stream(io_timeout)?;
        self.carry.clear();
        self.stream = Some(s);
        Ok(self.stream.as_mut().unwrap())
    }

    pub fn disconnect(&mut self) {
        self.stream = None;
        self.carry.clear();
    }

    /// Sends a keep-alive HTTP/1.1 request and reads the exact binary response.
    /// Automatically retries once on stale keep-alive EOF.
    pub fn request_binary(
        &mut self,
        method: &str,
        path: &str,
        extra_headers: &[(&str, &str)],
        body: &[u8],
        io_timeout: Duration,
    ) -> Result<RawHttpResponse, GameStreamError> {
        let had_existing = self.stream.is_some();
        match self.request_binary_once(method, path, extra_headers, body, io_timeout) {
            Ok(resp) => Ok(resp),
            Err(err) if had_existing && matches!(err, GameStreamError::Network(_) | GameStreamError::Tls(_)) => {
                self.disconnect();
                self.request_binary_once(method, path, extra_headers, body, io_timeout)
            }
            Err(err) => {
                if matches!(err, GameStreamError::Network(_) | GameStreamError::Tls(_)) {
                    self.disconnect();
                }
                Err(err)
            }
        }
    }

    fn request_binary_once(
        &mut self,
        method: &str,
        path: &str,
        extra_headers: &[(&str, &str)],
        body: &[u8],
        io_timeout: Duration,
    ) -> Result<RawHttpResponse, GameStreamError> {
        let host_hdr = format_host_port(&self.client.host, self.client.https_port);
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: PrismDesk/0.1\r\nConnection: keep-alive\r\nContent-Length: {}\r\n",
            body.len()
        );
        for (k, v) in extra_headers {
            req.push_str(k);
            req.push_str(": ");
            req.push_str(v);
            req.push_str("\r\n");
        }
        req.push_str("\r\n");

        let _ = self.ensure_connected(io_timeout)?;
        let stream = self.stream.as_mut().unwrap();
        stream
            .write_all(req.as_bytes())
            .map_err(|e| classify_https_io_error("HTTPS write", e))?;
        if !body.is_empty() {
            stream
                .write_all(body)
                .map_err(|e| classify_https_io_error("HTTPS body write", e))?;
        }
        stream
            .flush()
            .map_err(|e| classify_https_io_error("HTTPS flush", e))?;

        let resp = read_keepalive_http_response(stream, &mut self.carry)?;
        let server_closed = resp
            .headers
            .get("connection")
            .map(|v| v.eq_ignore_ascii_case("close"))
            .unwrap_or(false);
        if server_closed {
            self.disconnect();
        }
        Ok(resp)
    }
}

fn read_keepalive_http_response<R: Read>(
    reader: &mut R,
    carry: &mut Vec<u8>,
) -> Result<RawHttpResponse, GameStreamError> {
    const MAX_RESP_BYTES: usize = 24 * 1024 * 1024;
    let mut buf = [0u8; 8192];

    let header_end = loop {
        if let Some(pos) = carry.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        match reader.read(&mut buf) {
            Ok(0) => {
                return Err(GameStreamError::Network(
                    "HTTP keep-alive connection closed before headers".to_string(),
                ));
            }
            Ok(n) => {
                carry.extend_from_slice(&buf[..n]);
                if carry.len() > 64 * 1024 {
                    return Err(GameStreamError::Http {
                        status: 500,
                        message: "HTTP response headers exceeded 64 KiB".to_string(),
                    });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(GameStreamError::Network(format!("HTTP header read: {e}"))),
        }
    };

    let head_str = String::from_utf8_lossy(&carry[..header_end]).into_owned();
    let mut lines = head_str.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);

    let mut headers = std::collections::HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > MAX_RESP_BYTES {
        return Err(GameStreamError::Http {
            status: 413,
            message: "HTTP binary response exceeded 24 MiB limit".to_string(),
        });
    }

    carry.drain(..header_end + 4);
    while carry.len() < content_length {
        match reader.read(&mut buf) {
            Ok(0) => {
                return Err(GameStreamError::Network(
                    "HTTP keep-alive EOF before Content-Length completed".to_string(),
                ));
            }
            Ok(n) => carry.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(GameStreamError::Network(format!("HTTP body read: {e}"))),
        }
    }

    let body = if content_length > 0 {
        let rest = carry.split_off(content_length);
        std::mem::replace(carry, rest)
    } else {
        Vec::new()
    };

    Ok(RawHttpResponse {
        status,
        headers,
        body,
    })
}

impl GameStreamClient {
    pub(crate) fn open_mtls_stream(
        &self,
        io_timeout: Duration,
    ) -> Result<StreamOwned<ClientConnection, TcpStream>, GameStreamError> {
        let tcp = self.connect_tcp(self.https_port, io_timeout)?;

        let verifier = Arc::new(PinnedServerCertVerifier {
            expected_der: self.pinned_server_cert_der.clone(),
            observed_der: Arc::new(Mutex::new(None)),
        });

        let client_cert = CertificateDer::from(self.identity.cert_der.clone());
        let client_key =
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.identity.key_der.clone()));

        let provider = Arc::new(ring_crypto_provider());
        let tls_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| GameStreamError::Tls(format!("TLS protocol config: {e}")))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(vec![client_cert], client_key)
            .map_err(|e| GameStreamError::Tls(format!("client mTLS cert setup: {e}")))?;

        let server_name = ServerName::try_from(self.host.clone())
            .or_else(|_| ServerName::try_from("prismdesk.local"))
            .map_err(|e| GameStreamError::Tls(format!("server name: {e}")))?;

        let conn = ClientConnection::new(Arc::new(tls_config), server_name)
            .map_err(|e| GameStreamError::Tls(format!("TLS connection init: {e}")))?;
        Ok(StreamOwned::new(conn, tcp))
    }
}

/// Queries available attached displays on a paired PrismDesk host (`GET /prismdesk/displays`).
pub fn list_remote_displays(
    host_ip: &str,
    https_port: u16,
    identity: &ClientIdentity,
    pinned_server_cert_pem: Option<&str>,
) -> Result<RemoteDisplaysResponse, GameStreamError> {
    let mut sess = PersistentMtlsSession::new(
        host_ip,
        https_port,
        identity.clone(),
        pinned_server_cert_pem,
    )?;
    let resp = sess.request_binary("GET", "/prismdesk/displays", &[], &[], Duration::from_secs(8))?;
    if resp.status == 404 {
        return Err(GameStreamError::Http {
            status: 404,
            message: "remote host does not support /prismdesk/displays".to_string(),
        });
    }
    if !(200..300).contains(&resp.status) {
        return Err(GameStreamError::Http {
            status: resp.status,
            message: String::from_utf8_lossy(&resp.body).into_owned(),
        });
    }
    serde_json::from_slice(&resp.body)
        .map_err(|e| GameStreamError::Protocol(format!("parse /prismdesk/displays JSON: {e}")))
}

/// Switches the active captured monitor on a paired PrismDesk host (`POST /prismdesk/displays?output=...`).
pub fn select_remote_display(
    host_ip: &str,
    https_port: u16,
    identity: &ClientIdentity,
    pinned_server_cert_pem: Option<&str>,
    output_name: &str,
) -> Result<RemoteDisplaysResponse, GameStreamError> {
    let mut sess = PersistentMtlsSession::new(
        host_ip,
        https_port,
        identity.clone(),
        pinned_server_cert_pem,
    )?;
    let path = format!("/prismdesk/displays?output={}", url_encode(output_name));
    let resp = sess.request_binary("POST", &path, &[], &[], Duration::from_secs(8))?;
    if !(200..300).contains(&resp.status) {
        return Err(GameStreamError::Http {
            status: resp.status,
            message: String::from_utf8_lossy(&resp.body).into_owned(),
        });
    }
    serde_json::from_slice(&resp.body)
        .map_err(|e| GameStreamError::Protocol(format!("parse /prismdesk/displays JSON: {e}")))
}

/// Dynamically adds an extra SudoVDA virtual extended display on the remote host
/// (`POST /prismdesk/displays?action=add_virtual&width=...&height=...&fps=...`).
pub fn add_remote_virtual_display(
    host_ip: &str,
    https_port: u16,
    identity: &ClientIdentity,
    pinned_server_cert_pem: Option<&str>,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<RemoteDisplaysResponse, GameStreamError> {
    let mut sess = PersistentMtlsSession::new(
        host_ip,
        https_port,
        identity.clone(),
        pinned_server_cert_pem,
    )?;
    let path = format!(
        "/prismdesk/displays?action=add_virtual&width={}&height={}&fps={}",
        width.max(800),
        height.max(600),
        fps.clamp(30, 240)
    );
    let resp = sess.request_binary("POST", &path, &[], &[], Duration::from_secs(12))?;
    if !(200..300).contains(&resp.status) {
        return Err(GameStreamError::Http {
            status: resp.status,
            message: String::from_utf8_lossy(&resp.body).into_owned(),
        });
    }
    serde_json::from_slice(&resp.body)
        .map_err(|e| GameStreamError::Protocol(format!("parse /prismdesk/displays JSON: {e}")))
}

/// Removes a user-added extra SudoVDA virtual extended display on the remote host
/// (`POST /prismdesk/displays?action=remove_virtual[&output=...]`).
pub fn remove_remote_virtual_display(
    host_ip: &str,
    https_port: u16,
    identity: &ClientIdentity,
    pinned_server_cert_pem: Option<&str>,
    output_name: Option<&str>,
) -> Result<RemoteDisplaysResponse, GameStreamError> {
    let mut sess = PersistentMtlsSession::new(
        host_ip,
        https_port,
        identity.clone(),
        pinned_server_cert_pem,
    )?;
    let path = match output_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => format!(
            "/prismdesk/displays?action=remove_virtual&output={}",
            url_encode(name)
        ),
        None => "/prismdesk/displays?action=remove_virtual".to_string(),
    };
    let resp = sess.request_binary("POST", &path, &[], &[], Duration::from_secs(10))?;
    if !(200..300).contains(&resp.status) {
        return Err(GameStreamError::Http {
            status: resp.status,
            message: String::from_utf8_lossy(&resp.body).into_owned(),
        });
    }
    serde_json::from_slice(&resp.body)
        .map_err(|e| GameStreamError::Protocol(format!("parse /prismdesk/displays JSON: {e}")))
}

/// Streams a local file directly over mTLS HTTPS (`POST /prismdesk/files/upload?name=...`)
/// into the remote host user's `Desktop\PrismDesk传输` folder.
pub fn upload_file_to_remote(
    host_ip: &str,
    https_port: u16,
    identity: &ClientIdentity,
    pinned_server_cert_pem: Option<&str>,
    local_path: &std::path::Path,
) -> Result<RemoteFileUploadResult, GameStreamError> {
    let meta = std::fs::metadata(local_path).map_err(|e| {
        GameStreamError::Protocol(format!("cannot read {}: {e}", local_path.display()))
    })?;
    if !meta.is_file() {
        return Err(GameStreamError::Protocol(format!(
            "{} is not a regular file",
            local_path.display()
        )));
    }
    let file_size = meta.len();
    let filename = local_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| GameStreamError::Protocol("invalid local filename".to_string()))?;

    let effective_https_port = if https_port == 0 {
        DEFAULT_HTTPS_PORT
    } else {
        https_port
    };
    let effective_http_port = effective_https_port
        .checked_add(5)
        .unwrap_or(DEFAULT_HTTP_PORT);
    let client = GameStreamClient::new(
        host_ip,
        effective_http_port,
        effective_https_port,
        identity.clone(),
        pinned_server_cert_pem,
    )?;

    let mut tls = client.open_mtls_stream(Duration::from_secs(60))?;
    let host_hdr = format_host_port(&client.host, client.https_port);
    let encoded_name = url_encode(filename);
    let req_head = format!(
        "POST /prismdesk/files/upload?name={encoded_name} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: PrismDesk/0.1\r\nContent-Type: application/octet-stream\r\nContent-Length: {file_size}\r\nConnection: close\r\n\r\n"
    );
    tls.write_all(req_head.as_bytes())
        .map_err(|e| classify_https_io_error("upload header write", e))?;

    let mut file = std::fs::File::open(local_path).map_err(|e| {
        GameStreamError::Protocol(format!("open {} failed: {e}", local_path.display()))
    })?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut remaining = file_size;
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let n = file
            .read(&mut buf[..to_read])
            .map_err(|e| GameStreamError::Protocol(format!("read local file: {e}")))?;
        if n == 0 {
            break;
        }
        tls.write_all(&buf[..n])
            .map_err(|e| classify_https_io_error("upload stream write", e))?;
        remaining -= n as u64;
    }
    tls.flush()
        .map_err(|e| classify_https_io_error("upload stream flush", e))?;

    let body = read_http_response_body(&mut tls)?;
    serde_json::from_str(&body)
        .map_err(|e| GameStreamError::Protocol(format!("parse upload JSON: {e}")))
}

/// Lists regular files currently copied onto the remote host's clipboard (`GET /prismdesk/files/copied`).
pub fn list_remote_copied_files(
    host_ip: &str,
    https_port: u16,
    identity: &ClientIdentity,
    pinned_server_cert_pem: Option<&str>,
) -> Result<Vec<RemoteCopiedFileEntry>, GameStreamError> {
    let mut sess = PersistentMtlsSession::new(
        host_ip,
        https_port,
        identity.clone(),
        pinned_server_cert_pem,
    )?;
    let resp = sess.request_binary(
        "GET",
        "/prismdesk/files/copied",
        &[],
        &[],
        Duration::from_secs(8),
    )?;
    if !(200..300).contains(&resp.status) {
        return Err(GameStreamError::Http {
            status: resp.status,
            message: String::from_utf8_lossy(&resp.body).into_owned(),
        });
    }
    #[derive(Deserialize)]
    struct CopiedResp {
        files: Vec<RemoteCopiedFileEntry>,
    }
    let parsed: CopiedResp = serde_json::from_slice(&resp.body)
        .map_err(|e| GameStreamError::Protocol(format!("parse copied files JSON: {e}")))?;
    Ok(parsed.files)
}

/// Downloads a remote clipboard-copied file token (`GET /prismdesk/files/download?id=...`)
/// streaming directly to `dest_dir` without buffering the whole file in RAM.
pub fn download_remote_copied_file(
    host_ip: &str,
    https_port: u16,
    identity: &ClientIdentity,
    pinned_server_cert_pem: Option<&str>,
    file_id: &str,
    fallback_name: &str,
    dest_dir: &std::path::Path,
) -> Result<std::path::PathBuf, GameStreamError> {
    let effective_https_port = if https_port == 0 {
        DEFAULT_HTTPS_PORT
    } else {
        https_port
    };
    let effective_http_port = effective_https_port
        .checked_add(5)
        .unwrap_or(DEFAULT_HTTP_PORT);
    let client = GameStreamClient::new(
        host_ip,
        effective_http_port,
        effective_https_port,
        identity.clone(),
        pinned_server_cert_pem,
    )?;

    let mut tls = client.open_mtls_stream(Duration::from_secs(60))?;
    let host_hdr = format_host_port(&client.host, client.https_port);
    let req = format!(
        "GET /prismdesk/files/download?id={} HTTP/1.1\r\nHost: {host_hdr}\r\nUser-Agent: PrismDesk/0.1\r\nConnection: close\r\n\r\n",
        url_encode(file_id)
    );
    tls.write_all(req.as_bytes())
        .map_err(|e| classify_https_io_error("download req write", e))?;
    tls.flush()
        .map_err(|e| classify_https_io_error("download req flush", e))?;

    // Read headers first
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = tls
            .read(&mut chunk)
            .map_err(|e| GameStreamError::Network(format!("download header read: {e}")))?;
        if n == 0 {
            return Err(GameStreamError::Network("download EOF before headers".to_string()));
        }
        raw.extend_from_slice(&chunk[..n]);
        if raw.len() > 64 * 1024 {
            return Err(GameStreamError::Http {
                status: 500,
                message: "download headers too large".to_string(),
            });
        }
    };

    let head_str = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = head_str.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    let mut content_length: Option<u64> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse::<u64>().ok();
            }
        }
    }
    if !(200..300).contains(&status) {
        return Err(GameStreamError::Http {
            status,
            message: format!("download failed with HTTP {status}"),
        });
    }

    std::fs::create_dir_all(dest_dir)
        .map_err(|e| GameStreamError::Protocol(format!("create download dir: {e}")))?;
    let safe_leaf = fallback_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("downloaded_file")
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect::<String>();
    let target_name = if safe_leaf.trim().is_empty() || safe_leaf == "." || safe_leaf == ".." {
        "downloaded_file".to_string()
    } else {
        safe_leaf
    };
    let mut target_path = dest_dir.join(&target_name);
    if target_path.exists() {
        let p = std::path::Path::new(&target_name);
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(&target_name);
        let ext = p.extension().and_then(|s| s.to_str());
        for idx in 1..=9999 {
            let candidate = match ext {
                Some(e) if !e.is_empty() => dest_dir.join(format!("{stem} ({idx}).{e}")),
                _ => dest_dir.join(format!("{stem} ({idx})")),
            };
            if !candidate.exists() {
                target_path = candidate;
                break;
            }
        }
    }

    let mut out_file = std::fs::File::create(&target_path)
        .map_err(|e| GameStreamError::Protocol(format!("create download file: {e}")))?;
    let leftover = &raw[header_end + 4..];
    let mut written: u64 = 0;
    if !leftover.is_empty() {
        out_file
            .write_all(leftover)
            .map_err(|e| GameStreamError::Protocol(format!("write download file: {e}")))?;
        written += leftover.len() as u64;
    }

    let mut buf = vec![0u8; 64 * 1024];
    loop {
        if let Some(total) = content_length {
            if written >= total {
                break;
            }
        }
        match tls.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let to_write = match content_length {
                    Some(total) => ((total - written) as usize).min(n),
                    None => n,
                };
                if to_write > 0 {
                    out_file
                        .write_all(&buf[..to_write])
                        .map_err(|e| GameStreamError::Protocol(format!("write download file: {e}")))?;
                    written += to_write as u64;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(GameStreamError::Network(format!("download read: {e}"))),
        }
    }
    let _ = out_file.flush();
    Ok(target_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_power_action_validation_accepts_known_and_rejects_unknown() {
        assert_eq!(validate_remote_power_action("shutdown").unwrap(), "shutdown");
        assert_eq!(validate_remote_power_action(" REBOOT ").unwrap(), "reboot");
        assert_eq!(validate_remote_power_action("Lock").unwrap(), "lock");
        assert_eq!(
            validate_remote_power_action("cancel_shutdown").unwrap(),
            "cancel_shutdown"
        );
        assert_eq!(validate_remote_power_action("sas").unwrap(), "sas");
        assert_eq!(validate_remote_power_action("ctrl_alt_del").unwrap(), "sas");
        assert!(validate_remote_power_action("").is_err());
        assert!(validate_remote_power_action("hibernate").is_err());
        assert!(validate_remote_power_action("shutdown;whoami").is_err());
    }

    #[test]
    fn remote_power_delay_normalization_clamps_safely() {
        assert_eq!(normalize_remote_power_delay("shutdown", 0), 5);
        assert_eq!(normalize_remote_power_delay("shutdown", 5), 5);
        assert_eq!(normalize_remote_power_delay("reboot", 99_999), 3600);
        assert_eq!(normalize_remote_power_delay("lock", 10), 0);
        assert_eq!(normalize_remote_power_delay("cancel_shutdown", 10), 0);
    }

    #[test]
    fn parses_remote_power_xml_success_and_rejection() {
        let ok_xml = r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><action>shutdown</action><accepted>1</accepted><delay>5</delay><message>远端主机将在 5 秒后关机</message></root>"#;
        let parsed = parse_remote_power_xml(ok_xml, "shutdown", 5).unwrap();
        assert_eq!(parsed.action, "shutdown");
        assert!(parsed.accepted);
        assert_eq!(parsed.delay_secs, 5);
        assert_eq!(parsed.message, "远端主机将在 5 秒后关机");

        let not_accepted_xml = r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><action>cancel_shutdown</action><accepted>0</accepted><delay>0</delay><message>当前没有待取消的关机计划</message></root>"#;
        let parsed_no = parse_remote_power_xml(not_accepted_xml, "cancel_shutdown", 0).unwrap();
        assert!(!parsed_no.accepted);
        assert_eq!(parsed_no.delay_secs, 0);
        assert_eq!(parsed_no.message, "当前没有待取消的关机计划");

        let err_xml = r#"<?xml version="1.0" encoding="utf-8"?><root status_code="403" status_message="Client certificate not paired"><accepted>0</accepted></root>"#;
        let err = parse_remote_power_xml(err_xml, "shutdown", 5).unwrap_err();
        assert!(err.to_string().contains("403"));
        assert!(err.to_string().contains("Client certificate not paired"));

        let missing_accepted = r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"></root>"#;
        assert!(parse_remote_power_xml(missing_accepted, "shutdown", 5).is_err());
    }

    #[test]
    fn builds_remote_privacy_query_paths_cleanly() {
        let query_only = build_remote_privacy_path("0123456789abcdef", "uuid-1", None);
        assert_eq!(query_only, "/privacy?uniqueid=0123456789abcdef&uuid=uuid-1");

        let all_on = build_remote_privacy_path(
            "0123456789abcdef",
            "uuid-2",
            Some(&RemotePrivacyUpdate::all(true)),
        );
        assert_eq!(
            all_on,
            "/privacy?all=1&uniqueid=0123456789abcdef&uuid=uuid-2"
        );

        let selective = build_remote_privacy_path(
            "0123456789abcdef",
            "uuid-3",
            Some(&RemotePrivacyUpdate {
                blackout: Some(true),
                mute: Some(true),
                block_input: Some(false),
                lock_on_disconnect: Some(true),
                all: None,
            }),
        );
        assert_eq!(
            selective,
            "/privacy?blackout=1&mute=1&block_input=0&lock_on_disconnect=1&uniqueid=0123456789abcdef&uuid=uuid-3"
        );
    }

    #[test]
    fn parses_remote_privacy_xml_active_inactive_and_errors() {
        let active_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <privacy_active>1</privacy_active>
  <blackout_active>1</blackout_active>
  <blackout_ready>1</blackout_ready>
  <mute_active>1</mute_active>
  <mute_mode>virtual_sink</mute_mode>
  <client_audio_preserved>1</client_audio_preserved>
  <input_blocked>1</input_blocked>
  <lock_on_disconnect>1</lock_on_disconnect>
  <message>隐私防窥模式已开启 &amp; 音频已切换至虚拟声卡</message>
</root>"#;
        let parsed = parse_remote_privacy_xml(active_xml).unwrap();
        assert!(parsed.privacy_active);
        assert!(parsed.blackout_active);
        assert!(parsed.blackout_ready);
        assert!(parsed.mute_active);
        assert_eq!(parsed.mute_mode, "virtual_sink");
        assert!(parsed.client_audio_preserved);
        assert!(parsed.input_blocked);
        assert!(parsed.lock_on_disconnect);
        assert_eq!(parsed.message, "隐私防窥模式已开启 & 音频已切换至虚拟声卡");

        let inactive_xml = r#"<root status_code="200"><privacy_active>0</privacy_active><blackout_active>0</blackout_active><blackout_ready>0</blackout_ready><mute_active>0</mute_active><mute_mode>off</mute_mode><client_audio_preserved>0</client_audio_preserved><input_blocked>0</input_blocked><lock_on_disconnect>0</lock_on_disconnect><message>隐私模式已关闭</message></root>"#;
        let parsed_off = parse_remote_privacy_xml(inactive_xml).unwrap();
        assert!(!parsed_off.privacy_active);
        assert!(!parsed_off.blackout_active);
        assert_eq!(parsed_off.mute_mode, "off");
        assert_eq!(parsed_off.message, "隐私模式已关闭");

        let not_found_xml = r#"<root status_code="404" status_message="Not Found"></root>"#;
        let err_404 = parse_remote_privacy_xml(not_found_xml).unwrap_err();
        assert!(err_404.is_not_found());

        let forbidden_xml = r#"<root status_code="403" status_message="Client certificate not paired"></root>"#;
        let err_403 = parse_remote_privacy_xml(forbidden_xml).unwrap_err();
        assert!(!err_403.is_not_found());
        assert!(err_403.to_string().contains("403"));
        assert!(err_403.to_string().contains("Client certificate not paired"));

        let missing_tag = r#"<root status_code="200"><message>ok</message></root>"#;
        assert!(parse_remote_privacy_xml(missing_tag).is_err());
    }

    #[test]
    fn resume_and_launch_query_paths_preserve_appid_mode_and_hdr() {
        let params = LaunchParameters {
            initial_derp: false,
            app_id: 2,
            width: 2560,
            height: 1440,
            fps: 144,
            bitrate_kbps: 80_000,
            hdr: true,
            local_audio: false,
            audio_configuration: ffi::AUDIO_CONFIGURATION_STEREO,
            rikey: [0xAB; 16],
            rikey_id: 42,
            origin_hosts: Vec::new(),
        };

        let resume_path = build_launch_or_resume_path(
            true,
            "0123456789abcdef",
            "uuid-res",
            &params,
            "&corever=1",
        );
        assert!(resume_path.starts_with("/resume?"));
        assert!(resume_path.contains("appid=2"));
        assert!(resume_path.contains("mode=2560x1440x144"));
        assert!(resume_path.contains("hdrMode=1"));
        assert!(resume_path.contains("rikeyid=42"));
        assert!(resume_path.ends_with("&corever=1"));

        let mut sdr_params = params;
        sdr_params.hdr = false;
        sdr_params.width = 1920;
        sdr_params.height = 1080;
        sdr_params.fps = 60;
        let launch_path = build_launch_or_resume_path(
            false,
            "0123456789abcdef",
            "uuid-lnc",
            &sdr_params,
            "&corever=1",
        );
        assert!(launch_path.starts_with("/launch?"));
        assert!(launch_path.contains("appid=2"));
        assert!(launch_path.contains("mode=1920x1080x60"));
        assert!(launch_path.contains("hdrMode=0"));
    }

    #[test]
    fn https_io_timeouts_classify_as_network_not_tls() {
        let timed_out = std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "connection attempt timed out",
        );
        let mapped_timeout = classify_https_io_error("HTTPS write", timed_out);
        assert!(
            matches!(mapped_timeout, GameStreamError::Network(_)),
            "TimedOut must map to GameStreamError::Network, got: {mapped_timeout:?}"
        );
        assert!(mapped_timeout.is_network_timeout());
        assert!(mapped_timeout.to_string().contains("timed out"));

        let would_block = std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "socket would block",
        );
        let mapped_wb = classify_https_io_error("HTTPS flush", would_block);
        assert!(
            matches!(mapped_wb, GameStreamError::Network(_)),
            "WouldBlock must map to GameStreamError::Network, got: {mapped_wb:?}"
        );
        assert!(mapped_wb.is_network_timeout());

        // Windows WSAETIMEDOUT (os error 10060) may surface via raw OS error with locale-specific text.
        let wsa_10060 = std::io::Error::from_raw_os_error(10060);
        let mapped_10060 = classify_https_io_error("HTTPS write", wsa_10060);
        assert!(
            matches!(mapped_10060, GameStreamError::Network(_)),
            "os error 10060 must map to GameStreamError::Network, got: {mapped_10060:?}"
        );
        assert!(mapped_10060.is_network_timeout());
        assert!(mapped_10060.to_string().contains("timed out"));

        // Real TLS certificate / handshake errors (InvalidData) must remain GameStreamError::Tls.
        let cert_err = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid peer certificate: pinned certificate mismatch",
        );
        let mapped_tls = classify_https_io_error("HTTPS write", cert_err);
        assert!(
            matches!(mapped_tls, GameStreamError::Tls(_)),
            "InvalidData TLS cert error must remain GameStreamError::Tls, got: {mapped_tls:?}"
        );
        assert!(!mapped_tls.is_network_timeout());
    }

    #[test]
    fn launch_and_resume_paths_append_sanitized_origin_hosts() {
        let params = LaunchParameters {
            initial_derp: true,
            app_id: 1,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 20_000,
            hdr: false,
            local_audio: false,
            audio_configuration: ffi::AUDIO_CONFIGURATION_STEREO,
            rikey: [0x11; 16],
            rikey_id: 7,
            origin_hosts: vec![
                "uid-a".into(),
                "UID-A".into(), // deduplicated
                "bad id with spaces".into(), // sanitized out
                "uid-b_1".into(),
            ],
        };
        let launch = build_launch_or_resume_path(false, "0123", "u1", &params, "");
        assert!(launch.contains("&prismdesk_derp=1"));
        assert!(launch.contains("&prismdesk_origin_hosts=uid-a,uid-b_1"));
        let resume = build_launch_or_resume_path(true, "0123", "u1", &params, "");
        assert!(resume.contains("&prismdesk_derp=1"));
        assert!(resume.contains("&prismdesk_origin_hosts=uid-a,uid-b_1"));
    }
}
