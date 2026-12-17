//! CloudLink 自托管无头服务端（`cloudlink-hub`，PRD P13a–b、§8.8.5）：
//! 单一二进制复用 `cloudlink-core` 与 `guard-rules`，内嵌 SQLite（WAL）、OAuth 2.1 + RFC 9728、
//! Streamable HTTP `/mcp`、可选原生 TLS / ACME HTTP-01 / `cloudflared` 隧道、
//! 双向认证桌面反向挂载 `wss://`、离机 SSH 与四大云平台官方 REST 适配器。

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use cloudlink_core::hub::server::{HubServerConfig, start_hub_server};
use cloudlink_core::model::remote::RemoteTunnelMode;
use cloudlink_core::paths::Paths;
use cloudlink_core::remote::tunnel::{SystemTunnelRuntime, TunnelRuntime};

struct CliOptions {
    listen: String,
    data_dir: PathBuf,
    hub_id: String,
    public_url: Option<String>,
    pairing_secret: String,
    tls_cert: Option<PathBuf>,
    tls_key: Option<PathBuf>,
    acme_webroot: Option<PathBuf>,
    tunnel_mode: Option<RemoteTunnelMode>,
    tunnel_token: Option<String>,
    allow_unauth_init: bool,
    known_hosts: Option<PathBuf>,
}

fn print_usage() {
    eprintln!(
        "cloudlink-hub {} — CloudLink self-hosted headless Hub\n\
         \n\
         OPTIONS (or matching CLOUDLINK_HUB_* env vars):\n\
           --listen <addr:port>         Bind address (default: 127.0.0.1:8787)\n\
           --data-dir <dir>             SQLite + encrypted vault directory (default: ./cloudlink-hub-data)\n\
           --hub-id <id>                Stable Hub identifier (default: hub_selfhosted)\n\
           --public-url <https://...>   External HTTPS origin for OAuth metadata\n\
           --pairing-secret <secret>    Shared desktop pairing secret (>=16 chars; prefer CLOUDLINK_HUB_PAIRING_SECRET)\n\
           --tls-cert <pem>             Optional TLS certificate chain PEM\n\
           --tls-key <pem>              Optional TLS private key PEM\n\
           --acme-webroot <dir>         Optional ACME HTTP-01 challenge directory\n\
           --tunnel <quick|named>       Optional built-in cloudflared tunnel mode\n\
           --tunnel-token <token>       Named tunnel token (prefer CLOUDLINK_HUB_TUNNEL_TOKEN)\n\
           --known-hosts <file>         Optional OpenSSH known_hosts path for offline SSH\n\
           --allow-unauth-init          Allow unauthenticated MCP initialize probe only\n\
           --version                    Print version and exit\n\
           --help                       Print help and exit",
        env!("CARGO_PKG_VERSION")
    );
}

