//! Durable pointer to one Hub workload rollout.
//!
//! Hub keeps the Assignment, the approved epoch, and the lease. This record
//! stores the run id, host labels, lease outcomes, and an assignment id
//! pointer. Secret values stay out of the file.
//!
//! The file is `runs/<run_id>/hub-rollout.json` under the NXR state directory.
//! A write lands in a temporary file in that directory and is renamed into
//! place, so a crash before the rename leaves the previous JSON readable.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use fs2::FileExt;
use serde::Deserialize;
use serde::de::Error as _;
use serde_json::Value;

/// Schema name for the sidecar JSON document.
pub const HUB_ROLLOUT_VIEW_V1: &str = "hub-rollout-view-v1";

const VIEW_FILE: &str = "hub-rollout.json";
const LEASE_CONSUMED: &str = "consumed";

/// One Hub lease pointer. `status` is an outcome string such as `issued`,
/// `activating`, or `consumed`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubRolloutLease {
    pub id: String,
    pub status: String,
}

/// Health observation recorded with the rollout.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubRolloutObservation {
    pub healthy: bool,
    pub phase: String,
}

/// `hub-rollout-view-v1`. `nxr_stores_assignment` is present and false.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubRolloutView {
    pub schema: String,
    pub nxr_run_id: String,
    pub hub_operation_id: String,
    pub hosts: Vec<String>,
    pub approved_epoch: i64,
    pub leases: Vec<HubRolloutLease>,
    pub observation: HubRolloutObservation,
    pub health: String,
    /// Rollback pointer, or JSON null when the rollout has no rollback.
    pub rollback: Option<String>,
    /// Identifier of the Assignment Hub still owns. Not the document.
    pub assignment_id: String,
    #[serde(deserialize_with = "deserialize_assignment_not_stored")]
    pub nxr_stores_assignment: bool,
}

fn deserialize_assignment_not_stored<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let stores_assignment = bool::deserialize(deserializer)?;
    if stores_assignment {
        return Err(D::Error::custom("nxr_stores_assignment must be false"));
    }
    Ok(false)
}

/// Write `view` to `runs/<nxr_run_id>/hub-rollout.json`.
///
/// # Errors
///
/// Returns an error when the view is rejected or the file cannot be replaced.
pub fn record(view: &HubRolloutView) -> Result<(), String> {
    validate_view(view)?;
    with_run_lock(&view.nxr_run_id, || write_validated(view))
}

/// Read the sidecar for `run_id`.
///
/// # Errors
///
/// Returns an error when the file is missing, the run id is unsafe, or the
/// JSON is not a `hub-rollout-view-v1` document.
pub fn load(run_id: &str) -> Result<HubRolloutView, String> {
    read_optional(run_id)?.ok_or_else(|| format!("hub rollout view not found for {run_id}"))
}

/// Read the sidecar when it exists.
///
/// Missing files are `Ok(None)`. A present file that fails to parse is an error,
/// so inspect does not hide a corrupt rollout record.
///
/// # Errors
///
/// Returns an error when `run_id` is unsafe or the JSON is invalid.
pub fn load_if_present(run_id: &str) -> Result<Option<HubRolloutView>, String> {
    read_optional(run_id)
}

/// Return the recorded rollout, or activate once and record that result.
///
/// A loadable sidecar is the same operation. `activate` is not called, including
/// when a recorded lease status is `consumed`. A second call after that consume
/// therefore does not activate again. When no sidecar exists, `activate` runs
/// once, its view is written, and that view is returned.
///
/// # Errors
///
/// Returns an error when the run id is unsafe, the sidecar is corrupt, `activate`
/// fails, or the returned view cannot be recorded. A failed write leaves any
/// previous sidecar in place and does not claim the activation was stored.
pub fn begin_or_reattach(
    run_id: &str,
    activate: impl FnOnce() -> Result<HubRolloutView, String>,
) -> Result<HubRolloutView, String> {
    with_run_lock(run_id, || {
        if let Some(saved) = read_optional(run_id)? {
            // The journal is repaired when a crash landed the sidecar first.
            // Either way this is the original operation: activate is not called.
            ensure_run(&saved)?;
            return Ok(saved);
        }
        let view = activate()?;
        if view.nxr_run_id != run_id {
            return Err("hub rollout view run id does not match the operation".into());
        }
        write_validated(&view)?;
        ensure_run(&view)?;
        Ok(view)
    })
}

