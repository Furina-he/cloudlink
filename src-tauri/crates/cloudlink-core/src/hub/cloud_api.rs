//! P13b 云平台离机官方 REST API 适配器（PRD §8.8.5）：
//! - Cloudflare（单行 Bearer API Token）、Vercel（单行 Bearer API Token）、GitHub（单行 PAT）简化填写；
//! - Oracle Cloud / OCI 单独适配签名身份材料（tenancy/user/fingerprint/region/RSA 私钥，真实 RSA-SHA256 HTTP Signature）；
//! - 每次调用严格执行授权范围收窄检查、红线拦截、凭据失效/过期识别、身份变更核对与离线降级；
//! - 支持可配置 `api_base_url`，便于用模拟 HTTP 端点端到端验证每个平台的请求与错误路径。

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use http::Method;
use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use crate::model::asset::{CliAsset, CliProvider, CloudScopeMode};
use crate::model::github::GithubScopeMode;
use crate::model::hub::{CloudOfflineAuthKind, CloudOfflineCredentialStatus, OfflineCloudAdapterConfig};
use crate::remote::{InfraExecOutput, ensure_tls_provider, sanitize_public_text};

const HTTP_TIMEOUT: Duration = Duration::from_secs(12);

/// 存入受保护凭据库（桌面凭据库或 Hub AES-256-GCM 静态加密库）的单个云平台离机凭据载荷
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudOfflineSecretMaterial {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oci_private_key_pem: Option<String>,
}

/// 离机云平台适配器核验结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAdapterVerifyResult {
    pub status: CloudOfflineCredentialStatus,
    pub verified_identity: Option<String>,
    pub verified_operations: Vec<String>,
    pub error_id: Option<String>,
}

pub fn default_auth_kind(provider: CliProvider) -> CloudOfflineAuthKind {
    match provider {
        CliProvider::Oracle => CloudOfflineAuthKind::OciSignedKey,
        CliProvider::Cloudflare | CliProvider::Vercel | CliProvider::Github => {
            CloudOfflineAuthKind::BearerToken
        }
    }
}

pub fn default_api_base_url(provider: CliProvider, oci_region: Option<&str>) -> String {
    match provider {
        CliProvider::Cloudflare => "https://api.cloudflare.com/client/v4".into(),
        CliProvider::Vercel => "https://api.vercel.com".into(),
        CliProvider::Github => "https://api.github.com".into(),
        CliProvider::Oracle => {
            let region = oci_region.unwrap_or("us-ashburn-1").trim();
            format!("https://iaas.{region}.oraclecloud.com")
        }
    }
}

/// 校验可选自定义 `api_base_url`（仅允许 https 或回环测试地址）
pub fn normalize_api_base_url(raw: &str) -> std::result::Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = Url::parse(trimmed).map_err(|_| "invalid-api-base-url".to_string())?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "invalid-api-base-url".to_string())?;
    let is_loopback = matches!(host, "127.0.0.1" | "localhost" | "::1" | "[::1]");
    match parsed.scheme() {
        "https" => {}
        "http" if is_loopback => {}
        _ => return Err("invalid-api-base-url".into()),
    }
    Ok(trimmed.to_string())
}

fn build_http_client() -> std::result::Result<reqwest::Client, String> {
    ensure_tls_provider();
    reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .user_agent("CloudLink-Hub/0.9")
        .build()
        .map_err(|e| format!("http-client-init-failed: {e}"))
}

