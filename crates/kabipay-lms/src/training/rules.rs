//! Domain guards shared by the actual training writers and standalone behavior tests.
use std::collections::HashSet;
use std::hash::Hash;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeliveryMode {
    SelfPaced,
    InstructorLed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Acknowledgement,
    InstructorVerification,
}
pub struct CompletionAuthority {
    pub is_self: bool,
    pub is_facilitator: bool,
    pub read_self: bool,
    pub manage_all: bool,
}
pub fn validate_selection<T: Eq + Hash>(employees: &[T]) -> Result<(), &'static str> {
    if employees.is_empty()
        || employees.len() > 100
        || employees.iter().collect::<HashSet<_>>().len() != employees.len()
    {
        return Err("select 1 to 100 unique employees; the complete batch must be valid");
    }
    Ok(())
}
pub fn validate_completion(
    mode: DeliveryMode,
    kind: CompletionKind,
    authority: &CompletionAuthority,
    acknowledged: bool,
) -> Result<(), &'static str> {
    let allowed = match (mode, kind) {
        (DeliveryMode::SelfPaced, CompletionKind::Acknowledgement) => {
            authority.is_self && authority.read_self && acknowledged
        }
        (DeliveryMode::InstructorLed, CompletionKind::InstructorVerification) => {
            !authority.is_self && authority.is_facilitator && authority.manage_all
        }
        _ => false,
    };
    if allowed {
        Ok(())
    } else {
        Err("completion requires the current independent facilitator or the assigned employee's explicit self acknowledgement")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batches_are_bounded_explicit_and_never_silently_truncated() {
        assert!(validate_selection::<u32>(&[]).is_err());
        assert!(validate_selection(&[1, 1]).is_err());
        assert!(validate_selection(&(0..101).collect::<Vec<_>>()).is_err());
        assert!(validate_selection(&(0..100).collect::<Vec<_>>()).is_ok());
    }
    #[test]
    fn acknowledgement_requires_current_self_authority_and_explicit_assent() {
        let mut authority = CompletionAuthority {
            is_self: false,
            is_facilitator: false,
            read_self: true,
            manage_all: true,
        };
        assert!(validate_completion(
            DeliveryMode::SelfPaced,
            CompletionKind::Acknowledgement,
            &authority,
            true
        )
        .is_err());
        authority.is_self = true;
        assert!(validate_completion(
            DeliveryMode::SelfPaced,
            CompletionKind::Acknowledgement,
            &authority,
            false
        )
        .is_err());
        assert!(validate_completion(
            DeliveryMode::SelfPaced,
            CompletionKind::Acknowledgement,
            &authority,
            true
        )
        .is_ok());
        authority.read_self = false;
        assert!(validate_completion(
            DeliveryMode::SelfPaced,
            CompletionKind::Acknowledgement,
            &authority,
            true
        )
        .is_err());
    }
    #[test]
    fn instructor_verification_is_independent_and_bound_to_the_facilitator() {
        let mut authority = CompletionAuthority {
            is_self: true,
            is_facilitator: true,
            read_self: true,
            manage_all: true,
        };
        assert!(validate_completion(
            DeliveryMode::InstructorLed,
            CompletionKind::InstructorVerification,
            &authority,
            true
        )
        .is_err());
        authority.is_self = false;
        authority.is_facilitator = false;
        assert!(validate_completion(
            DeliveryMode::InstructorLed,
            CompletionKind::InstructorVerification,
            &authority,
            true
        )
        .is_err());
        authority.is_facilitator = true;
        assert!(validate_completion(
            DeliveryMode::InstructorLed,
            CompletionKind::InstructorVerification,
            &authority,
            true
        )
        .is_ok());
        assert!(validate_completion(
            DeliveryMode::InstructorLed,
            CompletionKind::Acknowledgement,
            &authority,
            true
        )
        .is_err());
        authority.manage_all = false;
        assert!(validate_completion(
            DeliveryMode::InstructorLed,
            CompletionKind::InstructorVerification,
            &authority,
            true
        )
        .is_err());
    }
}
