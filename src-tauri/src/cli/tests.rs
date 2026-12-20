use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::json;

use super::*;
use crate::env::{EnvContext, WslInfo};
use crate::paths::Paths;

const ACCOUNT_A: &str = "11111111111111111111111111111111";
const ACCOUNT_B: &str = "22222222222222222222222222222222";

#[derive(Default)]
struct FixtureRunner {
    calls: Mutex<Vec<Query>>,
    fail_scope: AtomicBool,
    withdraw: AtomicBool,
}

impl Runner for FixtureRunner {
    fn run(&self, env: &EnvContext, query: &Query) -> Result<QueryOutput> {
        self.calls.lock().unwrap().push(query.clone());
        let output = match query {
            Query::Discover { provider } => json!({ "installed": true, "path": if env.is_windows() {
                format!("C:/isolated/{}.cmd", provider.binary().as_str())
            } else { format!("/isolated/{}", provider.binary().as_str()) } }),
            Query::Version { .. } => json!({ "version": "1.0.0" }),
            Query::Profiles { .. } => json!({ "profiles": ["DEFAULT", "production", "bad profile"] }),
            Query::Github { .. } => json!({"status":"offline","owners":[],"items":[],"reasonId":"offline"}),
            Query::Identity {
                provider: CliProvider::Cloudflare,
                ..
            } => {
                let accounts = if self.withdraw.load(Ordering::SeqCst) {
                    vec![]
                } else if env.is_windows() {
                    vec![
                        json!({ "id": ACCOUNT_A, "name": "Personal" }),
                        json!({ "id": ACCOUNT_B, "name": "Business" }),
                    ]
                } else {
                    vec![json!({ "id": ACCOUNT_A, "name": "Personal" })]
                };
                json!({ "loggedIn": true, "email": "me@example.com", "accounts": accounts })
            }
            Query::Identity {
                provider: CliProvider::Vercel,
                ..
            } => json!({
                "username": "my-user", "globalTeam": {"slug":"my-team"},
                "teams": [{"slug":"my-team"},{"slug":"other-team"}]
            }),
            Query::Identity {
                provider: CliProvider::Oracle,
                account,
                ..
            } => {
                json!({ "authenticated": account.as_deref() == Some("production"), "expired": account.as_deref() == Some("DEFAULT") })
            }
            // gh 只在 Windows 上登录；WSL 里装了但没登录
            Query::Identity {
                provider: CliProvider::Github,
                ..
            } if env.is_windows() => json!({ "loggedIn": true, "login": "octo" }),
            Query::Identity {
                provider: CliProvider::Github,
                ..
            } => json!({ "loggedIn": false }),
            Query::Scope { .. } if self.fail_scope.load(Ordering::SeqCst) => {
                return Err(AppError::ipc(IpcErrorId::CliScopePermission));
            }
            Query::Scope {
                provider: CliProvider::Cloudflare,
                account,
                ..
            } if account == ACCOUNT_A => json!({ "items": [
                { "id": "zone:example", "kind": "zone", "name": "example.com", "addresses": ["203.0.113.10", "not-an-ip"] },
                { "id": "worker:gateway", "kind": "worker", "name": "gateway" }
            ] }),
            Query::Scope {
                provider: CliProvider::Cloudflare,
                ..
            } => json!({ "items": [
                { "id": "zone:company", "kind": "zone", "name": "company.example" }
            ] }),
            Query::Scope {
                provider: CliProvider::Vercel,
                ..
            } => json!({ "items": [
                { "id": "prj_web", "kind": "project", "name": "web" }
            ] }),
            Query::Scope {
                provider: CliProvider::Oracle,
                ..
            } => json!({ "items": [
                { "id": "ocid1.instance.test.example", "kind": "instance", "name": "compute", "address": "192.0.2.30" }
            ] }),
            Query::Scope {
                provider: CliProvider::Github,
                ..
            } => json!({ "items": [
                { "id": "repo:R_app", "kind": "repo", "name": "octo/app", "defaultBranch": "main", "visibility": "private" },
                { "id": "repo:R_site", "kind": "repo", "name": "acme/site.github.io", "defaultBranch": "release/2026 q4", "visibility": "secret" }
            ] }),
        };
        Ok(QueryOutput::json(output))
    }

