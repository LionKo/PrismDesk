use prismdesk_host::cert::{HostIdentity, PairingManager};
use prismdesk_host::encoder::evaluate_gpu_encoder_truth;
use prismdesk_host::log_ring::HostLogRing;
use prismdesk_host::nvhttp::{
    build_tls_acceptor, serve_http, serve_https, NvHttpState, TailscaleOwnerVerifier,
};
use prismdesk_host::privacy::HostPrivacyCoordinator;
use prismdesk_host::stream::StreamingSessionManager;
use prismdesk_host::tailscale_whois::VerifiedTailscalePeer;
use prismdesk_host::vda::{VirtualDisplayManager, WindowsDisplayBackend};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, Error as RustlsError, SignatureScheme};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_rustls::TlsConnector;
use uuid::Uuid;

#[derive(Debug)]
struct AcceptAnyServerCert;

impl ServerCertVerifier for AcceptAnyServerCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        provider.signature_verification_algorithms.supported_schemes()
    }
}

fn build_tls_connector(client_identity: Option<&HostIdentity>) -> TlsConnector {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AcceptAnyServerCert));

    let cfg = match client_identity {
        Some(id) => {
            let mut cert_reader = std::io::BufReader::new(id.cert_pem.as_bytes());
            let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_reader)
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            let mut key_reader = std::io::BufReader::new(id.key_pem.as_bytes());
            let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut key_reader)
                .unwrap()
                .unwrap();
            builder.with_client_auth_cert(certs, key).unwrap()
        }
        None => builder.with_no_client_auth(),
    };

    TlsConnector::from(Arc::new(cfg))
}

async fn https_get(
    addr: SocketAddr,
    connector: &TlsConnector,
    path_and_query: &str,
    extra_headers: &str,
) -> String {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let server_name = ServerName::try_from("localhost").unwrap();
    let mut tls = connector.connect(server_name, tcp).await.unwrap();
    let req = format!(
        "GET {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{extra_headers}\r\n",
        addr.port()
    );
    tls.write_all(req.as_bytes()).await.unwrap();
    tls.flush().await.unwrap();
    let mut resp = String::new();
    let _ = tls.read_to_string(&mut resp).await;
    resp
}

async fn http_get(addr: SocketAddr, path_and_query: &str, extra_headers: &str) -> String {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{extra_headers}\r\n",
        addr.port()
    );
    tcp.write_all(req.as_bytes()).await.unwrap();
    let mut resp = String::new();
    tcp.read_to_string(&mut resp).await.unwrap();
    resp
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].to_string())
}

fn make_test_state(
    tmp: &std::path::Path,
    http_port: u16,
    https_port: u16,
    auto_pair_flag: Arc<AtomicBool>,
    verifier: TailscaleOwnerVerifier,
) -> NvHttpState {
    let identity = HostIdentity::load_or_generate(&tmp.join("host_certs")).unwrap();
    let pairing = PairingManager::load_or_create(&tmp.join("host_store")).unwrap();
    let logs = HostLogRing::new(128, None);
    let sessions = StreamingSessionManager::new(logs.clone());
    let vda = Arc::new(VirtualDisplayManager::new(Arc::new(WindowsDisplayBackend)));
    let privacy = HostPrivacyCoordinator::new_noop_for_tests(tmp.to_path_buf(), vda.clone(), logs.clone());

    NvHttpState {
        hostname: "PrismDesk-AutoPair-Host".to_string(),
        http_port,
        https_port,
        rtsp_port: 48010,
        video_port: 0,
        control_port: 0,
        audio_port: 0,
        identity,
        pairing,
        encoder_caps: evaluate_gpu_encoder_truth("NVIDIA GeForce RTX 4090", vec![]),
        vda,
        privacy,
        sessions,
        clipboard: prismdesk_host::clipboard::HostClipboardManager::new(),
        downloads: prismdesk_host::files::SharedDownloadRegistry::new(),
        logs,
        pair_wait_timeout_secs: 5,
        auto_pair_same_tailnet: auto_pair_flag,
        tailscale_verifier: verifier,
    }
}

