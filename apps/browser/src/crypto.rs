//! WebCrypto primitives (`crypto.subtle`) for pages and workers.
//!
//! Pure-Rust FIPS 180-4 (SHA-1, SHA-256, SHA-384, SHA-512), RFC 2104 (HMAC),
//! RFC 5869 (HKDF), RFC 2898 (PBKDF2), and FIPS 197 + NIST SP 800-38D
//! (AES-128/192/256-GCM) with zero external dependencies. Used by
//! `browser_host_call_ctx("crypto_*", ...)` so pages (including MSAL / OAuth /
//! session token encryption) run natively without extra crates.

/// Encode bytes as lowercase hex.
pub(crate) fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decode a hex string into bytes.
pub(crate) fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, String> {
    let s = hex.trim();
    if !s.len().is_multiple_of(2) {
        return Err("DataError: odd-length hex input".into());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    for pair in b.chunks_exact(2) {
        let hi = hex_nibble(pair[0]).ok_or_else(|| "DataError: invalid hex character".to_string())?;
        let lo = hex_nibble(pair[1]).ok_or_else(|| "DataError: invalid hex character".to_string())?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hash_bytes_and_block(algorithm: &str, data: &[u8]) -> Result<(Vec<u8>, usize), String> {
    match algorithm.trim().to_ascii_uppercase().as_str() {
        "SHA-1" | "SHA1" => Ok((sha1(data).to_vec(), 64)),
        "SHA-256" | "SHA256" => Ok((sha256(data).to_vec(), 64)),
        "SHA-384" | "SHA384" => Ok((sha384(data).to_vec(), 128)),
        "SHA-512" | "SHA512" => Ok((sha512(data).to_vec(), 128)),
        other => Err(format!(
            "NotSupportedError: Unrecognized digest algorithm: {other}"
        )),
    }
}

fn hash_meta(algorithm: &str) -> Result<(usize, usize), String> {
    match algorithm.trim().to_ascii_uppercase().as_str() {
        "SHA-1" | "SHA1" => Ok((20, 64)),
        "SHA-256" | "SHA256" => Ok((32, 64)),
        "SHA-384" | "SHA384" => Ok((48, 128)),
        "SHA-512" | "SHA512" => Ok((64, 128)),
        other => Err(format!(
            "NotSupportedError: Unrecognized digest algorithm: {other}"
        )),
    }
}

/// Compute a WebCrypto digest (`SHA-1`, `SHA-256`, `SHA-384`, `SHA-512`) and
/// return the digest bytes as lowercase hex.
pub(crate) fn digest_hex(algorithm: &str, data: &[u8]) -> Result<String, String> {
    let (bytes, _) = hash_bytes_and_block(algorithm, data)?;
    Ok(bytes_to_hex(&bytes))
}

/// Compute RFC 2104 HMAC using SHA-1/SHA-256/SHA-384/SHA-512.
pub(crate) fn hmac_bytes(algorithm: &str, key: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let (_, block_size) = hash_meta(algorithm)?;
    let mut k_block = vec![0u8; block_size];
    if key.len() > block_size {
        let (hashed, _) = hash_bytes_and_block(algorithm, key)?;
        k_block[..hashed.len()].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = Vec::with_capacity(block_size + data.len());
    let mut opad = Vec::with_capacity(block_size + 64);
    for &b in &k_block {
        ipad.push(b ^ 0x36);
        opad.push(b ^ 0x5c);
    }
    ipad.extend_from_slice(data);
    let (inner, _) = hash_bytes_and_block(algorithm, &ipad)?;
    opad.extend_from_slice(&inner);
    let (outer, _) = hash_bytes_and_block(algorithm, &opad)?;
    Ok(outer)
}

/// Compute RFC 5869 HKDF-Extract + HKDF-Expand.
pub(crate) fn hkdf_bytes(
    algorithm: &str,
    ikm: &[u8],
    salt: &[u8],
    info: &[u8],
    out_len: usize,
) -> Result<Vec<u8>, String> {
    let (hash_len, _) = hash_meta(algorithm)?;
    if out_len > 255 * hash_len {
        return Err("OperationError: HKDF requested length exceeds 255 * HashLen".into());
    }
    let zero_salt;
    let salt_eff = if salt.is_empty() {
        zero_salt = vec![0u8; hash_len];
        zero_salt.as_slice()
    } else {
        salt
    };
    let prk = hmac_bytes(algorithm, salt_eff, ikm)?;
    let mut okm = Vec::with_capacity(out_len);
    let mut prev: Vec<u8> = Vec::new();
    let n = out_len.div_ceil(hash_len);
    for i in 1..=n {
        let mut msg = Vec::with_capacity(prev.len() + info.len() + 1);
        msg.extend_from_slice(&prev);
        msg.extend_from_slice(info);
        msg.push(i as u8);
        prev = hmac_bytes(algorithm, &prk, &msg)?;
        let need = (out_len - okm.len()).min(prev.len());
        okm.extend_from_slice(&prev[..need]);
    }
    Ok(okm)
}

/// Compute RFC 2898 PBKDF2-HMAC.
pub(crate) fn pbkdf2_bytes(
    algorithm: &str,
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    out_len: usize,
) -> Result<Vec<u8>, String> {
    if iterations == 0 {
        return Err("OperationError: PBKDF2 iterations must be > 0".into());
    }
    if iterations > 10_000_000 {
        return Err("OperationError: PBKDF2 iterations exceed safety cap".into());
    }
    const MAX_PBKDF2_BYTES: usize = 1024 * 1024;
    if out_len > MAX_PBKDF2_BYTES {
        return Err("OperationError: PBKDF2 output length exceeds safety cap".into());
    }
    let (hash_len, _) = hash_meta(algorithm)?;
    let blocks = out_len.div_ceil(hash_len);
    const MAX_PBKDF2_TOTAL_WORK: u64 = 10_000_000;
    if (blocks as u64).saturating_mul(iterations as u64) > MAX_PBKDF2_TOTAL_WORK {
        return Err("OperationError: PBKDF2 total work exceeds safety cap".into());
    }
    let mut dk = Vec::with_capacity(out_len);
    for block_idx in 1..=blocks {
        let mut msg = Vec::with_capacity(salt.len() + 4);
        msg.extend_from_slice(salt);
        msg.extend_from_slice(&(block_idx as u32).to_be_bytes());
        let mut u = hmac_bytes(algorithm, password, &msg)?;
        let mut t = u.clone();
        for _ in 1..iterations {
            u = hmac_bytes(algorithm, password, &u)?;
            for (tb, ub) in t.iter_mut().zip(u.iter()) {
                *tb ^= *ub;
            }
        }
        let need = (out_len - dk.len()).min(t.len());
        dk.extend_from_slice(&t[..need]);
    }
    Ok(dk)
}

// --- FIPS 197 AES-128/192/256 + NIST SP 800-38D AES-GCM ---------------------

const AES_SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

struct AesKey {
    round_keys: Vec<[u8; 16]>,
}

impl AesKey {
    fn new(key: &[u8]) -> Result<Self, String> {
        let nk = match key.len() {
            16 => 4,
            24 => 6,
            32 => 8,
            other => {
                return Err(format!(
                    "DataError: AES key length must be 128, 192, or 256 bits (got {} bits)",
                    other * 8
                ));
            }
        };
        let nr = nk + 6;
        let total_words = 4 * (nr + 1);
        let mut w = vec![0u32; total_words];
        for (i, chunk) in key.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];
        let sub_word = |v: u32| -> u32 {
            let b = v.to_be_bytes();
            u32::from_be_bytes([
                AES_SBOX[b[0] as usize],
                AES_SBOX[b[1] as usize],
                AES_SBOX[b[2] as usize],
                AES_SBOX[b[3] as usize],
            ])
        };
        for i in nk..total_words {
            let mut temp = w[i - 1];
            if i % nk == 0 {
                temp = sub_word(temp.rotate_left(8)) ^ ((RCON[i / nk - 1] as u32) << 24);
            } else if nk > 6 && i % nk == 4 {
                temp = sub_word(temp);
            }
            w[i] = w[i - nk] ^ temp;
        }
        let mut round_keys = Vec::with_capacity(nr + 1);
        for r in 0..=nr {
            let mut rk = [0u8; 16];
            for c in 0..4 {
                rk[c * 4..c * 4 + 4].copy_from_slice(&w[r * 4 + c].to_be_bytes());
            }
            round_keys.push(rk);
        }
        Ok(Self { round_keys })
    }

    fn encrypt_block(&self, input: &[u8; 16]) -> [u8; 16] {
        let nr = self.round_keys.len() - 1;
        let mut s = *input;
        for (b, &k) in s.iter_mut().zip(self.round_keys[0].iter()) {
            *b ^= k;
        }
        for round in 1..=nr {
            for b in &mut s {
                *b = AES_SBOX[*b as usize];
            }
            // ShiftRows (column-major layout: index = col * 4 + row)
            let t = s[1];
            s[1] = s[5];
            s[5] = s[9];
            s[9] = s[13];
            s[13] = t;
            s.swap(2, 10);
            s.swap(6, 14);
            let t = s[15];
            s[15] = s[11];
            s[11] = s[7];
            s[7] = s[3];
            s[3] = t;

            if round < nr {
                let xtime = |x: u8| -> u8 { (x << 1) ^ if x & 0x80 != 0 { 0x1b } else { 0 } };
                for c in 0..4 {
                    let i = c * 4;
                    let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
                    let all = a0 ^ a1 ^ a2 ^ a3;
                    s[i] = a0 ^ all ^ xtime(a0 ^ a1);
                    s[i + 1] = a1 ^ all ^ xtime(a1 ^ a2);
                    s[i + 2] = a2 ^ all ^ xtime(a2 ^ a3);
                    s[i + 3] = a3 ^ all ^ xtime(a3 ^ a0);
                }
            }
            for (b, &k) in s.iter_mut().zip(self.round_keys[round].iter()) {
                *b ^= k;
            }
        }
        s
    }
}

fn gf128_mul(x: u128, y: u128) -> u128 {
    let mut z = 0u128;
    let mut v = y;
    for i in 0..128 {
        if (x >> (127 - i)) & 1 != 0 {
            z ^= v;
        }
        let lsb = v & 1;
        v >>= 1;
        if lsb != 0 {
            v ^= 0xe100_0000_0000_0000_0000_0000_0000_0000u128;
        }
    }
    z
}

fn ghash(h: u128, aad: &[u8], data: &[u8]) -> [u8; 16] {
    let mut y = 0u128;
    let mut feed = |slice: &[u8]| {
        for chunk in slice.chunks(16) {
            let mut blk = [0u8; 16];
            blk[..chunk.len()].copy_from_slice(chunk);
            y = gf128_mul(y ^ u128::from_be_bytes(blk), h);
        }
    };
    feed(aad);
    feed(data);
    let len_blk = (((aad.len() as u128) * 8) << 64) | ((data.len() as u128) * 8);
    y = gf128_mul(y ^ len_blk, h);
    y.to_be_bytes()
}

fn gcm_inc32(cb: &mut [u8; 16]) {
    let ctr = u32::from_be_bytes([cb[12], cb[13], cb[14], cb[15]]).wrapping_add(1);
    cb[12..16].copy_from_slice(&ctr.to_be_bytes());
}

fn gcm_j0(h: u128, iv: &[u8]) -> Result<[u8; 16], String> {
    if iv.is_empty() {
        return Err("OperationError: AES-GCM IV must not be empty".into());
    }
    if iv.len() == 12 {
        let mut j0 = [0u8; 16];
        j0[..12].copy_from_slice(iv);
        j0[15] = 1;
        Ok(j0)
    } else {
        Ok(ghash(h, &[], iv))
    }
}

fn gcm_gctr(aes: &AesKey, icb: [u8; 16], input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut cb = icb;
    for chunk in input.chunks(16) {
        let ks = aes.encrypt_block(&cb);
        for (i, &b) in chunk.iter().enumerate() {
            out.push(b ^ ks[i]);
        }
        gcm_inc32(&mut cb);
    }
    out
}

fn validate_gcm_tag_bits(tag_bits: u32) -> Result<usize, String> {
    match tag_bits {
        32 | 64 | 96 | 104 | 112 | 120 | 128 => Ok((tag_bits / 8) as usize),
        other => Err(format!(
            "OperationError: unsupported AES-GCM tagLength {other}"
        )),
    }
}

/// AES-128/192/256-GCM authenticated encryption (returns `ciphertext || tag`).
pub(crate) fn aes_gcm_encrypt(
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    plaintext: &[u8],
    tag_bits: u32,
) -> Result<Vec<u8>, String> {
    let tag_len = validate_gcm_tag_bits(tag_bits)?;
    let aes = AesKey::new(key)?;
    let h = u128::from_be_bytes(aes.encrypt_block(&[0u8; 16]));
    let j0 = gcm_j0(h, iv)?;
    let mut icb = j0;
    gcm_inc32(&mut icb);
    let mut ct = gcm_gctr(&aes, icb, plaintext);
    let s = ghash(h, aad, &ct);
    let tag_full = gcm_gctr(&aes, j0, &s);
    ct.extend_from_slice(&tag_full[..tag_len]);
    Ok(ct)
}

/// AES-128/192/256-GCM authenticated decryption (`ciphertext || tag` -> `plaintext`).
pub(crate) fn aes_gcm_decrypt(
    key: &[u8],
    iv: &[u8],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
    tag_bits: u32,
) -> Result<Vec<u8>, String> {
    let tag_len = validate_gcm_tag_bits(tag_bits)?;
    if ciphertext_and_tag.len() < tag_len {
        return Err("OperationError: AES-GCM ciphertext shorter than authentication tag".into());
    }
    let aes = AesKey::new(key)?;
    let h = u128::from_be_bytes(aes.encrypt_block(&[0u8; 16]));
    let j0 = gcm_j0(h, iv)?;
    let (ct, given_tag) = ciphertext_and_tag.split_at(ciphertext_and_tag.len() - tag_len);
    let s = ghash(h, aad, ct);
    let expected_tag = gcm_gctr(&aes, j0, &s);
    let mut diff = 0u8;
    for (a, b) in given_tag.iter().zip(expected_tag[..tag_len].iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return Err("OperationError: AES-GCM authentication tag verification failed".into());
    }
    let mut icb = j0;
    gcm_inc32(&mut icb);
    Ok(gcm_gctr(&aes, icb, ct))
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xefcd_ab89,
        0x98ba_dcfe,
        0x1032_5476,
        0xc3d2_e1f0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9_eba1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc_u32),
                _ => (b ^ c ^ d, 0xca62_c1d6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
        0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
        0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
        0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
        0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
        0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
        0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
        0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
        0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
        0xc671_78f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha512_core(data: &[u8], iv: [u64; 8]) -> [u64; 8] {
    const K: [u64; 80] = [
        0x428a_2f98_d728_ae22, 0x7137_4491_23ef_65cd, 0xb5c0_fbcf_ec4d_3b2f, 0xe9b5_dba5_8189_dbbc,
        0x3956_c25b_f348_b538, 0x59f1_11f1_b605_d019, 0x923f_82a4_af19_4f9b, 0xab1c_5ed5_da6d_8118,
        0xd807_aa98_a303_0242, 0x1283_5b01_4570_6fbe, 0x2431_85be_4ee4_b28c, 0x550c_7dc3_d5ff_b4e2,
        0x72be_5d74_f27b_896f, 0x80de_b1fe_3b16_96b1, 0x9bdc_06a7_25c7_1235, 0xc19b_f174_cf69_2694,
        0xe49b_69c1_9ef1_4ad2, 0xefbe_4786_384f_25e3, 0x0fc1_9dc6_8b8c_d5b5, 0x240c_a1cc_77ac_9c65,
        0x2de9_2c6f_592b_0275, 0x4a74_84aa_6ea6_e483, 0x5cb0_a9dc_bd41_fbd4, 0x76f9_88da_8311_53b5,
        0x983e_5152_ee66_dfab, 0xa831_c66d_2db4_3210, 0xb003_27c8_98fb_213f, 0xbf59_7fc7_beef_0ee4,
        0xc6e0_0bf3_3da8_8fc2, 0xd5a7_9147_930a_a725, 0x06ca_6351_e003_826f, 0x1429_2967_0a0e_6e70,
        0x27b7_0a85_46d2_2ffc, 0x2e1b_2138_5c26_c926, 0x4d2c_6dfc_5ac4_2aed, 0x5338_0d13_9d95_b3df,
        0x650a_7354_8baf_63de, 0x766a_0abb_3c77_b2a8, 0x81c2_c92e_47ed_aee6, 0x9272_2c85_1482_353b,
        0xa2bf_e8a1_4cf1_0364, 0xa81a_664b_bc42_3001, 0xc24b_8b70_d0f8_9791, 0xc76c_51a3_0654_be30,
        0xd192_e819_d6ef_5218, 0xd699_0624_5565_a910, 0xf40e_3585_5771_202a, 0x106a_a070_32bb_d1b8,
        0x19a4_c116_b8d2_d0c8, 0x1e37_6c08_5141_ab53, 0x2748_774c_df8e_eb99, 0x34b0_bcb5_e19b_48a8,
        0x391c_0cb3_c5c9_5a63, 0x4ed8_aa4a_e341_8acb, 0x5b9c_ca4f_7763_e373, 0x682e_6ff3_d6b2_b8a3,
        0x748f_82ee_5def_b2fc, 0x78a5_636f_4317_2f60, 0x84c8_7814_a1f0_ab72, 0x8cc7_0208_1a64_39ec,
        0x90be_fffa_2363_1e28, 0xa450_6ceb_de82_bde9, 0xbef9_a3f7_b2c6_7915, 0xc671_78f2_e372_532b,
        0xca27_3ece_ea26_619c, 0xd186_b8c7_21c0_c207, 0xeada_7dd6_cde0_eb1e, 0xf57d_4f7f_ee6e_d178,
        0x06f0_67aa_7217_6fba, 0x0a63_7dc5_a2c8_98a6, 0x113f_9804_bef9_0dae, 0x1b71_0b35_131c_471b,
        0x28db_77f5_2304_7d84, 0x32ca_ab7b_40c7_2493, 0x3c9e_be0a_15c9_bebc, 0x431d_67c4_9c10_0d4c,
        0x4cc5_d4be_cb3e_42b6, 0x597f_299c_fc65_7e2a, 0x5fcb_6fab_3ad6_faec, 0x6c44_198c_4a47_5817,
    ];
    let mut h = iv;
    let bit_len = (data.len() as u128).wrapping_mul(8);
    let mut padded = Vec::with_capacity((data.len() + 17).div_ceil(128) * 128);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 128) != 112 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(128) {
        let mut w = [0u64; 80];
        for (i, word) in chunk.chunks_exact(8).enumerate() {
            w[i] = u64::from_be_bytes([
                word[0], word[1], word[2], word[3], word[4], word[5], word[6], word[7],
            ]);
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h
}

fn sha384(data: &[u8]) -> [u8; 48] {
    let h = sha512_core(
        data,
        [
            0xcbbb_9d5d_c105_9ed8,
            0x629a_292a_367c_d507,
            0x9159_015a_3070_dd17,
            0x152f_ecd8_f70e_5939,
            0x6733_2667_ffc0_0b31,
            0x8eb4_4a87_6858_1511,
            0xdb0c_2e0d_64f9_8fa7,
            0x47b5_481d_befa_4fa4,
        ],
    );
    let mut out = [0u8; 48];
    for (i, word) in h.iter().take(6).enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha512(data: &[u8]) -> [u8; 64] {
    let h = sha512_core(
        data,
        [
            0x6a09_e667_f3bc_c908,
            0xbb67_ae85_84ca_a73b,
            0x3c6e_f372_fe94_f82b,
            0xa54f_f53a_5f1d_36f1,
            0x510e_527f_ade6_82d1,
            0x9b05_688c_2b3e_6c1f,
            0x1f83_d9ab_fb41_bd6b,
            0x5be0_cd19_137e_2179,
        ],
    );
    let mut out = [0u8; 64];
    for (i, word) in h.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        aes_gcm_decrypt, aes_gcm_encrypt, bytes_to_hex, digest_hex, hex_to_bytes, hkdf_bytes,
        hmac_bytes, pbkdf2_bytes,
    };

    #[test]
    fn nist_vectors() {
        assert_eq!(
            digest_hex("SHA-1", b"abc").unwrap(),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            digest_hex("SHA-256", b"").unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            digest_hex("SHA-256", b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            digest_hex("SHA-384", b"abc").unwrap(),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
        assert_eq!(
            digest_hex("SHA-512", b"abc").unwrap(),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
        assert!(digest_hex("MD5", b"abc").is_err());
    }

    #[test]
    fn hmac_hkdf_pbkdf2_rfc_vectors() {
        // RFC 4231 Test Case 2 (HMAC-SHA-256)
        assert_eq!(
            bytes_to_hex(&hmac_bytes("SHA-256", b"Jefe", b"what do ya want for nothing?").unwrap()),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        // RFC 5869 Test Case 1 (HKDF-SHA-256)
        let ikm = hex_to_bytes("0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b").unwrap();
        let salt = hex_to_bytes("000102030405060708090a0b0c").unwrap();
        let info = hex_to_bytes("f0f1f2f3f4f5f6f7f8f9").unwrap();
        assert_eq!(
            bytes_to_hex(&hkdf_bytes("SHA-256", &ikm, &salt, &info, 42).unwrap()),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
        // RFC 6070 Test Case 1 (PBKDF2-HMAC-SHA1)
        assert_eq!(
            bytes_to_hex(&pbkdf2_bytes("SHA-1", b"password", b"salt", 1, 20).unwrap()),
            "0c60c80f961f0e71f3a9b524af6012062fe037a6"
        );
    }

    #[test]
    fn aes_gcm_nist_vectors() {
        // NIST SP 800-38D Test Case 2 (AES-128-GCM)
        let k128 = [0u8; 16];
        let iv = [0u8; 12];
        let pt = [0u8; 16];
        let out = aes_gcm_encrypt(&k128, &iv, &[], &pt, 128).unwrap();
        assert_eq!(
            bytes_to_hex(&out),
            "0388dace60b6a392f328c2b971b2fe78ab6e47d42cec13bdf53a67b21257bddf"
        );
        assert_eq!(aes_gcm_decrypt(&k128, &iv, &[], &out, 128).unwrap(), pt);

        // NIST SP 800-38D Test Case 4 (AES-128-GCM with AAD)
        let k4 = hex_to_bytes("feffe9928665731c6d6a8f9467308308").unwrap();
        let iv4 = hex_to_bytes("cafebabefacedbaddecaf888").unwrap();
        let pt4 = hex_to_bytes("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39").unwrap();
        let aad4 = hex_to_bytes("feedfacedeadbeeffeedfacedeadbeefabaddad2").unwrap();
        let out4 = aes_gcm_encrypt(&k4, &iv4, &aad4, &pt4, 128).unwrap();
        assert_eq!(
            bytes_to_hex(&out4),
            "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e0915bc94fbc3221a5db94fae95ae7121a47"
        );
        assert_eq!(aes_gcm_decrypt(&k4, &iv4, &aad4, &out4, 128).unwrap(), pt4);
        let mut tampered = out4.clone();
        tampered[0] ^= 1;
        assert!(aes_gcm_decrypt(&k4, &iv4, &aad4, &tampered, 128).is_err());

        // NIST SP 800-38D Test Case 14 (AES-256-GCM)
        let k256 = [0u8; 32];
        let out256 = aes_gcm_encrypt(&k256, &iv, &[], &pt, 128).unwrap();
        assert_eq!(
            bytes_to_hex(&out256),
            "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919"
        );
        assert_eq!(aes_gcm_decrypt(&k256, &iv, &[], &out256, 128).unwrap(), pt);
    }
}
