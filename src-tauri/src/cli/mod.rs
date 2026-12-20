//! Read-only cloud CLI metadata (F-104). The runner is injectable; isolated sessions never
//! discover or execute the workstation's CLIs. Catalogs are bound to a provider and account.

mod runner;
pub mod setup;

pub(crate) use crate::model::github::{valid_github_host, valid_github_ids, valid_github_owner};
pub(crate) use runner::sh_quote;
pub use runner::{EmptyRunner, SystemRunner};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::env::EnvContext;
use crate::error::{AppError, Result};
use crate::model::asset::{
    Asset, CliEnvState, CliProvider, CliScopeItem, CliScopeKind, CloudScopeConfig, CloudScopeCreateInput,
    CloudScopeMode, CloudSnapshotStatus, OciInstanceMetadata, RepoVisibility,
};
use crate::model::env::EnvId;
use crate::model::misc::IpcErrorId;
use crate::params;

const MAX_ACCOUNTS: usize = 100;
const MAX_SCOPE: usize = 500;
const MAX_TEXT: usize = 128;

/// Only fixed, read-only operations can reach the real runner. `path` always comes from
/// discovery and `account` must occur in the authenticated account set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Query {
    Discover {
        provider: CliProvider,
    },
    Version {
        provider: CliProvider,
        path: String,
    },
    Identity {
        provider: CliProvider,
        path: String,
        account: Option<String>,
    },
    Profiles {
        path: String,
    },
    Scope {
        provider: CliProvider,
        path: String,
        account: String,
    },
    /// Fixed effective-identity/owner/fully paginated repository metadata query.
    Github {
        path: String,
        host: String,
        owner: Option<String>,
    },
}

pub struct QueryOutput {
    pub code: Option<i32>,
    /// Metadata JSON, version text, or a fixed error ID. Never an auth token or HTTP body.
    pub stdout: String,
}

impl QueryOutput {
    pub fn json(value: Value) -> Self {
        Self {
            code: Some(0),
            stdout: value.to_string(),
        }
    }
}

impl fmt::Debug for QueryOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueryOutput")
            .field("code", &self.code)
            .field("bytes", &self.stdout.len())
            .finish()
    }
}

pub trait Runner: Send + Sync {
    fn run(&self, env: &EnvContext, query: &Query) -> Result<QueryOutput>;
    /// Called only after an explicit UI action and validation against the fixed command list.
    fn open_terminal(&self, env: &EnvContext, command: &str) -> Result<()>;
}

#[derive(Default)]
struct Cache {
    states: BTreeMap<(CliProvider, EnvId), CliEnvState>,
    binaries: BTreeMap<(CliProvider, EnvId), (String, Option<String>, i64)>,
    catalogs: BTreeMap<(CliProvider, String), Vec<CliScopeItem>>,
    scope_errors: BTreeMap<(CliProvider, String), IpcErrorId>,
    github: BTreeMap<(String, String), crate::model::github::GithubScopeResult>,
}

const BINARY_CACHE_TTL_SECS: i64 = 300;

pub struct Service {
    runner: Arc<dyn Runner>,
    cache: Mutex<Cache>,
}

impl Service {
    pub fn new(runner: Arc<dyn Runner>) -> Self {
        Self {
            runner,
            cache: Mutex::new(Cache::default()),
        }
    }

    pub fn detect(
        &self,
        envs: &[EnvContext],
        provider: CliProvider,
        bound_account: Option<&str>,
    ) -> Result<BTreeMap<EnvId, CliEnvState>> {
        let mut states = BTreeMap::new();
        for env in envs.iter().filter(|e| e.available) {
            let mut state = self.detect_one(env, provider)?;
            if let Some(account) = bound_account {
                state.authenticated &= state.accounts.as_ref().is_some_and(|a| a.iter().any(|x| x == account));
            }
            states.insert(env.id.clone(), state);
        }
        let mut cache = self.cache.lock().map_err(|_| AppError::internal("CLI cache lock"))?;
        cache
            .states
            .retain(|(p, env_id), _| *p != provider || states.contains_key(env_id));
        // Store the unrestricted account sets, even when the returned state is for a bound asset.
        for (env_id, state) in &states {
            let mut cached = state.clone();
            if bound_account.is_some() {
                cached.authenticated = !cached.expired && cached.accounts.as_ref().is_some_and(|a| !a.is_empty());
            }
            cache.states.insert((provider, env_id.clone()), cached);
        }
        // An account no longer available in any of the freshly detected environments has no
        // trustworthy catalog. A later save must not revive it from an old cache entry.
        let accounts: BTreeSet<String> = states
            .values()
            .flat_map(|s| s.accounts.iter().flatten().cloned())
            .collect();
        cache
            .catalogs
            .retain(|(p, a), _| *p != provider || accounts.contains(a));
        cache
            .scope_errors
            .retain(|(p, a), _| *p != provider || accounts.contains(a));
        Ok(states)
    }

    /// P9b：the one-click setup needs the current install fact to decide whether the visible
    /// terminal runs install + login or login only. Discovery is a fixed read-only query.
    pub fn installed(&self, env: &EnvContext, provider: CliProvider) -> bool {
        self.runner
            .run(env, &Query::Discover { provider })
            .ok()
            .and_then(|output| json_output(&output).ok())
            .and_then(|value| value.get("installed").and_then(Value::as_bool))
            .unwrap_or(false)
    }

