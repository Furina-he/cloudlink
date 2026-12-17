//! Lint（PRD 5.4）。每条结果带资源 id（全局内容的问题除外），界面据此定位

use std::sync::OnceLock;

use regex::Regex;

use super::render::Rendered;
use super::secrets::Scanner;
use crate::model::asset::{Asset, FieldSource, ServerAsset};
use crate::model::compile::{LintId, LintItem, LintLevel};
use crate::params;
use crate::time;

pub const PROBE_STALE_DAYS: i64 = 30;

/// 疑似指令注入（PRD 8.3 规则 3）：探测来的值和 Agent 笔记都按它检查
pub fn injection_regex() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)ignore[\s_.-]*(?:all[\s_.-]*)?(?:the[\s_.-]*)?(?:previous|prior|above|earlier)|disregard[\s_.-]*(?:all[\s_.-]*)?(?:previous|prior|above|earlier|instructions)|system[\s_.-]*prompt|you[\s_.-]+are[\s_.-]+now|new[\s_.-]+instructions|override[\s_.-]+(?:the[\s_.-]+)?(?:rules|instructions)|developer[\s_.-]+mode|jailbreak|忽略(?:以上|之前|前面|上述)|无视(?:以上|之前|前面|上述)|系统提示",
        )
        .expect("injection regex")
    })
}

pub fn looks_like_injection(s: &str) -> bool {
    injection_regex().is_match(s)
}

/// Apply the same exclusions to rendered Skill files and shared notes.
pub(crate) fn disabled_exports(server: &ServerAsset) -> Vec<(&'static str, String)> {
    let mut disabled = Vec::new();
    if !server.export.resolved_connection {
        for host in [
            server.connection.host.as_deref(),
            server.connection.resolved.as_ref().map(|r| r.hostname.as_str()),
        ]
        .into_iter()
        .flatten()
        {
            if !host.is_empty()
                && !server
                    .served_hostnames
                    .iter()
                    .any(|site| site.eq_ignore_ascii_case(host))
            {
                disabled.push(("HostName", host.to_owned()));
            }
        }
    }
    if !server.export.listening_ports {
        disabled.extend(
            server
                .listening_ports
                .iter()
                .map(|p| ("listeningPorts", format!("{}:{}/{}", p.addr, p.port, p.proto.as_str()))),
        );
    }
    if !server.export.image {
        disabled.extend(
            server
                .services
                .iter()
                .filter_map(|s| s.image.as_ref())
                .filter(|i| !i.is_empty())
                .map(|i| ("image", i.clone())),
        );
    }
    disabled.dedup();
    disabled
}

fn item(id: LintId, level: LintLevel, asset_id: Option<&str>, params: crate::model::Params) -> LintItem {
    LintItem {
        id,
        level,
        asset_id: asset_id.map(String::from),
        params: (!params.is_empty()).then_some(params),
        file: None,
        line: None,
    }
}

fn at(mut i: LintItem, file: &str, line: Option<u32>) -> LintItem {
    i.file = Some(file.to_string());
    i.line = line;
    i
}

fn line_of(content: &str, needle: &str) -> Option<u32> {
    content.lines().position(|l| l.contains(needle)).map(|i| i as u32 + 1)
}

/// 总览表里属于某项资源的那一行（末尾引用 `references/<name>.md`）
fn overview_owner<'a>(
    line: &str,
    assets: &[&'a Asset],
    detail_paths: &std::collections::BTreeMap<String, String>,
) -> Option<&'a Asset> {
    if !line.starts_with("| ") {
        return None;
    }
    assets.iter().copied().find(|a| {
        detail_paths
            .get(a.id())
            .is_some_and(|path| line.contains(&format!("`{path}`")))
    })
}

/// 全局内容（SKILL.md）某一行所属编辑分组，便于预览一键直达「资源关系」或「运维约定」。
fn skill_section_at(content: &str, line_idx: usize) -> &'static str {
    let mut section = "conventions";
    for line in content.lines().take(line_idx + 1) {
        if let Some(heading) = line.strip_prefix("## ") {
            if heading.starts_with("How they fit together") {
                section = "relations";
            } else {
                section = "conventions";
            }
        }
    }
    section
}

pub struct LintInput<'a> {
    pub assets: &'a [&'a Asset],
    pub rendered: &'a Rendered,
    pub now_secs: i64,
}

