# Declaring and discovering tasks

Tasks are optional, versioned orchestration metadata. They coordinate flake apps;
they do not replace them. There is no side-channel `nxr.toml` / YAML task file —
authors declare tasks in the flake, and `nxr` loads them by evaluating a
documented flake attribute.

## Author declaration (`perSystem.nxr.tasks`)

Import `nxr.flakeModules.default` and declare tasks next to apps:

```nix
imports = [ nxr.flakeModules.default ];

perSystem = { ... }: {
  nxr.apps.fmt = {
    description = "Format sources";
    script = ''
      echo fmt
    '';
  };

  nxr.tasks = {
    fmt = {
      description = "Format sources";
      app = "fmt";
    };

    test = {
      description = "Run tests";
      dependsOn = [ "fmt" ];
      app = "test";
    };

    ci = {
      description = "CI gate";
      dependsOn = [ "test" ];
      app = "ci";
      category = "validation";
      aliases = [ "check" ];
    };
  };
};
```

### Task fields (MVP)

| Field | Required | Notes |
|---|---|---|
| `app` | yes | Flake app leaf name (`apps.<system>.<name>`) |
| `description` | no | Short description for listings |
| `dependsOn` | no | List of task names; default `[]` |
| `workingDirectory` | no | `invocation`, `flake-root`, or a flake-root-relative path |
| `hidden` | no | Omit from default listings; default `false` |
| `category` | no | Logical grouping for listings |
| `aliases` | no | Alternate names for explicit task commands (see below); default `[]` |
| `interactive` | no | Exclusive terminal access (`stdin`/TTY inherited; runs alone; no multiplexed `--output`); default `false` |
| `paths` | no | Repository-relative path roots/globs for `nxr affected`; default `[]` (empty → `unknown` classification unless a dependency forces `affected`) |
| `timeout` | no | Wall-clock process timeout (e.g. `10m`, `30s`, `500ms`); exceeded nodes exit with `timed_out` |
| `terminationGracePeriod` | no | Grace after timeout/interrupt before SIGKILL (e.g. `5s`); defaults to the runner grace when unset |

Field names use the camelCase vocabulary (`dependsOn`, `workingDirectory`) that
matches [`schemas/task-v1.schema.json`](../schemas/task-v1.schema.json) and the
Rust `TaskDefinition` type.

### Name resolution

| Invocation | Resolves aliases? |
|---|---|
| `nxr <name>` (bare app run) | **No** — apps only |
| `nxr task`, `nxr graph`, `nxr inspect task`, `nxr watch` | Yes |
| `nxr plan <name>` | Yes when no app matches (apps win first) |

Aliases map to a single canonical task name. Ambiguous aliases (claimed by more
than one task) are rejected.

## Evaluable flake attribute

The module emits a **versioned task document** at:

```text
nxr.<system>
```

Shape (JSON via `nix eval --json`):

```json
{
  "schema_version": 1,
  "tasks": {
    "fmt": { "app": "fmt", "description": "Format sources", "dependsOn": [], "hidden": false },
    "test": { "app": "test", "dependsOn": ["fmt"], "hidden": false },
    "ci": { "app": "ci", "dependsOn": ["test"], "category": "validation", "hidden": false }
  },
  "apps": {
    "ci": { "category": "validation" }
  }
}
```

The optional `apps` map is **listing metadata only** (categories for
`nxr list` / `inspect`). It does not define flake apps; those remain
`apps.<system>.*`. See [MONOREPO_VIEWS.md](MONOREPO_VIEWS.md).

Optional `discoveryInputs` (from `perSystem.nxr.discoveryInputs`) lists
flake-root-relative paths hashed into the discovery cache key. See
[PERFORMANCE.md](PERFORMANCE.md).

### Optional `nxrMetadata.<system>` (accelerator)

The flake-parts module also emits a compact discovery document at
`nxrMetadata.<system>` ([ADR-0166](adr/0166-nxr-metadata-endpoint.md),
[`schemas/nxr-metadata-v1.schema.json`](../schemas/nxr-metadata-v1.schema.json)).
Cold discovery prefers this when present so apps/tasks/inventory load in **one**
`nix eval --json`. Disable emission with `nxr.metadata.enable = false`. The CLI
never requires the output (`NXR_NXR_METADATA=off` skips the preference).

Smoke check:

```bash
nix eval --json ./fixtures/nxr-metadata#nxrMetadata.aarch64-darwin
```

Smoke check against the fixture flake:

```bash
nix eval --json ./fixtures/task-dag#nxr.aarch64-darwin
nix eval --json ./fixtures/task-dag#nxr.x86_64-linux
```

Replace the system string with `builtins.currentSystem` as needed.

## Flake schema export (`exportedSchemas.nxr`)

Schema-aware Nix (Determinate Nix with [flake
schemas](https://manual.determinate.systems/protocols/flake-schemas)) can list
and structurally validate `nxr.<system>` when the flake exports the NXR schema.
The runtime task document remains authoritative: `nix eval .#nxr.<system>` works
on upstream Nix and Lix without flake-schemas.

Importing `nxr.flakeModules.default` exports `exportedSchemas.nxr` by default
(`nxr.schema.enable = true`). When `inputs.flake-schemas` is present, the module
also merges the NXR schema into `flake.schemas` (`nxr.schema.mergeIntoSchemas =
true` by default). Disable either option when you manage schemas manually.

Manual merge pattern for consumers:

```nix
{
  inputs = {
    nxr.url = "github:willmortimer/nxr";
    flake-schemas.url = "https://flakehub.com/f/DeterminateSystems/flake-schemas/0";
  };

  outputs = inputs@{ nxr, flake-schemas, ... }: {
    schemas = flake-schemas.exportedSchemas // nxr.exportedSchemas;
  };
}
```

Schema definition: [`nix/schemas/nxr.nix`](../nix/schemas/nxr.nix). Inventory
checks cover local structural constraints (app reference, dependency names,
working-directory shape, supported `schema_version`); DAG cycle validation stays
in the nxr runner.

### Discovery rules

| Evaluation result | Behavior |
|---|---|
| Attribute missing (flake has no `nxr` output) | Empty task set (OK) |
| Document with `tasks = { }` | Empty task set (OK) |
| Unsupported `schema_version` major | Typed schema error |
| Other Nix evaluation failures | Mapped like other Nix adapter errors |

## Multi-root union

Pass multiple task names to build the union of their dependency subgraphs.
Shared ancestors execute once:

```bash
nxr task lint unit integration -j 8
# shared deps deduped; ready siblings may run concurrently when -j allows
```

The execution plan records every requested root in `roots` (additive); `root`
remains the first requested name for backward compatibility.

## Affected execution

`nxr task --affected` and `nxr plan --affected` reuse `nxr affected` analysis
(path sources, strict/`--no-strict`). Prefer `--path PATH` (repeatable) on these
commands so positional tokens stay task names.

```bash
nxr task --affected --path shared/lib.txt
nxr task web-test api-test --affected --base origin/main --no-strict
nxr plan --affected --working-tree --json
```

Without task names, every affected task becomes a multi-root union. With names,
only the intersection runs (unaffected names are skipped). An empty set exits 0
without scheduling. Conflicts with `task --watch`.

## Argument forwarding (V2 freeze)

Trailing CLI arguments after the task name(s) are forwarded to each **root
task’s app only**. Every dependency node receives an empty argument list.

```bash
nxr task ci -- --flag
# fmt → test → ci; only the `ci` app sees `--flag`
```

This is the frozen V2 policy (`argument_forwarding: "root"` on the execution
plan envelope). Richer per-node forwarding is deferred; there is no interactive
`--stdin <task>` picker.

## Stdin ownership

| Mode | Stdin |
|---|---|
| Serial interactive (`-j 1`, no `--output` / `--events`) | Inherited by the running child |
| Parallel (`-j > 1`) or multiplex (`--output` / `--events`) | Null/closed for **all** supervised children |

Parallel and labeled/events paths must not inherit caller stdin into multiple
children — ownership is deterministic (closed).

## Interactive tasks

Set `interactive = true` on tasks that need the caller's terminal (debuggers,
prompts, TUIs). Interactive nodes:

| Property | Behavior |
|---|---|
| Stdin / TTY | Inherited for the interactive node |
| Concurrency | Run exclusively — no concurrent peers while in flight |
| `--output` | Multiplexed modes (`live`, `grouped`, `failures`) are rejected |
| `--events` | Rejected when any interactive node is in the plan |

Non-interactive siblings may still run in parallel (`-j > 1`) when ready, but
an interactive node starts only when no other node is in flight. `nxr plan`
lists interactive nodes under `interactive_exclusivity`.

```nix
nxr.tasks = {
  debug = {
    app = "debug";
    interactive = true;
  };
};
```

## Working directory

Task nodes resolve a per-node execution directory before the scheduler starts.
Precedence:

1. CLI `--root` or `--cwd` / `-C` (applies to every node in the run)
2. Task `workingDirectory` metadata
3. Caller invocation directory (default)

Accepted `workingDirectory` values:

| Value | Resolved directory |
|---|---|
| `invocation` | Caller invocation directory |
| `flake-root` | Discovered flake root (local flake required) |
| Relative path (for example `crates/api`) | Joined under the flake root |

Absolute paths and parent traversal (`..`) in task metadata are rejected at
validation time. Relative paths are resolved against the flake root, not the
invocation directory, and must stay within the flake root after resolution.

Fixture: [`fixtures/task-working-directory/`](../fixtures/task-working-directory/).

## Schema freeze (V2.0)

The task document (`schema_version: 1`), execution-plan envelope, and
execution-event vocabulary are **frozen** for the V2.0 release:

| Artifact | Location | Notes |
|---|---|---|
| Task document | [`schemas/task-v1.schema.json`](../schemas/task-v1.schema.json) | Emitted at `nxr.<system>`; unsupported majors rejected |
| Execution plan | [`schemas/execution-plan-v1.schema.json`](../schemas/execution-plan-v1.schema.json) | Built for `nxr plan <task>` and the task scheduler |
| Events | [`schemas/events-v1.schema.json`](../schemas/events-v1.schema.json) | Matches Rust `Event` in `nxr-task` (`type`-tagged JSON) |

Additive optional **listing** fields may appear within major version 1. Breaking
changes require a new major `schema_version`. See [COMPATIBILITY.md](COMPATIBILITY.md).

### Schema v2 (partial — parse and module authoring)

Do **not** add execution-affecting fields (`context`, `shell` on tasks, secrets,
inputs/outputs, cache, resources, parameters, dependency states, confirmation) to schema v1.
Unknown fields are currently ignored; an older runner would silently drop security
policy.

Schema v2 is documented at [`schemas/task-v2.schema.json`](../schemas/task-v2.schema.json).
`crates/nxr-task` accepts `schema_version: 2` with strict rejection of unknown
fields. The flake-parts module auto-emits `schema_version: 2` when contexts or
task `shell` / `context` / `parameters` fields are present (override with
`perSystem.nxr.schemaVersion`). Named **contexts** can be authored via flake-parts
(`perSystem.nxr.contexts.<name>` in `nix/modules/contexts.nix`) and are emitted on
`nxr.<system>.contexts`. Runtime **env-provider** secret delivery (`delivery =
"env"`) and clean/inherit environment application for task nodes are implemented
(H3); `file` / `stdin`, Home Manager bindings, and full inherit-mode env policy
remain later work (see [EXECUTION_CONTEXT.md](EXECUTION_CONTEXT.md)). User
secret bindings (`secret-bindings.toml`) may resolve a context secret through
the optional `kage` CLI (`provider = "kage"`); the task document only ever names
the logical ref. Typed
`parameters` resolve at spawn into `NXR_PARAM_<NAME>` environment variables;
plans and events list parameter names only (no values). CLI `--set name=value`
overrides env/defaults; required parameters without a value fail closed in CI
(TTY prompts when stdin/stderr are terminals). Branching that changes which
leaves run belongs in a wizard app that then calls `nxr task …` — see
[PATTERNS.md](PATTERNS.md).

Live parallel runs can tee child logs with `--log-dir PATH` and show a compact
node status line under `--output live` (same watch surface as Nix progress via
`NXR_NIX_PROGRESS`).

See [TASK_SCHEMA_V2.md](TASK_SCHEMA_V2.md) for the full spec, ADR-0135/0138
cross-links, and compatibility notes.

## Related

- Schema v1 (frozen): [`schemas/task-v1.schema.json`](../schemas/task-v1.schema.json)
- Schema v2 (partial): [`schemas/task-v2.schema.json`](../schemas/task-v2.schema.json) — [TASK_SCHEMA_V2.md](TASK_SCHEMA_V2.md)
- Execution contexts: [EXECUTION_CONTEXT.md](EXECUTION_CONTEXT.md) — module options + env-provider runtime (H3)
- App authoring: [APP_AUTHORING.md](APP_AUTHORING.md)
- Architecture (task model): [ARCHITECTURE.md](ARCHITECTURE.md) §6
- Fixtures: [`fixtures/task-dag/`](../fixtures/task-dag/), [`fixtures/contexts/`](../fixtures/contexts/)