/// 生成 OCI 官方规范的 RSA-SHA256 HTTP Signature 签名头（支持 PKCS#8 与 PKCS#1 PEM）
#[allow(clippy::too_many_arguments)]
pub fn sign_oci_request(
    method: &Method,
    url: &Url,
    date_header: &str,
    body: Option<&[u8]>,
    tenancy_ocid: &str,
    user_ocid: &str,
    fingerprint: &str,
    private_key_pem: &str,
) -> std::result::Result<(String, Option<String>), String> {
    let (label, der) = pem_rfc7468::decode_vec(private_key_pem.as_bytes())
        .map_err(|_| "oci-private-key-invalid".to_string())?;
    let key_pair = if label.contains("RSA PRIVATE KEY") {
        RsaKeyPair::from_der(&der).map_err(|_| "oci-private-key-invalid".to_string())?
    } else {
        RsaKeyPair::from_pkcs8(&der)
            .or_else(|_| RsaKeyPair::from_der(&der))
            .map_err(|_| "oci-private-key-invalid".to_string())?
    };

    let host = match url.port() {
        Some(p) => format!("{}:{p}", url.host_str().unwrap_or("")),
        None => url.host_str().unwrap_or("").to_string(),
    };
    let path_and_query = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    let req_target = format!("{} {path_and_query}", method.as_str().to_ascii_lowercase());

    let (signing_string, header_list, body_sha256_b64) = if let Some(b) = body {
        let digest = Sha256::digest(b);
        let b64 = BASE64_STD.encode(digest);
        let s = format!(
            "(request-target): {req_target}\nhost: {host}\ndate: {date_header}\nx-content-sha256: {b64}\ncontent-type: application/json\ncontent-length: {}",
            b.len()
        );
        (
            s,
            "(request-target) host date x-content-sha256 content-type content-length",
            Some(b64),
        )
    } else {
        let s = format!("(request-target): {req_target}\nhost: {host}\ndate: {date_header}");
        (s, "(request-target) host date", None)
    };

    let rng = SystemRandom::new();
    let mut sig = vec![0u8; key_pair.public().modulus_len()];
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_string.as_bytes(), &mut sig)
        .map_err(|_| "oci-signing-failed".to_string())?;
    let sig_b64 = BASE64_STD.encode(&sig);
    let key_id = format!("{tenancy_ocid}/{user_ocid}/{fingerprint}");
    let auth_header = format!(
        r#"Signature version="1",keyId="{key_id}",algorithm="rsa-sha256",headers="{header_list}",signature="{sig_b64}""#
    );
    Ok((auth_header, body_sha256_b64))
}

fn rfc1123_date_now() -> String {
    let secs = crate::time::now_secs();
    // 使用标准 UTC 日期格式（例如 `Fri, 18 Dec 2026 01:00:00 GMT`）
    let iso = crate::time::format_rfc3339(secs);
    // 解析 YYYY-MM-DDTHH:MM:SSZ
    let (date_part, time_part) = iso.split_once('T').unwrap_or(("2026-01-01", "00:00:00Z"));
    let time_hms = time_part.trim_end_matches('Z');
    let mut dp = date_part.split('-');
    let year: i32 = dp.next().and_then(|s| s.parse().ok()).unwrap_or(2026);
    let month: u32 = dp.next().and_then(|s| s.parse().ok()).unwrap_or(1);
    let day: u32 = dp.next().and_then(|s| s.parse().ok()).unwrap_or(1);
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mon_name = MONTHS.get(month.saturating_sub(1) as usize).copied().unwrap_or("Jan");
    // 1970-01-01 是星期四 (4)
    let days = secs.div_euclid(86_400);
    const WDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let wday = WDAYS[((days + 4).rem_euclid(7)) as usize];
    format!("{wday}, {day:02} {mon_name} {year:04} {time_hms} GMT")
}

/// 核验云平台离机官方 REST 凭据（检查凭据有效性、绑定账号/归属身份是否一致、可用操作集合）
pub async fn verify_cloud_adapter(
    asset: &CliAsset,
    cfg: &OfflineCloudAdapterConfig,
    secret: &CloudOfflineSecretMaterial,
) -> CloudAdapterVerifyResult {
    let client = match build_http_client() {
        Ok(c) => c,
        Err(_) => {
            return CloudAdapterVerifyResult {
                status: CloudOfflineCredentialStatus::Unreachable,
                verified_identity: None,
                verified_operations: Vec::new(),
                error_id: Some("upstream-unreachable".into()),
            };
        }
    };
    let base = cfg
        .api_base_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .unwrap_or_else(|| default_api_base_url(asset.cli_provider, cfg.oci_region.as_deref()));

    match asset.cli_provider {
        CliProvider::Cloudflare => verify_cloudflare(&client, &base, asset, secret).await,
        CliProvider::Vercel => verify_vercel(&client, &base, asset, secret).await,
        CliProvider::Github => verify_github(&client, &base, asset, secret).await,
        CliProvider::Oracle => verify_oracle(&client, &base, asset, cfg, secret).await,
    }
}

async fn read_json(resp: reqwest::Response) -> Value {
    resp.text()
        .await
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .unwrap_or(Value::Null)
}

