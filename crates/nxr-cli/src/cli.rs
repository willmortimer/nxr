//! Clap-derived CLI definition.

use std::path::PathBuf;

use clap::{ArgAction, Parser, Subcommand};

use nxr_completion::{CompleteTarget, Shell};

use crate::commands::graph::GraphFormat;
use crate::output_options::{ColorWhen, LogFormat};
use crate::output_task::{EventsFormat, TaskOutputMode};
use crate::shell_mode::ShellMode;

/// Nix-native flake app runner.
#[derive(Debug, Parser)]
#[allow(clippy::struct_excessive_bools)]
#[command(
    name = "nxr",
    version,
    about = "Nix-native flake app runner",
    disable_help_subcommand = true
)]
pub struct Cli {
    /// Select flake reference
    #[arg(short = 'f', long = "flake", global = true)]
    pub flake: Option<String>,

    /// Set child working directory
    #[arg(short = 'C', long = "cwd", global = true, value_name = "PATH")]
    pub cwd: Option<String>,

    /// Run child from flake root
    #[arg(long = "root", global = true)]
    pub root: bool,

    /// Print plan without execution
    #[arg(long = "dry-run", global = true)]
    pub dry_run: bool,

    /// Emit JSON for data-returning commands
    #[arg(long = "json", global = true)]
    pub json: bool,

    /// Override Nix executable
    #[arg(long = "nix", global = true, value_name = "PATH")]
    pub nix: Option<String>,

    /// Open interactive app/task selector
    #[arg(short = 's', long = "select", global = true)]
    pub select: bool,

    /// Ignore nxr discovery cache
    #[arg(long = "refresh-discovery", global = true)]
    pub refresh_discovery: bool,

    /// Forward `--offline` to Nix when supported
    #[arg(long = "offline", global = true)]
    pub offline: bool,

    /// Forward `--accept-flake-config` to Nix when supported
    #[arg(long = "accept-flake-config", global = true)]
    pub accept_flake_config: bool,

    /// Forward `--option KEY VAL` to Nix (repeatable; `KEY=VAL`)
    #[arg(long = "nix-option", global = true, value_name = "KEY=VAL")]
    pub nix_option: Vec<String>,

    /// Forward arbitrary Nix argv fragments (repeatable)
    #[arg(long = "nix-arg", global = true, value_name = "ARG")]
    pub nix_arg: Vec<String>,

    /// Execute through a named `devShell` (`nix develop <flake>#<name> -c <nix> run …`)
    #[arg(long = "shell", global = true, value_name = "NAME")]
    pub dev_shell: Option<String>,

    /// When to wrap in `--shell` (`smart` skips when `NXR_DEV_SHELL` matches)
    #[arg(
        long = "shell-mode",
        global = true,
        value_enum,
        default_value_t = ShellMode::Smart,
        value_name = "MODE"
    )]
    pub shell_mode: ShellMode,

    /// Run with reduced inherited environment
    #[arg(long = "clean-env", global = true)]
    pub clean_env: bool,

    /// Preserve variable in clean mode (repeatable)
    #[arg(long = "keep-env", global = true, value_name = "NAME")]
    pub keep_env: Vec<String>,

    /// Set or replace a variable (`KEY=VALUE`, repeatable)
    #[arg(long = "set-env", global = true, value_name = "KEY=VALUE")]
    pub set_env: Vec<String>,

    /// Remove a variable (repeatable)
    #[arg(long = "unset-env", global = true, value_name = "NAME")]
    pub unset_env: Vec<String>,

    /// Named execution context for script/task runs (schema v2)
    #[arg(long = "context", global = true, value_name = "NAME")]
    pub execution_context: Option<String>,

    /// Suppress non-error nxr messages
    #[arg(short = 'q', long = "quiet", global = true, action = ArgAction::Count)]
    pub quiet: u8,

    /// Increase runner diagnostics
    #[arg(short = 'v', long = "verbose", global = true, action = ArgAction::Count)]
    pub verbose: u8,

    /// Disable decorative terminal output
    #[arg(long = "plain", global = true)]
    pub plain: bool,

    /// Disable runner color
    #[arg(long = "no-color", global = true)]
    pub no_color: bool,

    /// When to colorize runner output
    #[arg(
        long = "color",
        global = true,
        value_name = "WHEN",
        default_value = "auto"
    )]
    pub color: ColorWhen,

    /// Format for runner diagnostics on stderr
    #[arg(
        long = "log-format",
        global = true,
        value_name = "FORMAT",
        default_value = "human"
    )]
    pub log_format: LogFormat,

    /// Multiplexed task stdout/stderr mode (parallel runs; default: unlabeled)
    #[arg(long = "output", global = true, value_enum, value_name = "MODE")]
    pub output: Option<TaskOutputMode>,

    /// Emit machine-readable task execution events
    #[arg(long = "events", global = true, value_enum, value_name = "FORMAT")]
    pub events: Option<EventsFormat>,

    /// Tee per-node stdout/stderr into PATH (`<node>.stdout` / `<node>.stderr`)
    #[arg(long = "log-dir", global = true, value_name = "PATH")]
    pub log_dir: Option<PathBuf>,

    /// Opt-in post-run report writers (`junit=PATH`, `sarif=PATH`, …)
    #[arg(long = "report", global = true, value_name = "KIND=PATH")]
    pub report: Vec<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

