//! Offline verification for official stable Windows installers. No executable path,
//! URL, command line or public key is accepted from a client.
use rsa::{pkcs1v15, signature::Verifier, BigUint, RsaPublicKey};
use sha2::{Digest, Sha256};

const MAX_SIZE: usize = 32 * 1024 * 1024;

fn version(s: &str) -> Option<[u32; 3]> {
    let mut v = s.split('.');
    let mut result = [0; 3];
    for part in &mut result {
        let n = v.next()?;
        *part = n.parse().ok()?;
        if part.to_string() != n {
            return None;
        }
    }
    v.next().is_none().then_some(result)
}

pub fn verify<'a>(proof: &'a str, installer: &[u8]) -> Result<&'a str, String> {
    if proof.len() > 820 || installer.len() > MAX_SIZE || !installer.starts_with(b"MZ") {
        return Err("invalid installer or signature length".into());
    }
    let (target, sig) = proof.split_once(' ').ok_or("missing release signature")?;
    version(target).ok_or("invalid stable version")?;
    let signature = hex::decode(sig).map_err(|_| "invalid signature encoding")?;
    let signature =
        pkcs1v15::Signature::try_from(signature.as_slice()).map_err(|_| "invalid signature")?;
    let modulus =
        BigUint::from_bytes_be(&hex::decode(include_str!("release-key.hex").trim()).unwrap());
    let key = RsaPublicKey::new(modulus, BigUint::from(65537u32)).map_err(|_| "invalid key")?;
    let message = format!(
        "PrismDesk-Windows-x64-v1 {target} {:x}",
        Sha256::digest(installer)
    );
    pkcs1v15::VerifyingKey::<Sha256>::new(key)
        .verify(message.as_bytes(), &signature)
        .map_err(|_| "PrismDesk release signature mismatch")?;
    Ok(target)
}

fn upgrade<'a>(proof: &'a str, bytes: &[u8]) -> Result<&'a str, String> {
    let target = verify(proof, bytes)?;
    let current = version(env!("CARGO_PKG_VERSION")).ok_or("not a stable host")?;
    if version(target).unwrap() <= current {
        return Err("downgrade or replay rejected".into());
    }
    Ok(target)
}

#[cfg(windows)]
mod service {
    use super::*;
    use crate::log_ring::HostLogRing;
    use std::{
        fs,
        io::{Read, Write},
        os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
        path::{Path, PathBuf},
        process::Command,
        time::{Duration, Instant},
    };

    fn directory() -> Option<PathBuf> {
        let dir = PathBuf::from(std::env::var_os("ProgramFiles")?).join("PrismDesk");
        if fs::symlink_metadata(&dir).ok()?.file_attributes() & 0x400 != 0 {
            return None;
        }
        let exe = std::env::current_exe().ok()?;
        (exe == dir.join("PrismDeskService.exe")).then_some(dir)
    }

    // Publish a complete, verified envelope via an atomic rename. The worker belongs to
    // a kill-on-close job. Only its supervisor can start a replacement that survives service stop.
    pub fn stage(proof: &str, data: &str) -> Result<String, String> {
        let dir = directory().ok_or("requires a standard Program Files installation")?;
        if data.len() > MAX_SIZE * 2 {
            return Err("installer too large".into());
        }
        let bytes = hex::decode(data).map_err(|_| "invalid installer encoding")?;
        let target = upgrade(proof, &bytes)?;
        let temp = dir.join(format!("update-{}.tmp", uuid::Uuid::new_v4()));
        let mut file = fs::File::create_new(&temp).map_err(|e| e.to_string())?;
        let write = writeln!(file, "{proof}")
            .and_then(|_| file.write_all(&bytes))
            .and_then(|_| file.sync_all());
        drop(file);
        let pending = dir.join("PrismDesk.pending");
        let result = write.and_then(|_| fs::hard_link(&temp, pending));
        let _ = fs::remove_file(temp);
        result.map_err(|e| e.to_string())?;
        Ok(target.to_owned())
    }