fn parse_args() -> Result<Option<CliOptions>, String> {
    let mut listen = env::var("CLOUDLINK_HUB_LISTEN").unwrap_or_else(|_| "127.0.0.1:8787".into());
    let mut data_dir = env::var("CLOUDLINK_HUB_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("./cloudlink-hub-data"));
    let mut hub_id = env::var("CLOUDLINK_HUB_ID").unwrap_or_else(|_| "hub_selfhosted".into());
    let mut public_url = env::var("CLOUDLINK_HUB_PUBLIC_URL").ok().filter(|s| !s.trim().is_empty());
    let mut pairing_secret = env::var("CLOUDLINK_HUB_PAIRING_SECRET").unwrap_or_default();
    let mut tls_cert = env::var("CLOUDLINK_HUB_TLS_CERT").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from);
    let mut tls_key = env::var("CLOUDLINK_HUB_TLS_KEY").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from);
    let mut acme_webroot = env::var("CLOUDLINK_HUB_ACME_WEBROOT").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from);
    let mut tunnel_mode = env::var("CLOUDLINK_HUB_TUNNEL").ok().and_then(|v| match v.trim() {
        "quick" => Some(RemoteTunnelMode::Quick),
        "named" => Some(RemoteTunnelMode::Named),
        _ => None,
    });
    let mut tunnel_token = env::var("CLOUDLINK_HUB_TUNNEL_TOKEN").ok().filter(|s| !s.trim().is_empty());
    let mut allow_unauth_init = env::var("CLOUDLINK_HUB_ALLOW_UNAUTH_INIT")
        .ok()
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"));
    let mut known_hosts = env::var("CLOUDLINK_HUB_KNOWN_HOSTS").ok().filter(|s| !s.trim().is_empty()).map(PathBuf::from);

    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print_usage();
                return Ok(None);
            }
            "--version" | "-V" => {
                println!("cloudlink-hub {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--listen" => listen = iter.next().ok_or("missing value for --listen")?,
            "--data-dir" => data_dir = PathBuf::from(iter.next().ok_or("missing value for --data-dir")?),
            "--hub-id" => hub_id = iter.next().ok_or("missing value for --hub-id")?,
            "--public-url" => public_url = Some(iter.next().ok_or("missing value for --public-url")?),
            "--pairing-secret" => pairing_secret = iter.next().ok_or("missing value for --pairing-secret")?,
            "--tls-cert" => tls_cert = Some(PathBuf::from(iter.next().ok_or("missing value for --tls-cert")?)),
            "--tls-key" => tls_key = Some(PathBuf::from(iter.next().ok_or("missing value for --tls-key")?)),
            "--acme-webroot" => acme_webroot = Some(PathBuf::from(iter.next().ok_or("missing value for --acme-webroot")?)),
            "--tunnel" => {
                let v = iter.next().ok_or("missing value for --tunnel")?;
                tunnel_mode = match v.as_str() {
                    "quick" => Some(RemoteTunnelMode::Quick),
                    "named" => Some(RemoteTunnelMode::Named),
                    _ => return Err(format!("invalid --tunnel mode: {v}")),
                };
            }
            "--tunnel-token" => tunnel_token = Some(iter.next().ok_or("missing value for --tunnel-token")?),
            "--known-hosts" => known_hosts = Some(PathBuf::from(iter.next().ok_or("missing value for --known-hosts")?)),
            "--allow-unauth-init" => allow_unauth_init = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    if pairing_secret.trim().len() < 16 {
        return Err("CLOUDLINK_HUB_PAIRING_SECRET (or --pairing-secret) must be at least 16 characters".into());
    }
    if tls_cert.is_some() != tls_key.is_some() {
        return Err("--tls-cert and --tls-key must be provided together".into());
    }

    Ok(Some(CliOptions {
        listen,
        data_dir,
        hub_id,
        public_url,
        pairing_secret,
        tls_cert,
        tls_key,
        acme_webroot,
        tunnel_mode,
        tunnel_token,
        allow_unauth_init,
        known_hosts,
    }))
}

#[tokio::main]
async fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(Some(o)) => o,
        Ok(None) => return ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::from(2);
        }
    };

    let hub_cfg = HubServerConfig {
        listen_addr: opts.listen.clone(),
        data_dir: opts.data_dir.clone(),
        hub_id: opts.hub_id.clone(),
        public_url: opts.public_url.clone(),
        pairing_secret: opts.pairing_secret,
        tls_cert_path: opts.tls_cert,
        tls_key_path: opts.tls_key,
        acme_webroot: opts.acme_webroot,
        allow_unauthenticated_initialize: opts.allow_unauth_init,
        known_hosts_path: opts.known_hosts,
        offline_ssh_runner: None,
        consent_verifier: None,
    };

    let mut handle = match start_hub_server(hub_cfg).await {
        Ok(h) => h,
        Err(err) => {
            eprintln!("failed to start cloudlink-hub: {err}");
            return ExitCode::FAILURE;
        }
    };

    // 可选内置 cloudflared 隧道（未启用 ACME / 反向代理时使用）
    let mut running_tunnel = None;
    if let Some(mode) = opts.tunnel_mode {
        let paths = Paths::isolated_in(&opts.data_dir);
        let rt = SystemTunnelRuntime;
        let cf = rt.detect(&paths);
        if let Some(bin) = cf.path.as_deref() {
            match rt.spawn_tunnel(
                std::path::Path::new(bin),
                handle.addr.port(),
                mode,
                opts.tunnel_token.as_deref(),
                opts.public_url.as_deref(),
            ) {
                Ok(t) => {
                    eprintln!(
                        "cloudlink-hub tunnel active: {}",
                        t.public_url().as_deref().unwrap_or("(named)")
                    );
                    running_tunnel = Some(t);
                }
                Err(err) => {
                    eprintln!("warning: could not start cloudflared tunnel ({err}); HTTP listener remains active");
                }
            }
        } else {
            eprintln!("warning: cloudflared binary not found; HTTP listener remains active");
        }
    }

    eprintln!(
        "cloudlink-hub {} listening on {} (hub_id={}, ssh_fp={})",
        env!("CARGO_PKG_VERSION"),
        handle.addr,
        handle.hub_id,
        handle.hub_ssh_fingerprint
    );

    let _ = tokio::signal::ctrl_c().await;
    eprintln!("cloudlink-hub shutting down...");
    if let Some(mut tun) = running_tunnel {
        tun.stop();
    }
    handle.stop();
    ExitCode::SUCCESS
}
