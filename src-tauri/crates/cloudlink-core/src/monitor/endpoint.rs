//! P15e 网站与接口检查：
//! - 用户选定检查目标、检查位置（本机 `local` / 远端探针 `probe:<assetId>` / Hub `hub`）与预期状态码；
//! - 记录 HTTP 状态、延迟（ms）与 TLS 证书剩余天数（复用锁文件内置 `rustls` + 纯 Rust ASN.1 DER `notAfter` 解析，零新依赖）；
//! - 严格区分检查端失联（`checker-offline`）与目标失败（`target-failed`）/ 超时（`timeout`）/ 证书临期（`cert-expiring`）；
//! - 分别呈现本机与外部检查结果，按实际检查覆盖区间与缺口统计。

use std::collections::HashMap;
use std::time::Duration;

use ulid::Ulid;

use crate::db::Db;
use crate::error::Result;
use crate::model::monitor::{
    EndpointCheckLocation, EndpointCheckOutcome, EndpointCheckResult, EndpointLocationKind, EndpointOverviewItem,
    MonitorEndpoint,
};
use crate::monitor::lifecycle::{ProbeSshTransport, RemoteSshTarget};

pub const CERT_WARNING_DAYS: i64 = 14;

pub fn is_valid_endpoint_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    match url::Url::parse(trimmed) {
        Ok(u) => matches!(u.scheme(), "http" | "https") && u.host_str().is_some(),
        Err(_) => false,
    }
}

/// 可注入的端点检查器：单测使用确定性模拟实现，不触碰外网。
pub trait EndpointChecker: Send + Sync {
    fn check_local(&self, endpoint: &MonitorEndpoint, location: &EndpointCheckLocation) -> EndpointCheckResult;
    fn check_probe_ssh(
        &self,
        endpoint: &MonitorEndpoint,
        location: &EndpointCheckLocation,
        transport: &dyn ProbeSshTransport,
        target: &RemoteSshTarget,
    ) -> EndpointCheckResult;
}

#[derive(Debug, Default)]
pub struct SystemEndpointChecker;

impl EndpointChecker for SystemEndpointChecker {
    fn check_local(&self, endpoint: &MonitorEndpoint, location: &EndpointCheckLocation) -> EndpointCheckResult {
        #[cfg(test)]
        {
            EndpointCheckResult {
                check_id: format!("chk_{}", Ulid::generate()),
                endpoint_id: endpoint.id.clone(),
                location_id: location.id.clone(),
                location_kind: location.kind,
                location_label: location.label.clone(),
                outcome: EndpointCheckOutcome::CheckerOffline,
                http_status: None,
                latency_ms: None,
                cert_expires_at: None,
                cert_days_remaining: None,
                error: Some("test-harness-network-disabled".into()),
                checked_at: crate::time::now_rfc3339(),
                checked_at_ms: crate::time::now_secs() * 1000,
            }
        }
        #[cfg(not(test))]
        {
            run_real_local_http_check(endpoint, location)
        }
    }

    fn check_probe_ssh(
        &self,
        endpoint: &MonitorEndpoint,
        location: &EndpointCheckLocation,
        transport: &dyn ProbeSshTransport,
        target: &RemoteSshTarget,
    ) -> EndpointCheckResult {
        run_remote_probe_endpoint_check(endpoint, location, transport, target)
    }
}

