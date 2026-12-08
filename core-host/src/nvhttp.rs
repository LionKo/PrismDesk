use crate::cert::{der_to_pem_certificate, sha256_fingerprint_hex, HostIdentity, PairingManager};
use crate::encoder::{HostEncoderCapabilities, HostVideoCodec};
use crate::log_ring::HostLogRing;
use crate::power::{default_power_executor, PowerAction, PowerExecutor};
use crate::privacy::{HostPrivacyCoordinator, RemotePrivacyParams};
use crate::stream::{SessionCleanupReason, StreamSessionConfig, StreamingSessionManager};
use crate::tailscale_whois::{
    verify_same_tailscale_owner_live, verify_same_tailscale_owner_via_net_ipc_port,
    VerifiedTailscalePeer,
};
use crate::vda::VirtualDisplayManager;
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    DigitallySignedStruct, DistinguishedName, Error as RustlsError, ServerConfig, SignatureScheme,
};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;

/// Injectable verifier checking whether an incoming socket IP belongs to a Tailscale peer
/// owned by the exact same Tailscale account as this host.
pub type TailscaleOwnerVerifier =
    Arc<dyn Fn(IpAddr) -> Result<VerifiedTailscalePeer, String> + Send + Sync>;

pub fn default_tailscale_verifier() -> TailscaleOwnerVerifier {
    Arc::new(verify_same_tailscale_owner_live)
}

/// Shared state for the headless GameStream HTTP (`47989`) + HTTPS (`47984`) servers.
/// ZERO WebUI (`47990`), ZERO admin password, ZERO `sunshine.conf`.
#[derive(Clone)]
pub struct NvHttpState {
    pub hostname: String,
    pub http_port: u16,
    pub https_port: u16,
    pub rtsp_port: u16,
    pub video_port: u16,
    pub control_port: u16,
    pub audio_port: u16,
    pub identity: HostIdentity,
    pub pairing: PairingManager,
    pub encoder_caps: HostEncoderCapabilities,
    pub vda: Arc<VirtualDisplayManager>,
    pub privacy: Arc<HostPrivacyCoordinator>,
    pub sessions: StreamingSessionManager,
    pub logs: HostLogRing,
    pub pair_wait_timeout_secs: u64,
    pub auto_pair_same_tailnet: Arc<AtomicBool>,
    pub tailscale_verifier: TailscaleOwnerVerifier,
}

impl NvHttpState {
    pub fn engine_auto_pair_enabled(&self) -> bool {
        self.auto_pair_same_tailnet.load(Ordering::Relaxed)
    }
}

/// Custom rustls ClientCertVerifier for Moonlight/GameStream mTLS:
/// Moonlight clients present self-signed client certificates; we verify TLS handshake
/// proof-of-possession against the presented certificate's public key and verify its
/// exact SHA-256 fingerprint against `PairingManager` at the GameStream HTTP layer.
#[derive(Debug)]
struct GameStreamClientCertVerifier {
    algs: WebPkiSupportedAlgorithms,
}

impl ClientCertVerifier for GameStreamClientCertVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn client_auth_mandatory(&self) -> bool {
        false
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, RustlsError> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

pub fn build_tls_acceptor(identity: &HostIdentity) -> Result<TlsAcceptor, String> {
    let mut cert_reader = std::io::BufReader::new(identity.cert_pem.as_bytes());
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("failed to parse host cert PEM: {e}"))?;

    let mut key_reader = std::io::BufReader::new(identity.key_pem.as_bytes());
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut key_reader)
        .map_err(|e| format!("failed to parse host key PEM: {e}"))?
        .ok_or_else(|| "no private key found in host_key.pem".to_string())?;

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = Arc::new(GameStreamClientCertVerifier {
        algs: provider.signature_verification_algorithms,
    });
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS protocol config error: {e}"))?
        .with_client_cert_verifier(verifier)
        .with_single_cert(certs, key)
        .map_err(|e| format!("TLS cert/key config error: {e}"))?;

    Ok(TlsAcceptor::from(Arc::new(config)))
}

pub async fn serve_http(
    listener: TcpListener,
    state: NvHttpState,
    shutdown: watch::Receiver<bool>,
) {
    serve_http_with_power_executor(listener, state, shutdown, default_power_executor()).await;
}

pub async fn serve_http_with_power_executor(
    listener: TcpListener,
    state: NvHttpState,
    mut shutdown: watch::Receiver<bool>,
    power_executor: PowerExecutor,
) {
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
            }
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else { continue; };
                let local_ip = stream
                    .local_addr()
                    .map(|a| a.ip())
                    .unwrap_or_else(|_| peer.ip());
                let st = state.clone();
                let pexec = power_executor.clone();
                tokio::spawn(async move {
                    handle_http_connection(stream, peer, local_ip, false, None, None, st, pexec).await;
                });
            }
        }
    }
}

pub async fn serve_https(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    state: NvHttpState,
    shutdown: watch::Receiver<bool>,
) {
    serve_https_with_power_executor(listener, acceptor, state, shutdown, default_power_executor())
        .await;
}

pub async fn serve_https_with_power_executor(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    state: NvHttpState,
    mut shutdown: watch::Receiver<bool>,
    power_executor: PowerExecutor,
) {
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
            }
            accepted = listener.accept() => {
                let Ok((tcp, peer)) = accepted else { continue; };
                let local_ip = tcp
                    .local_addr()
                    .map(|a| a.ip())
                    .unwrap_or_else(|_| peer.ip());
                let acc = acceptor.clone();
                let st = state.clone();
                let pexec = power_executor.clone();
                tokio::spawn(async move {
                    match acc.accept(tcp).await {
                        Ok(tls) => {
                            let (client_fp, client_cert_der) = match tls
                                .get_ref()
                                .1
                                .peer_certificates()
                                .and_then(|certs| certs.first())
                            {
                                Some(cert) => {
                                    let der = cert.as_ref().to_vec();
                                    let fp = sha256_fingerprint_hex(&der);
                                    (Some(fp), Some(der))
                                }
                                None => (None, None),
                            };
                            handle_http_connection(
                                tls,
                                peer,
                                local_ip,
                                true,
                                client_fp,
                                client_cert_der,
                                st,
                                pexec,
                            )
                            .await;
                        }
                        Err(e) => {
                            st.logs.debug("nvhttp", format!("HTTPS handshake failed from {peer}: {e}"));
                        }
                    }
                });
            }
        }
    }
}

