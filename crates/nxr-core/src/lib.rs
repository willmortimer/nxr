//! Shared models, schema versions, diagnostics, and policy types.

pub mod action;
pub mod admission_budget;
pub mod cas;
pub mod config;
pub mod daemon;
pub mod dev_env_cache;
pub mod diagnostics;
pub mod digest_cache;
pub mod disk_cache_status;
pub mod disk_preflight;
pub mod durable_run;
pub mod ecosystem;
pub mod env_policy;
pub mod eval_worker;
pub mod execution_owner;
pub mod incremental_digest;
pub mod log_broker;
pub mod merkle_index;
pub mod model;
pub mod operation;
pub mod operation_ir;
pub mod osc52;
pub mod output_resource;
pub mod perf;
pub mod plan;
pub mod plan_cache;
pub mod projects;
pub mod repo_path;
pub mod resource_guard;
pub mod run_binding;
pub mod run_history;
pub mod sanitize;
pub mod source_identity;
pub mod store_exe_cache;
pub mod target_lock;
pub mod trust;
pub mod worker_schedule;

pub use action::{
    ActionTier, cache_mode_enabled, cache_mode_shared_unimplemented, classify_action_tier,
    workspace_cache_enabled,
};
pub use cas::{
    CAS_PROTOCOL_VERSION, CacheExplain, CacheLookupExplain, CasLookup, CasOutput, CasRestoreMode,
    WORKSPACE_CAS_ENV, clear_workspace_cas, digest_bytes, digest_file, digest_repo_path,
    flake_lock_digest, hash_action_key, lookup_outputs, restore_outputs, save_outputs,
    workspace_cas_dir, workspace_cas_enabled, workspace_cas_status,
};
pub use config::{
    BindingProvider, ConfigError, NXR_CONFIG_DIR_ENV, NXR_STATE_DIR_ENV, SecretBinding,
    SecretBindings, TrustedProject, UserConfig, config_dir, load_secret_bindings, load_user_config,
    state_dir,
};
pub use daemon::{
    DAEMON_ENV, DAEMON_MAX_CACHE_ENTRIES_PER_MAP, DAEMON_PROTOCOL_VERSION, DAEMON_ROLE,
    DAEMON_SOCKET_ENV, DaemonClientError, DaemonConnection, DaemonDevEnvEntry, DaemonHello,
    DaemonPlanEntry, DaemonRequest, DaemonResponse, DaemonState, DaemonStatus, SharedDaemonState,
    cleanup_socket_files, daemon_connect_enabled, daemon_dev_env_entry, daemon_dev_env_to_hit,
    daemon_pid_path, daemon_plan_entry, daemon_plan_to_hit, daemon_socket_path,
    ensure_socket_parent, handle_request, read_pid_file, serve, try_connect,
    try_daemon_invalidate_dev_env, try_daemon_invalidate_discovery, try_daemon_invalidate_plan,
    try_once, write_pid_file,
};
pub use dev_env_cache::{
    DEFAULT_DEV_ENV_CACHE_TTL_SECS, DEV_ENV_CACHE_ENV, DEV_ENV_CACHE_SCHEMA_VERSION,
    DEV_ENV_CACHE_TTL_ENV, DEV_ENV_PROTOCOL_VERSION, DEV_ENV_SECRET_RUNTIME_PLACEHOLDER,
    DevEnvSecretVariable, DevEnvironmentCacheHit, DevEnvironmentCacheKeyMaterial,
    DevEnvironmentCacheStatus, DevEnvironmentNixIdentity, DevEnvironmentSnapshot,
    clear_dev_env_cache, dev_env_cache_dir, dev_env_cache_enabled, dev_env_cache_key_digest,
    dev_env_cache_status, gc_dev_env_cache, invalidate_dev_env_cache,
    lookup_dev_environment_snapshot, sanitize_snapshot_for_cache, snapshot_contains_secret_values,
    store_dev_environment_snapshot,
};
pub use diagnostics::{Diagnostic, DiagnosticLevel};
pub use digest_cache::RunDigestCache;
pub use disk_cache_status::{
    TimedDiskCacheSummary, is_valid_timed_json_entry_stem, prune_timed_json_cache,
    remove_timed_json_entry, summarize_timed_json_cache,
};
pub use durable_run::{
    DURABLE_RUN_SCHEMA_VERSION, DurableRunRecord, DurableRunStatus, durable_runs_dir,
    hub_inspector_operation_preview, load_durable_run, store_durable_run, validate_run_id,
};
pub use ecosystem::{
    AdapterError, ECOSYSTEM_GRAPH_SCHEMA_VERSION, EcosystemGraph, EcosystemGraphAdapter,
    EdgeConfidence, EdgeKind, GraphEdge, GraphNode, StaticJsonAdapter,
};
pub use env_policy::{
    CLEAN_ENV_ALLOWLIST, EnvironmentPolicy, KAGE_WORKLOAD_CREDENTIAL_ENV,
    is_kage_workload_credential, parse_env_name, parse_set_env, scrub_kage_workload_credentials,
};
pub use eval_worker::{
    EVAL_WORKER_ENV, EvalKind, EvalPrepareParams, EvalWorkerCache, MAX_EVAL_ENTRIES,
    MAX_EVAL_JSON_BYTES, eval_worker_enabled,
};
pub use incremental_digest::{
    ACTION_DIGEST_INDEX_ENV, ACTION_DIGEST_INDEX_SCHEMA_VERSION, ActionDigestIndexStatus,
    GIT_BLOB_DIGEST_DOMAIN, GIT_DIGESTS_ENV, action_digest_index_dir, action_digest_index_enabled,
    action_digest_index_status, clear_action_digest_index, digest_from_git_blob,
    git_digests_enabled, invalidate_action_digest_paths,
};
pub use log_broker::{
    FILE_POLL_MS, LOG_BROKER_ENV, LogBroker, LogEvent, MAX_APPEND_BYTES, MAX_STREAMS,
    MAX_TAIL_BYTES, decode_log_bytes, encode_log_bytes, log_broker_enabled,
};
pub use merkle_index::{
    MERKLE_DIR_DOMAIN, MERKLE_INDEX_ENV, MERKLE_INDEX_SCHEMA_VERSION, MERKLE_LEAF_KIND,
    MerkleIndexStatus, MerkleSession, clear_merkle_index, invalidate_paths, merkle_index_dir,
    merkle_index_enabled, merkle_index_status, touched_directories,
};
pub use model::{App, AppList, FlakeOutput, FlakeRef, ListApp, OutputList};
pub use operation::Operation;
pub use operation_ir::{OPERATION_IR_SCHEMA_VERSION, OperationIrEnvelope};
pub use osc52::{
    FailureLine, OSC52_ENV, emit_failure_clipboard, format_failure_summary,
    maybe_emit_failure_clipboard, osc52_clipboard_sequence, osc52_enabled,
};
pub use perf::{
    CasLookupGuard, PERF_STATS_ENV, PerfStats, PlanPrepareGuard, add_bytes_hashed,
    add_cas_lookup_us, add_plan_prepare_us, emit_stderr, enabled as perf_enabled,
    record_dev_env_cache_hit, record_dev_env_cache_miss, record_digest_cache_hit,
    record_digest_metadata_hit, record_fs_metadata, record_git_blob_digest, record_nix_spawn,
    record_node_prepared, record_plan_cache_hit, record_plan_cache_miss,
    record_spawn_plan_cancelled, record_spawn_plan_prepared, record_spawn_to_child_output_us,
    record_store_exe_hit, record_store_exe_miss, record_watch_paths_invalidated,
    record_watch_prepared_nodes_dropped, record_watch_prewarm_cas_hit,
    record_watch_prewarm_cas_miss, record_watch_prewarm_context_hit,
    record_watch_prewarm_context_miss, record_watch_prewarm_ownership_shortcut,
    record_watch_prewarm_store_exe_hit, record_watch_prewarm_store_exe_miss,
    record_watch_snapshot_patch,
};
pub use plan::{Plan, PlanCommand, PlanKind, PlanSecretRef};
pub use plan_cache::{
    DEFAULT_PLAN_CACHE_TTL_SECS, PLAN_CACHE_ENV, PLAN_CACHE_SCHEMA_VERSION, PLAN_CACHE_TTL_ENV,
    PLAN_SECRET_RUNTIME_PLACEHOLDER, PlanCacheKeyMaterial, PlanCacheSharedFingerprints,
    PlanCacheStatus, PlanPrepareKind, PreparedPlanCacheHit, clear_plan_cache,
    digest_environment_policy, digest_nix_flags, gc_plan_cache, invalidate_plan_cache,
    lookup_prepared_plan, plan_cache_dir, plan_cache_enabled, plan_cache_key_digest,
    plan_cache_status, plan_contains_secret_values, store_prepared_plan,
};
pub use projects::{
    NXR_CATEGORY_KEY, PROJECTS_FILENAME, PROJECTS_SCHEMA_VERSION, ProjectDefinition,
    ProjectMemberKind, ProjectsDocument, ProjectsError, UnknownProjectMember, app_category,
    listable_apps, load_projects_document, set_app_category,
};
pub use repo_path::{RepoPathError, normalize_repo_relative_path, validate_repo_relative_path};
pub use run_binding::receipt_binding_matches;
pub use run_history::{
    DEFAULT_RUN_HISTORY_LIMIT, DiscoveryCacheOutcome, RUN_HISTORY_LIMIT_ENV, RunSummary,
    RunSummaryInput, RunTargetKind, clear_runs, list_runs, record_run, record_run_result,
};
pub use sanitize::sanitize_terminal_text;
pub use source_identity::{GitSourceIdentity, git_plan_source_identity, git_source_identity};
pub use store_exe_cache::{
    DEFAULT_STORE_EXE_CACHE_TTL_SECS, STORE_EXE_CACHE_ENV, STORE_EXE_CACHE_SCHEMA_VERSION,
    STORE_EXE_CACHE_TTL_ENV, StoreExeCacheHit, StoreExeCacheKeyMaterial, StoreExeCacheStatus,
    clear_store_exe_cache, lookup_store_exe, store_exe_cache_dir, store_exe_cache_enabled,
    store_exe_cache_key_digest, store_exe_cache_status, store_exe_path_usable,
    store_output_root_for_program, store_store_exe,
};
pub use trust::{
    NXR_TRUST_PROJECT_ENV, TrustDatabase, TrustError, canonical_project_key, enforce_project_trust,
    project_trust_key, set_trust_db_override, trust_project_env_enabled,
};
pub use worker_schedule::{
    LocalWorkerRegistry, WorkerDescriptor, WorkerRequirements, WorkerScheduler,
};

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::diagnostics::exit;
    use super::env_policy::EnvironmentPolicy;
    use super::model::{App, AppList, ListApp};
    use super::plan::{Plan, PlanCommand, PlanKind};
    use serde_json::json;

    #[test]
    fn app_list_serde_round_trip_matches_contract_shape() {
        let envelope = AppList::new(
            ".",
            "aarch64-darwin",
            vec![ListApp {
                name: "test".to_owned(),
                attr_path: "apps.aarch64-darwin.test".to_owned(),
                description: Some("Run the test suite".to_owned()),
                is_default: false,
            }],
        );

        let value = serde_json::to_value(&envelope).expect("serialize AppList");
        assert_eq!(
            value,
            json!({
                "schema_version": 1,
                "flake": ".",
                "system": "aarch64-darwin",
                "apps": [
                    {
                        "name": "test",
                        "attr_path": "apps.aarch64-darwin.test",
                        "description": "Run the test suite",
                        "default": false
                    }
                ]
            })
        );

        let restored: AppList =
            serde_json::from_value(value).expect("deserialize AppList into same shape");
        assert_eq!(restored, envelope);
    }

    #[test]
    fn app_list_from_apps_omits_empty_description() {
        let envelope = AppList::from_apps(
            ".",
            "aarch64-darwin",
            [App {
                name: "lint".to_owned(),
                attr_path: "apps.aarch64-darwin.lint".to_owned(),
                flake_ref: ".".to_owned(),
                system: "aarch64-darwin".to_owned(),
                description: None,
                is_default: true,
                metadata: BTreeMap::default(),
            }],
        );

        let value = serde_json::to_value(&envelope).expect("serialize AppList");
        assert_eq!(
            value,
            json!({
                "schema_version": 1,
                "flake": ".",
                "system": "aarch64-darwin",
                "apps": [
                    {
                        "name": "lint",
                        "attr_path": "apps.aarch64-darwin.lint",
                        "default": true
                    }
                ]
            })
        );
    }

    #[test]
    fn plan_serde_round_trip_matches_contract_shape() {
        let flake = "/absolute/project/path";
        let invocation = "/absolute/project/path/crates/api";
        let envelope = Plan {
            schema_version: Plan::SCHEMA_VERSION,
            kind: PlanKind::App,
            flake: flake.to_owned(),
            system: "aarch64-darwin".to_owned(),
            target: "test".to_owned(),
            attr_path: "apps.aarch64-darwin.test".to_owned(),
            invocation_directory: invocation.to_owned(),
            execution_directory: invocation.to_owned(),
            shell: None,
            active_shell: None,
            environment_policy: EnvironmentPolicy::Inherit,
            context: None,
            secrets: Vec::new(),
            context_env_set: std::collections::BTreeMap::new(),
            parameters: Vec::new(),
            matrix: Vec::new(),
            command: PlanCommand {
                program: "nix".to_owned(),
                arguments: vec!["run".to_owned(), format!("{flake}#test"), "--".to_owned()],
            },
            forwarded_arguments: vec![],
            workspace_script: None,
            mutable_source: false,
            fallback_app: None,
            environment_mode: None,
        };

        let value = serde_json::to_value(&envelope).expect("serialize Plan");
        assert_eq!(
            value,
            json!({
                "schema_version": 1,
                "kind": "app",
                "flake": flake,
                "system": "aarch64-darwin",
                "target": "test",
                "attr_path": "apps.aarch64-darwin.test",
                "invocation_directory": invocation,
                "execution_directory": invocation,
                "environment_policy": "inherit",
                "command": {
                    "program": "nix",
                    "arguments": [
                        "run",
                        "/absolute/project/path#test",
                        "--"
                    ]
                },
                "forwarded_arguments": []
            })
        );

        let restored: Plan = serde_json::from_value(value).expect("deserialize Plan");
        assert_eq!(restored, envelope);
    }

    #[test]
    fn plan_serde_round_trip_preserves_forwarded_arguments() {
        let envelope = Plan {
            schema_version: Plan::SCHEMA_VERSION,
            kind: PlanKind::App,
            flake: ".".to_owned(),
            system: "x86_64-linux".to_owned(),
            target: "lint".to_owned(),
            attr_path: "apps.x86_64-linux.lint".to_owned(),
            invocation_directory: "/work".to_owned(),
            execution_directory: "/work".to_owned(),
            shell: None,
            active_shell: None,
            environment_policy: EnvironmentPolicy::Inherit,
            context: None,
            secrets: Vec::new(),
            context_env_set: std::collections::BTreeMap::new(),
            parameters: Vec::new(),
            matrix: Vec::new(),
            command: PlanCommand {
                program: "nix".to_owned(),
                arguments: vec!["run".to_owned(), ".#lint".to_owned(), "--".to_owned()],
            },
            forwarded_arguments: vec!["--fix".to_owned(), "--".to_owned(), "extra".to_owned()],
            workspace_script: None,
            mutable_source: false,
            fallback_app: None,
            environment_mode: None,
        };

        let value = serde_json::to_value(&envelope).expect("serialize Plan");
        let restored: Plan = serde_json::from_value(value).expect("deserialize Plan");
        assert_eq!(restored, envelope);
    }

    #[test]
    fn exit_code_constants_match_cli_contract() {
        assert_eq!(exit::SUCCESS, 0);
        assert_eq!(exit::CHILD_FAILED, 1);
        assert_eq!(exit::USAGE, 2);
        assert_eq!(exit::DISCOVERY, 3);
        assert_eq!(exit::NIX_CAPABILITY, 4);
        assert_eq!(exit::EVALUATION, 5);
        assert_eq!(exit::NOT_FOUND, 6);
        assert_eq!(exit::INVALID_METADATA, 7);
        assert_eq!(exit::TASK_GRAPH, 8);
        assert_eq!(exit::PROCESS_SUPERVISION, 9);
        assert_eq!(exit::INTERRUPTED, 10);
    }
}
