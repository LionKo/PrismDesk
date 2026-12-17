use crate::capture::enumerate_dxgi_outputs;
use crate::cert::{der_to_pem_certificate, sha256_fingerprint_hex, HostIdentity, PairingManager};
use crate::clipboard::{ClipboardKind, HostClipboardManager, MAX_CLIPBOARD_WIRE_BYTES};
use crate::encoder::{HostEncoderCapabilities, HostVideoCodec};
use crate::files::{
    allocate_unique_target_path, resolve_active_user_transfer_dir, sanitize_upload_filename,
    FileUploadResult, SharedDownloadRegistry, MAX_TRANSFER_FILE_BYTES,
};
use crate::ipc::ActiveClientInfo;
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
    pub clipboard: HostClipboardManager,
    pub downloads: SharedDownloadRegistry,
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

struct ParsedHttpHead {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    content_length: u64,
    keep_alive: bool,
    leftover: Vec<u8>,
}

async fn read_http_head<S>(
    stream: &mut S,
    carry: &mut Vec<u8>,
    timeout_secs: u64,
) -> Option<ParsedHttpHead>
where
    S: AsyncRead + Unpin,
{
    const MAX_HEADER_BYTES: usize = 64 * 1024;
    let mut chunk = [0u8; 4096];

    let header_end = tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), async {
        loop {
            if let Some(pos) = carry.windows(4).position(|w| w == b"\r\n\r\n") {
                return Some(pos + 4);
            }
            if let Some(pos) = carry.windows(2).position(|w| w == b"\n\n") {
                return Some(pos + 2);
            }
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            carry.extend_from_slice(&chunk[..n]);
            if carry.len() > MAX_HEADER_BYTES {
                return None;
            }
        }
    })
    .await
    .ok()??;

    let head_bytes = carry[..header_end].to_vec();
    let leftover = carry.split_off(header_end);
    carry.clear();

    let head_str = String::from_utf8_lossy(&head_bytes);
    let mut lines = head_str.lines();
    let first_line = lines.next()?;
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");
    let (path, query_str) = raw_target.split_once('?').unwrap_or((raw_target, ""));
    let query = parse_query(query_str);

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_length = headers
        .get("content-length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let keep_alive = headers
        .get("connection")
        .map(|v| v.eq_ignore_ascii_case("keep-alive"))
        .unwrap_or(false);

    Some(ParsedHttpHead {
        method,
        path: path.to_string(),
        query,
        headers,
        content_length,
        keep_alive,
        leftover,
    })
}

async fn read_exact_body<S>(
    stream: &mut S,
    leftover: &mut Vec<u8>,
    content_length: usize,
    timeout_secs: u64,
) -> Option<Vec<u8>>
where
    S: AsyncRead + Unpin,
{
    let mut body = Vec::with_capacity(content_length.min(1024 * 1024));
    let take_from_leftover = leftover.len().min(content_length);
    if take_from_leftover > 0 {
        body.extend_from_slice(&leftover[..take_from_leftover]);
        leftover.drain(..take_from_leftover);
    }
    if body.len() >= content_length {
        return Some(body);
    }
    let mut buf = vec![0u8; 16 * 1024];
    let res = tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), async {
        while body.len() < content_length {
            let need = (content_length - body.len()).min(buf.len());
            match stream.read(&mut buf[..need]).await {
                Ok(0) | Err(_) => return false,
                Ok(n) => body.extend_from_slice(&buf[..n]),
            }
        }
        true
    })
    .await;
    match res {
        Ok(true) => Some(body),
        _ => None,
    }
}

fn http_status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        204 => "No Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    }
}

async fn write_http_response<S>(
    stream: &mut S,
    status: u16,
    content_type: &str,
    extra_headers: &[(&str, String)],
    body: &[u8],
    keep_alive: bool,
) -> bool
where
    S: AsyncWrite + Unpin,
{
    let status_text = http_status_text(status);
    let conn = if keep_alive { "keep-alive" } else { "close" };
    let mut head = format!(
        "HTTP/1.1 {status} {status_text}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: {conn}\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).await.is_err() {
        return false;
    }
    if !body.is_empty() && stream.write_all(body).await.is_err() {
        return false;
    }
    stream.flush().await.is_ok()
}