#[tokio::test]
async fn https_mtls_autopair_succeeds_and_unlocks_serverinfo_and_applist() {
    let tmp = std::env::temp_dir().join(format!("prismdesk-autopair-ok-{}", Uuid::new_v4()));
    let client_id = HostIdentity::load_or_generate(&tmp.join("client_certs")).unwrap();

    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let https_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let https_addr = https_listener.local_addr().unwrap();

    let seen_ips: Arc<Mutex<Vec<IpAddr>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_ips_clone = seen_ips.clone();
    let verifier: TailscaleOwnerVerifier = Arc::new(move |peer_ip| {
        seen_ips_clone.lock().unwrap().push(peer_ip);
        Ok(VerifiedTailscalePeer {
            hostname: "Alice-ThinkPad".to_string(),
            dns_name: "alice-thinkpad.tail1234.ts.net.".to_string(),
            ip: peer_ip.to_string(),
            user_id: 10042,
            tailnet_name: "alice.example.com".to_string(),
        })
    });

    let auto_pair_flag = Arc::new(AtomicBool::new(true));
    let state = make_test_state(
        &tmp,
        http_addr.port(),
        https_addr.port(),
        auto_pair_flag,
        verifier,
    );
    let tls_acceptor = build_tls_acceptor(&state.identity).unwrap();

    let (tx, rx) = watch::channel(false);
    let https_task = tokio::spawn(serve_https(
        https_listener,
        tls_acceptor,
        state.clone(),
        rx.clone(),
    ));
    let http_task = tokio::spawn(serve_http(http_listener, state.clone(), rx));

    let connector = build_tls_connector(Some(&client_id));

    // Before auto-pair: mTLS /serverinfo reports PairStatus=0 and /applist returns 403
    let pre_info = https_get(https_addr, &connector, "/serverinfo", "").await;
    assert!(pre_info.contains("200 OK"));
    assert_eq!(extract_xml_tag(&pre_info, "PairStatus").as_deref(), Some("0"));

    let pre_apps = https_get(https_addr, &connector, "/applist", "").await;
    assert!(pre_apps.contains("403 Forbidden"));

    // Call /prismdesk/autopair over mTLS HTTPS with a spoofed X-Forwarded-For header
    let autopair_resp = https_get(
        https_addr,
        &connector,
        "/prismdesk/autopair?uniqueid=alice-laptop-uid&clientname=Alice%20Laptop",
        "X-Forwarded-For: 100.64.99.99\r\n",
    )
    .await;
    assert!(
        autopair_resp.contains("200 OK"),
        "expected 200 OK, got: {autopair_resp}"
    );
    assert!(autopair_resp.contains("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<root status_code=\"200\">"));
    assert_eq!(extract_xml_tag(&autopair_resp, "paired").as_deref(), Some("1"));
    assert_eq!(
        extract_xml_tag(&autopair_resp, "plaincert").as_deref(),
        Some(hex::encode_upper(state.identity.cert_pem.as_bytes()).as_str())
    );
    assert_eq!(
        extract_xml_tag(&autopair_resp, "hostname").as_deref(),
        Some("PrismDesk-AutoPair-Host")
    );
    assert_eq!(
        extract_xml_tag(&autopair_resp, "fingerprint").as_deref(),
        Some(state.identity.fingerprint_sha256.as_str())
    );

    // Verifier MUST have received the true socket peer IP (127.0.0.1), NOT X-Forwarded-For!
    {
        let ips = seen_ips.lock().unwrap();
        assert_eq!(ips.as_slice(), &[IpAddr::from([127, 0, 0, 1])]);
    }

    // Subsequent mTLS /serverinfo now reports PairStatus=1 and /applist returns 200 OK!
    let post_info = https_get(https_addr, &connector, "/serverinfo", "").await;
    assert!(post_info.contains("200 OK"));
    assert_eq!(extract_xml_tag(&post_info, "PairStatus").as_deref(), Some("1"));

    let post_apps = https_get(https_addr, &connector, "/applist", "").await;
    assert!(post_apps.contains("200 OK"));
    assert!(post_apps.contains("<AppTitle>Desktop</AppTitle>"));
    assert!(post_apps.contains("<AppTitle>PrismDesk Virtual Display</AppTitle>"));

    // Paired client persisted in store with exact fingerprint and client metadata
    let paired_clients = state.pairing.list_paired_clients();
    assert_eq!(paired_clients.len(), 1);
    assert_eq!(paired_clients[0].client_id, "alice-laptop-uid");
    assert_eq!(paired_clients[0].device_name, "Alice Laptop");
    assert_eq!(
        paired_clients[0].cert_fingerprint_sha256,
        client_id.fingerprint_sha256
    );

    // Audit log written to "pairing" category
    let logs = state.logs.recent(20);
    assert!(logs
        .iter()
        .any(|entry| entry.category == "pairing" && entry.message.contains("Auto-paired")));

    let _ = tx.send(true);
    let _ = https_task.await;
    let _ = http_task.await;
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn autopair_rejects_http_disabled_toggle_missing_cert_and_unverified_owner() {
    let tmp = std::env::temp_dir().join(format!("prismdesk-autopair-deny-{}", Uuid::new_v4()));
    let client_id = HostIdentity::load_or_generate(&tmp.join("client_certs")).unwrap();

    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let https_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http_listener.local_addr().unwrap();
    let https_addr = https_listener.local_addr().unwrap();

    let allow_owner = Arc::new(AtomicBool::new(false));
    let allow_owner_clone = allow_owner.clone();
    let verifier: TailscaleOwnerVerifier = Arc::new(move |peer_ip| {
        if allow_owner_clone.load(Ordering::Relaxed) {
            Ok(VerifiedTailscalePeer {
                hostname: "Alice-Laptop".to_string(),
                dns_name: "alice-laptop.tail1234.ts.net.".to_string(),
                ip: peer_ip.to_string(),
                user_id: 10042,
                tailnet_name: "alice.example.com".to_string(),
            })
        } else {
            Err("Peer UserID (99999) does not match host Tailscale account (10042)".to_string())
        }
    });

    let auto_pair_flag = Arc::new(AtomicBool::new(true));
    let state = make_test_state(
        &tmp,
        http_addr.port(),
        https_addr.port(),
        auto_pair_flag.clone(),
        verifier,
    );
    let tls_acceptor = build_tls_acceptor(&state.identity).unwrap();

    let (tx, rx) = watch::channel(false);
    let https_task = tokio::spawn(serve_https(
        https_listener,
        tls_acceptor,
        state.clone(),
        rx.clone(),
    ));
    let http_task = tokio::spawn(serve_http(http_listener, state.clone(), rx));

    let mtls_connector = build_tls_connector(Some(&client_id));
    let no_cert_connector = build_tls_connector(None);

    // 1. Plain HTTP /prismdesk/autopair MUST return 403 and commit 0 certs
    let http_resp = http_get(
        http_addr,
        "/prismdesk/autopair?uniqueid=u1&clientname=PlainHttp",
        "",
    )
    .await;
    assert!(http_resp.contains("403 Forbidden"));
    assert!(http_resp.contains("status_code=\"403\""));
    assert_eq!(extract_xml_tag(&http_resp, "paired").as_deref(), Some("0"));
    assert!(state.pairing.list_paired_clients().is_empty());

    // 2. HTTPS without client mTLS cert MUST return 403 and commit 0 certs
    let no_cert_resp = https_get(
        https_addr,
        &no_cert_connector,
        "/prismdesk/autopair?uniqueid=u2&clientname=NoCert",
        "",
    )
    .await;
    assert!(no_cert_resp.contains("403 Forbidden"));
    assert_eq!(extract_xml_tag(&no_cert_resp, "paired").as_deref(), Some("0"));
    assert!(state.pairing.list_paired_clients().is_empty());

    // 3. HTTPS mTLS with rejected Tailscale owner MUST return 403 with reason and commit 0 certs
    let rejected_owner_resp = https_get(
        https_addr,
        &mtls_connector,
        "/prismdesk/autopair?uniqueid=u3&clientname=BobLaptop",
        "",
    )
    .await;
    assert!(rejected_owner_resp.contains("403 Forbidden"));
    assert!(rejected_owner_resp.contains("Peer UserID (99999) does not match"));
    assert_eq!(
        extract_xml_tag(&rejected_owner_resp, "paired").as_deref(),
        Some("0")
    );
    assert!(state.pairing.list_paired_clients().is_empty());

    // 4. Disabled host toggle MUST return 403 even if Tailscale verifier would approve, with 0 certs committed
    allow_owner.store(true, Ordering::SeqCst);
    auto_pair_flag.store(false, Ordering::SeqCst);
    let disabled_resp = https_get(
        https_addr,
        &mtls_connector,
        "/prismdesk/autopair?uniqueid=u4&clientname=AliceDisabled",
        "",
    )
    .await;
    assert!(disabled_resp.contains("403 Forbidden"));
    assert!(disabled_resp.contains("disabled"));
    assert_eq!(extract_xml_tag(&disabled_resp, "paired").as_deref(), Some("0"));
    assert!(state.pairing.list_paired_clients().is_empty());

    let _ = tx.send(true);
    let _ = https_task.await;
    let _ = http_task.await;
    let _ = std::fs::remove_dir_all(&tmp);
}
