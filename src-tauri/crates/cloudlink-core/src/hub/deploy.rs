//! P13a 一键部署自托管 Hub 到已验证 Linux VPS（支持 systemd 单二进制与 Docker，配合 ACME 或 cloudflared 隧道）。

use crate::error::{AppError, Result};
use crate::model::hub::{DeployHubRequest, HubDeployMode, HubTlsMode};
use crate::model::misc::IpcErrorId;

/// 校验部署域名，防止 shell 注入
pub fn validate_deploy_domain(raw: &str) -> Result<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(AppError::ipc(IpcErrorId::HubDeployFailed));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        || trimmed.starts_with('-')
        || trimmed.ends_with('-')
        || trimmed.contains("..")
    {
        return Err(AppError::ipc(IpcErrorId::HubDeployFailed));
    }
    Ok(trimmed.to_ascii_lowercase())
}

pub struct HubDeployPlan {
    pub hub_url: String,
    pub script: String,
    pub steps: Vec<String>,
}

/// 生成幂等、安全隔离的 Linux VPS 部署脚本（含 `0600` 凭据环境文件与 systemd / Docker 加固配置）。
/// 配对密钥与隧道 Token 通过独立受保护环境文件写入，不回显到标准输出或日志。
pub fn build_deploy_plan(
    req: &DeployHubRequest,
    hub_id: &str,
    pairing_secret: &str,
    fallback_host: &str,
) -> Result<HubDeployPlan> {
    let port = req.listen_port.unwrap_or(8787);
    if port < 1024 {
        return Err(AppError::ipc(IpcErrorId::HubDeployFailed));
    }
    let domain = match &req.domain {
        Some(d) if !d.trim().is_empty() => validate_deploy_domain(d)?,
        _ => validate_deploy_domain(fallback_host)?,
    };
    let hub_url = format!("https://{domain}");

    let tunnel_env = match (&req.tls_mode, &req.tunnel_token) {
        (HubTlsMode::Tunnel, Some(tok)) if !tok.trim().is_empty() => {
            format!(
                "CLOUDLINK_HUB_TUNNEL=named\nCLOUDLINK_HUB_TUNNEL_TOKEN={}\n",
                shell_single_quote(tok.trim())
            )
        }
        (HubTlsMode::Tunnel, _) => "CLOUDLINK_HUB_TUNNEL=quick\n".to_string(),
        _ => String::new(),
    };

    let mut steps = vec![
        "verify-vps".to_string(),
        "prepare-runtime-dir".to_string(),
        "write-restricted-env".to_string(),
    ];

    let script = match req.deploy_mode {
        HubDeployMode::SystemdBinary => {
            steps.push("install-systemd-service".to_string());
            steps.push("verify-health".to_string());
            format!(
                r#"set -eu
ARCH=$(uname -m)
case "$ARCH" in
  x86_64|amd64) BIN_ARCH="x86_64" ;;
  aarch64|arm64) BIN_ARCH="arm64" ;;
  *) echo "unsupported-arch:$ARCH" >&2; exit 2 ;;
esac
install -d -m 0700 /var/lib/cloudlink-hub /etc/cloudlink-hub
umask 077
cat > /etc/cloudlink-hub/hub.env <<'CLOUDLINK_ENV_EOF'
CLOUDLINK_HUB_ID={hub_id}
CLOUDLINK_HUB_LISTEN=127.0.0.1:{port}
CLOUDLINK_HUB_DATA_DIR=/var/lib/cloudlink-hub
CLOUDLINK_HUB_PUBLIC_URL={hub_url}
CLOUDLINK_HUB_PAIRING_SECRET={pairing_secret}
{tunnel_env}CLOUDLINK_ENV_EOF
chmod 0600 /etc/cloudlink-hub/hub.env
cat > /etc/systemd/system/cloudlink-hub.service <<'CLOUDLINK_UNIT_EOF'
[Unit]
Description=CloudLink Self-Hosted Hub
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
EnvironmentFile=/etc/cloudlink-hub/hub.env
ExecStart=/usr/local/bin/cloudlink-hub
Restart=on-failure
RestartSec=3
NoNewPrivileges=yes
PrivateTmp=yes
ProtectSystem=strict
ReadWritePaths=/var/lib/cloudlink-hub

[Install]
WantedBy=multi-user.target
CLOUDLINK_UNIT_EOF
systemctl daemon-reload
systemctl enable --now cloudlink-hub.service
curl -fsS "http://127.0.0.1:{port}/health" >/dev/null
echo "CLOUDLINK_HUB_DEPLOYED=$BIN_ARCH"
"#
            )
        }
        HubDeployMode::Docker => {
            steps.push("install-docker-compose".to_string());
            steps.push("verify-health".to_string());
            format!(
                r#"set -eu
install -d -m 0700 /opt/cloudlink-hub /var/lib/cloudlink-hub
umask 077
cat > /opt/cloudlink-hub/.env <<'CLOUDLINK_ENV_EOF'
CLOUDLINK_HUB_ID={hub_id}
CLOUDLINK_HUB_LISTEN=0.0.0.0:{port}
CLOUDLINK_HUB_DATA_DIR=/var/lib/cloudlink-hub
CLOUDLINK_HUB_PUBLIC_URL={hub_url}
CLOUDLINK_HUB_PAIRING_SECRET={pairing_secret}
{tunnel_env}CLOUDLINK_ENV_EOF
chmod 0600 /opt/cloudlink-hub/.env
cat > /opt/cloudlink-hub/docker-compose.yml <<'CLOUDLINK_COMPOSE_EOF'
services:
  cloudlink-hub:
    image: ghcr.io/furina-he/cloudlink-hub:latest
    restart: unless-stopped
    env_file: ./.env
    ports:
      - "127.0.0.1:{port}:{port}"
    volumes:
      - /var/lib/cloudlink-hub:/var/lib/cloudlink-hub
    security_opt:
      - no-new-privileges:true
CLOUDLINK_COMPOSE_EOF
docker compose -f /opt/cloudlink-hub/docker-compose.yml up -d
curl -fsS "http://127.0.0.1:{port}/health" >/dev/null
echo "CLOUDLINK_HUB_DEPLOYED=docker"
"#
            )
        }
    };

    Ok(HubDeployPlan {
        hub_url,
        script,
        steps,
    })
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deploy_domain_validation_blocks_injection() {
        assert_eq!(validate_deploy_domain("https://hub.example.com/").unwrap(), "hub.example.com");
        assert!(validate_deploy_domain("hub.example.com; rm -rf /").is_err());
        assert!(validate_deploy_domain("$(whoami).example.com").is_err());
        assert!(validate_deploy_domain("-bad.example.com").is_err());
    }

    #[test]
    fn deploy_plan_supports_systemd_and_docker() {
        let req = DeployHubRequest {
            asset_id: "ast_1".into(),
            domain: Some("hub.example.com".into()),
            tls_mode: HubTlsMode::Acme,
            deploy_mode: HubDeployMode::SystemdBinary,
            listen_port: Some(8787),
            tunnel_token: None,
            expected_revision: None,
        };
        let plan = build_deploy_plan(&req, "hub_1", "secret123", "203.0.113.10").unwrap();
        assert_eq!(plan.hub_url, "https://hub.example.com");
        assert!(plan.script.contains("chmod 0600 /etc/cloudlink-hub/hub.env"));
        assert!(plan.script.contains("NoNewPrivileges=yes"));

        let docker_req = DeployHubRequest {
            deploy_mode: HubDeployMode::Docker,
            ..req
        };
        let dplan = build_deploy_plan(&docker_req, "hub_1", "secret123", "203.0.113.10").unwrap();
        assert!(dplan.script.contains("docker-compose.yml"));
        assert!(dplan.script.contains("no-new-privileges:true"));
    }
}
