//! Client RSA-2048 X.509 certificate generation, persistence, and GameStream pairing crypto.
//!
//! Certificates are persisted under `%LOCALAPPDATA%\PrismDesk\certs\` (unified with `prismdesk.json`)
//! with ZERO external `Moonlight.ini` or OpenSSL dependencies.

use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use der::asn1::Uint;
use der::pem::LineEnding;
use der::{Decode, DecodePem, Encode, EncodePem};
use pkcs8::{DecodePrivateKey, EncodePrivateKey};
use rand::rngs::OsRng;
use rand::RngCore;
use rsa::pkcs1v15::{Signature, SigningKey, VerifyingKey};
use rsa::signature::{SignatureEncoding, Signer, Verifier};
use rsa::{RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;
use x509_cert::builder::{Builder, CertificateBuilder, Profile};
use x509_cert::name::Name;
use x509_cert::serial_number::SerialNumber;
use x509_cert::spki::SubjectPublicKeyInfoOwned;
use x509_cert::time::Validity;
use x509_cert::Certificate;

const CERT_FILENAME: &str = "client.pem";
const KEY_FILENAME: &str = "client.key";
const UNIQUE_ID_FILENAME: &str = "unique_id.txt";

#[derive(Debug, Error)]
pub enum CertError {
    #[error("failed to locate PrismDesk local data directory")]
    NoLocalDataDir,
    #[error("I/O error ({path}): {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("RSA key error: {0}")]
    Rsa(String),
    #[error("X.509 certificate error: {0}")]
    X509(String),
    #[error("crypto error: {0}")]
    Crypto(String),
}

/// Persistent PrismDesk client cryptographic identity for GameStream mTLS & pairing.
#[derive(Clone)]
pub struct ClientIdentity {
    pub unique_id: String,
    pub cert_pem: String,
    pub cert_der: Vec<u8>,
    pub key_pem: String,
    pub key_der: Vec<u8>,
    pub fingerprint_sha256: String,
    pub cert_dir: PathBuf,
    private_key: RsaPrivateKey,
}

impl std::fmt::Debug for ClientIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientIdentity")
            .field("unique_id", &self.unique_id)
            .field("fingerprint_sha256", &self.fingerprint_sha256)
            .field("cert_dir", &self.cert_dir)
            .finish()
    }
}

impl ClientIdentity {
    /// Returns default `%LOCALAPPDATA%\PrismDesk\certs`.
    pub fn default_certs_dir() -> Result<PathBuf, CertError> {
        let base = dirs::data_local_dir().ok_or(CertError::NoLocalDataDir)?;
        Ok(base.join("PrismDesk").join("certs"))
    }

    /// Loads existing PrismDesk client cert/key from `%LOCALAPPDATA%\PrismDesk\certs\`
    /// or generates and persists a fresh RSA-2048 X.509 identity.
    pub fn load_or_generate_default() -> Result<Self, CertError> {
        let dir = Self::default_certs_dir()?;
        Self::load_or_generate_in(&dir)
    }

    /// Loads or generates the client identity inside `cert_dir`.
    pub fn load_or_generate_in(cert_dir: &Path) -> Result<Self, CertError> {
        fs::create_dir_all(cert_dir).map_err(|source| CertError::Io {
            path: cert_dir.display().to_string(),
            source,
        })?;

        let cert_path = cert_dir.join(CERT_FILENAME);
        let key_path = cert_dir.join(KEY_FILENAME);
        let uid_path = cert_dir.join(UNIQUE_ID_FILENAME);

        if cert_path.exists() && key_path.exists() {
            let cert_pem = fs::read_to_string(&cert_path).map_err(|source| CertError::Io {
                path: cert_path.display().to_string(),
                source,
            })?;
            let key_pem = fs::read_to_string(&key_path).map_err(|source| CertError::Io {
                path: key_path.display().to_string(),
                source,
            })?;
            let cert = Certificate::from_pem(&cert_pem)
                .map_err(|e| CertError::X509(format!("parse client.pem: {e}")))?;
            let cert_der = cert
                .to_der()
                .map_err(|e| CertError::X509(format!("encode cert der: {e}")))?;
            let private_key = RsaPrivateKey::from_pkcs8_pem(&key_pem)
                .map_err(|e| CertError::Rsa(format!("parse client.key: {e}")))?;
            let key_der = private_key
                .to_pkcs8_der()
                .map_err(|e| CertError::Rsa(format!("encode key der: {e}")))?
                .as_bytes()
                .to_vec();
            let fingerprint_sha256 = sha256_hex(&cert_der);
            let unique_id = if uid_path.exists() {
                fs::read_to_string(&uid_path)
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            } else {
                fingerprint_sha256[..16].to_ascii_uppercase()
            };
            let unique_id = if unique_id.len() == 16 && unique_id.chars().all(|c| c.is_ascii_hexdigit()) {
                unique_id
            } else {
                fingerprint_sha256[..16].to_ascii_uppercase()
            };

            return Ok(Self {
                unique_id,
                cert_pem,
                cert_der,
                key_pem,
                key_der,
                fingerprint_sha256,
                cert_dir: cert_dir.to_path_buf(),
                private_key,
            });
        }

        let identity = Self::generate_in(cert_dir)?;

        fs::write(&cert_path, &identity.cert_pem).map_err(|source| CertError::Io {
            path: cert_path.display().to_string(),
            source,
        })?;
        fs::write(&key_path, &identity.key_pem).map_err(|source| CertError::Io {
            path: key_path.display().to_string(),
            source,
        })?;
        fs::write(&uid_path, &identity.unique_id).map_err(|source| CertError::Io {
            path: uid_path.display().to_string(),
            source,
        })?;

        Ok(identity)
    }

