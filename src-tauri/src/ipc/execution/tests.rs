use super::*;
use crate::ipc::tests::Fixture;
use crate::model::asset::Mode;

fn ready() -> Fixture {
    let fixture = Fixture::new();
    let asset = fixture.seed_ready_server();
    fixture.backend.set_mode(asset.id(), Mode::AutoOps).unwrap();
    fixture
}

#[test]
fn owned_routes_are_independent_of_the_desktop_approval_protocol() {
    let fixture = ready();
    let root = &fixture.paths.data_dir;
    let snapshot = runtime::snapshot(root).unwrap();
    assert!(snapshot.get("capability").is_none() && snapshot.get("endpoint").is_none());
    let manifest = guard_rules::routes::load(root).unwrap();
    assert_eq!(manifest["version"], runtime::VERSION);
    let asset = fixture
        .backend
        .list_assets()
        .unwrap()
        .into_iter()
        .find(|a| a.as_server().is_some())
        .unwrap();
    let route = guard_rules::routes::select(&manifest, asset.id(), "windows").unwrap();
    assert_eq!(route["policy"]["mode"], "auto-ops");
    fixture.backend.set_mode(asset.id(), Mode::ConfirmChanges).unwrap();
    let latest = guard_rules::routes::load(root).unwrap();
    assert_ne!(latest["revision"], manifest["revision"]);
    assert_eq!(
        guard_rules::routes::select(&latest, asset.id(), "windows").unwrap()["policy"]["mode"],
        "confirm-changes"
    );
    fixture.backend.stop_execution();
    assert_eq!(
        fixture.backend.get_runtime_status().unwrap().state,
        RuntimeState::Stopped
    );
    assert_eq!(guard_rules::routes::load(root).unwrap(), latest);
}

#[test]
fn mismatched_or_missing_policy_cannot_reenable_a_route() {
    let fixture = ready();
    let root = &fixture.paths.data_dir;
    let mut manifest = guard_rules::routes::load(root).unwrap();
    let path = root.join("routes/manifest.json");
    let route = manifest["resources"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["enabled"] == true)
        .unwrap();
    route["policy"]["criticalServices"] = json!(["changed"]);
    runtime::write_atomic(&path, &serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert!(guard_rules::routes::load(root).is_err());
    manifest.as_object_mut().unwrap().remove("policyHash");
    runtime::write_atomic(&path, &serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert!(guard_rules::routes::load(root).is_err());
}

#[test]
fn v1_route_upgrade_republishes_without_resurrecting_old_grants() {
    let fixture = ready();
    let root = &fixture.paths.data_dir;
    let mut old = guard_rules::routes::load(root).unwrap();
    let old_revision = old["revision"].as_u64().unwrap();
    let asset = fixture
        .backend
        .list_assets()
        .unwrap()
        .into_iter()
        .find(|a| a.as_server().is_some())
        .unwrap();
    old["version"] = 1.into();
    let path = root.join("routes/manifest.json");
    fixture.backend.invalidate_execution_routes_locked().unwrap();
    assert!(guard_rules::routes::load(root).is_err());
    runtime::write_atomic(&path, &serde_json::to_vec(&old).unwrap()).unwrap();
    assert!(guard_rules::routes::load(root).is_err());
    fixture.backend.set_mode(asset.id(), Mode::ConfirmChanges).unwrap();
    let latest = guard_rules::routes::load(root).unwrap();
    assert_eq!(latest["version"], runtime::VERSION);
    assert!(latest["revision"].as_u64().unwrap() > old_revision);
    for agent in &asset.agent().agents {
        fixture.backend.set_distribute(asset.id(), agent, false).unwrap();
    }
    let withdrawn = guard_rules::routes::load(root).unwrap();
    assert!(guard_rules::routes::select(&withdrawn, asset.id(), "windows").is_err());
    runtime::write_atomic(&path, &serde_json::to_vec(&latest).unwrap()).unwrap();
    assert!(guard_rules::routes::load(root).is_err());
}