const MAX_HTTP_REQUEST_BYTES: usize = 64 * 1024;
const HTTP_READ_TIMEOUT_SECS: u64 = 10;

/// Loops `stream.read()` until the full HTTP request headers (`\r\n\r\n` or `\n\n`) and any
/// `Content-Length` body have arrived, preventing silent truncation over Tailscale MTU or split TLS records.
pub async fn read_full_http_request<S>(stream: &mut S) -> Option<String>
where
    S: AsyncRead + Unpin,
{
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];

    let header_end = tokio::time::timeout(
        std::time::Duration::from_secs(HTTP_READ_TIMEOUT_SECS),
        async {
            loop {
                let n = stream.read(&mut chunk).await.ok()?;
                if n == 0 {
                    // Peer closed connection after sending headers/request line without trailing CRLFCRLF?
                    return if raw.is_empty() { None } else { Some(raw.len()) };
                }
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() > MAX_HTTP_REQUEST_BYTES {
                    return None;
                }
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    return Some(pos + 4);
                }
                if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
                    return Some(pos + 2);
                }
            }
        },
    )
    .await
    .ok()??;

    let head_str = String::from_utf8_lossy(&raw[..header_end]);
    let content_len = head_str
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("content-length") {
                v.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);

    let expected_total = header_end.saturating_add(content_len);
    if expected_total > MAX_HTTP_REQUEST_BYTES {
        return None;
    }

    if raw.len() < expected_total {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(HTTP_READ_TIMEOUT_SECS),
            async {
                while raw.len() < expected_total {
                    match stream.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => raw.extend_from_slice(&chunk[..n]),
                    }
                }
            },
        )
        .await;
    }

    Some(String::from_utf8_lossy(&raw).into_owned())
}

