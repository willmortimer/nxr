//! `nxr workflow run --execution remote`.
//!
//! Submits one execution spec through the `nixplane` binary, waits for the
//! attempt, fetches each declared output, and writes the receipt. This is not
//! a scheduler.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use fs2::FileExt;

use serde_json::{Value, json};

use crate::commands::workflow::WorkflowError;
use nxr_core::diagnostics::exit;

/// Submit one workflow task to an enrolled NixPlane worker.
///
/// # Errors
///
/// Returns [`WorkflowError`] when the spec cannot be built or `nixplane` fails
/// before an attempt exists. A remote task that exits nonzero is `Ok(code)`.
pub fn execute(name: &str, jsonl: bool) -> Result<i32, WorkflowError> {
    execute_prepared(name, jsonl, None)
}

/// Submit one flake task as `nix run .#<app>` through the existing remote path.
///
/// The worker only runs a `native_command` leaf. This builds that leaf from the
/// task's app and reuses submit, poll, and fetch.
///
/// # Errors
///
/// Returns [`WorkflowError`] when the spec cannot be written or `nixplane` fails
/// before an attempt exists. A remote task that exits nonzero is `Ok(code)`.
pub fn submit_task_app(
    root: &Path,
    task_id: &str,
    app: &str,
    args: &[String],
    jsonl: bool,
) -> Result<i32, WorkflowError> {
    let scratch = tempfile::tempdir().map_err(|error| {
        WorkflowError::new(exit::PROCESS_SUPERVISION, format!("temp dir: {error}"))
    })?;
    let spec_path = scratch.path().join("execution-spec.json");
    let source_path = scratch.path().join("source-set.json");
    write_flake_task_files(root, task_id, app, args, &spec_path, &source_path)?;
    execute_prepared(task_id, jsonl, Some((spec_path, source_path)))
}