async fn verify_cloudflare(
    client: &reqwest::Client,
    base: &str,
    asset: &CliAsset,
    secret: &CloudOfflineSecretMaterial,
) -> CloudAdapterVerifyResult {
    let Some(token) = secret.api_token.as_deref().filter(|s| !s.trim().is_empty()) else {
        return CloudAdapterVerifyResult {
            status: CloudOfflineCredentialStatus::Unconfigured,
            verified_identity: None,
            verified_operations: Vec::new(),
            error_id: Some("credential-missing".into()),
        };
    };

    let verify_url = format!("{base}/user/tokens/verify");
    let resp = match client
        .get(&verify_url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => {
            return CloudAdapterVerifyResult {
                status: CloudOfflineCredentialStatus::Unreachable,
                verified_identity: None,
                verified_operations: Vec::new(),
                error_id: Some("upstream-unreachable".into()),
            };
        }
    };
    let code = resp.status().as_u16();
    let body: Value = read_json(resp).await;
    if code == 401 || code == 403 || body.get("success").and_then(Value::as_bool) != Some(true) {
        let expired = body
            .get("result")
            .and_then(|r| r.get("status"))
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("expired"));
        return CloudAdapterVerifyResult {
            status: if expired {
                CloudOfflineCredentialStatus::Expired
            } else {
                CloudOfflineCredentialStatus::Invalid
            },
            verified_identity: None,
            verified_operations: Vec::new(),
            error_id: Some(if expired {
                "credential-expired".into()
            } else {
                "credential-invalid".into()
            }),
        };
    }

    // 核对绑定账号（防换号或错配 Token）
    let expected_account = asset.account.as_deref().unwrap_or("").trim();
    let accounts_url = format!("{base}/accounts");
    let mut matched_identity = body
        .get("result")
        .and_then(|r| r.get("id"))
        .and_then(Value::as_str)
        .map(|id| format!("token:{id}"));
    if let Ok(acc_resp) = client
        .get(&accounts_url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        && acc_resp.status().is_success()
        && let Ok(acc_text) = acc_resp.text().await
        && let Ok(acc_json) = serde_json::from_str::<Value>(&acc_text)
        && let Some(arr) = acc_json.get("result").and_then(Value::as_array)
    {
        if !expected_account.is_empty() && !arr.is_empty() {
            let found = arr.iter().find(|a| {
                a.get("id").and_then(Value::as_str) == Some(expected_account)
                    || a.get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|n| n.eq_ignore_ascii_case(expected_account))
            });
            let Some(acc) = found else {
                return CloudAdapterVerifyResult {
                    status: CloudOfflineCredentialStatus::IdentityMismatch,
                    verified_identity: arr
                        .first()
                        .and_then(|a| a.get("name").or_else(|| a.get("id")).and_then(Value::as_str))
                        .map(String::from),
                    verified_operations: Vec::new(),
                    error_id: Some("identity-mismatch".into()),
                };
            };
            matched_identity = acc
                .get("name")
                .or_else(|| acc.get("id"))
                .and_then(Value::as_str)
                .map(String::from);
        } else if let Some(first) = arr.first() {
            matched_identity = first
                .get("name")
                .or_else(|| first.get("id"))
                .and_then(Value::as_str)
                .map(String::from);
        }
    }

    CloudAdapterVerifyResult {
        status: CloudOfflineCredentialStatus::Verified,
        verified_identity: matched_identity,
        verified_operations: vec![
            "zones:list".into(),
            "zones:get".into(),
            "dns:list".into(),
            "workers:list".into(),
            "pages:list".into(),
        ],
        error_id: None,
    }
}

async fn verify_vercel(
    client: &reqwest::Client,
    base: &str,
    asset: &CliAsset,
    secret: &CloudOfflineSecretMaterial,
) -> CloudAdapterVerifyResult {
    let Some(token) = secret.api_token.as_deref().filter(|s| !s.trim().is_empty()) else {
        return CloudAdapterVerifyResult {
            status: CloudOfflineCredentialStatus::Unconfigured,
            verified_identity: None,
            verified_operations: Vec::new(),
            error_id: Some("credential-missing".into()),
        };
    };
    let resp = match client
        .get(format!("{base}/v2/user"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => {
            return CloudAdapterVerifyResult {
                status: CloudOfflineCredentialStatus::Unreachable,
                verified_identity: None,
                verified_operations: Vec::new(),
                error_id: Some("upstream-unreachable".into()),
            };
        }
    };
    let code = resp.status().as_u16();
    let body: Value = read_json(resp).await;
    if code == 401 || code == 403 {
        return CloudAdapterVerifyResult {
            status: CloudOfflineCredentialStatus::Invalid,
            verified_identity: None,
            verified_operations: Vec::new(),
            error_id: Some("credential-invalid".into()),
        };
    }
    let user_obj = body.get("user").unwrap_or(&body);
    let username = user_obj
        .get("username")
        .or_else(|| user_obj.get("email"))
        .or_else(|| user_obj.get("id"))
        .and_then(Value::as_str)
        .map(String::from);
    let user_id = user_obj.get("id").and_then(Value::as_str);

    // 若绑定了特定团队/账号，先核对是否匹配当前用户或所属团队
    if let Some(expected) = asset.account.as_deref().filter(|s| !s.trim().is_empty()) {
        let user_matches = username.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(expected))
            || user_id == Some(expected);
        if !user_matches {
            let team_ok = match client
                .get(format!("{base}/v2/teams"))
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await
            {
                Ok(tr) if tr.status().is_success() => tr
                    .text()
                    .await
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .and_then(|v| v.get("teams").and_then(Value::as_array).cloned())
                    .is_some_and(|teams| {
                        teams.iter().any(|t| {
                            t.get("id").and_then(Value::as_str) == Some(expected)
                                || t.get("slug")
                                    .and_then(Value::as_str)
                                    .is_some_and(|s| s.eq_ignore_ascii_case(expected))
                        })
                    }),
                _ => false,
            };
            if !team_ok {
                return CloudAdapterVerifyResult {
                    status: CloudOfflineCredentialStatus::IdentityMismatch,
                    verified_identity: username,
                    verified_operations: Vec::new(),
                    error_id: Some("identity-mismatch".into()),
                };
            }
        }
    }

    CloudAdapterVerifyResult {
        status: CloudOfflineCredentialStatus::Verified,
        verified_identity: username,
        verified_operations: vec![
            "projects:list".into(),
            "projects:get".into(),
            "deployments:list".into(),
            "deployments:get".into(),
            "domains:list".into(),
        ],
        error_id: None,
    }
}

