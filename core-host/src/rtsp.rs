use crate::encoder::{HostEncoderCapabilities, HostVideoCodec};
use crate::enet_server::{EnetEvent, EnetServer};
use crate::log_ring::HostLogRing;
use crate::stream::{SessionCleanupReason, StreamSessionConfig, StreamingSessionManager};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

const MAX_RTSP_REQUEST_BYTES: usize = 128 * 1024;
const RTSP_READ_TIMEOUT_SECS: u64 = 15;

#[derive(Debug, Clone)]
pub struct RtspRequest {
    pub method: String,
    pub target: String,
    pub cseq: String,
    pub headers: HashMap<String, String>,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct RtspResponse {
    pub headers: String,
    pub body: Option<String>,
}

impl RtspResponse {
    pub fn to_tcp_bytes(&self) -> Vec<u8> {
        let mut out = self.headers.as_bytes().to_vec();
        if let Some(ref b) = self.body {
            out.extend_from_slice(b.as_bytes());
        }
        out
    }
}

pub fn parse_rtsp_request(raw: &str) -> Option<RtspRequest> {
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .or_else(|| raw.split_once("\n\n"))
        .unwrap_or((raw, ""));
    let mut lines = head.lines();
    let req_line = lines.next()?.trim();
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_ascii_uppercase();
    let target = parts.next()?.to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let cseq = headers
        .get("cseq")
        .cloned()
        .unwrap_or_else(|| "1".to_string());

    Some(RtspRequest {
        method,
        target,
        cseq,
        headers,
        body: body.to_string(),
    })
}

/// Extracts Moonlight client stream parameters from RTSP `ANNOUNCE` SDP attributes.
pub fn apply_announce_sdp(body: &str, cfg: &mut StreamSessionConfig) {
    for line in body.lines() {
        let trimmed = line.trim();
        let Some(attr) = trimmed.strip_prefix("a=") else {
            continue;
        };
        let Some((k, v)) = attr.split_once(':') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "x-nv-video[0].clientViewportWd" => {
                if let Ok(w) = v.parse::<u32>() {
                    cfg.width = w.clamp(320, 7680);
                }
            }
            "x-nv-video[0].clientViewportHt" => {
                if let Ok(h) = v.parse::<u32>() {
                    cfg.height = h.clamp(240, 4320);
                }
            }
            "x-nv-video[0].maxFPS" => {
                if let Ok(fps) = v.parse::<u32>() {
                    cfg.fps = fps.clamp(15, 240);
                }
            }
            "x-nv-video[0].packetSize" => {
                if let Ok(ps) = v.parse::<usize>() {
                    cfg.packet_size = ((ps.clamp(256, 4096)) / 16) * 16;
                }
            }
            "x-nv-vqos[0].bw.maximumBitrateKbps" | "x-ml-video.configuredBitrateKbps" => {
                if let Ok(kbps) = v.parse::<u32>() {
                    cfg.bitrate_kbps = kbps.clamp(500, 150_000);
                }
            }
            "x-nv-vqos[0].bitStreamFormat" => {
                // 0 = H.264, 1 = HEVC, 2 = AV1
                cfg.codec = if v == "0" {
                    HostVideoCodec::H264
                } else {
                    HostVideoCodec::Hevc
                };
            }
            "x-nv-video[0].dynamicRangeMode" => {
                cfg.hdr = v == "1";
            }
            "x-nv-video[0].encoderCscMode" => {
                // Moonlight SdpGenerator.c: (colorSpace << 1) | colorRange
                // bit 0: 0 = Limited (16..235), 1 = Full (0..255). e.g. 2 = BT.709 Limited, 3 = BT.709 Full.
                if let Ok(csc_mode) = v.parse::<u32>() {
                    cfg.color_range_full = (csc_mode & 0x01) != 0;
                }
            }
            "x-nv-video[0].maxNumReferenceFrames" => {
                if let Ok(refs) = v.parse::<u32>() {
                    // 0 in Moonlight SDP means "host chooses"; keep 1 for minimum DPB decode delay.
                    cfg.max_ref_frames = if refs == 0 { 1 } else { refs.clamp(1, 4) };
                }
            }
            "x-ss-general.encryptionEnabled" => {
                if let Ok(flags) = v.parse::<u32>() {
                    cfg.control_encryption_v2 = (flags & 0x01) != 0;
                    if (flags & 0x04) != 0 {
                        cfg.audio_encryption_enabled = true;
                    }
                }
            }
            "x-nv-general.featureFlags" => {
                if let Ok(flags) = v.parse::<u32>() {
                    // NVFF_AUDIO_ENCRYPTION = 0x20
                    cfg.audio_encryption_enabled = (flags & 0x20) != 0;
                }
            }
            _ => {}
        }
    }
}

