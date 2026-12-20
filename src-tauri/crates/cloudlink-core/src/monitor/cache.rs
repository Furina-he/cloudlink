//! Verified desktop probe artifact cache (`~/.cloudlink/probe-cache/`).
//! Re-verifies manifest signature, SHA-256, byte size, and ELF arch on every cache reuse.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::verify::{select_artifact, verify_artifact_bytes, verify_signed_manifest};
use super::{DEFAULT_RELEASE_BASE_URL, TRUSTED_RELEASE_PUBKEY_B64};
use crate::fsx;
use crate::monitor_contract::{
    PROBE_MANAGED_BY, ProbeArch, ProbeArtifactEntry, ProbeArtifactManifest, ProbeErrorCode,
    is_valid_probe_version,
};
use crate::paths;

const CACHE_MARKER_KIND: &str = "probe-cache";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheMarker {
    managed_by: String,
    kind: String,
    version: String,
    arch: ProbeArch,
    filename: String,
    sha256: String,
}

#[derive(Debug, Clone)]
pub struct VerifiedArtifact {
    pub manifest: ProbeArtifactManifest,
    pub signature_raw: String,
    pub entry: ProbeArtifactEntry,
    pub binary_bytes: Vec<u8>,
    pub cache_path: PathBuf,
}

pub trait ProbeArtifactSource: Send + Sync {
    fn fetch_manifest(&self, version: &str) -> Result<(Vec<u8>, String), ProbeErrorCode>;
    fn fetch_binary(&self, version: &str, filename: &str) -> Result<Vec<u8>, ProbeErrorCode>;
    /// Returns true when the source reads local bundled installer resources rather than remote HTTPS.
    /// Bundled sources are always verified directly so missing or tampered installer files are never masked by cache.
    fn is_local_bundled(&self) -> bool {
        false
    }
}

/// Downloads signed manifests and probe binaries over HTTPS from GitHub Releases.
/// Blocked under `cfg!(test)` so unit tests never touch the network.
pub struct HttpReleaseArtifactSource {
    base_url: String,
}

impl HttpReleaseArtifactSource {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
        }
    }
}

impl Default for HttpReleaseArtifactSource {
    fn default() -> Self {
        Self::new(DEFAULT_RELEASE_BASE_URL)
    }
}

impl ProbeArtifactSource for HttpReleaseArtifactSource {
    fn fetch_manifest(&self, version: &str) -> Result<(Vec<u8>, String), ProbeErrorCode> {
        if cfg!(test) {
            return Err(ProbeErrorCode::ManifestFetchFailed);
        }
        if !is_valid_probe_version(version) {
            return Err(ProbeErrorCode::VersionMismatch);
        }
        let manifest_url = format!("{}/v{version}/probe-manifest.json", self.base_url);
        let sig_url = format!("{}/v{version}/probe-manifest.json.sig", self.base_url);
        let manifest = http_get_bytes(&manifest_url)?;
        let sig_bytes = http_get_bytes(&sig_url).map_err(|_| ProbeErrorCode::SignatureMissing)?;
        let sig = String::from_utf8(sig_bytes).map_err(|_| ProbeErrorCode::SignatureInvalid)?;
        Ok((manifest, sig))
    }

    fn fetch_binary(&self, version: &str, filename: &str) -> Result<Vec<u8>, ProbeErrorCode> {
        if cfg!(test) {
            return Err(ProbeErrorCode::ManifestFetchFailed);
        }
        if !is_valid_probe_version(version) || filename.contains(['/', '\\']) {
            return Err(ProbeErrorCode::VersionMismatch);
        }
        let url = format!("{}/v{version}/{filename}", self.base_url);
        http_get_bytes(&url)
    }
}