#[cfg(not(test))]
fn run_real_local_http_check(endpoint: &MonitorEndpoint, location: &EndpointCheckLocation) -> EndpointCheckResult {
    let checked_at_ms = crate::time::now_secs() * 1000;
    let checked_at = crate::time::now_rfc3339();
    let check_id = format!("chk_{}", Ulid::generate());

    let timeout = Duration::from_millis(u64::from(endpoint.timeout_ms.clamp(1_000, 30_000)));
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            return EndpointCheckResult {
                check_id,
                endpoint_id: endpoint.id.clone(),
                location_id: location.id.clone(),
                location_kind: location.kind,
                location_label: location.label.clone(),
                outcome: EndpointCheckOutcome::CheckerOffline,
                http_status: None,
                latency_ms: None,
                cert_expires_at: None,
                cert_days_remaining: None,
                error: Some(format!("runtime-init-failed: {e}")),
                checked_at,
                checked_at_ms,
            };
        }
    };

    rt.block_on(async move {
        let parsed = match url::Url::parse(&endpoint.url) {
            Ok(u) => u,
            Err(_) => {
                return EndpointCheckResult {
                    check_id,
                    endpoint_id: endpoint.id.clone(),
                    location_id: location.id.clone(),
                    location_kind: location.kind,
                    location_label: location.label.clone(),
                    outcome: EndpointCheckOutcome::TargetFailed,
                    http_status: None,
                    latency_ms: None,
                    cert_expires_at: None,
                    cert_days_remaining: None,
                    error: Some("invalid-url".into()),
                    checked_at,
                    checked_at_ms,
                };
            }
        };

        let cert_info = if parsed.scheme() == "https" {
            let host = parsed.host_str().unwrap_or_default().to_string();
            let port = parsed.port_or_known_default().unwrap_or(443);
            fetch_tls_cert_expiry(&host, port, timeout).await
        } else {
            None
        };

        let client = {
            crate::remote::ensure_tls_provider();
            match reqwest::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::limited(5))
                .user_agent("CloudLink-HealthCheck/1.0")
                .build()
            {
                Ok(c) => c,
                Err(e) => {
                    return EndpointCheckResult {
                        check_id,
                        endpoint_id: endpoint.id.clone(),
                        location_id: location.id.clone(),
                        location_kind: location.kind,
                        location_label: location.label.clone(),
                        outcome: EndpointCheckOutcome::CheckerOffline,
                        http_status: None,
                        latency_ms: None,
                        cert_expires_at: cert_info.as_ref().map(|c| c.0.clone()),
                        cert_days_remaining: cert_info.as_ref().map(|c| c.1),
                        error: Some(format!("client-init-failed: {e}")),
                        checked_at,
                        checked_at_ms,
                    };
                }
            }
        };

        let started = std::time::Instant::now();
        match client.get(endpoint.url.as_str()).send().await {
            Ok(resp) => {
                let latency_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
                let code = resp.status().as_u16();
                let cert_expiring = cert_info.as_ref().is_some_and(|(_, days)| *days <= CERT_WARNING_DAYS);
                let outcome = if code != endpoint.expected_status {
                    EndpointCheckOutcome::TargetFailed
                } else if cert_expiring {
                    EndpointCheckOutcome::CertExpiring
                } else {
                    EndpointCheckOutcome::Ok
                };
                let error = if code != endpoint.expected_status {
                    Some(format!("expected-status-{}-got-{code}", endpoint.expected_status))
                } else if cert_expiring {
                    Some("tls-certificate-expiring".into())
                } else {
                    None
                };
                EndpointCheckResult {
                    check_id,
                    endpoint_id: endpoint.id.clone(),
                    location_id: location.id.clone(),
                    location_kind: location.kind,
                    location_label: location.label.clone(),
                    outcome,
                    http_status: Some(code),
                    latency_ms: Some(latency_ms),
                    cert_expires_at: cert_info.as_ref().map(|c| c.0.clone()),
                    cert_days_remaining: cert_info.as_ref().map(|c| c.1),
                    error,
                    checked_at,
                    checked_at_ms,
                }
            }
            Err(e) => {
                let latency_ms = started.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
                let outcome = if e.is_timeout() {
                    EndpointCheckOutcome::Timeout
                } else {
                    EndpointCheckOutcome::TargetFailed
                };
                EndpointCheckResult {
                    check_id,
                    endpoint_id: endpoint.id.clone(),
                    location_id: location.id.clone(),
                    location_kind: location.kind,
                    location_label: location.label.clone(),
                    outcome,
                    http_status: None,
                    latency_ms: Some(latency_ms),
                    cert_expires_at: cert_info.as_ref().map(|c| c.0.clone()),
                    cert_days_remaining: cert_info.as_ref().map(|c| c.1),
                    error: Some(if e.is_timeout() { "request-timeout".into() } else { "connection-failed".into() }),
                    checked_at,
                    checked_at_ms,
                }
            }
        }
    })
}