async fn verify_github(
    client: &reqwest::Client,
    base: &str,
    asset: &CliAsset,
    secret: &CloudOfflineSecretMaterial,
) -> CloudAdapterVerifyResult {
    let Some(token) = secret.api_token.as_deref().filter(|s| !s.trim().is_empty()) else {
        return CloudAdapterVerifyResult {
            status: CloudOfflineCredentialStatus::Unconfigured,
            verified_identity: None,
            verified_operations: Vec::new(),
            error_id: Some("credential-missing".into()),
        };
    };
    let resp = match client
        .get(format!("{base}/user"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => {
            return CloudAdapterVerifyResult {
                status: CloudOfflineCredentialStatus::Unreachable,
                verified_identity: None,
                verified_operations: Vec::new(),
                error_id: Some("upstream-unreachable".into()),
            };
        }
    };
    let code = resp.status().as_u16();
    let body: Value = read_json(resp).await;
    if code == 401 || code == 403 {
        return CloudAdapterVerifyResult {
            status: CloudOfflineCredentialStatus::Invalid,
            verified_identity: None,
            verified_operations: Vec::new(),
            error_id: Some("credential-invalid".into()),
        };
    }
    let login = body.get("login").and_then(Value::as_str).map(String::from);

    // 核对绑定 owner（个人账号须与 login 一致；组织账号须可访问 `/orgs/<owner>`）
    if let Some(owner) = asset
        .github
        .as_ref()
        .and_then(|g| g.owner.as_ref())
        .map(|o| o.login.trim())
        .filter(|o| !o.is_empty())
    {
        let owner_matches = login
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case(owner));
        if !owner_matches {
            let org_ok = match client
                .get(format!("{base}/orgs/{owner}"))
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/vnd.github+json")
                .send()
                .await
            {
                Ok(r) => r.status().is_success(),
                Err(_) => false,
            };
            if !org_ok {
                return CloudAdapterVerifyResult {
                    status: CloudOfflineCredentialStatus::IdentityMismatch,
                    verified_identity: login,
                    verified_operations: Vec::new(),
                    error_id: Some("identity-mismatch".into()),
                };
            }
        }
    }

    CloudAdapterVerifyResult {
        status: CloudOfflineCredentialStatus::Verified,
        verified_identity: login,
        verified_operations: vec![
            "repos:list".into(),
            "repos:view".into(),
            "issues:list".into(),
            "prs:list".into(),
            "runs:list".into(),
            "releases:list".into(),
        ],
        error_id: None,
    }
}