/// Builds the RTSP `DESCRIBE` SDP payload with exact attributes expected by `moonlight-common-c`.
///
/// Key protocol requirements verified against `RtspConnection.c` & `VideoFormats.c`:
/// - `sprop-parameter-sets=AAAAAU` signals HEVC capability (`chooseVideoFormat()`).
/// - `AV1/90000` signals AV1 capability (`chooseVideoFormat()`).
/// - `a=x-ss-general.encryptionSupported:1` enables `SS_ENC_CONTROL_V2` (12-byte AES-128-GCM IV).
pub fn build_describe_sdp(hevc_supported: bool, av1_supported: bool) -> String {
    let mut sdp = String::with_capacity(512);
    sdp.push_str("v=0\r\n");
    sdp.push_str("o=PrismDesk 0 0 IN IP4 0.0.0.0\r\n");
    sdp.push_str("s=PrismDesk Stream\r\n");
    sdp.push_str("t=0 0\r\n");
    sdp.push_str("a=x-ss-general.featureFlags:1\r\n");
    sdp.push_str("a=x-ss-general.encryptionSupported:1\r\n");
    sdp.push_str("a=x-ss-general.encryptionRequested:0\r\n");
    sdp.push_str("m=video 0 RTP/AVP 96\r\n");
    sdp.push_str("a=rtpmap:96 H264/90000\r\n");
    if hevc_supported {
        // Exact VPS prefix marker checked by moonlight-common-c VideoFormats.c:31
        sdp.push_str("a=fmtp:96 sprop-parameter-sets=AAAAAU\r\n");
    }
    if av1_supported {
        sdp.push_str("a=rtpmap:98 AV1/90000\r\n");
    }
    sdp.push_str("m=audio 0 RTP/AVP 97\r\n");
    sdp.push_str("a=rtpmap:97 opus/48000/2\r\n");
    sdp.push_str("a=fmtp:97 surround-params=642041523\r\n");
    sdp
}

#[derive(Clone)]
struct RtspContext {
    video_port: u16,
    control_port: u16,
    audio_port: u16,
    hevc_supported: bool,
    av1_supported: bool,
    sessions: StreamingSessionManager,
    logs: HostLogRing,
}