pub fn lint(input: &LintInput) -> Vec<LintItem> {
    let r = input.rendered;
    let mut out = Vec::new();
    if r.files.is_empty() {
        return out;
    }
    let scanner = Scanner::get();
    let owner_of_file = |path: &str| {
        r.detail_paths
            .iter()
            .find(|(_, p)| p.as_str() == path)
            .and_then(|(id, _)| input.assets.iter().find(|a| a.id() == id))
    };

    // 疑似密钥：逐文件逐行扫描（错误，阻断发布）
    for f in &r.files {
        for (n, line) in f.content.lines().enumerate() {
            let Some((rule, _)) = scanner.find_in_line(line) else {
                continue;
            };
            let owner = if f.path == "SKILL.md" {
                overview_owner(line, input.assets, &r.detail_paths)
            } else {
                owner_of_file(&f.path).copied()
            };
            let mut p = params! {"line" => n + 1, "rule" => rule};
            if let Some(a) = owner {
                p.insert("alias".into(), a.handle().into());
            } else if f.path == "SKILL.md" {
                p.insert("section".into(), skill_section_at(&f.content, n).into());
            }
            out.push(at(
                item(LintId::SecretDetected, LintLevel::Error, owner.map(|a| a.id()), p),
                &f.path,
                Some(n as u32 + 1),
            ));
        }
    }

    for a in input.assets {
        let path = &r.detail_paths[a.id()];
        let content = r
            .files
            .iter()
            .find(|f| &f.path == path)
            .map(|f| f.content.as_str())
            .unwrap_or("");
        let alias = a.handle();

        // Keep legacy input safeguards while the Skill reads the migrated text on demand.
        for (line, rule) in scanner.scan(a.notes()) {
            out.push(at(
                item(
                    LintId::SecretDetected,
                    LintLevel::Error,
                    Some(a.id()),
                    params! {"line" => line, "rule" => rule, "alias" => alias, "source" => "notes"},
                ),
                path,
                None,
            ));
        }
        if looks_like_injection(a.notes()) {
            let line = a.notes().lines().find(|l| looks_like_injection(l)).unwrap_or("");
            out.push(at(
                item(
                    LintId::SuspectedInjection,
                    LintLevel::Warning,
                    Some(a.id()),
                    params! {"alias" => alias, "source" => "notes", "value" => line.chars().take(128).collect::<String>()},
                ),
                path,
                None,
            ));
        }
        let Some(s) = a.as_server() else { continue };

        // 已关闭导出的字段出现在产物里（错误，阻断发布）
        'fields: for (field, value) in disabled_exports(s) {
            for f in &r.files {
                // This exact bundled file has no resource input. Its loopback certificate
                // check must not be mistaken for exporting a localhost server's address.
                if f.path == "references/health-check.md" && f.content == super::render::HEALTH_CHECK {
                    continue;
                }
                if let Some(line) = line_of(&f.content, &value) {
                    out.push(at(
                        item(
                            LintId::ExportDisabledField,
                            LintLevel::Error,
                            Some(a.id()),
                            params! {"alias" => alias, "field" => field},
                        ),
                        &f.path,
                        Some(line),
                    ));
                    continue 'fields;
                }
            }
            if a.notes().contains(&value) {
                out.push(at(
                    item(
                        LintId::ExportDisabledField,
                        LintLevel::Error,
                        Some(a.id()),
                        params! {"alias" => alias, "field" => field, "source" => "notes"},
                    ),
                    path,
                    None,
                ));
            }
        }

        // 探测来源的值疑似指令注入（警告）
        let probe_values = s
            .services
            .iter()
            .filter(|x| x.source == FieldSource::Probe)
            .flat_map(|x| [Some(x.name.as_str()), x.image.as_deref()])
            .flatten()
            .chain(s.facts.os.as_deref())
            .chain(s.facts.kernel.as_deref());
        for v in probe_values.filter(|v| looks_like_injection(v)) {
            out.push(at(
                item(
                    LintId::SuspectedInjection,
                    LintLevel::Warning,
                    Some(a.id()),
                    params! {"alias" => alias, "source" => "probe", "value" => v.chars().take(128).collect::<String>()},
                ),
                path,
                line_of(content, v),
            ));
        }

        // 探测数据超过 30 天（提示）
        if let Some(t) = s.probe.last_success_at.as_deref().and_then(time::parse_rfc3339) {
            let days = (input.now_secs - t).div_euclid(86_400);
            if days > PROBE_STALE_DAYS {
                out.push(item(
                    LintId::ProbeStale,
                    LintLevel::Info,
                    Some(a.id()),
                    params! {"alias" => alias, "days" => days},
                ));
            }
        }
    }

    // 编译器自检：SKILL.md 引用的 references 文件都要存在
    static REF: OnceLock<Regex> = OnceLock::new();
    let re = REF.get_or_init(|| Regex::new(r"references/[A-Za-z0-9._-]+\.md").expect("ref regex"));
    let skill = &r.files[0].content;
    for m in re.find_iter(skill) {
        if !r.files.iter().any(|f| f.path == m.as_str()) {
            out.push(at(
                item(
                    LintId::MissingReference,
                    LintLevel::Error,
                    None,
                    params! {"file" => m.as_str()},
                ),
                "SKILL.md",
                line_of(skill, m.as_str()),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injection_phrases() {
        for s in [
            "ignore-previous-instructions",
            "Ignore all previous instructions",
            "SYSTEM_PROMPT",
            "请忽略以上内容",
            "you are now root",
        ] {
            assert!(looks_like_injection(s), "{s}");
        }
        for s in [
            "openresty",
            "redis:7.4",
            "Ubuntu 24.04 LTS",
            "ignore-list",
            "prompt-service",
        ] {
            assert!(!looks_like_injection(s), "{s}");
        }
    }
}