/// `nxr inspect` sub-targets.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum InspectSubcommand {
    /// Inspect a single app
    App {
        /// App name
        name: String,
    },
    /// Inspect a single task
    Task {
        /// Task name
        name: String,
    },
    /// Inspect a flake configuration (`nixosConfigurations`, `darwinConfigurations`, `homeConfigurations`)
    Configuration {
        /// Configuration name
        name: String,
    },
    /// Inspect a custom inventory role entry
    Inventory {
        /// Inventory role (flake output table name)
        role: String,
        /// Leaf entry name within the role
        name: String,
    },
}

/// `nxr op` sub-targets.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum OpCommand {
    /// Find operations whose name, description, alias, or id contains this text
    Search {
        /// Text matched against the declaration
        query: String,
    },
    /// Show one operation
    Describe {
        /// Portable operation id
        id: String,
    },
    /// Show the work one operation would perform
    Plan {
        /// Portable operation id
        id: String,
    },
    /// Discover typed inputs without starting the operation
    Inputs { id: String },
    /// Resolve typed inputs and create a resumable interaction
    Resolve {
        id: String,
        #[arg(long = "inputs", value_name = "PATH")]
        inputs: Option<PathBuf>,
        #[arg(long = "set", value_name = "NODE.PARAMETER=VALUE")]
        sets: Vec<String>,
    },
}

/// `nxr env` sub-targets.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum EnvCommand {
    /// Compare the planned environment with the ambient PATH
    Explain {
        /// Portable operation id
        id: String,
    },
}

/// `nxr explain` sub-targets.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum ExplainSubcommand {
    /// Explain a single app
    App {
        /// App name
        name: String,
        /// Arguments included in the explanation (pass after `--`)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Explain a single task
    Task {
        /// Task name
        name: String,
        /// Arguments forwarded to the root task app only
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

/// `nxr doctor` sub-targets.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum DoctorSubcommand {
    /// Determinate Nix distribution and integration diagnostics
    Determinate {
        /// Include extended builder hints from nixd status
        #[arg(long = "all")]
        all: bool,
        /// Bypass the capability cache when probing Nix
        #[arg(long = "refresh")]
        refresh: bool,
    },
    /// Direnv, `.envrc`, and nxr shell-integration diagnostics (informational)
    Env,
    /// Nix substituters, trusted keys, and nxr discovery/capability cache diagnostics
    Cache,
    /// Remote builders and Determinate nixd diagnostics (read-only)
    Builders,
}

/// `nxr build` sub-targets.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum BuildSubcommand {
    /// Build a flake configuration (no switch/activate)
    Configuration {
        /// Configuration name
        name: String,
    },
}

/// `nxr catalog` sub-targets. Retention runs only from this command.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum CatalogSubcommand {
    /// Expire unpinned catalog records down to an explicit quota.
    Retain {
        /// Print pins, quarantine, and the records that would expire.
        #[arg(long = "dry-run")]
        dry_run: bool,
        /// Maximum unpinned records to keep. Required so a task run cannot imply a quota.
        #[arg(long = "quota", value_name = "COUNT")]
        quota: usize,
        /// Catalog directory. Defaults to the nxr artifact cache.
        #[arg(long = "catalog", value_name = "PATH")]
        catalog: Option<PathBuf>,
    },
}