    fn open_terminal(&self, _env: &EnvContext, _command: &str) -> Result<()> {
        Ok(())
    }
}

fn environments(paths: &Paths) -> Vec<EnvContext> {
    vec![
        EnvContext::windows(paths),
        EnvContext::wsl(
            paths,
            "Ubuntu-24.04",
            WslInfo {
                home: "/home/test".into(),
                user: "test".into(),
                interop: true,
                mount_prefix: "/mnt/".into(),
            },
        ),
    ]
}

#[test]
fn cloudflare_uses_account_ids_and_checks_each_environment_for_bound_account() {
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    let runner = Arc::new(FixtureRunner::default());
    let service = Service::new(runner);
    let states = service.detect(&envs, CliProvider::Cloudflare, Some(ACCOUNT_B)).unwrap();
    let windows = &states[&EnvId::windows()];
    assert_eq!(windows.account.as_deref(), Some("me@example.com"));
    assert_eq!(
        windows.accounts.as_deref(),
        Some(&[ACCOUNT_A.to_string(), ACCOUNT_B.to_string()][..])
    );
    assert!(windows.authenticated);
    assert!(!states[&EnvId::wsl("Ubuntu-24.04")].authenticated);
    assert!(windows.installed);
    assert_eq!(windows.version.as_deref(), Some("1.0.0"));
}

#[test]
fn scope_links_dns_ips_and_validates_drafts_against_the_bound_catalog() {
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    let service = Service::new(Arc::new(FixtureRunner::default()));
    service.detect(&envs, CliProvider::Cloudflare, None).unwrap();
    let server = crate::testkit::hk_edge();
    let server_id = server.id.clone();
    let scope = service
        .scope(&envs, CliProvider::Cloudflare, Some(ACCOUNT_A), &[Asset::Vps(server)])
        .unwrap();
    let zone = scope.iter().find(|i| i.kind == CliScopeKind::Zone).unwrap();
    assert_eq!(zone.linked_asset_id.as_deref(), Some(server_id.as_str()));
    assert!(zone.address.is_none());
    let mut draft = zone.clone();
    draft.name = "forged-name".into();
    draft.linked_asset_id = Some("forged-link".into());
    draft.selected = true;
    let validated = service
        .validate_scope(CliProvider::Cloudflare, Some(ACCOUNT_A), &[draft.clone()])
        .unwrap();
    let validated = validated.iter().find(|i| i.id == draft.id).unwrap();
    assert_eq!(validated.name, "example.com");
    assert_eq!(validated.linked_asset_id.as_deref(), Some(server_id.as_str()));
    assert!(validated.selected);
    draft.id = "zone:in-another-account".into();
    assert!(
        service
            .validate_scope(CliProvider::Cloudflare, Some(ACCOUNT_A), &[draft])
            .unwrap_err()
            .is_ipc(IpcErrorId::CliScopeFailed)
    );
    assert!(
        service
            .validate_scope(CliProvider::Cloudflare, Some(ACCOUNT_B), &scope)
            .unwrap_err()
            .is_ipc(IpcErrorId::CliScopeFailed)
    );
}

#[test]
fn account_and_provider_catalogs_do_not_bleed_into_each_other() {
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    let service = Service::new(Arc::new(FixtureRunner::default()));
    service.detect(&envs, CliProvider::Cloudflare, None).unwrap();
    service.detect(&envs, CliProvider::Vercel, None).unwrap();
    let a = service
        .scope(&envs, CliProvider::Cloudflare, Some(ACCOUNT_A), &[])
        .unwrap();
    let b = service
        .scope(&envs, CliProvider::Cloudflare, Some(ACCOUNT_B), &[])
        .unwrap();
    let projects = service.scope(&envs, CliProvider::Vercel, Some("my-team"), &[]).unwrap();
    assert!(a.iter().all(|i| !b.iter().any(|other| i.id == other.id)));
    assert!(
        service
            .validate_scope(CliProvider::Cloudflare, Some(ACCOUNT_A), &projects)
            .is_err()
    );
    assert!(
        service
            .validate_scope(CliProvider::Cloudflare, Some(ACCOUNT_B), &a)
            .is_err()
    );
}