async fn dispatch_rtsp_request(
    req: &RtspRequest,
    peer: SocketAddr,
    ctx: &RtspContext,
) -> RtspResponse {
    let (session_id, cfg) =
        ctx.sessions
            .ensure_session_config(ctx.video_port, ctx.control_port, ctx.audio_port);

    match req.method.as_str() {
        "OPTIONS" => RtspResponse {
            headers: format!(
                "RTSP/1.0 200 OK\r\nCSeq: {}\r\nPublic: OPTIONS, DESCRIBE, SETUP, ANNOUNCE, PLAY, TEARDOWN\r\n\r\n",
                req.cseq
            ),
            body: None,
        },
        "DESCRIBE" => {
            let sdp = build_describe_sdp(ctx.hevc_supported, ctx.av1_supported);
            RtspResponse {
                headers: format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {}\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n\r\n",
                    req.cseq,
                    sdp.len()
                ),
                body: Some(sdp),
            }
        }
        "SETUP" => {
            // Bind UDP video/audio sockets and ENet control server immediately during SETUP
            // so SETUP always returns the exact bound non-zero server_port (even on ephemeral 0)
            // and is already listening for early AudioStream pings!
            let (bound_vport, bound_cport, bound_aport) =
                match ctx.sessions.ensure_transport_bound().await {
                    Ok(ports) => ports,
                    Err(e) => {
                        ctx.logs
                            .error("rtsp", format!("Failed to bind streaming transport on SETUP: {e}"));
                        return RtspResponse {
                            headers: format!(
                                "RTSP/1.0 500 Internal Server Error\r\nCSeq: {}\r\n\r\n",
                                req.cseq
                            ),
                            body: None,
                        };
                    }
                };

            let target_lower = req.target.to_ascii_lowercase();
            let headers = if target_lower.contains("audio") {
                let ping_str = String::from_utf8_lossy(&cfg.audio_ping_payload);
                format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {}\r\nSession: {};timeout=90\r\nTransport: unicast;server_port={}\r\nX-SS-Ping-Payload: {}\r\n\r\n",
                    req.cseq, session_id, bound_aport, ping_str
                )
            } else if target_lower.contains("control") {
                format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {}\r\nSession: {}\r\nTransport: unicast;server_port={}\r\nX-SS-Connect-Data: {}\r\n\r\n",
                    req.cseq, session_id, bound_cport, cfg.control_connect_data
                )
            } else {
                let ping_str = String::from_utf8_lossy(&cfg.video_ping_payload);
                format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {}\r\nSession: {}\r\nTransport: unicast;server_port={}\r\nX-SS-Ping-Payload: {}\r\n\r\n",
                    req.cseq, session_id, bound_vport, ping_str
                )
            };
            RtspResponse {
                headers,
                body: None,
            }
        }
        "ANNOUNCE" => {
            let updated = ctx.sessions.update_active_config(|c| {
                apply_announce_sdp(&req.body, c);
            });
            ctx.logs.info(
                "rtsp",
                format!(
                    "RTSP ANNOUNCE from {}: {}x{}@{} {:?} {}kbps pkt={} full_range={} max_refs={} enc_v2={} enc_aud={}",
                    peer.ip(),
                    updated.width,
                    updated.height,
                    updated.fps,
                    updated.codec,
                    updated.bitrate_kbps,
                    updated.packet_size,
                    updated.color_range_full,
                    updated.max_ref_frames,
                    updated.control_encryption_v2,
                    updated.audio_encryption_enabled,
                ),
            );
            RtspResponse {
                headers: format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {}\r\nSession: {}\r\n\r\n",
                    req.cseq, session_id
                ),
                body: None,
            }
        }
        "PLAY" => match ctx.sessions.start_transport().await {
            Ok((vp, cp, ap)) => {
                ctx.logs.info(
                    "rtsp",
                    format!(
                        "RTSP PLAY active for {} (UDP v={vp} ENet c={cp} UDP a={ap})",
                        peer.ip()
                    ),
                );
                RtspResponse {
                    headers: format!(
                        "RTSP/1.0 200 OK\r\nCSeq: {}\r\nSession: {}\r\n\r\n",
                        req.cseq, session_id
                    ),
                    body: None,
                }
            }
            Err(e) => {
                ctx.logs
                    .error("rtsp", format!("Failed to start streaming transport: {e}"));
                RtspResponse {
                    headers: format!(
                        "RTSP/1.0 500 Internal Server Error\r\nCSeq: {}\r\n\r\n",
                        req.cseq
                    ),
                    body: None,
                }
            }
        },
        "TEARDOWN" => {
            ctx.sessions
                .stop_session_with_reason_async(SessionCleanupReason::ClientDisconnected)
                .await;
            RtspResponse {
                headers: format!(
                    "RTSP/1.0 200 OK\r\nCSeq: {}\r\nSession: {}\r\n\r\n",
                    req.cseq, session_id
                ),
                body: None,
            }
        }
        _ => RtspResponse {
            headers: format!(
                "RTSP/1.0 405 Method Not Allowed\r\nCSeq: {}\r\n\r\n",
                req.cseq
            ),
            body: None,
        },
    }
}

/// Reads a complete RTSP request (headers + optional `Content-Length` body) from a TCP stream,
/// handling chunked writes from `moonlight-common-c`'s `sendMtuSafe()`.
async fn read_full_rtsp_request(stream: &mut TcpStream) -> Option<RtspRequest> {
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];

    let header_end = loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&chunk[..n]);
        if raw.len() > MAX_RTSP_REQUEST_BYTES {
            return None;
        }
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
            break pos + 2;
        }
    };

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
    if expected_total > MAX_RTSP_REQUEST_BYTES {
        return None;
    }

    while raw.len() < expected_total {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
    }

    let full_text = String::from_utf8_lossy(&raw);
    parse_rtsp_request(&full_text)
}