async fn handle_http_connection<S>(
    mut stream: S,
    peer: SocketAddr,
    local_ip: std::net::IpAddr,
    is_https: bool,
    client_cert_fp: Option<String>,
    client_cert_der: Option<Vec<u8>>,
    state: NvHttpState,
    power_executor: PowerExecutor,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Some(req_text) = read_full_http_request(&mut stream).await else {
        return;
    };
    let Some(first_line) = req_text.lines().next() else {
        return;
    };
    let mut parts = first_line.split_whitespace();
    let _method = parts.next().unwrap_or("GET");
    let raw_target = parts.next().unwrap_or("/");
    let (path, query_str) = raw_target.split_once('?').unwrap_or((raw_target, ""));
    let query = parse_query(query_str);

    // Note: ALL HTTP proxy headers (X-Forwarded-For, etc.) are intentionally ignored;
    // authorization uses strictly the OS socket `peer.ip()`.
    let (status_code, xml_body) = dispatch_gamestream_request_with_power_executor(
        path,
        &query,
        peer,
        local_ip,
        is_https,
        client_cert_fp.as_deref(),
        client_cert_der.as_deref(),
        &state,
        &power_executor,
    )
    .await;

    let status_text = match status_code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Internal Server Error",
    };

    let response = format!(
        "HTTP/1.1 {status_code} {status_text}\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        xml_body.len(),
        xml_body
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

pub async fn dispatch_gamestream_request(
    path: &str,
    query: &HashMap<String, String>,
    peer: SocketAddr,
    local_ip: std::net::IpAddr,
    is_https: bool,
    client_cert_fp: Option<&str>,
    client_cert_der: Option<&[u8]>,
    state: &NvHttpState,
) -> (u16, String) {
    let executor = default_power_executor();
    dispatch_gamestream_request_with_power_executor(
        path,
        query,
        peer,
        local_ip,
        is_https,
        client_cert_fp,
        client_cert_der,
        state,
        &executor,
    )
    .await
}

pub async fn dispatch_gamestream_request_with_power_executor(
    path: &str,
    query: &HashMap<String, String>,
    peer: SocketAddr,
    local_ip: std::net::IpAddr,
    is_https: bool,
    client_cert_fp: Option<&str>,
    client_cert_der: Option<&[u8]>,
    state: &NvHttpState,
    power_executor: &PowerExecutor,
) -> (u16, String) {
    let client_paired = is_https
        && client_cert_fp.is_some_and(|fp| state.pairing.is_fingerprint_paired(fp));

    match path {
        "/serverinfo" => (200, build_serverinfo_xml(state, client_paired)),
        "/pair" => handle_pair_endpoint(query, peer, is_https, client_cert_fp, state).await,
        "/prismdesk/autopair" => {
            handle_autopair_endpoint(query, peer, is_https, client_cert_fp, client_cert_der, state)
                .await
        }
        "/unpair" => {
            if let Some(uid) = query.get("uniqueid") {
                let _ = state.pairing.revoke_client(uid);
            }
            if let Some(fp) = client_cert_fp {
                let _ = state.pairing.revoke_client(fp);
            }
            (200, r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"></root>"#.to_string())
        }
        "/applist" => {
            if !is_https || !client_paired {
                return (
                    403,
                    r#"<?xml version="1.0" encoding="utf-8"?><root status_code="403" status_message="Client certificate not paired"></root>"#
                        .to_string(),
                );
            }
            (200, build_applist_xml())
        }
        "/launch" | "/resume" => {
            if !is_https || !client_paired {
                return (
                    403,
                    r#"<?xml version="1.0" encoding="utf-8"?><root status_code="403" status_message="Client certificate not paired"></root>"#
                        .to_string(),
                );
            }
            handle_launch_or_resume(path == "/resume", query, peer, local_ip, state).await
        }
        "/cancel" => {
            if !is_https || !client_paired {
                return (
                    403,
                    r#"<?xml version="1.0" encoding="utf-8"?><root status_code="403" status_message="Client certificate not paired"></root>"#
                        .to_string(),
                );
            }
            state
                .sessions
                .stop_session_with_reason_async(SessionCleanupReason::Cancelled)
                .await;
            state.logs.info(
                "nvhttp",
                format!("Stream cancelled by {}; teardown completed", peer.ip()),
            );
            (
                200,
                r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><cancel>1</cancel></root>"#
                    .to_string(),
            )
        }
        "/privacy" => {
            handle_privacy_endpoint(query, peer, is_https, client_cert_fp, client_paired, state)
                .await
        }
        "/power" => {
            handle_power_endpoint(
                query,
                peer,
                is_https,
                client_cert_fp,
                client_paired,
                state,
                power_executor,
            )
            .await
        }
        _ => (
            404,
            r#"<?xml version="1.0" encoding="utf-8"?><root status_code="404" status_message="Not Found"></root>"#
                .to_string(),
        ),
    }
}

pub fn build_serverinfo_xml(state: &NvHttpState, paired: bool) -> String {
    let current_game = state.sessions.current_app_id();
    let server_state = if current_game > 0 {
        "PRISMDESK_SERVER_BUSY"
    } else {
        "PRISMDESK_SERVER_FREE"
    };
    let max_luma_hevc = if state.encoder_caps.hevc_8bit {
        1_869_449_984u64
    } else {
        0u64
    };
    let pair_status = if paired { 1 } else { 0 };
    let host_escaped = xml_escape(&state.hostname);

    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <hostname>{host_escaped}</hostname>
  <appversion>7.1.431.-1</appversion>
  <GfeVersion>3.23.0.74</GfeVersion>
  <uniqueid>{}</uniqueid>
  <HttpsPort>{}</HttpsPort>
  <ExternalPort>{}</ExternalPort>
  <MaxLumaPixelsHEVC>{max_luma_hevc}</MaxLumaPixelsHEVC>
  <ServerCodecModeSupport>{}</ServerCodecModeSupport>
  <PairStatus>{pair_status}</PairStatus>
  <currentgame>{current_game}</currentgame>
  <state>{server_state}</state>
  <SupportedDisplayMode>
    <DisplayMode><Width>2560</Width><Height>1440</Height><RefreshRate>60</RefreshRate></DisplayMode>
    <DisplayMode><Width>2560</Width><Height>1440</Height><RefreshRate>120</RefreshRate></DisplayMode>
    <DisplayMode><Width>1920</Width><Height>1080</Height><RefreshRate>60</RefreshRate></DisplayMode>
  </SupportedDisplayMode>
</root>"#,
        xml_escape(&state.identity.unique_id),
        state.https_port,
        state.http_port,
        state.encoder_caps.server_codec_mode_support
    )
}

pub fn build_applist_xml() -> String {
    r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <App>
    <IsHdrSupported>1</IsHdrSupported>
    <AppTitle>Desktop</AppTitle>
    <ID>1</ID>
  </App>
  <App>
    <IsHdrSupported>1</IsHdrSupported>
    <AppTitle>PrismDesk Virtual Display</AppTitle>
    <ID>2</ID>
  </App>
</root>"#
        .to_string()
}

async fn handle_pair_endpoint(
    query: &HashMap<String, String>,
    peer: SocketAddr,
    is_https: bool,
    client_cert_fp: Option<&str>,
    state: &NvHttpState,
) -> (u16, String) {
    let client_uid = query
        .get("uniqueid")
        .cloned()
        .unwrap_or_else(|| format!("peer-{}", peer.ip()));
    let device_name = query
        .get("devicename")
        .cloned()
        .unwrap_or_else(|| format!("Moonlight-{}", peer.ip()));

    // Phase 5 (HTTPS): pairchallenge
    if query.get("phrase").map(String::as_str) == Some("pairchallenge") {
        let paired = is_https
            && client_cert_fp.is_some_and(|fp| state.pairing.is_fingerprint_paired(fp));
        let flag = if paired { 1 } else { 0 };
        return (
            200,
            format!(r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><paired>{flag}</paired></root>"#),
        );
    }

    // Phase 1: getservercert (holds waiting for explicit host UI approval over Named Pipe!)
    if query.get("phrase").map(String::as_str) == Some("getservercert")
        || query.get("getservercert").map(String::as_str) == Some("1")
    {
        let Some(salt_hex) = query.get("salt") else {
            return (200, pair_fail_xml());
        };
        let Some(clientcert_hex) = query.get("clientcert") else {
            return (200, pair_fail_xml());
        };
        let Ok(salt) = hex::decode(salt_hex) else {
            return (200, pair_fail_xml());
        };
        let Ok(cert_bytes) = hex::decode(clientcert_hex) else {
            return (200, pair_fail_xml());
        };
        let Ok(client_cert_pem) = String::from_utf8(cert_bytes) else {
            return (200, pair_fail_xml());
        };

        let Ok((info, rx)) = state.pairing.begin_pair_request(
            client_uid.clone(),
            device_name.clone(),
            peer.ip().to_string(),
            salt,
            client_cert_pem,
        ) else {
            return (200, pair_fail_xml());
        };

        state.logs.info(
            "pair",
            format!(
                "Incoming pair request {} from {} ({}), cert fp={} — awaiting PrismDesk UI approval",
                info.request_id, info.device_name, info.remote_ip, &info.client_cert_fingerprint[..16]
            ),
        );

        let wait_result = tokio::time::timeout(
            std::time::Duration::from_secs(state.pair_wait_timeout_secs),
            rx,
        )
        .await;

        match wait_result {
            Ok(Ok(Ok(_pin))) => {
                let plaincert_hex = hex::encode(state.identity.cert_pem.as_bytes());
                return (
                    200,
                    format!(
                        r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><paired>1</paired><plaincert>{plaincert_hex}</plaincert></root>"#
                    ),
                );
            }
            _ => {
                let _ = state.pairing.reject_pending_pair(&info.request_id);
                state
                    .logs
                    .warn("pair", format!("Pair request {} rejected or timed out", info.request_id));
                return (200, pair_fail_xml());
            }
        }
    }

    // Phase 2: clientchallenge
    if let Some(challenge_hex) = query.get("clientchallenge") {
        let Ok(enc) = hex::decode(challenge_hex) else {
            return (200, pair_fail_xml());
        };
        return match state
            .pairing
            .handle_client_challenge(&client_uid, &enc, &state.identity)
        {
            Ok(resp) => (
                200,
                format!(
                    r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><paired>1</paired><challengeresponse>{}</challengeresponse></root>"#,
                    hex::encode(resp)
                ),
            ),
            Err(e) => {
                state.logs.warn("pair", format!("Phase 2 failed: {e}"));
                (200, pair_fail_xml())
            }
        };
    }

    // Phase 3: serverchallengeresp
    if let Some(resp_hex) = query.get("serverchallengeresp") {
        let Ok(enc) = hex::decode(resp_hex) else {
            return (200, pair_fail_xml());
        };
        return match state
            .pairing
            .handle_server_challenge_resp(&client_uid, &enc, &state.identity)
        {
            Ok(secret) => (
                200,
                format!(
                    r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><paired>1</paired><pairingsecret>{}</pairingsecret></root>"#,
                    hex::encode(secret)
                ),
            ),
            Err(e) => {
                state.logs.warn("pair", format!("Phase 3 failed: {e}"));
                (200, pair_fail_xml())
            }
        };
    }

    // Phase 4: clientpairingsecret (atomic cert commit)
    if let Some(secret_hex) = query.get("clientpairingsecret") {
        let Ok(secret) = hex::decode(secret_hex) else {
            return (200, pair_fail_xml());
        };
        return match state
            .pairing
            .handle_client_pairing_secret(&client_uid, &secret)
        {
            Ok(rec) => {
                state.logs.info(
                    "pair",
                    format!(
                        "Atomically paired client '{}' (fp={})",
                        rec.device_name,
                        &rec.cert_fingerprint_sha256[..16]
                    ),
                );
                (
                    200,
                    r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><paired>1</paired></root>"#
                        .to_string(),
                )
            }
            Err(e) => {
                state.logs.warn("pair", format!("Phase 4 failed: {e}"));
                (200, pair_fail_xml())
            }
        };
    }

    (200, pair_fail_xml())
}

async fn handle_launch_or_resume(
    is_resume: bool,
    query: &HashMap<String, String>,
    peer: SocketAddr,
    local_ip: std::net::IpAddr,
    state: &NvHttpState,
) -> (u16, String) {
    let app_id = query
        .get("appid")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(1);
    let use_virtual = app_id == 2;
    let app_title = if use_virtual {
        "PrismDesk Virtual Display".to_string()
    } else {
        "Desktop".to_string()
    };

    let (mut width, mut height, mut fps) = (2560u32, 1440u32, 60u32);
    if let Some(mode) = query.get("mode") {
        let nums: Vec<u32> = mode
            .split('x')
            .filter_map(|p| p.parse::<u32>().ok())
            .collect();
        if nums.len() >= 3 {
            width = nums[0].clamp(640, 7680);
            height = nums[1].clamp(480, 4320);
            fps = nums[2].clamp(30, 240);
        }
    }

    let mut rikey = [0u8; 16];
    if let Some(rk_hex) = query.get("rikey") {
        match hex::decode(rk_hex) {
            Ok(bytes) if bytes.len() == 16 => {
                rikey.copy_from_slice(&bytes);
            }
            _ => {
                state.logs.warn(
                    "nvhttp",
                    format!(
                        "Invalid or truncated rikey parameter on {} from {} (len={})",
                        if is_resume { "/resume" } else { "/launch" },
                        peer.ip(),
                        rk_hex.len()
                    ),
                );
            }
        }
    }
    let rikey_id = query
        .get("rikeyid")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let hdr = query.get("hdrMode").map(String::as_str) == Some("1");

    // A new session is starting: cancel any pending delayed disconnect auto-lock and cleanly
    // stop any previous session with `ReplacedByNewSession` (never triggering auto-lock) BEFORE
    // activating displays, host audio privacy, or local input guard for the new session.
    state.privacy.cancel_pending_lock();
    state
        .sessions
        .stop_session_with_reason_async(SessionCleanupReason::ReplacedByNewSession)
        .await;

    let mut target_output_name: Option<String> = None;
    let mut effective_use_virtual = use_virtual;

    let allow_hw_ops = state.sessions.hardware_capture_enabled();
    let run_privacy_ops = allow_hw_ops || state.privacy.is_mock_backend();
    let privacy_settings = state.privacy.settings();

    if run_privacy_ops {
        let vda_report = state.vda.refresh_detection();
        let vda_state = state.vda.state();
        let want_exclusive_blackout = privacy_settings.privacy_blackout_enabled
            && vda_state.ensure_only_display
            && vda_state.headless_mode;
        let strict_blackout_required =
            privacy_settings.privacy_blackout_enabled && privacy_settings.strict_privacy_mode;

        if strict_blackout_required {
            if !vda_state.sudovda_ok {
                let reason = "Strict privacy mode blocked stream launch: SudoVDA virtual display adapter is unavailable";
                state.logs.warn("vda", reason);
                return (403, strict_privacy_error_xml(reason));
            }
            if !want_exclusive_blackout {
                let reason = "Strict privacy mode blocked stream launch: exclusive virtual display policy (ensure_only_display & headless_mode) is disabled";
                state.logs.warn("vda", reason);
                return (403, strict_privacy_error_xml(reason));
            }
            match state.vda.ensure_virtual_display(width, height, fps, true) {
                Ok(st) if st.exclusive_active => {
                    target_output_name = state.vda.active_virtual_output_name();
                    effective_use_virtual = true;
                    state.logs.info(
                        "vda",
                        format!(
                            "Activated strict exclusive SudoVDA blackout display {}x{}@{}Hz (output={})",
                            width,
                            height,
                            fps,
                            target_output_name.as_deref().unwrap_or("auto"),
                        ),
                    );
                }
                Ok(_) => {
                    let reason = "Strict privacy mode blocked stream launch: virtual display could not enter exclusive blackout mode";
                    state.logs.warn("vda", reason);
                    return (403, strict_privacy_error_xml(reason));
                }
                Err(e) => {
                    let reason = format!(
                        "Strict privacy mode blocked stream launch: SudoVDA exclusive virtual display failed ({e})"
                    );
                    state.logs.warn("vda", &reason);
                    return (403, strict_privacy_error_xml(&reason));
                }
            }
        } else if vda_state.sudovda_ok {
            let primary_smaller_than_requested = vda_report
                .active_displays
                .first()
                .map(|d| d.width < width || d.height < height)
                .unwrap_or(true);
            if use_virtual || want_exclusive_blackout || primary_smaller_than_requested {
                match state.vda.ensure_virtual_display(
                    width,
                    height,
                    fps,
                    want_exclusive_blackout,
                ) {
                    Ok(_) => {
                        target_output_name = state.vda.active_virtual_output_name();
                        effective_use_virtual = true;
                        state.logs.info(
                            "vda",
                            format!(
                                "Activated SudoVDA virtual display {}x{}@{}Hz (output={}, exclusive={})",
                                width,
                                height,
                                fps,
                                target_output_name.as_deref().unwrap_or("auto"),
                                want_exclusive_blackout
                            ),
                        );
                    }
                    Err(e) => {
                        state.logs.warn(
                            "vda",
                            format!(
                                "SudoVDA virtual display activation ({width}x{height}@{fps}) fell back to physical display: {e}"
                            ),
                        );
                    }
                }
            }
        }
    }

    // Engage configured host audio privacy & local input guard for this session.
    state.privacy.engage_session_audio_and_input(allow_hw_ops);

    let cfg = StreamSessionConfig {
        app_id,
        app_title: app_title.clone(),
        width,
        height,
        fps,
        bitrate_kbps: 40_000,
        codec: HostVideoCodec::Hevc,
        hdr,
        use_virtual_display: effective_use_virtual,
        target_output_name,
        rikey,
        rikey_id,
        video_port: state.video_port,
        control_port: state.control_port,
        audio_port: state.audio_port,
        ..StreamSessionConfig::default()
    };
    state.sessions.install_session_config(cfg);

    state.logs.info(
        "nvhttp",
        format!(
            "{} '{}' ({}x{}@{}) for {}",
            if is_resume { "Resume" } else { "Launch" },
            app_title,
            width,
            height,
            fps,
            peer.ip()
        ),
    );

    let session_tag = if is_resume { "resume" } else { "gamesession" };
    let host_ip = match local_ip {
        std::net::IpAddr::V4(v4) if !v4.is_unspecified() => v4.to_string(),
        std::net::IpAddr::V6(v6) if !v6.is_unspecified() => format!("[{v6}]"),
        _ => match peer.ip() {
            std::net::IpAddr::V4(_) => "127.0.0.1".to_string(),
            std::net::IpAddr::V6(_) => "[::1]".to_string(),
        },
    };
    let xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><{session_tag}>1</{session_tag}><sessionUrl0>rtsp://{host_ip}:{}</sessionUrl0></root>"#,
        state.rtsp_port
    );
    (200, xml)
}

fn autopair_reject_xml(reason: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"403\" status_message=\"{}\"><paired>0</paired></root>",
        xml_escape(reason)
    )
}