    fn detect_one(&self, env: &EnvContext, provider: CliProvider) -> Result<CliEnvState> {
        let mut state = CliEnvState {
            installed: false,
            version: None,
            path: None,
            authenticated: false,
            expired: false,
            account: None,
            accounts: None,
            checked_at: crate::time::now_rfc3339(),
        };
        let discovery = self.runner.run(env, &Query::Discover { provider })?;
        let discovered = json_output(&discovery)?;
        // cf is published as an npm package; it cannot be installed or run under an older
        // Node. An unavailable node (empty version) is not evidence of an outdated one.
        if provider == CliProvider::Cloudflare
            && discovered
                .get("nodeVersion")
                .and_then(Value::as_str)
                .filter(|version| !version.trim().is_empty())
                .is_some_and(|version| !node_supported(version))
        {
            return Err(AppError::ipc(IpcErrorId::CliNodeOutdated));
        }
        if discovered.get("installed").and_then(Value::as_bool) != Some(true) {
            return Ok(state);
        }
        let path = discovered
            .get("path")
            .and_then(Value::as_str)
            .filter(|p| valid_path(p, env))
            .ok_or_else(|| AppError::ipc(IpcErrorId::CliCommandUnsupported))?
            .to_string();
        state.installed = true;
        state.path = Some(path.clone());
        let version = self.runner.run(
            env,
            &Query::Version {
                provider,
                path: path.clone(),
            },
        )?;
        state.version = parse_version(&version.stdout);
        if provider == CliProvider::Oracle {
            let profiles = self.runner.run(env, &Query::Profiles { path: path.clone() })?;
            let profiles = json_output(&profiles)?;
            let names: Vec<String> = profiles
                .get("profiles")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|p| valid_account(provider, p))
                .take(MAX_ACCOUNTS)
                .map(String::from)
                .collect();
            let mut ready = Vec::new();
            for profile in names {
                let result = self.runner.run(
                    env,
                    &Query::Identity {
                        provider,
                        path: path.clone(),
                        account: Some(profile.clone()),
                    },
                )?;
                let identity = json_output(&result)?;
                state.expired |= identity.get("expired").and_then(Value::as_bool) == Some(true);
                if identity.get("authenticated").and_then(Value::as_bool) == Some(true) {
                    ready.push(profile);
                }
            }
            state.authenticated = !ready.is_empty();
            state.expired &= !state.authenticated;
            state.account = ready.first().cloned();
            state.accounts = Some(ready);
        } else {
            let identity = self.runner.run(
                env,
                &Query::Identity {
                    provider,
                    path,
                    account: None,
                },
            )?;
            let identity = json_output(&identity)?;
            let (display, accounts, expired) = parse_identity(provider, &identity);
            state.authenticated = !accounts.is_empty() && !expired;
            state.account = display;
            state.accounts = Some(accounts);
            state.expired = expired;
        }
        Ok(state)
    }

    /// Pull metadata from an environment that can operate the requested account. A failed
    /// query invalidates the catalog, so a stale or fabricated draft cannot be saved.
    pub fn scope(
        &self,
        envs: &[EnvContext],
        provider: CliProvider,
        account: Option<&str>,
        assets: &[Asset],
    ) -> Result<Vec<CliScopeItem>> {
        let (account, candidates) = {
            let cache = self.cache.lock().map_err(|_| AppError::internal("CLI cache lock"))?;
            let states: Vec<_> = envs
                .iter()
                .filter(|e| e.available)
                .filter_map(|e| {
                    cache
                        .states
                        .get(&(provider, e.id.clone()))
                        .filter(|s| s.authenticated && !s.expired)
                        .map(|s| (e, s))
                })
                .collect();
            let account = account
                .map(String::from)
                .or_else(|| states.iter().find_map(|(_, s)| s.accounts.as_ref()?.first().cloned()))
                .ok_or_else(|| AppError::ipc(IpcErrorId::CliAccountUnavailable))?;
            if !valid_account(provider, &account) {
                return Err(AppError::ipc(IpcErrorId::CliAccountUnavailable));
            }
            let candidates: Vec<_> = states
                .into_iter()
                .filter(|(_, s)| s.accounts.as_ref().is_some_and(|a| a.contains(&account)))
                .filter_map(|(e, s)| s.path.as_ref().map(|p| (e.clone(), p.clone())))
                .collect();
            if candidates.is_empty() {
                return Err(AppError::ipc(IpcErrorId::CliAccountUnavailable));
            }
            (account, candidates)
        };
        {
            let mut cache = self.cache.lock().map_err(|_| AppError::internal("CLI cache lock"))?;
            cache.catalogs.remove(&(provider, account.clone()));
            cache.scope_errors.remove(&(provider, account.clone()));
        }
        let mut last_error = AppError::ipc(IpcErrorId::CliScopeFailed);
        for (env, path) in candidates {
            let result = self.runner.run(
                &env,
                &Query::Scope {
                    provider,
                    path,
                    account: account.clone(),
                },
            );
            let parsed = result
                .and_then(|o| json_output(&o))
                .and_then(|v| parse_scope(provider, &v, assets));
            match parsed {
                Ok(items) => {
                    let mut cache = self.cache.lock().map_err(|_| AppError::internal("CLI cache lock"))?;
                    if !cache.states.iter().any(|((p, _), state)| {
                        *p == provider
                            && state.authenticated
                            && state.accounts.as_ref().is_some_and(|a| a.contains(&account))
                    }) {
                        return Err(AppError::ipc(IpcErrorId::CliAccountUnavailable));
                    }
                    cache.catalogs.insert((provider, account.clone()), items.clone());
                    cache.scope_errors.remove(&(provider, account.clone()));
                    return Ok(items);
                }
                Err(error) => last_error = error,
            }
        }
        if let Ok(mut cache) = self.cache.lock() {
            cache.scope_errors.insert((provider, account), last_error.to_ipc().id);
        }
        Err(last_error)
    }

    /// Validates a newly created cloud CLI asset under the dynamic auto/manual scope model.
    /// In auto mode, a failed or missing catalog snapshot never blocks saving the account;
    /// exclusions and manual selections still require verified catalog IDs.
    pub fn validate_cloud_scope_create(
        &self,
        provider: CliProvider,
        account: Option<&str>,
        input: &CloudScopeCreateInput,
    ) -> Result<(Vec<CliScopeItem>, CloudScopeConfig)> {
        if !valid_cloud_scope_ids(&input.selected_ids) || !valid_cloud_scope_ids(&input.excluded_ids) {
            return Err(AppError::ipc(IpcErrorId::CliScopeFailed));
        }
        let cache = self.cache.lock().map_err(|_| AppError::internal("CLI cache lock"))?;
        let account = account
            .map(String::from)
            .or_else(|| {
                cache
                    .states
                    .iter()
                    .filter(|((p, _), s)| *p == provider && s.authenticated && !s.expired)
                    .find_map(|(_, s)| s.accounts.as_ref()?.first().cloned())
            })
            .ok_or_else(|| AppError::ipc(IpcErrorId::CliAccountUnavailable))?;
        if !cache.states.iter().any(|((p, _), state)| {
            *p == provider
                && state.authenticated
                && !state.expired
                && state
                    .accounts
                    .as_ref()
                    .is_some_and(|accounts| accounts.contains(&account))
        }) {
            return Err(AppError::ipc(IpcErrorId::CliAccountUnavailable));
        }
        let now = crate::time::now_rfc3339();
        let catalog = cache.catalogs.get(&(provider, account.clone()));
        let last_error = cache.scope_errors.get(&(provider, account)).copied();
        let (items, snapshot_status, snapshot_error_id) = match catalog {
            Some(known) => {
                let ids: BTreeSet<&str> = known.iter().map(|i| i.id.as_str()).collect();
                let check = match input.mode {
                    CloudScopeMode::Auto => &input.excluded_ids,
                    CloudScopeMode::Manual => &input.selected_ids,
                };
                if check.iter().any(|id| !ids.contains(id.as_str())) {
                    return Err(AppError::ipc(IpcErrorId::CliScopeFailed));
                }
                (known.clone(), CloudSnapshotStatus::Complete, None)
            }
            None => {
                if (input.mode == CloudScopeMode::Auto && !input.excluded_ids.is_empty())
                    || (input.mode == CloudScopeMode::Manual && !input.selected_ids.is_empty())
                {
                    return Err(AppError::ipc(IpcErrorId::CliScopeFailed));
                }
                (Vec::new(), CloudSnapshotStatus::Failed, last_error)
            }
        };
        let mut config = CloudScopeConfig {
            mode: input.mode,
            excluded_ids: if input.mode == CloudScopeMode::Auto {
                input.excluded_ids.clone()
            } else {
                Vec::new()
            },
            selected_ids: if input.mode == CloudScopeMode::Manual {
                input.selected_ids.clone()
            } else {
                Vec::new()
            },
            snapshot_status,
            snapshot_error_id,
            checked_at: Some(now),
            revision: 1,
        };
        config.canonicalize();
        let scope = items
            .into_iter()
            .map(|mut item| {
                item.selected = config.includes(&item.id);
                item
            })
            .collect();
        Ok((scope, config))
    }

    /// The draft controls only selection. Names, types, addresses and links come from the
    /// freshly retrieved catalog for this account, never from the invoke payload.
    pub fn validate_scope(
        &self,
        provider: CliProvider,
        account: Option<&str>,
        incoming: &[CliScopeItem],
    ) -> Result<Vec<CliScopeItem>> {
        let cache = self.cache.lock().map_err(|_| AppError::internal("CLI cache lock"))?;
        let account = account
            .map(String::from)
            .or_else(|| {
                cache
                    .states
                    .iter()
                    .filter(|((p, _), s)| *p == provider && s.authenticated)
                    .find_map(|(_, s)| s.accounts.as_ref()?.first().cloned())
            })
            .ok_or_else(|| AppError::ipc(IpcErrorId::CliAccountUnavailable))?;
        if !cache.states.iter().any(|((p, _), state)| {
            *p == provider
                && state.authenticated
                && !state.expired
                && state
                    .accounts
                    .as_ref()
                    .is_some_and(|accounts| accounts.contains(&account))
        }) {
            return Err(AppError::ipc(IpcErrorId::CliAccountUnavailable));
        }
        let catalog = cache
            .catalogs
            .get(&(provider, account))
            .ok_or_else(|| AppError::ipc(IpcErrorId::CliScopeFailed))?;
        if incoming.len() > MAX_SCOPE
            || incoming
                .iter()
                .any(|item| !catalog.iter().any(|known| known.id == item.id))
        {
            return Err(AppError::ipc(IpcErrorId::CliScopeFailed));
        }
        let selected: BTreeSet<&str> = incoming.iter().filter(|i| i.selected).map(|i| i.id.as_str()).collect();
        Ok(catalog
            .iter()
            .map(|item| {
                let mut item = item.clone();
                item.selected = selected.contains(item.id.as_str());
                item
            })
            .collect())
    }

    /// Each environment gets its own effective identity and completeness state. Failure
    /// envelopes carry no additions; callers merge with their persisted historical snapshot.
    pub fn github_scope(
        &self,
        envs: &[EnvContext],
        host: &str,
        owner_login: Option<&str>,
    ) -> Result<crate::model::github::GithubScopeResult> {
        use crate::model::github::*;
        if !valid_github_host(host) || owner_login.is_some_and(|login| !valid_github_owner(login)) {
            return Err(AppError::ipc(IpcErrorId::CliAccountUnavailable));
        }
        let host = host.to_ascii_lowercase();
        let mut result = GithubScopeResult {
            asset_id: None,
            config: GithubConfig {
                host: host.clone(),
                owner: None,
                mode: GithubScopeMode::Auto,
                selected_repo_ids: Vec::new(),
                excluded_repo_ids: Vec::new(),
                revision: 0,
                env_states: BTreeMap::new(),
                migration_pending: false,
            },
            owners: Vec::new(),
            scope: Vec::new(),
            env_states: BTreeMap::new(),
        };
        for env in envs.iter().filter(|env| env.available) {
            let checked_at = crate::time::now_rfc3339();
            let mut state = CliEnvState {
                installed: false,
                version: None,
                path: None,
                authenticated: false,
                expired: false,
                account: None,
                accounts: None,
                checked_at: checked_at.clone(),
            };
            let cached_binary = self
                .cache
                .lock()
                .ok()
                .and_then(|cache| cache.binaries.get(&(CliProvider::Github, env.id.clone())).cloned())
                .filter(|(_, _, at)| {
                    let now = crate::time::now_secs();
                    *at <= now && now - *at < BINARY_CACHE_TTL_SECS
                });
            let queried = (|| {
                let (path, version, from_cache) = if let Some((path, version, _)) = cached_binary {
                    (path, version, true)
                } else {
                    let discovery = json_output(&self.runner.run(
                        env,
                        &Query::Discover {
                            provider: CliProvider::Github,
                        },
                    )?)?;
                    if discovery["installed"] != true {
                        return Err(AppError::ipc(IpcErrorId::CliCommandUnsupported));
                    }
                    let path = discovery["path"]
                        .as_str()
                        .filter(|path| valid_path(path, env))
                        .ok_or_else(|| AppError::ipc(IpcErrorId::CliCommandUnsupported))?
                        .to_string();
                    let version = self
                        .runner
                        .run(
                            env,
                            &Query::Version {
                                provider: CliProvider::Github,
                                path: path.clone(),
                            },
                        )
                        .ok()
                        .and_then(|output| parse_version(&output.stdout));
                    (path, version, false)
                };
                state.installed = true;
                state.path = Some(path.clone());
                state.version = version.clone();
                let run_res = self.runner.run(
                    env,
                    &Query::Github {
                        path: path.clone(),
                        host: host.clone(),
                        owner: owner_login.map(String::from),
                    },
                );
                let parsed_first = match run_res {
                    Ok(out) => json_output(&out),
                    Err(err) => Err(err),
                };
                let binary_missing = matches!(
                    &parsed_first,
                    Ok(val) if val.get("reasonId").and_then(Value::as_str) == Some("cli-binary-missing")
                ) || matches!(
                    &parsed_first,
                    Err(err) if err.is_ipc(IpcErrorId::CliCommandUnsupported)
                );
                if binary_missing {
                    if let Ok(mut cache) = self.cache.lock() {
                        cache.binaries.remove(&(CliProvider::Github, env.id.clone()));
                    }
                    state.installed = false;
                    state.path = None;
                    state.version = None;
                    if from_cache {
                        let discovery = json_output(&self.runner.run(
                            env,
                            &Query::Discover {
                                provider: CliProvider::Github,
                            },
                        )?)?;
                        if discovery["installed"] != true {
                            return Err(AppError::ipc(IpcErrorId::CliCommandUnsupported));
                        }
                        let fresh_path = discovery["path"]
                            .as_str()
                            .filter(|p| valid_path(p, env))
                            .ok_or_else(|| AppError::ipc(IpcErrorId::CliCommandUnsupported))?
                            .to_string();
                        let fresh_ver = self
                            .runner
                            .run(
                                env,
                                &Query::Version {
                                    provider: CliProvider::Github,
                                    path: fresh_path.clone(),
                                },
                            )
                            .ok()
                            .and_then(|o| parse_version(&o.stdout));
                        state.installed = true;
                        state.path = Some(fresh_path.clone());
                        state.version = fresh_ver.clone();
                        let out = self.runner.run(
                            env,
                            &Query::Github {
                                path: fresh_path.clone(),
                                host: host.clone(),
                                owner: owner_login.map(String::from),
                            },
                        )?;
                        let fresh_val = json_output(&out)?;
                        if fresh_val.get("reasonId").and_then(Value::as_str) == Some("cli-binary-missing") {
                            state.installed = false;
                            state.path = None;
                            state.version = None;
                            return Err(AppError::ipc(IpcErrorId::CliCommandUnsupported));
                        }
                        if let Ok(mut cache) = self.cache.lock() {
                            cache.binaries.insert(
                                (CliProvider::Github, env.id.clone()),
                                (fresh_path, fresh_ver, crate::time::now_secs()),
                            );
                        }
                        Ok(fresh_val)
                    } else {
                        Err(AppError::ipc(IpcErrorId::CliCommandUnsupported))
                    }
                } else {
                    let val = parsed_first?;
                    if let Ok(mut cache) = self.cache.lock() {
                        cache.binaries.insert(
                            (CliProvider::Github, env.id.clone()),
                            (path, version, crate::time::now_secs()),
                        );
                    }
                    Ok(val)
                }
            })();
            let (mut snapshot, owners) = match queried
                .and_then(|value| parse_github_snapshot(&value, &host, &checked_at))
            {
                Ok(parsed) => parsed,
                Err(err) => {
                    let timed_out = matches!(
                        &err,
                        AppError::Ipc { id: IpcErrorId::CliScopeFailed, params }
                            if matches!(params.get("reason"), Some(crate::model::ParamValue::Str(s)) if s == "scope-timeout")
                    );
                    (
                        GithubSnapshot {
                            status: if timed_out {
                                GithubSnapshotStatus::Partial
                            } else {
                                GithubSnapshotStatus::Offline
                            },
                            identity: None,
                            owner: None,
                            repos: Vec::new(),
                            checked_at,
                            last_complete_at: None,
                            reason_id: Some(
                                if timed_out {
                                    "scope-timeout"
                                } else if state.installed {
                                    "offline"
                                } else {
                                    "cli-not-installed"
                                }
                                .into(),
                            ),
                        },
                        Vec::new(),
                    )
                }
            };
            if let Some(owner) = &snapshot.owner {
                if owner_login.is_some_and(|login| !owner.login.eq_ignore_ascii_case(login))
                    || result.config.owner.as_ref().is_some_and(|known| known.id != owner.id)
                {
                    snapshot.status = GithubSnapshotStatus::Denied;
                    snapshot.repos.clear();
                    snapshot.reason_id = Some("owner-changed".into());
                } else if snapshot.status == GithubSnapshotStatus::Complete {
                    result.config.owner = Some(owner.clone());
                }
            }
            // Login validity and owner-scope completeness are independent facts.
            state.authenticated = snapshot.identity.is_some();
            state.account = snapshot.identity.as_ref().map(|identity| identity.login.clone());
            state.accounts = Some(owners.iter().map(|owner| owner.login.clone()).collect());
            for owner in owners {
                if !result.owners.iter().any(|known| known.id == owner.id) {
                    result.owners.push(owner);
                }
            }
            result.config.env_states.insert(env.id.clone(), snapshot);
            result.env_states.insert(env.id.clone(), state);
        }
        result.config.canonicalize();
        let configuration = result.config.clone();
        for snapshot in result.config.env_states.values_mut() {
            for repo in &mut snapshot.repos {
                repo.selected = configuration.includes(repo);
            }
        }
        result.scope = result.config.scope();
        self.cache
            .lock()
            .map_err(|_| AppError::internal("CLI cache lock"))?
            .github
            .insert((host, owner_login.unwrap_or("").to_ascii_lowercase()), result.clone());
        Ok(result)
    }

    /// New asset input has no authority to describe repositories or the effective login.
    /// It can only select stable IDs from the just-verified complete metadata receipt.
    pub fn validate_github_create(
        &self,
        input: &crate::model::github::GithubCreateInput,
    ) -> Result<crate::model::github::GithubScopeResult> {
        use crate::model::github::*;
        if !valid_github_host(&input.host)
            || !valid_github_owner(&input.owner_login)
            || !valid_github_ids(&input.selected_repo_ids)
            || !valid_github_ids(&input.excluded_repo_ids)
        {
            return Err(AppError::ipc(IpcErrorId::CliScopeFailed));
        }
        let mut result = self
            .cache
            .lock()
            .map_err(|_| AppError::internal("CLI cache lock"))?
            .github
            .get(&(input.host.to_ascii_lowercase(), input.owner_login.to_ascii_lowercase()))
            .cloned()
            .ok_or_else(|| AppError::ipc(IpcErrorId::CliScopeFailed))?;
        if result.config.owner.is_none()
            || !result
                .config
                .env_states
                .values()
                .any(|snapshot| snapshot.status == GithubSnapshotStatus::Complete && snapshot.identity.is_some())
        {
            return Err(AppError::ipc(IpcErrorId::CliScopePermission));
        }
        let known: BTreeSet<_> = result
            .config
            .env_states
            .values()
            .filter(|snapshot| snapshot.status == GithubSnapshotStatus::Complete)
            .flat_map(|snapshot| snapshot.repos.iter().map(|repo| repo.id.as_str()))
            .collect();
        if input.mode == GithubScopeMode::Manual
            && input.selected_repo_ids.iter().any(|id| !known.contains(id.as_str()))
        {
            return Err(AppError::ipc(IpcErrorId::CliScopeFailed));
        }
        result.config.mode = input.mode;
        result.config.selected_repo_ids = input.selected_repo_ids.clone();
        result.config.excluded_repo_ids = input.excluded_repo_ids.clone();
        result.config.revision = 1;
        result.config.canonicalize();
        let config = result.config.clone();
        for snapshot in result.config.env_states.values_mut() {
            for repo in &mut snapshot.repos {
                repo.selected = snapshot.status == GithubSnapshotStatus::Complete && config.includes(repo);
            }
        }
        result.scope = result.config.scope();
        Ok(result)
    }

    pub fn open_terminal(&self, env: &EnvContext, command: &str) -> Result<()> {
        if !env.available || !terminal_command_allowed(env, command) {
            return Err(AppError::ipc(IpcErrorId::TerminalCommandInvalid));
        }
        self.runner.open_terminal(env, command)
    }
}