    /// Generates a fresh RSA-2048 self-signed X.509 v3 certificate compatible with
    /// Moonlight/Apollo/Sunshine and PrismDeskService.
    pub fn generate_in(cert_dir: &Path) -> Result<Self, CertError> {
        let mut rng = OsRng;
        let private_key = RsaPrivateKey::new(&mut rng, 2048)
            .map_err(|e| CertError::Rsa(format!("RSA-2048 keygen failed: {e}")))?;
        let public_key = RsaPublicKey::from(&private_key);

        let key_doc = private_key
            .to_pkcs8_der()
            .map_err(|e| CertError::Rsa(format!("PKCS#8 DER encoding failed: {e}")))?;
        let key_der = key_doc.as_bytes().to_vec();
        let key_pem = private_key
            .to_pkcs8_pem(LineEnding::LF)
            .map_err(|e| CertError::Rsa(format!("PKCS#8 PEM encoding failed: {e}")))?
            .to_string();

        let signing_key = SigningKey::<Sha256>::new(private_key.clone());

        let mut serial_bytes = [0u8; 16];
        rng.fill_bytes(&mut serial_bytes);
        serial_bytes[0] &= 0x7F;
        serial_bytes[0] |= 0x01;
        let serial = SerialNumber::new(&serial_bytes)
            .map_err(|e| CertError::X509(format!("serial number: {e}")))?;

        let subject: Name = "CN=PrismDesk Client"
            .parse()
            .map_err(|e| CertError::X509(format!("subject DN: {e}")))?;

        // 20 years validity (matches Moonlight client cert conventions)
        let validity = Validity::from_now(Duration::from_secs(60 * 60 * 24 * 365 * 20))
            .map_err(|e| CertError::X509(format!("validity: {e}")))?;

        let spki = SubjectPublicKeyInfoOwned::from_key(public_key)
            .map_err(|e| CertError::X509(format!("SPKI: {e}")))?;

        let builder = CertificateBuilder::new(
            Profile::Root,
            serial,
            validity,
            subject,
            spki,
            &signing_key,
        )
        .map_err(|e| CertError::X509(format!("cert builder init: {e}")))?;

        let cert: Certificate = builder
            .build()
            .map_err(|e| CertError::X509(format!("cert sign: {e}")))?;

        let cert_der = cert
            .to_der()
            .map_err(|e| CertError::X509(format!("cert DER: {e}")))?;
        let cert_pem = cert
            .to_pem(LineEnding::LF)
            .map_err(|e| CertError::X509(format!("cert PEM: {e}")))?;

        let fingerprint_sha256 = sha256_hex(&cert_der);
        let unique_id = fingerprint_sha256[..16].to_ascii_uppercase();

        Ok(Self {
            unique_id,
            cert_pem,
            cert_der,
            key_pem,
            key_der,
            fingerprint_sha256,
            cert_dir: cert_dir.to_path_buf(),
            private_key,
        })
    }

    /// Returns the raw signature bytes of this client X.509 certificate (used in GameStream Step 3).
    pub fn cert_signature_bytes(&self) -> Result<Vec<u8>, CertError> {
        extract_cert_signature_from_der(&self.cert_der)
    }

    /// Signs `data` with RSA-PKCS1v15-SHA256 using the client private key (GameStream Step 4).
    pub fn sign_sha256(&self, data: &[u8]) -> Vec<u8> {
        let signing_key = SigningKey::<Sha256>::new(self.private_key.clone());
        let sig: Signature = signing_key.sign(data);
        sig.to_vec()
    }
}

/// Computes lowercase hex SHA-256 digest.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

/// Computes SHA-256 digest of concatenated slices.
pub fn sha256_concat(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for p in parts {
        hasher.update(p);
    }
    hasher.finalize().into()
}

