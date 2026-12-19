//! P11b 项目与工作区 IPC 协调：稳定 ID、revision 乐观锁、按需元数据扫描与范围过滤。
//! 关联项目与登记工作区绝不修改任何资源的本机分发选择、执行档位或远程授权；删除项目绝不触碰用户本地文件。

use std::collections::BTreeSet;

use super::backend::Backend;
use crate::error::{AppError, Result};
use crate::model::asset::Asset;
use crate::model::misc::{ActivityKind, ActivityMessageId, IpcErrorId};
use crate::model::project::*;
use crate::params;
use crate::projects;

fn validate_project_fields(name: &str, summary: &str) -> Result<(String, String)> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 100 || trimmed.chars().any(char::is_control) {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    if summary.chars().count() > 1000 || summary.contains('\0') {
        return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
    }
    Ok((trimmed.to_string(), summary.trim().to_string()))
}

fn build_links(
    inputs: &[ProjectLinkInput],
    previous: &[ProjectLink],
    assets: &[Asset],
    now: &str,
) -> Result<Vec<ProjectLink>> {
    let mut out = Vec::with_capacity(inputs.len());
    let mut seen_keys = BTreeSet::new();
    for item in inputs {
        if item.asset_id.trim().is_empty() || item.asset_id.len() > 128 {
            return Err(AppError::ipc(IpcErrorId::SettingsInvalid));
        }
        let domain = item
            .domain
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase());
        let subpath = item
            .subpath
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let note = item
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let dedup = (
            item.asset_id.clone(),
            item.scope_item_id.clone(),
            item.role,
            domain.clone(),
        );
        if !seen_keys.insert(dedup) {
            continue;
        }
        let existing = item.id.as_deref().and_then(|id| previous.iter().find(|l| l.id == id));
        out.push(ProjectLink {
            id: existing.map(|l| l.id.clone()).unwrap_or_else(|| crate::new_id("lnk")),
            asset_id: item.asset_id.clone(),
            scope_item_id: item.scope_item_id.clone(),
            scope_item_name: item.scope_item_name.clone(),
            scope_item_kind: item.scope_item_kind,
            domain,
            subpath,
            role: item.role,
            source: item.source,
            evidence: item.evidence.clone(),
            status: item.status,
            verification: ProjectLinkVerification::Valid,
            note,
            created_at: existing
                .map(|l| l.created_at.clone())
                .unwrap_or_else(|| now.to_string()),
            updated_at: now.to_string(),
        });
    }
    projects::verify_project_links(assets, &mut out);
    Ok(out)
}

impl Backend {
    /// 读取全部项目，按当前资源实时计算关联核实状态（只读，不修改资源）。
    pub fn list_projects(&self) -> Result<Vec<Project>> {
        let db = self.database()?;
        let assets = db.list_assets()?;
        let mut list = db.list_projects()?;
        for project in &mut list {
            projects::verify_project_links(&assets, &mut project.links);
        }
        Ok(list)
    }

    /// 供 Skill 编译使用的实时已核实项目列表。
    pub(super) fn verified_projects_for_compile(&self, assets: &[Asset]) -> Result<Vec<Project>> {
        let mut list = self.database()?.list_projects()?;
        for project in &mut list {
            projects::verify_project_links(assets, &mut project.links);
        }
        Ok(list)
    }