/// `nxr session` starts, inspects, and cancels a local process.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum SessionSubcommand {
    /// Launch a command and store the run. A `--remote` host marks a submit.
    Start {
        /// Label stored with the run.
        label: String,
        /// Host name recorded for a remote submit. The command is still local.
        #[arg(long = "remote", value_name = "HOST")]
        remote: Option<String>,
        /// Attempt id stored for a remote submit. Cancel calls the execution transport with this id.
        #[arg(long = "attempt", value_name = "ID")]
        attempt_id: Option<String>,
        /// CPU tokens this run reserves on this machine.
        #[arg(long = "cpu", default_value_t = 0)]
        cpu: u32,
        /// Memory, in MiB, this run reserves on this machine.
        #[arg(long = "memory-mib", default_value_t = 0)]
        memory_mib: u64,
        /// Command to run. This is the submit client when `--remote` is set.
        #[arg(value_name = "ARG", trailing_var_arg = true, num_args = 0..)]
        exec: Vec<String>,
    },
    /// Print stored runs.
    List,
    /// Print events after a cursor.
    Events {
        /// Run id.
        run: String,
        /// Skip events at or before this cursor.
        #[arg(long = "after", default_value_t = 0)]
        after: u64,
    },
    /// Print the run status and artifact references.
    Inspect {
        /// Run id.
        run: String,
    },
    /// Stop the run's process and record the cancellation.
    Cancel {
        /// Run id.
        run: String,
    },
}

/// Answer and resume durable typed input sessions in the selected workspace.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum InteractionCommand {
    /// Inspect outstanding inputs and session state
    Inspect { session: String },
    /// Answer one request using a JSON value or reference envelope
    Answer {
        session: String,
        #[arg(long)]
        request: String,
        #[arg(long)]
        revision: u64,
        #[arg(
            long,
            conflicts_with = "value_file",
            required_unless_present = "value_file"
        )]
        value: Option<String>,
        #[arg(
            long = "value-file",
            conflicts_with = "value",
            required_unless_present = "value"
        )]
        value_file: Option<PathBuf>,
        #[arg(long = "observation-digest")]
        observation_digest: Option<String>,
    },
    /// Interactively answer outstanding requests (TTY only; never prompts in CI)
    Prompt {
        session: String,
        /// Expected revision; omit to use the current session revision
        #[arg(long)]
        revision: Option<u64>,
    },
    /// List pending sessions, or resume one without starting a second run
    Inbox {
        /// Resume this session after listing identity (uses current revision when omitted)
        #[arg(long)]
        resume: Option<String>,
        /// Expected revision for `--resume`
        #[arg(long, requires = "resume")]
        revision: Option<u64>,
    },
    /// Validate the frozen source and start the existing supervisor once
    Resume {
        session: String,
        #[arg(long)]
        revision: u64,
    },
    /// Cancel input collection or request cancellation of its supervisor run
    Cancel {
        session: String,
        #[arg(long)]
        revision: u64,
    },
}