/// 通过选定远端服务器（SSH）发起只读外部 HTTP + 证书检查；若 SSH 不可达，明确返回 `checker-offline`。
pub fn run_remote_probe_endpoint_check(
    endpoint: &MonitorEndpoint,
    location: &EndpointCheckLocation,
    transport: &dyn ProbeSshTransport,
    target: &RemoteSshTarget,
) -> EndpointCheckResult {
    let checked_at_ms = crate::time::now_secs() * 1000;
    let checked_at = crate::time::now_rfc3339();
    let check_id = format!("chk_{}", Ulid::generate());

    if !is_valid_endpoint_url(&endpoint.url) {
        return EndpointCheckResult {
            check_id,
            endpoint_id: endpoint.id.clone(),
            location_id: location.id.clone(),
            location_kind: location.kind,
            location_label: location.label.clone(),
            outcome: EndpointCheckOutcome::TargetFailed,
            http_status: None,
            latency_ms: None,
            cert_expires_at: None,
            cert_days_remaining: None,
            error: Some("invalid-url".into()),
            checked_at,
            checked_at_ms,
        };
    }

    let timeout_secs = endpoint.timeout_ms.div_ceil(1000).clamp(2, 30);
    let parsed = url::Url::parse(&endpoint.url).ok();
    let tls_host = parsed
        .as_ref()
        .filter(|u| u.scheme() == "https")
        .and_then(|u| u.host_str())
        .map(str::to_string);
    let tls_port = parsed
        .as_ref()
        .and_then(|u| u.port_or_known_default())
        .unwrap_or(443);

    let safe_url = endpoint.url.replace('\'', "");
    let cert_snippet = if let Some(host) = tls_host {
        let safe_host = host.replace('\'', "");
        format!(
            "if command -v openssl >/dev/null 2>&1; then \
             END=$(echo | openssl s_client -connect '{safe_host}:{tls_port}' -servername '{safe_host}' 2>/dev/null | openssl x509 -noout -enddate 2>/dev/null | sed 's/^notAfter=//'); \
             if [ -n \"$END\" ]; then EPOCH=$(date -u -d \"$END\" +%s 2>/dev/null || echo ''); echo \"CERT_EPOCH=$EPOCH\"; fi; \
             fi\n"
        )
    } else {
        String::new()
    };

    let script = format!(
        "if command -v curl >/dev/null 2>&1; then \
         OUT=$(curl -sS -o /dev/null -w '%{{http_code}}\\t%{{time_total}}' --max-time {timeout_secs} -- '{safe_url}' 2>&1); \
         RC=$?; echo \"CURL_RC=$RC\"; echo \"CURL_OUT=$OUT\"; \
         else echo \"NO_CURL\"; fi\n{cert_snippet}"
    );

    match transport.run_remote(
        target,
        "sh -s",
        script.as_bytes(),
        Duration::from_secs(u64::from(timeout_secs) + 8),
    ) {
        Ok(out) => {
            if out.exit_code == 255 {
                // OpenSSH transport failure => checker offline, NOT target failure!
                return EndpointCheckResult {
                    check_id,
                    endpoint_id: endpoint.id.clone(),
                    location_id: location.id.clone(),
                    location_kind: location.kind,
                    location_label: location.label.clone(),
                    outcome: EndpointCheckOutcome::CheckerOffline,
                    http_status: None,
                    latency_ms: None,
                    cert_expires_at: None,
                    cert_days_remaining: None,
                    error: Some("checker-ssh-unreachable".into()),
                    checked_at,
                    checked_at_ms,
                };
            }
            let stdout_str = String::from_utf8_lossy(&out.stdout);
            parse_remote_endpoint_output(endpoint, location, &stdout_str, check_id, checked_at, checked_at_ms)
        }
        Err(_) => EndpointCheckResult {
            check_id,
            endpoint_id: endpoint.id.clone(),
            location_id: location.id.clone(),
            location_kind: location.kind,
            location_label: location.label.clone(),
            outcome: EndpointCheckOutcome::CheckerOffline,
            http_status: None,
            latency_ms: None,
            cert_expires_at: None,
            cert_days_remaining: None,
            error: Some("checker-ssh-unreachable".into()),
            checked_at,
            checked_at_ms,
        },
    }
}