fn execute_prepared(
    name: &str,
    jsonl: bool,
    prepared: Option<(PathBuf, PathBuf)>,
) -> Result<i32, WorkflowError> {
    let mut last_phase = String::new();
    let saved_for_run = if std::env::var("NIXPLANE_REATTACH").ok().as_deref() == Some("1") {
        let root = receipt_root()?;
        saved_receipt(&root, name)
    } else {
        None
    };
    let run_id = std::env::var("NXR_RUN_ID")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            saved_for_run
                .as_ref()
                .and_then(|saved| saved.get("run_id"))
                .and_then(|value| value.as_str())
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(unique_run_id);
    let mut status = crate::output_task::PhaseStatus::detect();
    let nixplane = std::env::var("NIXPLANE").unwrap_or_else(|_| "nixplane".to_owned());
    let root = receipt_root()?;
    let (spec_path, source_path, scratch) = resolve_paths(name, prepared)?;
    let mut spec: Value = read_json(&spec_path)?;
    if std::env::var("NIXPLANE_PREPARED_SPEC").is_err() {
        apply_rerun(&mut spec)?;
        write_json(&spec_path, &spec)?;
    }
    let source: Value = read_json(&source_path).unwrap_or_else(|_| json!({}));
    let commit = source
        .get("commit")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let outputs = output_names(&spec);
    let mut receipt = seed_receipt(&root, name, &spec, &commit);
    receipt["run_id"] = json!(run_id);
    let pointers = attempt_pointers(&root, name)?;
    let mut follow_id = std::env::var("NIXPLANE_FOLLOW")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    if follow_id.is_none()
        && std::env::var("NIXPLANE_REATTACH").ok().as_deref() == Some("1")
        && let Some(saved) = saved_receipt(&root, name)
    {
        match reattach_action(Some(&saved)) {
            "verify" => {
                let attempt = saved
                    .get("attempt_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let code = verified_reattach_exit(&saved)?;
                println!(
                    "reattach verify attempt {attempt} status={}",
                    saved.get("terminal").and_then(Value::as_str).unwrap_or("")
                );
                return Ok(code);
            }
            "follow" => {
                follow_id = saved
                    .get("attempt_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                receipt = saved;
            }
            _ => {}
        }
    }
    if let Some(follow) = follow_id {
        receipt["attempt_id"] = json!(follow);
        receipt["submitted"] = json!(true);
        remember_attempts(&pointers, &follow)?;
    } else {
        let submitted = nixplane_output(&nixplane, submit_args(&spec_path, &source_path))?;
        let accepted: Value = serde_json::from_str(submitted.trim()).map_err(|error| {
            WorkflowError::new(
                exit::PROCESS_SUPERVISION,
                format!("submit response was not json: {error}"),
            )
        })?;
        let attempt = accepted
            .get("attempt_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if attempt.is_empty() {
            write_receipt(&root, &receipt)?;
            return Err(WorkflowError::new(
                exit::PROCESS_SUPERVISION,
                "submit did not return an attempt id",
            ));
        }
        receipt["attempt_id"] = json!(attempt);
        receipt["operation_id"] = accepted.get("operation_id").cloned().unwrap_or(json!(null));
        receipt["submit_status"] = accepted.get("status").cloned().unwrap_or(json!(null));
        receipt["submitted"] = json!(true);
        remember_attempts(&pointers, &attempt)?;
        if !jsonl {
            println!(
                "admitted attempt {attempt} status={}",
                accepted.get("status").and_then(Value::as_str).unwrap_or("")
            );
        }
        publish_phase(
            &run_id,
            name,
            &attempt,
            "queued",
            "remote-journal",
            0,
            jsonl,
            &mut status,
            &mut last_phase,
        );
        if std::env::var("NIXPLANE_STOP_AFTER_ADMIT").ok().as_deref() == Some("1") {
            receipt["journal_cursor"] = json!(0);
            write_receipt(&root, &receipt)?;
            println!("stopped after admission");
            drop(scratch);
            return Ok(0);
        }
    }
    let attempt = receipt
        .get("attempt_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let timeout = std::env::var("NIXPLANE_TIMEOUT_SECS")
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(900);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let mut events = Vec::new();
    let mut cursor = receipt
        .get("journal_cursor")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut finished: Option<Value> = None;
    if std::env::var("NIXPLANE_REATTACH").ok().as_deref() == Some("1")
        && receipt.get("hash_ok").and_then(Value::as_bool) != Some(true)
        && let Some(terminal) = receipt.get("terminal").and_then(Value::as_str)
        && !terminal.is_empty()
    {
        finished = Some(json!({
            "event_type": terminal,
            "exit_code": receipt.get("exit_code").cloned().unwrap_or(json!(1)),
        }));
    }
    while finished.is_none() {
        if Instant::now() > deadline {
            let stop = classify_wait_stop(
                std::env::var("NXR_CLIENT_WAIT").ok().as_deref(),
                false,
                false,
            );
            if stop == WaitStop::Cancel {
                let mut cancel_args =
                    vec!["execution".to_owned(), "cancel".to_owned(), attempt.clone()];
                push_state(&mut cancel_args);
                let _ = nixplane_output(&nixplane, cancel_args);
                receipt["error"] = json!("timed out waiting for a terminal result");
                receipt["journal_cursor"] = json!(cursor);
                receipt["cancelled"] = json!(true);
                receipt["wait_stop"] = json!("cancel");
                write_receipt(&root, &receipt)?;
                clear_attempts(&pointers, &attempt);
                return Ok(124);
            }
            receipt["error"] = json!("client wait detached; attempt still running");
            receipt["journal_cursor"] = json!(cursor);
            receipt["detached"] = json!(true);
            receipt["wait_stop"] = json!("detach");
            write_receipt(&root, &receipt)?;
            emit_client_detached(&run_id, name, &attempt, cursor, jsonl, &mut status);
            if !jsonl {
                println!("detached attempt {attempt} cursor={cursor}");
            }
            drop(scratch);
            return Ok(124);
        }
        let page = match collect_journal(&nixplane, &attempt, cursor) {
            Ok(page) => page,
            Err(error) => {
                receipt["journal_cursor"] = json!(cursor);
                receipt["error"] = json!(error.to_string());
                receipt["wait_stop"] = json!("dropped");
                write_receipt(&root, &receipt)?;
                return Err(error);
            }
        };
        cursor = journal_cursor(cursor, &page);
        for event in &page {
            if let Some(phase) = journal_phase(event) {
                let sequence = event.get("sequence").and_then(Value::as_u64).unwrap_or(0);
                publish_phase(
                    &run_id,
                    name,
                    &attempt,
                    phase,
                    event
                        .get("source")
                        .and_then(Value::as_str)
                        .unwrap_or("remote-journal"),
                    sequence,
                    jsonl,
                    &mut status,
                    &mut last_phase,
                );
            }
        }
        events.extend(page);
        absorb_marks(&mut receipt, &events);
        finished = terminal_event(&events);
        if finished.is_none() {
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    let finished = finished.unwrap_or(json!({}));
    let code = finished
        .get("exit_code")
        .and_then(Value::as_i64)
        .unwrap_or(1) as i32;
    let kind = finished
        .get("event_type")
        .and_then(Value::as_str)
        .unwrap_or("exited");
    receipt["terminal"] = json!(kind);
    receipt["exit_code"] = json!(code);
    receipt["journal_cursor"] = json!(cursor);
    write_receipt(&root, &receipt)?;
    if kind == "cancelled" {
        let reason = cancel_reason(&finished);
        if receipt.get("cancelled").and_then(Value::as_bool) != Some(true) {
            receipt["wait_stop"] = json!(reason);
        }
        write_receipt(&root, &receipt)?;
        clear_attempts(&pointers, &attempt);
        if let Some(phase) = journal_phase(&finished) {
            publish_phase(
                &run_id,
                name,
                &attempt,
                phase,
                "remote-journal",
                finished
                    .get("sequence")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                jsonl,
                &mut status,
                &mut last_phase,
            );
        }
        print_failure_summary(&events, jsonl);
        if !jsonl {
            println!("terminal attempt {attempt} cancelled exit={code} reason={reason}");
        }
        drop(scratch);
        return Ok(code);
    }
    let output_dir = root.join(".fabric-receipts").join("outputs").join(&attempt);
    fs::create_dir_all(&output_dir).map_err(|error| {
        WorkflowError::new(exit::PROCESS_SUPERVISION, format!("output dir: {error}"))
    })?;
    let mut resumed = 0_u64;
    let mut fetched = 0_u64;
    let mut mismatches = Vec::new();
    let mut published = serde_json::Map::new();
    for name in &outputs {
        let dest = output_dir.join(name);
        match nixplane_both(
            &nixplane,
            vec![
                "execution".into(),
                "fetch".into(),
                attempt.clone(),
                "--name".into(),
                name.clone(),
                "--out".into(),
                dest.display().to_string(),
            ],
        ) {
            Ok((stdout, stderr)) => {
                let digest = stdout.lines().next_back().unwrap_or("").trim().to_owned();
                if !digest.is_empty() {
                    published.insert(name.clone(), json!(digest));
                }
                let (piece_resumed, piece_fetched) = chunk_counts(&stderr);
                resumed += piece_resumed;
                fetched += piece_fetched;
            }
            Err(error) => mismatches.push(format!("{name} bytes were not fetched: {error}")),
        }
    }
    receipt["output_hashes"] = json!(published);
    if let Some((_, digest)) = published.iter().next() {
        receipt["artifact_digest"] = digest.clone();
    }
    receipt["chunks_resumed"] = json!(resumed);
    receipt["chunks_fetched"] = json!(fetched);
    let _ = nxr_task::artifact::annotate_decision(
        &root,
        name,
        receipt.get("task_ms"),
        receipt.get("checkout_ms"),
        resumed,
        fetched,
    );
    if let Some(decision) = read_decision_file(&root, name) {
        receipt["decision"] = decision.get("decision").cloned().unwrap_or(json!(""));
        receipt["digest"] = decision.get("digest").cloned().unwrap_or(json!(""));
        receipt["transfer"] = decision.get("transfer").cloned().unwrap_or(json!(""));
        receipt["savings_basis"] = decision
            .get("savingsBasis")
            .cloned()
            .unwrap_or(json!("unavailable"));
        if let Some(savings) = decision.get("savings_ms") {
            receipt["savings_ms"] = savings.clone();
        } else if let Some(object) = receipt.as_object_mut() {
            object.remove("savings_ms");
        }
        receipt["changed_field"] = decision.get("changedField").cloned().unwrap_or(json!(""));
    }
    if let Some(object) = receipt.as_object_mut() {
        let timings = object.entry("timings").or_insert_with(|| json!({}));
        if let Some(timings) = timings.as_object_mut() {
            timings.insert("chunks_resumed".to_owned(), json!(resumed));
            timings.insert("chunks_fetched".to_owned(), json!(fetched));
        }
    }
    if let Some(line) = sccache_line(&events) {
        receipt["sccache"] = json!(line);
    }
    if let Some(verifier) = output_verifier() {
        run_output_verifier(&verifier, &output_dir, &commit, &mut mismatches)?;
    }
    let hash_ok = mismatches.is_empty();
    receipt["hash_ok"] = json!(hash_ok);
    receipt["journal_cursor"] = json!(cursor);
    write_receipt(&root, &receipt)?;
    clear_attempts(&pointers, &attempt);
    if hash_ok {
        publish_phase(
            &run_id,
            name,
            &attempt,
            "verified",
            "nxr-client",
            finished
                .get("sequence")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            jsonl,
            &mut status,
            &mut last_phase,
        );
    }
    if let Some(phase) = journal_phase(&finished) {
        publish_phase(
            &run_id,
            name,
            &attempt,
            phase,
            "remote-journal",
            finished
                .get("sequence")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            jsonl,
            &mut status,
            &mut last_phase,
        );
    }
    if jsonl {
        status.clear();
    } else {
        status.finish(name, if hash_ok { "verified" } else { "terminal" });
    }
    if !jsonl {
        println!("terminal attempt {attempt} exit={code}");
        println!("chunks resumed={resumed} fetched={fetched} hash_ok={hash_ok}");
    }
    if code != 0 || !hash_ok {
        print_failure_summary(&events, jsonl);
    }
    for line in &mismatches {
        eprintln!("{line}");
    }
    drop(scratch);
    if !hash_ok {
        return Ok(1);
    }
    Ok(code)
}

/// How a client wait ends. These stay distinct on purpose.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WaitStop {
    /// Client gave up waiting and left the attempt running.
    Detach,
    /// Client asked the Hub to cancel.
    Cancel,
    /// The journal read failed. The same attempt is replayed.
    Dropped,
    /// The server ended the attempt.
    ServerDeadline,
}

/// Agent default is detach. `NXR_CLIENT_WAIT=cancel` restores the old cancel.
#[must_use]
pub(crate) fn classify_wait_stop(
    client_wait: Option<&str>,
    journal_error: bool,
    server_cancelled: bool,
) -> WaitStop {
    if journal_error {
        return WaitStop::Dropped;
    }
    if server_cancelled {
        return WaitStop::ServerDeadline;
    }
    if client_wait == Some("cancel") {
        return WaitStop::Cancel;
    }
    WaitStop::Detach
}

/// Map one journal record onto a phase. Only an explicit `execution_phase` counts.
#[must_use]
pub(crate) fn journal_phase(event: &Value) -> Option<&str> {
    let phase = event.get("execution_phase").and_then(Value::as_str)?;
    if nxr_task::known_phase(phase) {
        Some(phase)
    } else {
        None
    }
}

/// Cancellation cause. A bare `cancelled` event is unknown.
#[must_use]
pub(crate) fn cancel_reason(event: &Value) -> &'static str {
    match event.get("reason").and_then(Value::as_str) {
        Some("client_cancel") => "client_cancel",
        Some("server_deadline") => "server_deadline",
        Some("worker_lost") => "worker_lost",
        _ => "unknown",
    }
}

/// A dependent may start only after the remote attempt reaches these phases.
#[must_use]
#[cfg(test)]
pub(crate) fn phase_releases_dependents(phase: &str) -> bool {
    // A terminal phase is not success. Only a verified result releases dependents,
    // and the scheduler applies that through on_exit or reuse_verified.
    phase == "verified"
}

fn journal_evidence(events: &[Value]) -> String {
    events
        .iter()
        .filter_map(|event| {
            let kind = event.get("event_type").and_then(Value::as_str)?;
            let sequence = event.get("sequence").and_then(Value::as_u64).unwrap_or(0);
            let class = event
                .get("failure_class")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(|text| format!(" class={text}"))
                .unwrap_or_default();
            let log_ref = event
                .get("log_ref")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(|text| format!(" log_ref={text}"))
                .unwrap_or_default();
            Some(format!("seq={sequence} type={kind}{class}{log_ref}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn print_failure_summary(events: &[Value], _jsonl: bool) {
    let summary = nxr_task::failure_summary("terminal", &journal_evidence(events));
    if let Ok(line) = serde_json::to_string(&summary) {
        eprintln!("{line}");
    }
}

fn publish_phase(
    run_id: &str,
    node: &str,
    attempt: &str,
    phase: &str,
    source: &str,
    sequence: u64,
    jsonl: bool,
    status: &mut crate::output_task::PhaseStatus,
    last: &mut String,
) {
    if last == phase {
        return;
    }
    last.clear();
    last.push_str(phase);
    crate::output_task::emit_phase_jsonl(
        jsonl,
        run_id,
        node,
        Some(attempt),
        phase,
        source,
        sequence,
    );
    if !jsonl {
        status.show(node, phase, true);
    }
}

fn emit_client_detached(
    run_id: &str,
    node: &str,
    attempt: &str,
    sequence: u64,
    jsonl: bool,
    status: &mut crate::output_task::PhaseStatus,
) {
    let event = nxr_task::Event::ClientDetached {
        run_id: run_id.to_owned(),
        node: node.to_owned(),
        attempt_id: attempt.to_owned(),
        sequence,
    };
    if jsonl {
        if let Ok(line) = serde_json::to_string(&event) {
            eprintln!("{line}");
        }
        return;
    }
    status.show(node, "client_detached", true);
}

/// JSONL for the admission transition. `run_id` stays distinct from the attempt.
#[must_use]
#[cfg(test)]
pub(crate) fn admission_phase_json(attempt: &str, node: &str) -> String {
    let event = nxr_task::Event::Phase {
        run_id: "run".to_owned(),
        node: node.to_owned(),
        attempt_id: Some(attempt.to_owned()),
        phase: "queued".to_owned(),
        source: "remote-journal".to_owned(),
        sequence: 0,
        detail: None,
    };
    serde_json::to_string(&event).unwrap_or_default()
}

/// Argv the worker runs for a flake task. The app script is the leaf.
#[must_use]
pub(crate) fn remote_task_argv(app: &str, args: &[String]) -> Vec<String> {
    let mut argv = vec!["nix".to_owned(), "run".to_owned(), format!(".#{app}")];
    if !args.is_empty() {
        argv.push("--".to_owned());
        argv.extend(args.iter().cloned());
    }
    argv
}

fn flake_task(app: &str, args: &[String]) -> Result<nxr_task::WorkflowTask, WorkflowError> {
    if app.is_empty()
        || !app
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.')
    {
        return Err(WorkflowError::new(
            exit::USAGE,
            "remote task app name is invalid",
        ));
    }
    Ok(nxr_task::WorkflowTask {
        depends_on: Vec::new(),
        platform: nxr_task::WorkflowPlatform::Any,
        architecture: None,
        resources: nxr_task::NodeResources::EMPTY,
        environment: BTreeMap::new(),
        working_directory: Some(".".to_owned()),
        artifacts: Vec::new(),
        inputs: Vec::new(),
        operation: nxr_core::Operation::NativeCommand {
            argv: remote_task_argv(app, args),
        },
        source_member: None,
        remote_eligible: false,
    })
}

/// Build the execution spec a flake task submits.
///
/// # Errors
///
/// Returns [`WorkflowError`] when the app name or working directory is rejected.
pub(crate) fn flake_task_spec(
    source: &nxr_task::SourceSetV1,
    task_id: &str,
    app: &str,
    args: &[String],
) -> Result<nxr_task::ExecutionSpecV2, WorkflowError> {
    let task = flake_task(app, args)?;
    let digest = nxr_task::workflow_definition_digest(format!("{task_id}\n{app}").as_bytes());
    nxr_task::execution_spec_for_task(source, &digest, task_id, &task)
        .map_err(|error| WorkflowError::new(exit::USAGE, error))
}

fn write_flake_task_files(
    root: &Path,
    task_id: &str,
    app: &str,
    args: &[String],
    spec_out: &Path,
    source_out: &Path,
) -> Result<(), WorkflowError> {
    let source = nxr_task::source_set_from_repo(root)
        .map_err(|error| WorkflowError::new(exit::USAGE, error))?;
    let spec = flake_task_spec(&source, task_id, app, args)?;
    let source_text = serde_json::to_string_pretty(&source)
        .map_err(|error| WorkflowError::new(exit::PROCESS_SUPERVISION, error.to_string()))?;
    fs::write(source_out, source_text).map_err(|error| {
        WorkflowError::new(
            exit::PROCESS_SUPERVISION,
            format!("write {}: {error}", source_out.display()),
        )
    })?;
    let text = serde_json::to_string_pretty(&spec)
        .map_err(|error| WorkflowError::new(exit::PROCESS_SUPERVISION, error.to_string()))?;
    fs::write(spec_out, text).map_err(|error| {
        WorkflowError::new(
            exit::PROCESS_SUPERVISION,
            format!("write {}: {error}", spec_out.display()),
        )
    })?;
    Ok(())
}

fn resolve_paths(
    name: &str,
    prepared: Option<(PathBuf, PathBuf)>,
) -> Result<(PathBuf, PathBuf, Option<tempfile::TempDir>), WorkflowError> {
    if let Some((spec_path, source_path)) = prepared {
        return Ok((spec_path, source_path, None));
    }
    prepare_paths(name)
}

fn prepare_paths(
    name: &str,
) -> Result<(PathBuf, PathBuf, Option<tempfile::TempDir>), WorkflowError> {
    if let Ok(spec) = std::env::var("NIXPLANE_PREPARED_SPEC") {
        let source = std::env::var("NIXPLANE_PREPARED_SOURCE").map_err(|_| {
            WorkflowError::new(
                exit::USAGE,
                "NIXPLANE_PREPARED_SOURCE is required with NIXPLANE_PREPARED_SPEC",
            )
        })?;
        return Ok((PathBuf::from(spec), PathBuf::from(source), None));
    }
    let scratch = tempfile::tempdir().map_err(|error| {
        WorkflowError::new(exit::PROCESS_SUPERVISION, format!("temp dir: {error}"))
    })?;
    let source_path = scratch.path().join("source-set.json");
    let spec_path = scratch.path().join("execution-spec.json");
    crate::commands::workflow::write_execution_files(name, &spec_path, &source_path)?;
    Ok((spec_path, source_path, Some(scratch)))
}

fn submit_args(spec: &Path, source: &Path) -> Vec<String> {
    let mut args = vec![
        "execution".to_owned(),
        "submit".to_owned(),
        spec.display().to_string(),
        "--source-set".to_owned(),
        source.display().to_string(),
    ];
    if let Ok(locator) = std::env::var("NIXPLANE_SOURCE_LOCATOR")
        && !locator.trim().is_empty()
    {
        args.push("--source-locator".to_owned());
        args.push(locator);
    }
    if let Ok(manifest) = std::env::var("NIXPLANE_DIRTY_MANIFEST")
        && !manifest.trim().is_empty()
    {
        args.push("--dirty-manifest".to_owned());
        args.push(manifest);
    }
    push_state(&mut args);
    args
}

fn push_state(args: &mut Vec<String>) {
    if let Ok(state) = std::env::var("NIXPLANE_STATE_DIR")
        && !state.trim().is_empty()
    {
        args.push("--state-dir".to_owned());
        args.push(state);
    }
}

fn nixplane_output(bin: &str, args: Vec<String>) -> Result<String, WorkflowError> {
    let (stdout, _) = nixplane_both(bin, args)?;
    Ok(stdout)
}

fn nixplane_both(bin: &str, args: Vec<String>) -> Result<(String, String), WorkflowError> {
    let mut command = Command::new(bin);
    command.args(&args);
    let output = command.output().map_err(|error| {
        WorkflowError::new(
            exit::PROCESS_SUPERVISION,
            format!("failed to spawn {bin}: {error}"),
        )
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(WorkflowError::new(
            output.status.code().unwrap_or(exit::PROCESS_SUPERVISION),
            format!("{bin} {}: {stderr}{stdout}", args.join(" ")),
        ));
    }
    Ok((
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
    ))
}

pub(crate) fn journal_cursor(after: u64, events: &[Value]) -> u64 {
    events
        .iter()
        .rev()
        .find_map(|event| event.get("sequence").and_then(Value::as_u64))
        .map(|sequence| sequence.max(after))
        .unwrap_or(after)
}

fn replay_args(attempt: &str, after: u64) -> Vec<String> {
    vec![
        "execution".to_owned(),
        "replay".to_owned(),
        attempt.to_owned(),
        "--after-sequence".to_owned(),
        after.to_string(),
    ]
}

fn collect_journal(bin: &str, attempt: &str, after: u64) -> Result<Vec<Value>, WorkflowError> {
    let mut events = Vec::new();
    let mut cursor = after;
    loop {
        let mut args = replay_args(attempt, cursor);
        push_state(&mut args);
        let page = nixplane_output(bin, args)?;
        let parsed = parse_journal_page(&page).map_err(|error| {
            WorkflowError::new(
                exit::PROCESS_SUPERVISION,
                format!("remote journal after sequence {cursor} was not json: {error}"),
            )
        })?;
        if parsed.is_empty() {
            return Ok(events);
        }
        let merged = journal_events(&parsed);
        let last = merged
            .last()
            .and_then(|event| event.get("sequence"))
            .and_then(Value::as_u64);
        events.extend(merged);
        let Some(last) = last else {
            return Ok(events);
        };
        if last <= cursor || parsed.len() < 100 {
            return Ok(events);
        }
        cursor = last;
    }
}

fn parse_journal_page(page: &str) -> Result<Vec<Value>, String> {
    let trimmed = page.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(trimmed).map_err(|error| error.to_string())
}

fn journal_events(items: &[Value]) -> Vec<Value> {
    let mut events = Vec::new();
    for item in items {
        let body = match item.get("body") {
            Some(Value::String(text)) => serde_json::from_str::<Value>(text).unwrap_or(json!({})),
            Some(value) if value.is_object() => value.clone(),
            _ => json!({}),
        };
        let mut merged = match body {
            Value::Object(map) => Value::Object(map),
            _ => json!({}),
        };
        if let (Value::Object(target), Value::Object(source)) = (&mut merged, item) {
            for (key, value) in source {
                if key != "body" {
                    target.insert(key.clone(), value.clone());
                }
            }
        }
        events.push(merged);
    }
    events
}

fn terminal_event(events: &[Value]) -> Option<Value> {
    events
        .iter()
        .rev()
        .find(|event| {
            matches!(
                event.get("event_type").and_then(Value::as_str),
                Some("exited" | "cancelled")
            )
        })
        .cloned()
}

fn absorb_marks(receipt: &mut Value, events: &[Value]) {
    let mut checkout_ms = None;
    let mut task_ms = None;
    let mut sccache = None;
    for event in events {
        let kind = event
            .get("event_type")
            .and_then(Value::as_str)
            .unwrap_or("");
        match kind {
            "source" if checkout_ms.is_none() => checkout_ms = event.get("checkout_ms").cloned(),
            "exited" if task_ms.is_none() => task_ms = event.get("task_ms").cloned(),
            "sccache" if sccache.is_none() => {
                sccache = event
                    .get("delta")
                    .and_then(Value::as_str)
                    .map(|delta| format!("sccache {delta}"));
            }
            _ => {}
        }
    }
    let Some(object) = receipt.as_object_mut() else {
        return;
    };
    let timings = object
        .entry("timings")
        .or_insert_with(|| json!({}))
        .as_object_mut();
    if let Some(timings) = timings {
        if let Some(value) = checkout_ms.clone() {
            timings.entry("checkout_ms").or_insert(value);
        }
        if let Some(value) = task_ms.clone() {
            timings.entry("task_ms").or_insert(value);
        }
    }
    if let Some(value) = checkout_ms {
        object.entry("checkout_ms").or_insert(value);
    }
    if let Some(value) = task_ms {
        object.entry("task_ms").or_insert(value);
    }
    if let Some(line) = sccache {
        object.entry("sccache").or_insert(json!(line));
    }
}

fn sccache_line(events: &[Value]) -> Option<String> {
    events.iter().rev().find_map(|event| {
        if event.get("event_type").and_then(Value::as_str) != Some("sccache") {
            return None;
        }
        event
            .get("delta")
            .and_then(Value::as_str)
            .map(|delta| format!("sccache {delta}"))
    })
}

fn output_verifier() -> Option<String> {
    let Ok(command) = std::env::var("NXR_OUTPUT_VERIFY") else {
        return None;
    };
    let command = command.trim();
    if command.is_empty() {
        None
    } else {
        Some(command.to_owned())
    }
}

fn run_output_verifier(
    command: &str,
    dir: &Path,
    commit: &str,
    mismatches: &mut Vec<String>,
) -> Result<(), WorkflowError> {
    let output = Command::new(command)
        .arg(dir)
        .env("NXR_VERIFY_COMMIT", commit)
        .output()
        .map_err(|error| {
            WorkflowError::new(
                exit::PROCESS_SUPERVISION,
                format!("output verifier {command}: {error}"),
            )
        })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    mismatches.push(if detail.is_empty() {
        format!(
            "output verifier {command} exited {}",
            output.status.code().unwrap_or(1)
        )
    } else {
        format!("output verifier {command}: {detail}")
    });
    Ok(())
}

pub(crate) fn chunk_counts(stderr: &str) -> (u64, u64) {
    let mut resumed = 0;
    let mut fetched = 0;
    for line in stderr.lines() {
        let Some(rest) = line.trim().strip_prefix("chunks ") else {
            continue;
        };
        for part in rest.split_whitespace() {
            if let Some(value) = part.strip_prefix("resumed=") {
                resumed += value.parse::<u64>().unwrap_or(0);
            }
            if let Some(value) = part.strip_prefix("fetched=") {
                fetched += value.parse::<u64>().unwrap_or(0);
            }
        }
    }
    (resumed, fetched)
}

fn output_names(spec: &Value) -> Vec<String> {
    spec.get("outputs")
        .and_then(Value::as_array)
        .map(|outputs| {
            outputs
                .iter()
                .filter_map(|output| {
                    output
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn tool_line(program: &str, args: &[&str]) -> String {
    let Ok(output) = Command::new(program).args(args).output() else {
        return "none".to_owned();
    };
    if !output.status.success() {
        return "none".to_owned();
    }
    String::from_utf8(output.stdout)
        .ok()
        .and_then(|text| text.lines().next().map(str::trim).map(str::to_owned))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "none".to_owned())
}

fn seed_receipt(root: &Path, name: &str, spec: &Value, commit: &str) -> Value {
    if let Ok(path) = std::env::var("NIXPLANE_RECEIPT_SEED")
        && let Ok(text) = fs::read_to_string(path)
        && let Ok(value) = serde_json::from_str::<Value>(&text)
    {
        return value;
    }
    json!({
        "task_id": name,
        "source_set_id": spec.get("source_set_id").and_then(Value::as_str).unwrap_or(""),
        "operation_id": spec.get("operation_id").and_then(Value::as_str).unwrap_or(""),
        "commit": commit,
        "lattice_revision": commit,
        "source": commit,
        "rustc": tool_line("rustc", &["--version"]),
        "linker": tool_line("cc", &["--version"]),
        "submitted": false,
        "timings": {},
        "receipt_root": root.display().to_string(),
    })
}

fn apply_rerun(spec: &mut Value) -> Result<(), WorkflowError> {
    let Ok(rerun) = std::env::var("NIXPLANE_RERUN") else {
        return Ok(());
    };
    let rerun = rerun.trim();
    if rerun.is_empty() {
        return Ok(());
    }
    if !rerun
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-')
        || rerun.len() > 40
    {
        return Err(WorkflowError::new(
            exit::USAGE,
            "NIXPLANE_RERUN must be a short token",
        ));
    }
    let key = spec
        .get("idempotency_key")
        .and_then(Value::as_str)
        .unwrap_or("");
    spec["idempotency_key"] = json!(format!("{key}-{rerun}"));
    Ok(())
}

fn read_decision_file(root: &Path, task: &str) -> Option<Value> {
    let path = root
        .join(".nxr")
        .join("artifacts")
        .join("decisions")
        .join(format!("{task}.json"));
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn receipt_root() -> Result<PathBuf, WorkflowError> {
    if let Ok(root) = std::env::var("NIXPLANE_RECEIPT_ROOT")
        && !root.trim().is_empty()
    {
        return Ok(PathBuf::from(root));
    }
    std::env::current_dir().map_err(|error| WorkflowError::new(exit::DISCOVERY, error.to_string()))
}

fn update_run_record(root: &Path, task: &str, receipt: &Value) -> Result<(), WorkflowError> {
    let context = run_context();
    let run_id = std::env::var("NXR_RUN_ID")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| context.as_ref().map(|item| item.run_id.clone()))
        .unwrap_or_default();
    if run_id.is_empty() {
        return Ok(());
    }
    let record = root
        .join(".nxr")
        .join("runs")
        .join(file_token(&run_id))
        .join("run.json");
    if let Some(parent) = record.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            WorkflowError::new(exit::PROCESS_SUPERVISION, format!("run dir: {error}"))
        })?;
    }
    let lock_path = record.with_file_name(".run.json.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| {
            WorkflowError::new(exit::PROCESS_SUPERVISION, format!("run lock: {error}"))
        })?;
    lock_file.lock_exclusive().map_err(|error| {
        WorkflowError::new(exit::PROCESS_SUPERVISION, format!("run lock: {error}"))
    })?;
    let mut body: Value = fs::read_to_string(&record)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({ "run_id": run_id }));
    let Some(object) = body.as_object_mut() else {
        return Ok(());
    };
    object.insert("run_id".to_owned(), json!(run_id));
    let leaves = object
        .entry("leaves")
        .or_insert_with(|| json!({}))
        .as_object_mut();
    let Some(leaves) = leaves else {
        return Ok(());
    };
    let admitted = receipt
        .get("attempt_id")
        .and_then(Value::as_str)
        .is_some_and(|attempt| !attempt.is_empty());
    let status = receipt
        .get("terminal")
        .and_then(Value::as_str)
        .filter(|status| !status.is_empty())
        .unwrap_or(if admitted { "admitted" } else { "pending" });
    leaves.insert(task.to_owned(), {
        let mut leaf = json!({
            "attempt_id": receipt.get("attempt_id").cloned().unwrap_or(json!("")),
            "status": status,
            "source_set": receipt.get("source_set_id").cloned().unwrap_or(json!("")),
            "artifact_digest": receipt.get("artifact_digest").cloned().unwrap_or(json!("")),
            "journal_cursor": receipt.get("journal_cursor").cloned().unwrap_or(json!(0)),
            "decision": receipt.get("decision").cloned().unwrap_or(json!("")),
            "digest": receipt.get("digest").cloned().unwrap_or(json!("")),
            "transfer": receipt.get("transfer").cloned().unwrap_or(json!("")),
            "savings_basis": receipt.get("savings_basis").cloned().unwrap_or(json!("unavailable")),
            "changed_field": receipt.get("changed_field").cloned().unwrap_or(json!("")),
        });
        if let Some(savings) = receipt.get("savings_ms") {
            leaf["savings_ms"] = savings.clone();
        }
        leaf
    });
    let text = serde_json::to_string_pretty(&body)
        .map_err(|error| WorkflowError::new(exit::PROCESS_SUPERVISION, error.to_string()))?;
    let write_result = stage_run_record(&record, &format!("{text}\n"));
    let _ = lock_file.unlock();
    write_result
}

/// Publish `run.json` from a unique temporary file.
///
/// The caller holds the run lock. A crash before the rename leaves the
/// previous record in place.
fn stage_run_record(record: &Path, text: &str) -> Result<(), WorkflowError> {
    let parent = record.parent().ok_or_else(|| {
        WorkflowError::new(exit::PROCESS_SUPERVISION, "run record has no directory")
    })?;
    let temporary = parent.join(format!(
        ".run.json.{}.{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0)
    ));
    let write_result = (|| {
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&temporary)
            .map_err(|error| {
                WorkflowError::new(exit::PROCESS_SUPERVISION, format!("run record: {error}"))
            })?;
        file.write_all(text.as_bytes()).map_err(|error| {
            WorkflowError::new(exit::PROCESS_SUPERVISION, format!("run record: {error}"))
        })?;
        file.sync_all().map_err(|error| {
            WorkflowError::new(exit::PROCESS_SUPERVISION, format!("run record: {error}"))
        })?;
        drop(file);
        if crash_after_stage() {
            return Err(WorkflowError::new(
                exit::PROCESS_SUPERVISION,
                "stopped after staging the run record",
            ));
        }
        fs::rename(&temporary, record).map_err(|error| {
            WorkflowError::new(exit::PROCESS_SUPERVISION, format!("run record: {error}"))
        })
    })();
    let _ = fs::remove_file(&temporary);
    write_result
}

fn crash_after_stage() -> bool {
    #[cfg(test)]
    {
        CRASH_AFTER_STAGE.with(|flag| flag.get())
    }
    #[cfg(not(test))]
    {
        false
    }
}

#[cfg(test)]
thread_local! {
    static CRASH_AFTER_STAGE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn attach_artifact_decision(root: &Path, receipt: &mut Value) {
    let Some(task) = receipt.get("task_id").and_then(Value::as_str) else {
        return;
    };
    let path = root
        .join(".nxr")
        .join("artifacts")
        .join("decisions")
        .join(format!("{task}.json"));
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    let Ok(decision) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    let Some(object) = receipt.as_object_mut() else {
        return;
    };
    for key in ["decision", "digest", "transfer", "identityFields"] {
        if let Some(value) = decision.get(key).filter(|value| !value.is_null()) {
            object.insert(format!("artifact_{key}"), value.clone());
        }
    }
}

fn write_receipt(root: &Path, receipt: &Value) -> Result<(), WorkflowError> {
    let mut receipt = receipt.clone();
    attach_artifact_decision(root, &mut receipt);
    let directory = std::env::var("NIXPLANE_RECEIPT_DIR")
        .ok()
        .filter(|text| !text.trim().is_empty())
        .map_or_else(|| root.join(".fabric-receipts"), PathBuf::from);
    fs::create_dir_all(&directory).map_err(|error| {
        WorkflowError::new(exit::PROCESS_SUPERVISION, format!("receipt dir: {error}"))
    })?;
    let attempt = receipt
        .get("attempt_id")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .unwrap_or("unsubmitted");
    let path = directory.join(format!("{attempt}.json"));
    let text = serde_json::to_string_pretty(&receipt)
        .map_err(|error| WorkflowError::new(exit::PROCESS_SUPERVISION, error.to_string()))?;
    fs::write(&path, format!("{text}\n")).map_err(|error| {
        WorkflowError::new(exit::PROCESS_SUPERVISION, format!("write receipt: {error}"))
    })?;
    if let Some(task) = receipt.get("task_id").and_then(Value::as_str) {
        update_run_record(root, task, &receipt)?;
    }
    if let Ok(result) = std::env::var("NIXPLANE_RESULT") {
        let _ = fs::write(
            result,
            format!(
                "{}\n",
                json!({
                    "attempt_id": attempt,
                    "receipt": path.display().to_string(),
                    "exit_code": receipt.get("exit_code").cloned().unwrap_or(json!(null)),
                    "hash_ok": receipt.get("hash_ok").cloned().unwrap_or(json!(null)),
                    "output_dir": directory.join("outputs").join(attempt).display().to_string(),
                })
            ),
        );
    }
    println!("receipt {}", path.display());
    Ok(())
}

fn saved_receipt(root: &Path, task: &str) -> Option<Value> {
    let run_id = std::env::var("NXR_RUN_ID")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| run_context().map(|context| context.run_id))?;
    let pointer = leaf_attempt_path(root, &run_id, task);
    let attempt = fs::read_to_string(pointer).ok()?;
    let attempt = attempt.trim();
    if attempt.is_empty() {
        return None;
    }
    let directory = std::env::var("NIXPLANE_RECEIPT_DIR")
        .ok()
        .filter(|text| !text.trim().is_empty())
        .map_or_else(|| root.join(".fabric-receipts"), PathBuf::from);
    let text = fs::read_to_string(directory.join(format!("{attempt}.json"))).ok()?;
    serde_json::from_str(&text).ok()
}

fn attempt_pointers(root: &Path, task: &str) -> Result<Vec<PathBuf>, WorkflowError> {
    let context = run_context();
    let run_id = std::env::var("NXR_RUN_ID")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| context.as_ref().map(|context| context.run_id.clone()))
        .unwrap_or_else(unique_run_id);
    let leaf = leaf_attempt_path(root, &run_id, task);
    let run_dir = leaf
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or_else(|| {
            WorkflowError::new(
                exit::PROCESS_SUPERVISION,
                "attempt path has no run directory",
            )
        })?;
    fs::create_dir_all(run_dir).map_err(|error| {
        WorkflowError::new(exit::PROCESS_SUPERVISION, format!("run dir: {error}"))
    })?;
    let record = run_dir.join("run.json");
    if !record.exists() {
        let body = json!({"run_id": run_id});
        fs::write(&record, format!("{body}\n")).map_err(|error| {
            WorkflowError::new(exit::PROCESS_SUPERVISION, format!("run record: {error}"))
        })?;
    }
    let mut paths = vec![leaf];
    let leaves = std::env::var("NXR_RUN_LEAVES")
        .ok()
        .and_then(|text| text.parse::<usize>().ok())
        .or_else(|| context.map(|context| context.leaves))
        .unwrap_or(1);
    if leaves <= 1
        && let Ok(shared) = std::env::var("NIXPLANE_ACTIVE_ATTEMPT")
        && !shared.trim().is_empty()
    {
        paths.push(PathBuf::from(shared));
    }
    Ok(paths)
}

/// A new id for every workflow run. Two runs do not share attempt files.
pub(crate) fn unique_run_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("run-{millis}-{}-{sequence}", std::process::id())
}

/// A producer attempt id. It is not the run id.
pub(crate) fn unique_attempt_id() -> String {
    format!("att-{}", unique_run_id().trim_start_matches("run-"))
}

pub(crate) fn set_run_context(run_id: String, leaves: usize) {
    if let Ok(mut guard) = RUN_CONTEXT.lock() {
        *guard = Some(RunContext { run_id, leaves });
    }
}

fn run_context() -> Option<RunContext> {
    RUN_CONTEXT.lock().ok().and_then(|guard| guard.clone())
}

#[derive(Clone)]
struct RunContext {
    run_id: String,
    leaves: usize,
}

static RUN_CONTEXT: std::sync::Mutex<Option<RunContext>> = std::sync::Mutex::new(None);

fn leaf_attempt_path(root: &Path, run_id: &str, task: &str) -> PathBuf {
    let safe_run = file_token(run_id);
    let safe_task = file_token(task);
    root.join(".nxr")
        .join("runs")
        .join(safe_run)
        .join("tasks")
        .join(safe_task)
        .join("attempt.json")
}

fn file_token(value: &str) -> String {
    let token: String = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    if token.is_empty() {
        "unnamed".to_owned()
    } else {
        token
    }
}

fn remember_attempts(paths: &[PathBuf], attempt: &str) -> Result<(), WorkflowError> {
    for path in paths {
        remember_pointer(path, attempt)?;
    }
    Ok(())
}

fn remember_pointer(path: &Path, attempt: &str) -> Result<(), WorkflowError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            WorkflowError::new(
                exit::PROCESS_SUPERVISION,
                format!("active attempt: {error}"),
            )
        })?;
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, format!("{attempt}\n")).map_err(|error| {
        WorkflowError::new(
            exit::PROCESS_SUPERVISION,
            format!("active attempt: {error}"),
        )
    })?;
    fs::rename(&temporary, path).map_err(|error| {
        WorkflowError::new(
            exit::PROCESS_SUPERVISION,
            format!("active attempt: {error}"),
        )
    })
}