    /// 按需检查所选工作区并扫描元数据，结合现有资源关系返回去重后的关联候选。
    pub fn discover_project_candidates(&self, req: ProjectDiscoverRequest) -> Result<ProjectDiscoverResult> {
        let now = crate::time::now_rfc3339();
        let assets = self.list_assets()?;
        let envs = self.contexts(false)?;
        let existing = req
            .project_id
            .as_deref()
            .map(|id| self.database()?.require_project(id))
            .transpose()?;
        let prev_workspaces = existing.as_ref().map(|p| p.workspaces.as_slice()).unwrap_or(&[]);
        let prev_links = existing.as_ref().map(|p| p.links.as_slice()).unwrap_or(&[]);

        let workspaces =
            projects::build_workspaces(&req.workspaces, prev_workspaces, &envs, self.paths.isolated, &now)?;
        let links = build_links(&req.links, prev_links, &assets, &now)?;
        let allowed_hosts = projects::allowed_github_hosts(&assets);

        let mut scans = Vec::new();
        let mut suggested_name: Option<String> = None;
        for ws in &workspaces {
            if ws.status != WorkspaceStatus::Ok {
                continue;
            }
            if let Some(env) = envs.iter().find(|e| e.id == ws.env_id && e.available) {
                let host_path = env.to_host(&ws.path);
                let meta = projects::scan_workspace_metadata(&host_path, &allowed_hosts);
                if suggested_name.is_none() {
                    suggested_name = meta.suggested_name.clone();
                }
                scans.push(meta);
            }
        }

        let candidates = projects::discover_candidates(&assets, &links, &scans, &now);
        Ok(ProjectDiscoverResult {
            suggested_name,
            workspaces,
            candidates,
        })
    }

    /// 创建或更新项目（带 revision 乐观锁）；只写项目表并重算受过滤的 Skill，绝不改动任何资源授权或档位。
    pub fn save_project(&self, input: ProjectInput) -> Result<ProjectSaveResult> {
        let _edit = self.edit()?;
        let (name, summary) = validate_project_fields(&input.name, &input.summary)?;
        let now = crate::time::now_rfc3339();
        let assets = self.list_assets()?;
        let envs = self.contexts(false)?;

        let existing = input
            .id
            .as_deref()
            .map(|id| self.database()?.require_project(id))
            .transpose()?;
        if let (Some(old), Some(expected)) = (&existing, input.expected_revision)
            && old.revision != expected
        {
            return Err(AppError::ipc(IpcErrorId::ProjectStale));
        }
        let prev_workspaces = existing.as_ref().map(|p| p.workspaces.as_slice()).unwrap_or(&[]);
        let prev_links = existing.as_ref().map(|p| p.links.as_slice()).unwrap_or(&[]);

        let workspaces =
            projects::build_workspaces(&input.workspaces, prev_workspaces, &envs, self.paths.isolated, &now)?;
        let links = build_links(&input.links, prev_links, &assets, &now)?;

        let project = Project {
            id: existing
                .as_ref()
                .map(|p| p.id.clone())
                .unwrap_or_else(|| crate::new_id("prj")),
            name: name.clone(),
            summary,
            revision: existing.as_ref().map(|p| p.revision + 1).unwrap_or(1),
            workspaces,
            links,
            remote_access: existing.as_ref().map(|p| p.remote_access.clone()).unwrap_or_default(),
            execution_pref: existing.as_ref().map(|p| p.execution_pref.clone()).unwrap_or_default(),
            created_at: existing
                .as_ref()
                .map(|p| p.created_at.clone())
                .unwrap_or_else(|| now.clone()),
            updated_at: now,
        };

        self.database()?.upsert_project(&project)?;
        self.remote.overview_cache.clear();
        self.request_hub_sync();
        self.activity(
            ActivityKind::Project,
            ActivityMessageId::ProjectSaved,
            None,
            params! {"name" => name, "links" => project.links.iter().filter(|l| l.status == ProjectLinkStatus::Confirmed).count()},
            true,
        )?;
        let statuses = self.publish_locked()?;
        self.maintain_memory_locked();
        let db = self.database()?;
        Ok(ProjectSaveResult {
            project,
            statuses,
            inclusions: db.list_inclusions()?,
            deliveries: db.list_deliveries()?,
        })
    }