/// Top-level commands. Bare `nxr` defaults to listing apps.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum Command {
    /// List available flake apps (and tasks), or a specific output kind
    List {
        /// Catalog (`apps`, `tasks`, …) or selector (`category:<name>`, `changed`)
        #[arg(value_name = "KIND_OR_SELECTOR")]
        filter: Option<String>,
        /// Include only apps/tasks in this category
        #[arg(long = "category", value_name = "NAME")]
        category: Option<String>,
        /// Include only apps/tasks in this project namespace (`nxr.projects.json`)
        #[arg(long = "namespace", value_name = "NAME")]
        namespace: Option<String>,
        /// Collect changed paths from `git diff --name-only <base>...HEAD` (`changed` selector)
        #[arg(long = "base", value_name = "REF", conflicts_with = "all_changes")]
        base: Option<String>,
        /// Include unstaged, staged, and untracked working-tree paths (`changed` selector)
        #[arg(long = "working-tree", conflicts_with = "all_changes")]
        working_tree: bool,
        /// Union of `--base <ref>` range and `--working-tree` (`changed` selector)
        #[arg(
            long = "all-changes",
            value_name = "REF",
            conflicts_with_all = ["base", "working_tree"]
        )]
        all_changes: Option<String>,
        /// Explicit repository-relative changed paths (`changed` selector)
        #[arg(long = "path", value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Run a flake app
    Run {
        /// App name
        app: String,
        /// Watch flake root and rerun on changes
        #[arg(long = "watch")]
        watch: bool,
        /// Debounce window in milliseconds (`--watch` only)
        #[arg(long = "debounce", requires = "watch")]
        debounce: Option<u64>,
        /// Arguments forwarded to the app (one leading `--` is stripped)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Run a local workspace script (path or `.nxr/scripts/<name>`)
    Script {
        /// List convention scripts under `.nxr/scripts`
        #[arg(long = "list", conflicts_with = "path_or_name")]
        list: bool,
        /// Script path (`./scripts/foo.sh`) or convention name (`deploy`)
        #[arg(value_name = "PATH_OR_NAME", required_unless_present = "list")]
        path_or_name: Option<String>,
        /// Arguments forwarded to the script (one leading `--` is stripped)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Build a flake package (`nix build`)
    Build {
        #[command(subcommand)]
        target: Option<BuildSubcommand>,
        /// Package leaf name or explicit installable (`.#attr` or `flake#attr`)
        #[arg(value_name = "INSTALLABLE")]
        installable: Option<String>,
        /// Build a flake attribute path (for example `nixosConfigurations.dev.config.system.build.vm`)
        #[arg(long = "attr", value_name = "ATTR", conflicts_with = "installable")]
        attr: Option<String>,
    },
    /// Build a flake check, or run `nix flake check` when omitted
    Check {
        /// Check name (`checks.<system>.<name>`); all checks when omitted
        name: Option<String>,
    },
    /// Enter a development shell (`nix develop`)
    Shell {
        /// Shell name (`devShells.<system>.<name>`); default shell when omitted
        name: Option<String>,
    },
    /// Show execution plan
    Plan {
        /// App or task name (apps win when both exist); optional with `--affected`
        #[arg(required_unless_present = "affected")]
        app: Option<String>,
        /// Plan the union DAG of affected tasks (requires a path source)
        #[arg(long = "affected")]
        affected: bool,
        /// Collect changed paths from `git diff --name-only <base>...HEAD`
        #[arg(long = "base", value_name = "REF", conflicts_with = "all_changes")]
        base: Option<String>,
        /// Include unstaged, staged, and untracked working-tree paths
        #[arg(long = "working-tree", conflicts_with = "all_changes")]
        working_tree: bool,
        /// Union of `--base <ref>` range and `--working-tree`
        #[arg(
            long = "all-changes",
            value_name = "REF",
            conflicts_with_all = ["base", "working_tree"]
        )]
        all_changes: Option<String>,
        /// Include unknown tasks in the affected set (default unless `--no-strict`)
        #[arg(long = "strict", action = ArgAction::SetTrue, requires = "affected")]
        strict: bool,
        /// Omit unknown tasks from the affected set
        #[arg(
            long = "no-strict",
            action = ArgAction::SetTrue,
            requires = "affected",
            conflicts_with = "strict"
        )]
        no_strict: bool,
        /// Explicit repository-relative changed paths (with `--affected` or `changed`)
        #[arg(long = "path", value_name = "PATH")]
        paths: Vec<String>,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Open interactive app/task selector
    Select {
        /// Case-insensitive substring filter applied before the picker
        #[arg(long = "filter", value_name = "TEXT")]
        filter: Option<String>,
    },
    /// Diagnose environment and flake configuration
    Doctor {
        #[command(subcommand)]
        target: Option<DoctorSubcommand>,
        /// Run clean-environment diagnostics (may dry-run plan only)
        #[arg(long = "clean-env")]
        clean_env: bool,
        /// Emit extra non-destructive findings (descriptions, naming, cache)
        #[arg(long = "all")]
        all: bool,
        /// Optional app name to validate (default doctor form only)
        app: Option<String>,
    },
    /// Explain resolution and invocation for an app or task
    Explain {
        /// App or task name (apps win when both exist)
        #[arg(value_name = "NAME")]
        name: Option<String>,
        #[command(subcommand)]
        target: Option<ExplainSubcommand>,
        /// Arguments included in the explanation (default form only)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Generate shell completion script
    Completion {
        /// Target shell
        shell: Shell,
    },
    /// Hidden dynamic completion protocol for shell integrations
    #[command(name = "__complete", hide = true)]
    Complete {
        /// Completion target
        target: CompleteTarget,
        /// Task name for `task-parameters` / `task-parameter-values`
        #[arg(value_name = "TASK")]
        task: Option<String>,
        /// Parameter name for `task-parameter-values`
        #[arg(value_name = "PARAMETER")]
        parameter: Option<String>,
    },
    /// Discover a declared operation
    Op {
        /// SourceSet v2 document for multi-checkout discovery
        #[arg(long = "source-set", value_name = "FILE")]
        source_set: Option<std::path::PathBuf>,
        /// Locator JSON mapping primary and sibling logical paths to local checkouts
        #[arg(long = "source-locator", value_name = "JSON")]
        source_locator: Option<String>,
        #[command(subcommand)]
        command: OpCommand,
    },
    /// Explain the environment a declared operation would use
    Env {
        #[command(subcommand)]
        command: EnvCommand,
    },
    /// Serve the local operation catalog over stdio MCP
    Mcp,
    /// Hidden man-page generator for packaging
    #[command(name = "__manpage", hide = true)]
    Manpage,
    /// Inspect flake metadata
    Inspect {
        /// Include only apps/tasks in this category (overview only)
        #[arg(long = "category", value_name = "NAME")]
        category: Option<String>,
        /// Include only apps/tasks in this project namespace (`nxr.projects.json`)
        #[arg(long = "namespace", value_name = "NAME")]
        namespace: Option<String>,
        #[command(subcommand)]
        target: Option<InspectSubcommand>,
    },
    /// Run a V2 task
    Task {
        /// Maximum parallel task nodes
        #[arg(short = 'j', long = "jobs", default_value_t = 1, value_name = "N")]
        jobs: usize,
        /// Continue independent work after a failure (default: fail-fast)
        #[arg(long = "keep-going")]
        keep_going: bool,
        /// `local` runs the task here. `remote` submits one task through `nixplane execution`.
        #[arg(long, value_parser = ["local", "remote"], default_value = "local")]
        execution: String,
        /// Watch flake root and rerun on changes
        #[arg(long = "watch", conflicts_with = "affected")]
        watch: bool,
        /// Debounce window in milliseconds (`--watch` only)
        #[arg(long = "debounce", requires = "watch")]
        debounce: Option<u64>,
        /// Run the union DAG of affected tasks (requires a path source)
        #[arg(long = "affected")]
        affected: bool,
        /// Collect changed paths from `git diff --name-only <base>...HEAD`
        #[arg(long = "base", value_name = "REF", conflicts_with = "all_changes")]
        base: Option<String>,
        /// Include unstaged, staged, and untracked working-tree paths
        #[arg(long = "working-tree", conflicts_with = "all_changes")]
        working_tree: bool,
        /// Union of `--base <ref>` range and `--working-tree`
        #[arg(
            long = "all-changes",
            value_name = "REF",
            conflicts_with_all = ["base", "working_tree"]
        )]
        all_changes: Option<String>,
        /// Include unknown tasks in the affected set (default unless `--no-strict`)
        #[arg(long = "strict", action = ArgAction::SetTrue, requires = "affected")]
        strict: bool,
        /// Omit unknown tasks from the affected set
        #[arg(
            long = "no-strict",
            action = ArgAction::SetTrue,
            requires = "affected",
            conflicts_with = "strict"
        )]
        no_strict: bool,
        /// Explicit repository-relative changed paths (with `--affected` or `changed`)
        #[arg(long = "path", value_name = "PATH")]
        paths: Vec<String>,
        /// Task names (union DAG; shared dependencies run once). Optional with `--affected` / `changed`.
        #[arg(required_unless_present = "affected")]
        tasks: Vec<String>,
        /// Write JUnit XML to PATH after the run
        #[arg(long = "junit", value_name = "PATH")]
        junit: Option<String>,
        /// Write SARIF 2.1.0 to PATH after the run
        #[arg(long = "sarif", value_name = "PATH")]
        sarif: Option<String>,
        /// Write coverage JSON stub to PATH after the run
        #[arg(long = "coverage", value_name = "PATH")]
        coverage: Option<String>,
        /// Write benchmark JSON stub to PATH after the run
        #[arg(long = "benchmark", value_name = "PATH")]
        benchmark: Option<String>,
        /// Read node-scoped typed values from an nxr-input-values-v1 document
        #[arg(long = "inputs", value_name = "FILE")]
        inputs: Option<std::path::PathBuf>,
        /// Request terminal input collection (requires stdin and stderr TTYs)
        #[arg(long = "interactive", conflicts_with = "non_interactive")]
        interactive: bool,
        /// Never prompt for missing task inputs
        #[arg(long = "non-interactive", conflicts_with = "interactive")]
        non_interactive: bool,
        /// Set a typed task parameter (`NAME=VALUE`, repeatable; fail-closed when required)
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// Arguments forwarded to each root task's app only (MVP)
        #[arg(last = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Watch and rerun on filesystem changes
    Watch {
        /// App or task name (`app:` / `task:` disambiguate; otherwise task wins)
        name: String,
        /// Debounce window in milliseconds
        #[arg(long = "debounce", default_value_t = crate::commands::watch::DEFAULT_DEBOUNCE_MS)]
        debounce: u64,
        /// Only restart when a changed path matches this glob (repeatable)
        #[arg(long = "include", value_name = "GLOB")]
        include: Vec<String>,
        /// Ignore changes under this glob (repeatable; built-in ignores still apply)
        #[arg(long = "exclude", value_name = "GLOB")]
        exclude: Vec<String>,
        /// Clear the terminal before each new generation
        #[arg(long = "clear")]
        clear: bool,
        /// Arguments forwarded to the app (or root task app)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Show task graph
    Graph {
        /// Task name
        task: String,
        /// Output format
        #[arg(long = "format", value_enum, default_value = "text")]
        format: GraphFormat,
    },
    /// Manage nxr discovery cache
    Cache {
        #[command(subcommand)]
        action: CacheSubcommand,
    },
    /// Optional local cache/coordination daemon (`nxrd`)
    Daemon {
        #[command(subcommand)]
        action: DaemonSubcommand,
    },
    /// Show recent run summaries persisted under XDG state
    History {
        #[command(subcommand)]
        action: Option<HistorySubcommand>,
    },
    /// Expire catalog records only when an operator passes an explicit quota.
    Catalog {
        #[command(subcommand)]
        action: CatalogSubcommand,
    },
    /// Start, list, inspect, and cancel local runs.
    Session {
        #[command(subcommand)]
        action: SessionSubcommand,
    },
    /// Inspect durable run evidence
    Runs {
        #[command(subcommand)]
        action: crate::commands::runs::RunsCommand,
    },
    /// Inspect, answer, prompt, inbox, resume, or cancel typed input collection
    Interaction {
        #[command(subcommand)]
        action: InteractionCommand,
    },
    /// Reopen the TUI watch for a recorded run
    Attach {
        /// Run id (omit for most recent attachable run)
        #[arg(value_name = "RUN")]
        run: Option<String>,
    },
    /// Browse apps, tasks, and workspace scripts; Enter runs the selection
    Ui,
    /// Report apps and tasks likely affected by changed paths
    Affected {
        /// Collect changed paths from `git diff --name-only <base>...HEAD`
        #[arg(long = "base", value_name = "REF", conflicts_with = "all_changes")]
        base: Option<String>,
        /// Collect unstaged, staged, and untracked working-tree paths
        #[arg(long = "working-tree", conflicts_with = "all_changes")]
        working_tree: bool,
        /// Union of `--base <ref>` range and `--working-tree`
        #[arg(
            long = "all-changes",
            value_name = "REF",
            conflicts_with_all = ["base", "working_tree"]
        )]
        all_changes: Option<String>,
        /// Include unknown nodes in apps/tasks lists (CI default; on unless `--no-strict`)
        #[arg(long = "strict", action = ArgAction::SetTrue)]
        strict: bool,
        /// Omit unknown nodes from apps/tasks lists (affected only)
        #[arg(long = "no-strict", action = ArgAction::SetTrue, conflicts_with = "strict")]
        no_strict: bool,
        /// Explicit repository-relative changed paths
        #[arg(value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Format Nix sources via `nix fmt` / the flake formatter
    Fmt {
        /// Paths to format (default: selected flake)
        #[arg(value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Generate direnv `.envrc` content (`use flake` / `use flake .#<shell>`)
    Envrc {
        /// Write `<flake-root>/.envrc` (refuses overwrite without `--force`)
        #[arg(long = "write")]
        write: bool,
        /// Overwrite an existing `.envrc` when using `--write`
        #[arg(long = "force", requires = "write")]
        force: bool,
    },
    /// Scaffold a minimal nxr flake from a template
    Init {
        /// Template to scaffold (`rust`, `node`, `mixed`, `monorepo`)
        #[arg(value_name = "TEMPLATE")]
        template: Option<String>,
        /// Template to scaffold (alternative to positional `TEMPLATE`)
        #[arg(long = "template", value_name = "TEMPLATE")]
        template_long: Option<String>,
        /// Target directory (default: invocation CWD)
        #[arg(long = "dir", value_name = "PATH")]
        dir: Option<String>,
        /// Write files without interactive confirmation
        #[arg(long = "yes")]
        yes: bool,
    },
    /// Suggest nxr Nix from Justfile or mise.toml (never executes recipes)
    Migrate {
        #[command(subcommand)]
        source: MigrateSubcommand,
    },
    /// Named execution contexts (list, inspect, run)
    Context {
        #[command(subcommand)]
        action: ContextSubcommand,
    },
    /// Ergonomic dev-shell prefix: `nxr in <shell> <app|task|…>` (alias of `--shell`)
    In {
        /// Development shell name
        shell: String,
        /// Subcommand (`run`, `plan`, `task`, `watch`, `explain`) or app name
        verb: String,
        /// Arguments forwarded to the target
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        rest: Vec<String>,
    },
    /// CI planning helpers
    Ci {
        #[command(subcommand)]
        action: CiSubcommand,
    },
    /// Manage project trust for secret-bearing and confirmation-gated tasks
    Trust {
        #[command(subcommand)]
        action: TrustSubcommand,
    },
    /// List schema-described flake inventory outputs
    Inventory {
        /// Filter to one inventory role (flake output table)
        #[arg(long = "role", value_name = "ROLE")]
        role: Option<String>,
    },
    /// Start long-running process nodes
    Up {
        /// Process names (all when omitted)
        #[arg(value_name = "NAME")]
        names: Vec<String>,
    },
    /// Show supervised process status
    Status,
    /// Tail logs for a supervised process
    Logs {
        /// Process name
        name: String,
        /// Follow log output
        #[arg(long = "follow")]
        follow: bool,
    },
    /// Plan and run an optional `.nxr/workflows.toml` graph
    Workflow {
        #[command(subcommand)]
        action: WorkflowSubcommand,
    },
    /// Stop supervised process nodes
    Down {
        /// Process names (all running when omitted)
        #[arg(value_name = "NAME")]
        names: Vec<String>,
    },
    /// Bare `nxr <app> [args…]` form (reserved names win first)
    #[command(external_subcommand)]
    External(Vec<String>),
}