/// Exit code for a terminal receipt that claims verified retrieval.
///
/// A missing exit code is not success. A verify action also requires `hash_ok`.
pub(crate) fn verified_reattach_exit(saved: &Value) -> Result<i32, WorkflowError> {
    let Some(code) = saved.get("exit_code").and_then(Value::as_i64) else {
        return Err(WorkflowError::new(
            exit::PROCESS_SUPERVISION,
            "terminal receipt has no exit code",
        ));
    };
    if saved.get("hash_ok").and_then(Value::as_bool) != Some(true) {
        return Err(WorkflowError::new(
            exit::PROCESS_SUPERVISION,
            "terminal receipt is missing artifact verification",
        ));
    }
    i32::try_from(code).map_err(|_| {
        WorkflowError::new(
            exit::PROCESS_SUPERVISION,
            "terminal receipt exit code is out of range",
        )
    })
}

/// What a stopped run should do with an attempt it already admitted.
///
/// A terminal attempt is checked again. An attempt that has not finished is
/// followed. Neither path submits a second attempt.
pub(crate) fn reattach_action(receipt: Option<&Value>) -> &'static str {
    let Some(receipt) = receipt else {
        return "submit";
    };
    let attempt = receipt
        .get("attempt_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    if attempt.is_empty() {
        return "submit";
    }
    if receipt
        .get("terminal")
        .and_then(Value::as_str)
        .is_some_and(|status| !status.is_empty())
    {
        return "verify";
    }
    "follow"
}