fn json_error_bytes(msg: &str) -> Vec<u8> {
    serde_json::json!({ "ok": false, "error": msg })
        .to_string()
        .into_bytes()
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
    let client_paired = is_https
        && client_cert_fp
            .as_deref()
            .is_some_and(|fp| state.pairing.is_fingerprint_paired(fp));

    let mut carry: Vec<u8> = Vec::new();
    let mut requests_served: u32 = 0;
    // Per-connection LRU-aligned set of cursor shape hashes already transmitted on this keep-alive
    // mTLS connection (matches client's 64-slot HCURSOR cache for zero-pixel shape-ref switches).
    let mut sent_cursor_hashes: std::collections::HashSet<[u8; 8]> =
        std::collections::HashSet::new();
    let mut sent_cursor_order: std::collections::VecDeque<[u8; 8]> =
        std::collections::VecDeque::new();

    loop {
        let read_timeout = if requests_served == 0 {
            HTTP_READ_TIMEOUT_SECS
        } else {
            35
        };
        let Some(mut head) = read_http_head(&mut stream, &mut carry, read_timeout).await else {
            break;
        };
        requests_served = requests_served.saturating_add(1);

        // Handle PrismDesk native extension endpoints (strict mTLS paired auth)
        if head.path.starts_with("/prismdesk/") && head.path != "/prismdesk/autopair" {
            if !is_https || !client_paired {
                let _ = write_http_response(
                    &mut stream,
                    403,
                    "application/json; charset=utf-8",
                    &[],
                    &json_error_bytes("Client certificate not paired"),
                    false,
                )
                .await;
                break;
            }

            let allow_keep_alive = head.keep_alive
                && matches!(head.path.as_str(), "/prismdesk/cursor" | "/prismdesk/clipboard");

            let should_continue = match head.path.as_str() {
                "/prismdesk/route" if head.method == "POST" => {
                    let launch = head.query.get("launch").and_then(|id| id.parse::<u32>().ok());
                    let derp = match head.query.get("derp").map(String::as_str) {
                        Some("0") => Some(false),
                        Some("1") => Some(true),
                        _ => None,
                    };
                    let status = match (launch, derp, client_cert_fp.as_deref()) {
                        (Some(id), Some(relayed), Some(fp)) => {
                            if state.sessions.update_derp_route(id, fp, relayed) { 200 } else { 409 }
                        }
                        _ => 400,
                    };
                    let body = if status == 200 { r#"{"ok":true}"# } else { r#"{"ok":false}"# };
                    let _ = write_http_response(
                        &mut stream, status, "application/json", &[], body.as_bytes(), false,
                    ).await;
                    false
                }
                "/prismdesk/cursor" => {
                    let since = head
                        .query
                        .get("since")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                    let timeout_ms = head
                        .query
                        .get("timeout_ms")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(15_000)
                        .clamp(50, 25_000);
                    let hub = state.sessions.cursor_hub();
                    let telemetry = state.sessions.telemetry();
                    let cursor = hub.wait_since(since, std::time::Duration::from_millis(timeout_ms)).await;
                    let mut headers = Vec::new();
                    if let Some(target) = telemetry.update_target() {
                        headers.push(("X-PrismDesk-Update", target));
                    } else if let (Some(launch), Some(fp)) = (
                        head.query.get("recover").and_then(|v| v.parse::<u32>().ok()),
                        client_cert_fp.as_deref(),
                    ) {
                        if state.sessions.offer_video_restart(launch, fp, &telemetry) {
                            headers.push(("X-PrismDesk-Video-Restart", launch.to_string()));
                        }
                    }
                    let client_supports_ref = head
                        .query
                        .get("ref")
                        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                    match cursor {
                        Some(snap) => {
                            let wire = if client_supports_ref {
                                snap.encode_wire_with_known(Some(&sent_cursor_hashes))
                            } else {
                                snap.encode_wire()
                            };
                            if client_supports_ref {
                                if let Some(ref shape) = snap.shape {
                                    if sent_cursor_hashes.insert(shape.hash_prefix) {
                                        sent_cursor_order.push_back(shape.hash_prefix);
                                        if sent_cursor_order.len() > 64 {
                                            if let Some(evicted) = sent_cursor_order.pop_front() {
                                                sent_cursor_hashes.remove(&evicted);
                                            }
                                        }
                                    }
                                }
                            }
                            headers.push(("X-Cursor-Seq", snap.seq.to_string()));
                            write_http_response(
                                &mut stream,
                                200,
                                "application/octet-stream",
                                &headers,
                                &wire,
                                allow_keep_alive,
                            )
                            .await
                                && allow_keep_alive
                        }
                        None => {
                            write_http_response(
                                &mut stream,
                                204,
                                "application/octet-stream",
                                &headers,
                                &[],
                                allow_keep_alive,
                            )
                            .await
                                && allow_keep_alive
                        }
                    }
                }
                "/prismdesk/clipboard" if head.method == "GET" => {
                    let since_hash = head.query.get("since_hash").cloned();
                    let timeout_ms = head
                        .query
                        .get("timeout_ms")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(5_000)
                        .clamp(0, 15_000);
                    let deadline = tokio::time::Instant::now()
                        + std::time::Duration::from_millis(timeout_ms);
                    let mut found = None;
                    loop {
                        let cb = state.clipboard.clone();
                        let since_clone = since_hash.clone();
                        if let Ok(Some(payload)) =
                            tokio::task::spawn_blocking(move || {
                                cb.read_if_different(since_clone.as_deref())
                            })
                            .await
                        {
                            found = Some(payload);
                            break;
                        }
                        if tokio::time::Instant::now() >= deadline {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(180)).await;
                    }
                    match found {
                        Some(payload) => {
                            write_http_response(
                                &mut stream,
                                200,
                                "application/octet-stream",
                                &[
                                    ("X-Clipboard-Kind", payload.kind.as_str().to_string()),
                                    ("X-Clipboard-Hash", payload.hash),
                                ],
                                &payload.data,
                                allow_keep_alive,
                            )
                            .await
                                && allow_keep_alive
                        }
                        None => {
                            write_http_response(
                                &mut stream,
                                204,
                                "application/octet-stream",
                                &[],
                                &[],
                                allow_keep_alive,
                            )
                            .await
                                && allow_keep_alive
                        }
                    }
                }
                "/prismdesk/clipboard" if head.method == "POST" => {
                    let kind_raw = head
                        .query
                        .get("kind")
                        .map(|s| s.as_str())
                        .or_else(|| head.headers.get("x-clipboard-kind").map(|s| s.as_str()))
                        .unwrap_or("text");
                    let Some(kind) = ClipboardKind::parse(kind_raw) else {
                        let _ = write_http_response(
                            &mut stream,
                            400,
                            "application/json; charset=utf-8",
                            &[],
                            &json_error_bytes("Unsupported clipboard kind"),
                            false,
                        )
                        .await;
                        break;
                    };
                    if head.content_length as usize > MAX_CLIPBOARD_WIRE_BYTES {
                        let _ = write_http_response(
                            &mut stream,
                            413,
                            "application/json; charset=utf-8",
                            &[],
                            &json_error_bytes("Clipboard payload exceeds 20MB limit"),
                            false,
                        )
                        .await;
                        break;
                    }
                    let Some(body) = read_exact_body(
                        &mut stream,
                        &mut head.leftover,
                        head.content_length as usize,
                        20,
                    )
                    .await
                    else {
                        break;
                    };
                    let cb = state.clipboard.clone();
                    let res = tokio::task::spawn_blocking(move || cb.apply_from_client(kind, &body))
                        .await
                        .unwrap_or_else(|e| Err(format!("clipboard worker failed: {e}")));
                    match res {
                        Ok(hash) => {
                            let resp = serde_json::json!({ "ok": true, "hash": hash })
                                .to_string()
                                .into_bytes();
                            write_http_response(
                                &mut stream,
                                200,
                                "application/json; charset=utf-8",
                                &[],
                                &resp,
                                allow_keep_alive,
                            )
                            .await
                                && allow_keep_alive
                        }
                        Err(err) => {
                            let _ = write_http_response(
                                &mut stream,
                                400,
                                "application/json; charset=utf-8",
                                &[],
                                &json_error_bytes(&err),
                                false,
                            )
                            .await;
                            false
                        }
                    }
                }
                "/prismdesk/displays" => {
                    let action = head
                        .query
                        .get("action")
                        .map(|s| s.trim().to_ascii_lowercase());
                    let select_name = head
                        .query
                        .get("output")
                        .or_else(|| head.query.get("select"))
                        .cloned();
                    let mut added_output: Option<String> = None;
                    let mut removed_output: Option<String> = None;

                    if matches!(action.as_deref(), Some("add_virtual")) {
                        let (def_w, def_h, def_fps) = state
                            .sessions
                            .active_display_mode()
                            .unwrap_or((1920, 1080, 60));
                        let req_w = head
                            .query
                            .get("width")
                            .and_then(|s| s.parse::<u32>().ok())
                            .unwrap_or(def_w);
                        let req_h = head
                            .query
                            .get("height")
                            .and_then(|s| s.parse::<u32>().ok())
                            .unwrap_or(def_h);
                        let req_fps = head
                            .query
                            .get("fps")
                            .and_then(|s| s.parse::<u32>().ok())
                            .unwrap_or(def_fps);
                        let vda = state.vda.clone();
                        match tokio::task::spawn_blocking(move || {
                            vda.add_extra_virtual_display(req_w, req_h, req_fps)
                        })
                        .await
                        {
                            Ok(Ok(out_name)) => {
                                state.logs.info(
                                    "vda",
                                    format!(
                                        "Remote client ({}) added extra virtual extended display {} ({}x{}@{}Hz)",
                                        peer.ip(),
                                        out_name,
                                        req_w,
                                        req_h,
                                        req_fps
                                    ),
                                );
                                added_output = Some(out_name);
                            }
                            Ok(Err(e)) => {
                                state.logs.warn(
                                    "vda",
                                    format!(
                                        "Remote client ({}) add_virtual display failed: {e}",
                                        peer.ip()
                                    ),
                                );
                                let _ = write_http_response(
                                    &mut stream,
                                    400,
                                    "application/json; charset=utf-8",
                                    &[],
                                    &json_error_bytes(&e.to_string()),
                                    false,
                                )
                                .await;
                                break;
                            }
                            Err(e) => {
                                let _ = write_http_response(
                                    &mut stream,
                                    500,
                                    "application/json; charset=utf-8",
                                    &[],
                                    &json_error_bytes(&format!("add_virtual task error: {e}")),
                                    false,
                                )
                                .await;
                                break;
                            }
                        }
                    } else if matches!(action.as_deref(), Some("remove_virtual")) {
                        let target = head
                            .query
                            .get("output")
                            .cloned()
                            .filter(|s| !s.trim().is_empty());
                        let vda = state.vda.clone();
                        match tokio::task::spawn_blocking(move || {
                            vda.remove_extra_virtual_display(target.as_deref())
                        })
                        .await
                        {
                            Ok(Ok(removed)) => {
                                if let Some(ref rem_name) = removed {
                                    state.logs.info(
                                        "vda",
                                        format!(
                                            "Remote client ({}) removed extra virtual extended display {}",
                                            peer.ip(),
                                            rem_name
                                        ),
                                    );
                                    if state
                                        .sessions
                                        .active_output_name()
                                        .is_some_and(|a| a.eq_ignore_ascii_case(rem_name))
                                    {
                                        let fallback = state.vda.active_virtual_output_name();
                                        state
                                            .sessions
                                            .update_capture_target(fallback.is_some(), fallback);
                                    }
                                }
                                removed_output = removed;
                            }
                            Ok(Err(e)) => {
                                let _ = write_http_response(
                                    &mut stream,
                                    400,
                                    "application/json; charset=utf-8",
                                    &[],
                                    &json_error_bytes(&e.to_string()),
                                    false,
                                )
                                .await;
                                break;
                            }
                            Err(e) => {
                                let _ = write_http_response(
                                    &mut stream,
                                    500,
                                    "application/json; charset=utf-8",
                                    &[],
                                    &json_error_bytes(&format!("remove_virtual task error: {e}")),
                                    false,
                                )
                                .await;
                                break;
                            }
                        }
                    }

                    let outputs = tokio::task::spawn_blocking(enumerate_dxgi_outputs)
                        .await
                        .ok()
                        .and_then(|r| r.ok())
                        .unwrap_or_default();
                    let mut attached: Vec<_> = outputs
                        .into_iter()
                        .filter(|o| o.attached_to_desktop)
                        .collect();
                    // Sort spatially left-to-right (then top-to-bottom) so display 1 / 2 numbering
                    // matches Windows desktop arrangement deterministically.
                    attached.sort_by(|a, b| {
                        a.left
                            .cmp(&b.left)
                            .then_with(|| a.top.cmp(&b.top))
                            .then_with(|| a.output_name.cmp(&b.output_name))
                    });

                    let mut active_output = state.sessions.active_output_name();
                    if action.is_none() {
                        if let Some(target_name) = select_name.filter(|s| !s.trim().is_empty()) {
                            if let Some(found) = attached
                                .iter()
                                .find(|o| o.output_name.eq_ignore_ascii_case(&target_name))
                            {
                                state.sessions.update_capture_target(
                                    found.is_virtual_display,
                                    Some(found.output_name.clone()),
                                );
                                active_output = Some(found.output_name.clone());
                                state.logs.info(
                                    "capture",
                                    format!(
                                        "Remote client ({}) switched active display to {} ({}x{}, virtual={})",
                                        peer.ip(),
                                        found.output_name,
                                        found.width,
                                        found.height,
                                        found.is_virtual_display
                                    ),
                                );
                            } else {
                                let _ = write_http_response(
                                    &mut stream,
                                    404,
                                    "application/json; charset=utf-8",
                                    &[],
                                    &json_error_bytes("Requested display output not found"),
                                    false,
                                )
                                .await;
                                break;
                            }
                        }
                    }
                    if active_output.is_none()
                        || !attached.iter().any(|o| {
                            active_output
                                .as_deref()
                                .is_some_and(|a| o.output_name.eq_ignore_ascii_case(a))
                        })
                    {
                        // Fallback inference when the capture loop hasn't yet reported its active output
                        // or the previous output was just removed.
                        let vda_out = state.vda.active_virtual_output_name();
                        let inferred = vda_out
                            .as_deref()
                            .and_then(|name| {
                                attached
                                    .iter()
                                    .find(|o| o.output_name.eq_ignore_ascii_case(name))
                            })
                            .or_else(|| attached.iter().find(|o| o.is_virtual_display))
                            .or_else(|| attached.iter().find(|o| o.left == 0 && o.top == 0))
                            .or_else(|| attached.first());
                        if let Some(found) = inferred {
                            active_output = Some(found.output_name.clone());
                        }
                    }

                    let vda_state = state.vda.state();
                    let extra_virtuals = state.vda.extra_virtual_output_names();
                    let can_add_virtual = vda_state.sudovda_ok
                        && extra_virtuals.len() < crate::vda::MAX_EXTRA_VIRTUAL_DISPLAYS;

                    let displays_json: Vec<_> = attached
                        .iter()
                        .enumerate()
                        .map(|(idx, o)| {
                            let is_removable = extra_virtuals
                                .iter()
                                .any(|ex| ex.eq_ignore_ascii_case(&o.output_name));
                            serde_json::json!({
                                "index": idx + 1,
                                "output_name": o.output_name,
                                "adapter_name": o.adapter_name,
                                "monitor_name": o.monitor_name,
                                "width": o.width,
                                "height": o.height,
                                "left": o.left,
                                "top": o.top,
                                "is_virtual_display": o.is_virtual_display,
                                "is_primary": o.left == 0 && o.top == 0,
                                "is_removable_virtual": is_removable,
                            })
                        })
                        .collect();
                    let body = serde_json::json!({
                        "ok": true,
                        "active_output": active_output,
                        "can_add_virtual": can_add_virtual,
                        "added_output": added_output,
                        "removed_output": removed_output,
                        "displays": displays_json,
                    })
                    .to_string()
                    .into_bytes();
                    let _ = write_http_response(
                        &mut stream,
                        200,
                        "application/json; charset=utf-8",
                        &[],
                        &body,
                        false,
                    )
                    .await;
                    false
                }
                "/prismdesk/files/upload" if head.method == "POST" => {
                    handle_file_upload_stream(
                        &mut stream,
                        &mut head,
                        peer,
                        &state,
                    )
                    .await;
                    false
                }
                "/prismdesk/files/copied" => {
                    let cb = state.clipboard.clone();
                    let paths = tokio::task::spawn_blocking(move || cb.read_copied_files())
                        .await
                        .unwrap_or_default();
                    let entries = state.downloads.register_files(paths);
                    let body = serde_json::json!({
                        "ok": true,
                        "files": entries,
                    })
                    .to_string()
                    .into_bytes();
                    let _ = write_http_response(
                        &mut stream,
                        200,
                        "application/json; charset=utf-8",
                        &[],
                        &body,
                        false,
                    )
                    .await;
                    false
                }
                "/prismdesk/files/download" => {
                    let token = head.query.get("id").cloned().unwrap_or_default();
                    handle_file_download_stream(&mut stream, &token, peer, &state).await;
                    false
                }
                "/prismdesk/files/range" => {
                    let token = head.query.get("id").cloned().unwrap_or_default();
                    let offset = head
                        .query
                        .get("offset")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                    let len = head
                        .query
                        .get("len")
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(1024 * 1024)
                        .min(crate::files::MAX_FILE_RANGE_CHUNK_BYTES);
                    handle_file_range_stream(&mut stream, &token, offset, len, &state, allow_keep_alive).await
                }
                "/prismdesk/wallpaper" if head.method == "GET" => {
                    let client_etag = head
                        .query
                        .get("etag")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let snap =
                        tokio::task::spawn_blocking(crate::wallpaper::get_host_wallpaper_cached)
                            .await
                            .ok()
                            .flatten();
                    match snap {
                        Some(w) if client_etag.as_deref() == Some(w.etag.as_str()) => {
                            let headers = vec![("ETag", w.etag)];
                            let _ = write_http_response(
                                &mut stream,
                                304,
                                w.content_type,
                                &headers,
                                &[],
                                false,
                            )
                            .await;
                        }
                        Some(w) => {
                            let headers = vec![("ETag", w.etag)];
                            let _ = write_http_response(
                                &mut stream,
                                200,
                                w.content_type,
                                &headers,
                                &w.bytes,
                                false,
                            )
                            .await;
                        }
                        None => {
                            let _ = write_http_response(
                                &mut stream,
                                404,
                                "application/json; charset=utf-8",
                                &[],
                                &json_error_bytes("Wallpaper unavailable"),
                                false,
                            )
                            .await;
                        }
                    }
                    false
                }
                _ => {
                    let _ = write_http_response(
                        &mut stream,
                        404,
                        "application/json; charset=utf-8",
                        &[],
                        &json_error_bytes("Not Found"),
                        false,
                    )
                    .await;
                    false
                }
            };

            carry = head.leftover;
            if !should_continue {
                break;
            }
            continue;
        }

        // Standard GameStream XML endpoints (single request, Connection: close)
        let (status_code, xml_body) = dispatch_gamestream_request_with_power_executor(
            &head.path,
            &head.query,
            peer,
            local_ip,
            is_https,
            client_cert_fp.as_deref(),
            client_cert_der.as_deref(),
            &state,
            &power_executor,
        )
        .await;

        let _ = write_http_response(
            &mut stream,
            status_code,
            "application/xml; charset=utf-8",
            &[],
            xml_body.as_bytes(),
            false,
        )
        .await;
        break;
    }

    let _ = stream.shutdown().await;
}

async fn handle_file_upload_stream<S>(
    stream: &mut S,
    head: &mut ParsedHttpHead,
    peer: SocketAddr,
    state: &NvHttpState,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let raw_name = head
        .query
        .get("name")
        .map(|s| s.as_str())
        .or_else(|| head.headers.get("x-filename").map(|s| s.as_str()))
        .unwrap_or("");
    let safe_name = match sanitize_upload_filename(raw_name) {
        Ok(n) => n,
        Err(err) => {
            let _ = write_http_response(
                stream,
                400,
                "application/json; charset=utf-8",
                &[],
                &json_error_bytes(&err),
                false,
            )
            .await;
            return;
        }
    };
    if head.content_length > MAX_TRANSFER_FILE_BYTES {
        let _ = write_http_response(
            stream,
            413,
            "application/json; charset=utf-8",
            &[],
            &json_error_bytes("File exceeds 2GB transfer limit"),
            false,
        )
        .await;
        return;
    }

    let target_dir = tokio::task::spawn_blocking(resolve_active_user_transfer_dir)
        .await
        .unwrap_or_else(|_| resolve_active_user_transfer_dir());
    if let Err(err) = tokio::fs::create_dir_all(&target_dir).await {
        let _ = write_http_response(
            stream,
            500,
            "application/json; charset=utf-8",
            &[],
            &json_error_bytes(&format!("create transfer dir failed: {err}")),
            false,
        )
        .await;
        return;
    }

    let target_path = allocate_unique_target_path(&target_dir, &safe_name);
    let saved_name = target_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&safe_name)
        .to_string();

    let mut file = match tokio::fs::File::create(&target_path).await {
        Ok(f) => f,
        Err(err) => {
            let _ = write_http_response(
                stream,
                500,
                "application/json; charset=utf-8",
                &[],
                &json_error_bytes(&format!("create target file failed: {err}")),
                false,
            )
            .await;
            return;
        }
    };

    let mut remaining = head.content_length;
    if !head.leftover.is_empty() && remaining > 0 {
        let n = (head.leftover.len() as u64).min(remaining) as usize;
        if let Err(err) = file.write_all(&head.leftover[..n]).await {
            let _ = tokio::fs::remove_file(&target_path).await;
            let _ = write_http_response(
                stream,
                500,
                "application/json; charset=utf-8",
                &[],
                &json_error_bytes(&format!("file write failed: {err}")),
                false,
            )
            .await;
            return;
        }
        head.leftover.drain(..n);
        remaining -= n as u64;
    }

    let mut buf = vec![0u8; 64 * 1024];
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let read_res = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            stream.read(&mut buf[..to_read]),
        )
        .await;
        match read_res {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => {
                drop(file);
                let _ = tokio::fs::remove_file(&target_path).await;
                let _ = write_http_response(
                    stream,
                    400,
                    "application/json; charset=utf-8",
                    &[],
                    &json_error_bytes("upload stream interrupted before completion"),
                    false,
                )
                .await;
                return;
            }
            Ok(Ok(n)) => {
                if let Err(err) = file.write_all(&buf[..n]).await {
                    drop(file);
                    let _ = tokio::fs::remove_file(&target_path).await;
                    let _ = write_http_response(
                        stream,
                        500,
                        "application/json; charset=utf-8",
                        &[],
                        &json_error_bytes(&format!("file write failed: {err}")),
                        false,
                    )
                    .await;
                    return;
                }
                remaining -= n as u64;
            }
        }
    }

    let _ = file.flush().await;
    state.logs.info(
        "files",
        format!(
            "Received file '{}' ({} bytes) from {} -> {}",
            saved_name,
            head.content_length,
            peer.ip(),
            target_path.display()
        ),
    );
    let result = FileUploadResult {
        saved_name,
        saved_path: target_path.display().to_string(),
        size: head.content_length,
    };
    let body = serde_json::to_vec(&result).unwrap_or_default();
    let _ = write_http_response(
        stream,
        200,
        "application/json; charset=utf-8",
        &[],
        &body,
        false,
    )
    .await;
}