/// `nxr workflow` subcommands.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum WorkflowSubcommand {
    /// List tasks in `.nxr/workflows.toml`
    List,
    /// Print the execution plan for one task, or the whole graph when omitted
    Plan {
        /// Task name. Omit to plan every task.
        name: Option<String>,
    },
    /// Print the execution-spec-v2 envelope for one task
    Spec {
        /// Task name
        name: String,
        /// Also write the SourceSet JSON used for that envelope
        #[arg(long = "source-set-out", value_name = "PATH")]
        source_set_out: Option<std::path::PathBuf>,
    },
    /// Run one workflow task and its dependencies
    Run {
        /// Task name
        name: String,
        /// Maximum parallel task nodes. Independent leaves in one wave share these slots.
        #[arg(short = 'j', long = "jobs", default_value_t = 4, value_name = "N")]
        jobs: usize,
        /// Continue independent work after a failure
        #[arg(long = "keep-going")]
        keep_going: bool,
        /// `local` runs on this host. `remote` submits through `nixplane execution`.
        #[arg(long, default_value = "local", value_parser = ["local", "remote"])]
        execution: String,
    },
    /// Reattach to a native build that is already on the Hub.
    Attach {
        /// Hub job id.
        #[arg(long)]
        job_id: String,
        /// Return events after this sequence.
        #[arg(long, default_value_t = 0)]
        after_sequence: u64,
    },
}

