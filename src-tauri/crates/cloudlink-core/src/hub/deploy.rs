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

    if [hub_id, pairing_secret].iter().any(|v| v.is_empty() || !v.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')))
        || req.tunnel_token.as_ref().is_some_and(|t| t.chars().any(char::is_control))
    {
        return Err(AppError::ipc(IpcErrorId::HubDeployFailed));
    }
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

    let acme = req.tls_mode == HubTlsMode::Acme;
    let listen = if acme { "0.0.0.0:443".into() } else { format!("127.0.0.1:{port}") };
    let tls_env = if acme {
        "CLOUDLINK_HUB_TLS_CERT=/etc/cloudlink-hub/tls/fullchain.pem\nCLOUDLINK_HUB_TLS_KEY=/etc/cloudlink-hub/tls/privkey.pem\n"
    } else { "" };
    let health = if acme { format!("--resolve {domain}:443:127.0.0.1 {hub_url}/health") } else { format!("http://127.0.0.1:{port}/health") };
    let mut script = String::from(r#"set -eu
umask 077
[ "$(id -u)" = 0 ] || exit 1
case "$(uname -m)" in
  x86_64|amd64) BIN_ARCH=x86_64 ;;
  aarch64|arm64) BIN_ARCH=arm64 ;;
  *) echo unsupported-arch >&2; exit 2 ;;
esac
if ! command -v curl >/dev/null || ! command -v ssh >/dev/null || [ ! -s /etc/ssl/certs/ca-certificates.crt ]; then
  apt-get update -qq
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq curl ca-certificates openssh-client
fi
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
cd "$work"
release=https://github.com/Furina-he/cloudlink/releases/latest/download
file=cloudlink-hub-linux-$BIN_ARCH
curl --retry 3 -fsSL "$release/$file" -o cloudlink-hub
curl --retry 3 -fsSL "$release/$file.sha256" -o checksum
hash=$(cut -d ' ' -f 1 checksum)
printf '%s  cloudlink-hub\n' "$hash" | sha256sum -c -
chmod 0755 cloudlink-hub
./cloudlink-hub --version
install -d -m 0700 /etc/cloudlink-hub /var/lib/cloudlink-hub
"#);
    if acme {
        let reload = if req.deploy_mode == HubDeployMode::Docker { "docker compose -f /opt/cloudlink-hub/docker-compose.yml restart cloudlink-hub" } else { "systemctl restart cloudlink-hub.service" };
        script.push_str(&format!(r#"if ! command -v certbot >/dev/null; then
  apt-get update -qq
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq certbot
fi
certbot certonly --standalone --non-interactive --agree-tos --register-unsafely-without-email --keep-until-expiring --cert-name cloudlink-{domain} -d {domain}
install -d -m 0700 /etc/cloudlink-hub/tls /etc/letsencrypt/renewal-hooks/deploy
cat > /etc/letsencrypt/renewal-hooks/deploy/cloudlink-hub <<'HOOK'
#!/bin/sh
set -eu
[ "$RENEWED_LINEAGE" = /etc/letsencrypt/live/cloudlink-{domain} ] || exit 0
install -m 0600 "$RENEWED_LINEAGE/fullchain.pem" /etc/cloudlink-hub/tls/fullchain.pem
install -m 0600 "$RENEWED_LINEAGE/privkey.pem" /etc/cloudlink-hub/tls/privkey.pem
if [ "$#" = 0 ]; then {reload}; fi
HOOK
chmod 0700 /etc/letsencrypt/renewal-hooks/deploy/cloudlink-hub
RENEWED_LINEAGE=/etc/letsencrypt/live/cloudlink-{domain} /etc/letsencrypt/renewal-hooks/deploy/cloudlink-hub initial
systemctl enable --now certbot.timer
"#));
    }
    script.push_str(&match req.deploy_mode {
        HubDeployMode::SystemdBinary => {
            steps.push("install-systemd-service".to_string());
            steps.push("verify-health".to_string());
            format!(
                r#"install -m 0755 cloudlink-hub /usr/local/bin/cloudlink-hub.new
mv -f /usr/local/bin/cloudlink-hub.new /usr/local/bin/cloudlink-hub
cat > /etc/cloudlink-hub/hub.env <<'CLOUDLINK_ENV_EOF'
CLOUDLINK_HUB_ID={hub_id}
CLOUDLINK_HUB_LISTEN={listen}
CLOUDLINK_HUB_DATA_DIR=/var/lib/cloudlink-hub
CLOUDLINK_HUB_PUBLIC_URL={hub_url}
CLOUDLINK_HUB_PAIRING_SECRET={pairing_secret}
{tls_env}{tunnel_env}CLOUDLINK_ENV_EOF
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
systemctl enable cloudlink-hub.service
systemctl restart cloudlink-hub.service
"#
            )
        }
        HubDeployMode::Docker => {
            let binding = if acme { format!("443:{port}") } else { format!("127.0.0.1:{port}:{port}") };
            let tls_mount = if acme { "      - /etc/cloudlink-hub/tls:/etc/cloudlink-hub/tls:ro\n" } else { "" };
            steps.push("install-docker-compose".to_string());
            steps.push("verify-health".to_string());
            format!(
                r#"mkdir image
cp cloudlink-hub image/
cat > image/Dockerfile <<'DOCKERFILE'
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates openssh-client
COPY cloudlink-hub /usr/local/bin/cloudlink-hub
ENTRYPOINT ["/usr/local/bin/cloudlink-hub"]
DOCKERFILE
docker build -t cloudlink-hub:managed image
install -d -m 0700 /opt/cloudlink-hub /var/lib/cloudlink-hub
umask 077
cat > /opt/cloudlink-hub/.env <<'CLOUDLINK_ENV_EOF'
CLOUDLINK_HUB_ID={hub_id}
CLOUDLINK_HUB_LISTEN=0.0.0.0:{port}
CLOUDLINK_HUB_DATA_DIR=/var/lib/cloudlink-hub
CLOUDLINK_HUB_PUBLIC_URL={hub_url}
CLOUDLINK_HUB_PAIRING_SECRET={pairing_secret}
{tls_env}{tunnel_env}CLOUDLINK_ENV_EOF
chmod 0600 /opt/cloudlink-hub/.env
cat > /opt/cloudlink-hub/docker-compose.yml <<'CLOUDLINK_COMPOSE_EOF'
services:
  cloudlink-hub:
    image: cloudlink-hub:managed
    restart: unless-stopped
    env_file: ./.env
    ports:
      - "{binding}"
    volumes:
      - /var/lib/cloudlink-hub:/var/lib/cloudlink-hub
{tls_mount}    security_opt:
      - no-new-privileges:true
CLOUDLINK_COMPOSE_EOF
docker compose -f /opt/cloudlink-hub/docker-compose.yml up -d --force-recreate
"#
            )
        }
    });
    script.push_str(&format!(r#"for attempt in $(seq 1 30); do
  if curl --noproxy '*' --max-time 3 -fsS {health} >/dev/null; then
    echo "CLOUDLINK_HUB_DEPLOYED=$BIN_ARCH"
    exit 0
  fi
  sleep 1
done
exit 1
"#));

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
