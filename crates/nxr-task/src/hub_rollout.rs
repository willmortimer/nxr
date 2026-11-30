//! Durable pointer to one Hub workload rollout.
//!
//! Hub keeps the Assignment, the approved epoch, and the lease. This record
//! stores the run id, host labels, lease outcomes, and an assignment id
//! pointer. Secret values stay out of the file.
//!
//! The file is `runs/<run_id>/hub-rollout.json` under the NXR state directory.
//! A write lands in a temporary file in that directory, is synced, and is
//! renamed into place. The directory is synced after the rename. A crash
//! before the rename leaves the previous JSON readable.
//!
//! [`HubLeaseFate::NotBegun`] is the only fate that may activate. A missing
//! sidecar is not proof Hub was never reached: the intent is recorded as
//! `prepared` and reconciled before any activation.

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
const PHASE_PREPARED: &str = "prepared";
const PHASE_ACTIVATING: &str = "activating";
const PHASE_AWAITING_OBSERVATION: &str = "awaiting-observation";
const PHASE_COMPLETED: &str = "completed";
const PHASE_UNCERTAIN: &str = "uncertain";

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
///
/// `phase` is `prepared`, `activating`, `awaiting-observation`, `completed`,
/// or `uncertain`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HubRolloutView {
    pub schema: String,
    pub nxr_run_id: String,
    pub hub_operation_id: String,
    /// Sidecar lifecycle. Not the observation phase.
    pub phase: String,
    /// The local NXR observer stopped. This does not change the Hub lease.
    #[serde(default)]
    pub observer_cancelled: bool,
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

/// What Hub already did with the activation lease.
///
/// The caller interprets Hub's `authorize_activation_lease_resume` result,
/// including a still-issued lease mapped to revoked-or-superseded. This crate
/// only sees [`HubLeaseFate`]. [`HubLeaseFate::NotBegun`] is the only fate that
/// may activate. A missing sidecar is not proof Hub was never reached.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum HubLeaseFate {
    /// AlreadyCompleted or ResumeSameOperation. Do not activate.
    Keep(HubRolloutView),
    /// RevokedOrSuperseded. Persist and do not activate.
    Stopped(HubRolloutView),
    /// Lease still issued and not bound to this operation, or Hub has no lease yet.
    ///
    /// This is the only fate that may activate. A missing sidecar is not proof
    /// Hub was never reached.
    NotBegun,
}

