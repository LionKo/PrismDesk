use crate::cert::{der_to_pem_certificate, sha256_fingerprint_hex, HostIdentity, PairingManager};
use crate::encoder::{HostEncoderCapabilities, HostVideoCodec};
use crate::log_ring::HostLogRing;
use crate::stream::{StreamSessionConfig, StreamingSessionManager};
use crate::tailscale_whois::{verify_same_tailscale_owner_live, VerifiedTailscalePeer};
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
    mut shutdown: watch::Receiver<bool>,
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
                tokio::spawn(async move {
                    handle_http_connection(stream, peer, local_ip, false, None, None, st).await;
                });
            }
        }
    }
}

pub async fn serve_https(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    state: NvHttpState,
    mut shutdown: watch::Receiver<bool>,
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

async fn handle_http_connection<S>(
    mut stream: S,
    peer: SocketAddr,
    local_ip: std::net::IpAddr,
    is_https: bool,
    client_cert_fp: Option<String>,
    client_cert_der: Option<Vec<u8>>,
    state: NvHttpState,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut buf = vec![0u8; 64 * 1024];
    let Ok(n) = stream.read(&mut buf).await else {
        return;
    };
    if n == 0 {
        return;
    }

    let req_text = String::from_utf8_lossy(&buf[..n]);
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
    let (status_code, xml_body) = dispatch_gamestream_request(
        path,
        &query,
        peer,
        local_ip,
        is_https,
        client_cert_fp.as_deref(),
        client_cert_der.as_deref(),
        &state,
    )
    .await;

    let status_text = match status_code {
        200 => "OK",
        400 => "Bad Request",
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
            handle_launch_or_resume(path == "/resume", query, peer, local_ip, state)
        }
        "/cancel" => {
            if !is_https || !client_paired {
                return (
                    403,
                    r#"<?xml version="1.0" encoding="utf-8"?><root status_code="403" status_message="Client certificate not paired"></root>"#
                        .to_string(),
                );
            }
            state.sessions.stop_session();
            let _ = state.vda.restore_physical_displays();
            state
                .logs
                .info("nvhttp", format!("Stream cancelled by {}; physical displays restored", peer.ip()));
            (
                200,
                r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><cancel>1</cancel></root>"#
                    .to_string(),
            )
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

fn handle_launch_or_resume(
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
        if let Ok(bytes) = hex::decode(rk_hex) {
            if bytes.len() == 16 {
                rikey.copy_from_slice(&bytes);
            }
        }
    }
    let rikey_id = query
        .get("rikeyid")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let hdr = query.get("hdrMode").map(String::as_str) == Some("1");

    if use_virtual {
        let vda_state = state.vda.state();
        if vda_state.sudovda_ok {
            let _ = state.vda.ensure_virtual_display(
                width,
                height,
                fps,
                vda_state.ensure_only_display && vda_state.headless_mode,
            );
        }
    }

    let cfg = StreamSessionConfig {
        app_id,
        app_title: app_title.clone(),
        width,
        height,
        fps,
        bitrate_kbps: 25_000,
        codec: HostVideoCodec::Hevc,
        hdr,
        use_virtual_display: use_virtual,
        rikey,
        rikey_id,
        video_port: state.video_port,
        control_port: state.control_port,
        audio_port: state.audio_port,
        ..StreamSessionConfig::default()
    };
    state.sessions.prepare_session(cfg);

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
    let verified = match tokio::task::spawn_blocking(move || (verifier)(peer_ip)).await {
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
}