pub fn parse_remote_endpoint_output(
    endpoint: &MonitorEndpoint,
    location: &EndpointCheckLocation,
    stdout: &str,
    check_id: String,
    checked_at: String,
    checked_at_ms: i64,
) -> EndpointCheckResult {
    let mut curl_rc: Option<i32> = None;
    let mut curl_out = String::new();
    let mut no_curl = false;
    let mut cert_epoch: Option<i64> = None;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed == "NO_CURL" {
            no_curl = true;
        } else if let Some(v) = trimmed.strip_prefix("CURL_RC=") {
            curl_rc = v.trim().parse::<i32>().ok();
        } else if let Some(v) = trimmed.strip_prefix("CURL_OUT=") {
            curl_out = v.trim().to_string();
        } else if let Some(v) = trimmed.strip_prefix("CERT_EPOCH=") {
            cert_epoch = v.trim().parse::<i64>().ok();
        }
    }

    let now_secs = checked_at_ms / 1000;
    let cert_expires_at = cert_epoch.map(crate::time::format_rfc3339);
    let cert_days_remaining = cert_epoch.map(|e| (e - now_secs) / 86_400);

    if no_curl {
        return EndpointCheckResult {
            check_id,
            endpoint_id: endpoint.id.clone(),
            location_id: location.id.clone(),
            location_kind: location.kind,
            location_label: location.label.clone(),
            outcome: EndpointCheckOutcome::CheckerOffline,
            http_status: None,
            latency_ms: None,
            cert_expires_at,
            cert_days_remaining,
            error: Some("checker-curl-missing".into()),
            checked_at,
            checked_at_ms,
        };
    }

    if curl_rc == Some(28) {
        return EndpointCheckResult {
            check_id,
            endpoint_id: endpoint.id.clone(),
            location_id: location.id.clone(),
            location_kind: location.kind,
            location_label: location.label.clone(),
            outcome: EndpointCheckOutcome::Timeout,
            http_status: None,
            latency_ms: Some(endpoint.timeout_ms),
            cert_expires_at,
            cert_days_remaining,
            error: Some("request-timeout".into()),
            checked_at,
            checked_at_ms,
        };
    }

    let parts: Vec<&str> = curl_out.split('\t').collect();
    let http_status = parts.first().and_then(|s| s.parse::<u16>().ok()).filter(|&c| c > 0);
    let latency_ms = parts
        .get(1)
        .and_then(|s| s.parse::<f64>().ok())
        .map(|sec| (sec * 1000.0).round() as u32);

    let cert_expiring = cert_days_remaining.is_some_and(|d| d <= CERT_WARNING_DAYS);
    let (outcome, error) = match (curl_rc, http_status) {
        (Some(0), Some(code)) if code == endpoint.expected_status && cert_expiring => (
            EndpointCheckOutcome::CertExpiring,
            Some("tls-certificate-expiring".into()),
        ),
        (Some(0), Some(code)) if code == endpoint.expected_status => (EndpointCheckOutcome::Ok, None),
        (_, Some(code)) => (
            EndpointCheckOutcome::TargetFailed,
            Some(format!("expected-status-{}-got-{code}", endpoint.expected_status)),
        ),
        _ => (EndpointCheckOutcome::TargetFailed, Some("connection-failed".into())),
    };

    EndpointCheckResult {
        check_id,
        endpoint_id: endpoint.id.clone(),
        location_id: location.id.clone(),
        location_kind: location.kind,
        location_label: location.label.clone(),
        outcome,
        http_status,
        latency_ms,
        cert_expires_at,
        cert_days_remaining,
        error,
        checked_at,
        checked_at_ms,
    }
}

impl EndpointCheckLocation {
    pub fn owner<'a>(&'a self, legacy_owner: Option<&'a str>) -> Option<&'a str> {
        match self.kind {
            EndpointLocationKind::Local => self.asset_id.as_deref().or(legacy_owner),
            _ => self.asset_id.as_deref(),
        }
    }
}