    /// 重新核实项目的工作区路径状态与资源关联状态，并按需发现新增候选（不覆盖已有确认或忽略决定）。
    pub fn verify_project(&self, id: &str) -> Result<ProjectSaveResult> {
        let _edit = self.edit()?;
        let now = crate::time::now_rfc3339();
        let assets = self.list_assets()?;
        let envs = self.contexts(false)?;
        let mut project = self.database()?.require_project(id)?;
        let mut changed = false;

        let allowed_hosts = projects::allowed_github_hosts(&assets);
        let mut scans = Vec::new();
        for ws in &mut project.workspaces {
            let env = envs.iter().find(|e| e.id == ws.env_id);
            let inspected =
                projects::inspect_workspace(env, &ws.env_id, &ws.path, ws.canonical_fingerprint.as_deref())?;
            if ws.status != inspected.status {
                ws.status = inspected.status;
                changed = true;
            }
            if ws.canonical_fingerprint.is_none() && inspected.canonical_fingerprint.is_some() {
                ws.canonical_fingerprint = inspected.canonical_fingerprint.clone();
                changed = true;
            }
            ws.checked_at = Some(now.clone());
            ws.updated_at = now.clone();
            if ws.status == WorkspaceStatus::Ok
                && let Some(host_path) = inspected.host_path
            {
                scans.push(projects::scan_workspace_metadata(&host_path, &allowed_hosts));
            }
        }

        if projects::verify_project_links(&assets, &mut project.links) {
            changed = true;
        }
        let discovered = projects::discover_candidates(&assets, &project.links, &scans, &now);
        if !discovered.is_empty() {
            project.links.extend(discovered);
            changed = true;
        }
        if changed {
            project.revision += 1;
            project.updated_at = now;
        }
        self.database()?.upsert_project(&project)?;
        self.remote.overview_cache.clear();
        self.request_hub_sync();
        self.activity(
            ActivityKind::Project,
            ActivityMessageId::ProjectVerified,
            None,
            params! {"name" => project.name.clone()},
            true,
        )?;
        let statuses = self.publish_locked()?;
        self.maintain_memory_locked();
        let db = self.database()?;
        Ok(ProjectSaveResult {
            project,
            statuses,
            inclusions: db.list_inclusions()?,
            deliveries: db.list_deliveries()?,
        })
    }

