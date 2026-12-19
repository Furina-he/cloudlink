//! P15a / P15b desktop-side probe verification, artifact cache, SSH lifecycle, streaming sync, and on-demand snapshot.

pub mod cache;
pub mod lifecycle;
pub mod ssh_snapshot;
pub mod sync;
pub mod verify;

/// Built-in trusted minisign public key (matches `src-tauri/tauri.conf.json` `plugins.updater.pubkey`).
pub const TRUSTED_RELEASE_PUBKEY_B64: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEI1M0EwNEU5NzNGMDBDRjAKUldUd0RQQno2UVE2dFhFTXNyY1FUUjlVWHQ0NjNoRXdHVnhxa1MwRXcwL2c4aFRacGtqMTRleDIK";

/// Default GitHub Releases download base URL for signed probe artifacts.
pub const DEFAULT_RELEASE_BASE_URL: &str = "https://github.com/Furina-he/cloudlink/releases/download";