/// Filter before computing the summary, history and coverage. Only legacy local checks inherit a site owner.
pub fn scoped_endpoint(mut ep: MonitorEndpoint, allowed: impl Fn(&str) -> bool) -> Option<MonitorEndpoint> {
    let owner = ep.asset_id.as_deref();
    ep.locations.retain(|loc| loc.owner(owner).is_some_and(&allowed));
    if ep.locations.is_empty() {
        return None;
    }
    if !owner.is_some_and(allowed) {
        ep.asset_id = None;
    }
    ep.project_id = None;
    Some(ep)
}

/// 组装单个网站/接口的本机 + 外部检查摘要、覆盖率与缺口计数。
pub fn build_endpoint_overview(
    db: &Db,
    endpoint: MonitorEndpoint,
    from_ms: i64,
    to_ms: i64,
) -> Result<EndpointOverviewItem> {
    let recent_checks = db.visible_endpoint_checks(&endpoint, from_ms, to_ms)?;
    let mut latest_by_loc: HashMap<String, EndpointCheckResult> = HashMap::new();
    for chk in &recent_checks {
        let replace = latest_by_loc
            .get(&chk.location_id)
            .is_none_or(|prev| chk.checked_at_ms >= prev.checked_at_ms);
        if replace {
            latest_by_loc.insert(chk.location_id.clone(), chk.clone());
        }
    }

    let mut latest_local = None;
    let mut latest_external = Vec::new();
    for (_, chk) in latest_by_loc {
        if chk.location_kind == EndpointLocationKind::Local {
            latest_local = Some(chk);
        } else {
            latest_external.push(chk);
        }
    }
    latest_external.sort_by(|a, b| a.location_label.cmp(&b.location_label));

    // Gap & coverage calculation over actual observed checks
    let expected_gap_threshold_ms = i64::from(endpoint.interval_secs.max(30)) * 2_000;
    let mut gap_count = 0u32;
    let mut ok_count = 0u32;
    let mut valid_count = 0u32;
    let mut prev_ms_by_loc: HashMap<&str, i64> = HashMap::new();

    for chk in &recent_checks {
        if let Some(prev) = prev_ms_by_loc.insert(&chk.location_id, chk.checked_at_ms)
            && chk.checked_at_ms.saturating_sub(prev) > expected_gap_threshold_ms
        {
            gap_count += 1;
        }
        if chk.outcome != EndpointCheckOutcome::CheckerOffline {
            valid_count += 1;
            if matches!(
                chk.outcome,
                EndpointCheckOutcome::Ok | EndpointCheckOutcome::CertExpiring
            ) {
                ok_count += 1;
            }
        }
    }

    let coverage_ratio = if valid_count == 0 {
        0.0
    } else {
        f64::from(ok_count) / f64::from(valid_count)
    };

    let mut recent_checks = recent_checks;
    recent_checks.drain(..recent_checks.len().saturating_sub(200));
    Ok(EndpointOverviewItem {
        endpoint,
        latest_local,
        latest_external,
        recent_checks,
        coverage_ratio,
        gap_count,
    })
}

/// 仅用于只读抓取对端叶证书 `notAfter` 的握手观察器（该独立连接不发送任何应用层数据；真实 HTTP 请求由 `reqwest` 完整校验证书链）。
#[cfg(not(test))]
#[derive(Debug)]
struct LeafCertObserverVerifier {
    leaf_der: std::sync::Mutex<Option<Vec<u8>>>,
}

#[cfg(not(test))]
impl rustls::client::danger::ServerCertVerifier for LeafCertObserverVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if let Ok(mut guard) = self.leaf_der.lock() {
            *guard = Some(end_entity.as_ref().to_vec());
        }
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// 通过 `tokio-rustls` 只读握手抓取对端叶证书并解析 X.509 `notAfter`（零额外依赖）。
#[cfg(not(test))]
async fn fetch_tls_cert_expiry(host: &str, port: u16, timeout: Duration) -> Option<(String, i64)> {
    use std::sync::Arc;
    use rustls::pki_types::ServerName;
    use tokio::net::TcpStream;
    use tokio_rustls::TlsConnector;

    let server_name = ServerName::try_from(host.to_string()).ok()?;
    let observer = Arc::new(LeafCertObserverVerifier {
        leaf_der: std::sync::Mutex::new(None),
    });
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .ok()?
        .dangerous()
        .with_custom_certificate_verifier(observer.clone())
        .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    let stream = tokio::time::timeout(timeout, TcpStream::connect((host, port)))
        .await
        .ok()?
        .ok()?;
    let _tls = tokio::time::timeout(timeout, connector.connect(server_name, stream))
        .await
        .ok()?
        .ok()?;
    let leaf = observer.leaf_der.lock().ok()?.clone()?;
    let epoch = parse_x509_not_after_epoch(&leaf)?;
    let days = (epoch - crate::time::now_secs()) / 86_400;
    Some((crate::time::format_rfc3339(epoch), days))
}