async fn handle_file_download_stream<S>(
    stream: &mut S,
    token: &str,
    peer: SocketAddr,
    state: &NvHttpState,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let Some((path, name, size)) = state.downloads.lookup(token) else {
        let _ = write_http_response(
            stream,
            404,
            "application/json; charset=utf-8",
            &[],
            &json_error_bytes("Download token not found or expired"),
            false,
        )
        .await;
        return;
    };

    let mut file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(err) => {
            let _ = write_http_response(
                stream,
                404,
                "application/json; charset=utf-8",
                &[],
                &json_error_bytes(&format!("failed to open file: {err}")),
                false,
            )
            .await;
            return;
        }
    };

    let encoded_name = percent_encode_ascii(&name);
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {size}\r\nX-Filename: {encoded_name}\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(header.as_bytes()).await.is_err() {
        return;
    }

    let mut buf = vec![0u8; 64 * 1024];
    let mut sent: u64 = 0;
    loop {
        match file.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                if stream.write_all(&buf[..n]).await.is_err() {
                    return;
                }
                sent += n as u64;
            }
            Err(_) => break,
        }
    }
    let _ = stream.flush().await;
    state.logs.info(
        "files",
        format!("Sent copied file '{name}' ({sent} bytes) to {}", peer.ip()),
    );
}

