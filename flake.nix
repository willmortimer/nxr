{
  description = "nxr — ergonomic runner for Nix flake apps";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    # nixos-unstable (26.11+) no longer evaluates x86_64-darwin; pin the last
    # branch that still builds Intel macOS until upstream restores support.
    nixpkgsIntelDarwin.url = "github:NixOS/nixpkgs/nixpkgs-26.05-darwin";
    flake-parts.url = "github:hercules-ci/flake-parts";
    # Dev shell and package builds use this compiler. nixpkgs rustc lags it.
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    inputs@{ flake-parts, nixpkgs, nixpkgsIntelDarwin, rust-overlay, ... }:
    let
      rustToolchainOverlay = _final: prev:
        let
          # Keep nixpkgs rustc. rust-overlay reads it while building the
          # aggregated toolchain, so replacing it recurses.
          rustToolchain = prev.rust-bin.stable."1.100.0".default.override {
            extensions = [
              "rustfmt"
              "clippy"
              "rust-src"
              "rust-analyzer"
            ];
          };
        in
        {
          inherit rustToolchain;
          # A separate attribute. Replacing pkgs.rustPlatform makes the
          # toolchain's own build closure depend on the toolchain.
          nxrRustPlatform = prev.makeRustPlatform {
            cargo = rustToolchain;
            rustc = rustToolchain;
          };
        };
      pkgsFor = system:
        import (if system == "x86_64-darwin" then nixpkgsIntelDarwin else nixpkgs) {
          inherit system;
          overlays = [
            rust-overlay.overlays.default
            rustToolchainOverlay
          ];
        };
    in
    flake-parts.lib.mkFlake { inherit inputs; } {
      imports = [
        ./nix/modules/root-tasks-only.nix
      ];

      flake = {
        lib = let
          metadata = import ./nix/lib/metadata.nix { lib = nixpkgs.lib; };
          mkApp = import ./nix/lib/mk-app.nix;
          mkPackageApp = import ./nix/lib/mk-package-app.nix;
        in {
          inherit mkApp mkPackageApp;
          mkScriptApp = mkApp;
          inherit metadata;
        };

        exportedSchemas.nxr = import ./nix/schemas/nxr.nix;

        flakeModules.default = import ./nix/modules/flake-parts.nix;

        # Reusable Home Manager module only — do not ship homeConfigurations.
        homeManagerModules.default = import ./nix/modules/home-manager.nix;

        overlays.default = import ./nix/overlays/default.nix;

        templates.default = {
          path = ./templates/default;
          description = "Minimal nxr consumer flake using flake-parts";
        };
        templates.rust = {
          path = ./templates/rust;
          description = "Rust project with fmt/lint/test apps and a ci task graph";
        };
        templates.node = {
          path = ./templates/node;
          description = "Node.js project with install/lint/test apps and a ci task graph";
        };
        templates.mixed = {
          path = ./templates/mixed;
          description = "Rust + Node project with separate apps and a combined ci task";
        };
        templates.monorepo = {
          path = ./templates/monorepo;
          description = "Namespaced monorepo with categories, tasks, and nxr.projects.json";
        };
      };

      systems = [
        "aarch64-darwin"
        "x86_64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];

      perSystem =
        {
          self',
          lib,
          system,
          ...
        }:
        let
          pkgs = pkgsFor system;

          nxrLib = import ./nix/lib { inherit pkgs; };

          src = import ./nix/lib/workspace-src.nix {
            inherit lib;
            root = ./.;
          };

          nxr = pkgs.callPackage ./nix/packages/nxr.nix {
            inherit src;
            rustPlatform = pkgs.nxrRustPlatform;
          };

          qualityChecks = import ./nix/checks/quality.nix {
            inherit pkgs src;
            rustPlatform = pkgs.nxrRustPlatform;
          };

          flakeSchemaCheck = import ./nix/checks/flake-schema.nix {
            inherit pkgs;
          };

          flakePartsV2FieldsCheck = import ./nix/checks/flake-parts-v2-fields.nix {
            inherit pkgs;
          };

          nxrMetadataDocumentCheck = import ./nix/checks/nxr-metadata-document.nix {
            inherit pkgs;
          };

          workspaceSrcIncludesCheck = import ./nix/checks/workspace-src-includes.nix {
            inherit pkgs src;
          };

          # Eval x86_64-linux NixOS assertions on every check host (incl. Darwin).
          configurationsFixtureCheck = import ./nix/checks/configurations-fixture.nix {
            inherit pkgs;
            nixpkgs = if system == "x86_64-darwin" then nixpkgsIntelDarwin else nixpkgs;
          };

          nxrApp = {
            type = "app";
            program = "${nxr}/bin/nxr";
            meta.description = "Run nxr";
          };

          # Host env that changes CLI/nextest outcomes vs clean GHA runners.
          hermeticRunnerEnv = ''
            unset NXR_DEV_SHELL || true
            export GIT_CONFIG_GLOBAL=/dev/null
            export GIT_CONFIG_SYSTEM=/dev/null
            if [ -n "''${NXR_LEAF_PROBE_OUT:-}" ] && rustc_path=$(command -v rustc) && cargo_path=$(command -v cargo); then
              mkdir -p "$(dirname "$NXR_LEAF_PROBE_OUT")"
              rustc_version=$("$rustc_path" --version) || true
              cargo_version=$("$cargo_path" --version) || true
              if [ -n "''${RUSTC_WRAPPER:-}" ]; then
                wrapper_path=$(command -v "$RUSTC_WRAPPER") || wrapper_path=
              else
                wrapper_path=
              fi
              linker_path=$(command -v cc) || linker_path=
              target_directory=''${CARGO_TARGET_DIR:-}
              cache_identity=''${NXR_CACHE_IDENTITY:-}
              printf '%s\n' \
                "rustc_path=''${rustc_path}" \
                "rustc_version=''${rustc_version}" \
                "cargo_path=''${cargo_path}" \
                "cargo_version=''${cargo_version}" \
                "wrapper_path=''${wrapper_path}" \
                "linker_path=''${linker_path}" \
                "target_directory=''${target_directory}" \
                "cache_identity=''${cache_identity}" \
                > "$NXR_LEAF_PROBE_OUT" || true
            fi
          '';

          rustDevInputs = with pkgs; [
            rustToolchain
            stdenv.cc
            cargo-nextest
            cargo-deny
            python3
            pkg-config
          ];
        in
        {
          nxr.tasks = {
            fmt = {
              description = "Format Rust sources";
              app = "fmt";
              cargoOutput = true;
            };

            fmt-check = {
              description = "Verify Rust formatting (CI)";
              app = "fmt-check";
              hidden = true;
              cargoOutput = true;
            };

            lint = {
              description = "Run Clippy on the workspace";
              app = "lint";
              dependsOn = [ "fmt-check" ];
              cargoOutput = true;
            };

            test = {
              description = "Run the Rust test suite";
              app = "test";
              dependsOn = [ "lint" ];
              cargoOutput = true;
            };

            rust-test-pkgs = {
              description = "Run selected Rust package tests without compiling unrelated packages";
              app = "rust-test-pkgs";
              category = "validation";
              cargoOutput = true;
            };

            deny = {
              description = "Run cargo-deny";
              app = "deny";
              dependsOn = [ "fmt-check" ];
              cargoOutput = true;
            };

            # Fail-closed on Clap help drift (same as checks.*.cli-ref).
            # Regenerate locally: cargo run -p xtask -- cli-ref
            cli-ref = {
              description = "Verify docs/CLI_GENERATED.md matches Clap help";
              app = "cli-ref";
              dependsOn = [ "fmt-check" ];
              cargoOutput = true;
            };

            ci = {
              description = "Host CI quality gate (fmt-check → lint → test → deny → cli-ref)";
              app = "ci-stamp-host";
              category = "validation";
              dependsOn = [
                "test"
                "deny"
                "cli-ref"
              ];
              aliases = [ "check" ];
            };

            ci-linux = {
              description = "Linux OS parity for the CI gate (OrbStack/Docker; native on Linux)";
              app = "ci-gate-linux";
              category = "validation";
            };

            release = {
              description = "Prepare/create signed v* tag after host + Linux CI gates";
              app = "release";
              category = "validation";
              dependsOn = [
                "ci"
                "ci-linux"
              ];
            };
          };

          packages = {
            inherit nxr;
            default = nxr;
          };

          apps = {
            nxr = nxrApp;
            default = nxrApp;

            fmt = nxrLib.mkRepoApp {
              name = "nxr-fmt";
              description = "Format the Rust workspace (pass --check for CI)";
              runtimeInputs = [
                pkgs.rustToolchain
              ];
              text = ''
                ${hermeticRunnerEnv}
                exec cargo fmt --all "$@"
              '';
            };

            fmt-check = nxrLib.mkRepoApp {
              name = "nxr-fmt-check";
              description = "Verify Rust formatting (CI)";
              runtimeInputs = [
                pkgs.rustToolchain
              ];
              text = ''
                ${hermeticRunnerEnv}
                exec cargo fmt --all -- --check "$@"
              '';
            };

            lint = nxrLib.mkRepoApp {
              name = "nxr-lint";
              description = "Run Clippy on the workspace";
              runtimeInputs = [
                pkgs.rustToolchain
                pkgs.stdenv.cc
              ];
              text = ''
                ${hermeticRunnerEnv}
                exec cargo clippy --workspace --all-targets -- -D warnings "$@"
              '';
            };

            test = nxrLib.mkRepoApp {
              name = "nxr-test";
              description = "Run the Rust test suite";
              runtimeInputs = [
                pkgs.rustToolchain
                pkgs.stdenv.cc
                pkgs.cargo-nextest
                pkgs.git
                pkgs.python3
              ] ++ nixpkgs.lib.optionals pkgs.stdenv.isLinux [ pkgs.procps ]
                ++ nixpkgs.lib.optionals pkgs.stdenv.isDarwin [ pkgs.darwin.ps ];
              text = ''
                ${hermeticRunnerEnv}
                # Use the ambient flakes-capable `nix` (Determinate on GHA /
                # local). Do not pin pkgs.nix here — that changes discovery
                # capability negotiation vs the Actions runner.
                # --no-fail-fast: watch ITs under parallel cancel leave orphans
                # that poison sibling nix-call budgets; report the full set.
                exec cargo nextest run --workspace --no-fail-fast "$@"
              '';
            };

            rust-test-pkgs = nxrLib.mkRepoApp {
              name = "nxr-rust-test-pkgs";
              description = "Run targeted package tests with the pinned toolchain";
              runtimeInputs = [ pkgs.rustToolchain pkgs.stdenv.cc pkgs.cargo-nextest pkgs.git pkgs.python3 ]
                ++ nixpkgs.lib.optionals pkgs.stdenv.isLinux [ pkgs.procps ]
                ++ nixpkgs.lib.optionals pkgs.stdenv.isDarwin [ pkgs.darwin.ps ];
              text = ''
                ${hermeticRunnerEnv}
                exec cargo nextest run --no-fail-fast "$@"
              '';
            };

            deny = nxrLib.mkRepoApp {
              name = "nxr-deny";
              description = "Run cargo-deny (advisories, licenses, bans)";
              runtimeInputs = [
                pkgs.rustToolchain
                pkgs.stdenv.cc
                pkgs.cargo-deny
              ];
              text = ''
                ${hermeticRunnerEnv}
                exec cargo deny check "$@"
              '';
            };

            cli-ref = nxrLib.mkRepoApp {
              name = "nxr-cli-ref";
              description = "Fail if docs/CLI_GENERATED.md drifts from Clap help";
              runtimeInputs = [
                pkgs.rustToolchain
                pkgs.stdenv.cc
                pkgs.diffutils
                pkgs.coreutils
              ];
              text = ''
                ${hermeticRunnerEnv}
                generated="$(mktemp)"
                trap 'rm -f "$generated"' EXIT
                cargo run -p xtask --quiet -- cli-ref "$generated"
                if ! diff -u docs/CLI_GENERATED.md "$generated"; then
                  echo "docs/CLI_GENERATED.md is stale; regenerate with:" >&2
                  echo "  cargo run -p xtask -- cli-ref" >&2
                  echo "  # or: nix run .#cli-ref-gen" >&2
                  exit 1
                fi
              '';
            };

            cli-ref-gen = nxrLib.mkRepoApp {
              name = "nxr-cli-ref-gen";
              description = "Regenerate docs/CLI_GENERATED.md from Clap help";
              runtimeInputs = [
                pkgs.rustToolchain
                pkgs.stdenv.cc
              ];
              text = ''
                ${hermeticRunnerEnv}
                exec cargo run -p xtask --quiet -- cli-ref "$@"
              '';
            };

            # Local ≡ GHA quality entrypoint (packaged nxr + `nxr task ci` graph).
            # Do not add pkgs.nix: nested `nix run .#test` must see the same
            # ambient flakes-capable Nix as Actions (Determinate). Pinning
            # nixpkgs' nix flips discovery to flake-show and fails call-budget ITs.
            ci-gate = nxrLib.mkRepoApp {
              name = "nxr-ci-gate";
              description = "Hermetic wrapper: nxr ci plan + nxr task ci (escape hatch)";
              runtimeInputs = [
                nxr
                pkgs.git
              ];
              text = ''
                ${hermeticRunnerEnv}
                nxr ci plan --json >/dev/null
                nxr task ci --dry-run
                exec nxr task ci "$@"
              '';
            };

            # Pre-push Linux OS parity. Host `ci` cannot catch Linux process ITs.
            ci-gate-linux = nxrLib.mkRepoApp {
              name = "nxr-ci-gate-linux";
              description = "Run the CI gate on Linux via OrbStack/Docker (or natively on Linux)";
              runtimeInputs = [
                pkgs.bash
                pkgs.coreutils
              ];
              text = ''
                # writeShellApplication resets PATH; recover host Docker/OrbStack.
                export PATH="/usr/local/bin:/opt/homebrew/bin:/bin:/usr/bin:$PATH"
                exec ./scripts/ci-gate-linux.sh "$@"
              '';
            };

            # Stamp after the host `ci` DAG succeeds (skipped when NXR_CI_LINUX=1).
            ci-stamp-host = nxrLib.mkRepoApp {
              name = "nxr-ci-stamp-host";
              description = "Record host CI gate stamp for release --execute";
              runtimeInputs = [
                pkgs.bash
                pkgs.coreutils
                pkgs.git
              ];
              text = ''
                if [[ "''${NXR_CI_LINUX:-}" == "1" ]]; then
                  exit 0
                fi
                exec ./scripts/release-gates.sh stamp host
              '';
            };

            # Release tag helper. Do not clear git signing config — `git tag -s`
            # needs the operator's SSH/GPG key (1Password agent, etc.).
            release = nxrLib.mkRepoApp {
              name = "nxr-release";
              description = "Verify version sync and prepare/create signed v* tag";
              runtimeInputs = [
                pkgs.bash
                pkgs.coreutils
                pkgs.git
                pkgs.gnugrep
                pkgs.gnused
                pkgs.gawk
              ];
              text = ''
                unset NXR_DEV_SHELL || true
                exec ./scripts/release.sh "$@"
              '';
            };

            ok = nxrLib.mkRepoApp {
              name = "nxr-ok";
              description = "No-op success (task graph sink)";
              text = ''
                exit 0
              '';
            };
          };

          checks = {
            inherit nxr;
            flake-schema = flakeSchemaCheck;
            flake-parts-v2-fields = flakePartsV2FieldsCheck;
            nxr-metadata-document = nxrMetadataDocumentCheck;
            workspace-src-includes = workspaceSrcIncludesCheck;
            configurations-fixture = configurationsFixtureCheck;
          } // qualityChecks;

          formatter = pkgs.nixpkgs-fmt;

          devShells.default = pkgs.mkShell {
            packages = rustDevInputs ++ [
              self'.packages.nxr
            ];
            # Surface package-installed completions to direnv / nix develop.
            # Interactive zsh still needs shell/direnv-zsh-hook.zsh (see .envrc).
            shellHook = ''
              export XDG_DATA_DIRS="${self'.packages.nxr}/share''${XDG_DATA_DIRS:+:$XDG_DATA_DIRS}"
              export FPATH="${self'.packages.nxr}/share/zsh/site-functions''${FPATH:+:$FPATH}"
            '';
          };
        };
    };
}
