//! Minisign manifest verification (`minisign-verify` 0.3) and SHA-256 + ELF arch artifact verification.

use base64::Engine;
use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};

use crate::monitor_contract::{
    PROBE_ARTIFACT_KIND, PROBE_PROTOCOL_VERSION, ProbeArch, ProbeArtifactEntry, ProbeArtifactManifest,
    ProbeErrorCode, is_valid_probe_version, is_valid_sha256_hex, validate_elf_for_arch,
};

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Decodes a minisign public key from:
/// 1) base64-encoded 2-line minisign pubkey (`tauri.conf.json` format),
/// 2) raw 2-line minisign pubkey text, or
/// 3) single-line base64 `RW...` key box.
pub fn decode_pubkey(raw: &str) -> Result<PublicKey, ProbeErrorCode> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProbeErrorCode::SignatureInvalid);
    }
    if trimmed.starts_with("untrusted comment:") {
        return PublicKey::decode(trimmed).map_err(|_| ProbeErrorCode::SignatureInvalid);
    }
    if let Ok(decoded_bytes) = base64::engine::general_purpose::STANDARD.decode(trimmed)
        && let Ok(decoded_text) = String::from_utf8(decoded_bytes)
        && decoded_text.trim_start().starts_with("untrusted comment:")
    {
        return PublicKey::decode(decoded_text.trim()).map_err(|_| ProbeErrorCode::SignatureInvalid);
    }
    PublicKey::from_base64(trimmed).map_err(|_| ProbeErrorCode::SignatureInvalid)
}

/// Decodes a minisign signature from either raw 4-line minisign text or Tauri's base64-wrapped `.sig` text.
pub fn decode_signature(raw: &str) -> Result<Signature, ProbeErrorCode> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProbeErrorCode::SignatureMissing);
    }
    if trimmed.starts_with("untrusted comment:") {
        return Signature::decode(trimmed).map_err(|_| ProbeErrorCode::SignatureInvalid);
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(trimmed)
        .map_err(|_| ProbeErrorCode::SignatureInvalid)?;
    let text = String::from_utf8(decoded).map_err(|_| ProbeErrorCode::SignatureInvalid)?;
    Signature::decode(text.trim()).map_err(|_| ProbeErrorCode::SignatureInvalid)
}

fn trusted_comment_binds_version(trusted_comment: &str, version: &str) -> bool {
    let needle = format!("version:{version}");
    trusted_comment
        .split(['\t', ' '])
        .any(|token| token == needle)
}

/// Verifies the signed `probe-manifest.json` bytes against the trusted minisign public key,
/// checks that the trusted comment binds `version:<manifest.version>`, validates schema/version,
/// and validates every artifact entry.
pub fn verify_signed_manifest(
    manifest_bytes: &[u8],
    signature_raw: &str,
    pubkey_raw: &str,
    expected_version: Option<&str>,
) -> Result<ProbeArtifactManifest, ProbeErrorCode> {
    if signature_raw.trim().is_empty() {
        return Err(ProbeErrorCode::SignatureMissing);
    }
    let pubkey = decode_pubkey(pubkey_raw)?;
    let signature = decode_signature(signature_raw)?;
    // Reject legacy unhashed signatures (`allow_legacy = false`).
    pubkey
        .verify(manifest_bytes, &signature, false)
        .map_err(|_| ProbeErrorCode::SignatureInvalid)?;

    let manifest: ProbeArtifactManifest =
        serde_json::from_slice(manifest_bytes).map_err(|_| ProbeErrorCode::SignatureInvalid)?;

    if manifest.schema_version != 1
        || manifest.product != PROBE_ARTIFACT_KIND
        || manifest.protocol_version != PROBE_PROTOCOL_VERSION
        || !is_valid_probe_version(&manifest.version)
        || manifest.artifacts.is_empty()
    {
        return Err(ProbeErrorCode::SignatureInvalid);
    }

    if !trusted_comment_binds_version(signature.trusted_comment(), &manifest.version) {
        return Err(ProbeErrorCode::VersionMismatch);
    }

    if let Some(expected) = expected_version
        && manifest.version != expected
    {
        return Err(ProbeErrorCode::VersionMismatch);
    }

    for entry in &manifest.artifacts {
        if entry.platform != "linux"
            || entry.filename != entry.arch.expected_filename()
            || !is_valid_sha256_hex(&entry.sha256)
            || entry.size == 0
        {
            return Err(ProbeErrorCode::SignatureInvalid);
        }
    }

    Ok(manifest)
}

