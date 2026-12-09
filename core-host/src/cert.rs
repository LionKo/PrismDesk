use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use chrono::{Duration, Utc};
use pkcs8::{EncodePrivateKey, LineEnding};
use rand::RngCore;
use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair};
use rsa::pkcs1v15::{SigningKey, VerifyingKey};
use rsa::pkcs8::DecodePrivateKey;
use rsa::signature::{SignatureEncoding, Signer, Verifier};
use rsa::{RsaPrivateKey, RsaPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use thiserror::Error;
use tokio::sync::{broadcast, oneshot};
use uuid::Uuid;
use x509_parser::prelude::{FromDer, X509Certificate};

#[derive(Debug, Error)]
pub enum CertError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("RSA error: {0}")]
    Rsa(String),
    #[error("X.509 certificate error: {0}")]
    X509(String),
    #[error("Pairing protocol error: {0}")]
    Pairing(String),
    #[error("Pending pairing request not found: {0}")]
    RequestNotFound(String),
    #[error("Invalid PIN format: expected 4 ASCII digits")]
    InvalidPin,
}

/// Persistent self-signed RSA-2048 identity for PrismDeskService (GameStream HTTPS + pairing).
#[derive(Clone)]
pub struct HostIdentity {
    pub unique_id: String,
    pub cert_pem: String,
    pub cert_der: Vec<u8>,
    pub key_pem: String,
    pub fingerprint_sha256: String,
    pub cert_signature: Vec<u8>,
    private_key: Arc<RsaPrivateKey>,
}

impl HostIdentity {
    /// Loads existing host identity from `certs_dir` or generates and persists a new RSA-2048 identity.
    pub fn load_or_generate(certs_dir: &Path) -> Result<Self, CertError> {
        fs::create_dir_all(certs_dir)?;
        let cert_path = certs_dir.join("host_cert.pem");
        let key_path = certs_dir.join("host_key.pem");
        let id_path = certs_dir.join("host_id.txt");

        let unique_id = if id_path.exists() {
            let s = fs::read_to_string(&id_path)?.trim().to_string();
            if s.is_empty() {
                let id = Uuid::new_v4().to_string();
                atomic_write(&id_path, id.as_bytes())?;
                id
            } else {
                s
            }
        } else {
            let id = Uuid::new_v4().to_string();
            atomic_write(&id_path, id.as_bytes())?;
            id
        };

        if cert_path.exists() && key_path.exists() {
            let cert_pem = fs::read_to_string(&cert_path)?;
            let key_pem = fs::read_to_string(&key_path)?;
            return Self::from_pem_parts(unique_id, cert_pem, key_pem);
        }

        let mut rng = rand::rngs::OsRng;
        let rsa_key = RsaPrivateKey::new(&mut rng, 2048)
            .map_err(|e| CertError::Rsa(format!("RSA-2048 keygen failed: {e}")))?;
        let key_pem = rsa_key
            .to_pkcs8_pem(LineEnding::LF)
            .map_err(|e| CertError::Rsa(format!("PKCS#8 PEM export failed: {e}")))?
            .to_string();

        let key_pair = KeyPair::from_pem(&key_pem)
            .map_err(|e| CertError::X509(format!("rcgen KeyPair load failed: {e}")))?;
        let mut params = CertificateParams::new(vec![
            "PrismDeskHost".to_string(),
            "localhost".to_string(),
        ])
        .map_err(|e| CertError::X509(format!("rcgen params failed: {e}")))?;
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "PrismDesk Unified Host");
        dn.push(DnType::OrganizationName, "PrismDesk");
        params.distinguished_name = dn;
        params.is_ca = rcgen::IsCa::NoCa;

        let cert = params
            .self_signed(&key_pair)
            .map_err(|e| CertError::X509(format!("self-signed cert generation failed: {e}")))?;
        let cert_pem = cert.pem();

        atomic_write(&cert_path, cert_pem.as_bytes())?;
        atomic_write(&key_path, key_pem.as_bytes())?;

        Self::from_pem_parts(unique_id, cert_pem, key_pem)
    }

    pub fn from_pem_parts(
        unique_id: String,
        cert_pem: String,
        key_pem: String,
    ) -> Result<Self, CertError> {
        let cert_der = pem_to_der(&cert_pem)?;
        let private_key = RsaPrivateKey::from_pkcs8_pem(&key_pem)
            .map_err(|e| CertError::Rsa(format!("PKCS#8 key parse failed: {e}")))?;
        let fingerprint_sha256 = sha256_fingerprint_hex(&cert_der);
        let cert_signature = extract_x509_signature(&cert_der)?;

        Ok(Self {
            unique_id,
            cert_pem,
            cert_der,
            key_pem,
            fingerprint_sha256,
            cert_signature,
            private_key: Arc::new(private_key),
        })
    }

    pub fn sign_sha256(&self, data: &[u8]) -> Vec<u8> {
        let signing_key = SigningKey::<Sha256>::new((*self.private_key).clone());
        signing_key.sign(data).to_vec()
    }
}

