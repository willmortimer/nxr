//! Environment policy for planned and executed child processes.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::process::Command;

use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// How the child process inherits environment variables.
///
/// JSON: `"inherit"`, `{ "mode": "inherit", "keep": [...], "set": {...}, "unset": [...] }`,
/// or `{ "mode": "clean", ... }`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnvironmentPolicy {
    /// Inherit the caller's full environment (default).
    Inherit,
    /// Inherit the caller environment, applying `keep` / `set` / `unset` at spawn.
    ///
    /// `keep` is a no-op in inherit mode (all caller variables are retained unless
    /// listed in `unset`) but is preserved for round-trip and merge semantics.
    InheritWith {
        keep: Vec<String>,
        set: BTreeMap<String, String>,
        unset: Vec<String>,
    },
    /// Start from the documented clean allowlist, then apply keep/set/unset.
    Clean {
        keep: Vec<String>,
        set: BTreeMap<String, String>,
        unset: Vec<String>,
    },
}

/// Environment variables that carry the credential used to obtain secrets from
/// the Kage Vault Server.
///
/// nxr never passes these to a task process: a task that receives one Kage
/// secret must not also receive the means to fetch others. The `kage secret
/// resolve` child that nxr runs to resolve bindings does inherit them.
///
/// Local copy; the source of truth is kage's
/// `kage_vault_api::WORKLOAD_CREDENTIAL_ENV`. nxr must not depend on kage
/// crates, so keep this list in sync by hand.
pub const KAGE_WORKLOAD_CREDENTIAL_ENV: &[&str] = &[
    "KAGE_VAULT_TOKEN",
    "KAGE_VAULT_TOKEN_FD",
    "KAGE_SPIFFE_JWT",
    "KAGE_SPIFFE_JWT_FILE",
    "KAGE_SPIFFE_CERT",
    "KAGE_SPIFFE_KEY",
    "KAGE_SPIFFE_KEY_FD",
];

/// Returns `true` when `name` is a Kage workload credential variable.
#[must_use]
pub fn is_kage_workload_credential(name: &str) -> bool {
    KAGE_WORKLOAD_CREDENTIAL_ENV.contains(&name)
}

/// Remove every Kage workload credential from `command`, except names for
/// which `explicit` returns `true` (values the caller set on purpose, such as
/// a resolved secret binding). Returns the names that were kept.
///
/// For spawn paths that do not go through [`EnvironmentPolicy::apply_with_overrides`].
pub fn scrub_kage_workload_credentials(
    command: &mut Command,
    explicit: impl Fn(&str) -> bool,
) -> Vec<&'static str> {
    let mut kept = Vec::new();
    for &name in KAGE_WORKLOAD_CREDENTIAL_ENV {
        if explicit(name) {
            kept.push(name);
        } else {
            command.env_remove(name);
        }
    }
    kept
}

/// Default variables retained in `--clean-env` mode (inspectable allowlist).
pub const CLEAN_ENV_ALLOWLIST: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "TMP",
    "TEMP",
    "TERM",
    "COLORTERM",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "SSH_AUTH_SOCK",
    "XDG_RUNTIME_DIR",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "NIX_SSL_CERT_FILE",
    "NIX_PATH",
    "NIX_CONFIG",
    "SSL_CERT_FILE",
    "CURL_CA_BUNDLE",
    // Absolute `nix` still consults CA/store settings; PATH is intentionally
    // omitted so clean mode surfaces apps that rely on shell-polluted PATH.
];

impl EnvironmentPolicy {
    /// Build a clean policy from CLI keep/set/unset inputs.
    #[must_use]
    pub fn clean(
        keep: impl IntoIterator<Item = String>,
        set: impl IntoIterator<Item = (String, String)>,
        unset: impl IntoIterator<Item = String>,
    ) -> Self {
        Self::Clean {
            keep: keep.into_iter().collect(),
            set: set.into_iter().collect(),
            unset: unset.into_iter().collect(),
        }
    }