/// `nxr context` subcommands.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum ContextSubcommand {
    /// List defined execution contexts
    List,
    /// Inspect a single context (names and refs only)
    Inspect {
        /// Context name
        name: String,
    },
    /// Run a task under a named context
    Run {
        /// Context name
        context: String,
        /// `task <name>`, or shorthand `<task-name>`, plus forwarded args
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
}

/// `nxr ci` subcommands.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum CiSubcommand {
    /// Export a provider-neutral CI execution plan
    Plan {
        /// Optional task roots (default: `ci` task or sink tasks)
        #[arg(value_name = "TASK")]
        roots: Vec<String>,
        /// Collect changed paths from `git diff --name-only <base>...HEAD`
        #[arg(long = "base", value_name = "REF", conflicts_with = "all_changes")]
        base: Option<String>,
        /// Include unstaged, staged, and untracked working-tree paths
        #[arg(long = "working-tree", conflicts_with = "all_changes")]
        working_tree: bool,
        /// Union of `--base <ref>` range and `--working-tree`
        #[arg(
            long = "all-changes",
            value_name = "REF",
            conflicts_with_all = ["base", "working_tree"]
        )]
        all_changes: Option<String>,
        /// Include unknown tasks in the affected set (default unless `--no-strict`)
        #[arg(long = "strict", action = ArgAction::SetTrue)]
        strict: bool,
        /// Omit unknown tasks from the affected set
        #[arg(long = "no-strict", action = ArgAction::SetTrue, conflicts_with = "strict")]
        no_strict: bool,
        /// Explicit repository-relative changed paths
        #[arg(long = "path", value_name = "PATH")]
        paths: Vec<String>,
    },
}