/// Converts a single X.509 PEM string into DER bytes.
pub fn pem_to_der(pem_text: &str) -> Result<Vec<u8>, CertError> {
    let mut reader = std::io::BufReader::new(pem_text.as_bytes());
    let mut certs = rustls_pemfile::certs(&mut reader);
    match certs.next() {
        Some(Ok(cert)) => Ok(cert.as_ref().to_vec()),
        Some(Err(e)) => Err(CertError::X509(format!("invalid PEM certificate: {e}"))),
        None => Err(CertError::X509("no CERTIFICATE block in PEM".to_string())),
    }
}

/// Encodes raw X.509 DER bytes into a standard RFC 7468 PEM `CERTIFICATE` block.
pub fn der_to_pem_certificate(der: &[u8]) -> Result<String, CertError> {
    if der.is_empty() {
        return Err(CertError::X509("empty DER certificate bytes".to_string()));
    }
    pkcs8::der::pem::encode_string("CERTIFICATE", LineEnding::LF, der)
        .map_err(|e| CertError::X509(format!("PEM encode failed: {e}")))
}

/// Computes lowercase hex SHA-256 fingerprint of raw DER certificate bytes.
pub fn sha256_fingerprint_hex(der: &[u8]) -> String {
    let digest = Sha256::digest(der);
    hex::encode(digest)
}

/// Extracts the X.509 certificate signature bytes (used by Moonlight/GameStream pairing protocol).
pub fn extract_x509_signature(der: &[u8]) -> Result<Vec<u8>, CertError> {
    let (_, cert) = X509Certificate::from_der(der)
        .map_err(|e| CertError::X509(format!("X.509 DER parse failed: {e}")))?;
    Ok(cert.signature_value.data.to_vec())
}

