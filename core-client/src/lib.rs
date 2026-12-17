//! `prismdesk-client` — PrismDesk Native Embedded Streaming Client Engine.
//!
//! Combines:
//! - Statically compiled `moonlight-common-c` (`Limelight.h` + ENet + NanoRS + Windows CNG crypto)
//! - Native GameStream HTTP/mTLS HTTPS pairing & control (`gamestream.rs`, `certs.rs`)
//! - Direct3D 11 + Windows Media Foundation D3D11VA hardware decoder (`decoder.rs`)
//! - Native Windows WASAPI + Media Foundation Opus audio playback (`audio.rs`)
//! - Native Win32 streaming window + top-center HUD pill + 1:1 mouse/keyboard input (`window.rs`, `hud.rs`, `input.rs`)

pub mod audio;
pub mod certs;
pub mod clipboard;
pub mod cursor;
pub mod decoder;
pub mod ffi;
pub mod gamestream;
pub mod hud;
pub mod input;
pub mod session;
pub mod window;

pub use gamestream::{
    query_remote_privacy, set_remote_privacy, AutoPairResult, RemotePrivacyResponse,
    RemotePrivacyUpdate, RemoteWallpaperResponse,
};
pub use session::{
    get_active_session_telemetry, ClientCodec, ClientTelemetrySnapshot, NativeConnectRequest,
    NativeSessionInfo,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::certs::{
        aes_128_ecb_decrypt, aes_128_ecb_encrypt, derive_pairing_aes_key,
        extract_cert_signature_from_der, generate_pairing_pin, parse_pem_certificate,
        verify_server_rsa_sha256_signature, ClientIdentity,
    };
    use crate::gamestream::{
        parse_app_list_xml, parse_autopair_xml, parse_server_info_xml, url_encode, GameStreamError,
    };
    use crate::hud::{HudButton, HudLayout};
    use crate::input::{InputState, LocalShortcutAction};
    use std::ffi::CStr;
    use std::fs;

    #[test]
    fn moonlight_common_c_ffi_links_and_initializes_structs() {
        // Verify statically linked C functions execute cleanly
        let query = ffi::launch_url_query_parameters();
        assert!(
            query.contains("corever="),
            "expected moonlight-common-c corever query param, got: {query}"
        );

        let stage = ffi::stage_name(4); // STAGE_RTSP_HANDSHAKE
        assert!(
            !stage.is_empty() && stage != "unknown",
            "expected valid stage name, got: {stage}"
        );

        unsafe {
            let mut cfg: ffi::STREAM_CONFIGURATION = std::mem::zeroed();
            ffi::LiInitializeStreamConfiguration(&mut cfg);
            assert_eq!(cfg.width, 0);
            assert_eq!(cfg.bitrate, 0);

            let mut srv: ffi::SERVER_INFORMATION = std::mem::zeroed();
            ffi::LiInitializeServerInformation(&mut srv);
            assert!(srv.address.is_null());

            let mut dr = ffi::DECODER_RENDERER_CALLBACKS::default();
            ffi::LiInitializeVideoCallbacks(&mut dr);
            assert!(dr.setup.is_none());

            let mut ar = ffi::AUDIO_RENDERER_CALLBACKS::default();
            ffi::LiInitializeAudioCallbacks(&mut ar);
            assert!(ar.init.is_none());

            let mut cl = ffi::CONNECTION_LISTENER_CALLBACKS::default();
            ffi::LiInitializeConnectionCallbacks(&mut cl);
            assert!(cl.connectionStarted.is_none());

            let log_cb = ffi::prismdesk_get_ml_log_callback();
            assert!(log_cb.is_some());

            // Verify all Limelight connection stages resolve via statically linked C library
            for stage_id in 1..=11 {
                let raw_stage = ffi::LiGetStageName(stage_id);
                assert!(!raw_stage.is_null(), "stage {stage_id} returned null");
                let name = CStr::from_ptr(raw_stage).to_str().unwrap();
                assert!(!name.is_empty(), "stage {stage_id} returned empty name");
            }
        }
    }

    #[test]
    fn windows_cng_platform_crypto_aes_gcm_cbc_and_replay_window() {
        extern "C" {
            fn PltCreateCryptoContext(replayWindowCount: u8) -> *mut std::ffi::c_void;
            fn PltDestroyCryptoContext(ctx: *mut std::ffi::c_void);
            fn PltGenerateRandomData(data: *mut u8, length: i32);
            fn PltEncryptMessage(
                ctx: *mut std::ffi::c_void,
                algorithm: i32,
                flags: i32,
                key: *mut u8,
                keyLength: i32,
                iv: *mut u8,
                ivLength: i32,
                tag: *mut u8,
                tagLength: i32,
                inputData: *mut u8,
                inputDataLength: i32,
                outputData: *mut u8,
                outputDataLength: *mut i32,
            ) -> bool;
            fn PltDecryptMessage(
                ctx: *mut std::ffi::c_void,
                algorithm: i32,
                flags: i32,
                replayWindowIndex: u8,
                sequenceNumber: u32,
                key: *mut u8,
                keyLength: i32,
                iv: *mut u8,
                ivLength: i32,
                tag: *mut u8,
                tagLength: i32,
                inputData: *mut u8,
                inputDataLength: i32,
                outputData: *mut u8,
                outputDataLength: *mut i32,
            ) -> bool;
        }

        const ALGORITHM_AES_CBC: i32 = 1;
        const ALGORITHM_AES_GCM: i32 = 2;
        const CIPHER_FLAG_RESET_IV: i32 = 0x01;
        const CIPHER_FLAG_FINISH: i32 = 0x02;

        unsafe {
            let mut key = [0u8; 16];
            PltGenerateRandomData(key.as_mut_ptr(), 16);
            assert!(key.iter().any(|&b| b != 0), "CSPRNG must produce non-zero bytes");

            // 1. AES-128-GCM encrypt/decrypt + replay attack rejection
            let enc_ctx = PltCreateCryptoContext(0);
            let dec_ctx = PltCreateCryptoContext(2);
            assert!(!enc_ctx.is_null() && !dec_ctx.is_null());

            let mut iv = [0x22u8; 12];
            let mut tag = [0u8; 16];
            let mut plain = *b"PrismDesk Native AES-GCM Test!";
            let mut cipher = [0u8; 30];
            let mut cipher_len = 0i32;

            assert!(PltEncryptMessage(
                enc_ctx,
                ALGORITHM_AES_GCM,
                0,
                key.as_mut_ptr(),
                16,
                iv.as_mut_ptr(),
                12,
                tag.as_mut_ptr(),
                16,
                plain.as_mut_ptr(),
                plain.len() as i32,
                cipher.as_mut_ptr(),
                &mut cipher_len,
            ));
            assert_eq!(cipher_len, plain.len() as i32);
            assert_ne!(&cipher, &plain);

            let mut recovered = [0u8; 30];
            let mut recovered_len = 0i32;
            assert!(PltDecryptMessage(
                dec_ctx,
                ALGORITHM_AES_GCM,
                0,
                0,
                42,
                key.as_mut_ptr(),
                16,
                iv.as_mut_ptr(),
                12,
                tag.as_mut_ptr(),
                16,
                cipher.as_mut_ptr(),
                cipher_len,
                recovered.as_mut_ptr(),
                &mut recovered_len,
            ));
            assert_eq!(recovered_len, plain.len() as i32);
            assert_eq!(&recovered, &plain);

            // Replaying sequence number 42 must be rejected!
            assert!(!PltDecryptMessage(
                dec_ctx,
                ALGORITHM_AES_GCM,
                0,
                0,
                42,
                key.as_mut_ptr(),
                16,
                iv.as_mut_ptr(),
                12,
                tag.as_mut_ptr(),
                16,
                cipher.as_mut_ptr(),
                cipher_len,
                recovered.as_mut_ptr(),
                &mut recovered_len,
            ));

            PltDestroyCryptoContext(enc_ctx);
            PltDestroyCryptoContext(dec_ctx);

            // 2. AES-128-CBC with PKCS7 padding (AudioStream / InputStream mode)
            let cbc_enc = PltCreateCryptoContext(0);
            let cbc_dec = PltCreateCryptoContext(0);
            let mut cbc_iv = [0x33u8; 16];
            let mut msg = *b"AudioOpusPayload12345"; // 21 bytes -> 32 bytes padded
            let mut cbc_out = [0u8; 48];
            let mut cbc_out_len = 0i32;

            assert!(PltEncryptMessage(
                cbc_enc,
                ALGORITHM_AES_CBC,
                CIPHER_FLAG_RESET_IV | CIPHER_FLAG_FINISH,
                key.as_mut_ptr(),
                16,
                cbc_iv.as_mut_ptr(),
                16,
                std::ptr::null_mut(),
                0,
                msg.as_mut_ptr(),
                msg.len() as i32,
                cbc_out.as_mut_ptr(),
                &mut cbc_out_len,
            ));
            assert_eq!(cbc_out_len, 32);

            let mut cbc_plain = [0u8; 48];
            let mut cbc_plain_len = 0i32;
            assert!(PltDecryptMessage(
                cbc_dec,
                ALGORITHM_AES_CBC,
                CIPHER_FLAG_RESET_IV | CIPHER_FLAG_FINISH,
                0,
                0,
                key.as_mut_ptr(),
                16,
                cbc_iv.as_mut_ptr(),
                16,
                std::ptr::null_mut(),
                0,
                cbc_out.as_mut_ptr(),
                cbc_out_len,
                cbc_plain.as_mut_ptr(),
                &mut cbc_plain_len,
            ));
            assert_eq!(cbc_plain_len, msg.len() as i32);
            assert_eq!(&cbc_plain[..msg.len()], &msg);

            PltDestroyCryptoContext(cbc_enc);
            PltDestroyCryptoContext(cbc_dec);
        }
    }

    #[test]
    fn windows_cng_platform_crypto_supports_12_and_16_byte_gcm_nonces_and_rejects_tampering() {
        extern "C" {
            fn PltCreateCryptoContext(replayWindowCount: u8) -> *mut std::ffi::c_void;
            fn PltDestroyCryptoContext(ctx: *mut std::ffi::c_void);
            fn PltEncryptMessage(
                ctx: *mut std::ffi::c_void,
                algorithm: i32,
                flags: i32,
                key: *mut u8,
                keyLength: i32,
                iv: *mut u8,
                ivLength: i32,
                tag: *mut u8,
                tagLength: i32,
                inputData: *mut u8,
                inputDataLength: i32,
                outputData: *mut u8,
                outputDataLength: *mut i32,
            ) -> bool;
            fn PltDecryptMessage(
                ctx: *mut std::ffi::c_void,
                algorithm: i32,
                flags: i32,
                replayWindowIndex: u8,
                sequenceNumber: u32,
                key: *mut u8,
                keyLength: i32,
                iv: *mut u8,
                ivLength: i32,
                tag: *mut u8,
                tagLength: i32,
                inputData: *mut u8,
                inputDataLength: i32,
                outputData: *mut u8,
                outputDataLength: *mut i32,
            ) -> bool;
        }

        const ALGORITHM_AES_GCM: i32 = 2;
        const CIPHER_FLAG_NO_REPLAY_CHECK: i32 = 0x10;

        unsafe {
            let enc_ctx = PltCreateCryptoContext(0);
            let dec_ctx = PltCreateCryptoContext(2);
            assert!(!enc_ctx.is_null() && !dec_ctx.is_null());

            // 1. Standard 12-byte GCM nonce (CNG fast path) verified against NIST SP 800-38D TC2
            let mut nist_key = [0u8; 16];
            let mut nist_iv12 = [0u8; 12];
            let mut nist_pt = [0u8; 16];
            let mut nist_ct = [0u8; 16];
            let mut nist_tag = [0u8; 16];
            let mut out_len = 0i32;

            assert!(PltEncryptMessage(
                enc_ctx,
                ALGORITHM_AES_GCM,
                0,
                nist_key.as_mut_ptr(),
                16,
                nist_iv12.as_mut_ptr(),
                12,
                nist_tag.as_mut_ptr(),
                16,
                nist_pt.as_mut_ptr(),
                16,
                nist_ct.as_mut_ptr(),
                &mut out_len,
            ));
            assert_eq!(out_len, 16);
            assert_eq!(hex::encode(nist_ct), "0388dace60b6a392f328c2b971b2fe78");
            assert_eq!(hex::encode(nist_tag), "ab6e47d42cec13bdf53a67b21257bddf");

            let mut recovered12 = [0u8; 16];
            let mut rec12_len = 0i32;
            assert!(PltDecryptMessage(
                dec_ctx,
                ALGORITHM_AES_GCM,
                CIPHER_FLAG_NO_REPLAY_CHECK,
                0,
                1,
                nist_key.as_mut_ptr(),
                16,
                nist_iv12.as_mut_ptr(),
                12,
                nist_tag.as_mut_ptr(),
                16,
                nist_ct.as_mut_ptr(),
                16,
                recovered12.as_mut_ptr(),
                &mut rec12_len,
            ));
            assert_eq!(rec12_len, 16);
            assert_eq!(recovered12, nist_pt);

            // Tampering with 12-byte GCM tag or ciphertext must fail
            let mut bad_tag12 = nist_tag;
            bad_tag12[0] ^= 0x01;
            assert!(!PltDecryptMessage(
                dec_ctx,
                ALGORITHM_AES_GCM,
                CIPHER_FLAG_NO_REPLAY_CHECK,
                0,
                2,
                nist_key.as_mut_ptr(),
                16,
                nist_iv12.as_mut_ptr(),
                12,
                bad_tag12.as_mut_ptr(),
                16,
                nist_ct.as_mut_ptr(),
                16,
                recovered12.as_mut_ptr(),
                &mut rec12_len,
            ));
            let mut bad_ct12 = nist_ct;
            bad_ct12[3] ^= 0x80;
            assert!(!PltDecryptMessage(
                dec_ctx,
                ALGORITHM_AES_GCM,
                CIPHER_FLAG_NO_REPLAY_CHECK,
                0,
                3,
                nist_key.as_mut_ptr(),
                16,
                nist_iv12.as_mut_ptr(),
                12,
                nist_tag.as_mut_ptr(),
                16,
                bad_ct12.as_mut_ptr(),
                16,
                recovered12.as_mut_ptr(),
                &mut rec12_len,
            ));

            // 2. Legacy 16-byte GCM nonce (NIST SP 800-38D GHASH(J0) + AES-ECB GCTR path)
            let mut key16 = [0x42u8; 16];
            let mut iv16 = [0u8; 16];
            iv16[0] = 7; // Legacy GFE control IV format
            let mut plain16 = *b"hello moonlight control stream";
            let mut cipher16 = [0u8; 30];
            let mut tag16 = [0u8; 16];
            let mut cipher16_len = 0i32;

            assert!(PltEncryptMessage(
                enc_ctx,
                ALGORITHM_AES_GCM,
                0,
                key16.as_mut_ptr(),
                16,
                iv16.as_mut_ptr(),
                16,
                tag16.as_mut_ptr(),
                16,
                plain16.as_mut_ptr(),
                plain16.len() as i32,
                cipher16.as_mut_ptr(),
                &mut cipher16_len,
            ));
            assert_eq!(cipher16_len, plain16.len() as i32);
            assert_ne!(cipher16, plain16);

            let mut recovered16 = [0u8; 30];
            let mut rec16_len = 0i32;
            assert!(PltDecryptMessage(
                dec_ctx,
                ALGORITHM_AES_GCM,
                0,
                1,
                7,
                key16.as_mut_ptr(),
                16,
                iv16.as_mut_ptr(),
                16,
                tag16.as_mut_ptr(),
                16,
                cipher16.as_mut_ptr(),
                cipher16_len,
                recovered16.as_mut_ptr(),
                &mut rec16_len,
            ));
            assert_eq!(rec16_len, plain16.len() as i32);
            assert_eq!(recovered16, plain16);

            // Replay of seq 7 on 16-byte GCM path must also be rejected
            assert!(!PltDecryptMessage(
                dec_ctx,
                ALGORITHM_AES_GCM,
                0,
                1,
                7,
                key16.as_mut_ptr(),
                16,
                iv16.as_mut_ptr(),
                16,
                tag16.as_mut_ptr(),
                16,
                cipher16.as_mut_ptr(),
                cipher16_len,
                recovered16.as_mut_ptr(),
                &mut rec16_len,
            ));

            // Tampering with 16-byte GCM tag or ciphertext must fail authentication
            let mut bad_tag16 = tag16;
            bad_tag16[15] ^= 0xFF;
            assert!(!PltDecryptMessage(
                dec_ctx,
                ALGORITHM_AES_GCM,
                CIPHER_FLAG_NO_REPLAY_CHECK,
                1,
                8,
                key16.as_mut_ptr(),
                16,
                iv16.as_mut_ptr(),
                16,
                bad_tag16.as_mut_ptr(),
                16,
                cipher16.as_mut_ptr(),
                cipher16_len,
                recovered16.as_mut_ptr(),
                &mut rec16_len,
            ));

            let mut bad_ct16 = cipher16;
            bad_ct16[17] ^= 0x04;
            assert!(!PltDecryptMessage(
                dec_ctx,
                ALGORITHM_AES_GCM,
                CIPHER_FLAG_NO_REPLAY_CHECK,
                1,
                9,
                key16.as_mut_ptr(),
                16,
                iv16.as_mut_ptr(),
                16,
                tag16.as_mut_ptr(),
                16,
                bad_ct16.as_mut_ptr(),
                cipher16_len,
                recovered16.as_mut_ptr(),
                &mut rec16_len,
            ));

            PltDestroyCryptoContext(enc_ctx);
            PltDestroyCryptoContext(dec_ctx);
        }
    }

    #[test]
    fn client_cert_generation_persistence_and_pairing_crypto_roundtrip() {
        let tmp = std::env::temp_dir().join(format!(
            "prismdesk-client-cert-test-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));

        let id1 = ClientIdentity::load_or_generate_in(&tmp).expect("generate client identity");
        assert_eq!(id1.unique_id.len(), 16);
        assert_eq!(id1.fingerprint_sha256.len(), 64);
        assert!(id1.cert_pem.contains("BEGIN CERTIFICATE"));
        assert!(id1.key_pem.contains("BEGIN PRIVATE KEY"));

        // Reloading from disk must return identical identity & fingerprint
        let id2 = ClientIdentity::load_or_generate_in(&tmp).expect("reload client identity");
        assert_eq!(id1.unique_id, id2.unique_id);
        assert_eq!(id1.fingerprint_sha256, id2.fingerprint_sha256);
        assert_eq!(id1.cert_der, id2.cert_der);

        // Verify X.509 PEM roundtrip + signature extraction + RSA-PKCS1v15-SHA256 sign/verify
        let (_parsed, der) = parse_pem_certificate(&id1.cert_pem).expect("parse PEM");
        assert_eq!(der, id1.cert_der);
        let cert_sig = extract_cert_signature_from_der(&der).expect("extract cert sig");
        assert!(cert_sig.len() >= 256, "RSA-2048 cert signature should be 256 bytes");

        let challenge_secret = [0x42u8; 16];
        let sig = id1.sign_sha256(&challenge_secret);
        verify_server_rsa_sha256_signature(&id1.cert_der, &challenge_secret, &sig)
            .expect("RSA-SHA256 self-verify should succeed");

        // Verify GameStream Gen7 AES-128-ECB key derivation + roundtrip
        let salt = [0x11u8; 16];
        let pin = generate_pairing_pin();
        assert_eq!(pin.len(), 4);
        assert!(pin.chars().all(|c| c.is_ascii_digit()));

        let aes_key = derive_pairing_aes_key(&salt, &pin);
        let plaintext = [0xABu8; 32];
        let ct = aes_128_ecb_encrypt(&aes_key, &plaintext).expect("AES-128-ECB encrypt");
        assert_ne!(ct.as_slice(), plaintext.as_slice());
        let pt = aes_128_ecb_decrypt(&aes_key, &ct).expect("AES-128-ECB decrypt");
        assert_eq!(pt.as_slice(), plaintext.as_slice());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_gamestream_serverinfo_and_applist_xml() {
        let serverinfo_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <hostname>Workstation-B</hostname>
  <appversion>7.1.431.0</appversion>
  <GfeVersion>3.23.0.74</GfeVersion>
  <uniqueid>AABBCCDD11223344</uniqueid>
  <HttpsPort>47984</HttpsPort>
  <ServerCodecModeSupport>769</ServerCodecModeSupport>
  <PairStatus>1</PairStatus>
  <state>PRISMDESK_SERVER_FREE</state>
  <currentgame>0</currentgame>
</root>"#;

        let info = parse_server_info_xml(serverinfo_xml, 47984).expect("parse serverinfo");
        assert_eq!(info.hostname, "Workstation-B");
        assert_eq!(info.app_version, "7.1.431.0");
        assert_eq!(info.app_version_major(), 7);
        assert_eq!(info.https_port, 47984);
        assert_eq!(info.server_codec_mode_support, 0x0001 | 0x0100 | 0x0200);
        assert!(info.pair_status);
        assert!(!info.is_busy());

        let applist_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <App>
    <IsHdrSupported>1</IsHdrSupported>
    <AppTitle>Desktop</AppTitle>
    <ID>1</ID>
  </App>
  <App>
    <IsHdrSupported>1</IsHdrSupported>
    <AppTitle>PrismDesk Virtual Display &amp; HDR</AppTitle>
    <ID>2</ID>
  </App>
</root>"#;

        let apps = parse_app_list_xml(applist_xml).expect("parse applist");
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].id, 1);
        assert_eq!(apps[0].title, "Desktop");
        assert!(apps[0].hdr_supported);
        assert_eq!(apps[1].id, 2);
        assert_eq!(apps[1].title, "PrismDesk Virtual Display & HDR");
    }

    #[test]
    fn parses_prismdesk_autopair_xml_success_and_403_rejection() {
        let tmp = std::env::temp_dir().join(format!(
            "prismdesk-autopair-xml-test-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let identity = ClientIdentity::load_or_generate_in(&tmp).expect("generate test cert");
        let pem_hex_upper = hex::encode(identity.cert_pem.as_bytes()).to_ascii_uppercase();

        // 1. Success XML with explicit <fingerprint>
        let ok_xml = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<root status_code="200">
  <paired>1</paired>
  <plaincert>{pem_hex_upper}</plaincert>
  <hostname>Workstation-B &amp; Lab</hostname>
  <fingerprint>SHA256:AABBCCDD</fingerprint>
</root>"#
        );
        let res = parse_autopair_xml(&ok_xml).expect("autopair success XML should parse");
        assert_eq!(res.host_name, "Workstation-B & Lab");
        assert_eq!(res.server_cert_pem, identity.cert_pem);
        assert_eq!(res.server_cert_fingerprint, "SHA256:AABBCCDD");

        // 2. Success XML without <fingerprint> falls back to SHA-256 of parsed PEM DER
        let ok_no_fp_xml = format!(
            r#"<root status_code="200"><paired>1</paired><plaincert>{pem_hex_upper}</plaincert><hostname>Office-PC</hostname></root>"#
        );
        let res_no_fp =
            parse_autopair_xml(&ok_no_fp_xml).expect("autopair XML without fingerprint should parse");
        assert_eq!(res_no_fp.host_name, "Office-PC");
        assert_eq!(res_no_fp.server_cert_fingerprint, identity.fingerprint_sha256);

        // 3. Rejection XML (HTTP 403 status_code="403" with status_message)
        let reject_403_xml = r#"<root status_code="403" status_message="Peer is not owned by the same Tailscale account"><paired>0</paired></root>"#;
        let err = parse_autopair_xml(reject_403_xml).expect_err("403 XML must fail");
        match err {
            GameStreamError::Protocol(msg) => {
                assert!(msg.contains("403"), "expected 403 in message, got: {msg}");
                assert!(
                    msg.contains("Peer is not owned by the same Tailscale account"),
                    "expected status_message in error, got: {msg}"
                );
            }
            other => panic!("expected GameStreamError::Protocol, got: {other:?}"),
        }

        // 4. Rejection XML with status_code="200" but <paired>0</paired>
        let reject_unpaired_xml =
            r#"<root status_code="200" status_message="Auto-pair disabled on host"><paired>0</paired></root>"#;
        let err2 = parse_autopair_xml(reject_unpaired_xml).expect_err("paired=0 must fail");
        match err2 {
            GameStreamError::Protocol(msg) => {
                assert!(
                    msg.contains("Auto-pair disabled on host"),
                    "expected status_message, got: {msg}"
                );
            }
            other => panic!("expected GameStreamError::Protocol, got: {other:?}"),
        }

        // 5. Query parameter URL encoding
        assert_eq!(url_encode("Desktop-A_01.local"), "Desktop-A_01.local");
        assert_eq!(url_encode("My PC & Lab"), "My%20PC%20%26%20Lab");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn input_shortcuts_and_hud_hit_testing() {
        let mut input = InputState::new(false);
        assert!(!input.capture_sys_keys);

        // Press Left Ctrl + Left Alt + Left Shift + Q/X/K/P
        assert_eq!(input.handle_key_event(0x11, 0, true, false), None);
        assert_eq!(input.handle_key_event(0x12, 0, true, false), None);
        assert_eq!(input.handle_key_event(0x10, 0x002A << 16, true, false), None);
        assert!(input.left_chord_active());
        assert_eq!(
            input.handle_key_event(0x51, 0, true, false),
            Some(LocalShortcutAction::DisconnectLocal)
        );
        assert_eq!(
            input.handle_key_event(0x58, 0, true, false),
            Some(LocalShortcutAction::ToggleFullscreen)
        );
        assert_eq!(
            input.handle_key_event(0x4B, 0, true, false),
            Some(LocalShortcutAction::ToggleCaptureSysKeys)
        );
        assert_eq!(
            input.handle_key_event(0x50, 0, true, false),
            Some(LocalShortcutAction::TogglePrivacy)
        );
        // Removed mouse mode ('M') and hide HUD ('S') shortcuts are no longer intercepted
        assert_eq!(input.handle_key_event(0x4D, 0, true, false), None);
        assert_eq!(input.handle_key_event(0x53, 0, true, false), None);

        let layout = HudLayout::compute(1920);
        let (dx0, dy0, dx1, dy1) = layout.btn_disconnect;
        assert_eq!(
            layout.hit_test_button((dx0 + dx1) / 2, (dy0 + dy1) / 2),
            Some(HudButton::Disconnect)
        );
        let (mx0, my0, mx1, my1) = layout.btn_more;
        assert_eq!(
            layout.hit_test_button((mx0 + mx1) / 2, (my0 + my1) / 2),
            Some(HudButton::More)
        );
        let (px0, py0, px1, py1) = layout.btn_privacy;
        assert_eq!(
            layout.hit_test_button((px0 + px1) / 2, (py0 + py1) / 2),
            Some(HudButton::Privacy)
        );
        let (fx0, fy0, fx1, fy1) = layout.btn_fullscreen;
        assert_eq!(
            layout.hit_test_button((fx0 + fx1) / 2, (fy0 + fy1) / 2),
            Some(HudButton::Fullscreen)
        );
    }

    #[test]
    fn codec_fallback_vk_resolution_mouse_clamp_hud_local_and_ipv6_host() {
        use crate::gamestream::validate_host;
        use crate::input::{clamp_client_mouse_coords, resolve_specific_vk};
        use crate::session::{
            build_supported_video_formats, resolve_effective_codec_and_formats, ClientCodec,
        };

        // 1. HEVC format mask always includes H.264 fallback bit
        let hevc_mask = build_supported_video_formats(ClientCodec::Hevc, false, false);
        assert_ne!(hevc_mask & ffi::VIDEO_FORMAT_H265, 0);
        assert_ne!(hevc_mask & ffi::VIDEO_FORMAT_H264, 0);

        // When client lacks HEVC MFT, automatically falls back to H.264 (and disables HEVC Main10 HDR)
        let (eff_codec, eff_mask) =
            resolve_effective_codec_and_formats(ClientCodec::Hevc, true, false, false);
        assert_eq!(eff_codec, ClientCodec::H264);
        assert_eq!(eff_mask, ffi::VIDEO_FORMAT_H264);

        let (eff_codec_hw, eff_mask_hw) =
            resolve_effective_codec_and_formats(ClientCodec::Hevc, true, false, true);
        assert_eq!(eff_codec_hw, ClientCodec::Hevc);
        assert_ne!(eff_mask_hw & ffi::VIDEO_FORMAT_H265_MAIN10, 0);
        assert_ne!(eff_mask_hw & ffi::VIDEO_FORMAT_H264, 0);

        // 2. Modifier VK resolution (generic -> explicit L/R)
        assert_eq!(resolve_specific_vk(0x10, 0x2A, false), 0xA0); // LShift
        assert_eq!(resolve_specific_vk(0x10, 0x36, false), 0xA1); // RShift
        assert_eq!(resolve_specific_vk(0x11, 0x1D, false), 0xA2); // LCtrl
        assert_eq!(resolve_specific_vk(0x11, 0x1D, true), 0xA3); // RCtrl
        assert_eq!(resolve_specific_vk(0x12, 0x38, false), 0xA4); // LAlt
        assert_eq!(resolve_specific_vk(0x12, 0x38, true), 0xA5); // RAlt
        assert_eq!(resolve_specific_vk(0x41, 0x1E, false), 0x41); // 'A' unchanged

        // 3. Mouse coordinate clamping stays within [0..client_w-1, 0..client_h-1]
        assert_eq!(clamp_client_mouse_coords(-10, -5, 1920, 1080), (0, 0));
        assert_eq!(
            clamp_client_mouse_coords(1920, 1080, 1920, 1080),
            (1919, 1079)
        );
        assert_eq!(
            clamp_client_mouse_coords(5000, 3000, 2560, 1440),
            (2559, 1439)
        );

        // 4. Local HUD layout avoids double-insetting
        let local_hud = HudLayout::compute_local(HudLayout::PILL_WIDTH, HudLayout::PILL_HEIGHT);
        assert_eq!(local_hud.pill_left, 0);
        assert_eq!(local_hud.pill_top, 0);
        assert_eq!(local_hud.pill_right, HudLayout::PILL_WIDTH);
        assert_eq!(local_hud.pill_bottom, HudLayout::PILL_HEIGHT);
        let (dx0, dy0, dx1, dy1) = local_hud.btn_disconnect;
        assert_eq!(dx1, HudLayout::PILL_WIDTH - 7);
        assert_eq!(
            local_hud.hit_test_button((dx0 + dx1) / 2, (dy0 + dy1) / 2),
            Some(HudButton::Disconnect)
        );
        let (fx0, fy0, fx1, fy1) = local_hud.btn_fullscreen;
        assert_eq!(
            local_hud.hit_test_button((fx0 + fx1) / 2, (fy0 + fy1) / 2),
            Some(HudButton::Fullscreen)
        );

        // 5. Tailscale IPv6 validation works while rejecting injection
        assert_eq!(
            validate_host("fd7a:115c:a1e0::1").unwrap(),
            "fd7a:115c:a1e0::1"
        );
        assert_eq!(
            validate_host("[fd7a:115c:a1e0::1]").unwrap(),
            "fd7a:115c:a1e0::1"
        );
        assert!(validate_host("100.64.0.20;calc").is_err());
        assert!(validate_host("http://100.64.0.20").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn probes_live_windows11_d3d11_mft_decoders_and_wasapi() {
        let gpu = decoder::probe_d3d11_device().expect("D3D11 hardware device creation");
        assert!(!gpu.adapter_name.trim().is_empty());
        assert!(gpu.video_device_supported, "GPU must expose ID3D11VideoDevice");

        let decoders = decoder::enumerate_windows_mft_video_decoders()
            .expect("Windows Media Foundation MFT enumeration");
        assert!(
            !decoders.is_empty(),
            "Windows 11 must expose at least one H.264/HEVC MFT video decoder"
        );
        assert!(
            decoders.iter().any(|d| d.codec == "H.264"),
            "Expected H.264 MFT decoder on Windows 11, found: {decoders:?}"
        );

        let audio = audio::probe_audio_stack();
        assert!(audio.default_sample_rate >= 8_000);
        assert!(audio.default_channels >= 1);
    }
}