fn clear_attempts(paths: &[PathBuf], attempt: &str) {
    for path in paths {
        clear_pointer(path, attempt);
    }
}

fn clear_pointer(path: &Path, attempt: &str) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    if text.trim() == attempt {
        let _ = fs::remove_file(path);
    }
}

fn read_json(path: &Path) -> Result<Value, WorkflowError> {
    let text = fs::read_to_string(path).map_err(|error| {
        WorkflowError::new(exit::USAGE, format!("read {}: {error}", path.display()))
    })?;
    serde_json::from_str(&text).map_err(|error| {
        WorkflowError::new(exit::USAGE, format!("json {}: {error}", path.display()))
    })
}

fn write_json(path: &Path, value: &Value) -> Result<(), WorkflowError> {
    let text = serde_json::to_string(value)
        .map_err(|error| WorkflowError::new(exit::PROCESS_SUPERVISION, error.to_string()))?;
    fs::write(path, text).map_err(|error| {
        WorkflowError::new(
            exit::PROCESS_SUPERVISION,
            format!("write {}: {error}", path.display()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static RUN_RECORD_TEST: Mutex<()> = Mutex::new(());

    #[test]
    fn remote_task_spec_is_native_nix_run() {
        let source = nxr_task::SourceSetV1::fixture("abc");
        let spec = flake_task_spec(
            &source,
            "console-backend",
            "console-backend",
            &["--print-build-logs".to_owned()],
        )
        .expect("spec");
        assert_eq!(spec.leaf["kind"], "native_command");
        assert_eq!(
            spec.leaf["argv"],
            serde_json::json!([
                "nix",
                "run",
                ".#console-backend",
                "--",
                "--print-build-logs"
            ])
        );
        assert_eq!(spec.task_id, "console-backend");
    }

    #[test]
    fn remote_task_argv_omits_separator_without_args() {
        assert_eq!(
            remote_task_argv("console-backend", &[]),
            ["nix", "run", ".#console-backend"]
        );
    }

    #[test]
    fn admission_jsonl_carries_the_queued_phase() {
        let line = admission_phase_json("att_1", "build");
        let value: Value = serde_json::from_str(&line).expect("json");
        assert_eq!(value["type"], "phase");
        assert_eq!(value["phase"], "queued");
        assert_eq!(value["attempt_id"], "att_1");
        assert_eq!(value["sequence"], 0);
    }

    #[test]
    fn journal_events_map_onto_one_phase_list() {
        assert_eq!(
            journal_phase(&json!({"event_type": "output", "name": "retrieving"})),
            None
        );
        assert_eq!(
            journal_phase(&json!({"execution_phase": "retrieving", "sequence": 4})),
            Some("retrieving")
        );
        assert_eq!(
            journal_phase(&json!({"execution_phase": "not-a-phase"})),
            None
        );
        assert!(!phase_releases_dependents("client_detached"));
        assert!(!phase_releases_dependents("terminal"));
        assert!(phase_releases_dependents("verified"));
        assert_eq!(
            cancel_reason(&json!({"event_type": "cancelled"})),
            "unknown"
        );
        assert_eq!(
            cancel_reason(&json!({"reason": "server_deadline"})),
            "server_deadline"
        );
    }

    #[test]
    fn client_wait_detach_cancel_and_dropped_stay_distinct() {
        assert_eq!(classify_wait_stop(None, false, false), WaitStop::Detach);
        assert_eq!(
            classify_wait_stop(Some("cancel"), false, false),
            WaitStop::Cancel
        );
        assert_eq!(
            classify_wait_stop(Some("cancel"), true, false),
            WaitStop::Dropped
        );
        assert_eq!(
            classify_wait_stop(None, false, true),
            WaitStop::ServerDeadline
        );
    }

    #[test]
    fn failure_summary_uses_journal_evidence() {
        let events = vec![json!({"event_type": "exited", "message": "sha256 mismatch"})];
        let summary = nxr_task::failure_summary("terminal", &journal_evidence(&events));
        assert_eq!(summary.category, "unknown");
        assert!(summary.evidence.iter().all(|line| line.starts_with("seq=")));
        let admitted = admission_phase_json("att_1", "build");
        let admitted: Value = serde_json::from_str(&admitted).unwrap();
        assert_ne!(admitted["run_id"], admitted["attempt_id"]);
    }

    fn test_run_id() -> String {
        std::env::var("NXR_RUN_ID")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(unique_run_id)
    }

    #[test]
    fn chunk_resume_counts_add_across_fetches() {
        let (resumed, fetched) = chunk_counts("chunks resumed=4 fetched=4\n");
        assert_eq!((resumed, fetched), (4, 4));
        let (again, more) = chunk_counts("noise\nchunks resumed=0 fetched=2\n");
        assert_eq!((again, more), (0, 2));
    }

    #[test]
    fn the_second_poll_requests_the_last_sequence() {
        let first = vec![json!({"sequence": 3}), json!({"sequence": 11})];
        let cursor = journal_cursor(0, &first);
        assert_eq!(cursor, 11);
        let args = replay_args("att_1", cursor);
        let position = args
            .iter()
            .position(|arg| arg == "--after-sequence")
            .expect("cursor flag");
        assert_eq!(args[position + 1], "11");
        assert_eq!(journal_cursor(cursor, &[]), 11);
    }

    #[test]
    fn a_nonzero_verifier_fails_the_transfer_check() {
        let root = tempfile::tempdir().expect("root");
        let script = root.path().join("verify.sh");
        fs::write(&script, "#!/bin/sh\necho mismatch >&2\nexit 7\n").expect("script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
        let mut mismatches = Vec::new();
        run_output_verifier(
            script.to_str().expect("utf8"),
            root.path(),
            "abc",
            &mut mismatches,
        )
        .expect("spawn");
        assert_eq!(mismatches.len(), 1);
        assert!(mismatches[0].contains("mismatch"), "{}", mismatches[0]);
    }

    #[test]
    fn a_malformed_journal_page_is_not_an_empty_page() {
        assert!(parse_journal_page("").expect("empty").is_empty());
        assert!(parse_journal_page("[]").expect("array").is_empty());
        assert!(parse_journal_page("{").is_err());
        assert!(parse_journal_page("not-json").is_err());
        let page = parse_journal_page(r#"[{"sequence":4}]"#).expect("page");
        assert_eq!(page[0]["sequence"], 4);
    }

    #[test]
    fn finishing_one_leaf_keeps_the_other_attempt_pointer() {
        let root = tempfile::tempdir().expect("root");
        let left = leaf_attempt_path(root.path(), "run-1", "stargate-wasm");
        let right = leaf_attempt_path(root.path(), "run-1", "lattice-check");
        let shared = root.path().join("shared-active");
        remember_pointer(&left, "att_left").expect("left");
        remember_pointer(&right, "att_right").expect("right");
        remember_pointer(&shared, "att_right").expect("shared");
        clear_attempts(&[left.clone(), shared.clone()], "att_left");
        assert!(!left.exists());
        assert_eq!(
            fs::read_to_string(&right).expect("right").trim(),
            "att_right"
        );
        assert_eq!(
            fs::read_to_string(&shared).expect("shared").trim(),
            "att_right"
        );
        clear_attempts(&[right.clone(), shared.clone()], "att_right");
        assert!(!right.exists());
        assert!(!shared.exists());
    }

    #[test]
    fn two_runs_do_not_share_an_attempt_file() {
        let root = tempfile::tempdir().expect("root");
        let first = unique_run_id();
        let second = unique_run_id();
        assert_ne!(first, second);
        let left = leaf_attempt_path(root.path(), &first, "stargate-wasm-bundle");
        let right = leaf_attempt_path(root.path(), &second, "stargate-wasm-bundle");
        remember_pointer(&left, "att_one").expect("one");
        remember_pointer(&right, "att_two").expect("two");
        assert_eq!(fs::read_to_string(&left).expect("left").trim(), "att_one");
        assert_eq!(fs::read_to_string(&right).expect("right").trim(), "att_two");
        assert!(!left.with_extension("tmp").exists());
    }

    #[test]
    fn a_finished_attempt_is_verified_instead_of_submitted() {
        let exited = json!({
            "attempt_id": "att_done",
            "source_set_id": "src_1",
            "artifact_digest": "abc",
            "journal_cursor": 4,
            "terminal": "exited",
            "exit_code": 0
        });
        assert_eq!(reattach_action(Some(&exited)), "verify");
        let interrupted = json!({
            "attempt_id": "att_open",
            "journal_cursor": 2
        });
        assert_eq!(reattach_action(Some(&interrupted)), "follow");
        assert_eq!(reattach_action(None), "submit");
    }

    #[test]
    fn a_terminal_receipt_without_an_exit_code_is_not_success() {
        let saved = json!({
            "attempt_id": "att_done",
            "terminal": "exited",
            "hash_ok": true
        });
        let err = verified_reattach_exit(&saved).expect_err("missing exit");
        assert_ne!(err.exit_code(), 0);
        assert!(err.to_string().contains("exit code"), "{err}");

        let unverified = json!({
            "attempt_id": "att_done",
            "terminal": "exited",
            "exit_code": 0
        });
        let err = verified_reattach_exit(&unverified).expect_err("missing hash");
        assert_ne!(err.exit_code(), 0);
        assert!(err.to_string().contains("verification"), "{err}");

        let failed = json!({
            "attempt_id": "att_done",
            "terminal": "exited",
            "exit_code": 1,
            "hash_ok": true
        });
        assert_eq!(verified_reattach_exit(&failed).expect("exit"), 1);
    }

    #[test]
    fn one_run_record_keeps_both_leaves() {
        let _guard = RUN_RECORD_TEST.lock().expect("run record tests");
        let root = tempfile::tempdir().expect("root");
        let run = test_run_id();
        set_run_context(run.clone(), 2);
        update_run_record(
            root.path(),
            "probe-linux",
            &json!({
                "attempt_id": "att_linux",
                "source_set_id": "src_linux",
                "journal_cursor": 0
            }),
        )
        .expect("linux");
        update_run_record(
            root.path(),
            "probe-windows",
            &json!({
                "attempt_id": "att_windows",
                "source_set_id": "src_windows",
                "terminal": "exited",
                "artifact_digest": "abc",
                "journal_cursor": 3
            }),
        )
        .expect("windows");
        let record = root
            .path()
            .join(".nxr")
            .join("runs")
            .join(file_token(&run))
            .join("run.json");
        let body: Value =
            serde_json::from_str(&fs::read_to_string(record).expect("record")).expect("json");
        assert_eq!(body["leaves"]["probe-linux"]["status"], "admitted");
        assert_eq!(body["leaves"]["probe-linux"]["attempt_id"], "att_linux");
        assert_eq!(body["leaves"]["probe-windows"]["status"], "exited");
        assert_eq!(body["leaves"]["probe-windows"]["artifact_digest"], "abc");
        assert_eq!(body["leaves"]["probe-windows"]["journal_cursor"], 3);
    }

    #[test]
    fn concurrent_leaves_keep_every_update() {
        let _guard = RUN_RECORD_TEST.lock().expect("run record tests");
        let root = tempfile::tempdir().expect("root");
        let run = test_run_id();
        set_run_context(run.clone(), 8);
        let path = root.path().to_path_buf();
        std::thread::scope(|scope| {
            for index in 0..8 {
                let path = path.clone();
                scope.spawn(move || {
                    update_run_record(
                        &path,
                        &format!("leaf-{index}"),
                        &json!({
                            "attempt_id": format!("att_{index}"),
                            "source_set_id": format!("src_{index}"),
                            "terminal": "exited",
                            "artifact_digest": format!("dig_{index}"),
                            "journal_cursor": index
                        }),
                    )
                    .expect("leaf");
                });
            }
        });
        let record = root
            .path()
            .join(".nxr")
            .join("runs")
            .join(file_token(&run))
            .join("run.json");
        let body: Value =
            serde_json::from_str(&fs::read_to_string(&record).expect("record")).expect("json");
        for index in 0..8 {
            assert_eq!(
                body["leaves"][&format!("leaf-{index}")]["attempt_id"],
                format!("att_{index}")
            );
        }
        assert!(
            !record
                .parent()
                .expect("parent")
                .read_dir()
                .expect("dir")
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
        );
    }

    #[test]
    fn a_crash_before_rename_keeps_the_previous_run_record() {
        let _guard = RUN_RECORD_TEST.lock().expect("run record tests");
        let root = tempfile::tempdir().expect("root");
        let run = test_run_id();
        set_run_context(run.clone(), 2);
        update_run_record(
            root.path(),
            "kept",
            &json!({
                "attempt_id": "att_kept",
                "source_set_id": "src_kept",
                "terminal": "exited",
                "journal_cursor": 1
            }),
        )
        .expect("kept");
        CRASH_AFTER_STAGE.with(|flag| flag.set(true));
        let failed = update_run_record(
            root.path(),
            "lost",
            &json!({
                "attempt_id": "att_lost",
                "source_set_id": "src_lost",
                "terminal": "exited",
                "journal_cursor": 2
            }),
        );
        CRASH_AFTER_STAGE.with(|flag| flag.set(false));
        assert!(failed.is_err());
        let record = root
            .path()
            .join(".nxr")
            .join("runs")
            .join(file_token(&run))
            .join("run.json");
        let body: Value =
            serde_json::from_str(&fs::read_to_string(&record).expect("record")).expect("json");
        assert_eq!(body["leaves"]["kept"]["attempt_id"], "att_kept");
        assert!(body["leaves"].get("lost").is_none());
        update_run_record(
            root.path(),
            "kept",
            &json!({
                "attempt_id": "att_kept",
                "source_set_id": "src_kept",
                "terminal": "exited",
                "journal_cursor": 4
            }),
        )
        .expect("resume");
        let resumed: Value =
            serde_json::from_str(&fs::read_to_string(&record).expect("record")).expect("json");
        assert_eq!(resumed["leaves"]["kept"]["journal_cursor"], 4);
    }

    #[test]
    fn run_record_keeps_cancelled_timed_out_and_terminated_leaves() {
        let _guard = RUN_RECORD_TEST.lock().expect("run record tests");
        let root = tempfile::tempdir().expect("temp");
        let run = test_run_id();
        set_run_context(run.clone(), 3);
        for (task, terminal) in [
            ("cancelled", "cancelled"),
            ("timed-out", "timed_out"),
            ("terminated", "terminated"),
        ] {
            update_run_record(
                root.path(),
                task,
                &json!({"task_id": task, "terminal": terminal, "journal_cursor": 1}),
            )
            .expect(task);
        }
        let record = root
            .path()
            .join(".nxr")
            .join("runs")
            .join(file_token(&run))
            .join("run.json");
        let body: Value =
            serde_json::from_str(&fs::read_to_string(&record).expect("record")).expect("json");
        assert_eq!(body["leaves"]["cancelled"]["status"], "cancelled");
        assert_eq!(body["leaves"]["timed-out"]["status"], "timed_out");
        assert_eq!(body["leaves"]["terminated"]["status"], "terminated");
    }
}
