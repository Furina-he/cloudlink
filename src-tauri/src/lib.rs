//! CloudLink 后端（PRD 第八章）

pub mod cli;
pub use cloudlink_core::{
    compile, db, delegation, env, error, fsx, guard, hub, memory, model, monitor, monitor_contract, new_id, notes,
    operations, params, paths, proc, projects, remote, time, workspace,
};
pub mod deliver;
mod desktop;
pub mod ipc;
pub mod probe;
pub mod secret;
pub mod ssh;
pub mod tray;
pub mod update;
mod window_chrome;

#[cfg(test)]
pub use cloudlink_core::testkit;

fn monitor_notification_target(
    action: &tauri_plugin_notification::ActionPerformed,
) -> Option<model::monitor::MonitorLocateEvent> {
    if action.action_id() != "tap" {
        return None;
    }
    let value = action.notification()?.extra().get("monitorEvent")?;
    serde_json::from_value(value.clone()).ok()
}

struct TauriMonitorNotifier {
    app: tauri::AppHandle,
    isolated: bool,
}

impl ipc::MonitorNotifier for TauriMonitorNotifier {
    fn notify(
        &self,
        msg: &cloudlink_core::monitor::alerts::DesktopNotificationMessage,
    ) -> std::result::Result<(), String> {
        if self.isolated {
            return Ok(());
        }
        use tauri_plugin_notification::NotificationExt;
        self.app
            .notification()
            .builder()
            .title(&msg.title)
            .body(&msg.body)
            .extra(
                "monitorEvent",
                model::monitor::MonitorLocateEvent {
                    asset_id: msg.asset_id.clone(),
                    event_id: msg.event_id.clone(),
                    observed_at_ms: msg.observed_at_ms,
                },
            )
            .show()
            .map_err(|e| e.to_string())
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    use std::sync::Arc;
    use tauri::Manager;
    use tauri_plugin_log::{Target, TargetKind};

    let paths = paths::Paths::from_env().expect("invalid CloudLink paths");
    // Publish starting before logging, database initialization or WebView setup.
    // A second production instance still reaches the single-instance plugin to focus the first.
    let early_runtime = match ipc::begin_runtime(&paths) {
        Ok(owner) => Some(owner),
        Err(error) if !paths.isolated && error.to_string().contains("runtime-instance-active") => None,
        Err(error) => panic!("could not initialize CloudLink runtime: {error}"),
    };
    let mut context = tauri::generate_context!();
    desktop::configure(context.config_mut(), &paths).expect("could not prepare CloudLink desktop storage");
    let show_when_ready = window_chrome::prepare(context.config_mut());
    let log_dir = paths.log_dir();

    let mut builder = tauri::Builder::default();
    if !paths.isolated {
        // 单实例插件必须最先注册；askpass 辅助进程在 main() 第一行就已经退出，不会走到这里
        // 隔离实例不转发给另一个数据根的窗口，也不读取它的插件状态。
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main(app);
        }));
        // 开机启动只写当前用户的启动项；隔离实例不注册，不碰真实系统设置
        builder = builder.plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ));
    }
    let app = builder
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(window_chrome::restore_flags())
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        // F-406：只在 Rust 侧调用，capability 不给前端授予 updater:* 权限
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_log::Builder::default()
                .targets([
                    Target::new(TargetKind::Stdout),
                    Target::new(TargetKind::Folder {
                        path: log_dir,
                        file_name: None,
                    }),
                ])
                .level(if cfg!(debug_assertions) {
                    log::LevelFilter::Info
                } else {
                    log::LevelFilter::Warn
                })
                .build(),
        )
        .setup(move |app| {
            app.manage(window_chrome::WindowChrome::new(show_when_ready));
            let events = Arc::new(ipc::TauriEvents(app.handle().clone()));
            let isolated = paths.isolated;
            let backend = ipc::Backend::open_with_runtime(paths, events, early_runtime)?;
            if let Ok(resource_dir) = app.path().resource_dir() {
                backend.set_monitor_bundled_dir(resource_dir.join("probe"));
            }
            backend.start_updates(
                &app.package_info().version.to_string(),
                Arc::new(update::PluginSource::new(app.handle().clone(), isolated)),
            );
            backend.set_monitor_notifier(Arc::new(TauriMonitorNotifier {
                app: app.handle().clone(),
                isolated,
            }));
            if !isolated {
                use tauri_plugin_autostart::ManagerExt;
                use tauri_plugin_notification::NotificationExt;
                let weak = Arc::downgrade(&backend);
                let window = app.handle().clone();
                app.notification().on_action(move |action| {
                    if let Some(target) = monitor_notification_target(action)
                        && let Some(backend) = weak.upgrade()
                        && backend
                            .locate_monitor_event(target.asset_id, target.event_id, target.observed_at_ms)
                            .is_ok()
                    {
                        tray::show_main(&window);
                    }
                })?;
                backend.start_monitor_scheduler();
                let handle = app.handle().clone();
                backend.set_autostart_hook(Box::new(move |on| {
                    let launcher = handle.autolaunch();
                    if on { launcher.enable() } else { launcher.disable() }.is_ok()
                }));
            }
            app.manage(backend);
            app.manage(Arc::new(tray::TrayState::default()));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            ipc::commands::detect_environments,
            ipc::commands::list_ssh_hosts,
            ipc::commands::list_assets,
            ipc::commands::save_asset,
            ipc::commands::delete_asset,
            ipc::commands::list_projects,
            ipc::commands::discover_project_candidates,
            ipc::commands::save_project,
            ipc::commands::verify_project,
            ipc::commands::delete_project,
            ipc::commands::import_hosts,
            ipc::commands::test_connection,
            ipc::commands::cancel_connection_test,
            ipc::commands::trust_host_key,
            ipc::commands::set_password,
            ipc::commands::get_saved_password,
            ipc::commands::convert_to_key_auth,
            ipc::commands::copy_key_to_wsl,
            ipc::commands::copy_key_to_ssh_dir,
            ipc::commands::check_key,
            ipc::commands::list_relations,
            ipc::commands::get_ssh_config_status,
            ipc::commands::add_ssh_include,
            ipc::commands::set_distribute,
            ipc::commands::set_distribute_many,
            ipc::commands::set_mode,
            ipc::commands::detect_cli_environment,
            ipc::commands::start_cli_setup,
            ipc::commands::refresh_cli_scope,
            ipc::commands::set_cli_scope,
            ipc::commands::save_cloud_scope,
            ipc::commands::get_github_scope,
            ipc::commands::save_github_scope,
            ipc::commands::get_runtime_status,
            ipc::commands::open_env_terminal,
            ipc::commands::start_probe,
            ipc::commands::cancel_probe,
            ipc::commands::confirm_probe_items,
            ipc::commands::undo_probe,
            ipc::commands::get_skill_config,
            ipc::commands::save_skill_config,
            ipc::commands::preview_skill,
            ipc::commands::get_compile_status,
            ipc::commands::list_targets,
            ipc::commands::set_target_enabled,
            ipc::commands::set_targets_enabled,
            ipc::commands::add_custom_target,
            ipc::commands::remove_custom_target,
            ipc::commands::list_inclusions,
            ipc::commands::list_deliveries,
            ipc::commands::check_deliveries,
            ipc::commands::take_over_target,
            ipc::commands::undo_backup,
            ipc::commands::remove_all_deliveries,
            ipc::commands::get_guard_status,
            ipc::commands::install_guard,
            ipc::commands::remove_guard,
            ipc::commands::get_guard_rules,
            ipc::commands::list_operations,
            ipc::commands::list_notes,
            ipc::commands::merge_notes,
            ipc::commands::dismiss_notes,
            ipc::commands::get_memory_overview,
            ipc::commands::list_memory_revisions,
            ipc::commands::get_memory_graph,
            ipc::commands::search_memory,
            ipc::commands::get_memory_detail,
            ipc::commands::save_memory_link,
            ipc::commands::delete_memory_link,
            ipc::commands::save_memory_entry,
            ipc::commands::revert_memory_entry,
            ipc::commands::delete_memory_entry,
            ipc::commands::run_memory_maintenance,
            ipc::commands::promote_legacy_note,
            ipc::commands::list_tasks,
            ipc::commands::get_task_detail,
            ipc::commands::save_task,
            ipc::commands::update_task_status,
            ipc::commands::delete_task,
            ipc::commands::get_remote_overview,
            ipc::commands::update_remote_config,
            ipc::commands::download_cloudflared,
            ipc::commands::start_remote_server,
            ipc::commands::stop_remote_server,
            ipc::commands::create_remote_client,
            ipc::commands::create_remote_direct_url,
            ipc::commands::copy_remote_direct_url,
            ipc::commands::reset_remote_direct_url,
            ipc::commands::update_remote_client_grants,
            ipc::commands::set_asset_remote_grant,
            ipc::commands::test_remote_client,
            ipc::commands::revoke_remote_client,
            ipc::commands::revoke_all_remote_tokens,
            ipc::commands::get_execution_overview,
            ipc::commands::detect_executors,
            ipc::commands::update_execution_config,
            ipc::commands::set_executor_enabled,
            ipc::commands::update_project_remote_access,
            ipc::commands::update_project_execution_pref,
            ipc::commands::delegate_task,
            ipc::commands::switch_task_executor,
            ipc::commands::cancel_task_run,
            ipc::commands::register_remote_executor,
            ipc::commands::verify_remote_executor,
            ipc::commands::remove_remote_executor,
            ipc::commands::get_hub_overview,
            ipc::commands::deploy_hub_to_vps,
            ipc::commands::pair_existing_hub,
            ipc::commands::disconnect_hub,
            ipc::commands::sync_hub_now,
            ipc::commands::set_offline_server_access,
            ipc::commands::save_offline_cloud_adapter,
            ipc::commands::verify_offline_cloud_adapter,
            ipc::commands::resolve_hub_conflict,
            ipc::commands::list_server_monitors,
            ipc::commands::get_server_monitor,
            ipc::commands::install_server_monitor,
            ipc::commands::verify_server_monitor,
            ipc::commands::stop_server_monitor,
            ipc::commands::uninstall_server_monitor,
            ipc::commands::purge_server_monitor_history,
            ipc::commands::read_server_ssh_snapshot,
            ipc::commands::sync_server_monitor,
            ipc::commands::query_server_monitor_history,
            ipc::commands::update_server_monitor_policy,
            ipc::commands::list_monitor_alerts,
            ipc::commands::get_monitor_alert_prefs,
            ipc::commands::update_monitor_alert_prefs,
            ipc::commands::acknowledge_monitor_alert,
            ipc::commands::acknowledge_all_monitor_alerts,
            ipc::commands::locate_monitor_event,
            ipc::commands::inspect_server_services,
            ipc::commands::list_watched_services,
            ipc::commands::set_watched_service,
            ipc::commands::fetch_service_logs,
            ipc::commands::update_docker_events_config,
            ipc::commands::list_monitor_endpoints,
            ipc::commands::save_monitor_endpoint,
            ipc::commands::delete_monitor_endpoint,
            ipc::commands::run_monitor_endpoint_check,
            ipc::commands::list_monitor_hub_sync_configs,
            ipc::commands::set_monitor_hub_sync,
            ipc::commands::list_monitor_cloud_links,
            ipc::commands::confirm_monitor_cloud_link,
            ipc::commands::remove_monitor_cloud_link,
            ipc::commands::get_monitor_event_context,
            ipc::commands::list_activity,
            ipc::commands::get_settings,
            ipc::commands::update_settings,
            ipc::commands::get_probe_script,
            ipc::commands::reset_data,
            ipc::commands::get_update_status,
            ipc::commands::install_update,
            ipc::commands::all_read_only,
            ipc::commands::set_tray_copy,
            window_chrome::set_window_theme,
        ])
        .build(context)
        .expect("error while running CloudLink");
    app.run(|handle, event| {
        if let tauri::RunEvent::WindowEvent { label, event, .. } = &event
            && let Some(window) = handle.get_webview_window(label)
        {
            window_chrome::on_window_event(&window, event);
        }
        // F-407：关闭窗口时留在托盘（设置里可改为退出）。托盘还没建好时照常关闭，免得窗口找不回来
        if let tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } = &event
            && label == "main"
            && handle.tray_by_id("cloudlink").is_some()
            && handle
                .try_state::<Arc<ipc::Backend>>()
                .and_then(|b| b.get_settings().ok())
                .is_some_and(|s| s.close_to_tray)
        {
            api.prevent_close();
            if let Some(w) = handle.get_webview_window("main") {
                let _ = w.hide();
            }
            return;
        }
        if matches!(
            event,
            tauri::RunEvent::ExitRequested { .. }
                | tauri::RunEvent::Exit
                | tauri::RunEvent::WindowEvent {
                    event: tauri::WindowEvent::CloseRequested { .. },
                    ..
                }
        ) && let Some(backend) = handle.try_state::<Arc<ipc::Backend>>()
        {
            backend.stop_execution();
            backend.cancel_all_jobs();
        }
    });
}