#[test]
fn revoked_accounts_and_failed_scope_refresh_invalidate_old_catalogs() {
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    let runner = Arc::new(FixtureRunner::default());
    let service = Service::new(runner.clone());
    service.detect(&envs, CliProvider::Cloudflare, None).unwrap();
    let scope = service
        .scope(&envs, CliProvider::Cloudflare, Some(ACCOUNT_A), &[])
        .unwrap();
    runner.fail_scope.store(true, Ordering::SeqCst);
    assert!(
        service
            .scope(&envs, CliProvider::Cloudflare, Some(ACCOUNT_A), &[])
            .unwrap_err()
            .is_ipc(IpcErrorId::CliScopePermission)
    );
    assert!(
        service
            .validate_scope(CliProvider::Cloudflare, Some(ACCOUNT_A), &scope)
            .is_err()
    );
    runner.fail_scope.store(false, Ordering::SeqCst);
    service
        .scope(&envs, CliProvider::Cloudflare, Some(ACCOUNT_A), &[])
        .unwrap();
    runner.withdraw.store(true, Ordering::SeqCst);
    service.detect(&envs, CliProvider::Cloudflare, None).unwrap();
    assert!(
        service
            .scope(&envs, CliProvider::Cloudflare, Some(ACCOUNT_A), &[])
            .unwrap_err()
            .is_ipc(IpcErrorId::CliAccountUnavailable)
    );
    assert!(
        service
            .validate_scope(CliProvider::Cloudflare, Some(ACCOUNT_A), &scope)
            .is_err()
    );
}

#[test]
fn vercel_lists_teams_and_personal_account_and_oci_keeps_only_verified_profiles() {
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    let service = Service::new(Arc::new(FixtureRunner::default()));
    let states = service.detect(&envs, CliProvider::Vercel, None).unwrap();
    assert_eq!(
        states[&EnvId::windows()].accounts.as_ref().unwrap(),
        &vec!["my-team", "my-user", "other-team"]
    );
    let states = service.detect(&envs, CliProvider::Oracle, None).unwrap();
    let state = &states[&EnvId::windows()];
    assert_eq!(state.accounts.as_ref().unwrap(), &vec!["production"]);
    assert!(state.authenticated);
    assert!(!state.expired);
    let items = service
        .scope(&envs, CliProvider::Oracle, Some("production"), &[])
        .unwrap();
    assert_eq!(items[0].address.as_deref(), Some("192.0.2.30"));
}

#[test]
fn vercel_accounts_use_stable_ids_and_only_advertised_personal_scopes() {
    let northstar = json!({
        "username": "my-user", "team": {"id":"team_prod", "slug":"production"},
        "teams": [{"id":"team_prod", "slug":"production"}, {"id":"team_dev", "slug":"development"}]
    });
    let (display, accounts, expired) = parse_identity(CliProvider::Vercel, &northstar);
    assert_eq!(display.as_deref(), Some("production"));
    assert_eq!(accounts, ["team_prod", "team_dev"]);
    assert!(!expired);

    let mut renamed = northstar.clone();
    renamed["team"]["slug"] = json!("renamed-team");
    renamed["teams"][0]["slug"] = json!("renamed-team");
    assert_eq!(parse_identity(CliProvider::Vercel, &renamed).1, accounts);

    let legacy = json!({
        "username": "my-user", "team": {"id":"team_prod", "slug":"production"},
        "teams": [{"id":"user_stable", "slug":"my-user"}, {"id":"team_prod", "slug":"production"}]
    });
    assert_eq!(
        parse_identity(CliProvider::Vercel, &legacy).1,
        ["team_prod", "user_stable"]
    );
}