async fn handle_autopair_endpoint(
    query: &HashMap<String, String>,
    peer: SocketAddr,
    is_https: bool,
    client_cert_fp: Option<&str>,
    client_cert_der: Option<&[u8]>,
    state: &NvHttpState,
) -> (u16, String) {
    let peer_ip = peer.ip();

    if !is_https {
        let reason = "HTTPS mTLS required for Tailscale auto-pairing";
        state
            .logs
            .warn("pairing", format!("Auto-pair rejected for {peer_ip}: {reason}"));
        return (403, autopair_reject_xml(reason));
    }

    if !state.engine_auto_pair_enabled() {
        let reason = "Same-account Tailscale auto-pairing is disabled on host";
        state
            .logs
            .warn("pairing", format!("Auto-pair rejected for {peer_ip}: {reason}"));
        return (403, autopair_reject_xml(reason));
    }

    let (Some(client_fp), Some(cert_der)) = (client_cert_fp, client_cert_der) else {
        let reason = "Client mTLS certificate is required for auto-pairing";
        state
            .logs
            .warn("pairing", format!("Auto-pair rejected for {peer_ip}: {reason}"));
        return (403, autopair_reject_xml(reason));
    };

    let verifier = state.tailscale_verifier.clone();
    let peer_port = peer.port();
    let verified = match tokio::task::spawn_blocking(move || match (verifier)(peer_ip) {
        Ok(peer_info) => Ok(peer_info),
        Err(primary_err) => {
            if peer_ip.is_loopback() {
                if let Ok(via_net) = verify_same_tailscale_owner_via_net_ipc_port(peer_port) {
                    return Ok(via_net);
                }
            }
            Err(primary_err)
        }
    })
    .await
    {
        Ok(Ok(peer_info)) => peer_info,
        Ok(Err(reason)) => {
            state
                .logs
                .warn("pairing", format!("Auto-pair rejected for {peer_ip}: {reason}"));
            return (403, autopair_reject_xml(&reason));
        }
        Err(e) => {
            let reason = format!("Tailscale owner verification failed: {e}");
            state
                .logs
                .warn("pairing", format!("Auto-pair rejected for {peer_ip}: {reason}"));
            return (403, autopair_reject_xml(&reason));
        }
    };

    let client_cert_pem = match der_to_pem_certificate(cert_der) {
        Ok(pem) => pem,
        Err(e) => {
            let reason = format!("Failed to encode client mTLS certificate: {e}");
            state
                .logs
                .warn("pairing", format!("Auto-pair rejected for {peer_ip}: {reason}"));
            return (403, autopair_reject_xml(&reason));
        }
    };

    let client_id = query
        .get("uniqueid")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if !verified.hostname.is_empty() {
                verified.hostname.clone()
            } else {
                format!("ts-{peer_ip}")
            }
        });

    let client_name = query
        .get("clientname")
        .or_else(|| query.get("devicename"))
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            if !verified.hostname.is_empty() {
                verified.hostname.clone()
            } else {
                format!("Tailscale-{peer_ip}")
            }
        });

    let record = match state.pairing.auto_pair_client_cert(
        &client_id,
        &client_name,
        &client_cert_pem,
        client_fp,
        &peer_ip.to_string(),
    ) {
        Ok(rec) => rec,
        Err(reason) => {
            state
                .logs
                .warn("pairing", format!("Auto-pair commit failed for {peer_ip}: {reason}"));
            return (403, autopair_reject_xml(&reason));
        }
    };

    let fp_prefix = &record.cert_fingerprint_sha256[..16.min(record.cert_fingerprint_sha256.len())];
    state.logs.info(
        "pairing",
        format!(
            "Auto-paired same-tailnet client '{}' (id={}, ts_host={}, tailnet={}, user_id={}, ip={}, fp={})",
            record.device_name,
            record.client_id,
            verified.hostname,
            verified.tailnet_name,
            verified.user_id,
            peer_ip,
            fp_prefix
        ),
    );

    let plaincert_hex = hex::encode_upper(state.identity.cert_pem.as_bytes());
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"200\"><paired>1</paired><plaincert>{}</plaincert><hostname>{}</hostname><fingerprint>{}</fingerprint></root>",
        plaincert_hex,
        xml_escape(&state.hostname),
        xml_escape(&state.identity.fingerprint_sha256),
    );
    (200, xml)
}

