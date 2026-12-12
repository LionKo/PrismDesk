use prismdesk_host::cert::{
    aes128_ecb_decrypt, aes128_ecb_encrypt, derive_aes_key_gen7, HostIdentity,
};
use prismdesk_host::ipc::{
    send_ipc_request_async, serve_named_pipe, IpcRequest, IpcResponseData,
};
use prismdesk_host::{HostConfig, HostEngine};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use uuid::Uuid;

async fn http_get(port: u16, path_and_query: &str) -> String {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let req = format!("GET {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    sock.write_all(req.as_bytes()).await.unwrap();
    let mut resp = String::new();
    sock.read_to_string(&mut resp).await.unwrap();
    resp
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].to_string())
}

#[tokio::test]
async fn busy_rtsp_port_recovers_at_boot_but_manual_stop_cancels_retry() {
    let mut engines = Vec::new();
    for cancel in [false, true] {
        let busy = tokio::net::TcpListener::bind(("0.0.0.0", 0)).await.unwrap();
        let cfg = HostConfig {
            data_dir: std::env::temp_dir().join(format!("prismdesk-boot-{}", Uuid::new_v4())),
            http_port: 0,
            https_port: 0,
            rtsp_port: busy.local_addr().unwrap().port(),
            ..HostConfig::default()
        };
        let engine = Arc::new(HostEngine::new(cfg).unwrap());
        engine.boot_streaming_listeners().await;
        assert!(!engine.status_snapshot().streaming_host_active);
        if cancel {
            engine.stop_streaming_listeners();
        }
        drop(busy);
        engines.push(engine);
    }
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    let recovered = engines[0].status_snapshot();
    assert!(recovered.streaming_host_active);
    assert!(http_get(recovered.http_port, "/serverinfo").await.contains("200 OK"));
    assert!(!engines[1].status_snapshot().streaming_host_active);
    engines[1].start_streaming_listeners().await.unwrap();
    assert!(engines[1].status_snapshot().streaming_host_active);
    for engine in engines {
        let tmp = engine.config.data_dir.clone();
        drop(engine);
        let _ = std::fs::remove_dir_all(tmp);
    }
}