#[test]
fn vercel_empty_or_revoked_scope_lists_cannot_reintroduce_a_username_or_stale_team() {
    assert!(
        parse_identity(CliProvider::Vercel, &json!({"username":"northstar-user", "teams":[]}))
            .1
            .is_empty()
    );
    let value = json!({
        "username":"my-user", "globalTeam":{"id":"team_revoked", "slug":"old-team"},
        "teams":[{"id":"team_current", "slug":"current-team"}]
    });
    assert_eq!(parse_identity(CliProvider::Vercel, &value).1, ["team_current"]);
    assert_eq!(
        parse_identity(CliProvider::Vercel, &value).0.as_deref(),
        Some("my-user")
    );
    let value = json!({
        "authenticated":false, "expired":true, "username":"my-user",
        "teams":[{"id":"team_current", "slug":"current-team"}]
    });
    assert_eq!(parse_identity(CliProvider::Vercel, &value), (None, vec![], true));
}

#[test]
fn no_cli_queries_or_terminal_commands_can_escape_isolation() {
    let temp = tempfile::tempdir().unwrap();
    let paths = Paths::isolated_in(temp.path());
    let env = EnvContext::windows(&paths);
    let runner = SystemRunner::new(&paths);
    assert!(
        runner
            .run(
                &env,
                &Query::Discover {
                    provider: CliProvider::Cloudflare
                }
            )
            .is_err()
    );
    assert!(runner.open_terminal(&env, "cf auth login").is_err());
    let service = Service::new(Arc::new(EmptyRunner));
    let states = service.detect(&[env], CliProvider::Oracle, None).unwrap();
    assert!(!states[&EnvId::windows()].installed);
    assert!(temp.path().read_dir().unwrap().next().is_none());
}

#[test]
fn terminal_allowlist_rejects_injection_and_wrong_platform_installers() {
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    let service = Service::new(Arc::new(FixtureRunner::default()));
    for command in [
        "cf auth login",
        "npm install -g vercel",
        "pip install oci-cli",
        "oci setup bootstrap",
    ] {
        assert!(service.open_terminal(&envs[0], command).is_ok());
    }
    for command in [
        "cf auth login && echo unsafe",
        "cf auth login\necho unsafe",
        "npm install -g anything",
        "oci session export",
    ] {
        assert!(
            service
                .open_terminal(&envs[0], command)
                .unwrap_err()
                .is_ipc(IpcErrorId::TerminalCommandInvalid)
        );
    }
    let oci_winget = "winget install --exact --id Oracle.OCI-CLI";
    assert!(terminal_command_allowed(&envs[0], oci_winget));
    assert!(!terminal_command_allowed(&envs[1], oci_winget));
    // The package ID that winget does not know must not come back.
    assert!(!terminal_command_allowed(&envs[0], "winget install Oracle.OCICLI"));
    assert!(terminal_command_allowed(&envs[0], "gh auth login") && terminal_command_allowed(&envs[1], "gh auth login"));
    assert!(terminal_command_allowed(&envs[0], "winget install --id GitHub.cli"));
    assert!(!terminal_command_allowed(&envs[1], "winget install --id GitHub.cli"));
    assert!(terminal_command_allowed(&envs[1], "sudo apt install gh"));
    assert!(!terminal_command_allowed(&envs[0], "sudo apt install gh"));
    for command in [
        "gh auth token",
        "gh auth login --with-token",
        "gh auth login; gh auth token",
    ] {
        assert!(!terminal_command_allowed(&envs[0], command), "{command}");
    }
    let installer =
        r#"bash -c "$(curl -L https://raw.githubusercontent.com/oracle/oci-cli/master/scripts/install/install.sh)""#;
    assert!(terminal_command_allowed(&envs[1], installer));
    assert!(!terminal_command_allowed(&envs[0], installer));
}