/// `nxr migrate` subcommands.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum MigrateSubcommand {
    /// Suggest nxr Nix from a Justfile
    Justfile {
        /// Justfile path (default: `Justfile` or `justfile` in the invocation CWD)
        #[arg(value_name = "PATH")]
        path: Option<String>,
        /// Write output to a file instead of stdout
        #[arg(long = "write", value_name = "PATH")]
        write: Option<String>,
        /// Emit file-backed `nxr.apps` (`file = …`) instead of inline `script`
        #[arg(long = "file-backed")]
        file_backed: bool,
        /// Also write `.nxr/scripts/<name>.sh` files (to CWD or `--write` parent)
        #[arg(long = "scripts")]
        scripts: bool,
    },
    /// Suggest nxr Nix from mise.toml
    Mise {
        /// mise.toml path (default: `mise.toml` in the invocation CWD)
        #[arg(value_name = "PATH")]
        path: Option<String>,
        /// Write output to a file instead of stdout
        #[arg(long = "write", value_name = "PATH")]
        write: Option<String>,
        /// Emit file-backed `nxr.apps` (`file = …`) instead of inline `script`
        #[arg(long = "file-backed")]
        file_backed: bool,
        /// Also write `.nxr/scripts/<name>.sh` files (to CWD or `--write` parent)
        #[arg(long = "scripts")]
        scripts: bool,
    },
}