fn http_get_bytes(url: &str) -> Result<Vec<u8>, ProbeErrorCode> {
    let url = url.to_string();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| ProbeErrorCode::Internal)?;
    rt.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .map_err(|_| ProbeErrorCode::ManifestFetchFailed)?;
        let resp = client
            .get(&url)
            .send()
            .await
            .map_err(|_| ProbeErrorCode::ManifestFetchFailed)?;
        if !resp.status().is_success() {
            return Err(ProbeErrorCode::ManifestFetchFailed);
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|_| ProbeErrorCode::ManifestFetchFailed)?;
        Ok(bytes.to_vec())
    })
}

/// Reads signed probe manifests and binaries from a local directory (bundled installer resources, tests, and Linux CI E2E).
pub struct LocalDirArtifactSource {
    dir: PathBuf,
}

impl LocalDirArtifactSource {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn read_plain_file(path: &Path, missing_code: ProbeErrorCode) -> Result<Vec<u8>, ProbeErrorCode> {
        let meta = fs::symlink_metadata(path).map_err(|_| missing_code)?;
        if !meta.is_file() || fsx::is_link(&meta) {
            return Err(missing_code);
        }
        let bytes = fs::read(path).map_err(|_| missing_code)?;
        if bytes.is_empty() {
            return Err(missing_code);
        }
        Ok(bytes)
    }

    fn check_dir(&self) -> Result<(), ProbeErrorCode> {
        let meta = fs::symlink_metadata(&self.dir).map_err(|_| ProbeErrorCode::ManifestFetchFailed)?;
        if !meta.is_dir() || fsx::is_link(&meta) {
            return Err(ProbeErrorCode::ManifestFetchFailed);
        }
        Ok(())
    }
}

impl ProbeArtifactSource for LocalDirArtifactSource {
    fn fetch_manifest(&self, _version: &str) -> Result<(Vec<u8>, String), ProbeErrorCode> {
        self.check_dir()?;
        let manifest_path = self.dir.join("probe-manifest.json");
        let sig_path = self.dir.join("probe-manifest.json.sig");
        let manifest = Self::read_plain_file(&manifest_path, ProbeErrorCode::ManifestFetchFailed)?;
        let sig_bytes = Self::read_plain_file(&sig_path, ProbeErrorCode::SignatureMissing)?;
        let sig = String::from_utf8(sig_bytes).map_err(|_| ProbeErrorCode::SignatureInvalid)?;
        if sig.trim().is_empty() {
            return Err(ProbeErrorCode::SignatureMissing);
        }
        Ok((manifest, sig))
    }

    fn fetch_binary(&self, _version: &str, filename: &str) -> Result<Vec<u8>, ProbeErrorCode> {
        self.check_dir()?;
        if filename.contains(['/', '\\']) || filename.contains("..") {
            return Err(ProbeErrorCode::ArchMismatch);
        }
        Self::read_plain_file(&self.dir.join(filename), ProbeErrorCode::ManifestFetchFailed)
    }

    fn is_local_bundled(&self) -> bool {
        true
    }
}

pub struct ProbeArtifactCache {
    root: PathBuf,
    pubkey: String,
}