fn strict_privacy_error_xml(reason: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><root status_code="403" status_message="{}"><gamesession>0</gamesession></root>"#,
        xml_escape(reason)
    )
}

fn privacy_error_xml(status_code: u16, reason: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><root status_code="{status_code}" status_message="{}"><privacy_active>0</privacy_active><message>{}</message></root>"#,
        xml_escape(reason),
        xml_escape(reason)
    )
}

fn parse_optional_bool_param(
    query: &HashMap<String, String>,
    key: &str,
) -> Result<Option<bool>, String> {
    let Some(raw) = query.get(key) else {
        return Ok(None);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" => Ok(Some(true)),
        "0" | "false" => Ok(Some(false)),
        other => Err(format!(
            "Invalid boolean query parameter '{key}={other}' (expected 0 or 1)"
        )),
    }
}

async fn handle_privacy_endpoint(
    query: &HashMap<String, String>,
    peer: SocketAddr,
    is_https: bool,
    client_cert_fp: Option<&str>,
    client_paired: bool,
    state: &NvHttpState,
) -> (u16, String) {
    let peer_ip = peer.ip();
    if !is_https || !client_paired {
        let reason = if !is_https {
            "HTTPS mTLS is required for remote privacy controls"
        } else {
            "Client certificate not paired"
        };
        state.logs.warn(
            "privacy",
            format!(
                "Rejected unauthorized /privacy request from {peer_ip} (https={is_https}, paired={client_paired})"
            ),
        );
        return (403, privacy_error_xml(403, reason));
    }

    let params = match (
        parse_optional_bool_param(query, "all"),
        parse_optional_bool_param(query, "blackout"),
        parse_optional_bool_param(query, "mute"),
        parse_optional_bool_param(query, "block_input"),
        parse_optional_bool_param(query, "lock_on_disconnect"),
    ) {
        (Ok(all), Ok(blackout), Ok(mute), Ok(block_input), Ok(lock_on_disconnect)) => {
            RemotePrivacyParams {
                all,
                blackout,
                mute,
                block_input,
                lock_on_disconnect,
            }
        }
        (Err(e), _, _, _, _)
        | (_, Err(e), _, _, _)
        | (_, _, Err(e), _, _)
        | (_, _, _, Err(e), _)
        | (_, _, _, _, Err(e)) => {
            return (400, privacy_error_xml(400, &e));
        }
    };

    let fp_prefix = client_cert_fp
        .map(|s| &s[..16.min(s.len())])
        .unwrap_or("none");
    let active_mode = state.sessions.active_display_mode();
    let allow_hw = state.sessions.hardware_capture_enabled();
    let privacy = state.privacy.clone();
    let params_for_log = params.clone();

    let (status, capture_change) = match tokio::task::spawn_blocking(move || {
        privacy.apply_remote_privacy_update(params, active_mode, allow_hw)
    })
    .await
    {
        Ok(res) => res,
        Err(e) => {
            let msg = format!("Failed to join remote privacy task: {e}");
            state.logs.error("privacy", &msg);
            return (500, privacy_error_xml(500, &msg));
        }
    };

    if let Some((use_virtual, target_output)) = capture_change {
        state
            .sessions
            .update_capture_target(use_virtual, target_output);
    }

    state.logs.info(
        "privacy",
        format!(
            "Authorized /privacy ({params_for_log:?}) from {peer_ip} (fp={fp_prefix}): active={}, blackout={}, mute={}({}), input_blocked={}, lock_on_disconnect={}",
            status.privacy_active,
            status.blackout_active,
            status.mute_active,
            status.mute_mode.as_str(),
            status.input_blocked,
            status.lock_on_disconnect,
        ),
    );

    let b = |v: bool| if v { 1 } else { 0 };
    let xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><privacy_active>{}</privacy_active><blackout_active>{}</blackout_active><blackout_ready>{}</blackout_ready><mute_active>{}</mute_active><mute_mode>{}</mute_mode><client_audio_preserved>{}</client_audio_preserved><input_blocked>{}</input_blocked><lock_on_disconnect>{}</lock_on_disconnect><message>{}</message></root>"#,
        b(status.privacy_active),
        b(status.blackout_active),
        b(status.blackout_ready),
        b(status.mute_active),
        status.mute_mode.as_str(),
        b(status.client_audio_preserved),
        b(status.input_blocked),
        b(status.lock_on_disconnect),
        xml_escape(&status.message),
    );
    (200, xml)
}