/// Runs the Moonlight/GameStream-compatible RTSP handshake server on BOTH:
/// - TCP (`listener`, default `48010`) for Gen7 >= `7.1.404` (`moonlight-common-c` opens one TCP
///   connection per request and reads until server closes connection)
/// - ENet over UDP on the same bound port for legacy Gen5..7 `< 7.1.404` clients.
pub async fn serve_rtsp(
    listener: TcpListener,
    video_port: u16,
    control_port: u16,
    audio_port: u16,
    sessions: StreamingSessionManager,
    logs: HostLogRing,
    shutdown: watch::Receiver<bool>,
) {
    serve_rtsp_with_caps(
        listener,
        video_port,
        control_port,
        audio_port,
        None,
        sessions,
        logs,
        shutdown,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
pub async fn serve_rtsp_with_caps(
    listener: TcpListener,
    video_port: u16,
    control_port: u16,
    audio_port: u16,
    encoder_caps: Option<&HostEncoderCapabilities>,
    sessions: StreamingSessionManager,
    logs: HostLogRing,
    mut shutdown: watch::Receiver<bool>,
) {
    let ctx = RtspContext {
        video_port,
        control_port,
        audio_port,
        hevc_supported: encoder_caps.map(|c| c.hevc_8bit).unwrap_or(true),
        // Never advertise AV1/90000 until a real AV1 MFT encoder is implemented.
        av1_supported: false,
        sessions,
        logs,
    };

    // Spawn legacy ENet-over-UDP RTSP listener on the same bound port (best-effort; TCP is primary for Gen7)
    let enet_stop = Arc::new(AtomicBool::new(false));
    if let Ok(local_addr) = listener.local_addr() {
        let udp_port = local_addr.port();
        if let Ok(enet_server) = EnetServer::bind(udp_port, 4, 2) {
            let enet_ctx = ctx.clone();
            let enet_stop_flag = enet_stop.clone();
            let rt_handle = tokio::runtime::Handle::current();
            let _ = std::thread::Builder::new()
                .name("prismdesk-rtsp-enet".to_string())
                .spawn(move || {
                    run_enet_rtsp_loop(enet_server, enet_ctx, enet_stop_flag, rt_handle);
                });
        }
    }

    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if *shutdown.borrow() { break; }
            }
            accepted = listener.accept() => {
                let Ok((stream, peer)) = accepted else { continue; };
                let c = ctx.clone();
                tokio::spawn(async move {
                    handle_rtsp_tcp_connection(stream, peer, c).await;
                });
            }
        }
    }

    enet_stop.store(true, Ordering::SeqCst);
}

async fn handle_rtsp_tcp_connection(mut stream: TcpStream, peer: SocketAddr, ctx: RtspContext) {
    let Ok(Some(req)) = tokio::time::timeout(
        std::time::Duration::from_secs(RTSP_READ_TIMEOUT_SECS),
        read_full_rtsp_request(&mut stream),
    )
    .await
    else {
        return;
    };
    let response = dispatch_rtsp_request(&req, peer, &ctx).await;
    let bytes = response.to_tcp_bytes();
    let _ = stream.write_all(&bytes).await;
    let _ = stream.flush().await;
    // CRITICAL: moonlight-common-c's transactRtspMessageTcp() loops recv() until TCP EOF!
    // We MUST shut down the TCP connection immediately after writing each RTSP response.
    let _ = stream.shutdown().await;
}

