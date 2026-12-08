//! NIST SP 800-38D AES-128-GCM authenticated encryption/decryption for Moonlight Gen7 streams.
//!
//! Built directly on the `aes` crate with zero extra dependencies, and supports BOTH:
//! - Standard 12-byte (96-bit) nonces used by Sunshine/Apollo `SS_ENC_CONTROL_V2` (`7.1.431.-1`)
//! - Legacy 16-byte (128-bit) nonces used by Nvidia GFE (`7.1.431.0`)

use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes128;

/// Multiplies two elements in GF(2^128) modulo x^128 + x^7 + x^2 + x + 1 (NIST SP 800-38D §6.3).
fn gf128_mul(x: u128, y: u128) -> u128 {
    let mut z: u128 = 0;
    let mut v: u128 = y;
    for i in 0..128 {
        if (x >> (127 - i)) & 1 == 1 {
            z ^= v;
        }
        let lsb = v & 1;
        v >>= 1;
        if lsb == 1 {
            v ^= 0xE100_0000_0000_0000_0000_0000_0000_0000u128;
        }
    }
    z
}

fn ghash_update(h: u128, state: &mut u128, data: &[u8]) {
    for chunk in data.chunks(16) {
        let mut block = [0u8; 16];
        block[..chunk.len()].copy_from_slice(chunk);
        *state ^= u128::from_be_bytes(block);
        *state = gf128_mul(*state, h);
    }
}

fn ghash_blocks(h: u128, aad: &[u8], data: &[u8]) -> [u8; 16] {
    let mut y: u128 = 0;
    ghash_update(h, &mut y, aad);
    ghash_update(h, &mut y, data);
    let mut len_block = [0u8; 16];
    len_block[0..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
    len_block[8..16].copy_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    y ^= u128::from_be_bytes(len_block);
    y = gf128_mul(y, h);
    y.to_be_bytes()
}

fn compute_j0(h: u128, iv: &[u8]) -> [u8; 16] {
    if iv.len() == 12 {
        let mut j0 = [0u8; 16];
        j0[..12].copy_from_slice(iv);
        j0[15] = 1;
        j0
    } else {
        ghash_blocks(h, &[], iv)
    }
}

fn inc32(counter: &mut [u8; 16]) {
    let v = u32::from_be_bytes([counter[12], counter[13], counter[14], counter[15]]);
    counter[12..16].copy_from_slice(&v.wrapping_add(1).to_be_bytes());
}

fn aes_block(cipher: &Aes128, input: [u8; 16]) -> [u8; 16] {
    let mut block = aes::Block::from(input);
    cipher.encrypt_block(&mut block);
    let mut out = [0u8; 16];
    out.copy_from_slice(&block);
    out
}

fn gctr(cipher: &Aes128, icb: [u8; 16], input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut cb = icb;
    for chunk in input.chunks(16) {
        let ks = aes_block(cipher, cb);
        for (i, &b) in chunk.iter().enumerate() {
            out.push(b ^ ks[i]);
        }
        inc32(&mut cb);
    }
    out
}

/// Encrypts `plaintext` with AES-128-GCM (empty AAD), returning `(ciphertext, 16-byte tag)`.
pub fn aes128_gcm_encrypt(key: &[u8; 16], iv: &[u8], plaintext: &[u8]) -> (Vec<u8>, [u8; 16]) {
    let cipher = Aes128::new(key.into());
    let h = u128::from_be_bytes(aes_block(&cipher, [0u8; 16]));
    let j0 = compute_j0(h, iv);

    let mut ctr = j0;
    inc32(&mut ctr);
    let ciphertext = gctr(&cipher, ctr, plaintext);

    let s = ghash_blocks(h, &[], &ciphertext);
    let e_j0 = aes_block(&cipher, j0);
    let mut tag = [0u8; 16];
    for i in 0..16 {
        tag[i] = s[i] ^ e_j0[i];
    }
    (ciphertext, tag)
}

/// Decrypts and authenticates `ciphertext` with AES-128-GCM (empty AAD).
pub fn aes128_gcm_decrypt(
    key: &[u8; 16],
    iv: &[u8],
    tag: &[u8; 16],
    ciphertext: &[u8],
) -> Option<Vec<u8>> {
    let cipher = Aes128::new(key.into());
    let h = u128::from_be_bytes(aes_block(&cipher, [0u8; 16]));
    let j0 = compute_j0(h, iv);

    let s = ghash_blocks(h, &[], ciphertext);
    let e_j0 = aes_block(&cipher, j0);
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= (s[i] ^ e_j0[i]) ^ tag[i];
    }
    if diff != 0 {
        return None;
    }

    let mut ctr = j0;
    inc32(&mut ctr);
    Some(gctr(&cipher, ctr, ciphertext))
}