async fn verify_oracle(
    client: &reqwest::Client,
    base: &str,
    _asset: &CliAsset,
    cfg: &OfflineCloudAdapterConfig,
    secret: &CloudOfflineSecretMaterial,
) -> CloudAdapterVerifyResult {
    let (Some(tenancy), Some(user), Some(fp), Some(pem)) = (
        cfg.oci_tenancy_ocid.as_deref().filter(|s| !s.trim().is_empty()),
        cfg.oci_user_ocid.as_deref().filter(|s| !s.trim().is_empty()),
        cfg.oci_fingerprint.as_deref().filter(|s| !s.trim().is_empty()),
        secret.oci_private_key_pem.as_deref().filter(|s| !s.trim().is_empty()),
    ) else {
        return CloudAdapterVerifyResult {
            status: CloudOfflineCredentialStatus::Unconfigured,
            verified_identity: None,
            verified_operations: Vec::new(),
            error_id: Some("credential-missing".into()),
        };
    };

    let target_str = format!("{base}/20160918/tenancies/{tenancy}");
    let Ok(url) = Url::parse(&target_str) else {
        return CloudAdapterVerifyResult {
            status: CloudOfflineCredentialStatus::Invalid,
            verified_identity: None,
            verified_operations: Vec::new(),
            error_id: Some("invalid-api-base-url".into()),
        };
    };
    let date = rfc1123_date_now();
    let (auth_hdr, _) = match sign_oci_request(&Method::GET, &url, &date, None, tenancy, user, fp, pem) {
        Ok(v) => v,
        Err(e) => {
            return CloudAdapterVerifyResult {
                status: CloudOfflineCredentialStatus::Invalid,
                verified_identity: None,
                verified_operations: Vec::new(),
                error_id: Some(e),
            };
        }
    };

    let resp = match client
        .get(url)
        .header("Date", date)
        .header("Authorization", auth_hdr)
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => {
            return CloudAdapterVerifyResult {
                status: CloudOfflineCredentialStatus::Unreachable,
                verified_identity: None,
                verified_operations: Vec::new(),
                error_id: Some("upstream-unreachable".into()),
            };
        }
    };
    let code = resp.status().as_u16();
    let body: Value = read_json(resp).await;
    if code == 401 || code == 403 {
        return CloudAdapterVerifyResult {
            status: CloudOfflineCredentialStatus::Invalid,
            verified_identity: None,
            verified_operations: Vec::new(),
            error_id: Some("credential-invalid".into()),
        };
    }
    if let Some(returned_id) = body.get("id").and_then(Value::as_str)
        && returned_id != tenancy
    {
        return CloudAdapterVerifyResult {
            status: CloudOfflineCredentialStatus::IdentityMismatch,
            verified_identity: Some(returned_id.to_string()),
            verified_operations: Vec::new(),
            error_id: Some("identity-mismatch".into()),
        };
    }
    let name = body
        .get("name")
        .or_else(|| body.get("id"))
        .and_then(Value::as_str)
        .unwrap_or(tenancy)
        .to_string();

    CloudAdapterVerifyResult {
        status: CloudOfflineCredentialStatus::Verified,
        verified_identity: Some(name),
        verified_operations: vec![
            "iam:compartments:list".into(),
            "compute:instances:list".into(),
            "compute:instances:get".into(),
        ],
        error_id: None,
    }
}

/// 检查目标资源名或 ID 是否仍在当前授权范围内（处理授权收窄：排除项或手动白名单外一律拒绝）
fn check_cloud_scope_target(asset: &CliAsset, target: &str) -> std::result::Result<(), String> {
    let target_norm = target.trim();
    if target_norm.is_empty() {
        return Ok(());
    }
    if asset.cli_provider == CliProvider::Github {
        if let Some(gh) = &asset.github {
            let repo_short = target_norm.split('/').next_back().unwrap_or(target_norm);
            if let Some(owner) = gh.owner.as_ref().map(|o| o.login.as_str()).filter(|s| !s.is_empty())
                && let Some((prefix, _)) = target_norm.split_once('/')
                && !prefix.eq_ignore_ascii_case(owner)
            {
                return Err("scope-denied".into());
            }
            let scope_items = gh.scope();
            let known_id = scope_items
                .iter()
                .find(|r| {
                    r.id == target_norm
                        || r.name.eq_ignore_ascii_case(target_norm)
                        || r.name
                            .split('/')
                            .next_back()
                            .is_some_and(|short| short.eq_ignore_ascii_case(repo_short))
                })
                .map(|r| r.id.as_str())
                .or_else(|| {
                    asset
                        .cli
                        .scope
                        .iter()
                        .find(|r| {
                            r.id == target_norm
                                || r.name.eq_ignore_ascii_case(target_norm)
                                || r.name
                                    .split('/')
                                    .next_back()
                                    .is_some_and(|short| short.eq_ignore_ascii_case(repo_short))
                        })
                        .map(|r| r.id.as_str())
                });
            match gh.mode {
                GithubScopeMode::Auto => {
                    if let Some(id) = known_id
                        && gh.excluded_repo_ids.iter().any(|e| e == id)
                    {
                        return Err("scope-denied".into());
                    }
                    if gh.excluded_repo_ids.iter().any(|e| e == target_norm) {
                        return Err("scope-denied".into());
                    }
                }
                GithubScopeMode::Manual => {
                    let allowed = known_id.is_some_and(|id| gh.selected_repo_ids.iter().any(|s| s == id))
                        || gh.selected_repo_ids.iter().any(|s| s == target_norm);
                    if !allowed {
                        return Err("scope-denied".into());
                    }
                }
            }
        }
        return Ok(());
    }

    if let Some(scope) = &asset.cloud_scope {
        let known = asset
            .cli
            .scope
            .iter()
            .find(|item| item.id == target_norm || item.name.eq_ignore_ascii_case(target_norm));
        match scope.mode {
            CloudScopeMode::Auto => {
                if let Some(item) = known
                    && scope.excluded_ids.contains(&item.id)
                {
                    return Err("scope-denied".into());
                }
                if scope.excluded_ids.iter().any(|e| e == target_norm) {
                    return Err("scope-denied".into());
                }
            }
            CloudScopeMode::Manual => {
                let allowed = known.is_some_and(|item| scope.selected_ids.contains(&item.id))
                    || scope.selected_ids.iter().any(|s| s == target_norm);
                if !allowed {
                    return Err("scope-denied".into());
                }
            }
        }
    }
    Ok(())
}