/// 纯 Rust 最小 ASN.1 DER X.509 `TBSCertificate.validity.notAfter` 解析器（支持 UTCTime 与 GeneralizedTime）。
pub fn parse_x509_not_after_epoch(der: &[u8]) -> Option<i64> {
    let (cert_body, _) = read_der_tlv(der, 0x30)?;
    let (tbs_body, _) = read_der_tlv(cert_body, 0x30)?;
    let mut rest = tbs_body;
    // Optional [0] EXPLICIT version
    if rest.first() == Some(&0xA0) {
        let (_, next) = read_der_any(rest)?;
        rest = next;
    }
    // serialNumber (INTEGER)
    let (_, next) = read_der_any(rest)?;
    // signature (AlgorithmIdentifier)
    let (_, next) = read_der_any(next)?;
    // issuer (Name)
    let (_, next) = read_der_any(next)?;
    // validity (SEQUENCE { notBefore, notAfter })
    let (validity_body, _) = read_der_tlv(next, 0x30)?;
    // skip notBefore
    let (_, after_before) = read_der_any(validity_body)?;
    let tag = *after_before.first()?;
    let (time_bytes, _) = read_der_tlv(after_before, tag)?;
    let s = std::str::from_utf8(time_bytes).ok()?;
    match tag {
        0x17 => parse_asn1_utc_time(s),
        0x18 => parse_asn1_generalized_time(s),
        _ => None,
    }
}

fn read_der_any(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let tag = *input.first()?;
    read_der_tlv(input, tag)
}

fn read_der_tlv(input: &[u8], expected_tag: u8) -> Option<(&[u8], &[u8])> {
    if input.len() < 2 || input[0] != expected_tag {
        return None;
    }
    let first_len = input[1];
    let (len, header_len) = if first_len & 0x80 == 0 {
        (usize::from(first_len), 2usize)
    } else {
        let n_bytes = usize::from(first_len & 0x7F);
        if n_bytes == 0 || n_bytes > 4 || input.len() < 2 + n_bytes {
            return None;
        }
        let mut len = 0usize;
        for &b in &input[2..2 + n_bytes] {
            len = (len << 8) | usize::from(b);
        }
        (len, 2 + n_bytes)
    };
    let end = header_len.checked_add(len)?;
    if input.len() < end {
        return None;
    }
    Some((&input[header_len..end], &input[end..]))
}

fn parse_asn1_utc_time(s: &str) -> Option<i64> {
    // YYMMDDHHMMSSZ
    if s.len() < 13 || !s.ends_with('Z') {
        return None;
    }
    let yy: i32 = s[0..2].parse().ok()?;
    let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
    let month: u32 = s[2..4].parse().ok()?;
    let day: u32 = s[4..6].parse().ok()?;
    let hour: u32 = s[6..8].parse().ok()?;
    let min: u32 = s[8..10].parse().ok()?;
    let sec: u32 = s[10..12].parse().ok()?;
    ymd_hms_to_epoch(year, month, day, hour, min, sec)
}

fn parse_asn1_generalized_time(s: &str) -> Option<i64> {
    // YYYYMMDDHHMMSSZ
    if s.len() < 15 || !s.ends_with('Z') {
        return None;
    }
    let year: i32 = s[0..4].parse().ok()?;
    let month: u32 = s[4..6].parse().ok()?;
    let day: u32 = s[6..8].parse().ok()?;
    let hour: u32 = s[8..10].parse().ok()?;
    let min: u32 = s[10..12].parse().ok()?;
    let sec: u32 = s[12..14].parse().ok()?;
    ymd_hms_to_epoch(year, month, day, hour, min, sec)
}