/// Verifies an RSA PKCS#1 v1.5 SHA-256 signature using the public key embedded in a client X.509 DER cert.
pub fn verify_x509_rsa_sha256(
    client_cert_der: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Result<(), CertError> {
    let (_, cert) = X509Certificate::from_der(client_cert_der)
        .map_err(|e| CertError::X509(format!("client X.509 parse failed: {e}")))?;
    let spki_der = cert.public_key().raw;
    let pub_key = <RsaPublicKey as pkcs8::DecodePublicKey>::from_public_key_der(spki_der)
        .map_err(|e| CertError::Rsa(format!("client RSA public key decode failed: {e}")))?;
    let verifying_key = VerifyingKey::<Sha256>::new(pub_key);
    let sig = rsa::pkcs1v15::Signature::try_from(signature)
        .map_err(|e| CertError::Rsa(format!("invalid RSA signature length: {e}")))?;
    verifying_key
        .verify(message, &sig)
        .map_err(|e| CertError::Pairing(format!("client RSA signature verification failed: {e}")))
}

/// Gen7 Moonlight/GameStream key derivation: `SHA256(salt || pin_ascii)[0..16]`.
pub fn derive_aes_key_gen7(salt: &[u8], pin: &str) -> [u8; 16] {
    let mut hasher = Sha256::new();
    hasher.update(salt);
    hasher.update(pin.as_bytes());
    let digest = hasher.finalize();
    let mut key = [0u8; 16];
    key.copy_from_slice(&digest[..16]);
    key
}

/// AES-128-ECB encryption (zero-padded to 16-byte blocks per Moonlight GameStream spec).
pub fn aes128_ecb_encrypt(key: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let cipher = Aes128::new(key.into());
    let padded_len = if plaintext.is_empty() {
        16
    } else {
        plaintext.len().div_ceil(16) * 16
    };
    let mut buf = vec![0u8; padded_len];
    buf[..plaintext.len()].copy_from_slice(plaintext);
    for chunk in buf.chunks_exact_mut(16) {
        let block = aes::Block::from_mut_slice(chunk);
        cipher.encrypt_block(block);
    }
    buf
}

/// AES-128-ECB decryption (expects multiple of 16 bytes).
pub fn aes128_ecb_decrypt(key: &[u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>, CertError> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(CertError::Pairing(format!(
            "AES-128-ECB ciphertext length {} is not a positive multiple of 16",
            ciphertext.len()
        )));
    }
    let cipher = Aes128::new(key.into());
    let mut buf = ciphertext.to_vec();
    for chunk in buf.chunks_exact_mut(16) {
        let block = aes::Block::from_mut_slice(chunk);
        cipher.decrypt_block(block);
    }
    Ok(buf)
}

pub fn validate_pin(pin: &str) -> Result<(), CertError> {
    if pin.len() == 4 && pin.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(CertError::InvalidPin)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedClientRecord {
    pub client_id: String,
    pub device_name: String,
    pub cert_fingerprint_sha256: String,
    pub cert_pem: String,
    pub paired_at: String,
    pub last_seen_ip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPairRequestInfo {
    pub request_id: String,
    pub client_unique_id: String,
    pub device_name: String,
    pub remote_ip: String,
    pub client_cert_fingerprint: String,
    pub created_at: String,
    pub expires_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairApprovalDecision {
    Approved,
    Rejected,
}

struct ActivePairSession {
    info: PendingPairRequestInfo,
    client_cert_pem: String,
    client_cert_der: Vec<u8>,
    client_cert_signature: Vec<u8>,
    salt: Vec<u8>,
    aes_key: Option<[u8; 16]>,
    server_secret: [u8; 16],
    server_challenge: [u8; 16],
    client_hash: Option<Vec<u8>>,
    approval_tx: Option<oneshot::Sender<Result<String, String>>>,
    approved: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PairedClientsStoreFile {
    schema_version: u32,
    clients: Vec<PairedClientRecord>,
}

/// Manages pending pairing requests, atomic host-side PIN + cert-fingerprint approval,
/// and persistent paired client credentials.
#[derive(Clone)]
pub struct PairingManager {
    store_path: PathBuf,
    paired: Arc<Mutex<Vec<PairedClientRecord>>>,
    sessions_by_client: Arc<Mutex<HashMap<String, ActivePairSession>>>,
    request_to_client: Arc<Mutex<HashMap<String, String>>>,
    prompt_tx: broadcast::Sender<PendingPairRequestInfo>,
}

impl PairingManager {
    pub fn load_or_create(data_dir: &Path) -> Result<Self, CertError> {
        fs::create_dir_all(data_dir)?;
        let store_path = data_dir.join("paired_clients.json");
        let clients = if store_path.exists() {
            let text = fs::read_to_string(&store_path)?;
            serde_json::from_str::<PairedClientsStoreFile>(&text)
                .map(|f| f.clients)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let (prompt_tx, _) = broadcast::channel(64);
        Ok(Self {
            store_path,
            paired: Arc::new(Mutex::new(clients)),
            sessions_by_client: Arc::new(Mutex::new(HashMap::new())),
            request_to_client: Arc::new(Mutex::new(HashMap::new())),
            prompt_tx,
        })
    }

    pub fn subscribe_prompts(&self) -> broadcast::Receiver<PendingPairRequestInfo> {
        self.prompt_tx.subscribe()
    }

    pub fn list_paired_clients(&self) -> Vec<PairedClientRecord> {
        self.paired.lock().expect("paired mutex poisoned").clone()
    }

    pub fn is_fingerprint_paired(&self, fingerprint_sha256: &str) -> bool {
        self.paired
            .lock()
            .expect("paired mutex poisoned")
            .iter()
            .any(|c| c.cert_fingerprint_sha256.eq_ignore_ascii_case(fingerprint_sha256))
    }

    pub fn find_by_fingerprint(&self, fingerprint_sha256: &str) -> Option<PairedClientRecord> {
        self.paired
            .lock()
            .expect("paired mutex poisoned")
            .iter()
            .find(|c| c.cert_fingerprint_sha256.eq_ignore_ascii_case(fingerprint_sha256))
            .cloned()
    }

    pub fn is_client_id_paired(&self, client_id: &str) -> bool {
        self.paired
            .lock()
            .expect("paired mutex poisoned")
            .iter()
            .any(|c| c.client_id == client_id)
    }

    /// Revokes ONLY the paired client matching the exact TLS client certificate SHA-256 fingerprint.
    /// Used by remote mTLS `/unpair` so an authenticated client can revoke only its own certificate
    /// and never an arbitrary peer by `uniqueid` or shared `last_seen_ip`.
    pub fn revoke_by_fingerprint(&self, fingerprint_sha256: &str) -> Result<bool, CertError> {
        let mut guard = self.paired.lock().expect("paired mutex poisoned");
        let before = guard.len();
        guard.retain(|c| !c.cert_fingerprint_sha256.eq_ignore_ascii_case(fingerprint_sha256));
        let removed = guard.len() != before;
        if removed {
            self.persist_locked(&guard)?;
        }
        Ok(removed)
    }

    pub fn revoke_client(&self, client_id_or_fp: &str) -> Result<bool, CertError> {
        let mut guard = self.paired.lock().expect("paired mutex poisoned");
        let before = guard.len();
        guard.retain(|c| {
            c.client_id != client_id_or_fp
                && !c
                    .cert_fingerprint_sha256
                    .eq_ignore_ascii_case(client_id_or_fp)
                && !c
                    .last_seen_ip
                    .as_deref()
                    .map(|ip| ip.eq_ignore_ascii_case(client_id_or_fp))
                    .unwrap_or(false)
        });
        let removed = guard.len() != before;
        if removed {
            self.persist_locked(&guard)?;
        }
        Ok(removed)
    }

    pub fn list_pending_requests(&self) -> Vec<PendingPairRequestInfo> {
        let now = Utc::now().to_rfc3339();
        let sessions = self
            .sessions_by_client
            .lock()
            .expect("sessions mutex poisoned");
        sessions
            .values()
            .filter(|s| !s.approved && s.info.expires_at >= now)
            .map(|s| s.info.clone())
            .collect()
    }

    /// Phase 1: Registers an incoming client pairing request, emits a `PairingPrompt` event
    /// to PrismDesk UI over Named Pipe, and returns a oneshot receiver that resolves ONLY
    /// when the host user explicitly approves (with 4-digit PIN) or rejects.
    pub fn begin_pair_request(
        &self,
        client_unique_id: String,
        device_name: String,
        remote_ip: String,
        salt: Vec<u8>,
        client_cert_pem: String,
    ) -> Result<(PendingPairRequestInfo, oneshot::Receiver<Result<String, String>>), CertError> {
        let client_cert_der = pem_to_der(&client_cert_pem)?;
        let client_cert_signature = extract_x509_signature(&client_cert_der)?;
        let fingerprint = sha256_fingerprint_hex(&client_cert_der);

        let request_id = Uuid::new_v4().to_string();
        let now = Utc::now();
        let expires_at = now + Duration::seconds(120);
        let info = PendingPairRequestInfo {
            request_id: request_id.clone(),
            client_unique_id: client_unique_id.clone(),
            device_name,
            remote_ip,
            client_cert_fingerprint: fingerprint,
            created_at: now.to_rfc3339(),
            expires_at: expires_at.to_rfc3339(),
        };

        let mut rng = rand::rngs::OsRng;
        let mut server_secret = [0u8; 16];
        let mut server_challenge = [0u8; 16];
        rng.fill_bytes(&mut server_secret);
        rng.fill_bytes(&mut server_challenge);

        let (tx, rx) = oneshot::channel();
        let session = ActivePairSession {
            info: info.clone(),
            client_cert_pem,
            client_cert_der,
            client_cert_signature,
            salt,
            aes_key: None,
            server_secret,
            server_challenge,
            client_hash: None,
            approval_tx: Some(tx),
            approved: false,
        };

        {
            let mut sessions = self
                .sessions_by_client
                .lock()
                .expect("sessions mutex poisoned");
            let mut map = self
                .request_to_client
                .lock()
                .expect("request map poisoned");
            sessions.insert(client_unique_id.clone(), session);
            map.insert(request_id, client_unique_id);
        }

        let _ = self.prompt_tx.send(info.clone());
        Ok((info, rx))
    }

    /// Host user explicitly approves a pending pairing request with the 4-digit PIN.
    /// Binds the derived AES key to the exact pending client cert fingerprint and wakes Phase 1.
    pub fn approve_pending_pair(
        &self,
        request_id: &str,
        pin: &str,
    ) -> Result<PendingPairRequestInfo, CertError> {
        validate_pin(pin)?;
        let client_key = {
            let map = self
                .request_to_client
                .lock()
                .expect("request map poisoned");
            map.get(request_id)
                .cloned()
                .ok_or_else(|| CertError::RequestNotFound(request_id.to_string()))?
        };

        let mut sessions = self
            .sessions_by_client
            .lock()
            .expect("sessions mutex poisoned");
        let session = sessions
            .get_mut(&client_key)
            .ok_or_else(|| CertError::RequestNotFound(request_id.to_string()))?;

        session.aes_key = Some(derive_aes_key_gen7(&session.salt, pin));
        session.approved = true;
        let info = session.info.clone();
        if let Some(tx) = session.approval_tx.take() {
            let _ = tx.send(Ok(pin.to_string()));
        }
        Ok(info)
    }

    /// Host user explicitly rejects a pending pairing request.
    pub fn reject_pending_pair(&self, request_id: &str) -> Result<bool, CertError> {
        let client_key = {
            let mut map = self
                .request_to_client
                .lock()
                .expect("request map poisoned");
            map.remove(request_id)
        };
        let Some(client_key) = client_key else {
            return Ok(false);
        };
        let mut sessions = self
            .sessions_by_client
            .lock()
            .expect("sessions mutex poisoned");
        if let Some(mut session) = sessions.remove(&client_key) {
            if let Some(tx) = session.approval_tx.take() {
                let _ = tx.send(Err("Rejected by host user".to_string()));
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Phase 2: Handles `clientchallenge` from the Moonlight client.
    pub fn handle_client_challenge(
        &self,
        client_unique_id: &str,
        encrypted_challenge: &[u8],
        identity: &HostIdentity,
    ) -> Result<Vec<u8>, CertError> {
        let sessions = self
            .sessions_by_client
            .lock()
            .expect("sessions mutex poisoned");
        let session = sessions
            .get(client_unique_id)
            .ok_or_else(|| CertError::Pairing("no active pairing session".to_string()))?;
        if !session.approved {
            return Err(CertError::Pairing(
                "pairing session has not been approved by host".to_string(),
            ));
        }
        let aes_key = session
            .aes_key
            .ok_or_else(|| CertError::Pairing("missing derived AES key".to_string()))?;

        let decrypted = aes128_ecb_decrypt(&aes_key, encrypted_challenge)?;
        if decrypted.len() < 16 {
            return Err(CertError::Pairing("client challenge too short".to_string()));
        }
        let client_challenge = &decrypted[..16];

        // Gen7 response: SHA256(client_challenge || server_cert_signature || server_secret) || server_challenge
        let mut hasher = Sha256::new();
        hasher.update(client_challenge);
        hasher.update(&identity.cert_signature);
        hasher.update(session.server_secret);
        let hash = hasher.finalize();

        let mut plain_resp = Vec::with_capacity(48);
        plain_resp.extend_from_slice(&hash);
        plain_resp.extend_from_slice(&session.server_challenge);
        Ok(aes128_ecb_encrypt(&aes_key, &plain_resp))
    }

    /// Phase 3: Handles `serverchallengeresp` and returns `server_secret || sign(server_secret)`.
    pub fn handle_server_challenge_resp(
        &self,
        client_unique_id: &str,
        encrypted_resp: &[u8],
        identity: &HostIdentity,
    ) -> Result<Vec<u8>, CertError> {
        let mut sessions = self
            .sessions_by_client
            .lock()
            .expect("sessions mutex poisoned");
        let session = sessions
            .get_mut(client_unique_id)
            .ok_or_else(|| CertError::Pairing("no active pairing session".to_string()))?;
        let aes_key = session
            .aes_key
            .ok_or_else(|| CertError::Pairing("missing derived AES key".to_string()))?;

        let decrypted = aes128_ecb_decrypt(&aes_key, encrypted_resp)?;
        if decrypted.len() < 32 {
            return Err(CertError::Pairing(
                "server challenge response too short".to_string(),
            ));
        }
        session.client_hash = Some(decrypted[..32].to_vec());

        let sig = identity.sign_sha256(&session.server_secret);
        let mut pairing_secret = Vec::with_capacity(16 + sig.len());
        pairing_secret.extend_from_slice(&session.server_secret);
        pairing_secret.extend_from_slice(&sig);
        Ok(pairing_secret)
    }

    /// Phase 4: Verifies `clientpairingsecret` (client_secret || client_signature) against the
    /// bound client certificate & challenge hash, then ATOMICALLY commits the client cert
    /// fingerprint to `paired_clients.json`.
    pub fn handle_client_pairing_secret(
        &self,
        client_unique_id: &str,
        client_pairing_secret: &[u8],
    ) -> Result<PairedClientRecord, CertError> {
        if client_pairing_secret.len() <= 16 {
            return Err(CertError::Pairing(
                "client pairing secret missing signature".to_string(),
            ));
        }
        let client_secret = &client_pairing_secret[..16];
        let client_sig = &client_pairing_secret[16..];

        let session = {
            let mut sessions = self
                .sessions_by_client
                .lock()
                .expect("sessions mutex poisoned");
            sessions
                .remove(client_unique_id)
                .ok_or_else(|| CertError::Pairing("no active pairing session".to_string()))?
        };
        {
            let mut map = self
                .request_to_client
                .lock()
                .expect("request map poisoned");
            map.remove(&session.info.request_id);
        }

        if !session.approved {
            return Err(CertError::Pairing(
                "cannot commit unapproved pairing session".to_string(),
            ));
        }

        // 1. Verify expected client hash: SHA256(server_challenge || client_cert_signature || client_secret)
        let expected_client_hash = session
            .client_hash
            .as_ref()
            .ok_or_else(|| CertError::Pairing("missing phase 3 client hash".to_string()))?;
        let mut hasher = Sha256::new();
        hasher.update(session.server_challenge);
        hasher.update(&session.client_cert_signature);
        hasher.update(client_secret);
        let computed = hasher.finalize();
        if computed.as_slice() != expected_client_hash.as_slice() {
            return Err(CertError::Pairing(
                "PIN/challenge hash mismatch — rejecting client cert".to_string(),
            ));
        }

        // 2. Verify client RSA-SHA256 signature over client_secret using bound client X.509 cert
        verify_x509_rsa_sha256(&session.client_cert_der, client_secret, client_sig)?;

        // 3. Atomically commit paired client record with exact SHA-256 fingerprint binding
        let record = PairedClientRecord {
            client_id: session.info.client_unique_id,
            device_name: session.info.device_name,
            cert_fingerprint_sha256: session.info.client_cert_fingerprint,
            cert_pem: session.client_cert_pem,
            paired_at: Utc::now().to_rfc3339(),
            last_seen_ip: Some(session.info.remote_ip),
        };

        let mut guard = self.paired.lock().expect("paired mutex poisoned");
        guard.retain(|c| {
            c.client_id != record.client_id
                && !c
                    .cert_fingerprint_sha256
                    .eq_ignore_ascii_case(&record.cert_fingerprint_sha256)
        });
        guard.push(record.clone());
        self.persist_locked(&guard)?;

        Ok(record)
    }

    /// Atomically upserts and persists a verified same-tailnet client certificate in
    /// `paired_clients.json` without touching any pending PIN pairing sessions.
    pub fn auto_pair_client_cert(
        &self,
        client_id: &str,
        client_name: &str,
        client_cert_pem: &str,
        client_cert_fp: &str,
        client_ip: &str,
    ) -> Result<PairedClientRecord, String> {
        let der = pem_to_der(client_cert_pem)
            .map_err(|e| format!("Invalid client certificate PEM: {e}"))?;
        let computed_fp = sha256_fingerprint_hex(&der);
        let supplied_fp = client_cert_fp.trim();
        if supplied_fp.is_empty() || !computed_fp.eq_ignore_ascii_case(supplied_fp) {
            return Err("Client certificate fingerprint mismatch".to_string());
        }

        let normalized_id = client_id.trim();
        let normalized_name = client_name.trim();
        let normalized_ip = client_ip.trim();

        let final_client_id = if normalized_id.is_empty() {
            format!("ts-{}", &computed_fp[..16.min(computed_fp.len())])
        } else {
            normalized_id.to_string()
        };
        let final_device_name = if normalized_name.is_empty() {
            final_client_id.clone()
        } else {
            normalized_name.to_string()
        };

        let record = PairedClientRecord {
            client_id: final_client_id,
            device_name: final_device_name,
            cert_fingerprint_sha256: computed_fp,
            cert_pem: client_cert_pem.to_string(),
            paired_at: Utc::now().to_rfc3339(),
            last_seen_ip: if normalized_ip.is_empty() {
                None
            } else {
                Some(normalized_ip.to_string())
            },
        };

        let mut guard = self.paired.lock().expect("paired mutex poisoned");
        guard.retain(|c| {
            c.client_id != record.client_id
                && !c
                    .cert_fingerprint_sha256
                    .eq_ignore_ascii_case(&record.cert_fingerprint_sha256)
        });
        guard.push(record.clone());
        self.persist_locked(&guard)
            .map_err(|e| format!("Failed to persist paired_clients.json: {e}"))?;

        Ok(record)
    }

    fn persist_locked(&self, clients: &[PairedClientRecord]) -> Result<(), CertError> {
        let payload = PairedClientsStoreFile {
            schema_version: 1,
            clients: clients.to_vec(),
        };
        let bytes = serde_json::to_vec_pretty(&payload)
            .map_err(|e| CertError::Io(std::io::Error::other(e.to_string())))?;
        atomic_write(&self.store_path, &bytes)
    }
}

pub const MAX_LOCK_ON_DISCONNECT_DELAY_SECS: u32 = 60;

fn default_true() -> bool {
    true
}

/// Persistent host policy settings stored in `data_dir/host_settings.json`.
/// All newly added fields use `#[serde(default)]` for backwards compatibility with older files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostSettings {
    #[serde(default = "default_true")]
    pub auto_pair_same_tailnet: bool,
    #[serde(default)]
    pub privacy_blackout_enabled: bool,
    #[serde(default = "default_true")]
    pub ensure_only_display: bool,
    #[serde(default = "default_true")]
    pub headless_mode: bool,
    #[serde(default)]
    pub strict_privacy_mode: bool,
    #[serde(default)]
    pub mute_host_audio: bool,
    #[serde(default = "default_true")]
    pub mute_prefer_virtual_sink: bool,
    #[serde(default)]
    pub lock_on_disconnect: bool,
    #[serde(default)]
    pub lock_on_disconnect_delay_secs: u32,
    #[serde(default)]
    pub block_local_input: bool,
}

impl Default for HostSettings {
    fn default() -> Self {
        Self {
            auto_pair_same_tailnet: true,
            privacy_blackout_enabled: false,
            ensure_only_display: true,
            headless_mode: true,
            strict_privacy_mode: false,
            mute_host_audio: false,
            mute_prefer_virtual_sink: true,
            lock_on_disconnect: false,
            lock_on_disconnect_delay_secs: 0,
            block_local_input: false,
        }
    }
}

impl HostSettings {
    /// Clamps numeric policy fields to safe bounds (`lock_on_disconnect_delay_secs` in `0..=60`).
    pub fn sanitized(mut self) -> Self {
        self.lock_on_disconnect_delay_secs = self
            .lock_on_disconnect_delay_secs
            .min(MAX_LOCK_ON_DISCONNECT_DELAY_SECS);
        self
    }
}

pub fn host_settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("host_settings.json")
}

pub fn load_host_settings(data_dir: &Path) -> HostSettings {
    let path = host_settings_path(data_dir);
    if !path.exists() {
        return HostSettings::default();
    }
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<HostSettings>(&raw).ok())
        .map(HostSettings::sanitized)
        .unwrap_or_default()
}

pub fn save_host_settings(data_dir: &Path, settings: &HostSettings) -> Result<(), String> {
    let path = host_settings_path(data_dir);
    let clean = settings.clone().sanitized();
    let bytes = serde_json::to_vec_pretty(&clean)
        .map_err(|e| format!("Failed to serialize host_settings.json: {e}"))?;
    atomic_write(&path, &bytes)
        .map_err(|e| format!("Failed to persist {}: {e}", path.display()))
}

fn atomic_write(path: &Path, content: &[u8]) -> Result<(), CertError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", Uuid::new_v4().simple()));
    fs::write(&tmp, content)?;
    // On Windows, fs::rename fails if target exists; remove target first after tmp is flushed.
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn atomic_pairing_approval_and_cert_fingerprint_binding() {
        let tmp = std::env::temp_dir().join(format!("prismdesk-host-cert-test-{}", Uuid::new_v4()));
        let host_id = HostIdentity::load_or_generate(&tmp.join("host_certs")).unwrap();
        let client_id = HostIdentity::load_or_generate(&tmp.join("client_certs")).unwrap();
        let mgr = PairingManager::load_or_create(&tmp.join("store")).unwrap();

        let salt = [0x42u8; 16];
        let pin = "7391";
        let (req, rx) = mgr
            .begin_pair_request(
                "client-unit-1".into(),
                "Client-Laptop".into(),
                "100.64.10.20".into(),
                salt.to_vec(),
                client_id.cert_pem.clone(),
            )
            .unwrap();

        assert_eq!(req.client_cert_fingerprint, client_id.fingerprint_sha256);
        assert!(!mgr.is_fingerprint_paired(&client_id.fingerprint_sha256));

        // Phase 2 MUST fail before explicit host approval
        let client_challenge = [0x11u8; 16];
        let aes_key = derive_aes_key_gen7(&salt, pin);
        let enc_challenge = aes128_ecb_encrypt(&aes_key, &client_challenge);
        assert!(mgr
            .handle_client_challenge("client-unit-1", &enc_challenge, &host_id)
            .is_err());

        // Host approves with exact PIN
        mgr.approve_pending_pair(&req.request_id, pin).unwrap();
        let approved_pin = rx.await.unwrap().unwrap();
        assert_eq!(approved_pin, pin);

        // Phase 2 succeeds now
        let enc_resp = mgr
            .handle_client_challenge("client-unit-1", &enc_challenge, &host_id)
            .unwrap();
        let dec_resp = aes128_ecb_decrypt(&aes_key, &enc_resp).unwrap();
        assert_eq!(dec_resp.len(), 48);
        let server_challenge = &dec_resp[32..48];

        // Phase 3: client computes SHA256(server_challenge || client_cert_sig || client_secret)
        let client_secret = [0x99u8; 16];
        let mut hasher = Sha256::new();
        hasher.update(server_challenge);
        hasher.update(&client_id.cert_signature);
        hasher.update(client_secret);
        let client_hash = hasher.finalize();
        let enc_client_hash = aes128_ecb_encrypt(&aes_key, &client_hash);

        let server_pairing_secret = mgr
            .handle_server_challenge_resp("client-unit-1", &enc_client_hash, &host_id)
            .unwrap();
        assert!(server_pairing_secret.len() > 16);

        // Still NOT committed until Phase 4 verifies RSA signature
        assert!(!mgr.is_fingerprint_paired(&client_id.fingerprint_sha256));

        // Phase 4: client sends client_secret || sign(client_secret)
        let client_sig = client_id.sign_sha256(&client_secret);
        let mut client_pairing_secret = Vec::new();
        client_pairing_secret.extend_from_slice(&client_secret);
        client_pairing_secret.extend_from_slice(&client_sig);

        let record = mgr
            .handle_client_pairing_secret("client-unit-1", &client_pairing_secret)
            .unwrap();
        assert_eq!(record.cert_fingerprint_sha256, client_id.fingerprint_sha256);
        assert!(mgr.is_fingerprint_paired(&client_id.fingerprint_sha256));

        // Persistence reload check
        let reloaded = PairingManager::load_or_create(&tmp.join("store")).unwrap();
        assert!(reloaded.is_fingerprint_paired(&client_id.fingerprint_sha256));

        // Revocation by last_seen_ip check (matches HostPanel -> revokePairedHost(host_ip))
        assert!(reloaded.revoke_client("100.64.10.20").unwrap());
        assert!(!reloaded.is_fingerprint_paired(&client_id.fingerprint_sha256));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn auto_pair_client_cert_persists_without_touching_pending_requests() {
        let tmp = std::env::temp_dir().join(format!("prismdesk-host-autopair-cert-{}", Uuid::new_v4()));
        let client_a = HostIdentity::load_or_generate(&tmp.join("client_a")).unwrap();
        let client_b = HostIdentity::load_or_generate(&tmp.join("client_b")).unwrap();
        let mgr = PairingManager::load_or_create(&tmp.join("store")).unwrap();

        // Start a pending PIN request for client_b
        let (_req, _rx) = mgr
            .begin_pair_request(
                "pending-client-b".into(),
                "Pending-Laptop".into(),
                "192.168.1.50".into(),
                vec![0x12u8; 16],
                client_b.cert_pem.clone(),
            )
            .unwrap();
        assert_eq!(mgr.list_pending_requests().len(), 1);

        // Auto-pair client_a directly using DER->PEM conversion
        let encoded_pem = der_to_pem_certificate(&client_a.cert_der).unwrap();
        let rec = mgr
            .auto_pair_client_cert(
                "ts-client-a",
                "Alice-Laptop",
                &encoded_pem,
                &client_a.fingerprint_sha256,
                "100.100.20.30",
            )
            .unwrap();
        assert_eq!(rec.client_id, "ts-client-a");
        assert_eq!(rec.device_name, "Alice-Laptop");
        assert_eq!(rec.cert_fingerprint_sha256, client_a.fingerprint_sha256);
        assert_eq!(rec.last_seen_ip.as_deref(), Some("100.100.20.30"));
        assert!(mgr.is_fingerprint_paired(&client_a.fingerprint_sha256));

        // Pending PIN request for client_b must remain untouched
        assert_eq!(mgr.list_pending_requests().len(), 1);
        assert!(!mgr.is_fingerprint_paired(&client_b.fingerprint_sha256));

        // Upsert with same fingerprint updates device name without duplicating
        let updated = mgr
            .auto_pair_client_cert(
                "ts-client-a",
                "Alice-Laptop-Renamed",
                &encoded_pem,
                &client_a.fingerprint_sha256,
                "100.100.20.31",
            )
            .unwrap();
        assert_eq!(updated.device_name, "Alice-Laptop-Renamed");
        assert_eq!(mgr.list_paired_clients().len(), 1);

        // Reload from disk confirms atomic persistence
        let reloaded = PairingManager::load_or_create(&tmp.join("store")).unwrap();
        assert!(reloaded.is_fingerprint_paired(&client_a.fingerprint_sha256));
        assert_eq!(reloaded.list_paired_clients()[0].device_name, "Alice-Laptop-Renamed");

        // Mismatched fingerprint must be rejected
        assert!(mgr
            .auto_pair_client_cert(
                "bad",
                "Bad",
                &encoded_pem,
                &client_b.fingerprint_sha256,
                "100.100.20.99",
            )
            .is_err());

        // HostSettings roundtrip + backwards compatibility + delay clamping
        let default_settings = load_host_settings(&tmp);
        assert!(default_settings.auto_pair_same_tailnet);
        assert!(!default_settings.privacy_blackout_enabled);
        assert!(default_settings.ensure_only_display);
        assert!(default_settings.headless_mode);
        assert!(!default_settings.strict_privacy_mode);
        assert!(!default_settings.mute_host_audio);
        assert!(default_settings.mute_prefer_virtual_sink);
        assert!(!default_settings.lock_on_disconnect);
        assert_eq!(default_settings.lock_on_disconnect_delay_secs, 0);
        assert!(!default_settings.block_local_input);

        // Legacy host_settings.json containing only `auto_pair_same_tailnet` loads cleanly
        fs::write(
            host_settings_path(&tmp),
            r#"{"auto_pair_same_tailnet": false}"#,
        )
        .unwrap();
        let legacy_loaded = load_host_settings(&tmp);
        assert!(!legacy_loaded.auto_pair_same_tailnet);
        assert!(legacy_loaded.ensure_only_display);
        assert!(legacy_loaded.headless_mode);
        assert!(legacy_loaded.mute_prefer_virtual_sink);

        // Full settings roundtrip + clamp lock_on_disconnect_delay_secs to 0..=60
        save_host_settings(
            &tmp,
            &HostSettings {
                auto_pair_same_tailnet: false,
                privacy_blackout_enabled: true,
                ensure_only_display: true,
                headless_mode: false,
                strict_privacy_mode: true,
                mute_host_audio: true,
                mute_prefer_virtual_sink: false,
                lock_on_disconnect: true,
                lock_on_disconnect_delay_secs: 999,
                block_local_input: true,
            },
        )
        .unwrap();
        let reloaded_settings = load_host_settings(&tmp);
        assert!(!reloaded_settings.auto_pair_same_tailnet);
        assert!(reloaded_settings.privacy_blackout_enabled);
        assert!(!reloaded_settings.headless_mode);
        assert!(reloaded_settings.strict_privacy_mode);
        assert!(reloaded_settings.mute_host_audio);
        assert!(!reloaded_settings.mute_prefer_virtual_sink);
        assert!(reloaded_settings.lock_on_disconnect);
        assert_eq!(reloaded_settings.lock_on_disconnect_delay_secs, 60);
        assert!(reloaded_settings.block_local_input);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn revoke_by_fingerprint_matches_only_cert_fingerprint_never_id_or_ip() {
        let tmp = std::env::temp_dir().join(format!("prismdesk-cert-revfp-{}", Uuid::new_v4()));
        let id1 = HostIdentity::load_or_generate(&tmp.join("id1")).unwrap();
        let id2 = HostIdentity::load_or_generate(&tmp.join("id2")).unwrap();
        let mgr = PairingManager::load_or_create(&tmp).unwrap();
        mgr.auto_pair_client_cert(
            "client-id-1",
            "Device1",
            &id1.cert_pem,
            &id1.fingerprint_sha256,
            "100.64.0.10",
        )
        .unwrap();
        mgr.auto_pair_client_cert(
            "client-id-2",
            "Device2",
            &id2.cert_pem,
            &id2.fingerprint_sha256,
            "100.64.0.10",
        )
        .unwrap();

        // Must NOT match client_id or shared last_seen_ip
        assert!(!mgr.revoke_by_fingerprint("client-id-1").unwrap());
        assert!(!mgr.revoke_by_fingerprint("100.64.0.10").unwrap());
        assert_eq!(mgr.list_paired_clients().len(), 2);

        // Matches ONLY the exact certificate fingerprint (case-insensitive)
        assert!(mgr
            .revoke_by_fingerprint(&id1.fingerprint_sha256.to_ascii_uppercase())
            .unwrap());
        assert!(!mgr.is_fingerprint_paired(&id1.fingerprint_sha256));
        assert!(mgr.is_fingerprint_paired(&id2.fingerprint_sha256));

        let _ = fs::remove_dir_all(&tmp);
    }
}