    /// 删除项目：仅删除项目记录，绝不删除任何用户工作区目录、文件、资源或其他项目。
    pub fn delete_project(&self, id: &str) -> Result<ProjectDeleteResult> {
        let _edit = self.edit()?;
        let project = self.database()?.require_project(id)?;
        self.database()?.delete_project(id)?;
        self.remote.overview_cache.clear();
        self.request_hub_sync();
        self.activity(
            ActivityKind::Project,
            ActivityMessageId::ProjectDeleted,
            None,
            params! {"name" => project.name},
            true,
        )?;
        let statuses = self.publish_locked()?;
        self.maintain_memory_locked();
        let db = self.database()?;
        Ok(ProjectDeleteResult {
            statuses,
            inclusions: db.list_inclusions()?,
            deliveries: db.list_deliveries()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::ipc::tests::Fixture;
    use crate::model::Detail;
    use crate::model::asset::{Asset, CliScopeItem, CliScopeKind, Mode};
    use crate::model::compile::PreviewRequest;
    use crate::model::env::EnvId;
    use crate::model::misc::IpcErrorId;
    use crate::model::project::*;
    use crate::testkit;

    #[test]
    fn website_project_lifecycle_preserves_asset_grants_and_user_files() {
        let fx = Fixture::new();
        let backend = &fx.backend;
        let temp = tempfile::tempdir().unwrap();

        let mut cf = testkit::cloudflare();
        cf.agent.agents = vec!["claude-code".into()];
        cf.agent.mode = Mode::ConfirmChanges;
        cf.cli.scope = vec![
            CliScopeItem {
                id: "zone_blessc".into(),
                kind: CliScopeKind::Zone,
                name: "blessc.com".into(),
                selected: true,
                linked_asset_id: None,
                oci: None,
                address: None,
                default_branch: None,
                visibility: None,
                repo_source: None,
            },
            CliScopeItem {
                id: "worker_web".into(),
                kind: CliScopeKind::Worker,
                name: "cloudlink-web".into(),
                selected: true,
                linked_asset_id: None,
                oci: None,
                address: None,
                default_branch: None,
                visibility: None,
                repo_source: None,
            },
        ];
        let mut gh = testkit::github();
        gh.agent.agents = vec!["claude-code".into()];
        gh.agent.mode = Mode::AutoOps;
        gh.cli.scope[0].id = "repo:R_cloudlink".into();
        gh.cli.scope[0].name = "Furina-he/cloudlink".into();
        gh.cli.scope[0].selected = true;
        // Preview checks the managed SSH files as well as the database grant.
        let server = fx.seed_ready_server();

        {
            let db = backend.database().unwrap();
            db.upsert_asset(&Asset::Cli(cf.clone())).unwrap();
            db.upsert_asset(&Asset::Cli(gh.clone())).unwrap();
        }

        // Website fixture workspace on disk.
        let website = temp.path().join("website");
        fs::create_dir_all(website.join("worker")).unwrap();
        fs::write(website.join("package.json"), r#"{"name":"cloudlink-website"}"#).unwrap();
        fs::write(
            website.join("cloudflare.config.ts"),
            r#"export default { worker: { name: "cloudlink-web", entrypoint: "./worker/index.js", domains: ["cloudlink.blessc.com"] } }"#,
        )
        .unwrap();
        fs::write(
            website.join("worker/index.js"),
            r#"const REPO = "Furina-he/cloudlink"; const U = `https://github.com/${REPO}/releases/latest`;"#,
        )
        .unwrap();

        let ws_path = website.to_string_lossy().into_owned();
        let discovered = backend
            .discover_project_candidates(ProjectDiscoverRequest {
                project_id: None,
                workspaces: vec![ProjectWorkspaceInput {
                    id: None,
                    env_id: EnvId::windows(),
                    path: ws_path.clone(),
                    label: None,
                }],
                links: vec![],
            })
            .unwrap();
        assert_eq!(discovered.suggested_name.as_deref(), Some("cloudlink-website"));
        assert_eq!(discovered.workspaces.len(), 1);
        assert_eq!(discovered.workspaces[0].status, WorkspaceStatus::Ok);
        assert_eq!(discovered.workspaces[0].mode, Mode::ConfirmChanges);
        assert!(!discovered.workspaces[0].remote_access.enabled);
        assert_eq!(discovered.candidates.len(), 3);

        // Save project confirming all 3 discovered candidates + sharing the managed server.
        let mut link_inputs: Vec<ProjectLinkInput> = discovered
            .candidates
            .iter()
            .map(|c| ProjectLinkInput {
                id: None,
                asset_id: c.asset_id.clone(),
                scope_item_id: c.scope_item_id.clone(),
                scope_item_name: c.scope_item_name.clone(),
                scope_item_kind: c.scope_item_kind,
                domain: c.domain.clone(),
                subpath: c.subpath.clone(),
                role: c.role,
                source: c.source,
                evidence: c.evidence.clone(),
                status: ProjectLinkStatus::Confirmed,
                note: None,
            })
            .collect();
        link_inputs.push(ProjectLinkInput {
            id: None,
            asset_id: server.id().into(),
            scope_item_id: None,
            scope_item_name: None,
            scope_item_kind: None,
            domain: None,
            subpath: None,
            role: ProjectLinkRole::Runtime,
            source: ProjectLinkSource::Manual,
            evidence: Detail::new(ProjectEvidenceId::Manual),
            status: ProjectLinkStatus::Confirmed,
            note: None,
        });

        let saved = backend
            .save_project(ProjectInput {
                id: None,
                expected_revision: None,
                name: "CloudLink 官网".into(),
                summary: "官网与下载服务".into(),
                workspaces: vec![ProjectWorkspaceInput {
                    id: None,
                    env_id: EnvId::windows(),
                    path: ws_path.clone(),
                    label: Some("website/".into()),
                }],
                links: link_inputs,
            })
            .unwrap();
        assert_eq!(saved.project.revision, 1);
        assert_eq!(saved.project.workspaces[0].mode, Mode::ConfirmChanges);
        assert!(!saved.project.workspaces[0].remote_access.enabled);

        // Saving project must NEVER mutate asset agents or modes.
        let after_assets = backend.list_assets().unwrap();
        assert_eq!(
            after_assets.iter().find(|a| a.id() == cf.id).unwrap().agent(),
            &cf.agent
        );
        assert_eq!(
            after_assets.iter().find(|a| a.id() == gh.id).unwrap().agent(),
            &gh.agent
        );
        assert_eq!(
            after_assets.iter().find(|a| a.id() == server.id()).unwrap().agent(),
            server.agent()
        );

        // Stale revision is rejected.
        let stale = backend
            .save_project(ProjectInput {
                id: Some(saved.project.id.clone()),
                expected_revision: Some(99),
                name: "CloudLink 官网".into(),
                summary: "".into(),
                workspaces: vec![],
                links: vec![],
            })
            .unwrap_err();
        assert!(stale.is_ipc(IpcErrorId::ProjectStale));

        // Second project with same name sharing the same server, with zero workspaces.
        let second = backend
            .save_project(ProjectInput {
                id: None,
                expected_revision: None,
                name: "CloudLink 官网".into(),
                summary: "第二项目".into(),
                workspaces: vec![],
                links: vec![ProjectLinkInput {
                    id: None,
                    asset_id: server.id().into(),
                    scope_item_id: None,
                    scope_item_name: None,
                    scope_item_kind: None,
                    domain: None,
                    subpath: None,
                    role: ProjectLinkRole::Runtime,
                    source: ProjectLinkSource::Manual,
                    evidence: Detail::new(ProjectEvidenceId::Manual),
                    status: ProjectLinkStatus::Confirmed,
                    note: None,
                }],
            })
            .unwrap();
        assert_ne!(saved.project.id, second.project.id);

        // Skill preview includes confirmed authorized links and never leaks workspace paths.
        let preview = backend
            .preview_skill(PreviewRequest {
                env_id: EnvId::windows(),
                agent_key: "claude-code".into(),
                asset: None,
                config: None,
            })
            .unwrap();
        let skill_md = preview
            .files
            .iter()
            .find(|f| f.path == "SKILL.md")
            .map(|f| f.content.as_str())
            .unwrap_or("");
        assert!(skill_md.contains("## Projects"));
        assert!(skill_md.contains(&saved.project.id));
        assert!(skill_md.contains(&second.project.id));
        assert!(skill_md.contains("cloudlink-web"));
        assert!(skill_md.contains("cloudlink.blessc.com"));
        assert!(!skill_md.contains(&ws_path));

        // Moving/removing the workspace directory is flagged on verify_project.
        let moved = temp.path().join("website-moved");
        fs::rename(&website, &moved).unwrap();
        let verified = backend.verify_project(&saved.project.id).unwrap();
        assert_eq!(verified.project.workspaces[0].status, WorkspaceStatus::Missing);
        fs::rename(&moved, &website).unwrap();

        // Deleting first project preserves user workspace files, assets, and second project.
        backend.delete_project(&saved.project.id).unwrap();
        assert!(website.join("cloudflare.config.ts").is_file());
        let remaining = backend.list_projects().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, second.project.id);
        assert_eq!(backend.list_assets().unwrap().len(), 3);

        // Resetting data clears projects table without deleting user files on disk.
        backend.reset_data().unwrap();
        assert!(backend.list_projects().unwrap().is_empty());
        assert!(website.join("cloudflare.config.ts").is_file());
    }
}