#[test]
fn unknown_accounts_never_reach_the_process_runner_and_raw_output_is_not_in_errors() {
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    let runner = Arc::new(FixtureRunner::default());
    let service = Service::new(runner.clone());
    service.detect(&envs, CliProvider::Cloudflare, None).unwrap();
    let before = runner.calls.lock().unwrap().len();
    assert!(
        service
            .scope(&envs, CliProvider::Cloudflare, Some("-oProxyCommand=unsafe"), &[])
            .is_err()
    );
    assert_eq!(runner.calls.lock().unwrap().len(), before);
    let secret_output = QueryOutput {
        code: Some(1),
        stdout: "password=should-never-be-visible".into(),
    };
    assert!(!format!("{secret_output:?}").contains("should-never-be-visible"));
    let error = json_output(&secret_output).unwrap_err();
    assert!(!format!("{error}").contains("should-never-be-visible"));
    assert!(
        !serde_json::to_string(&error.to_ipc())
            .unwrap()
            .contains("should-never-be-visible")
    );
}

#[test]
fn scope_accepts_only_the_provider_shape_and_public_ip_addresses() {
    assert!(
        parse_scope(
            CliProvider::Vercel,
            &json!({ "items":[{"id":"bad","kind":"zone","name":"bad"}] }),
            &[]
        )
        .is_err()
    );
    let scope = parse_scope(
        CliProvider::Oracle,
        &json!({ "items":[{
        "id":"instance","kind":"instance","name":"compute\u{001b}","address":"https://evil.example",
        "region":"203.0.113.7","lifecycleState":"STOPPED","shape":"VM.Standard.A1.Flex"
    }] }),
        &[],
    )
    .unwrap();
    assert_eq!(scope[0].name, "compute");
    assert!(scope[0].address.is_none());
    let data = scope[0].oci.as_ref().unwrap();
    assert_eq!(data.lifecycle_state.as_deref(), Some("STOPPED"));
    assert_eq!(data.shape.as_deref(), Some("VM.Standard.A1.Flex"));
    assert!(data.region.is_none());
    assert!(crate::time::parse_rfc3339(&data.observed_at).is_some());
}

#[test]
fn script_arguments_are_quoted_and_account_values_are_validated() {
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    assert_eq!(runner::ps_quote("C:/O'Brien/cf.cmd"), "'C:/O''Brien/cf.cmd'");
    assert_eq!(runner::sh_quote("/home/O'Brien/cf"), "'/home/O'\\''Brien/cf'");
    let script = runner::script_for(
        &envs[1],
        &Query::Scope {
            provider: CliProvider::Cloudflare,
            path: "/usr/bin/cf".into(),
            account: ACCOUNT_A.into(),
        },
    )
    .unwrap();
    assert!(script.contains("node -e"));
    let identity = runner::script_for(
        &envs[1],
        &Query::Identity {
            provider: CliProvider::Vercel,
            path: "/usr/bin/vercel".into(),
            account: None,
        },
    )
    .unwrap();
    assert!(identity.contains("node -e"));
    assert!(identity.contains("CF_SEND_TELEMETRY=false"));
    assert!(identity.contains("cd /;"));
    assert!(
        runner::script_for(
            &envs[1],
            &Query::Scope {
                provider: CliProvider::Cloudflare,
                path: "/usr/bin/cf".into(),
                account: "$(echo unsafe)".into()
            }
        )
        .is_err()
    );
}

