//! One host update, followed or verified by a later attach.
//!
//! A second call with the same operation id does not start a second
//! activation. An activation that may already be running is followed.
//! A finished activation is only checked.

/// What a later attach is allowed to do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HostUpdateDecision {
    /// No record exists. The caller may activate once.
    Start,
    /// Activation may already be in progress. Do not start another.
    Follow,
    /// Activation finished. Confirm the same closure; do not activate.
    Verify,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostUpdateRecord {
    pub operation_id: String,
    pub previous_closure: String,
    pub candidate_closure: String,
    pub phase: String,
}

const PLANNED: &str = "planned";
const ACTIVATING: &str = "activating";
const HEALTHY: &str = "healthy";
const UNCERTAIN: &str = "uncertain";

/// Decide the next step for one operation.
///
/// # Errors
///
/// Returns an error when the operation id or the candidate closure differs
/// from the stored record, or when the stored phase cannot be resumed.
pub fn reattach(
    saved: Option<&HostUpdateRecord>,
    operation_id: &str,
    candidate_closure: &str,
) -> Result<HostUpdateDecision, String> {
    let Some(saved) = saved else {
        return Ok(HostUpdateDecision::Start);
    };
    if saved.operation_id != operation_id {
        return Err("host update operation id does not match the stored record".to_owned());
    }
    if saved.candidate_closure != candidate_closure {
        return Err("host update candidate does not match the stored record".to_owned());
    }
    match saved.phase.as_str() {
        PLANNED => Ok(HostUpdateDecision::Start),
        ACTIVATING | UNCERTAIN => Ok(HostUpdateDecision::Follow),
        HEALTHY => Ok(HostUpdateDecision::Verify),
        other => Err(format!("host update phase {other} cannot be resumed")),
    }
}

#[cfg(test)]
mod tests {
    use super::{HostUpdateDecision, HostUpdateRecord, reattach};

    fn saved(phase: &str) -> HostUpdateRecord {
        HostUpdateRecord {
            operation_id: "op-1".to_owned(),
            previous_closure: "previous".to_owned(),
            candidate_closure: "candidate".to_owned(),
            phase: phase.to_owned(),
        }
    }

    #[test]
    fn a_missing_record_may_start_once() {
        assert_eq!(
            reattach(None, "op-1", "candidate").unwrap(),
            HostUpdateDecision::Start
        );
    }

    #[test]
    fn an_activation_in_progress_is_followed() {
        let record = saved("activating");
        assert_eq!(
            reattach(Some(&record), "op-1", "candidate").unwrap(),
            HostUpdateDecision::Follow
        );
    }

    #[test]
    fn an_uncertain_activation_is_not_started_again() {
        let record = saved("uncertain");
        assert_eq!(
            reattach(Some(&record), "op-1", "candidate").unwrap(),
            HostUpdateDecision::Follow
        );
    }

    #[test]
    fn a_healthy_activation_is_only_verified() {
        let record = saved("healthy");
        assert_eq!(
            reattach(Some(&record), "op-1", "candidate").unwrap(),
            HostUpdateDecision::Verify
        );
    }

    #[test]
    fn a_different_candidate_is_refused() {
        let record = saved("activating");
        assert!(reattach(Some(&record), "op-1", "other").is_err());
    }

    #[test]
    fn the_lenovo_generation_is_verified_and_not_activated_again() {
        let record = HostUpdateRecord {
            operation_id: "lenovo-gen6".to_owned(),
            previous_closure:
                "/nix/store/mby7c4wppzs4g04p8spckjrwyzprn3al-nixos-system-lenovo-monados-26.05.20260630.95ca1e2"
                    .to_owned(),
            candidate_closure:
                "/nix/store/znq494r4y6jymsvjrsfxzrahdqyhc5b0-nixos-system-lenovo-monados-26.05.20260630.95ca1e2"
                    .to_owned(),
            phase: "healthy".to_owned(),
        };
        assert_eq!(
            reattach(
                Some(&record),
                "lenovo-gen6",
                record.candidate_closure.as_str()
            )
            .unwrap(),
            HostUpdateDecision::Verify
        );
    }
}