fn power_error_xml(status_code: u16, reason: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><root status_code="{status_code}" status_message="{}"><accepted>0</accepted></root>"#,
        xml_escape(reason)
    )
}

async fn handle_power_endpoint(
    query: &HashMap<String, String>,
    peer: SocketAddr,
    is_https: bool,
    client_cert_fp: Option<&str>,
    client_paired: bool,
    state: &NvHttpState,
    power_executor: &PowerExecutor,
) -> (u16, String) {
    let peer_ip = peer.ip();
    let raw_action = query.get("action").map(String::as_str).unwrap_or("");

    if !is_https {
        let reason = "HTTPS mTLS is required for remote power actions";
        state.logs.warn(
            "power",
            format!("Rejected plain HTTP /power (action='{raw_action}') from {peer_ip}"),
        );
        return (403, power_error_xml(403, reason));
    }

    let Some(cert_fp) = client_cert_fp else {
        let reason = "Client mTLS certificate is required for remote power actions";
        state.logs.warn(
            "power",
            format!("Rejected unauthenticated HTTPS /power (action='{raw_action}') from {peer_ip} (missing client cert)"),
        );
        return (401, power_error_xml(401, reason));
    };

    if !client_paired {
        let fp_prefix = &cert_fp[..16.min(cert_fp.len())];
        let reason = "Client certificate not paired";
        state.logs.warn(
            "power",
            format!("Rejected unpaired HTTPS /power (action='{raw_action}') from {peer_ip} (fp={fp_prefix})"),
        );
        return (403, power_error_xml(403, reason));
    }

    let action = match PowerAction::parse(raw_action) {
        Ok(a) => a,
        Err(reason) => {
            state.logs.warn(
                "power",
                format!("Rejected invalid /power action='{raw_action}' from {peer_ip}: {reason}"),
            );
            return (400, power_error_xml(400, &reason));
        }
    };

    let requested_delay = query
        .get("delay")
        .and_then(|raw| raw.trim().parse::<u32>().ok());
    let effective_delay = action.normalize_delay(requested_delay);
    let fp_prefix = &cert_fp[..16.min(cert_fp.len())];

    state.logs.info(
        "power",
        format!(
            "Authorized remote power request action='{}' delay={}s from {} (fp={})",
            action.as_str(),
            effective_delay,
            peer_ip,
            fp_prefix
        ),
    );

    let exec = power_executor.clone();
    let outcome = match tokio::task::spawn_blocking(move || (exec)(action, effective_delay)).await {
        Ok(res) => res,
        Err(err) => {
            let msg = format!("Failed to join remote power execution task: {err}");
            state.logs.error("power", &msg);
            return (500, power_error_xml(500, &msg));
        }
    };

    if outcome.accepted {
        state.logs.info(
            "power",
            format!(
                "Remote power action '{}' accepted (delay={}s, peer={}): {}",
                action.as_str(),
                outcome.delay_secs,
                peer_ip,
                outcome.message
            ),
        );
    } else {
        state.logs.warn(
            "power",
            format!(
                "Remote power action '{}' not accepted (delay={}s, peer={}): {}",
                action.as_str(),
                outcome.delay_secs,
                peer_ip,
                outcome.message
            ),
        );
    }

    let accepted_flag = if outcome.accepted { 1 } else { 0 };
    let xml = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><action>{}</action><accepted>{accepted_flag}</accepted><delay>{}</delay><message>{}</message></root>"#,
        action.as_str(),
        outcome.delay_secs,
        xml_escape(&outcome.message)
    );
    (200, xml)
}