#[test]
fn real_use_github_login_is_independent_from_repository_scope_completeness() {
    struct LoginScopeRunner(&'static str);
    impl Runner for LoginScopeRunner {
        fn run(&self, _env: &EnvContext, query: &Query) -> Result<QueryOutput> {
            let value = match query {
                Query::Discover { .. } => json!({"installed":true,"path":"C:/isolated/gh.cmd"}),
                Query::Version { .. } => json!({"version":"2.102.0"}),
                Query::Github { .. } => json!({
                    "status":self.0,"identity":{"id":"U_operator","login":"operator","host":"github.com"},
                    "owner":{"id":"O_team","login":"example-team","kind":"organization"},
                    "owners":[{"id":"O_team","login":"example-team","kind":"organization"}],"items":[],
                }),
                _ => panic!("only injected GitHub metadata is permitted"),
            };
            Ok(QueryOutput::json(value))
        }
        fn open_terminal(&self, _env: &EnvContext, _command: &str) -> Result<()> {
            panic!("test must not open a terminal")
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    for status in ["complete", "partial", "offline", "denied"] {
        let service = Service::new(Arc::new(LoginScopeRunner(status)));
        let result = service
            .github_scope(&envs[..1], "github.com", Some("example-team"))
            .unwrap();
        let state = &result.env_states[&envs[0].id];
        assert!(
            state.authenticated,
            "{status}: repository completeness must not alter login validity"
        );
        assert_eq!(state.account.as_deref(), Some("operator"));
        assert_eq!(
            result.config.env_states[&envs[0].id].owner.as_ref().unwrap().login,
            "example-team"
        );
        assert!(result.scope.is_empty());
        assert_eq!(result.config.mode, crate::model::github::GithubScopeMode::Auto);
    }
}

#[test]
fn github_counts_only_the_active_login_and_lists_repositories_with_branch_and_visibility() {
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    let runner = Arc::new(FixtureRunner::default());
    let service = Service::new(runner.clone());
    let states = service.detect(&envs, CliProvider::Github, None).unwrap();
    let windows = &states[&envs[0].id];
    assert!(windows.authenticated && !windows.expired);
    assert_eq!(windows.account.as_deref(), Some("octo"));
    assert_eq!(windows.accounts.as_deref(), Some(&["octo".to_string()][..]));
    let wsl = &states[&envs[1].id];
    assert!(wsl.installed && !wsl.authenticated);
    // 只在已登录的环境里拉仓库列表
    let repos = service.scope(&envs, CliProvider::Github, Some("octo"), &[]).unwrap();
    let scopes: Vec<_> = runner
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter_map(|q| match q {
            Query::Scope { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(scopes, ["C:/isolated/gh.cmd"]);
    assert_eq!(repos.len(), 2);
    let app = repos.iter().find(|r| r.id == "repo:R_app").unwrap();
    assert_eq!((app.kind, app.name.as_str()), (CliScopeKind::Repo, "octo/app"));
    assert_eq!(app.default_branch.as_deref(), Some("main"));
    assert_eq!(app.visibility, Some(RepoVisibility::Private));
    // 带空格的分支名和不认识的可见性都不写进 Skill
    let site = repos.iter().find(|r| r.id == "repo:R_site").unwrap();
    assert_eq!((site.default_branch.as_deref(), site.visibility), (None, None));
    let mut draft = repos.clone();
    draft[0].selected = true;
    let saved = service
        .validate_scope(CliProvider::Github, Some("octo"), &draft)
        .unwrap();
    assert_eq!(saved.iter().filter(|r| r.selected).count(), 1);
    assert!(
        service
            .scope(&envs, CliProvider::Github, Some("someone-else"), &[])
            .unwrap_err()
            .is_ipc(IpcErrorId::CliAccountUnavailable)
    );
}

#[test]
fn github_identity_and_repository_names_accept_only_github_shapes() {
    let (display, accounts, expired) =
        parse_identity(CliProvider::Github, &json!({ "loggedIn": true, "login": "Furina-he" }));
    assert_eq!(display.as_deref(), Some("Furina-he"));
    assert_eq!(accounts, ["Furina-he"]);
    assert!(!expired);
    let long = "a".repeat(40);
    for login in ["-octo", "octo cat", "octo/cat", "", long.as_str()] {
        assert!(
            parse_identity(CliProvider::Github, &json!({ "loggedIn": true, "login": login }))
                .1
                .is_empty(),
            "{login}"
        );
    }
    assert_eq!(
        parse_identity(CliProvider::Github, &json!({ "loggedIn": false, "expired": true })),
        (None, vec![], true)
    );
    for name in [
        "octo",
        "octo/",
        "/app",
        "-octo/app",
        "octo/..",
        "octo/app name",
        "octo/app/extra",
        "octo/`app`",
    ] {
        let items = json!({ "items": [{ "id": "repo:R_x", "kind": "repo", "name": name }] });
        assert!(parse_scope(CliProvider::Github, &items, &[]).is_err(), "{name}");
    }
    let zone = json!({ "items": [{ "id": "zone:x", "kind": "zone", "name": "octo/app" }] });
    assert!(parse_scope(CliProvider::Github, &zone, &[]).is_err());
    for (branch, ok) in [
        ("main", true),
        ("feature/login-v2", true),
        ("-x", false),
        ("a|b", false),
        ("a`b", false),
        ("a b", false),
    ] {
        assert_eq!(valid_branch(branch), ok, "{branch}");
    }
}

#[test]
fn github_metadata_runs_through_the_python_bridge_in_wsl() {
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    for query in [
        Query::Identity {
            provider: CliProvider::Github,
            path: "/usr/bin/gh".into(),
            account: None,
        },
        Query::Scope {
            provider: CliProvider::Github,
            path: "/usr/bin/gh".into(),
            account: "octo".into(),
        },
    ] {
        let script = runner::script_for(&envs[1], &query).unwrap();
        assert!(script.contains("python3 -I -c") && !script.contains("node -e"));
        assert!(script.contains("GH_PROMPT_DISABLED=1"));
    }
    let windows = runner::script_for(
        &envs[0],
        &Query::Scope {
            provider: CliProvider::Github,
            path: "C:/Program Files/GitHub CLI/gh.exe".into(),
            account: "octo".into(),
        },
    )
    .unwrap();
    assert!(windows.contains("$clProvider='github'") && windows.contains("$env:GH_PROMPT_DISABLED='1'"));
    assert!(
        runner::script_for(
            &envs[1],
            &Query::Scope {
                provider: CliProvider::Github,
                path: "/usr/bin/gh".into(),
                account: "octo;rm".into(),
            }
        )
        .is_err()
    );
}

#[test]
fn cloudflare_checks_node_before_offering_install_or_detection() {
    struct NodeRunner {
        installed: bool,
        node: &'static str,
    }
    impl Runner for NodeRunner {
        fn run(&self, _env: &EnvContext, query: &Query) -> Result<QueryOutput> {
            match query {
                Query::Discover { .. } => Ok(QueryOutput::json(json!({
                    "installed": self.installed,
                    "path": "C:/isolated/cf.cmd",
                    "nodeVersion": self.node,
                }))),
                Query::Version { .. } => Ok(QueryOutput::json(json!({ "version": "1.0.0" }))),
                Query::Identity { .. } => Ok(QueryOutput::json(json!({
                    "authenticated": true, "expired": false,
                    "accounts": [{ "id": ACCOUNT_A, "name": "Personal" }],
                }))),
                _ => Err(AppError::ipc(IpcErrorId::CliCommandUnsupported)),
            }
        }
        fn open_terminal(&self, _env: &EnvContext, _command: &str) -> Result<()> {
            Err(AppError::ipc(IpcErrorId::TerminalCommandInvalid))
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let envs = environments(&Paths::isolated_in(temp.path()));
    let detect = |installed, node| {
        Service::new(Arc::new(NodeRunner { installed, node })).detect(&envs, CliProvider::Cloudflare, None)
    };
    assert!(
        detect(false, "v22.20.0")
            .unwrap_err()
            .is_ipc(IpcErrorId::CliNodeOutdated)
    );
    assert!(
        detect(true, "v24.21.0")
            .unwrap_err()
            .is_ipc(IpcErrorId::CliNodeOutdated)
    );
    // The supported lines are exactly the ones cf declares in its package engines.
    for node in ["v22.23.0", "v24.22.1", "v26.12.0"] {
        assert!(!detect(false, node).unwrap()[&EnvId::windows()].installed);
    }
    // An unavailable node is not evidence of an outdated one.
    assert!(!detect(false, "").unwrap()[&EnvId::windows()].installed);
}

#[test]
fn p16c_github_binary_missing_evicts_stale_path_cache_and_rediscovers() {
    struct MovingGhRunner {
        moved: AtomicBool,
        uninstalled: AtomicBool,
        discovers: std::sync::atomic::AtomicUsize,
    }
    impl Runner for MovingGhRunner {
        fn run(&self, env: &EnvContext, query: &Query) -> Result<QueryOutput> {
            let old_path = if env.is_windows() { "C:/old/gh.exe" } else { "/old/gh" };
            let new_path = if env.is_windows() { "C:/new/gh.exe" } else { "/new/gh" };
            match query {
                Query::Discover { .. } => {
                    self.discovers.fetch_add(1, Ordering::SeqCst);
                    if self.uninstalled.load(Ordering::SeqCst) {
                        Ok(QueryOutput::json(json!({ "installed": false })))
                    } else {
                        let p = if self.moved.load(Ordering::SeqCst) {
                            new_path
                        } else {
                            old_path
                        };
                        Ok(QueryOutput::json(json!({ "installed": true, "path": p })))
                    }
                }
                Query::Version { .. } => Ok(QueryOutput::json(json!({ "version": "2.60.0" }))),
                Query::Github { path, .. } => {
                    let active = if self.uninstalled.load(Ordering::SeqCst) {
                        ""
                    } else if self.moved.load(Ordering::SeqCst) {
                        new_path
                    } else {
                        old_path
                    };
                    if path != active {
                        return Ok(QueryOutput::json(json!({
                            "status": "offline",
                            "owners": [],
                            "items": [],
                            "reasonId": "cli-binary-missing"
                        })));
                    }
                    Ok(QueryOutput::json(json!({
                        "status": "complete",
                        "identity": { "id": "U1", "login": "user", "host": "github.com" },
                        "owner": { "id": "U1", "login": "user", "kind": "user" },
                        "owners": [{ "id": "U1", "login": "user", "kind": "user" }],
                        "items": [{
                            "id": "repo:R1",
                            "kind": "repo",
                            "name": "user/demo",
                            "ownerId": "U1",
                            "defaultBranch": "main",
                            "visibility": "private",
                            "selected": false
                        }]
                    })))
                }
                _ => Err(AppError::ipc(IpcErrorId::CliCommandUnsupported)),
            }
        }
        fn open_terminal(&self, _env: &EnvContext, _command: &str) -> Result<()> {
            Ok(())
        }
    }

    let temp = tempfile::tempdir().unwrap();
    let envs = vec![EnvContext::windows(&Paths::isolated_in(temp.path()))];
    let runner = Arc::new(MovingGhRunner {
        moved: AtomicBool::new(false),
        uninstalled: AtomicBool::new(false),
        discovers: std::sync::atomic::AtomicUsize::new(0),
    });
    let service = Service::new(runner.clone());

    // 1. Initial call discovers C:/old/gh.exe and caches it for 300s
    let first = service.github_scope(&envs, "github.com", Some("user")).unwrap();
    assert_eq!(
        first.env_states[&EnvId::windows()].path.as_deref(),
        Some("C:/old/gh.exe")
    );
    assert_eq!(runner.discovers.load(Ordering::SeqCst), 1);

    // 2. Move gh to C:/new/gh.exe within 300s window: old path returns cli-binary-missing -> cache evicted -> rediscovered -> succeeds!
    runner.moved.store(true, Ordering::SeqCst);
    let second = service.github_scope(&envs, "github.com", Some("user")).unwrap();
    assert_eq!(runner.discovers.load(Ordering::SeqCst), 2);
    assert_eq!(
        second.env_states[&EnvId::windows()].path.as_deref(),
        Some("C:/new/gh.exe")
    );
    assert_eq!(
        second.config.env_states[&EnvId::windows()].status,
        crate::model::github::GithubSnapshotStatus::Complete
    );

    // 3. Uninstall gh completely: cache evicted, rediscovery reports not installed -> installed=false & cli-not-installed
    runner.uninstalled.store(true, Ordering::SeqCst);
    let third = service.github_scope(&envs, "github.com", Some("user")).unwrap();
    assert!(!third.env_states[&EnvId::windows()].installed);
    assert_eq!(
        third.config.env_states[&EnvId::windows()].reason_id.as_deref(),
        Some("cli-not-installed")
    );
}