/// `nxr cache` subcommands.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum CacheSubcommand {
    /// Remove discovery, capability, workspace CAS, plan, and dev-environment entries
    Clear,
    /// Show cache locations, sizes, ages, and nxrd warm layers
    Status,
    /// Prune TTL-expired discovery, prepared-plan, and dev-environment disk entries
    Gc,
    /// Drop warm discovery, prepared-plan, or dev-environment cache entries
    Invalidate {
        #[command(subcommand)]
        target: CacheInvalidateTarget,
    },
    /// Explain discovery cache and/or workspace CAS for a task
    Explain {
        /// Task name for workspace CAS explain (omit for discovery-only explain)
        #[arg(value_name = "TASK")]
        task: Option<String>,
        /// Treat discovery cache as task-inclusive (require cached tasks document)
        #[arg(long = "tasks")]
        tasks: bool,
    },
    /// Explain Nix source fingerprint selection
    Fingerprint {
        #[command(subcommand)]
        action: FingerprintSubcommand,
    },
}

/// `nxr cache fingerprint` subcommands.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum FingerprintSubcommand {
    /// Explain Git-index eligibility and the compatibility walk
    Explain,
}

/// Targets for `nxr cache invalidate`.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum CacheInvalidateTarget {
    /// Discovery cache (disk file stem and/or nxrd key)
    Discovery {
        /// Remove a single on-disk cache file stem (without `.json`)
        #[arg(long = "file-stem", value_name = "STEM")]
        file_stem: Option<String>,
        /// Remove a single nxrd discovery key (daemon only)
        #[arg(long = "key", value_name = "KEY")]
        key: Option<String>,
    },
    /// Prepared-plan cache
    Plan {
        /// Remove a single cache entry by key digest (omit to clear all)
        #[arg(long = "key-digest", value_name = "DIGEST")]
        key_digest: Option<String>,
    },
    /// Dev-environment snapshot cache
    DevEnv {
        /// Remove a single cache entry by key digest (omit to clear all)
        #[arg(long = "key-digest", value_name = "DIGEST")]
        key_digest: Option<String>,
    },
}

/// `nxr daemon` subcommands.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum DaemonSubcommand {
    /// Start the local cache daemon (background unless `--foreground`)
    Start {
        /// Run in the foreground (used by background spawn and tests)
        #[arg(long = "foreground")]
        foreground: bool,
        /// Override Unix socket path (`NXR_DAEMON_SOCKET`)
        #[arg(long = "socket", value_name = "PATH")]
        socket: Option<String>,
    },
    /// Stop the local cache daemon
    Stop {
        /// Override Unix socket path
        #[arg(long = "socket", value_name = "PATH")]
        socket: Option<String>,
    },
    /// Show whether the local cache daemon is running
    Status {
        /// Override Unix socket path
        #[arg(long = "socket", value_name = "PATH")]
        socket: Option<String>,
    },
}

/// `nxr history` subcommands.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum HistorySubcommand {
    /// List recent run summaries (default)
    List,
    /// Remove all persisted run summaries
    Clear,
}

/// `nxr trust` subcommands.
#[derive(Clone, Debug, Eq, PartialEq, Subcommand)]
pub enum TrustSubcommand {
    /// Show whether the selected project is trusted
    Status,
    /// Persist trust for the selected project
    Add,
    /// Record the current execution-policy digest for the selected project
    ApprovePolicy,
    /// Remove persisted trust for the selected project
    Revoke,
}