async fn handle_file_range_stream<S>(
    stream: &mut S,
    token: &str,
    offset: u64,
    len: usize,
    state: &NvHttpState,
    allow_keep_alive: bool,
) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    use tokio::io::AsyncSeekExt;

    let Some((path, _name, size)) = state.downloads.lookup(token) else {
        let _ = write_http_response(
            stream,
            404,
            "application/json; charset=utf-8",
            &[],
            &json_error_bytes("Download token not found or expired"),
            false,
        )
        .await;
        return false;
    };
    if offset > size {
        let _ = write_http_response(
            stream,
            416,
            "application/json; charset=utf-8",
            &[],
            &json_error_bytes("Range offset exceeds file size"),
            allow_keep_alive,
        )
        .await;
        return allow_keep_alive;
    }
    let to_read = ((size - offset) as usize).min(len);
    let mut file = match tokio::fs::File::open(&path).await {
        Ok(f) => f,
        Err(err) => {
            let _ = write_http_response(
                stream,
                404,
                "application/json; charset=utf-8",
                &[],
                &json_error_bytes(&format!("failed to open file: {err}")),
                false,
            )
            .await;
            return false;
        }
    };
    if offset > 0 && file.seek(std::io::SeekFrom::Start(offset)).await.is_err() {
        let _ = write_http_response(
            stream,
            500,
            "application/json; charset=utf-8",
            &[],
            &json_error_bytes("file seek failed"),
            false,
        )
        .await;
        return false;
    }
    let mut buf = vec![0u8; to_read];
    let mut filled = 0usize;
    while filled < to_read {
        match file.read(&mut buf[filled..]).await {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => break,
        }
    }
    buf.truncate(filled);
    let headers = [
        ("X-File-Size", size.to_string()),
        ("X-Range-Offset", offset.to_string()),
    ];
    write_http_response(
        stream,
        200,
        "application/octet-stream",
        &headers,
        &buf,
        allow_keep_alive,
    )
    .await
        && allow_keep_alive
}