/// Stop watching this run. The recorded lease, epoch, and phase stay as Hub left them.
///
/// # Errors
///
/// Returns an error when the run id is unsafe or the sidecar is missing or invalid.
pub fn cancel_observer(run_id: &str) -> Result<HubRolloutView, String> {
    with_run_lock(run_id, || {
        let Some(mut saved) = read_optional(run_id)? else {
            return Err(format!("hub rollout view not found for {run_id}"));
        };
        saved.observer_cancelled = true;
        write_validated(&saved)?;
        Ok(saved)
    })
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

/// Return the recorded rollout, or activate once after the intent is durable.
///
/// `intent` is chosen by the caller before activate. It carries the run id,
/// Hub operation id, hosts, epoch, assignment id pointer, and lease id when
/// that id is already known (`leases`, which may be empty). Observation,
/// health, and rollback are taken from `intent` unchanged. When no sidecar
/// exists, this function first stores that intent with phase `prepared`.
///
/// `reconcile` and `activate` each receive the sidecar as stored at the call.
/// Reconcile sees `prepared` or `uncertain`. Activate sees `activating`, and
/// only after that phase has been stored. [`HubLeaseFate::NotBegun`] is the
/// only fate that may activate. A missing sidecar is not proof Hub was never
/// reached.
///
/// A sidecar whose phase is `completed` is returned as recorded. Reconcile
/// and activate are not called. `awaiting-observation` calls `reconcile`
/// again so observation, health, lease status, and rollback can move forward.
/// That refresh never calls `activate`. `NotBegun` during refresh leaves the
/// sidecar unchanged. `Keep` stores a consumed lease as `completed`.
///
/// # Errors
///
/// Returns an error when the intent is rejected, the run id is unsafe, the
/// sidecar is corrupt, reconcile or activate fails, or a view cannot be
/// recorded. A corrupt sidecar does not fall through to activate. A failed
/// write leaves any previous sidecar in place and does not claim the
/// activation was stored.
pub fn begin_or_reattach(
    intent: &HubRolloutView,
    reconcile: impl FnOnce(&HubRolloutView) -> Result<HubLeaseFate, String>,
    activate: impl FnOnce(&HubRolloutView) -> Result<HubRolloutView, String>,
) -> Result<HubRolloutView, String> {
    validate_view(intent)?;
    let run_id = intent.nxr_run_id.clone();
    with_run_lock(&run_id, || begin_locked(intent, reconcile, activate))
}

fn begin_locked(
    intent: &HubRolloutView,
    reconcile: impl FnOnce(&HubRolloutView) -> Result<HubLeaseFate, String>,
    activate: impl FnOnce(&HubRolloutView) -> Result<HubRolloutView, String>,
) -> Result<HubRolloutView, String> {
    let Some(saved) = read_optional(&intent.nxr_run_id)? else {
        // Missing is not proof Hub was never reached. The operation id is
        // durable before reconcile, and activate waits for `NotBegun`.
        let prepared = prepared_from_intent(intent);
        write_validated(&prepared)?;
        return apply_fate(intent, &prepared, reconcile, activate);
    };
    if saved.phase == PHASE_COMPLETED {
        ensure_run(&saved)?;
        return Ok(saved);
    }
    if saved.phase == PHASE_AWAITING_OBSERVATION {
        return refresh_observation(intent, saved, reconcile);
    }
    let phase = saved.phase.clone();
    let current = if phase == PHASE_ACTIVATING {
        // Activating means activate may already have been entered. Record
        // uncertainty, then let reconcile decide. Do not activate here.
        let mut uncertain = saved;
        uncertain.phase = PHASE_UNCERTAIN.to_owned();
        write_validated(&uncertain)?;
        uncertain
    } else if phase == PHASE_PREPARED || phase == PHASE_UNCERTAIN {
        saved
    } else {
        return Err(format!("hub rollout phase {phase} cannot be resumed"));
    };
    apply_fate(intent, &current, reconcile, activate)
}

/// Read Hub again for a rollout that is already waiting on observation.
///
/// `Keep` and `Stopped` update the sidecar. `NotBegun` does not activate and
/// does not replace the waiting record.
fn refresh_observation(
    intent: &HubRolloutView,
    saved: HubRolloutView,
    reconcile: impl FnOnce(&HubRolloutView) -> Result<HubLeaseFate, String>,
) -> Result<HubRolloutView, String> {
    match reconcile(&saved)? {
        HubLeaseFate::Keep(view) => persist_keep(intent, view),
        HubLeaseFate::Stopped(view) => persist_stopped(intent, view),
        HubLeaseFate::NotBegun => {
            ensure_run(&saved)?;
            Ok(saved)
        }
    }
}

fn apply_fate(
    intent: &HubRolloutView,
    current: &HubRolloutView,
    reconcile: impl FnOnce(&HubRolloutView) -> Result<HubLeaseFate, String>,
    activate: impl FnOnce(&HubRolloutView) -> Result<HubRolloutView, String>,
) -> Result<HubRolloutView, String> {
    match reconcile(current)? {
        HubLeaseFate::Keep(view) => persist_keep(intent, view),
        HubLeaseFate::Stopped(view) => persist_stopped(intent, view),
        HubLeaseFate::NotBegun => activate_once(intent, current, activate),
    }
}

fn persist_keep(
    intent: &HubRolloutView,
    mut view: HubRolloutView,
) -> Result<HubRolloutView, String> {
    require_same_operation(intent, &view, "keep view")?;
    if lease_consumed(&view) {
        view.phase = PHASE_COMPLETED.to_owned();
    } else if !is_terminal_phase(&view.phase) {
        view.phase = PHASE_AWAITING_OBSERVATION.to_owned();
    }
    write_validated(&view)?;
    ensure_run(&view)?;
    Ok(view)
}

fn persist_stopped(
    intent: &HubRolloutView,
    mut view: HubRolloutView,
) -> Result<HubRolloutView, String> {
    // Same operation identity as `Keep`: a stop cannot retarget the sidecar.
    require_same_operation(intent, &view, "stopped view")?;
    view.phase = PHASE_COMPLETED.to_owned();
    write_validated(&view)?;
    ensure_run(&view)?;
    Ok(view)
}

fn activate_once(
    intent: &HubRolloutView,
    current: &HubRolloutView,
    activate: impl FnOnce(&HubRolloutView) -> Result<HubRolloutView, String>,
) -> Result<HubRolloutView, String> {
    let mut activating = current.clone();
    activating.phase = PHASE_ACTIVATING.to_owned();
    write_validated(&activating)?;
    let view = activate(&activating)?;
    require_same_operation(intent, &view, "activation")?;
    write_activate_result(&view)?;
    ensure_run(&view)?;
    Ok(view)
}

fn prepared_from_intent(intent: &HubRolloutView) -> HubRolloutView {
    let mut view = intent.clone();
    view.phase = PHASE_PREPARED.to_owned();
    view
}

fn is_terminal_phase(phase: &str) -> bool {
    phase == PHASE_COMPLETED || phase == PHASE_AWAITING_OBSERVATION
}

fn require_same_operation(
    intent: &HubRolloutView,
    view: &HubRolloutView,
    role: &str,
) -> Result<(), String> {
    if view.nxr_run_id != intent.nxr_run_id {
        return Err(format!(
            "hub rollout {role} run id does not match the intent"
        ));
    }
    if view.hub_operation_id != intent.hub_operation_id {
        return Err(format!(
            "hub rollout {role} hub operation id does not match the intent"
        ));
    }
    Ok(())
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
    validate_phase(&view.phase)?;
    if view.nxr_stores_assignment {
        return Err("nxr_stores_assignment must be false".into());
    }
    validate_run_id(&view.nxr_run_id)
}

fn validate_phase(phase: &str) -> Result<(), String> {
    if phase == PHASE_PREPARED
        || phase == PHASE_ACTIVATING
        || phase == PHASE_AWAITING_OBSERVATION
        || phase == PHASE_COMPLETED
        || phase == PHASE_UNCERTAIN
    {
        Ok(())
    } else {
        Err(
            "hub rollout phase must be prepared, activating, awaiting-observation, completed, or uncertain"
                .to_owned(),
        )
    }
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
    persist_body(view)
}

/// Store the view returned by a successful activate.
///
/// The test hook fails this write before rename without failing the earlier
/// `prepared` and `activating` writes in the same call.
fn write_activate_result(view: &HubRolloutView) -> Result<(), String> {
    validate_view(view)?;
    #[cfg(test)]
    if FAIL_ACTIVATE_RESULT_RENAME.with(|cell| cell.replace(false)) {
        FAIL_BEFORE_RENAME.with(|cell| cell.set(true));
    }
    persist_body(view)
}

fn persist_body(view: &HubRolloutView) -> Result<(), String> {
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
    })?;
    fs::File::open(directory)
        .and_then(|directory| directory.sync_all())
        .map_err(|err| format!("sync hub rollout directory: {err}"))?;
    Ok(())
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
    /// Fail the sidecar write that follows a successful `activate`, before
    /// rename. Earlier `prepared` and `activating` writes in that call still
    /// complete.
    static FAIL_ACTIVATE_RESULT_RENAME: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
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
            FAIL_ACTIVATE_RESULT_RENAME.with(|cell| cell.set(false));
        }
    }

    fn isolate() -> TestRoot {
        let dir = tempfile::tempdir().expect("tempdir");
        TEST_STATE_DIR.with(|cell| *cell.borrow_mut() = Some(dir.path().to_path_buf()));
        FAIL_BEFORE_RENAME.with(|cell| cell.set(false));
        FAIL_ACTIVATE_RESULT_RENAME.with(|cell| cell.set(false));
        TestRoot { dir }
    }

    fn sample(run_id: &str, hub_operation_id: &str, lease_status: &str) -> HubRolloutView {
        HubRolloutView {
            schema: HUB_ROLLOUT_VIEW_V1.to_owned(),
            nxr_run_id: run_id.to_owned(),
            hub_operation_id: hub_operation_id.to_owned(),
            phase: if lease_status == LEASE_CONSUMED {
                PHASE_COMPLETED.to_owned()
            } else {
                PHASE_AWAITING_OBSERVATION.to_owned()
            },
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
            observer_cancelled: false,
            rollback: None,
            assignment_id: "asg-pointer".to_owned(),
            nxr_stores_assignment: false,
        }
    }

    fn prepared_intent(run_id: &str, hub_operation_id: &str) -> HubRolloutView {
        let mut view = sample(run_id, hub_operation_id, "issued");
        view.phase = PHASE_PREPARED.to_owned();
        view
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
        assert_eq!(loaded.phase, PHASE_AWAITING_OBSERVATION);
        assert!(!loaded.nxr_stores_assignment);
        assert!(root.path().join("runs/run-1/hub-rollout.json").is_file());
    }

    #[test]
    fn consumed_lease_does_not_activate_twice() {
        let _root = isolate();
        let intent = prepared_intent("run-1", "hub-op-42");
        let calls = std::cell::Cell::new(0);
        let first = begin_or_reattach(
            &intent,
            |_| Ok(HubLeaseFate::NotBegun),
            |_| {
                calls.set(calls.get() + 1);
                Ok(sample("run-1", "hub-op-42", LEASE_CONSUMED))
            },
        )
        .expect("first begin");
        assert_eq!(calls.get(), 1);
        assert_eq!(first.hub_operation_id, "hub-op-42");
        assert_eq!(first.phase, PHASE_COMPLETED);
        assert!(lease_consumed(&first));
        let second = begin_or_reattach(
            &intent,
            |_| Ok(HubLeaseFate::NotBegun),
            |_| {
                calls.set(calls.get() + 1);
                Ok(sample("run-1", "hub-op-other", LEASE_CONSUMED))
            },
        )
        .expect("reattach");
        assert_eq!(calls.get(), 1);
        assert_eq!(second.hub_operation_id, "hub-op-42");
        assert_eq!(second.leases[0].status, LEASE_CONSUMED);
        assert_eq!(second.phase, PHASE_COMPLETED);
    }

    #[test]
    fn restart_inspects_the_original_operation_without_activating_again() {
        let root = isolate();
        let intent = prepared_intent("run-restart", "hub-op-42");
        let calls = std::cell::Cell::new(0);
        let first = begin_or_reattach(
            &intent,
            |_| Ok(HubLeaseFate::NotBegun),
            |_| {
                calls.set(calls.get() + 1);
                Ok(sample("run-restart", "hub-op-42", LEASE_CONSUMED))
            },
        )
        .expect("start");
        drop(first);
        let again = begin_or_reattach(
            &intent,
            |_| Ok(HubLeaseFate::NotBegun),
            |_| {
                calls.set(calls.get() + 1);
                Ok(sample("run-restart", "hub-op-other", "issued"))
            },
        )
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
        assert_eq!(inspected.plan.roots, vec!["rollout".to_owned()]);
        assert!(!inspected.plan.logs_captured);
        assert_eq!(rollout.hub_operation_id, "hub-op-42");
        assert_eq!(rollout.phase, PHASE_COMPLETED);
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
        assert_eq!(loaded.phase, PHASE_COMPLETED);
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

    #[test]
    fn crash_after_activate_reconciles_without_activating_again() {
        let _root = isolate();
        let intent = prepared_intent("run-1", "hub-op-42");
        let activations = std::cell::Cell::new(0);
        FAIL_ACTIVATE_RESULT_RENAME.with(|cell| cell.set(true));
        let error = begin_or_reattach(
            &intent,
            |current| {
                assert_eq!(current.phase, PHASE_PREPARED);
                assert_eq!(current.hub_operation_id, "hub-op-42");
                Ok(HubLeaseFate::NotBegun)
            },
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-42", LEASE_CONSUMED))
            },
        )
        .expect_err("result rename fails");
        assert!(error.contains("interrupted before rename"), "{error}");
        assert_eq!(activations.get(), 1);
        let mid = load("run-1").expect("activating sidecar");
        assert_eq!(mid.phase, PHASE_ACTIVATING);
        assert_eq!(mid.hub_operation_id, "hub-op-42");

        let again = begin_or_reattach(
            &intent,
            |current| {
                assert_eq!(current.phase, PHASE_UNCERTAIN);
                assert_eq!(current.hub_operation_id, "hub-op-42");
                let mut view = current.clone();
                view.leases[0].status = LEASE_CONSUMED.to_owned();
                view.phase = PHASE_COMPLETED.to_owned();
                Ok(HubLeaseFate::Keep(view))
            },
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-other", LEASE_CONSUMED))
            },
        )
        .expect("reconcile keep");
        assert_eq!(activations.get(), 1);
        assert_eq!(again.hub_operation_id, "hub-op-42");
        assert_eq!(again.phase, PHASE_COMPLETED);
        let stored = load("run-1").expect("kept sidecar");
        assert_eq!(stored.hub_operation_id, "hub-op-42");
        assert_eq!(stored.phase, PHASE_COMPLETED);
    }

    #[test]
    fn stopped_does_not_activate_and_a_later_begin_stays_stopped() {
        let _root = isolate();
        let intent = prepared_intent("run-1", "hub-op-42");
        let activations = std::cell::Cell::new(0);
        let reconciles = std::cell::Cell::new(0);
        let mut stopped_view = intent.clone();
        stopped_view.leases[0].status = "revoked".to_owned();
        let stopped = begin_or_reattach(
            &intent,
            |_| {
                reconciles.set(reconciles.get() + 1);
                Ok(HubLeaseFate::Stopped(stopped_view))
            },
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-other", "issued"))
            },
        )
        .expect("stop");
        assert_eq!(activations.get(), 0);
        assert_eq!(reconciles.get(), 1);
        assert_eq!(stopped.phase, PHASE_COMPLETED);
        assert_eq!(stopped.hub_operation_id, "hub-op-42");
        assert_eq!(stopped.leases[0].status, "revoked");

        let again = begin_or_reattach(
            &intent,
            |_| {
                reconciles.set(reconciles.get() + 1);
                Ok(HubLeaseFate::NotBegun)
            },
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-other", "issued"))
            },
        )
        .expect("later begin");
        assert_eq!(activations.get(), 0);
        assert_eq!(reconciles.get(), 1);
        assert_eq!(again.phase, PHASE_COMPLETED);
        assert_eq!(again.hub_operation_id, "hub-op-42");
        assert_eq!(again.leases[0].status, "revoked");
    }

    #[test]
    fn not_begun_activates_exactly_once() {
        let _root = isolate();
        let intent = prepared_intent("run-1", "hub-op-42");
        let activations = std::cell::Cell::new(0);
        let reconciles = std::cell::Cell::new(0);
        let first = begin_or_reattach(
            &intent,
            |_| {
                reconciles.set(reconciles.get() + 1);
                Ok(HubLeaseFate::NotBegun)
            },
            |activating| {
                assert_eq!(activating.phase, PHASE_ACTIVATING);
                assert_eq!(activating.hub_operation_id, "hub-op-42");
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-42", "issued"))
            },
        )
        .expect("activate");
        assert_eq!(activations.get(), 1);
        assert_eq!(reconciles.get(), 1);
        assert_eq!(first.phase, PHASE_AWAITING_OBSERVATION);
        assert_eq!(first.hub_operation_id, "hub-op-42");

        let second = begin_or_reattach(
            &intent,
            |_| {
                reconciles.set(reconciles.get() + 1);
                Ok(HubLeaseFate::NotBegun)
            },
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-other", "issued"))
            },
        )
        .expect("reattach");
        assert_eq!(activations.get(), 1);
        assert_eq!(reconciles.get(), 2);
        assert_eq!(second.hub_operation_id, "hub-op-42");
        assert_eq!(second.phase, PHASE_AWAITING_OBSERVATION);
    }

    #[test]
    fn awaiting_observation_refresh_records_health_without_activating() {
        let _root = isolate();
        let intent = prepared_intent("run-1", "hub-op-42");
        let activations = std::cell::Cell::new(0);
        begin_or_reattach(
            &intent,
            |_| Ok(HubLeaseFate::NotBegun),
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-42", "issued"))
            },
        )
        .expect("activate");
        assert_eq!(activations.get(), 1);

        let unchanged = begin_or_reattach(
            &intent,
            |current| {
                assert_eq!(current.phase, PHASE_AWAITING_OBSERVATION);
                Ok(HubLeaseFate::Keep(current.clone()))
            },
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-42", "issued"))
            },
        )
        .expect("unchanged refresh");
        assert_eq!(activations.get(), 1);
        assert_eq!(unchanged.phase, PHASE_AWAITING_OBSERVATION);
        assert_eq!(unchanged.observation.phase, "steady");

        let mut healthy = sample("run-1", "hub-op-42", "consumed");
        healthy.observation.phase = "steady".to_owned();
        healthy.health = "healthy".to_owned();
        let completed = begin_or_reattach(
            &intent,
            |_| Ok(HubLeaseFate::Keep(healthy.clone())),
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-42", "issued"))
            },
        )
        .expect("healthy refresh");
        assert_eq!(activations.get(), 1);
        assert_eq!(completed.phase, PHASE_COMPLETED);
        assert_eq!(completed.health, "healthy");
        assert!(completed.observation.healthy);

        let again = begin_or_reattach(
            &intent,
            |_| panic!("completed rollout is not refreshed"),
            |_| panic!("completed rollout does not activate"),
        )
        .expect("completed reattach");
        assert_eq!(again.phase, PHASE_COMPLETED);
        assert_eq!(again.health, "healthy");
    }

    #[test]
    fn prepared_sidecar_keep_does_not_activate() {
        let _root = isolate();
        let intent = prepared_intent("run-1", "hub-op-42");
        record(&intent).expect("prepared sidecar");
        let activations = std::cell::Cell::new(0);
        let result = begin_or_reattach(
            &intent,
            |current| {
                assert_eq!(current.phase, PHASE_PREPARED);
                assert_eq!(current.hub_operation_id, "hub-op-42");
                let mut view = current.clone();
                view.health = "watching".to_owned();
                Ok(HubLeaseFate::Keep(view))
            },
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-other", "issued"))
            },
        )
        .expect("keep");
        assert_eq!(activations.get(), 0);
        assert_eq!(result.phase, PHASE_AWAITING_OBSERVATION);
        assert_eq!(result.hub_operation_id, "hub-op-42");
        assert_eq!(result.health, "watching");
        assert!(!result.nxr_stores_assignment);
        assert_eq!(result.assignment_id, "asg-pointer");
        let stored = load("run-1").expect("kept sidecar");
        assert_eq!(stored.phase, PHASE_AWAITING_OBSERVATION);
        assert_eq!(stored.hub_operation_id, "hub-op-42");
    }

    #[test]
    fn cancelling_the_observer_leaves_the_lease() {
        let _root = isolate();
        let intent = prepared_intent("run-1", "hub-op-42");
        let activations = std::cell::Cell::new(0);
        begin_or_reattach(
            &intent,
            |_| Ok(HubLeaseFate::NotBegun),
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-42", "activating"))
            },
        )
        .expect("activate");
        let cancelled = cancel_observer("run-1").expect("cancel observer");
        assert!(cancelled.observer_cancelled);
        assert_eq!(cancelled.leases[0].status, "activating");
        assert_eq!(cancelled.hub_operation_id, "hub-op-42");
        assert_eq!(cancelled.phase, PHASE_AWAITING_OBSERVATION);
        let again = begin_or_reattach(
            &intent,
            |_| Ok(HubLeaseFate::NotBegun),
            |_| {
                activations.set(activations.get() + 1);
                Ok(sample("run-1", "hub-op-other", "issued"))
            },
        )
        .expect("reattach");
        assert_eq!(activations.get(), 1);
        assert!(again.observer_cancelled);
        assert_eq!(again.leases[0].status, "activating");
        assert!(cancel_observer("missing-run").is_err());
    }
}