pub fn terminal_command_allowed(env: &EnvContext, command: &str) -> bool {
    const COMMON: &[&str] = &[
        "npm install --global cf",
        "pnpm add --global cf",
        "cf auth login",
        "npm install -g vercel",
        "pnpm add -g vercel",
        "bun add -g vercel",
        "vercel login",
        "pip install oci-cli",
        "oci setup bootstrap",
        "gh auth login",
    ];
    COMMON.contains(&command)
        || if env.is_windows() {
            matches!(
                command,
                "winget install --exact --id Oracle.OCI-CLI" | "winget install --id GitHub.cli"
            )
        } else {
            command
                == r#"bash -c "$(curl -L https://raw.githubusercontent.com/oracle/oci-cli/master/scripts/install/install.sh)""#
                || command == "sudo apt install gh"
        }
}

pub(crate) fn valid_account(provider: CliProvider, account: &str) -> bool {
    if provider == CliProvider::Cloudflare {
        return account.len() == 32 && account.bytes().all(|b| b.is_ascii_hexdigit());
    }
    if provider == CliProvider::Github {
        return valid_github_owner(account);
    }
    !account.is_empty()
        && account.len() <= MAX_TEXT
        && !account.starts_with(['-', '.'])
        && account
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub(crate) fn valid_cloud_scope_ids(ids: &[String]) -> bool {
    ids.len() <= MAX_SCOPE
        && ids.iter().collect::<BTreeSet<_>>().len() == ids.len()
        && ids
            .iter()
            .all(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
}

fn parse_github_snapshot(
    value: &Value,
    host: &str,
    checked_at: &str,
) -> Result<(
    crate::model::github::GithubSnapshot,
    Vec<crate::model::github::GithubOwner>,
)> {
    use crate::model::github::*;
    let invalid = || AppError::ipc(IpcErrorId::CliScopeFailed);
    let status = match value["status"].as_str() {
        Some("complete") => GithubSnapshotStatus::Complete,
        Some("partial") => GithubSnapshotStatus::Partial,
        Some("offline") => GithubSnapshotStatus::Offline,
        Some("denied") => GithubSnapshotStatus::Denied,
        _ => return Err(invalid()),
    };
    let owner = |value: &Value| -> Result<GithubOwner> {
        let owner: GithubOwner = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
        if !valid_github_node(&owner.id) || !valid_github_owner(&owner.login) {
            return Err(invalid());
        }
        Ok(owner)
    };
    let identity = value
        .get("identity")
        .map(|value| -> Result<GithubIdentity> {
            let identity: GithubIdentity = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
            if identity.host != host || !valid_github_node(&identity.id) || !valid_github_owner(&identity.login) {
                return Err(invalid());
            }
            Ok(identity)
        })
        .transpose()?;
    let bound = value.get("owner").map(owner).transpose()?;
    let owners = value["owners"]
        .as_array()
        .filter(|owners| owners.len() <= 100)
        .ok_or_else(invalid)?
        .iter()
        .map(owner)
        .collect::<Result<Vec<_>>>()?;
    let items = value["items"]
        .as_array()
        .filter(|items| items.len() <= 500)
        .ok_or_else(invalid)?;
    let mut repos = Vec::new();
    let mut seen = BTreeSet::new();
    for item in items {
        let repo = GithubRepo {
            id: item["id"].as_str().ok_or_else(invalid)?.into(),
            name: item["name"].as_str().ok_or_else(invalid)?.into(),
            owner_id: item["ownerId"].as_str().ok_or_else(invalid)?.into(),
            database_id: item
                .get("databaseId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty() && id.len() <= 20 && id.bytes().all(|byte| byte.is_ascii_digit()))
                .map(String::from),
            default_branch: item
                .get("defaultBranch")
                .and_then(Value::as_str)
                .filter(|branch| valid_branch(branch))
                .map(String::from),
            visibility: match item["visibility"].as_str() {
                Some("public") => Some(RepoVisibility::Public),
                Some("private") => Some(RepoVisibility::Private),
                Some("internal") => Some(RepoVisibility::Internal),
                _ => None,
            },
            selected: false,
        };
        if !valid_github_ids(std::slice::from_ref(&repo.id))
            || !valid_repo_name(&repo.name)
            || bound.as_ref().is_none_or(|owner| {
                owner.id != repo.owner_id
                    || !repo
                        .name
                        .split('/')
                        .next()
                        .is_some_and(|login| login.eq_ignore_ascii_case(&owner.login))
            })
            || !seen.insert(repo.id.clone())
        {
            return Err(invalid());
        }
        repos.push(repo);
    }
    if status != GithubSnapshotStatus::Complete && !repos.is_empty() {
        return Err(invalid());
    }
    let reason_id = value
        .get("reasonId")
        .and_then(Value::as_str)
        .filter(|reason| {
            [
                "scope-timeout",
                "pagination-incomplete",
                "invalid-metadata",
                "permission-denied",
                "rate-limited",
                "offline",
                "owner-changed",
                "identity-changed",
                "invalid-owner",
            ]
            .contains(reason)
        })
        .map(String::from);
    Ok((
        GithubSnapshot {
            status,
            identity,
            owner: bound,
            repos,
            checked_at: checked_at.into(),
            last_complete_at: (status == GithubSnapshotStatus::Complete).then(|| checked_at.into()),
            reason_id,
        },
        owners,
    ))
}

/// `owner/name`：仓库名是字母、数字和 `.` `_` `-`，最长 100，不能是 `.` 或 `..`
fn valid_repo_name(full: &str) -> bool {
    let Some((owner, name)) = full.split_once('/') else {
        return false;
    };
    valid_github_owner(owner)
        && !name.is_empty()
        && name.len() <= 100
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// 分支名写进 Skill 的表格：git 不允许空白和控制字符，这里再排除表格和代码块会用到的符号
fn valid_branch(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 255
        && !branch.starts_with('-')
        && !branch.chars().any(|c| {
            c.is_control() || c.is_whitespace() || matches!(c, '`' | '|' | '\\' | '~' | '^' | ':' | '?' | '*' | '[')
        })
}

pub(crate) fn valid_path(path: &str, env: &EnvContext) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.chars().any(char::is_control)
        && if env.is_windows() {
            let bytes = path.as_bytes();
            (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\'))
                || path.starts_with(r"\\")
        } else {
            path.starts_with('/')
        }
}

/// `cf` prints `v22.20.0`; accept the exact supported majors/minors from its engines field.
fn node_supported(text: &str) -> bool {
    let Some(version) = text
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find(|part| part.split('.').count() >= 2)
    else {
        return false;
    };
    let mut parts = version.split('.');
    let (Some(major), Some(minor)) = (
        parts.next().and_then(|v| v.parse::<u64>().ok()),
        parts.next().and_then(|v| v.parse::<u64>().ok()),
    ) else {
        return false;
    };
    (major == 22 && minor >= 23) || (major == 24 && minor >= 22) || (major == 26 && minor >= 12)
}

fn parse_version(output: &str) -> Option<String> {
    output
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find(|s| {
            let parts: Vec<_> = s.split('.').collect();
            parts.len() >= 2
                && parts.len() <= 4
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(String::from)
}

fn json_output(output: &QueryOutput) -> Result<Value> {
    // No parsing error is allowed to include source text (it could be an unexpected credential).
    let value: Value =
        serde_json::from_str(output.stdout.trim()).map_err(|_| AppError::ipc(IpcErrorId::CliCommandUnsupported))?;
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        let id = match error {
            "cli-account-unavailable" => IpcErrorId::CliAccountUnavailable,
            "cli-scope-permission" => IpcErrorId::CliScopePermission,
            "cli-command-unsupported" => IpcErrorId::CliCommandUnsupported,
            _ => IpcErrorId::CliScopeFailed,
        };
        return Err(AppError::ipc(id));
    }
    if output.code != Some(0) && value.get("authenticated").is_none() && value.get("loggedIn").is_none() {
        return Err(AppError::ipc(IpcErrorId::CliScopeFailed));
    }
    Ok(value)
}

fn clean_text(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect()
}

fn parse_identity(provider: CliProvider, value: &Value) -> (Option<String>, Vec<String>, bool) {
    let expired = value.get("expired").and_then(Value::as_bool) == Some(true);
    if value.get("loggedIn").and_then(Value::as_bool) == Some(false)
        || value.get("authenticated").and_then(Value::as_bool) == Some(false)
    {
        return (None, Vec::new(), expired);
    }
    let mut accounts = Vec::new();
    let display = match provider {
        CliProvider::Cloudflare => {
            for account in value.get("accounts").and_then(Value::as_array).into_iter().flatten() {
                if let Some(id) = account
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| valid_account(provider, id))
                {
                    accounts.push(id.to_string());
                }
            }
            value.get("email").and_then(Value::as_str).map(clean_text)
        }
        CliProvider::Vercel => {
            let account_id = |team: &Value| {
                team.get("id")
                    .and_then(Value::as_str)
                    .filter(|id| valid_account(provider, id))
                    .or_else(|| {
                        team.get("slug")
                            .and_then(Value::as_str)
                            .filter(|id| valid_account(provider, id))
                    })
                    .map(String::from)
            };
            let teams = value.get("teams").and_then(Value::as_array);
            let stable_ids = [value.get("globalTeam"), value.get("team")]
                .into_iter()
                .flatten()
                .chain(teams.into_iter().flatten())
                .any(|team| {
                    team.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| valid_account(provider, id))
                });
            let listed_ids: BTreeSet<_> = teams.into_iter().flatten().filter_map(account_id).collect();
            for key in ["team", "globalTeam"] {
                if let Some(id) = value.get(key).and_then(account_id)
                    && (!stable_ids || teams.is_none() || listed_ids.contains(&id))
                {
                    accounts.push(id);
                }
            }
            // Current `teams list --format=json` advertises every usable scope, including
            // a personal user ID only for legacy accounts. Northstar usernames are not scopes.
            if !stable_ids
                && !teams.is_some_and(Vec::is_empty)
                && let Some(username) = value
                    .get("username")
                    .and_then(Value::as_str)
                    .filter(|id| valid_account(provider, id))
            {
                accounts.push(username.to_string());
            }
            for team in teams.into_iter().flatten() {
                if let Some(id) = account_id(team) {
                    accounts.push(id);
                }
            }
            ["team", "globalTeam"]
                .into_iter()
                .find_map(|key| {
                    let team = value.get(key)?;
                    if stable_ids && teams.is_some() && !listed_ids.contains(&account_id(team)?) {
                        return None;
                    }
                    team.get("slug")?.as_str().filter(|slug| !slug.is_empty())
                })
                .or_else(|| value.get("username").and_then(Value::as_str))
                .map(clean_text)
        }
        CliProvider::Oracle => None,
        // 命令总是以 gh 当前的活动账号执行，没有按命令指定账号的参数，所以只认活动账号
        CliProvider::Github => {
            let login = value
                .get("login")
                .and_then(Value::as_str)
                .filter(|login| valid_github_owner(login));
            if let Some(login) = login {
                accounts.push(login.to_string());
            }
            login.map(clean_text)
        }
    };
    let mut seen = BTreeSet::new();
    accounts.retain(|id| seen.insert(id.clone()));
    accounts.truncate(MAX_ACCOUNTS);
    (display, accounts, expired)
}

fn oci_metadata(value: &Value) -> OciInstanceMetadata {
    let token = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty() && s.len() <= 128 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            })
            .map(String::from)
    };
    OciInstanceMetadata {
        region: token("region")
            .filter(|r| r.contains('-') && r.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())),
        shape: token("shape"),
        lifecycle_state: token("lifecycleState").filter(|s| s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')),
        observed_at: crate::time::now_rfc3339(),
    }
}