impl ProbeArtifactCache {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            pubkey: TRUSTED_RELEASE_PUBKEY_B64.to_string(),
        }
    }

    pub fn with_pubkey(root: PathBuf, pubkey: impl Into<String>) -> Self {
        Self {
            root,
            pubkey: pubkey.into(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn entry_dir(&self, version: &str, arch: ProbeArch) -> Result<PathBuf, ProbeErrorCode> {
        if !is_valid_probe_version(version) {
            return Err(ProbeErrorCode::VersionMismatch);
        }
        Ok(self.root.join(version).join(arch.as_str()))
    }

    fn check_plain_file(path: &Path) -> Result<bool, ProbeErrorCode> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() && !fsx::is_link(&meta) => Ok(true),
            Ok(_) => Err(ProbeErrorCode::CacheCorrupted),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(ProbeErrorCode::CacheCorrupted),
        }
    }

    /// Loads and re-verifies a cached artifact.
    /// Returns `Ok(None)` if not cached yet, `Err(CacheCorrupted)` if any cached file was modified or symlinked.
    pub fn load_verified_cached(
        &self,
        version: &str,
        arch: ProbeArch,
    ) -> Result<Option<VerifiedArtifact>, ProbeErrorCode> {
        paths::validate_directory(&self.root).map_err(|_| ProbeErrorCode::CacheCorrupted)?;
        let dir = self.entry_dir(version, arch)?;
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() && !fsx::is_link(&meta) => {}
            Ok(_) => return Err(ProbeErrorCode::CacheCorrupted),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(ProbeErrorCode::CacheCorrupted),
        }

        let marker_path = dir.join(".cloudlink.json");
        let manifest_path = dir.join("probe-manifest.json");
        let sig_path = dir.join("probe-manifest.json.sig");
        let bin_path = dir.join(arch.expected_filename());

        for p in [&marker_path, &manifest_path, &sig_path, &bin_path] {
            if !Self::check_plain_file(p)? {
                return Err(ProbeErrorCode::CacheCorrupted);
            }
        }

        let marker_bytes = fs::read(&marker_path).map_err(|_| ProbeErrorCode::CacheCorrupted)?;
        let marker: CacheMarker =
            serde_json::from_slice(&marker_bytes).map_err(|_| ProbeErrorCode::CacheCorrupted)?;
        if marker.managed_by != PROBE_MANAGED_BY
            || marker.kind != CACHE_MARKER_KIND
            || marker.version != version
            || marker.arch != arch
            || marker.filename != arch.expected_filename()
        {
            return Err(ProbeErrorCode::CacheCorrupted);
        }

        let manifest_bytes = fs::read(&manifest_path).map_err(|_| ProbeErrorCode::CacheCorrupted)?;
        let sig_raw = fs::read_to_string(&sig_path).map_err(|_| ProbeErrorCode::CacheCorrupted)?;
        let manifest = verify_signed_manifest(&manifest_bytes, &sig_raw, &self.pubkey, Some(version))
            .map_err(|_| ProbeErrorCode::CacheCorrupted)?;
        let entry = select_artifact(&manifest, arch)
            .map_err(|_| ProbeErrorCode::CacheCorrupted)?
            .clone();
        if entry.sha256 != marker.sha256 {
            return Err(ProbeErrorCode::CacheCorrupted);
        }

        let binary_bytes = fs::read(&bin_path).map_err(|_| ProbeErrorCode::CacheCorrupted)?;
        verify_artifact_bytes(&binary_bytes, &entry, arch).map_err(|_| ProbeErrorCode::CacheCorrupted)?;

        Ok(Some(VerifiedArtifact {
            manifest,
            signature_raw: sig_raw,
            entry,
            binary_bytes,
            cache_path: bin_path,
        }))
    }

    fn purge_corrupt_entry_dir(&self, dir: &Path) {
        if let Ok(meta) = fs::symlink_metadata(dir)
            && meta.is_dir()
            && !fsx::is_link(&meta)
            && dir.join(".cloudlink.json").is_file()
        {
            let _ = fs::remove_dir_all(dir);
        }
    }

    /// Returns a verified artifact from cache (re-verifying on reuse), or downloads, verifies,
    /// and atomically caches it from `source`. Never caches or returns unverified bytes.
    /// When `source` is a local bundled installer directory (`is_local_bundled() == true`),
    /// always verifies the bundled manifest, signature, and binary first so missing or corrupted
    /// installer resources cannot be masked by an earlier valid cache entry.
    pub fn resolve_verified(
        &self,
        source: &dyn ProbeArtifactSource,
        version: &str,
        arch: ProbeArch,
        recover_corrupted_cache: bool,
    ) -> Result<VerifiedArtifact, ProbeErrorCode> {
        let dir = self.entry_dir(version, arch)?;
        if !source.is_local_bundled() {
            match self.load_verified_cached(version, arch) {
                Ok(Some(cached)) => return Ok(cached),
                Ok(None) => {}
                Err(ProbeErrorCode::CacheCorrupted) if recover_corrupted_cache => {
                    self.purge_corrupt_entry_dir(&dir);
                }
                Err(err) => return Err(err),
            }
        } else if let Err(ProbeErrorCode::CacheCorrupted) = self.load_verified_cached(version, arch)
            && recover_corrupted_cache
        {
            self.purge_corrupt_entry_dir(&dir);
        }

        let (manifest_bytes, sig_raw) = source.fetch_manifest(version)?;
        let manifest = verify_signed_manifest(&manifest_bytes, &sig_raw, &self.pubkey, Some(version))?;
        let entry = select_artifact(&manifest, arch)?.clone();
        let binary_bytes = source.fetch_binary(version, &entry.filename)?;
        verify_artifact_bytes(&binary_bytes, &entry, arch)?;

        paths::validate_directory(&self.root).map_err(|_| ProbeErrorCode::Internal)?;
        fs::create_dir_all(&dir).map_err(|_| ProbeErrorCode::Internal)?;
        let marker = CacheMarker {
            managed_by: PROBE_MANAGED_BY.to_string(),
            kind: CACHE_MARKER_KIND.to_string(),
            version: manifest.version.clone(),
            arch,
            filename: entry.filename.clone(),
            sha256: entry.sha256.clone(),
        };
        let marker_json = serde_json::to_vec_pretty(&marker).map_err(|_| ProbeErrorCode::Internal)?;
        let bin_path = dir.join(&entry.filename);

        fsx::write_atomic(&dir.join("probe-manifest.json"), &manifest_bytes)
            .map_err(|_| ProbeErrorCode::Internal)?;
        fsx::write_atomic(&dir.join("probe-manifest.json.sig"), sig_raw.as_bytes())
            .map_err(|_| ProbeErrorCode::Internal)?;
        fsx::write_atomic(&bin_path, &binary_bytes).map_err(|_| ProbeErrorCode::Internal)?;
        fsx::write_atomic(&dir.join(".cloudlink.json"), &marker_json)
            .map_err(|_| ProbeErrorCode::Internal)?;

        Ok(VerifiedArtifact {
            manifest,
            signature_raw: sig_raw,
            entry,
            binary_bytes,
            cache_path: bin_path,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::monitor::verify::sha256_hex;
    use crate::monitor::verify::test_signer::{EphemeralMinisignKey, fake_elf};
    use crate::monitor_contract::{PROBE_ARTIFACT_KIND, PROBE_PROTOCOL_VERSION};

    struct CountingSource {
        inner: LocalDirArtifactSource,
        fetches: AtomicUsize,
    }

    impl ProbeArtifactSource for CountingSource {
        fn fetch_manifest(&self, version: &str) -> Result<(Vec<u8>, String), ProbeErrorCode> {
            self.fetches.fetch_add(1, Ordering::SeqCst);
            self.inner.fetch_manifest(version)
        }
        fn fetch_binary(&self, version: &str, filename: &str) -> Result<Vec<u8>, ProbeErrorCode> {
            self.inner.fetch_binary(version, filename)
        }
    }

    #[test]
    fn caches_verified_artifact_reuses_and_detects_cache_corruption() {
        let src_dir = tempfile::tempdir().expect("src dir");
        let cache_dir = tempfile::tempdir().expect("cache dir");
        let signer = EphemeralMinisignKey::from_seed([3u8; 32], *b"CACHEKEY");
        let x64 = fake_elf(ProbeArch::X86_64, b"cached-probe-x64");
        let manifest = ProbeArtifactManifest {
            schema_version: 1,
            product: PROBE_ARTIFACT_KIND.to_string(),
            version: "0.9.0".to_string(),
            protocol_version: PROBE_PROTOCOL_VERSION,
            built_at: "2026-12-19T00:00:00Z".to_string(),
            artifacts: vec![ProbeArtifactEntry {
                platform: "linux".to_string(),
                arch: ProbeArch::X86_64,
                filename: ProbeArch::X86_64.expected_filename().to_string(),
                sha256: sha256_hex(&x64),
                size: x64.len() as u64,
            }],
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        let sig = signer.sign_prehashed_b64_wrapped(&manifest_bytes, "timestamp:1\tversion:0.9.0");
        fs::write(src_dir.path().join("probe-manifest.json"), &manifest_bytes).unwrap();
        fs::write(src_dir.path().join("probe-manifest.json.sig"), &sig).unwrap();
        fs::write(src_dir.path().join(ProbeArch::X86_64.expected_filename()), &x64).unwrap();

        let source = CountingSource {
            inner: LocalDirArtifactSource::new(src_dir.path()),
            fetches: AtomicUsize::new(0),
        };
        let cache = ProbeArtifactCache::with_pubkey(
            cache_dir.path().join("probe-cache"),
            signer.public_key_b64_wrapped(),
        );

        let first = cache.resolve_verified(&source, "0.9.0", ProbeArch::X86_64, false).expect("first");
        assert_eq!(source.fetches.load(Ordering::SeqCst), 1);
        assert_eq!(first.binary_bytes, x64);

        // Reuse hits cache without hitting source again.
        let second = cache.resolve_verified(&source, "0.9.0", ProbeArch::X86_64, false).expect("reuse");
        assert_eq!(source.fetches.load(Ordering::SeqCst), 1);
        assert_eq!(second.binary_bytes, x64);

        // Corrupt the cached binary -> strict check detects CacheCorrupted.
        let mut corrupted = x64.clone();
        corrupted[64] ^= 0xaa;
        fs::write(&first.cache_path, &corrupted).unwrap();
        assert_eq!(
            cache.load_verified_cached("0.9.0", ProbeArch::X86_64).unwrap_err(),
            ProbeErrorCode::CacheCorrupted
        );
        assert_eq!(
            cache.resolve_verified(&source, "0.9.0", ProbeArch::X86_64, false).unwrap_err(),
            ProbeErrorCode::CacheCorrupted
        );

        // With recovery enabled, corrupted cache is purged and re-fetched cleanly.
        let recovered = cache
            .resolve_verified(&source, "0.9.0", ProbeArch::X86_64, true)
            .expect("recover");
        assert_eq!(source.fetches.load(Ordering::SeqCst), 2);
        assert_eq!(recovered.binary_bytes, x64);
    }

    #[test]
    fn local_dir_source_rejects_missing_empty_and_mismatched_bundled_files() {
        let src_dir = tempfile::tempdir().expect("src dir");
        let cache_dir = tempfile::tempdir().expect("cache dir");
        let signer = EphemeralMinisignKey::from_seed([7u8; 32], *b"BUNDLKEY");
        let x64 = fake_elf(ProbeArch::X86_64, b"bundled-x64");
        let arm64 = fake_elf(ProbeArch::Arm64, b"bundled-arm64");
        let manifest = ProbeArtifactManifest {
            schema_version: 1,
            product: PROBE_ARTIFACT_KIND.to_string(),
            version: "0.10.0".to_string(),
            protocol_version: PROBE_PROTOCOL_VERSION,
            built_at: "2026-12-20T00:00:00Z".to_string(),
            artifacts: vec![
                ProbeArtifactEntry {
                    platform: "linux".to_string(),
                    arch: ProbeArch::X86_64,
                    filename: ProbeArch::X86_64.expected_filename().to_string(),
                    sha256: sha256_hex(&x64),
                    size: x64.len() as u64,
                },
                ProbeArtifactEntry {
                    platform: "linux".to_string(),
                    arch: ProbeArch::Arm64,
                    filename: ProbeArch::Arm64.expected_filename().to_string(),
                    sha256: sha256_hex(&arm64),
                    size: arm64.len() as u64,
                },
            ],
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
        let sig = signer.sign_prehashed_b64_wrapped(&manifest_bytes, "timestamp:1\tversion:0.10.0");

        let source = LocalDirArtifactSource::new(src_dir.path());
        let cache = ProbeArtifactCache::with_pubkey(
            cache_dir.path().join("probe-cache"),
            signer.public_key_b64_wrapped(),
        );

        // 1. Missing manifest -> ManifestFetchFailed
        assert_eq!(
            cache.resolve_verified(&source, "0.10.0", ProbeArch::X86_64, true).unwrap_err(),
            ProbeErrorCode::ManifestFetchFailed
        );

        // 2. Empty placeholder files -> ManifestFetchFailed / SignatureMissing
        fs::write(src_dir.path().join("probe-manifest.json"), b"").unwrap();
        fs::write(src_dir.path().join("probe-manifest.json.sig"), b"").unwrap();
        assert_eq!(
            cache.resolve_verified(&source, "0.10.0", ProbeArch::X86_64, true).unwrap_err(),
            ProbeErrorCode::ManifestFetchFailed
        );

        fs::write(src_dir.path().join("probe-manifest.json"), &manifest_bytes).unwrap();
        assert_eq!(
            cache.resolve_verified(&source, "0.10.0", ProbeArch::X86_64, true).unwrap_err(),
            ProbeErrorCode::SignatureMissing
        );

        // 3. Valid manifest + sig, missing binary -> ManifestFetchFailed
        fs::write(src_dir.path().join("probe-manifest.json.sig"), &sig).unwrap();
        assert_eq!(
            cache.resolve_verified(&source, "0.10.0", ProbeArch::Arm64, true).unwrap_err(),
            ProbeErrorCode::ManifestFetchFailed
        );

        // 4. Write both binaries -> both x86_64 and arm64 verify cleanly from bundled local dir
        fs::write(src_dir.path().join(ProbeArch::X86_64.expected_filename()), &x64).unwrap();
        fs::write(src_dir.path().join(ProbeArch::Arm64.expected_filename()), &arm64).unwrap();
        assert_eq!(
            cache.resolve_verified(&source, "0.10.0", ProbeArch::X86_64, true).unwrap().binary_bytes,
            x64
        );
        assert_eq!(
            cache.resolve_verified(&source, "0.10.0", ProbeArch::Arm64, true).unwrap().binary_bytes,
            arm64
        );

        // 5. Wrong version -> VersionMismatch
        assert_eq!(
            cache.resolve_verified(&source, "0.11.0", ProbeArch::X86_64, true).unwrap_err(),
            ProbeErrorCode::VersionMismatch
        );

        // 6. Tampered binary (with empty cache) -> ArtifactChecksumMismatch
        let fresh_cache = ProbeArtifactCache::with_pubkey(
            cache_dir.path().join("probe-cache-2"),
            signer.public_key_b64_wrapped(),
        );
        let mut bad_arm = arm64.clone();
        bad_arm[32] ^= 0xff;
        fs::write(src_dir.path().join(ProbeArch::Arm64.expected_filename()), &bad_arm).unwrap();
        assert_eq!(
            fresh_cache.resolve_verified(&source, "0.10.0", ProbeArch::Arm64, true).unwrap_err(),
            ProbeErrorCode::ArtifactChecksumMismatch
        );

        // 7. P16 review #12: Existing valid cache MUST NOT mask corrupted or missing bundled binary
        let mut bad_x64 = x64.clone();
        bad_x64[32] ^= 0xaa;
        fs::write(src_dir.path().join(ProbeArch::X86_64.expected_filename()), &bad_x64).unwrap();
        assert_eq!(
            cache.resolve_verified(&source, "0.10.0", ProbeArch::X86_64, true).unwrap_err(),
            ProbeErrorCode::ArtifactChecksumMismatch
        );
        fs::remove_file(src_dir.path().join(ProbeArch::X86_64.expected_filename())).unwrap();
        assert_eq!(
            cache.resolve_verified(&source, "0.10.0", ProbeArch::X86_64, true).unwrap_err(),
            ProbeErrorCode::ManifestFetchFailed
        );
    }
}