fn ymd_hms_to_epoch(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    // Howard Hinnant civil-from-days inverse algorithm (UTC)
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    Some(days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn der_wrap(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if body.len() < 128 {
            out.push(body.len() as u8);
        } else {
            out.push(0x82);
            out.push((body.len() >> 8) as u8);
            out.push((body.len() & 0xFF) as u8);
        }
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn parses_x509_validity_not_after_utctime_and_generalized_time() {
        let not_before = der_wrap(0x17, b"260101000000Z");
        let not_after = der_wrap(0x17, b"270615120000Z");
        let mut validity_inner = not_before;
        validity_inner.extend_from_slice(&not_after);
        let validity = der_wrap(0x30, &validity_inner);

        let mut tbs_inner = der_wrap(0xA0, &der_wrap(0x02, &[2]));
        tbs_inner.extend_from_slice(&der_wrap(0x02, &[1]));
        tbs_inner.extend_from_slice(&der_wrap(0x30, &[]));
        tbs_inner.extend_from_slice(&der_wrap(0x30, &[]));
        tbs_inner.extend_from_slice(&validity);
        let cert = der_wrap(0x30, &der_wrap(0x30, &tbs_inner));

        let epoch = parse_x509_not_after_epoch(&cert).expect("parse notAfter");
        assert_eq!(crate::time::format_rfc3339(epoch), "2027-06-15T12:00:00Z");
    }

    #[test]
    fn distinguishes_checker_offline_vs_target_failed_vs_timeout_vs_cert_expiring() {
        let ep = MonitorEndpoint {
            id: "ep_1".into(),
            name: "API".into(),
            url: "https://api.example.com/health".into(),
            asset_id: None,
            project_id: None,
            expected_status: 200,
            timeout_ms: 5000,
            interval_secs: 60,
            locations: vec![],
            enabled: true,
            created_at: "2026-12-19T00:00:00Z".into(),
            updated_at: "2026-12-19T00:00:00Z".into(),
        };
        let loc = EndpointCheckLocation {
            id: "probe:srv1".into(),
            kind: EndpointLocationKind::Probe,
            label: "香港边缘节点".into(),
            asset_id: Some("srv1".into()),
        };
        let now_ms = 1_760_000_000_000i64;

        let ok = parse_remote_endpoint_output(
            &ep,
            &loc,
            "CURL_RC=0\nCURL_OUT=200\t0.042\nCERT_EPOCH=1765000000\n",
            "c1".into(),
            "2026-12-19T00:00:00Z".into(),
            now_ms,
        );
        assert_eq!(ok.outcome, EndpointCheckOutcome::Ok);
        assert_eq!(ok.http_status, Some(200));
        assert_eq!(ok.latency_ms, Some(42));

        let expiring = parse_remote_endpoint_output(
            &ep,
            &loc,
            &format!("CURL_RC=0\nCURL_OUT=200\t0.055\nCERT_EPOCH={}\n", now_ms / 1000 + 5 * 86_400),
            "c2".into(),
            "2026-12-19T00:00:00Z".into(),
            now_ms,
        );
        assert_eq!(expiring.outcome, EndpointCheckOutcome::CertExpiring);
        assert_eq!(expiring.cert_days_remaining, Some(5));

        let failed = parse_remote_endpoint_output(
            &ep,
            &loc,
            "CURL_RC=0\nCURL_OUT=502\t0.320\n",
            "c3".into(),
            "2026-12-19T00:00:00Z".into(),
            now_ms,
        );
        assert_eq!(failed.outcome, EndpointCheckOutcome::TargetFailed);

        let timeout = parse_remote_endpoint_output(
            &ep,
            &loc,
            "CURL_RC=28\nCURL_OUT=000\t5.000\n",
            "c4".into(),
            "2026-12-19T00:00:00Z".into(),
            now_ms,
        );
        assert_eq!(timeout.outcome, EndpointCheckOutcome::Timeout);

        let missing = parse_remote_endpoint_output(
            &ep,
            &loc,
            "NO_CURL\n",
            "c5".into(),
            "2026-12-19T00:00:00Z".into(),
            now_ms,
        );
        assert_eq!(missing.outcome, EndpointCheckOutcome::CheckerOffline);
    }
}