/// One NXR run for this rollout. The plan's operation id is the Hub operation.
///
/// A second call with the same run id keeps that plan. It does not open a
/// second run.
fn ensure_run(view: &HubRolloutView) -> Result<(), String> {
    let dir = run_dir(&view.nxr_run_id)?.join("dag");
    let mut journal = crate::run_journal::RunJournal::open(&dir)?;
    journal.set_foreground_plan(&crate::run_view::RunPlanMetadata {
        schema_version: crate::run_view::RUN_PLAN_V1.to_owned(),
        run_id: view.nxr_run_id.clone(),
        operation_id: view.hub_operation_id.clone(),
        workspace_root: String::new(),
        workspace_id: String::new(),
        input_provenance: std::collections::BTreeMap::new(),
        roots: vec!["rollout".to_owned()],
        dependencies: std::collections::BTreeMap::from([("rollout".to_owned(), Vec::new())]),
        logs_captured: false,
        uncaptured_nodes: vec!["rollout".to_owned()],
    })
}

fn lease_consumed(view: &HubRolloutView) -> bool {
    view.leases
        .iter()
        .any(|lease| lease.status == LEASE_CONSUMED)
}

fn validate_view(view: &HubRolloutView) -> Result<(), String> {
    if view.schema != HUB_ROLLOUT_VIEW_V1 {
        return Err(format!("hub rollout schema must be {HUB_ROLLOUT_VIEW_V1}"));
    }
    if view.nxr_stores_assignment {
        return Err("nxr_stores_assignment must be false".into());
    }
    validate_run_id(&view.nxr_run_id)
}

fn parse(text: &str) -> Result<HubRolloutView, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|err| format!("hub rollout view: {err}"))?;
    parse_value(value)
}

fn parse_value(value: Value) -> Result<HubRolloutView, String> {
    reject_assignment_document(&value)?;
    let view: HubRolloutView =
        serde_json::from_value(value).map_err(|err| format!("hub rollout view: {err}"))?;
    validate_view(&view)?;
    Ok(view)
}

/// Reject an Assignment document. The root case is `profile_id` together with
/// `realization_id`, or a field named `assignment`. Nested objects with that
/// shape are rejected too.
fn reject_assignment_document(value: &Value) -> Result<(), String> {
    match value {
        Value::Array(items) => {
            for item in items {
                reject_assignment_document(item)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            if map.contains_key("assignment") {
                return Err("hub rollout view must not contain an assignment".into());
            }
            if map.contains_key("profile_id") && map.contains_key("realization_id") {
                return Err("hub rollout view must not contain an assignment body".into());
            }
            for child in map.values() {
                reject_assignment_document(child)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn read_optional(run_id: &str) -> Result<Option<HubRolloutView>, String> {
    let path = view_path(run_id)?;
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.to_string()),
    };
    let view = parse(&text)?;
    if view.nxr_run_id != run_id {
        return Err("hub rollout view run id does not match its directory".into());
    }
    Ok(Some(view))
}

fn write_validated(view: &HubRolloutView) -> Result<(), String> {
    validate_view(view)?;
    let path = view_path(&view.nxr_run_id)?;
    let body = serde_json::to_string_pretty(view).map_err(|err| err.to_string())?;
    atomic_write(&path, &format!("{body}\n"))
}

fn atomic_write(path: &Path, body: &str) -> Result<(), String> {
    let directory = path
        .parent()
        .ok_or_else(|| "hub rollout path has no directory".to_owned())?;
    fs::create_dir_all(directory).map_err(|err| err.to_string())?;
    let temporary = temporary_path(directory);
    if let Err(err) = write_temp(&temporary, body) {
        let _ = fs::remove_file(&temporary);
        return Err(err);
    }
    // A crash here leaves `path` unchanged. The temporary file is not loaded.
    #[cfg(test)]
    if FAIL_BEFORE_RENAME.with(|cell| cell.replace(false)) {
        return Err("hub rollout write interrupted before rename".into());
    }
    fs::rename(&temporary, path).map_err(|err| {
        let _ = fs::remove_file(&temporary);
        format!("rename hub rollout view: {err}")
    })
}

fn write_temp(path: &Path, body: &str) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|err| err.to_string())?;
    file.write_all(body.as_bytes())
        .map_err(|err| err.to_string())?;
    file.sync_all().map_err(|err| err.to_string())
}

fn temporary_path(directory: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    directory.join(format!(
        ".hub-rollout.{}.{nanos}.{nonce}.tmp",
        std::process::id()
    ))
}

fn with_run_lock<T>(run_id: &str, body: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let dir = run_dir(run_id)?;
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let lock_path = dir.join("hub-rollout.lock");
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|err| err.to_string())?;
    file.lock_exclusive().map_err(|err| err.to_string())?;
    let result = body();
    let _ = file.unlock();
    result
}