pub fn select_artifact<'a>(
    manifest: &'a ProbeArtifactManifest,
    arch: ProbeArch,
) -> Result<&'a ProbeArtifactEntry, ProbeErrorCode> {
    manifest
        .artifacts
        .iter()
        .find(|entry| entry.platform == "linux" && entry.arch == arch)
        .ok_or(ProbeErrorCode::ArchUnsupported)
}

/// Verifies a probe binary's exact byte length, SHA-256 digest, and ELF64 target architecture header.
pub fn verify_artifact_bytes(
    bytes: &[u8],
    entry: &ProbeArtifactEntry,
    expected_arch: ProbeArch,
) -> Result<(), ProbeErrorCode> {
    if entry.arch != expected_arch || entry.filename != expected_arch.expected_filename() {
        return Err(ProbeErrorCode::ArchMismatch);
    }
    if bytes.len() as u64 != entry.size {
        return Err(ProbeErrorCode::ArtifactChecksumMismatch);
    }
    if sha256_hex(bytes) != entry.sha256 {
        return Err(ProbeErrorCode::ArtifactChecksumMismatch);
    }
    if !validate_elf_for_arch(bytes, expected_arch) {
        return Err(ProbeErrorCode::ArchMismatch);
    }
    Ok(())
}

/// Test-only RFC 7693 BLAKE2b-512 + Ed25519 minisign signer so tests verify real cryptographic paths
/// without adding extra signing dependencies.
#[cfg(any(test, feature = "testkit"))]
pub mod test_signer {
    use base64::Engine;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    const IV: [u64; 8] = [
        0x6a09e667f3bcc908,
        0xbb67ae8584caa73b,
        0x3c6ef372fe94f82b,
        0xa54ff53a5f1d36f1,
        0x510e527fade682d1,
        0x9b05688c2b3e6c1f,
        0x1f83d9abfb41bd6b,
        0x5be0cd19137e2179,
    ];