/// Hub 离机执行云平台官方 REST API（调用前先由上层完成 `guard-rules` 判定与单次许可核验，此处再二次校对凭据、红线与范围收窄）
pub async fn execute_cloud_api(
    asset: &CliAsset,
    cfg: &OfflineCloudAdapterConfig,
    secret: &CloudOfflineSecretMaterial,
    args: &[String],
) -> std::result::Result<InfraExecOutput, String> {
    if !cfg.enabled {
        return Err("offline-cloud-disabled".into());
    }
    if cfg.status == CloudOfflineCredentialStatus::IdentityMismatch {
        return Err("identity-mismatch".into());
    }
    if matches!(
        cfg.status,
        CloudOfflineCredentialStatus::Invalid | CloudOfflineCredentialStatus::Expired
    ) {
        return Err("credential-invalid".into());
    }

    let client = build_http_client()?;
    let base = cfg
        .api_base_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .unwrap_or_else(|| default_api_base_url(asset.cli_provider, cfg.oci_region.as_deref()));

    let started = Instant::now();
    let res = match asset.cli_provider {
        CliProvider::Cloudflare => exec_cloudflare(&client, &base, asset, secret, args).await,
        CliProvider::Vercel => exec_vercel(&client, &base, asset, secret, args).await,
        CliProvider::Github => exec_github(&client, &base, asset, secret, args).await,
        CliProvider::Oracle => exec_oracle(&client, &base, asset, cfg, secret, args).await,
    };

    let duration_ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
    match res {
        Ok(val) => Ok(InfraExecOutput {
            exit_code: Some(0),
            stdout: sanitize_public_text(
                &serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".into()),
                32 * 1024,
            ),
            stderr: String::new(),
            duration_ms,
            timed_out: false,
        }),
        Err(err) => Err(err),
    }
}

fn flag_value(args: &[String], names: &[&str]) -> Option<String> {
    for (i, a) in args.iter().enumerate() {
        for name in names {
            if a == name {
                return args.get(i + 1).cloned();
            }
            if let Some(rest) = a.strip_prefix(&format!("{name}=")) {
                return Some(rest.to_string());
            }
        }
    }
    None
}

async fn handle_rest_response(resp: reqwest::Response) -> std::result::Result<Value, String> {
    let status = resp.status();
    if status.as_u16() == 401 {
        return Err("credential-invalid".into());
    }
    if status.as_u16() == 403 {
        return Err("credential-permission-denied".into());
    }
    let text = resp.text().await.map_err(|_| "upstream-read-failed".to_string())?;
    let parsed: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
    if !status.is_success() {
        return Err(format!("upstream-http-{}", status.as_u16()));
    }
    Ok(parsed)
}