/// Builds the 12-byte Sunshine `SS_ENC_CONTROL_V2` IV (`'C','C'` for client->host, `'H','C'` for host->client).
pub fn control_v2_iv(seq: u32, from_client: bool) -> [u8; 12] {
    let mut iv = [0u8; 12];
    iv[0..4].copy_from_slice(&seq.to_le_bytes());
    iv[10] = if from_client { b'C' } else { b'H' };
    iv[11] = b'C';
    iv
}

/// Builds the legacy 16-byte Nvidia GFE control stream IV (`iv[0] = seq as u8`, rest zeros).
pub fn control_legacy_gfe_iv(seq: u32) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[0] = (seq & 0xFF) as u8;
    iv
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nist_sp_800_38d_test_case_2_and_3() {
        // NIST GCM Test Case 2: K = 0^128, IV = 0^96, P = 0^128
        let key = [0u8; 16];
        let iv = [0u8; 12];
        let pt = [0u8; 16];
        let (ct, tag) = aes128_gcm_encrypt(&key, &iv, &pt);
        assert_eq!(hex::encode(&ct), "0388dace60b6a392f328c2b971b2fe78");
        assert_eq!(hex::encode(tag), "ab6e47d42cec13bdf53a67b21257bddf");
        assert_eq!(aes128_gcm_decrypt(&key, &iv, &tag, &ct), Some(pt.to_vec()));

        // Tampered tag must fail authentication
        let mut bad_tag = tag;
        bad_tag[0] ^= 1;
        assert_eq!(aes128_gcm_decrypt(&key, &iv, &bad_tag, &ct), None);

        // NIST GCM Test Case 3 (128-bit key, 96-bit IV, 64-byte plaintext)
        let key3 = hex::decode("feffe9928665731c6d6a8f9467308308").unwrap();
        let key3: [u8; 16] = key3.try_into().unwrap();
        let iv3 = hex::decode("cafebabefacedbaddecaf888").unwrap();
        let pt3 = hex::decode(
            "d9313225f88406e5a55909c5aff5269a\
             86a7a9531534f7da2e4c303d8a318a72\
             1c3c0c95956809532fcf0e2449a6b525\
             b16aedf5aa0de657ba637b391aafd255",
        )
        .unwrap();
        let (ct3, tag3) = aes128_gcm_encrypt(&key3, &iv3, &pt3);
        assert_eq!(
            hex::encode(&ct3),
            "42831ec2217774244b7221b784d0d49c\
             e3aa212f2c02a4e035c17e2329aca12e\
             21d514b25466931c7d8f6a5aac84aa05\
             1ba30b396a0aac973d58e091473f5985"
        );
        assert_eq!(hex::encode(tag3), "4d5c2af327cd64a62cf35abd2ba6fab4");
        assert_eq!(aes128_gcm_decrypt(&key3, &iv3, &tag3, &ct3), Some(pt3));
    }

    #[test]
    fn roundtrips_legacy_16_byte_gfe_iv_and_v2_12_byte_iv() {
        let key = [0x42u8; 16];
        let payload = b"hello moonlight control stream";

        let iv12 = control_v2_iv(7, true);
        let (ct12, tag12) = aes128_gcm_encrypt(&key, &iv12, payload);
        assert_eq!(
            aes128_gcm_decrypt(&key, &iv12, &tag12, &ct12).as_deref(),
            Some(payload.as_slice())
        );

        let iv16 = control_legacy_gfe_iv(7);
        let (ct16, tag16) = aes128_gcm_encrypt(&key, &iv16, payload);
        assert_eq!(
            aes128_gcm_decrypt(&key, &iv16, &tag16, &ct16).as_deref(),
            Some(payload.as_slice())
        );
    }

    #[test]
    fn host_rust_and_client_cng_interoperate_on_12_and_16_byte_gcm_nonces() {
        // Ensure prismdesk-client is linked in dev-dependencies so Plt* symbols resolve.
        let _ = prismdesk_client::ffi::stage_name(1);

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

        let mut key = [0x42u8; 16];
        let payload = b"hello moonlight control stream";

        // 16-byte legacy GFE IV: Host encrypt -> Client decrypt, and Client encrypt -> Host decrypt
        let mut iv16 = control_legacy_gfe_iv(7);
        let (mut ct16, mut tag16) = aes128_gcm_encrypt(&key, &iv16, payload);

        unsafe {
            let ctx = PltCreateCryptoContext(1);
            assert!(!ctx.is_null());

            let mut out = vec![0u8; payload.len()];
            let mut out_len = 0i32;
            assert!(PltDecryptMessage(
                ctx,
                ALGORITHM_AES_GCM,
                CIPHER_FLAG_NO_REPLAY_CHECK,
                0,
                7,
                key.as_mut_ptr(),
                16,
                iv16.as_mut_ptr(),
                16,
                tag16.as_mut_ptr(),
                16,
                ct16.as_mut_ptr(),
                ct16.len() as i32,
                out.as_mut_ptr(),
                &mut out_len,
            ));
            assert_eq!(out_len as usize, payload.len());
            assert_eq!(out.as_slice(), payload);

            // Reverse direction: Client encrypt -> Host decrypt (16-byte IV)
            let mut plain_in = payload.to_vec();
            let mut c_ct = vec![0u8; payload.len()];
            let mut c_tag = [0u8; 16];
            let mut c_ct_len = 0i32;
            assert!(PltEncryptMessage(
                ctx,
                ALGORITHM_AES_GCM,
                0,
                key.as_mut_ptr(),
                16,
                iv16.as_mut_ptr(),
                16,
                c_tag.as_mut_ptr(),
                16,
                plain_in.as_mut_ptr(),
                plain_in.len() as i32,
                c_ct.as_mut_ptr(),
                &mut c_ct_len,
            ));
            assert_eq!(c_ct_len as usize, payload.len());
            assert_eq!(c_ct, ct16);
            assert_eq!(c_tag, tag16);
            assert_eq!(
                aes128_gcm_decrypt(&key, &iv16, &c_tag, &c_ct).as_deref(),
                Some(payload.as_slice())
            );

            // 12-byte v2 IV interop check
            let mut iv12 = control_v2_iv(9, true);
            let (mut ct12, mut tag12) = aes128_gcm_encrypt(&key, &iv12, payload);
            let mut out12 = vec![0u8; payload.len()];
            let mut out12_len = 0i32;
            assert!(PltDecryptMessage(
                ctx,
                ALGORITHM_AES_GCM,
                CIPHER_FLAG_NO_REPLAY_CHECK,
                0,
                9,
                key.as_mut_ptr(),
                16,
                iv12.as_mut_ptr(),
                12,
                tag12.as_mut_ptr(),
                16,
                ct12.as_mut_ptr(),
                ct12.len() as i32,
                out12.as_mut_ptr(),
                &mut out12_len,
            ));
            assert_eq!(out12_len as usize, payload.len());
            assert_eq!(out12.as_slice(), payload);

            PltDestroyCryptoContext(ctx);
        }
    }
}