fn parse_scope(provider: CliProvider, value: &Value, assets: &[Asset]) -> Result<Vec<CliScopeItem>> {
    let items = value
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::ipc(IpcErrorId::CliScopeFailed))?;
    if items.len() > MAX_SCOPE {
        return Err(AppError::ipc(IpcErrorId::CliScopeFailed));
    }
    let mut parsed = BTreeMap::new();
    for value in items {
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
            .ok_or_else(|| AppError::ipc(IpcErrorId::CliScopeFailed))?;
        let name = value
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| AppError::ipc(IpcErrorId::CliScopeFailed))?;
        let kind = match (provider, value.get("kind").and_then(Value::as_str)) {
            (CliProvider::Cloudflare, Some("zone")) => CliScopeKind::Zone,
            (CliProvider::Cloudflare, Some("worker")) => CliScopeKind::Worker,
            (CliProvider::Cloudflare, Some("pages")) => CliScopeKind::Pages,
            (CliProvider::Vercel, Some("project")) => CliScopeKind::Project,
            (CliProvider::Oracle, Some("instance")) => CliScopeKind::Instance,
            (CliProvider::Github, Some("repo")) => CliScopeKind::Repo,
            _ => return Err(AppError::ipc(IpcErrorId::CliScopeFailed)),
        };
        // 仓库名是 owner/name，Skill 里原样写出，只接受 GitHub 允许的字符
        if kind == CliScopeKind::Repo && !valid_repo_name(name) {
            return Err(AppError::ipc(IpcErrorId::CliScopeFailed));
        }
        let (default_branch, visibility) = if kind == CliScopeKind::Repo {
            (
                value
                    .get("defaultBranch")
                    .and_then(Value::as_str)
                    .filter(|b| valid_branch(b))
                    .map(String::from),
                match value.get("visibility").and_then(Value::as_str) {
                    Some("public") => Some(RepoVisibility::Public),
                    Some("private") => Some(RepoVisibility::Private),
                    Some("internal") => Some(RepoVisibility::Internal),
                    _ => None,
                },
            )
        } else {
            (None, None)
        };
        let addresses: Vec<IpAddr> = value
            .get("addresses")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|s| s.parse().ok())
            .collect();
        let linked = (kind == CliScopeKind::Zone)
            .then(|| {
                assets
                    .iter()
                    .filter_map(Asset::as_server)
                    .find(|a| {
                        a.connection
                            .host
                            .as_deref()
                            .or_else(|| a.connection.resolved.as_ref().map(|r| r.hostname.as_str()))
                            .and_then(|h| h.parse::<IpAddr>().ok())
                            .is_some_and(|ip| addresses.contains(&ip))
                    })
                    .map(|a| a.id.clone())
            })
            .flatten();
        let address = if kind == CliScopeKind::Instance {
            value
                .get("address")
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<IpAddr>().ok())
                .map(|ip| ip.to_string())
        } else {
            None
        };
        let name = clean_text(name);
        if name.is_empty() {
            return Err(AppError::ipc_with(
                IpcErrorId::CliScopeFailed,
                params! { "reason" => "invalid-metadata" },
            ));
        }
        parsed.insert(
            id.to_string(),
            CliScopeItem {
                id: id.to_string(),
                kind,
                name,
                selected: false,
                linked_asset_id: linked,
                oci: (kind == CliScopeKind::Instance).then(|| oci_metadata(value)),
                address,
                default_branch,
                visibility,
                repo_source: value
                    .get("repoSource")
                    .and_then(|source| serde_json::from_value::<crate::model::asset::RepoSource>(source.clone()).ok())
                    .filter(crate::model::asset::RepoSource::valid),
            },
        );
    }
    Ok(parsed.into_values().collect())
}

#[cfg(test)]
mod tests;