async fn exec_cloudflare(
    client: &reqwest::Client,
    base: &str,
    asset: &CliAsset,
    secret: &CloudOfflineSecretMaterial,
    args: &[String],
) -> std::result::Result<Value, String> {
    let token = secret
        .api_token
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "credential-missing".to_string())?;
    let joined = args.join(" ").to_ascii_lowercase();
    if joined.contains("token") && (joined.contains("create") || joined.contains("roll"))
        || joined.contains("secret")
    {
        return Err("redline-credential-denied".into());
    }
    if let Some(zone) = flag_value(args, &["--zone", "-z", "--zone-id"]) {
        check_cloud_scope_target(asset, &zone)?;
    }
    let first = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str).unwrap_or("");
    let account = asset.account.as_deref().unwrap_or("");

    let url = match (first, second) {
        ("zones", "list") | ("zone", "list") => format!("{base}/zones"),
        ("zones", "get") | ("zone", "get") => {
            let zid = flag_value(args, &["--zone", "-z", "--zone-id"])
                .or_else(|| args.get(2).cloned())
                .ok_or_else(|| "target-required".to_string())?;
            check_cloud_scope_target(asset, &zid)?;
            format!("{base}/zones/{zid}")
        }
        ("dns", "list") => {
            let zid = flag_value(args, &["--zone", "-z", "--zone-id"])
                .or_else(|| args.get(2).cloned())
                .ok_or_else(|| "target-required".to_string())?;
            check_cloud_scope_target(asset, &zid)?;
            format!("{base}/zones/{zid}/dns_records")
        }
        ("workers", "list") => format!("{base}/accounts/{account}/workers/scripts"),
        ("pages", "list") => format!("{base}/accounts/{account}/pages/projects?per_page=10"),
        _ => return Err("operation-unsupported".into()),
    };

    let resp = client
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .map_err(|_| "upstream-unreachable".to_string())?;
    let mut val = handle_rest_response(resp).await?;

    // 对列表返回结果按当前 CloudScope 收窄过滤，防止返回已排除资源
    if let Some(arr) = val.get_mut("result").and_then(Value::as_array_mut) {
        arr.retain(|item| {
            let id = item
                .get("id")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            check_cloud_scope_target(asset, id).is_ok()
        });
    }
    Ok(val)
}

async fn exec_vercel(
    client: &reqwest::Client,
    base: &str,
    asset: &CliAsset,
    secret: &CloudOfflineSecretMaterial,
    args: &[String],
) -> std::result::Result<Value, String> {
    let token = secret
        .api_token
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "credential-missing".to_string())?;
    let joined = args.join(" ").to_ascii_lowercase();
    if joined.contains("env pull") || joined.contains("secret") {
        return Err("redline-credential-denied".into());
    }
    let first = args.first().map(String::as_str).unwrap_or("");
    let team_qs = asset
        .account
        .as_deref()
        .filter(|s| s.starts_with("team_"))
        .map(|id| format!("?teamId={id}"))
        .unwrap_or_default();

    let url = match first {
        "projects" | "project" | "ls" | "list" => format!("{base}/v9/projects{team_qs}"),
        "deployments" | "inspect" => {
            if let Some(proj) = flag_value(args, &["--project", "-p"]).or_else(|| args.get(1).cloned())
                && !proj.starts_with('-')
            {
                check_cloud_scope_target(asset, &proj)?;
            }
            format!("{base}/v6/deployments{team_qs}")
        }
        "domains" => format!("{base}/v5/domains{team_qs}"),
        "whoami" => format!("{base}/v2/user"),
        _ => return Err("operation-unsupported".into()),
    };

    let resp = client
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .map_err(|_| "upstream-unreachable".to_string())?;
    let mut val = handle_rest_response(resp).await?;
    if let Some(arr) = val.get_mut("projects").and_then(Value::as_array_mut) {
        arr.retain(|item| {
            let id = item
                .get("id")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            check_cloud_scope_target(asset, id).is_ok()
        });
    }
    Ok(val)
}