fn view_path(run_id: &str) -> Result<PathBuf, String> {
    Ok(run_dir(run_id)?.join(VIEW_FILE))
}

fn run_dir(run_id: &str) -> Result<PathBuf, String> {
    validate_run_id(run_id)?;
    Ok(state_root().join("runs").join(run_id))
}

fn validate_run_id(run_id: &str) -> Result<(), String> {
    nxr_core::durable_run::validate_run_id(run_id).map_err(|err| err.to_string())?;
    if run_id == "." || run_id.contains('\\') || run_id.contains('\0') {
        return Err("run id is not a session name".into());
    }
    Ok(())
}

fn state_root() -> PathBuf {
    #[cfg(test)]
    if let Some(path) = TEST_STATE_DIR.with(|cell| cell.borrow().clone()) {
        return path;
    }
    nxr_core::state_dir()
}

#[cfg(test)]
thread_local! {
    static TEST_STATE_DIR: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
    static FAIL_BEFORE_RENAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestRoot {
        dir: tempfile::TempDir,
    }

    impl TestRoot {
        fn path(&self) -> &Path {
            self.dir.path()
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            TEST_STATE_DIR.with(|cell| *cell.borrow_mut() = None);
            FAIL_BEFORE_RENAME.with(|cell| cell.set(false));
        }
    }

    fn isolate() -> TestRoot {
        let dir = tempfile::tempdir().expect("tempdir");
        TEST_STATE_DIR.with(|cell| *cell.borrow_mut() = Some(dir.path().to_path_buf()));
        TestRoot { dir }
    }

    fn sample(run_id: &str, hub_operation_id: &str, lease_status: &str) -> HubRolloutView {
        HubRolloutView {
            schema: HUB_ROLLOUT_VIEW_V1.to_owned(),
            nxr_run_id: run_id.to_owned(),
            hub_operation_id: hub_operation_id.to_owned(),
            hosts: vec!["edge-a".to_owned()],
            approved_epoch: 7,
            leases: vec![HubRolloutLease {
                id: "lease-1".to_owned(),
                status: lease_status.to_owned(),
            }],
            observation: HubRolloutObservation {
                healthy: true,
                phase: "steady".to_owned(),
            },
            health: "healthy".to_owned(),
            rollback: None,
            assignment_id: "asg-pointer".to_owned(),
            nxr_stores_assignment: false,
        }
    }

    #[test]
    fn record_then_load_keeps_hub_operation_id_after_drop() {
        let root = isolate();
        let view = sample("run-1", "hub-op-42", "issued");
        record(&view).expect("record");
        let expected = view.hub_operation_id.clone();
        drop(view);
        let loaded = load("run-1").expect("load");
        assert_eq!(loaded.hub_operation_id, expected);
        assert_eq!(loaded.schema, HUB_ROLLOUT_VIEW_V1);
        assert!(!loaded.nxr_stores_assignment);
        assert!(root.path().join("runs/run-1/hub-rollout.json").is_file());
    }

    #[test]
    fn consumed_lease_does_not_activate_twice() {
        let _root = isolate();
        let calls = std::cell::Cell::new(0);
        let first = begin_or_reattach("run-1", || {
            calls.set(calls.get() + 1);
            Ok(sample("run-1", "hub-op-42", LEASE_CONSUMED))
        })
        .expect("first begin");
        assert_eq!(calls.get(), 1);
        assert_eq!(first.hub_operation_id, "hub-op-42");
        assert!(lease_consumed(&first));
        let second = begin_or_reattach("run-1", || {
            calls.set(calls.get() + 1);
            Ok(sample("run-1", "hub-op-other", LEASE_CONSUMED))
        })
        .expect("reattach");
        assert_eq!(calls.get(), 1);
        assert_eq!(second.hub_operation_id, "hub-op-42");
        assert_eq!(second.leases[0].status, LEASE_CONSUMED);
    }

    #[test]
    fn restart_inspects_the_original_operation_without_activating_again() {
        let root = isolate();
        let calls = std::cell::Cell::new(0);
        let first = begin_or_reattach("run-restart", || {
            calls.set(calls.get() + 1);
            Ok(sample("run-restart", "hub-op-42", LEASE_CONSUMED))
        })
        .expect("start");
        drop(first);
        let again = begin_or_reattach("run-restart", || {
            calls.set(calls.get() + 1);
            Ok(sample("run-restart", "hub-op-other", "issued"))
        })
        .expect("reattach");
        assert_eq!(calls.get(), 1);
        assert_eq!(again.hub_operation_id, "hub-op-42");
        assert_eq!(again.leases[0].status, LEASE_CONSUMED);
        let reader =
            crate::run_journal::RunJournalReader::open(root.path().join("runs/run-restart/dag"))
                .expect("journal");
        let mut inspected = reader.view().expect("inspect");
        inspected.hub_rollout = load_if_present("run-restart").expect("sidecar");
        let rollout = inspected.hub_rollout.expect("hub rollout on the view");
        assert_eq!(inspected.plan.operation_id, "hub-op-42");
        assert_eq!(rollout.hub_operation_id, "hub-op-42");
        assert!(!rollout.nxr_stores_assignment);
        assert_eq!(rollout.assignment_id, "asg-pointer");
    }

    #[test]
    fn interrupted_write_leaves_the_previous_json_loadable() {
        let root = isolate();
        record(&sample("run-1", "hub-op-first", LEASE_CONSUMED)).expect("first record");
        FAIL_BEFORE_RENAME.with(|cell| cell.set(true));
        let error = record(&sample("run-1", "hub-op-second", LEASE_CONSUMED))
            .expect_err("crash before rename");
        assert!(error.contains("interrupted before rename"), "{error}");
        let loaded = load("run-1").expect("previous view");
        assert_eq!(loaded.hub_operation_id, "hub-op-first");
        let dir = root.path().join("runs/run-1");
        let leftover_temp = fs::read_dir(&dir)
            .expect("run dir")
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"));
        assert!(leftover_temp);
    }

    #[test]
    fn nxr_stores_assignment_true_is_rejected() {
        let mut value =
            serde_json::to_value(sample("run-1", "hub-op-42", "issued")).expect("serialize");
        value["nxr_stores_assignment"] = Value::Bool(true);
        let error = parse_value(value).expect_err("true flag");
        assert!(error.contains("nxr_stores_assignment"), "{error}");

        let mut missing =
            serde_json::to_value(sample("run-1", "hub-op-42", "issued")).expect("serialize");
        missing
            .as_object_mut()
            .expect("object")
            .remove("nxr_stores_assignment");
        let error = parse_value(missing).expect_err("missing flag");
        assert!(error.contains("nxr_stores_assignment"), "{error}");
    }

    #[test]
    fn root_assignment_body_is_rejected() {
        let mut value =
            serde_json::to_value(sample("run-1", "hub-op-42", "issued")).expect("serialize");
        value["profile_id"] = Value::String("profile".to_owned());
        value["realization_id"] = Value::String("realization".to_owned());
        let error = parse_value(value).expect_err("assignment body");
        assert!(error.contains("assignment body"), "{error}");

        let mut named =
            serde_json::to_value(sample("run-1", "hub-op-42", "issued")).expect("serialize");
        named["assignment"] = serde_json::json!({});
        let error = parse_value(named).expect_err("assignment field");
        assert!(error.contains("assignment"), "{error}");
    }
}