/// Handles RTSP-over-ENet transactions matching `RtspConnection.c::transactRtspMessageEnet()`.
///
/// Protocol notes from `RtspConnection.c`:
/// - Client sends request headers as packet 1 on channel 0; if request has a payload (e.g. `ANNOUNCE`),
///   client sends payload as packet 2 on channel 0.
/// - Server replies with response headers as packet 1 on channel 0; if response has a payload
///   (e.g. `DESCRIBE`), server MUST send payload as packet 2 on channel 0.
fn run_enet_rtsp_loop(
    mut server: EnetServer,
    ctx: RtspContext,
    stop: Arc<AtomicBool>,
    rt: tokio::runtime::Handle,
) {
    let mut pending_request_by_peer: HashMap<u32, RtspRequest> = HashMap::new();

    while !stop.load(Ordering::Relaxed) {
        let ev = match server.service(15) {
            Ok(Some(ev)) => ev,
            Ok(None) => continue,
            Err(_) => break,
        };

        match ev {
            EnetEvent::Connect { .. } => {}
            EnetEvent::Disconnect { peer_id, .. } => {
                pending_request_by_peer.remove(&peer_id);
            }
            EnetEvent::Receive {
                peer_id,
                peer_addr,
                channel_id,
                payload,
            } => {
                let text = String::from_utf8_lossy(&payload);
                let req = if let Some(mut pending) = pending_request_by_peer.remove(&peer_id) {
                    pending.body = text.into_owned();
                    pending
                } else {
                    let Some(parsed) = parse_rtsp_request(&text) else {
                        continue;
                    };
                    let content_len = parsed
                        .headers
                        .get("content-length")
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    if content_len > 0 && parsed.body.is_empty() {
                        // Wait for second ENet packet carrying the SDP body
                        pending_request_by_peer.insert(peer_id, parsed);
                        continue;
                    }
                    parsed
                };

                let resp = rt.block_on(dispatch_rtsp_request(&req, peer_addr, &ctx));
                let _ = server.send(peer_id, channel_id, resp.headers.as_bytes(), true);
                if let Some(body) = resp.body {
                    let _ = server.send(peer_id, channel_id, body.as_bytes(), true);
                }
                server.flush();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn rtsp_tcp_roundtrip(addr: SocketAddr, req: &str) -> String {
        let mut client = TcpStream::connect(addr).await.unwrap();
        client.write_all(req.as_bytes()).await.unwrap();
        let mut resp = String::new();
        // Reads until EOF — verifying server closes TCP after every RTSP response
        // exactly as moonlight-common-c's transactRtspMessageTcp() requires!
        client.read_to_string(&mut resp).await.unwrap();
        resp
    }

    #[test]
    fn parses_rtsp_announce_sdp_video_and_encryption_parameters() {
        let sdp = "a=x-nv-video[0].clientViewportWd:2560\r\n\
                   a=x-nv-video[0].clientViewportHt:1440\r\n\
                   a=x-nv-video[0].maxFPS:120\r\n\
                   a=x-nv-video[0].packetSize:1024\r\n\
                   a=x-nv-vqos[0].bw.maximumBitrateKbps:40000\r\n\
                   a=x-nv-vqos[0].bitStreamFormat:1\r\n\
                   a=x-nv-video[0].dynamicRangeMode:1\r\n\
                   a=x-ss-general.encryptionEnabled:1\r\n\
                   a=x-nv-general.featureFlags:167\r\n";
        let mut cfg = StreamSessionConfig::default();
        apply_announce_sdp(sdp, &mut cfg);
        assert_eq!(cfg.width, 2560);
        assert_eq!(cfg.height, 1440);
        assert_eq!(cfg.fps, 120);
        assert_eq!(cfg.packet_size, 1024);
        assert_eq!(cfg.bitrate_kbps, 40_000);
        assert_eq!(cfg.codec, HostVideoCodec::Hevc);
        assert!(cfg.hdr);
        assert!(cfg.control_encryption_v2);
        assert!(cfg.audio_encryption_enabled);
        assert!(!cfg.color_range_full);
        assert_eq!(cfg.max_ref_frames, 1);

        // Verify BT.709 Full Range (encoderCscMode=3) & Limited Range (encoderCscMode=2) + maxNumReferenceFrames
        apply_announce_sdp(
            "a=x-nv-video[0].encoderCscMode:3\r\na=x-nv-video[0].maxNumReferenceFrames:2\r\n",
            &mut cfg,
        );
        assert!(cfg.color_range_full);
        assert_eq!(cfg.max_ref_frames, 2);

        apply_announce_sdp(
            "a=x-nv-video[0].encoderCscMode:2\r\na=x-nv-video[0].maxNumReferenceFrames:0\r\n",
            &mut cfg,
        );
        assert!(!cfg.color_range_full);
        assert_eq!(cfg.max_ref_frames, 1);
    }

    #[tokio::test]
    async fn rtsp_tcp_full_gen7_handshake_closes_per_request_and_binds_ephemeral_ports() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let logs = HostLogRing::new(64, None);
        let sessions = StreamingSessionManager::new(logs.clone());
        sessions.configure_test_hooks(false, false, None);
        let (tx, rx) = watch::channel(false);

        let srv = tokio::spawn(serve_rtsp(listener, 0, 0, 0, sessions.clone(), logs, rx));

        // 1. OPTIONS
        let r1 = rtsp_tcp_roundtrip(
            addr,
            &format!("OPTIONS rtsp://127.0.0.1:{} RTSP/1.0\r\nCSeq: 1\r\n\r\n", addr.port()),
        )
        .await;
        assert!(r1.contains("RTSP/1.0 200 OK"));
        assert!(r1.contains("DESCRIBE"));

        // 2. DESCRIBE
        let r2 = rtsp_tcp_roundtrip(
            addr,
            &format!(
                "DESCRIBE rtsp://127.0.0.1:{} RTSP/1.0\r\nCSeq: 2\r\nAccept: application/sdp\r\n\r\n",
                addr.port()
            ),
        )
        .await;
        assert!(r2.contains("sprop-parameter-sets=AAAAAU"));
        assert!(r2.contains("x-ss-general.encryptionSupported:1"));

        // 3. SETUP audio / video / control (must bind real non-zero ephemeral ports & include X-SS headers)
        let r3 = rtsp_tcp_roundtrip(
            addr,
            "SETUP streamid=audio/0/0 RTSP/1.0\r\nCSeq: 3\r\nTransport: unicast;X-GS-ClientPort=50000-50001\r\n\r\n",
        )
        .await;
        assert!(r3.contains("Session: PRISMDESK01;timeout=90"));
        assert!(r3.contains("X-SS-Ping-Payload: "));
        assert!(!r3.contains("server_port=0"));

        let r4 = rtsp_tcp_roundtrip(
            addr,
            "SETUP streamid=video/0/0 RTSP/1.0\r\nCSeq: 4\r\nSession: PRISMDESK01\r\n\r\n",
        )
        .await;
        assert!(r4.contains("X-SS-Ping-Payload: "));
        assert!(!r4.contains("server_port=0"));

        let r5 = rtsp_tcp_roundtrip(
            addr,
            "SETUP streamid=control/13/0 RTSP/1.0\r\nCSeq: 5\r\nSession: PRISMDESK01\r\n\r\n",
        )
        .await;
        assert!(r5.contains("X-SS-Connect-Data: "));
        assert!(!r5.contains("server_port=0"));

        // 4. ANNOUNCE + PLAY
        let sdp = "v=0\r\na=x-nv-video[0].clientViewportWd:1920\r\na=x-nv-video[0].clientViewportHt:1080\r\n";
        let r6 = rtsp_tcp_roundtrip(
            addr,
            &format!(
                "ANNOUNCE streamid=control/13/0 RTSP/1.0\r\nCSeq: 6\r\nSession: PRISMDESK01\r\nContent-Length: {}\r\n\r\n{}",
                sdp.len(),
                sdp
            ),
        )
        .await;
        assert!(r6.contains("RTSP/1.0 200 OK"));

        let r7 = rtsp_tcp_roundtrip(
            addr,
            "PLAY / RTSP/1.0\r\nCSeq: 7\r\nSession: PRISMDESK01\r\n\r\n",
        )
        .await;
        assert!(r7.contains("RTSP/1.0 200 OK"));

        sessions.stop_session();
        let _ = tx.send(true);
        let _ = srv.await;
    }

    #[tokio::test]
    async fn rtsp_enet_udp_legacy_describe_sends_two_packets() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let logs = HostLogRing::new(64, None);
        let sessions = StreamingSessionManager::new(logs.clone());
        sessions.configure_test_hooks(false, false, None);
        let (tx, rx) = watch::channel(false);

        let srv = tokio::spawn(serve_rtsp(listener, 0, 0, 0, sessions.clone(), logs, rx));
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;

        let enet_res = tokio::task::spawn_blocking(move || {
            let mut client = EnetServer::create_client(1).unwrap();
            let peer_id = client.connect_ipv4("127.0.0.1", port, 1, 0).unwrap();
            let mut connected = false;
            let mut pkts: Vec<String> = Vec::new();
            for _ in 0..200 {
                if let Some(ev) = client.service(10).unwrap() {
                    match ev {
                        EnetEvent::Connect { .. } => {
                            connected = true;
                            let desc = format!(
                                "DESCRIBE rtspru://127.0.0.1:{port} RTSP/1.0\r\nCSeq: 1\r\nAccept: application/sdp\r\n\r\n"
                            );
                            client.send(peer_id, 0, desc.as_bytes(), true).unwrap();
                        }
                        EnetEvent::Receive { payload, .. } => {
                            pkts.push(String::from_utf8_lossy(&payload).into_owned());
                            if pkts.len() == 2 {
                                break;
                            }
                        }
                        EnetEvent::Disconnect { .. } => break,
                    }
                }
            }
            (connected, pkts)
        })
        .await
        .unwrap();

        assert!(enet_res.0, "ENet RTSP client should connect on UDP port");
        assert_eq!(enet_res.1.len(), 2, "DESCRIBE over ENet must send headers + SDP as 2 packets");
        assert!(enet_res.1[0].contains("RTSP/1.0 200 OK"));
        assert!(enet_res.1[1].contains("sprop-parameter-sets=AAAAAU"));

        sessions.stop_session();
        let _ = tx.send(true);
        let _ = srv.await;
    }
}