fn percent_encode_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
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
            if !is_https || !client_paired {
                state.logs.warn(
                    "pair",
                    format!(
                        "Rejected unauthenticated /unpair from {} (https={is_https}, paired={client_paired})",
                        peer.ip()
                    ),
                );
                return (
                    403,
                    r#"<?xml version="1.0" encoding="utf-8"?><root status_code="403" status_message="Client certificate not paired"></root>"#
                        .to_string(),
                );
            }
            if let Some(fp) = client_cert_fp {
                let _ = state.pairing.revoke_by_fingerprint(fp);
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
            handle_launch_or_resume(
                path == "/resume",
                query,
                peer,
                local_ip,
                client_cert_fp,
                state,
            )
            .await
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

    let mut modes: Vec<(u32, u32, u32)> = Vec::new();
    if let Ok(outputs) = enumerate_dxgi_outputs() {
        for o in outputs.into_iter().filter(|o| o.attached_to_desktop && o.width >= 640 && o.height >= 360) {
            for hz in [60u32, 120, 144] {
                if !modes.contains(&(o.width, o.height, hz)) {
                    modes.push((o.width, o.height, hz));
                }
            }
        }
    }
    for standard in [
        (3840u32, 2160u32, 60u32),
        (3840, 2160, 120),
        (2560, 1440, 60),
        (2560, 1440, 120),
        (2560, 1440, 144),
        (1920, 1080, 60),
        (1920, 1080, 120),
        (1920, 1080, 144),
    ] {
        if !modes.contains(&standard) {
            modes.push(standard);
        }
    }
    let mut modes_xml = String::with_capacity(modes.len() * 88);
    for (w, h, hz) in modes {
        modes_xml.push_str(&format!(
            "    <DisplayMode><Width>{w}</Width><Height>{h}</Height><RefreshRate>{hz}</RefreshRate></DisplayMode>\n"
        ));
    }

    let release = env!("CARGO_PKG_VERSION");
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <prismdesk_version>{release}</prismdesk_version>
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
{modes_xml}  </SupportedDisplayMode>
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

fn parse_origin_hosts_param(query: &HashMap<String, String>) -> Vec<String> {
    let Some(raw) = query.get("prismdesk_origin_hosts") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for part in raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty()
            || trimmed.len() > 128
            || !trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            continue;
        }
        if !out
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_string());
            if out.len() >= 16 {
                break;
            }
        }
    }
    out
}