    const SIGMA: [[usize; 16]; 12] = [
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
        [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
        [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
        [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
        [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
        [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
        [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
        [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
        [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    ];

    fn g(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, x: u64, y: u64) {
        v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
        v[d] = (v[d] ^ v[a]).rotate_right(32);
        v[c] = v[c].wrapping_add(v[d]);
        v[b] = (v[b] ^ v[c]).rotate_right(24);
        v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
        v[d] = (v[d] ^ v[a]).rotate_right(16);
        v[c] = v[c].wrapping_add(v[d]);
        v[b] = (v[b] ^ v[c]).rotate_right(63);
    }

    fn compress(h: &mut [u64; 8], block: &[u8; 128], t: u128, last: bool) {
        let mut m = [0u64; 16];
        for (i, slot) in m.iter_mut().enumerate() {
            *slot = u64::from_le_bytes(block[i * 8..(i + 1) * 8].try_into().unwrap());
        }
        let mut v = [0u64; 16];
        v[..8].copy_from_slice(h);
        v[8..].copy_from_slice(&IV);
        v[12] ^= t as u64;
        v[13] ^= (t >> 64) as u64;
        if last {
            v[14] = !v[14];
        }
        for s in SIGMA {
            g(&mut v, 0, 4, 8, 12, m[s[0]], m[s[1]]);
            g(&mut v, 1, 5, 9, 13, m[s[2]], m[s[3]]);
            g(&mut v, 2, 6, 10, 14, m[s[4]], m[s[5]]);
            g(&mut v, 3, 7, 11, 15, m[s[6]], m[s[7]]);
            g(&mut v, 0, 5, 10, 15, m[s[8]], m[s[9]]);
            g(&mut v, 1, 6, 11, 12, m[s[10]], m[s[11]]);
            g(&mut v, 2, 7, 8, 13, m[s[12]], m[s[13]]);
            g(&mut v, 3, 4, 9, 14, m[s[14]], m[s[15]]);
        }
        for i in 0..8 {
            h[i] ^= v[i] ^ v[i + 8];
        }
    }

    pub fn blake2b_512(data: &[u8]) -> [u8; 64] {
        let mut h = IV;
        h[0] ^= 0x0101_0000 ^ 64;
        let mut offset = 0usize;
        while data.len().saturating_sub(offset) > 128 {
            let block: &[u8; 128] = data[offset..offset + 128].try_into().unwrap();
            offset += 128;
            compress(&mut h, block, offset as u128, false);
        }
        let mut last_block = [0u8; 128];
        let rem = &data[offset..];
        last_block[..rem.len()].copy_from_slice(rem);
        compress(&mut h, &last_block, data.len() as u128, true);
        let mut out = [0u8; 64];
        for (i, word) in h.iter().enumerate() {
            out[i * 8..(i + 1) * 8].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    pub struct EphemeralMinisignKey {
        keypair: Ed25519KeyPair,
        key_id: [u8; 8],
    }

    impl EphemeralMinisignKey {
        pub fn from_seed(seed: [u8; 32], key_id: [u8; 8]) -> Self {
            let keypair = Ed25519KeyPair::from_seed_unchecked(&seed).expect("ed25519 seed");
            Self { keypair, key_id }
        }

        pub fn public_key_b64_wrapped(&self) -> String {
            let mut raw = Vec::with_capacity(42);
            raw.extend_from_slice(b"Ed");
            raw.extend_from_slice(&self.key_id);
            raw.extend_from_slice(self.keypair.public_key().as_ref());
            let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
            let text = format!("untrusted comment: minisign test public key\n{b64}\n");
            base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
        }

        pub fn sign_prehashed_b64_wrapped(&self, data: &[u8], trusted_comment: &str) -> String {
            let digest = blake2b_512(data);
            let sig = self.keypair.sign(&digest);
            let mut box_bytes = Vec::with_capacity(74);
            box_bytes.extend_from_slice(b"ED");
            box_bytes.extend_from_slice(&self.key_id);
            box_bytes.extend_from_slice(sig.as_ref());

            let mut global_msg = Vec::with_capacity(64 + trusted_comment.len());
            global_msg.extend_from_slice(sig.as_ref());
            global_msg.extend_from_slice(trusted_comment.as_bytes());
            let global_sig = self.keypair.sign(&global_msg);

            let sig_b64 = base64::engine::general_purpose::STANDARD.encode(&box_bytes);
            let global_b64 = base64::engine::general_purpose::STANDARD.encode(global_sig.as_ref());
            let text = format!(
                "untrusted comment: signature from test key\n{sig_b64}\ntrusted comment: {trusted_comment}\n{global_b64}\n"
            );
            base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
        }
    }

    pub fn fake_elf(arch: crate::monitor_contract::ProbeArch, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0u8; 64 + payload.len()];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2; // 64-bit
        bytes[5] = 1; // little-endian
        bytes[18..20].copy_from_slice(&arch.elf_machine().to_le_bytes());
        bytes[64..].copy_from_slice(payload);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::test_signer::{EphemeralMinisignKey, fake_elf};
    use super::*;
    use crate::monitor::TRUSTED_RELEASE_PUBKEY_B64;

    fn sample_manifest(version: &str, x64: &[u8], arm64: &[u8]) -> Vec<u8> {
        let manifest = ProbeArtifactManifest {
            schema_version: 1,
            product: PROBE_ARTIFACT_KIND.to_string(),
            version: version.to_string(),
            protocol_version: PROBE_PROTOCOL_VERSION,
            built_at: "2026-12-19T00:00:00Z".to_string(),
            artifacts: vec![
                ProbeArtifactEntry {
                    platform: "linux".to_string(),
                    arch: ProbeArch::X86_64,
                    filename: ProbeArch::X86_64.expected_filename().to_string(),
                    sha256: sha256_hex(x64),
                    size: x64.len() as u64,
                },
                ProbeArtifactEntry {
                    platform: "linux".to_string(),
                    arch: ProbeArch::Arm64,
                    filename: ProbeArch::Arm64.expected_filename().to_string(),
                    sha256: sha256_hex(arm64),
                    size: arm64.len() as u64,
                },
            ],
        };
        serde_json::to_vec_pretty(&manifest).expect("manifest json")
    }

    #[test]
    fn built_in_release_pubkey_decodes_cleanly() {
        assert!(decode_pubkey(TRUSTED_RELEASE_PUBKEY_B64).is_ok());
    }

    #[test]
    fn verifies_signed_manifest_and_rejects_tampering_wrong_key_version_arch() {
        let signer = EphemeralMinisignKey::from_seed([7u8; 32], *b"TESTKEY1");
        let other = EphemeralMinisignKey::from_seed([9u8; 32], *b"TESTKEY2");
        let x64 = fake_elf(ProbeArch::X86_64, b"probe-x64-v0.9.0");
        let arm64 = fake_elf(ProbeArch::Arm64, b"probe-arm64-v0.9.0");
        let manifest_bytes = sample_manifest("0.9.0", &x64, &arm64);
        let pubkey = signer.public_key_b64_wrapped();
        let sig = signer.sign_prehashed_b64_wrapped(&manifest_bytes, "timestamp:1\tversion:0.9.0");

        let verified = verify_signed_manifest(&manifest_bytes, &sig, &pubkey, Some("0.9.0")).expect("valid");
        let x64_entry = select_artifact(&verified, ProbeArch::X86_64).expect("x64 entry");
        verify_artifact_bytes(&x64, x64_entry, ProbeArch::X86_64).expect("x64 bytes");
        let arm_entry = select_artifact(&verified, ProbeArch::Arm64).expect("arm entry");
        verify_artifact_bytes(&arm64, arm_entry, ProbeArch::Arm64).expect("arm bytes");

        // Missing signature
        assert_eq!(
            verify_signed_manifest(&manifest_bytes, "", &pubkey, Some("0.9.0")),
            Err(ProbeErrorCode::SignatureMissing)
        );
        // Wrong public key
        assert_eq!(
            verify_signed_manifest(&manifest_bytes, &sig, &other.public_key_b64_wrapped(), Some("0.9.0")),
            Err(ProbeErrorCode::SignatureInvalid)
        );
        // Tampered manifest
        let mut tampered = manifest_bytes.clone();
        tampered.push(b' ');
        assert_eq!(
            verify_signed_manifest(&tampered, &sig, &pubkey, Some("0.9.0")),
            Err(ProbeErrorCode::SignatureInvalid)
        );
        // Version mismatch in expected version
        assert_eq!(
            verify_signed_manifest(&manifest_bytes, &sig, &pubkey, Some("0.9.1")),
            Err(ProbeErrorCode::VersionMismatch)
        );
        // Version mismatch in trusted comment
        let wrong_comment_sig = signer.sign_prehashed_b64_wrapped(&manifest_bytes, "timestamp:1\tversion:0.8.0");
        assert_eq!(
            verify_signed_manifest(&manifest_bytes, &wrong_comment_sig, &pubkey, Some("0.9.0")),
            Err(ProbeErrorCode::VersionMismatch)
        );
        // Corrupted binary bytes
        let mut bad_x64 = x64.clone();
        bad_x64[64] ^= 0xff;
        assert_eq!(
            verify_artifact_bytes(&bad_x64, x64_entry, ProbeArch::X86_64),
            Err(ProbeErrorCode::ArtifactChecksumMismatch)
        );
        // Mis-packaged wrong ELF arch even with matching checksum
        let bad_arch_manifest_bytes = sample_manifest("0.9.0", &arm64, &arm64);
        let bad_arch_sig =
            signer.sign_prehashed_b64_wrapped(&bad_arch_manifest_bytes, "timestamp:1\tversion:0.9.0");
        let bad_arch_manifest =
            verify_signed_manifest(&bad_arch_manifest_bytes, &bad_arch_sig, &pubkey, Some("0.9.0")).unwrap();
        let bad_entry = select_artifact(&bad_arch_manifest, ProbeArch::X86_64).unwrap();
        assert_eq!(
            verify_artifact_bytes(&arm64, bad_entry, ProbeArch::X86_64),
            Err(ProbeErrorCode::ArchMismatch)
        );
    }
}