    /// Build an inherit policy with spawn-time keep/set/unset.
    ///
    /// Returns plain [`Self::Inherit`] when all inputs are empty.
    #[must_use]
    pub fn inherit_with(
        keep: impl IntoIterator<Item = String>,
        set: impl IntoIterator<Item = (String, String)>,
        unset: impl IntoIterator<Item = String>,
    ) -> Self {
        let keep: Vec<String> = keep.into_iter().collect();
        let set: BTreeMap<String, String> = set.into_iter().collect();
        let unset: Vec<String> = unset.into_iter().collect();
        if keep.is_empty() && set.is_empty() && unset.is_empty() {
            Self::Inherit
        } else {
            Self::InheritWith { keep, set, unset }
        }
    }

    /// Returns `true` when this policy is plain inherit with no spawn-time mutations.
    #[must_use]
    pub fn is_plain_inherit(&self) -> bool {
        matches!(self, Self::Inherit)
    }

    /// Apply this policy to a [`Command`] before spawn.
    pub fn apply(&self, command: &mut Command) {
        Self::apply_with_overrides(self, command, &BTreeMap::new());
    }

    /// Apply this policy, then set spawn-time overrides (resolved secrets).
    ///
    /// Overrides are never written into serialized plans. Variables listed in
    /// `unset` win over both policy `set` and overrides.
    ///
    /// In every mode, Kage workload credentials ([`KAGE_WORKLOAD_CREDENTIAL_ENV`])
    /// are removed from the command last. The only way one reaches the task is
    /// a spawn-time override (a resolved secret binding) that targets that exact
    /// name; nxr warns when that happens. Naming a credential in policy `keep`
    /// or `set` does not keep it: the variable is removed and nxr warns.
    pub fn apply_with_overrides(
        &self,
        command: &mut Command,
        overrides: &BTreeMap<String, String>,
    ) {
        for warning in self.apply_with_overrides_from(command, overrides, std::env::vars_os()) {
            eprintln!("nxr: warning: {warning}");
        }
    }