async fn resolve_launch_client_identity(
    peer: SocketAddr,
    client_cert_fp: Option<&str>,
    state: &NvHttpState,
) -> (String, String) {
    let paired_rec = client_cert_fp.and_then(|fp| state.pairing.find_by_fingerprint(fp));
    let net_whois = if peer.ip().is_loopback() {
        let peer_port = peer.port();
        tokio::task::spawn_blocking(move || verify_same_tailscale_owner_via_net_ipc_port(peer_port))
            .await
            .ok()
            .and_then(|r| r.ok())
    } else {
        None
    };

    let client_ip = if !peer.ip().is_loopback() {
        peer.ip().to_string()
    } else if let Some(ref whois) = net_whois {
        whois.ip.to_string()
    } else if let Some(ip) = paired_rec
        .as_ref()
        .and_then(|r| r.last_seen_ip.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        ip.to_string()
    } else {
        peer.ip().to_string()
    };

    let device_name = paired_rec
        .as_ref()
        .map(|r| r.device_name.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            net_whois
                .as_ref()
                .map(|w| w.hostname.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();

    (client_ip, device_name)
}

async fn handle_launch_or_resume(
    is_resume: bool,
    query: &HashMap<String, String>,
    peer: SocketAddr,
    local_ip: std::net::IpAddr,
    client_cert_fp: Option<&str>,
    state: &NvHttpState,
) -> (u16, String) {
    let (resolved_client_ip, resolved_device_name) =
        resolve_launch_client_identity(peer, client_cert_fp, state).await;
    let origin_hosts = parse_origin_hosts_param(query);
    if let Some(reason) = state.sessions.check_incoming_loop_conflict(
        &state.identity.unique_id,
        &resolved_client_ip,
        &resolved_device_name,
        &origin_hosts,
    ) {
        state.logs.warn(
            "nvhttp",
            format!(
                "Blocked {} from '{}' ({}): {reason}",
                if is_resume { "/resume" } else { "/launch" },
                resolved_device_name,
                resolved_client_ip
            ),
        );
        return (409, loop_conflict_error_xml(&reason));
    }

    // Snapshot previous active session config BEFORE stopping it so `/resume` preserves the
    // existing mode/appid/hdr/codec whenever the client omits optional query parameters.
    let prev_cfg = if is_resume {
        state.sessions.active_session_config()
    } else {
        None
    };

    let app_id = query
        .get("appid")
        .and_then(|s| s.parse::<u32>().ok())
        .or_else(|| prev_cfg.as_ref().map(|c| c.app_id))
        .unwrap_or(1);
    let use_virtual = app_id == 2;
    let app_title = if use_virtual {
        "PrismDesk Virtual Display".to_string()
    } else {
        "Desktop".to_string()
    };

    let (mut width, mut height, mut fps) = prev_cfg
        .as_ref()
        .map(|c| (c.width, c.height, c.fps))
        .unwrap_or((2560u32, 1440u32, 60u32));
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

    let mut rikey = prev_cfg.as_ref().map(|c| c.rikey).unwrap_or([0u8; 16]);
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
        .or_else(|| prev_cfg.as_ref().map(|c| c.rikey_id))
        .unwrap_or(0);
    let hdr = match query.get("hdrMode").map(String::as_str) {
        Some("1") => true,
        Some("0") => false,
        _ => prev_cfg.as_ref().map(|c| c.hdr).unwrap_or(false),
    };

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
            // Smart Exclusive Virtual Display (Apollo-style default):
            // When `ensure_only_display && headless_mode` are enabled, create ONE sole 1:1 virtual
            // primary display matching the client and temporarily detach physical displays so all
            // existing windows converge onto the streamed display and DP deep-sleep never disrupts
            // the session. Users can still add extra virtual extended displays on demand via HUD.
            // When `ensure_only_display` is disabled, NEVER silently append a second extended
            // virtual monitor if a physical display is already active — only attach a virtual
            // display when explicitly requested (`appid=2`) or headless (0 active displays).
            let smart_exclusive_virtual = vda_state.ensure_only_display && vda_state.headless_mode;
            let host_is_headless = vda_report.active_displays.is_empty();
            if smart_exclusive_virtual || want_exclusive_blackout {
                match state.vda.ensure_virtual_display(width, height, fps, true) {
                    Ok(st) => {
                        target_output_name = state.vda.active_virtual_output_name();
                        effective_use_virtual = true;
                        state.logs.info(
                            "vda",
                            format!(
                                "Activated smart exclusive SudoVDA virtual display {}x{}@{}Hz (output={}, exclusive={})",
                                width,
                                height,
                                fps,
                                target_output_name.as_deref().unwrap_or("auto"),
                                st.exclusive_active
                            ),
                        );
                    }
                    Err(e) => {
                        state.logs.warn(
                            "vda",
                            format!(
                                "Smart exclusive SudoVDA activation ({width}x{height}@{fps}) fell back to physical display: {e}"
                            ),
                        );
                    }
                }
            } else if use_virtual || host_is_headless {
                match state.vda.ensure_virtual_display(width, height, fps, false) {
                    Ok(_) => {
                        target_output_name = state.vda.active_virtual_output_name();
                        effective_use_virtual = true;
                        state.logs.info(
                            "vda",
                            format!(
                                "Activated SudoVDA virtual display {}x{}@{}Hz (output={}, exclusive=false, headless={})",
                                width,
                                height,
                                fps,
                                target_output_name.as_deref().unwrap_or("auto"),
                                host_is_headless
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
        initial_derp: query.get("prismdesk_derp").is_some_and(|v| v == "1"),
        app_id,
        app_title: app_title.clone(),
        width,
        height,
        fps,
        bitrate_kbps: prev_cfg.as_ref().map(|c| c.bitrate_kbps).unwrap_or(40_000),
        codec: prev_cfg.as_ref().map(|c| c.codec).unwrap_or(HostVideoCodec::Hevc),
        hdr,
        color_range_full: prev_cfg
            .as_ref()
            .map(|c| c.color_range_full)
            .unwrap_or(false),
        max_ref_frames: prev_cfg.as_ref().map(|c| c.max_ref_frames).unwrap_or(1),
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
    state.sessions.set_active_client(ActiveClientInfo {
        client_ip: resolved_client_ip.clone(),
        device_name: resolved_device_name.clone(),
        cert_fingerprint: client_cert_fp.unwrap_or_default().to_string(),
        origin_hosts,
    });
    // Arm a launch-level abandonment watchdog immediately so if the client fails/drops between
    // `/launch` and `RTSP SETUP`, VDA blackout + host audio mute + local input guard auto-restore
    // instead of permanently locking out the host!
    state.sessions.arm_launch_abandonment_watchdog();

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
        r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200"><{session_tag}>1</{session_tag}><sessionUrl0>rtsp://{host_ip}:{}</sessionUrl0><prismdesk_route_updates>1</prismdesk_route_updates></root>"#,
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

fn loop_conflict_error_xml(reason: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><root status_code="409" status_message="{}"><gamesession>0</gamesession></root>"#,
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
            clipboard: HostClipboardManager::new(),
            downloads: SharedDownloadRegistry::new(),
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
            clipboard: HostClipboardManager::new(),
            downloads: SharedDownloadRegistry::new(),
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

    #[tokio::test]
    async fn prismdesk_cursor_displays_sas_and_files_mtls_roundtrip() {
        use crate::cursor::POINTER_SHAPE_COLOR;
        use crate::power::PowerExecutionOutcome;
        use prismdesk_client::certs::ClientIdentity;
        use prismdesk_client::cursor::RemoteCursorSnapshot;
        use prismdesk_client::gamestream::{
            download_remote_copied_file, list_remote_displays, send_remote_power,
            PersistentMtlsSession,
        };
        use std::sync::Mutex as StdMutex;
        use std::time::Duration;

        let tmp = std::env::temp_dir().join(format!("prismdesk-ext-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let identity = HostIdentity::load_or_generate(&tmp.join("host_certs")).unwrap();
        let pairing = PairingManager::load_or_create(&tmp.join("host_store")).unwrap();
        let logs = HostLogRing::new(128, None);
        let sessions = StreamingSessionManager::new(logs.clone());
        let vda = Arc::new(VirtualDisplayManager::new(Arc::new(WindowsDisplayBackend)));
        let privacy = HostPrivacyCoordinator::new_noop_for_tests(tmp.clone(), vda.clone(), logs.clone());
        let downloads = SharedDownloadRegistry::new();

        let paired_client = ClientIdentity::generate_in(&tmp.join("client_paired")).unwrap();
        let unpaired_client = ClientIdentity::generate_in(&tmp.join("client_unpaired")).unwrap();
        pairing
            .auto_pair_client_cert(
                &paired_client.unique_id,
                "Paired-Client",
                &paired_client.cert_pem,
                &paired_client.fingerprint_sha256,
                "127.0.0.1",
            )
            .unwrap();

        let https_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let https_port = https_listener.local_addr().unwrap().port();

        let state = NvHttpState {
            hostname: "PrismDesk-ExtTest".into(),
            http_port: 47989,
            https_port,
            rtsp_port: 48010,
            video_port: 0,
            control_port: 0,
            audio_port: 0,
            identity: identity.clone(),
            pairing,
            encoder_caps: evaluate_gpu_encoder_truth("Mock GPU", vec![]),
            vda,
            privacy,
            sessions: sessions.clone(),
            clipboard: HostClipboardManager::new(),
            downloads: downloads.clone(),
            logs,
            pair_wait_timeout_secs: 5,
            auto_pair_same_tailnet: Arc::new(AtomicBool::new(false)),
            tailscale_verifier: default_tailscale_verifier(),
        };

        let recorded_sas: Arc<StdMutex<Vec<PowerAction>>> = Arc::new(StdMutex::new(Vec::new()));
        let rec_clone = recorded_sas.clone();
        let mock_power: PowerExecutor = Arc::new(move |action, delay| {
            rec_clone.lock().unwrap().push(action);
            PowerExecutionOutcome {
                accepted: true,
                delay_secs: delay,
                message: format!("ok {}", action.as_str()),
            }
        });

        let acceptor = build_tls_acceptor(&identity).unwrap();
        let (tx, rx) = watch::channel(false);
        let srv = tokio::spawn(serve_https_with_power_executor(
            https_listener,
            acceptor,
            state,
            rx,
            mock_power,
        ));

        // 1. Unpaired client must receive 403 on /prismdesk/cursor
        let unpaired_cert = identity.cert_pem.clone();
        let unpaired_id = unpaired_client.clone();
        let status_unpaired = tokio::task::spawn_blocking(move || {
            let mut s = PersistentMtlsSession::new(
                "127.0.0.1",
                https_port,
                unpaired_id,
                Some(&unpaired_cert),
            )
            .unwrap();
            s.request_binary(
                "GET",
                "/prismdesk/cursor?since=0&timeout_ms=100",
                &[],
                &[],
                Duration::from_secs(5),
            )
            .unwrap()
            .status
        })
        .await
        .unwrap();
        assert_eq!(status_unpaired, 403);

        // 2. Paired client receives live cursor shape pushed via CursorSyncHub over keep-alive mTLS
        let hub = sessions.cursor_hub();
        let sample_pixels = vec![0x7Fu8; 16 * 16 * 4];
        let expected_pixels = sample_pixels.clone();
        let host_cert = identity.cert_pem.clone();
        let paired_id = paired_client.clone();

        let cursor_task = tokio::task::spawn_blocking(move || {
            let mut s = PersistentMtlsSession::new(
                "127.0.0.1",
                https_port,
                paired_id,
                Some(&host_cert),
            )
            .unwrap();
            let r1 = s
                .request_binary(
                    "GET",
                    "/prismdesk/cursor?since=0&timeout_ms=3000",
                    &[],
                    &[],
                    Duration::from_secs(6),
                )
                .unwrap();
            // Second request on same keep-alive connection with current seq times out with 204
            let snap = RemoteCursorSnapshot::decode_wire(&r1.body).unwrap();
            let r2 = s
                .request_binary(
                    "GET",
                    &format!("/prismdesk/cursor?since={}&timeout_ms=80", snap.seq),
                    &[],
                    &[],
                    Duration::from_secs(6),
                )
                .unwrap();
            (r1.status, snap, r2.status)
        });

        tokio::time::sleep(Duration::from_millis(60)).await;
        hub.update_shape(
            POINTER_SHAPE_COLOR,
            16,
            16,
            64,
            4,
            5,
            sample_pixels,
            Some(true),
        );

        let (st1, snap, st2) = cursor_task.await.unwrap();
        assert_eq!(st1, 200);
        assert_eq!(st2, 204);
        assert!(snap.visible);
        let shape = snap.shape.expect("cursor shape present");
        assert_eq!(shape.width, 16);
        assert_eq!(shape.height, 16);
        assert_eq!(shape.hotspot_x, 4);
        assert_eq!(shape.hotspot_y, 5);
        assert_eq!(shape.data, expected_pixels);

        // 3. /prismdesk/displays returns valid JSON
        let host_cert2 = identity.cert_pem.clone();
        let paired_id2 = paired_client.clone();
        let disp_resp = tokio::task::spawn_blocking(move || {
            list_remote_displays("127.0.0.1", https_port, &paired_id2, Some(&host_cert2)).unwrap()
        })
        .await
        .unwrap();
        assert!(disp_resp.displays.len() <= 32);

        // 4. /power?action=sas invokes PowerAction::SendSas
        let host_cert3 = identity.cert_pem.clone();
        let paired_id3 = paired_client.clone();
        let sas_resp = tokio::task::spawn_blocking(move || {
            send_remote_power("127.0.0.1", https_port, &paired_id3, Some(&host_cert3), "sas", 0)
                .unwrap()
        })
        .await
        .unwrap();
        assert!(sas_resp.accepted);
        assert_eq!(*recorded_sas.lock().unwrap(), vec![PowerAction::SendSas]);

        // 5. /prismdesk/files/download streams registered file byte-for-byte
        let src_file = tmp.join("sample_table.csv");
        let file_payload = b"col1,col2\n100,hello_prismdesk\n".repeat(128);
        std::fs::write(&src_file, &file_payload).unwrap();
        let reg_entries = downloads.register_files(vec![src_file]);
        assert_eq!(reg_entries.len(), 1);
        let dl_token = reg_entries[0].id.clone();
        let dl_name = reg_entries[0].name.clone();
        let dl_dir = tmp.join("downloads");
        let host_cert4 = identity.cert_pem.clone();
        let paired_id4 = paired_client.clone();
        let saved_path = tokio::task::spawn_blocking(move || {
            download_remote_copied_file(
                "127.0.0.1",
                https_port,
                &paired_id4,
                Some(&host_cert4),
                &dl_token,
                &dl_name,
                &dl_dir,
            )
            .unwrap()
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(&saved_path).unwrap(), file_payload);

        let _ = tx.send(true);
        let _ = srv.await;
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn unpair_requires_mtls_paired_cert_and_only_revokes_caller_identity() {
        let tmp = std::env::temp_dir().join(format!("prismdesk-unpair-sec-{}", Uuid::new_v4()));
        let identity = HostIdentity::load_or_generate(&tmp.join("certs")).unwrap();
        let pairing = PairingManager::load_or_create(&tmp).unwrap();
        let logs = HostLogRing::new(64, None);
        let vda = Arc::new(VirtualDisplayManager::new_windows());
        let sessions = StreamingSessionManager::new(logs.clone());
        sessions.configure_test_hooks(false, false, None);
        let privacy = HostPrivacyCoordinator::new_windows(
            tmp.clone(),
            crate::cert::HostSettings::default(),
            vda.clone(),
            logs.clone(),
        );

        let client_a = prismdesk_client::certs::ClientIdentity::generate_in(&tmp.join("client_a")).unwrap();
        let client_b = prismdesk_client::certs::ClientIdentity::generate_in(&tmp.join("client_b")).unwrap();
        pairing
            .auto_pair_client_cert(
                &client_a.unique_id,
                "ClientA",
                &client_a.cert_pem,
                &client_a.fingerprint_sha256,
                "100.64.0.10",
            )
            .unwrap();
        pairing
            .auto_pair_client_cert(
                &client_b.unique_id,
                "ClientB",
                &client_b.cert_pem,
                &client_b.fingerprint_sha256,
                "100.64.0.20",
            )
            .unwrap();

        let state = NvHttpState {
            hostname: "HostSec".into(),
            http_port: 47989,
            https_port: 47984,
            rtsp_port: 48010,
            video_port: 0,
            control_port: 0,
            audio_port: 0,
            identity,
            pairing: pairing.clone(),
            encoder_caps: crate::encoder::probe_host_encoder_capabilities(),
            vda,
            privacy,
            sessions,
            clipboard: HostClipboardManager::new(),
            downloads: SharedDownloadRegistry::new(),
            logs,
            pair_wait_timeout_secs: 5,
            auto_pair_same_tailnet: Arc::new(AtomicBool::new(false)),
            tailscale_verifier: default_tailscale_verifier(),
        };

        let peer: SocketAddr = "100.64.0.99:55555".parse().unwrap();
        let local_ip = "100.64.0.1".parse().unwrap();

        // 1. Plain HTTP /unpair with target client_id -> MUST return 403 and NOT revoke!
        let mut q = HashMap::new();
        q.insert("uniqueid".into(), client_a.unique_id.clone());
        let (code, _) = dispatch_gamestream_request(
            "/unpair", &q, peer, local_ip, false, None, None, &state,
        )
        .await;
        assert_eq!(code, 403);
        assert!(pairing.is_fingerprint_paired(&client_a.fingerprint_sha256));

        // 2. Plain HTTP /unpair with target last_seen_ip -> MUST return 403 and NOT revoke!
        let mut q_ip = HashMap::new();
        q_ip.insert("uniqueid".into(), "100.64.0.10".into());
        let (code, _) = dispatch_gamestream_request(
            "/unpair", &q_ip, peer, local_ip, false, None, None, &state,
        )
        .await;
        assert_eq!(code, 403);
        assert!(pairing.is_fingerprint_paired(&client_a.fingerprint_sha256));

        // 3. Unpaired HTTPS /unpair -> MUST return 403 and NOT revoke!
        let attacker = prismdesk_client::certs::ClientIdentity::generate_in(&tmp.join("attacker")).unwrap();
        let (code, _) = dispatch_gamestream_request(
            "/unpair",
            &q,
            peer,
            local_ip,
            true,
            Some(&attacker.fingerprint_sha256),
            Some(&attacker.cert_der),
            &state,
        )
        .await;
        assert_eq!(code, 403);
        assert!(pairing.is_fingerprint_paired(&client_a.fingerprint_sha256));
        assert!(pairing.is_fingerprint_paired(&client_b.fingerprint_sha256));

        // 4. Paired ClientA sending HTTPS /unpair?uniqueid=<ClientB> MUST only revoke ClientA, NEVER ClientB!
        let mut q_cross = HashMap::new();
        q_cross.insert("uniqueid".into(), client_b.unique_id.clone());
        let (code, _) = dispatch_gamestream_request(
            "/unpair",
            &q_cross,
            peer,
            local_ip,
            true,
            Some(&client_a.fingerprint_sha256),
            Some(&client_a.cert_der),
            &state,
        )
        .await;
        assert_eq!(code, 200);
        assert!(
            !pairing.is_fingerprint_paired(&client_a.fingerprint_sha256),
            "authenticated ClientA should revoke itself"
        );
        assert!(
            pairing.is_fingerprint_paired(&client_b.fingerprint_sha256),
            "ClientA must NEVER be able to revoke ClientB via uniqueid"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn resume_preserves_active_session_mode_or_honors_explicit_query_params() {
        let tmp = std::env::temp_dir().join(format!("prismdesk-resume-mode-{}", Uuid::new_v4()));
        let identity = HostIdentity::load_or_generate(&tmp.join("certs")).unwrap();
        let pairing = PairingManager::load_or_create(&tmp).unwrap();
        let logs = HostLogRing::new(64, None);
        let vda = Arc::new(VirtualDisplayManager::new_windows());
        let sessions = StreamingSessionManager::new(logs.clone());
        sessions.configure_test_hooks(false, false, None);
        let privacy = HostPrivacyCoordinator::new_windows(
            tmp.clone(),
            crate::cert::HostSettings::default(),
            vda.clone(),
            logs.clone(),
        );

        let client = prismdesk_client::certs::ClientIdentity::generate_in(&tmp.join("client")).unwrap();
        pairing
            .auto_pair_client_cert(
                &client.unique_id,
                "ClientResume",
                &client.cert_pem,
                &client.fingerprint_sha256,
                "127.0.0.1",
            )
            .unwrap();

        let state = NvHttpState {
            hostname: "HostResume".into(),
            http_port: 47989,
            https_port: 47984,
            rtsp_port: 48010,
            video_port: 0,
            control_port: 0,
            audio_port: 0,
            identity,
            pairing,
            encoder_caps: crate::encoder::probe_host_encoder_capabilities(),
            vda,
            privacy,
            sessions: sessions.clone(),
            clipboard: HostClipboardManager::new(),
            downloads: SharedDownloadRegistry::new(),
            logs,
            pair_wait_timeout_secs: 5,
            auto_pair_same_tailnet: Arc::new(AtomicBool::new(false)),
            tailscale_verifier: default_tailscale_verifier(),
        };

        let peer: SocketAddr = "127.0.0.1:51234".parse().unwrap();
        let local_ip = "127.0.0.1".parse().unwrap();

        // 1. Launch at 1920x1080@120 HDR on appid=2
        let mut launch_q = HashMap::new();
        launch_q.insert("appid".into(), "2".into());
        launch_q.insert("mode".into(), "1920x1080x120".into());
        launch_q.insert("hdrMode".into(), "1".into());
        let (code, _) = dispatch_gamestream_request(
            "/launch",
            &launch_q,
            peer,
            local_ip,
            true,
            Some(&client.fingerprint_sha256),
            Some(&client.cert_der),
            &state,
        )
        .await;
        assert_eq!(code, 200);
        let cfg1 = sessions.active_session_config().unwrap();
        assert_eq!((cfg1.app_id, cfg1.width, cfg1.height, cfg1.fps, cfg1.hdr), (2, 1920, 1080, 120, true));

        // 2. Legacy /resume with NO appid/mode/hdrMode -> MUST preserve 1920x1080@120 HDR appid=2!
        let (code, _) = dispatch_gamestream_request(
            "/resume",
            &HashMap::new(),
            peer,
            local_ip,
            true,
            Some(&client.fingerprint_sha256),
            Some(&client.cert_der),
            &state,
        )
        .await;
        assert_eq!(code, 200);
        let cfg2 = sessions.active_session_config().unwrap();
        assert_eq!(
            (cfg2.app_id, cfg2.width, cfg2.height, cfg2.fps, cfg2.hdr),
            (2, 1920, 1080, 120, true),
            "/resume without params must preserve active session config rather than resetting to 2560x1440@60"
        );

        // 3. /resume WITH explicit params -> MUST honor the requested appid/mode/hdrMode!
        let mut resume_q = HashMap::new();
        resume_q.insert("appid".into(), "1".into());
        resume_q.insert("mode".into(), "3840x2160x60".into());
        resume_q.insert("hdrMode".into(), "0".into());
        let (code, _) = dispatch_gamestream_request(
            "/resume",
            &resume_q,
            peer,
            local_ip,
            true,
            Some(&client.fingerprint_sha256),
            Some(&client.cert_der),
            &state,
        )
        .await;
        assert_eq!(code, 200);
        let cfg3 = sessions.active_session_config().unwrap();
        assert_eq!(
            (cfg3.app_id, cfg3.width, cfg3.height, cfg3.fps, cfg3.hdr),
            (1, 3840, 2160, 60, false)
        );

        sessions.stop_session_async().await;
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn launch_rejects_reverse_loop_and_origin_chain_with_409_and_tracks_active_client() {
        let tmp = std::env::temp_dir().join(format!(
            "prismdesk-nvhttp-loopguard-{}",
            uuid::Uuid::new_v4()
        ));
        let identity = HostIdentity::load_or_generate(&tmp.join("certs")).unwrap();
        let pairing = PairingManager::load_or_create(&tmp).unwrap();
        let client = HostIdentity::load_or_generate(&tmp.join("client_certs")).unwrap();
        pairing
            .auto_pair_client_cert(
                "client-work",
                "READYTOWORK",
                &client.cert_pem,
                &client.fingerprint_sha256,
                "100.98.34.107",
            )
            .unwrap();

        let logs = HostLogRing::new(64, None);
        let sessions = StreamingSessionManager::new(logs.clone());
        sessions.configure_test_hooks(false, false, None);

        let vda = Arc::new(VirtualDisplayManager::new_windows());
        let privacy = HostPrivacyCoordinator::new_windows(
            tmp.clone(),
            crate::cert::HostSettings::default(),
            vda.clone(),
            logs.clone(),
        );
        let state = NvHttpState {
            hostname: "KNIGHT".into(),
            http_port: 47989,
            https_port: 47984,
            rtsp_port: 48010,
            video_port: 47998,
            control_port: 47999,
            audio_port: 48000,
            identity: identity.clone(),
            pairing,
            encoder_caps: crate::encoder::probe_host_encoder_capabilities(),
            vda,
            privacy,
            sessions: sessions.clone(),
            clipboard: HostClipboardManager::new(),
            downloads: SharedDownloadRegistry::new(),
            logs,
            pair_wait_timeout_secs: 5,
            auto_pair_same_tailnet: Arc::new(AtomicBool::new(true)),
            tailscale_verifier: default_tailscale_verifier(),
        };

        let peer: SocketAddr = "100.98.34.107:51234".parse().unwrap();
        let local_ip: IpAddr = "100.64.0.10".parse().unwrap();

        // 1. Register outgoing session from KNIGHT -> READYTOWORK (100.98.34.107).
        sessions.set_outgoing_sessions(
            0,
            vec![crate::ipc::OutgoingSessionInfo {
                target_ip: "100.98.34.107".into(),
                target_name: "prismdesk-readytowork".into(),
                target_unique_id: "uid-work".into(),
            }],
        );

        let mut launch_q = HashMap::new();
        launch_q.insert("appid".into(), "1".into());
        launch_q.insert("mode".into(), "1920x1080x60".into());

        // Reverse /launch from READYTOWORK MUST be rejected with HTTP 409 without activating a session!
        let (code, body) = dispatch_gamestream_request(
            "/launch",
            &launch_q,
            peer,
            local_ip,
            true,
            Some(&client.fingerprint_sha256),
            Some(&client.cert_der),
            &state,
        )
        .await;
        assert_eq!(code, 409, "reverse loop must return HTTP 409; body={body}");
        assert!(body.contains("Loopback remote control blocked"));
        assert_eq!(sessions.active_client_count(), 0);
        assert!(sessions.active_client_info().is_none());

        // 2. Clear outgoing sessions, but include KNIGHT's own unique_id in prismdesk_origin_hosts -> STILL 409!
        sessions.set_outgoing_sessions(0, Vec::new());
        let mut chain_q = launch_q.clone();
        chain_q.insert(
            "prismdesk_origin_hosts".into(),
            format!("other-uid,{}", identity.unique_id),
        );
        let (code2, body2) = dispatch_gamestream_request(
            "/launch",
            &chain_q,
            peer,
            local_ip,
            true,
            Some(&client.fingerprint_sha256),
            Some(&client.cert_der),
            &state,
        )
        .await;
        assert_eq!(code2, 409, "origin chain cycle must return HTTP 409; body={body2}");
        assert_eq!(sessions.active_client_count(), 0);

        // 3. Legitimate launch with non-conflicting origin_hosts succeeds and records active_client!
        let mut ok_q = launch_q.clone();
        ok_q.insert("prismdesk_origin_hosts".into(), "uid-work".into());
        let (code3, _) = dispatch_gamestream_request(
            "/launch",
            &ok_q,
            peer,
            local_ip,
            true,
            Some(&client.fingerprint_sha256),
            Some(&client.cert_der),
            &state,
        )
        .await;
        assert_eq!(code3, 200);
        let active = sessions.active_client_info().expect("active_client recorded");
        assert_eq!(active.client_ip, "100.98.34.107");
        assert_eq!(active.device_name, "READYTOWORK");
        assert_eq!(active.origin_hosts, vec!["uid-work".to_string()]);

        sessions.stop_session_async().await;
        assert!(sessions.active_client_info().is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