#[tokio::test]
async fn end_to_end_named_pipe_pair_approval_and_gamestream_serverinfo() {
    let tmp = std::env::temp_dir().join(format!("prismdesk-e2e-host-{}", Uuid::new_v4()));
    let pipe_name = format!(r"\\.\pipe\PrismDeskHostIPC-E2E-{}", Uuid::new_v4().simple());

    let cfg = HostConfig {
        pipe_name: pipe_name.clone(),
        data_dir: tmp.clone(),
        http_port: 0,
        https_port: 0,
        rtsp_port: 0,
        video_port: 0,
        control_port: 0,
        audio_port: 0,
        run_mode: "e2e_test".into(),
        auto_start_streaming: false,
        pair_wait_timeout_secs: 15,
    };

    let engine = Arc::new(HostEngine::new(cfg).unwrap());
    let (stop_tx, stop_rx) = watch::channel(false);
    let pipe_task = tokio::spawn(serve_named_pipe(pipe_name.clone(), engine.clone(), stop_rx));
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;

    // 1. Start GameStream listeners via Named Pipe IPC (ephemeral ports — live ApolloService untouched!)
    let start_resp = send_ipc_request_async(&pipe_name, IpcRequest::StartStreamingHost)
        .await
        .unwrap();
    assert!(start_resp.ok);
    let status = match start_resp.data.unwrap() {
        IpcResponseData::HostStatus(s) => s,
        other => panic!("unexpected start payload: {other:?}"),
    };
    assert!(status.streaming_host_active);
    let http_port = status.http_port;
    assert_ne!(http_port, 0);

    // 2. Query /serverinfo over HTTP
    let info_resp = http_get(http_port, "/serverinfo").await;
    assert!(info_resp.contains("200 OK"));
    assert!(info_resp.contains("<appversion>7.1.431.-1</appversion>"));
    assert!(info_resp.contains("<state>PRISMDESK_SERVER_FREE</state>"));

    // 3. Run full Gen7 /pair Phase 1..4 with host approval coming over Named Pipe IPC!
    let client_id = HostIdentity::load_or_generate(&tmp.join("sim_client_certs")).unwrap();
    let salt = [0x5Au8; 16];
    let pin = "2846";
    let salt_hex = hex::encode(salt);
    let client_cert_hex = hex::encode(client_id.cert_pem.as_bytes());
    let client_uid = "e2e-moonlight-client";

    // Phase 1 runs concurrently while PrismDesk UI approves over Named Pipe
    let phase1_url = format!(
        "/pair?uniqueid={client_uid}&devicename=Workstation-B&phrase=getservercert&salt={salt_hex}&clientcert={client_cert_hex}"
    );
    let phase1_task = tokio::spawn(async move { http_get(http_port, &phase1_url).await });

    // Poll GetPendingPairRequests over Named Pipe until Phase 1 arrives
    let mut pending_req_id = None;
    for _ in 0..30 {
        let resp = send_ipc_request_async(&pipe_name, IpcRequest::GetPendingPairRequests)
            .await
            .unwrap();
        if let Some(IpcResponseData::PendingPairs(list)) = resp.data {
            if let Some(first) = list.first() {
                assert_eq!(first.client_cert_fingerprint, client_id.fingerprint_sha256);
                pending_req_id = Some(first.request_id.clone());
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    let request_id = pending_req_id.expect("expected pending pairing request over Named Pipe");

    // Approve via Named Pipe IPC with the 4-digit PIN
    let approve_resp = send_ipc_request_async(
        &pipe_name,
        IpcRequest::ApprovePendingPair {
            request_id,
            pin: pin.to_string(),
        },
    )
    .await
    .unwrap();
    assert!(approve_resp.ok);

    // Phase 1 now returns host's plaincert
    let p1_body = phase1_task.await.unwrap();
    assert_eq!(extract_xml_tag(&p1_body, "paired").as_deref(), Some("1"));
    let plaincert_hex = extract_xml_tag(&p1_body, "plaincert").unwrap();
    assert!(!plaincert_hex.is_empty());

    // Phase 2: clientchallenge
    let aes_key = derive_aes_key_gen7(&salt, pin);
    let client_challenge = [0x33u8; 16];
    let enc_challenge = hex::encode(aes128_ecb_encrypt(&aes_key, &client_challenge));
    let p2_body = http_get(
        http_port,
        &format!("/pair?uniqueid={client_uid}&clientchallenge={enc_challenge}"),
    )
    .await;
    assert_eq!(extract_xml_tag(&p2_body, "paired").as_deref(), Some("1"));
    let enc_chall_resp = hex::decode(extract_xml_tag(&p2_body, "challengeresponse").unwrap()).unwrap();
    let dec_chall_resp = aes128_ecb_decrypt(&aes_key, &enc_chall_resp).unwrap();
    let server_challenge = &dec_chall_resp[32..48];

    // Phase 3: serverchallengeresp
    let client_secret = [0x77u8; 16];
    let mut hasher = Sha256::new();
    hasher.update(server_challenge);
    hasher.update(&client_id.cert_signature);
    hasher.update(client_secret);
    let client_hash = hasher.finalize();
    let enc_client_hash = hex::encode(aes128_ecb_encrypt(&aes_key, &client_hash));
    let p3_body = http_get(
        http_port,
        &format!("/pair?uniqueid={client_uid}&serverchallengeresp={enc_client_hash}"),
    )
    .await;
    assert_eq!(extract_xml_tag(&p3_body, "paired").as_deref(), Some("1"));
    assert!(extract_xml_tag(&p3_body, "pairingsecret").is_some());

    // Phase 4: clientpairingsecret -> atomic cert fingerprint commit
    let client_sig = client_id.sign_sha256(&client_secret);
    let mut client_pairing_secret = Vec::new();
    client_pairing_secret.extend_from_slice(&client_secret);
    client_pairing_secret.extend_from_slice(&client_sig);
    let p4_body = http_get(
        http_port,
        &format!(
            "/pair?uniqueid={client_uid}&clientpairingsecret={}",
            hex::encode(&client_pairing_secret)
        ),
    )
    .await;
    assert_eq!(extract_xml_tag(&p4_body, "paired").as_deref(), Some("1"));

    // Verify paired client now appears via ListPairedClients over Named Pipe IPC!
    let list_resp = send_ipc_request_async(&pipe_name, IpcRequest::ListPairedClients)
        .await
        .unwrap();
    assert!(list_resp.ok);
    match list_resp.data.unwrap() {
        IpcResponseData::PairedClients(clients) => {
            assert_eq!(clients.len(), 1);
            assert_eq!(clients[0].device_name, "Workstation-B");
            assert_eq!(
                clients[0].cert_fingerprint_sha256,
                client_id.fingerprint_sha256
            );
        }
        other => panic!("unexpected list payload: {other:?}"),
    }

    // 4. Stop streaming host via Named Pipe IPC
    let stop_resp = send_ipc_request_async(&pipe_name, IpcRequest::StopStreamingHost)
        .await
        .unwrap();
    assert!(stop_resp.ok);

    let _ = stop_tx.send(true);
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), pipe_task).await;
    let _ = std::fs::remove_dir_all(&tmp);
}