    /// [`Self::apply_with_overrides`] with an explicit caller environment for
    /// `Clean` mode. Returns warnings instead of printing them.
    fn apply_with_overrides_from(
        &self,
        command: &mut Command,
        overrides: &BTreeMap<String, String>,
        caller_env: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Vec<String> {
        let unset = self.unset_names();
        match self {
            Self::Inherit => {}
            Self::InheritWith { set, .. } => {
                for name in &unset {
                    command.env_remove(name);
                }
                for (key, value) in set {
                    if !unset.iter().any(|name| name == key) {
                        command.env(key, value);
                    }
                }
            }
            Self::Clean { keep, set, .. } => {
                command.env_clear();
                for (key, value) in caller_env {
                    let Some(name) = key.to_str() else {
                        continue;
                    };
                    if unset.iter().any(|u| u == name) {
                        continue;
                    }
                    if is_allowlisted(name) || keep.iter().any(|k| k == name) {
                        command.env(key, value);
                    }
                }
                for (key, value) in set {
                    if !unset.iter().any(|u| u == key) {
                        command.env(key, value);
                    }
                }
            }
        }
        for (key, value) in overrides {
            if key.is_empty() || unset.iter().any(|name| name == key) {
                continue;
            }
            command.env(key, value);
        }
        for name in &unset {
            command.env_remove(name);
        }
        self.scrub_kage_credentials(command, overrides, &unset)
    }

    /// Remove Kage workload credentials unless a spawn-time override targets
    /// the exact name (and `unset` does not remove it). Returns warnings.
    fn scrub_kage_credentials(
        &self,
        command: &mut Command,
        overrides: &BTreeMap<String, String>,
        unset: &[String],
    ) -> Vec<String> {
        let (keep, set): (&[String], Option<&BTreeMap<String, String>>) = match self {
            Self::Inherit => (&[], None),
            Self::InheritWith { keep, set, .. } | Self::Clean { keep, set, .. } => {
                (keep.as_slice(), Some(set))
            }
        };
        let mut warnings = Vec::new();
        for &name in KAGE_WORKLOAD_CREDENTIAL_ENV {
            let unset_here = unset.iter().any(|u| u == name);
            if overrides.contains_key(name) && !unset_here {
                warnings.push(format!(
                    "secret binding delivers Kage workload credential `{name}` to the task; \
                     the task can use it to read other Kage secrets"
                ));
                continue;
            }
            command.env_remove(name);
            let named_in_keep = keep.iter().any(|k| k == name);
            let named_in_set = set.is_some_and(|set| set.contains_key(name));
            if !unset_here && (named_in_keep || named_in_set) {
                warnings.push(format!(
                    "environment policy names Kage workload credential `{name}`; \
                     it is never passed to tasks except through a secret binding, so it was removed"
                ));
            }
        }
        warnings
    }

    fn unset_names(&self) -> Vec<String> {
        match self {
            Self::Inherit => Vec::new(),
            Self::InheritWith { unset, .. } | Self::Clean { unset, .. } => unset.clone(),
        }
    }
}

fn is_allowlisted(name: &str) -> bool {
    CLEAN_ENV_ALLOWLIST.contains(&name)
}

impl Serialize for EnvironmentPolicy {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Inherit => serializer.serialize_str("inherit"),
            Self::InheritWith { keep, set, unset } | Self::Clean { keep, set, unset } => {
                let mode = match self {
                    Self::InheritWith { .. } => "inherit",
                    Self::Clean { .. } => "clean",
                    Self::Inherit => unreachable!("plain inherit serializes as string"),
                };
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("mode", mode)?;
                map.serialize_entry("keep", keep)?;
                map.serialize_entry("set", set)?;
                map.serialize_entry("unset", unset)?;
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for EnvironmentPolicy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct PolicyVisitor;

        impl<'de> Visitor<'de> for PolicyVisitor {
            type Value = EnvironmentPolicy;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(
                    "\"inherit\" or an environment policy object with mode inherit|clean",
                )
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                match value {
                    "inherit" => Ok(EnvironmentPolicy::Inherit),
                    other => Err(E::unknown_variant(other, &["inherit"])),
                }
            }

            fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut mode: Option<String> = None;
                let mut keep = Vec::new();
                let mut set = BTreeMap::new();
                let mut unset = Vec::new();

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "mode" => mode = Some(map.next_value()?),
                        "keep" => keep = map.next_value()?,
                        "set" => set = map.next_value()?,
                        "unset" => unset = map.next_value()?,
                        other => {
                            return Err(de::Error::unknown_field(
                                other,
                                &["mode", "keep", "set", "unset"],
                            ));
                        }
                    }
                }

                match mode.as_deref() {
                    Some("inherit") => Ok(EnvironmentPolicy::inherit_with(keep, set, unset)),
                    Some("clean") => Ok(EnvironmentPolicy::Clean { keep, set, unset }),
                    Some(other) => Err(de::Error::unknown_variant(other, &["inherit", "clean"])),
                    None => Err(de::Error::missing_field("mode")),
                }
            }
        }

        deserializer.deserialize_any(PolicyVisitor)
    }
}

/// Parse a `KEY=VALUE` assignment for `--set-env`.
///
/// # Errors
///
/// Returns an error when `=` is missing or the key is empty.
pub fn parse_set_env(raw: &str) -> Result<(String, String), String> {
    let (key, value) = raw
        .split_once('=')
        .ok_or_else(|| format!("expected KEY=VALUE, got `{raw}`"))?;
    if key.is_empty() {
        return Err("environment variable name must not be empty".to_owned());
    }
    if key.contains('\0') || value.contains('\0') {
        return Err("environment assignment must not contain NUL".to_owned());
    }
    Ok((key.to_owned(), value.to_owned()))
}