fn pair_fail_xml() -> String {
    r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><paired>0</paired></root>"#
        .to_string()
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(val) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(val);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoder::evaluate_gpu_encoder_truth;
    use crate::vda::WindowsDisplayBackend;
    use tokio::net::TcpStream;
    use uuid::Uuid;

    #[tokio::test]
    async fn gamestream_serverinfo_and_applist_over_ephemeral_ports() {
        let tmp = std::env::temp_dir().join(format!("prismdesk-nvhttp-test-{}", Uuid::new_v4()));
        let identity = HostIdentity::load_or_generate(&tmp.join("certs")).unwrap();
        let pairing = PairingManager::load_or_create(&tmp.join("store")).unwrap();
        let logs = HostLogRing::new(64, None);
        let sessions = StreamingSessionManager::new(logs.clone());
        let vda = Arc::new(VirtualDisplayManager::new(Arc::new(WindowsDisplayBackend)));
        let privacy = HostPrivacyCoordinator::new_noop_for_tests(tmp.clone(), vda.clone(), logs.clone());

        let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();

        let state = NvHttpState {
            hostname: "PrismDesk-TestHost".into(),
            http_port: http_addr.port(),
            https_port: 47984,
            rtsp_port: 48010,
            video_port: 0,
            control_port: 0,
            audio_port: 0,
            identity: identity.clone(),
            pairing,
            encoder_caps: evaluate_gpu_encoder_truth("AMD Radeon RX 6800", vec![]),
            vda,
            privacy,
            sessions,
            logs,
            pair_wait_timeout_secs: 5,
            auto_pair_same_tailnet: Arc::new(AtomicBool::new(true)),
            tailscale_verifier: default_tailscale_verifier(),
        };

        let (tx, rx) = watch::channel(false);
        let srv = tokio::spawn(serve_http(http_listener, state.clone(), rx));

        let mut client = TcpStream::connect(http_addr).await.unwrap();
        client
            .write_all(b"GET /serverinfo HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).await.unwrap();

        assert!(resp.contains("200 OK"));
        assert!(resp.contains("<hostname>PrismDesk-TestHost</hostname>"));
        assert!(resp.contains("<appversion>7.1.431.-1</appversion>"));
        assert!(resp.contains("<state>PRISMDESK_SERVER_FREE</state>"));
        assert!(resp.contains(&format!("<uniqueid>{}</uniqueid>", identity.unique_id)));

        // Direct applist XML verification
        let apps = build_applist_xml();
        assert!(apps.contains("<AppTitle>Desktop</AppTitle>"));
        assert!(apps.contains("<AppTitle>PrismDesk Virtual Display</AppTitle>"));

        let _ = tx.send(true);
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn reads_multi_chunk_http_request_across_split_tcp_segments() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            read_full_http_request(&mut sock).await
        });

        let mut client = TcpStream::connect(addr).await.unwrap();
        let big_cert_hex = "AB".repeat(1600); // 3200 bytes > Tailscale 1280B MTU
        let full_req = format!(
            "GET /pair?phrase=getservercert&salt=00112233445566778899AABBCCDDEEFF&clientcert={big_cert_hex}&rikey=0123456789ABCDEF0123456789ABCDEF HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        );
        for chunk in full_req.as_bytes().chunks(300) {
            client.write_all(chunk).await.unwrap();
            client.flush().await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        drop(client);

        let received = server_task.await.unwrap().expect("must assemble full request");
        assert_eq!(received, full_req);
        assert!(received.contains(&big_cert_hex));
        assert!(received.contains("rikey=0123456789ABCDEF0123456789ABCDEF"));
    }

    #[tokio::test]
    async fn power_endpoint_enforces_mtls_pairing_validation_and_executes_actions() {
        use crate::power::PowerExecutionOutcome;
        use prismdesk_client::certs::ClientIdentity;
        use prismdesk_client::gamestream::send_remote_power;
        use std::sync::Mutex as StdMutex;

        let tmp = std::env::temp_dir().join(format!("prismdesk-power-test-{}", Uuid::new_v4()));
        let identity = HostIdentity::load_or_generate(&tmp.join("host_certs")).unwrap();
        let pairing = PairingManager::load_or_create(&tmp.join("host_store")).unwrap();
        let logs = HostLogRing::new(128, None);
        let sessions = StreamingSessionManager::new(logs.clone());
        let vda = Arc::new(VirtualDisplayManager::new(Arc::new(WindowsDisplayBackend)));
        let privacy = HostPrivacyCoordinator::new_noop_for_tests(tmp.clone(), vda.clone(), logs.clone());

        // Generate two client identities: one paired, one unpaired.
        let paired_client = ClientIdentity::generate_in(&tmp.join("client_paired")).unwrap();
        let unpaired_client = ClientIdentity::generate_in(&tmp.join("client_unpaired")).unwrap();
        pairing
            .auto_pair_client_cert(
                &paired_client.unique_id,
                "Paired-Workstation",
                &paired_client.cert_pem,
                &paired_client.fingerprint_sha256,
                "127.0.0.1",
            )
            .unwrap();

        let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let https_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let https_addr = https_listener.local_addr().unwrap();

        let state = NvHttpState {
            hostname: "PrismDesk-PowerTest".into(),
            http_port: http_addr.port(),
            https_port: https_addr.port(),
            rtsp_port: 48010,
            video_port: 0,
            control_port: 0,
            audio_port: 0,
            identity: identity.clone(),
            pairing,
            encoder_caps: evaluate_gpu_encoder_truth("AMD Radeon RX 6800", vec![]),
            vda,
            privacy,
            sessions,
            logs: logs.clone(),
            pair_wait_timeout_secs: 5,
            auto_pair_same_tailnet: Arc::new(AtomicBool::new(false)),
            tailscale_verifier: default_tailscale_verifier(),
        };

        let recorded: Arc<StdMutex<Vec<(PowerAction, u32)>>> = Arc::new(StdMutex::new(Vec::new()));
        let recorded_clone = recorded.clone();
        let mock_executor: PowerExecutor = Arc::new(move |action, delay| {
            recorded_clone.lock().unwrap().push((action, delay));
            PowerExecutionOutcome {
                accepted: true,
                delay_secs: delay,
                message: format!("mock executed {} (delay={}s)", action.as_str(), delay),
            }
        });

        let acceptor = build_tls_acceptor(&identity).unwrap();
        let (tx, rx) = watch::channel(false);
        let http_srv = tokio::spawn(serve_http_with_power_executor(
            http_listener,
            state.clone(),
            rx.clone(),
            mock_executor.clone(),
        ));
        let https_srv = tokio::spawn(serve_https_with_power_executor(
            https_listener,
            acceptor,
            state.clone(),
            rx,
            mock_executor.clone(),
        ));

        // 1. Plain HTTP MUST be rejected with 403 and NEVER execute power action.
        let mut raw_http = TcpStream::connect(http_addr).await.unwrap();
        raw_http
            .write_all(b"GET /power?action=shutdown&delay=5 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .unwrap();
        let mut http_resp = String::new();
        raw_http.read_to_string(&mut http_resp).await.unwrap();
        assert!(http_resp.contains("403 Forbidden"), "got: {http_resp}");
        assert!(recorded.lock().unwrap().is_empty());

        // 2. HTTPS with missing client cert MUST be rejected with 401.
        let (status_no_cert, body_no_cert) = dispatch_gamestream_request_with_power_executor(
            "/power",
            &parse_query("action=shutdown&delay=5"),
            "127.0.0.1:50000".parse().unwrap(),
            "127.0.0.1".parse().unwrap(),
            true,
            None,
            None,
            &state,
            &mock_executor,
        )
        .await;
        assert_eq!(status_no_cert, 401);
        assert!(body_no_cert.contains("<accepted>0</accepted>"));
        assert!(recorded.lock().unwrap().is_empty());

        // 3. HTTPS with unpaired client cert MUST be rejected with 403 over live mTLS.
        let host_cert_pem = identity.cert_pem.clone();
        let https_port = https_addr.port();
        let unpaired_err = tokio::task::spawn_blocking(move || {
            send_remote_power(
                "127.0.0.1",
                https_port,
                &unpaired_client,
                Some(&host_cert_pem),
                "shutdown",
                5,
            )
        })
        .await
        .unwrap()
        .expect_err("unpaired client must be rejected");
        assert!(
            unpaired_err.contains("403") && unpaired_err.contains("not paired"),
            "unexpected unpaired error: {unpaired_err}"
        );
        assert!(recorded.lock().unwrap().is_empty());

        // 4. Paired client with invalid action MUST be rejected with 400.
        let (status_bad_action, _) = dispatch_gamestream_request_with_power_executor(
            "/power",
            &parse_query("action=format_disk"),
            "127.0.0.1:50001".parse().unwrap(),
            "127.0.0.1".parse().unwrap(),
            true,
            Some(&paired_client.fingerprint_sha256),
            Some(&paired_client.cert_der),
            &state,
            &mock_executor,
        )
        .await;
        assert_eq!(status_bad_action, 400);
        assert!(recorded.lock().unwrap().is_empty());

        // 5. Paired client calling all 4 valid actions over live mTLS HTTPS succeeds!
        let host_cert_pem = identity.cert_pem.clone();
        let results = tokio::task::spawn_blocking(move || {
            let r1 = send_remote_power(
                "127.0.0.1",
                https_port,
                &paired_client,
                Some(&host_cert_pem),
                "shutdown",
                5,
            )
            .unwrap();
            let r2 = send_remote_power(
                "127.0.0.1",
                https_port,
                &paired_client,
                Some(&host_cert_pem),
                "reboot",
                10,
            )
            .unwrap();
            let r3 = send_remote_power(
                "127.0.0.1",
                https_port,
                &paired_client,
                Some(&host_cert_pem),
                "lock",
                5,
            )
            .unwrap();
            let r4 = send_remote_power(
                "127.0.0.1",
                https_port,
                &paired_client,
                Some(&host_cert_pem),
                "cancel_shutdown",
                5,
            )
            .unwrap();
            (r1, r2, r3, r4)
        })
        .await
        .unwrap();

        assert!(results.0.accepted && results.0.action == "shutdown" && results.0.delay_secs == 5);
        assert!(results.1.accepted && results.1.action == "reboot" && results.1.delay_secs == 10);
        assert!(results.2.accepted && results.2.action == "lock" && results.2.delay_secs == 0);
        assert!(
            results.3.accepted
                && results.3.action == "cancel_shutdown"
                && results.3.delay_secs == 0
        );

        let calls = recorded.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![
                (PowerAction::Shutdown, 5),
                (PowerAction::Reboot, 10),
                (PowerAction::Lock, 0),
                (PowerAction::CancelShutdown, 0),
            ]
        );

        let log_entries = logs.recent(100);
        assert!(
            log_entries.iter().any(|e| e.category == "power" && e.message.contains("Authorized remote power request")),
            "expected power audit logs to be recorded"
        );

        let _ = tx.send(true);
        let _ = http_srv.await;
        let _ = https_srv.await;
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