/// Derives the 16-byte GameStream Gen7 AES-128 key: `SHA256(salt || pin_ascii)[0..16]`.
pub fn derive_pairing_aes_key(salt: &[u8; 16], pin: &str) -> [u8; 16] {
    let digest = sha256_concat(&[salt, pin.as_bytes()]);
    let mut key = [0u8; 16];
    key.copy_from_slice(&digest[..16]);
    key
}

/// Encrypts `plaintext` (must be a multiple of 16 bytes) using AES-128-ECB (GameStream `/pair`).
pub fn aes_128_ecb_encrypt(key: &[u8; 16], plaintext: &[u8]) -> Result<Vec<u8>, CertError> {
    if plaintext.is_empty() || plaintext.len() % 16 != 0 {
        return Err(CertError::Crypto(format!(
            "AES-128-ECB input length {} must be a positive multiple of 16",
            plaintext.len()
        )));
    }
    let cipher = Aes128::new(key.into());
    let mut out = plaintext.to_vec();
    for chunk in out.chunks_exact_mut(16) {
        let block = aes::Block::from_mut_slice(chunk);
        cipher.encrypt_block(block);
    }
    Ok(out)
}

/// Decrypts `ciphertext` (must be a multiple of 16 bytes) using AES-128-ECB (GameStream `/pair`).
pub fn aes_128_ecb_decrypt(key: &[u8; 16], ciphertext: &[u8]) -> Result<Vec<u8>, CertError> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(CertError::Crypto(format!(
            "AES-128-ECB ciphertext length {} must be a positive multiple of 16",
            ciphertext.len()
        )));
    }
    let cipher = Aes128::new(key.into());
    let mut out = ciphertext.to_vec();
    for chunk in out.chunks_exact_mut(16) {
        let block = aes::Block::from_mut_slice(chunk);
        cipher.decrypt_block(block);
    }
    Ok(out)
}

/// Parses a PEM X.509 certificate into its DER bytes and parsed `Certificate`.
pub fn parse_pem_certificate(pem: &str) -> Result<(Certificate, Vec<u8>), CertError> {
    let cert = Certificate::from_pem(pem)
        .map_err(|e| CertError::X509(format!("invalid PEM certificate: {e}")))?;
    let der = cert
        .to_der()
        .map_err(|e| CertError::X509(format!("failed to encode certificate DER: {e}")))?;
    Ok((cert, der))
}

/// Extracts the raw X.509 certificate signature bytes from DER bytes.
pub fn extract_cert_signature_from_der(cert_der: &[u8]) -> Result<Vec<u8>, CertError> {
    let cert = Certificate::from_der(cert_der)
        .map_err(|e| CertError::X509(format!("invalid DER certificate: {e}")))?;
    Ok(cert.signature.raw_bytes().to_vec())
}

/// Verifies an RSA-PKCS1v15-SHA256 signature using the public key embedded in `server_cert_der`.
pub fn verify_server_rsa_sha256_signature(
    server_cert_der: &[u8],
    message: &[u8],
    signature_bytes: &[u8],
) -> Result<(), CertError> {
    let cert = Certificate::from_der(server_cert_der)
        .map_err(|e| CertError::X509(format!("invalid server DER certificate: {e}")))?;

    let spki_der = cert
        .tbs_certificate
        .subject_public_key_info
        .to_der()
        .map_err(|e| CertError::X509(format!("failed to encode server SPKI: {e}")))?;

    use pkcs8::DecodePublicKey;
    let pub_key = RsaPublicKey::from_public_key_der(&spki_der)
        .map_err(|e| CertError::Rsa(format!("server cert does not contain valid RSA public key: {e}")))?;

    let verifying_key = VerifyingKey::<Sha256>::new(pub_key);
    let sig = Signature::try_from(signature_bytes)
        .map_err(|e| CertError::Crypto(format!("invalid RSA signature length/format: {e}")))?;

    verifying_key
        .verify(message, &sig)
        .map_err(|e| CertError::Crypto(format!("server RSA-SHA256 signature verification failed: {e}")))
}

/// Generates a random 4-digit pairing PIN (`"0000"`..`"9999"`).
pub fn generate_pairing_pin() -> String {
    let mut bytes = [0u8; 4];
    OsRng.fill_bytes(&mut bytes);
    let num = u32::from_le_bytes(bytes) % 10_000;
    format!("{num:04}")
}

/// Generates random bytes using OS CSPRNG.
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    OsRng.fill_bytes(&mut buf);
    buf
}

// Keep Uint imported cleanly without unused warning
#[allow(dead_code)]
fn _assert_uint_available(_: Option<Uint>) {}