/// Validate an environment variable name for `--keep-env` / `--unset-env`.
///
/// # Errors
///
/// Returns an error when the name is empty or contains `=`.
pub fn parse_env_name(raw: &str) -> Result<String, String> {
    if raw.is_empty() {
        return Err("environment variable name must not be empty".to_owned());
    }
    if raw.contains('=') {
        return Err(format!("expected a variable name, got `{raw}`"));
    }
    if raw.contains('\0') {
        return Err("environment variable name must not contain NUL".to_owned());
    }
    let _ = OsStr::new(raw);
    Ok(raw.to_owned())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::process::Command;

    use std::ffi::{OsStr, OsString};

    use super::{
        CLEAN_ENV_ALLOWLIST, EnvironmentPolicy, KAGE_WORKLOAD_CREDENTIAL_ENV, parse_env_name,
        parse_set_env, scrub_kage_workload_credentials,
    };

    /// A command whose environment carries every Kage credential, as if the
    /// caller had them exported.
    fn command_with_credentials() -> Command {
        let mut command = Command::new("true");
        for name in KAGE_WORKLOAD_CREDENTIAL_ENV {
            command.env(*name, "caller-credential");
        }
        command
    }

    fn caller_env_with_credentials() -> Vec<(OsString, OsString)> {
        let mut env = vec![(OsString::from("HOME"), OsString::from("/home/test"))];
        for name in KAGE_WORKLOAD_CREDENTIAL_ENV {
            env.push((OsString::from(*name), OsString::from("caller-credential")));
        }
        env
    }

    fn env_value<'a>(command: &'a Command, name: &str) -> Option<Option<&'a OsStr>> {
        command
            .get_envs()
            .find(|(key, _)| *key == OsStr::new(name))
            .map(|(_, value)| value)
    }

    fn assert_credentials_removed(command: &Command) {
        for name in KAGE_WORKLOAD_CREDENTIAL_ENV {
            assert_eq!(
                env_value(command, name),
                Some(None),
                "{name} must be removed from the task command"
            );
        }
    }

    #[test]
    fn inherit_round_trips_as_string() {
        let json = serde_json::to_string(&EnvironmentPolicy::Inherit).unwrap();
        assert_eq!(json, "\"inherit\"");
        let parsed: EnvironmentPolicy = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, EnvironmentPolicy::Inherit);
    }

    #[test]
    fn inherit_with_round_trips_as_object() {
        let policy = EnvironmentPolicy::inherit_with(
            [],
            [("RUST_LOG".to_owned(), "debug".to_owned())],
            ["PATH".to_owned()],
        );
        let json = serde_json::to_value(&policy).unwrap();
        assert_eq!(json["mode"], "inherit");
        assert_eq!(json["set"]["RUST_LOG"], "debug");
        assert_eq!(json["unset"][0], "PATH");
        let parsed: EnvironmentPolicy = serde_json::from_value(json).unwrap();
        assert_eq!(parsed, policy);
    }

    #[test]
    fn clean_round_trips_as_object() {
        let policy = EnvironmentPolicy::clean(
            ["HOME".to_owned()],
            [("CI".to_owned(), "1".to_owned())],
            ["TMPDIR".to_owned()],
        );
        let json = serde_json::to_value(&policy).unwrap();
        assert_eq!(json["mode"], "clean");
        assert_eq!(json["keep"][0], "HOME");
        assert_eq!(json["set"]["CI"], "1");
        assert_eq!(json["unset"][0], "TMPDIR");
        let parsed: EnvironmentPolicy = serde_json::from_value(json).unwrap();
        assert_eq!(parsed, policy);
    }

    #[test]
    fn inherit_with_unset_removes_variable_at_spawn() {
        let policy = EnvironmentPolicy::inherit_with([], [], ["NXR_INHERIT_UNSET_TEST".to_owned()]);
        let mut command = Command::new("true");
        command.env("NXR_INHERIT_UNSET_TEST", "present");
        policy.apply(&mut command);
        assert!(
            command
                .get_envs()
                .any(|(key, value)| { key == "NXR_INHERIT_UNSET_TEST" && value.is_none() })
        );
    }

    #[test]
    fn inherit_with_set_applies_at_spawn() {
        let policy = EnvironmentPolicy::inherit_with(
            [],
            [("NXR_INHERIT_SET_TEST".to_owned(), "configured".to_owned())],
            [],
        );
        let mut command = Command::new("true");
        policy.apply(&mut command);
        assert!(command.get_envs().any(|(key, value)| {
            key == "NXR_INHERIT_SET_TEST" && value == Some(std::ffi::OsStr::new("configured"))
        }));
    }

    #[test]
    fn clean_unset_suppresses_set_at_spawn() {
        let policy = EnvironmentPolicy::clean(
            [],
            [("NXR_CLEAN_SET_TEST".to_owned(), "1".to_owned())],
            ["NXR_CLEAN_SET_TEST".to_owned()],
        );
        let mut command = Command::new("true");
        policy.apply(&mut command);
        assert!(
            !command
                .get_envs()
                .any(|(key, value)| { key == "NXR_CLEAN_SET_TEST" && value.is_some() })
        );
    }

    #[test]
    fn clean_set_applies_at_spawn() {
        let policy =
            EnvironmentPolicy::clean([], [("NXR_CLEAN_SET_TEST".to_owned(), "1".to_owned())], []);
        let mut command = Command::new("true");
        policy.apply(&mut command);
        assert!(command.get_envs().any(|(key, value)| {
            key == "NXR_CLEAN_SET_TEST" && value == Some(std::ffi::OsStr::new("1"))
        }));
    }

    #[test]
    fn unset_wins_over_spawn_overrides() {
        let policy = EnvironmentPolicy::inherit_with([], [], ["NXR_OVERRIDE_UNSET".to_owned()]);
        let mut command = Command::new("true");
        let overrides = BTreeMap::from([("NXR_OVERRIDE_UNSET".to_owned(), "secret".to_owned())]);
        policy.apply_with_overrides(&mut command, &overrides);
        assert!(
            command
                .get_envs()
                .any(|(key, value)| { key == "NXR_OVERRIDE_UNSET" && value.is_none() })
        );
    }

    #[test]
    fn inherit_removes_kage_credentials() {
        let mut command = command_with_credentials();
        let warnings = EnvironmentPolicy::Inherit.apply_with_overrides_from(
            &mut command,
            &BTreeMap::new(),
            caller_env_with_credentials(),
        );
        assert_credentials_removed(&command);
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn plain_apply_removes_kage_credentials() {
        let mut command = command_with_credentials();
        EnvironmentPolicy::Inherit.apply(&mut command);
        assert_credentials_removed(&command);
    }

    #[test]
    fn inherit_with_removes_kage_credentials_even_when_set() {
        let policy = EnvironmentPolicy::inherit_with(
            ["KAGE_SPIFFE_JWT_FILE".to_owned()],
            [
                ("KAGE_VAULT_TOKEN".to_owned(), "from-policy".to_owned()),
                ("NXR_UNRELATED".to_owned(), "1".to_owned()),
            ],
            [],
        );
        let mut command = command_with_credentials();
        let warnings = policy.apply_with_overrides_from(
            &mut command,
            &BTreeMap::new(),
            caller_env_with_credentials(),
        );
        assert_credentials_removed(&command);
        assert_eq!(
            env_value(&command, "NXR_UNRELATED"),
            Some(Some(OsStr::new("1")))
        );
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("KAGE_VAULT_TOKEN")));
        assert!(warnings.iter().any(|w| w.contains("KAGE_SPIFFE_JWT_FILE")));
    }

    #[test]
    fn clean_does_not_keep_kage_credentials() {
        let keep: Vec<String> = KAGE_WORKLOAD_CREDENTIAL_ENV
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        let policy = EnvironmentPolicy::clean(keep, [], []);
        let mut command = command_with_credentials();
        let warnings = policy.apply_with_overrides_from(
            &mut command,
            &BTreeMap::new(),
            caller_env_with_credentials(),
        );
        for name in KAGE_WORKLOAD_CREDENTIAL_ENV {
            assert!(
                !matches!(env_value(&command, name), Some(Some(_))),
                "{name} must not reach the task in clean mode"
            );
        }
        assert_eq!(
            env_value(&command, "HOME"),
            Some(Some(OsStr::new("/home/test")))
        );
        assert_eq!(warnings.len(), KAGE_WORKLOAD_CREDENTIAL_ENV.len());
    }

    #[test]
    fn secret_binding_override_may_target_a_kage_credential() {
        let overrides =
            BTreeMap::from([("KAGE_VAULT_TOKEN".to_owned(), "bound-secret".to_owned())]);
        for policy in [
            EnvironmentPolicy::Inherit,
            EnvironmentPolicy::inherit_with([], [("A".to_owned(), "1".to_owned())], []),
            EnvironmentPolicy::clean([], [], []),
        ] {
            let mut command = command_with_credentials();
            let warnings = policy.apply_with_overrides_from(
                &mut command,
                &overrides,
                caller_env_with_credentials(),
            );
            assert_eq!(
                env_value(&command, "KAGE_VAULT_TOKEN"),
                Some(Some(OsStr::new("bound-secret"))),
                "{policy:?}"
            );
            // After `env_clear`, `env_remove` drops the entry instead of
            // recording `(key, None)`; either way the task never sees it.
            assert!(
                !matches!(env_value(&command, "KAGE_SPIFFE_JWT"), Some(Some(_))),
                "{policy:?}"
            );
            assert_eq!(warnings.len(), 1, "{policy:?}: {warnings:?}");
            assert!(warnings[0].contains("KAGE_VAULT_TOKEN"));
        }
    }

    #[test]
    fn unset_beats_a_credential_override() {
        let policy = EnvironmentPolicy::inherit_with([], [], ["KAGE_VAULT_TOKEN".to_owned()]);
        let overrides =
            BTreeMap::from([("KAGE_VAULT_TOKEN".to_owned(), "bound-secret".to_owned())]);
        let mut command = command_with_credentials();
        let warnings = policy.apply_with_overrides_from(&mut command, &overrides, Vec::new());
        assert_eq!(env_value(&command, "KAGE_VAULT_TOKEN"), Some(None));
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn scrub_helper_keeps_only_explicit_names() {
        let mut command = command_with_credentials();
        let kept = scrub_kage_workload_credentials(&mut command, |name| name == "KAGE_SPIFFE_CERT");
        assert_eq!(kept, vec!["KAGE_SPIFFE_CERT"]);
        assert_eq!(
            env_value(&command, "KAGE_SPIFFE_CERT"),
            Some(Some(OsStr::new("caller-credential")))
        );
        assert_eq!(env_value(&command, "KAGE_VAULT_TOKEN_FD"), Some(None));
    }

    #[test]
    fn parse_set_env_requires_equals() {
        assert!(parse_set_env("NOVALUE").is_err());
        assert_eq!(
            parse_set_env("A=b=c").unwrap(),
            ("A".to_owned(), "b=c".to_owned())
        );
    }

    #[test]
    fn parse_env_name_rejects_assignment() {
        assert!(parse_env_name("A=B").is_err());
        assert_eq!(parse_env_name("HOME").unwrap(), "HOME");
    }

    #[test]
    fn allowlist_includes_documented_examples() {
        for name in ["HOME", "USER", "TMPDIR", "XDG_RUNTIME_DIR"] {
            assert!(CLEAN_ENV_ALLOWLIST.contains(&name), "{name}");
        }
        assert!(!CLEAN_ENV_ALLOWLIST.contains(&"PATH"));
    }
}