async fn exec_github(
    client: &reqwest::Client,
    base: &str,
    asset: &CliAsset,
    secret: &CloudOfflineSecretMaterial,
    args: &[String],
) -> std::result::Result<Value, String> {
    let token = secret
        .api_token
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "credential-missing".to_string())?;
    let joined = args.join(" ").to_ascii_lowercase();
    if joined.contains("repo delete")
        || joined.contains("auth token")
        || joined.contains("secret")
        || joined.contains("variable")
    {
        return Err("redline-credential-denied".into());
    }
    let owner = asset
        .github
        .as_ref()
        .and_then(|g| g.owner.as_ref())
        .map(|o| o.login.as_str())
        .or(asset.account.as_deref())
        .ok_or_else(|| "github-owner-missing".to_string())?;

    let first = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str).unwrap_or("");
    let repo_arg = flag_value(args, &["-R", "--repo"]).or_else(|| {
        args.get(2)
            .filter(|a| !a.starts_with('-'))
            .cloned()
    });
    if let Some(r) = &repo_arg {
        check_cloud_scope_target(asset, r)?;
    }

    let url = match (first, second) {
        ("repo", "list") => format!("{base}/users/{owner}/repos"),
        ("repo", "view") => {
            let r = repo_arg.ok_or_else(|| "target-required".to_string())?;
            let full = if r.contains('/') { r } else { format!("{owner}/{r}") };
            check_cloud_scope_target(asset, &full)?;
            format!("{base}/repos/{full}")
        }
        ("pr", "list") => {
            let r = repo_arg.ok_or_else(|| "target-required".to_string())?;
            let full = if r.contains('/') { r } else { format!("{owner}/{r}") };
            check_cloud_scope_target(asset, &full)?;
            format!("{base}/repos/{full}/pulls")
        }
        ("issue", "list") => {
            let r = repo_arg.ok_or_else(|| "target-required".to_string())?;
            let full = if r.contains('/') { r } else { format!("{owner}/{r}") };
            check_cloud_scope_target(asset, &full)?;
            format!("{base}/repos/{full}/issues")
        }
        ("run", "list") => {
            let r = repo_arg.ok_or_else(|| "target-required".to_string())?;
            let full = if r.contains('/') { r } else { format!("{owner}/{r}") };
            check_cloud_scope_target(asset, &full)?;
            format!("{base}/repos/{full}/actions/runs")
        }
        ("release", "list") => {
            let r = repo_arg.ok_or_else(|| "target-required".to_string())?;
            let full = if r.contains('/') { r } else { format!("{owner}/{r}") };
            check_cloud_scope_target(asset, &full)?;
            format!("{base}/repos/{full}/releases")
        }
        _ => return Err("operation-unsupported".into()),
    };

    let resp = client
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .map_err(|_| "upstream-unreachable".to_string())?;
    let mut val = handle_rest_response(resp).await?;
    if let Some(arr) = val.as_array_mut()
        && first == "repo"
        && second == "list"
    {
        arr.retain(|item| {
            let name = item
                .get("full_name")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            check_cloud_scope_target(asset, name).is_ok()
        });
    }
    Ok(val)
}

async fn exec_oracle(
    client: &reqwest::Client,
    base: &str,
    asset: &CliAsset,
    cfg: &OfflineCloudAdapterConfig,
    secret: &CloudOfflineSecretMaterial,
    args: &[String],
) -> std::result::Result<Value, String> {
    let (Some(tenancy), Some(user), Some(fp), Some(pem)) = (
        cfg.oci_tenancy_ocid.as_deref().filter(|s| !s.trim().is_empty()),
        cfg.oci_user_ocid.as_deref().filter(|s| !s.trim().is_empty()),
        cfg.oci_fingerprint.as_deref().filter(|s| !s.trim().is_empty()),
        secret.oci_private_key_pem.as_deref().filter(|s| !s.trim().is_empty()),
    ) else {
        return Err("credential-missing".into());
    };
    let joined = args.join(" ").to_ascii_lowercase();
    if joined.contains("api-key") || joined.contains("auth-token") || joined.contains("customer-secret-key") {
        return Err("redline-credential-denied".into());
    }
    let first = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str).unwrap_or("");
    let third = args.get(2).map(String::as_str).unwrap_or("");

    let url_str = match (first, second, third) {
        ("iam", "compartment", "list") => {
            format!("{base}/20160918/compartments?compartmentId={tenancy}")
        }
        ("compute", "instance", "list") => {
            let comp = flag_value(args, &["--compartment-id", "-c"])
                .unwrap_or_else(|| tenancy.to_string());
            format!("{base}/20160918/instances?compartmentId={comp}")
        }
        ("compute", "instance", "get") => {
            let id = flag_value(args, &["--instance-id"])
                .ok_or_else(|| "target-required".to_string())?;
            check_cloud_scope_target(asset, &id)?;
            format!("{base}/20160918/instances/{id}")
        }
        _ => return Err("operation-unsupported".into()),
    };

    let url = Url::parse(&url_str).map_err(|_| "invalid-api-base-url".to_string())?;
    let date = rfc1123_date_now();
    let (auth_hdr, _) = sign_oci_request(&Method::GET, &url, &date, None, tenancy, user, fp, pem)?;
    let resp = client
        .get(url)
        .header("Date", date)
        .header("Authorization", auth_hdr)
        .send()
        .await
        .map_err(|_| "upstream-unreachable".to_string())?;
    let mut val = handle_rest_response(resp).await?;
    if let Some(arr) = val.as_array_mut()
        && first == "compute"
        && second == "instance"
        && third == "list"
    {
        arr.retain(|item| {
            let id = item
                .get("id")
                .or_else(|| item.get("displayName"))
                .and_then(Value::as_str)
                .unwrap_or("");
            check_cloud_scope_target(asset, id).is_ok()
        });
    }
    Ok(val)
}