    fn launch(dir: &Path, payload: &Path) -> Result<(), String> {
        let mut data = Vec::new();
        fs::File::open(payload)
            .and_then(|f| f.take((MAX_SIZE + 822) as u64).read_to_end(&mut data))
            .map_err(|e| e.to_string())?;
        let split = data
            .iter()
            .position(|b| *b == b'\n')
            .ok_or("invalid envelope")?;
        let proof = std::str::from_utf8(&data[..split]).map_err(|_| "signature encoding")?;
        let bytes = &data[split + 1..];
        upgrade(proof, bytes)?;
        let exe = dir.join("PrismDesk-Verified-Update.exe");
        let _ = fs::remove_file(&exe);
        let mut file = fs::File::create_new(&exe).map_err(|e| e.to_string())?;
        file.write_all(bytes)
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        drop(file);
        // Deny writes and renames while re-checking the final image and starting it.
        let mut locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&exe)
            .map_err(|e| e.to_string())?;
        let mut final_bytes = Vec::new();
        locked
            .read_to_end(&mut final_bytes)
            .map_err(|e| e.to_string())?;
        upgrade(proof, &final_bytes)?;
        Command::new(&exe)
            .args(["/S", "/UPDATE=1"])
            .current_dir(dir)
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub struct Pending {
        directory: Option<PathBuf>,
        seen: Option<Instant>,
        launched: bool,
    }

    impl Pending {
        pub fn new() -> Self {
            let directory = directory();
            if let Some(dir) = &directory {
                // An old request must not unexpectedly install on the next boot.
                let _ = fs::remove_file(dir.join("PrismDesk.pending"));
                let _ = fs::remove_file(dir.join("PrismDesk-Verified-Update.exe"));
            }
            Self {
                directory,
                seen: None,
                launched: false,
            }
        }

        pub fn poll(&mut self, logs: &HostLogRing) {
            let Some(dir) = &self.directory else { return };
            if self.launched {
                return;
            }
            let path = dir.join("PrismDesk.pending");
            if !path.is_file() {
                self.seen = None;
                return;
            }
            // Allow the authenticated, active controller to receive the restart notice.
            if self.seen.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(6) {
                return;
            }
            let result = launch(dir, &path);
            let _ = fs::remove_file(&path);
            self.seen = None;
            match result {
                Ok(()) => {
                    self.launched = true;
                    logs.info("update", "Verified installer started");
                }
                Err(e) => logs.error("update", format!("Update rejected: {e}")),
            }
        }
    }
}

#[cfg(windows)]
pub use service::{stage, Pending};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_noncanonical_versions_and_untrusted_installers() {
        assert!(version("0.1.19") > version("0.1.9"));
        for s in [
            "v0.1.16",
            "1.0",
            "1.0.0.1",
            "1.0.01",
            "1.0.+2",
            "0.1.16-beta",
            "1.0.0 /S",
        ] {
            assert!(version(s).is_none());
        }
        let fake = format!("0.1.16 {}", "00".repeat(384));
        assert!(verify(&fake, b"MZnot-a-real-installer").is_err());
        assert!(verify("0.1.16 unsigned", b"MZ").is_err());
    }

    #[test]
    fn verify_local_release_if_requested() {
        let Some(path) = std::env::var_os("PRISMDESK_VERIFY_RELEASE") else {
            return;
        };
        let file = std::fs::read(&path).unwrap();
        let proof = std::fs::read_to_string(format!("{}.sig", path.to_string_lossy())).unwrap();
        assert_eq!(verify(&proof, &file).unwrap(), env!("CARGO_PKG_VERSION"));
        assert!(upgrade(&proof, &file).is_err());
        assert!(verify(&proof.replacen(env!("CARGO_PKG_VERSION"), "9.9.9", 1), &file).is_err());
        let mut changed = file;
        changed[100] ^= 1;
        assert!(verify(&proof, &changed).is_err());
    }
}
